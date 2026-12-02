//! Hostile schedules against real nodes (`scripts/regtest-nodes.sh start`). Each test sets up a
//! swap honestly and then does what an attacker, a stalled chain or a miner could do. The
//! verdict in every case is the nodes': which transaction they accept and which they refuse.
//! Run with `-- --nocapture --test-threads=1` to see the transaction ids.
//!
//! These are not tests that the swap is safe. Three of them show a loss, on purpose: they are
//! the assumptions of `docs/protocol.md` (U1, U2, U3) seen from the node's side, and they pin
//! down how large the protocol's margins must be.

use bitcoin::consensus::{deserialize, serialize};
use bitcoin::hashes::{sha256, Hash};
use bitcoin::{Address, Network, ScriptBuf, Transaction};
use lazswap_taker::protocol2::{Seller, SellerVisit, Take, Taker, Terms, CLAIM_MARGIN_SECS};
use lazswap_taker::sign::{self, Chain};
use lazswap_taker::swap2;
use lazswap_taker::wallet::{self, Utxo};
use serde_json::{json, Value};

const AUTH: &str = "Basic bGF6c3dhcDpyZWd0ZXN0";
const FEE_RATE: u64 = 2000;

struct Node {
    chain: Chain,
    url: String,
}

impl Node {
    fn of(chain: Chain) -> Option<Self> {
        let var = if chain == Chain::Btc { "LAZSWAP_BTC_RPC" } else { "LAZSWAP_XBT_RPC" };
        std::env::var(var).ok().map(|url| Node { chain, url: format!("{url}/wallet/funds") })
    }

    fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let reply = ureq::post(&self.url).set("Authorization", AUTH).send_json(json!({"method": method, "params": params, "id": 1}));
        let body: Value = match reply {
            Ok(r) => r.into_json().unwrap(),
            Err(ureq::Error::Status(_, r)) => r.into_json().unwrap(),
            Err(e) => panic!("{method}: {e}"),
        };
        if body["error"].is_null() { Ok(body["result"].clone()) } else { Err(body["error"]["message"].as_str().unwrap_or("").to_string()) }
    }

    fn rpc(&self, method: &str, params: Value) -> Value {
        self.call(method, params).unwrap_or_else(|e| panic!("{:?} {method}: {e}", self.chain))
    }

    fn mine(&self, blocks: u32) -> Vec<String> {
        let to = self.rpc("getnewaddress", json!([]));
        serde_json::from_value(self.rpc("generatetoaddress", json!([blocks, to]))).unwrap()
    }

    fn time(&self) -> u32 {
        self.rpc("getblockchaininfo", json!([]))["time"].as_u64().unwrap() as u32
    }

    fn mtp(&self) -> u32 {
        self.rpc("getblockchaininfo", json!([]))["mediantime"].as_u64().unwrap() as u32
    }

    /// Sets the node's clock and mines `blocks` blocks stamped with it.
    fn clock(&self, to: u32, blocks: u32) {
        self.rpc("setmocktime", json!([to]));
        if blocks > 0 {
            self.mine(blocks);
        }
    }

    /// A confirmed coin of `sats` at `key`'s address.
    fn coin(&self, key: &[u8; 32], sats: u64) -> Utxo {
        let spk = sign::p2wpkh_script(&sign::pubkey(key).unwrap());
        let address = Address::from_script(&spk, Network::Regtest).unwrap().to_string();
        let txid = self.rpc("sendtoaddress", json!([address, sats as f64 / 1e8]));
        self.mine(1);
        let tx: Transaction = deserialize(&hex::decode(self.rpc("getrawtransaction", json!([txid])).as_str().unwrap()).unwrap()).unwrap();
        Utxo { txid: tx.compute_txid(), vout: tx.output.iter().position(|o| o.script_pubkey == spk).unwrap() as u32, value: sats }
    }

    fn send(&self, tx: &Transaction) -> String {
        self.rpc("sendrawtransaction", json!([hex::encode(serialize(tx)), 0])).as_str().unwrap().to_string()
    }

    /// Why the node refuses the transaction, or None if it would take it.
    fn refuses(&self, tx: &Transaction) -> Option<String> {
        let r = self.rpc("testmempoolaccept", json!([[hex::encode(serialize(tx))], 0]));
        (r[0]["allowed"] != true).then(|| r[0]["reject-reason"].as_str().unwrap_or("").to_string())
    }

    fn confirmations(&self, txid: &str) -> u64 {
        self.call("getrawtransaction", json!([txid, true])).map(|t| t["confirmations"].as_u64().unwrap_or(0)).unwrap_or(0)
    }

    fn known(&self, txid: &str) -> bool {
        self.call("getrawtransaction", json!([txid])).is_ok()
    }
}

fn key(label: &str) -> [u8; 32] {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    sha256::Hash::hash(format!("lazswap attacks {label} {nanos} {}", std::process::id()).as_bytes()).to_byte_array()
}

fn script(label: &str) -> ScriptBuf {
    sign::p2wpkh_script(&sign::pubkey(&key(label)).unwrap())
}

/// A swap up to the point where both locks are confirmed, set up honestly.
struct Swap {
    terms: Terms,
    kt: [u8; 32],
    funder: [u8; 32],
    funding: Utxo,
    taker: Taker,
    take: Take,
    lock_a_tx: Transaction,
    refund_a_tx: Transaction,
    visit: SellerVisit,
    taker_recv: ScriptBuf,
}

/// Both nodes' clocks are put at one time first, as honest chains' are.
fn sync(a: &Node, b: &Node) -> u32 {
    let now = a.time().max(b.time()) + 10;
    a.clock(now, 12);
    b.clock(now, 12);
    now
}

fn setup(a: &Node, b: &Node, lock_a_confirmations: u32) -> Swap {
    let now = sync(a, b);
    let terms = Terms { chain_a: a.chain, chain_b: b.chain, amount_a: 30_000_000, amount_b: 80_000_000, fee_rate_a: FEE_RATE, fee_rate_b: FEE_RATE, service_fee: None };
    let (kt, funder, deposit) = (key("kt"), key("funder"), key("deposit"));
    let mut seller = Seller::new(terms.clone(), key("ks"), script("seller recv"), script("seller refund")).unwrap();
    let deposit_coin = b.coin(&deposit, terms.amount_b + 10_000);
    let taker_recv = script("taker recv");
    let taker = Taker::new(terms.clone(), kt, key("y"), seller.listing().unwrap(), taker_recv.clone(), script("taker refund"), now).unwrap();
    // Lock A is paid from a key of the taker's own, so that the taker can also double-spend it.
    let funding = a.coin(&funder, terms.amount_a + 50_000);
    let lock_a_tx = wallet::pay(a.chain, &funder, &[funding.clone()], taker.lock_a_script().unwrap().to_p2wsh(), terms.amount_a, FEE_RATE, script("taker change")).unwrap();
    a.send(&lock_a_tx);
    a.mine(lock_a_confirmations);
    let (take, refund_a_tx) = taker.take(&lock_a_tx).unwrap();
    let visit = seller.lock(&take, &deposit, &[deposit_coin], now).unwrap();
    b.send(&visit.lock_b_tx);
    b.mine(1);
    Swap { terms, kt, funder, funding, taker, take, lock_a_tx, refund_a_tx, visit, taker_recv }
}

fn nodes() -> Option<(Node, Node)> {
    match (Node::of(Chain::Btc), Node::of(Chain::Xbt)) {
        (Some(btc), Some(xbt)) => Some((btc, xbt)),
        _ => {
            eprintln!("skipped: LAZSWAP_BTC_RPC and LAZSWAP_XBT_RPC are not set");
            None
        }
    }
}

fn both_ways(run: impl Fn(&Node, &Node)) {
    let Some((btc, xbt)) = nodes() else { return };
    // LAZSWAP_A=btc or xbt runs one direction only (chain A is where the payout is), for tests
    // that leave a node's mempool unusable for a second run.
    let only = std::env::var("LAZSWAP_A").ok();
    if only.as_deref() != Some("xbt") {
        run(&btc, &xbt);
    }
    if only.as_deref() != Some("btc") {
        run(&xbt, &btc);
    }
}

/// U1. Chain B stops making blocks; chain A goes on. Past tA the taker refunds lock A, and lock
/// B is still claimable: the seller's refund is not valid, because chain B's clock never moved.
#[test]
fn u1_a_stalled_chain_b_lets_the_taker_have_both() {
    both_ways(|a, b| {
        let s = setup(a, b, 1);
        // Only chain A's clock passes tA. Chain B stays where it was.
        a.clock(s.take.refund_a_time + 1, 12);
        assert!(a.mtp() > s.take.refund_a_time && b.mtp() < s.visit.locked.refund_b_time);
        let refund_a = a.send(&s.refund_a_tx);
        a.mine(1);
        let why = b.refuses(&s.visit.refund_b_tx).expect("the seller's refund is not valid on a stalled chain");
        // The taker's own page would refuse to claim this late; a malicious taker's code does not ask.
        let claim_b = s.taker.claim(&s.visit.locked, s.visit.locked.refund_b_time - CLAIM_MARGIN_SECS).unwrap();
        let claim_txid = b.send(&claim_b);
        b.mine(1);
        let payout = s.visit.finisher.finish(&claim_b).unwrap();
        let payout_refused = a.refuses(&payout).expect("lock A is gone");
        println!("U1 {:?}->{:?}: taker refunded A {refund_a} ({} conf) AND claimed B {claim_txid} ({} conf); seller's refund refused: {why}; seller's payout refused: {payout_refused}",
            a.chain, b.chain, a.confirmations(&refund_a), b.confirmations(&claim_txid));
        assert!(why.contains("non-final"));
        assert_eq!(a.confirmations(&refund_a), 1);
        assert_eq!(b.confirmations(&claim_txid), 1);
    });
}

/// U1, the other half: how far ahead of real time a miner can make a refund valid. A block
/// stamped more than two hours ahead is refused; six of eleven stamped just under two hours
/// ahead move the median, and the seller's refund is then valid about two hours early. The
/// taker's claim margin (three hours) has to be more than that.
#[test]
fn u1_timestamps_can_run_two_hours_ahead_and_no_more() {
    both_ways(|a, b| {
        let s = setup(a, b, 1);
        let tb = s.visit.locked.refund_b_time;
        // Real time: just under two hours before tB. A block stamped at tB + 1 is within the limit.
        let real = tb - 7190;
        b.clock(real, 0);
        assert!(b.refuses(&s.visit.refund_b_tx).unwrap().contains("non-final"), "not valid yet");
        // A block stamped more than two hours ahead of the node's clock: built without being
        // submitted, then offered to the node once its clock is right again.
        let offer = |stamp: u32| {
            b.rpc("setmocktime", json!([stamp]));
            let to = b.rpc("getnewaddress", json!([]));
            let made = b.rpc("generateblock", json!([to, [], false]));
            b.rpc("setmocktime", json!([real]));
            b.call("submitblock", json!([made["hex"]])).map(|v| v.as_str().unwrap_or("accepted").to_string()).unwrap_or_else(|e| e)
        };
        let too_far = offer(real + 7300);
        // Six blocks stamped at tB + 1, which is less than two hours ahead of real time, each
        // offered to the node at the real time.
        let near: Vec<String> = (0..6).map(|_| offer(tb + 1)).collect();
        let early = b.refuses(&s.visit.refund_b_tx);
        println!("timestamps {:?}: a block stamped 7300 s ahead: {too_far}; six blocks stamped {} s ahead: {:?}; the seller's refund is then {} at real time tB - 7190 s (median {}, tB {tb})",
            b.chain, tb + 1 - real, near[0], if early.is_none() { "ACCEPTED" } else { "refused" }, b.mtp());
        assert_eq!(too_far, "time-too-new", "a block more than two hours ahead is not accepted");
        assert!(near.iter().all(|v| v == "accepted"), "{near:?}");
        assert!(early.is_none(), "six of eleven blocks under two hours ahead make the refund valid early");
        assert!(CLAIM_MARGIN_SECS > 7200 + 600, "the claim margin exceeds what timestamps can be shifted by");
        // Clean up: back to a common clock for the next test.
        b.rpc("setmocktime", json!([tb + 2]));
        let _ = a;
    });
}

/// U2. The payout to the seller sits unconfirmed until tA. The taker then re-signs its refund
/// at a higher fee. Whether that replaces the payout is the node's policy to say.
#[test]
fn u2_a_stuck_payout_can_be_outbid_after_ta() {
    both_ways(|a, b| {
        let s = setup(a, b, 1);
        let claim_b = s.taker.claim(&s.visit.locked, a.time()).unwrap();
        b.send(&claim_b);
        b.mine(1);
        let payout = s.visit.finisher.finish(&claim_b).unwrap();
        let payout_txid = a.send(&payout);
        // Nobody mines it. Time passes tA on both chains (blocks are made, without the payout).
        a.rpc("setmocktime", json!([s.take.refund_a_time + 1]));
        for _ in 0..12 {
            let to = a.rpc("getnewaddress", json!([]));
            a.rpc("generateblock", json!([to, []]));
        }
        assert!(a.mtp() > s.take.refund_a_time);
        assert_eq!(a.confirmations(&payout_txid), 0);
        // The taker's refund at five times the fee.
        let script_a = s.taker.lock_a_script().unwrap();
        let mut refund = swap2::refund_tx(&s.lock_a_tx, &script_a, s.take.refund_a_time, script("thief"), FEE_RATE * 5).unwrap();
        let hash = a.chain.sighash_p2wsh(&refund, &script_a, s.terms.amount_a).unwrap();
        refund.input[0].witness = swap2::refund_witness(&a.chain.sign(&s.kt, &hash).unwrap(), &script_a);
        let verdict = a.refuses(&refund);
        let outcome = match &verdict {
            None => { let id = a.send(&refund); a.mine(1); format!("REPLACED the payout: refund {id} confirmed ({}), payout known: {}", a.confirmations(&id), a.known(&payout_txid)) }
            Some(why) => { a.mine(1); format!("refused ({why}); payout confirmed: {}", a.confirmations(&payout_txid)) }
        };
        println!("U2 {:?}: payout {payout_txid} unconfirmed at tA; taker's higher-fee refund: {outcome}", a.chain);
        // And the seller's remedy while it waits: a child that pays for its parent.
        let _ = b;
    });
}

/// U2, the first remedy: the ladder. The payout at the agreed fee is published and not mined.
/// Whoever holds the finisher publishes the same payout at the next fee; the node replaces
/// the first with it, and again with the last. Each pays the seller's address; one confirms.
#[test]
fn u2_a_stuck_payout_is_replaced_up_the_ladder() {
    both_ways(|a, b| {
        let s = setup(a, b, 1);
        let claim_b = s.taker.claim(&s.visit.locked, a.time()).unwrap();
        b.send(&claim_b);
        b.mine(1);
        let ladder = s.visit.finisher.finish_all(&claim_b).unwrap();
        assert_eq!(ladder.len(), 3);
        let mut ids: Vec<String> = Vec::new();
        for (n, payout) in ladder.iter().enumerate() {
            if n > 0 {
                // The step below is still unconfirmed; a lower step can no longer be sent.
                assert_eq!(a.confirmations(&ids[n - 1]), 0);
            }
            assert_eq!(a.refuses(payout), None, "step {n}");
            ids.push(a.send(payout));
            if n > 0 {
                assert!(!a.known(&ids[n - 1]), "step {} was replaced", n - 1);
                assert!(a.refuses(&ladder[n - 1]).is_some(), "the lower step cannot replace the higher");
            }
        }
        a.mine(1);
        let fees: Vec<u64> = ladder.iter().map(|t| s.terms.amount_a - t.output[0].value.to_sat()).collect();
        println!("U2 ladder {:?}: payout {} ({} sats fee) replaced by {} ({} sats) replaced by {} ({} sats), which confirmed ({} conf)",
            a.chain, ids[0], fees[0], ids[1], fees[1], ids[2], fees[2], a.confirmations(&ids[2]));
        assert_eq!(a.confirmations(&ids[2]), 1);
        // The taker's refund has nothing left to spend, at any fee.
        a.clock(s.take.refund_a_time + 1, 12);
        assert!(a.refuses(&s.refund_a_tx).is_some());
    });
}

/// U2 for the buyer: the claim's own ladder. The claim at the agreed fee is published and not
/// mined; the buyer publishes the same claim at the next fee, and the next. The node replaces
/// each with the one above. The secret was out from the first: whichever version is seen, in a
/// mempool or a block, gives the finisher the same payout for the seller.
#[test]
fn u2_a_stuck_claim_is_replaced_up_its_ladder_and_the_seller_is_still_paid() {
    both_ways(|a, b| {
        let s = setup(a, b, 1);
        let claims = s.taker.claim_all(&s.visit.locked, a.time()).unwrap();
        assert_eq!(claims.len(), 3);
        let payouts: Vec<Transaction> = claims.iter().map(|c| s.visit.finisher.finish(c).unwrap()).collect();
        assert!(payouts.iter().all(|p| *p == payouts[0]), "one payout, whichever claim shows the secret");
        let mut ids: Vec<String> = Vec::new();
        for (n, claim) in claims.iter().enumerate() {
            assert_eq!(b.refuses(claim), None, "step {n}");
            ids.push(b.send(claim));
            if n > 0 {
                assert!(!b.known(&ids[n - 1]), "step {} was replaced", n - 1);
                assert!(b.refuses(&claims[n - 1]).is_some(), "the lower step cannot replace the higher");
            }
        }
        // The seller's payout, made from the first claim seen, is good though that claim was replaced.
        let payout = a.send(&payouts[0]);
        b.mine(1);
        a.mine(1);
        let fees: Vec<u64> = claims.iter().map(|t| s.terms.amount_b - t.output[0].value.to_sat()).collect();
        println!("U2 claim ladder {:?}: claim {} ({} sats fee) replaced by {} ({} sats) replaced by {} ({} sats), which confirmed ({} conf); payout {payout} to the seller confirmed ({} conf)",
            b.chain, ids[0], fees[0], ids[1], fees[1], ids[2], fees[2], b.confirmations(&ids[2]), a.confirmations(&payout));
        assert_eq!((b.confirmations(&ids[2]), a.confirmations(&payout)), (1, 1));
        // The seller's refund of lock B has nothing left to spend.
        b.clock(s.visit.locked.refund_b_time + 1, 12);
        assert!(b.refuses(&s.visit.refund_b_tx).is_some());
    });
}

/// U2 under real pressure. Needs nodes whose blocks are small (`LAZSWAP_NODE_ARGS=-blockmaxweight=12000`,
/// see scripts/regtest-nodes.sh) and `LAZSWAP_SMALL_BLOCKS=1`: then a few dozen ordinary
/// payments at 5 sat/vB are more than a block holds, and it is the node's own block building,
/// not this test, that leaves the 2 sat/vB payout out. The payout at the next step of the
/// ladder (6 sat/vB) outbids the crowd and is mined.
#[test]
fn u2_a_fee_spike_leaves_the_payout_out_until_it_moves_up_the_ladder() {
    if std::env::var("LAZSWAP_SMALL_BLOCKS").is_err() {
        eprintln!("skipped: LAZSWAP_SMALL_BLOCKS is not set (needs nodes started with a small -blockmaxweight)");
        return;
    }
    both_ways(|a, b| {
        let s = setup(a, b, 1);
        let claim_b = s.taker.claim(&s.visit.locked, a.time()).unwrap();
        b.send(&claim_b);
        b.mine(1);
        let ladder = s.visit.finisher.finish_all(&claim_b).unwrap();
        let low = ladder[0].compute_txid().to_string();
        // The crowd: 160 one-input payments at 5 sat/vB, 40 more before each block. Each is
        // smaller than the payout, so that the node cannot slip the payout into space left over
        // at the end of a block (which it does when it can: block building takes whatever
        // still fits). Their coins are made first, eight to a transaction, and confirmed.
        let keys: Vec<[u8; 32]> = (0..160).map(|n| key(&format!("crowd {n}"))).collect();
        let mut coins = Vec::new();
        for batch in keys.chunks(8) {
            let outs: serde_json::Map<String, Value> = batch.iter().map(|k| {
                let spk = sign::p2wpkh_script(&sign::pubkey(k).unwrap());
                (Address::from_script(&spk, Network::Regtest).unwrap().to_string(), json!(0.001))
            }).collect();
            let txid = a.rpc("sendmany", json!(["", outs]));
            a.mine(1);
            assert_eq!(a.confirmations(txid.as_str().unwrap()), 1, "the coins for the crowd fit in a block");
            let tx: Transaction = deserialize(&hex::decode(a.rpc("getrawtransaction", json!([txid])).as_str().unwrap()).unwrap()).unwrap();
            for k in batch {
                let spk = sign::p2wpkh_script(&sign::pubkey(k).unwrap());
                let vout = tx.output.iter().position(|o| o.script_pubkey == spk).unwrap() as u32;
                coins.push((*k, Utxo { txid: tx.compute_txid(), vout, value: 100_000 }));
            }
        }
        assert_eq!(a.confirmations(&a.send(&ladder[0])), 0);
        let coins = std::cell::RefCell::new(coins);
        let crowd = |n: usize| {
            for _ in 0..n {
                let (k, coin) = coins.borrow_mut().pop().unwrap();
                let tx = wallet::sweep(a.chain, &k, &[coin], script("crowd out"), 5000).unwrap();
                assert!(tx.vsize() < ladder[0].vsize());
                a.send(&tx);
            }
        };
        let mut left_out = Vec::new();
        for _ in 0..3 {
            crowd(40);
            let block = a.mine(1).remove(0);
            let mined = a.rpc("getblock", json!([block, 1]));
            left_out.push((mined["nTx"].as_u64().unwrap(), mined["weight"].as_u64().unwrap(), a.confirmations(&low)));
        }
        let waiting = a.rpc("getmempoolinfo", json!([]))["size"].as_u64().unwrap();
        if left_out.iter().any(|(_, _, conf)| *conf > 0) {
            // The XBT node (Bitcoin Knots) by default fills the first 100,000 bytes of a block by
            // coin age and value, not by fee (-blockprioritysize). A payout spends a large coin,
            // so there it can be mined ahead of a crowd that pays more. Bitcoin Core has no such rule.
            println!("U2 fee spike {:?}: payout {low} at 2 sat/vB was MINED despite {waiting} transactions waiting at 5 sat/vB (transactions, weight, payout confirmations per block: {left_out:?}): the node did not order this block by fee alone", a.chain);
            assert!(a.chain == Chain::Xbt && std::env::var("LAZSWAP_XBT_FEE_ONLY").is_err(), "a node that orders by fee mined the low payout past the crowd: {left_out:?}");
            return;
        }
        assert!(a.known(&low), "it is still waiting in the mempool");
        // Up one step: the node takes it in place of the first, and its next block includes it.
        assert_eq!(a.refuses(&ladder[1]), None);
        let high = a.send(&ladder[1]);
        crowd(40);
        let block = a.mine(1).remove(0);
        let mined = a.rpc("getblock", json!([block, 1]));
        println!("U2 fee spike {:?}: payout {low} at 2 sat/vB left out of 3 blocks in a row (transactions, weight per block: {:?}; {waiting} still waiting); the 6 sat/vB step {high} was mined in the next block ({} transactions, {} conf)",
            a.chain, left_out.iter().map(|(n, w, _)| (*n, *w)).collect::<Vec<_>>(), mined["nTx"], a.confirmations(&high));
        assert_eq!(a.confirmations(&high), 1);
        assert!(!a.known(&low));
        // Clear the crowd so the next test starts from an empty mempool.
        for _ in 0..40 {
            if a.rpc("getmempoolinfo", json!([]))["size"].as_u64().unwrap() == 0 {
                break;
            }
            a.mine(1);
        }
    });
}

/// U2: eviction. Needs nodes with a small mempool (`LAZSWAP_NODE_ARGS="-maxmempool=5 -blockmaxweight=12000"`)
/// and `LAZSWAP_SMALL_MEMPOOL=1`. The payout waits at 2 sat/vB while large transactions at
/// 8 sat/vB fill the node's memory. The node throws the payout out and raises the fee below
/// which it takes nothing. What the ladder can then do is the node's to say, step by step.
#[test]
fn u2_a_full_mempool_evicts_the_payout_and_the_ladder_gets_back_in() {
    if std::env::var("LAZSWAP_SMALL_MEMPOOL").is_err() {
        eprintln!("skipped: LAZSWAP_SMALL_MEMPOOL is not set (needs nodes started with -maxmempool=5)");
        return;
    }
    both_ways(|a, b| {
        let s = setup(a, b, 1);
        let claim_b = s.taker.claim(&s.visit.locked, a.time()).unwrap();
        b.send(&claim_b);
        b.mine(1);
        let ladder = s.visit.finisher.finish_all(&claim_b).unwrap();
        let low = a.send(&ladder[0]);
        // Transactions of about 78,000 vbytes each (2,500 outputs), at 8 sat/vB.
        let mut n = 0u32;
        let mut filled = 0;
        while a.known(&low) && filled < 120 {
            let outs: serde_json::Map<String, Value> = (0..2500).map(|_| {
                n += 1;
                let spk = sign::p2wpkh_script(&sign::pubkey(&key(&format!("flood {n}"))).unwrap());
                (Address::from_script(&spk, Network::Regtest).unwrap().to_string(), json!(0.00001))
            }).collect();
            a.rpc("sendmany", json!(["", outs, 0, "", [], true, null, "unset", 8]));
            filled += 1;
        }
        let info = a.rpc("getmempoolinfo", json!([]));
        let floor = (info["mempoolminfee"].as_f64().unwrap() * 1e5 * 100.0).round() / 100.0;
        assert!(!a.known(&low), "the payout was not evicted after {filled} large transactions: {info}");
        let verdicts: Vec<String> = ladder.iter().enumerate().map(|(i, t)| {
            let rate = (s.terms.amount_a - t.output[0].value.to_sat()) as f64 / t.vsize() as f64;
            format!("step {} at {rate:.1} sat/vB: {}", i + 1, a.refuses(t).map_or("accepted".into(), |why| format!("refused ({why})")))
        }).collect();
        println!("U2 eviction {:?}: after {filled} transactions of ~78 kvB at 8 sat/vB ({} bytes of {} in use) the node evicted payout {low} and takes nothing under {floor} sat/vB. The ladder now: {}",
            a.chain, info["usage"], info["maxmempool"], verdicts.join("; "));
        assert!(a.refuses(&ladder[0]).is_some(), "the evicted payout is not taken back at its old fee");
        assert_eq!(a.refuses(&ladder[2]), None, "the highest step is above the floor");
        let top = a.send(&ladder[2]);
        // Blocks here are small, so the crowd takes long to clear; the top step outbids it.
        a.mine(1);
        println!("U2 eviction {:?}: the top step {top} was mined in the next block ({} conf)", a.chain, a.confirmations(&top));
        assert_eq!(a.confirmations(&top), 1);
        // Leave the node as it was found: the crowd is dropped by restarting the pair, not mined here.
    });
}

/// U2: eviction from a mempool of the default size, on nodes with default settings
/// (`LAZSWAP_FULL_MEMPOOL=1`; about twenty minutes a node). The same as the small-mempool test,
/// with nothing about the node changed. The flood is made and signed by the test from coins
/// the node's wallet does not own (one confirmed coin each), so that the wallet never tracks a
/// transaction the node later evicts: with wallet-made floods the node's wallet failed
/// (`sendmany: map::at`) before the payout was evicted. 78,000-vbyte transactions at 8 sat/vB
/// are added until the node, at its own 300 MB limit, throws the 2 sat/vB payout out.
/// Result 2026-12-02 on BTC: docs/attacks-on-nodes.txt. The second direction (XBT) needs the BTC
/// mempool emptied first (fresh nodes between directions); not yet run.
#[test]
fn u2_a_default_size_mempool_filled_to_its_limit_evicts_the_payout_and_the_ladder_gets_back_in() {
    if std::env::var("LAZSWAP_FULL_MEMPOOL").is_err() {
        eprintln!("skipped: LAZSWAP_FULL_MEMPOOL is not set (fills a 300 MB mempool: slow)");
        return;
    }
    both_ways(|a, b| {
        // 2,700 confirmed coins of 0.5, each at a key of the test's own, paid by the wallet
        // before anything is evicted.
        let mut coins: Vec<([u8; 32], Utxo)> = Vec::new();
        for round in 0..27 {
            let keys: Vec<[u8; 32]> = (0..100).map(|i| key(&format!("flood source {round} {i}"))).collect();
            let by_address: std::collections::HashMap<String, [u8; 32]> = keys.iter().map(|k| (address_of(k), *k)).collect();
            let outs: serde_json::Map<String, Value> = by_address.keys().map(|addr| (addr.clone(), json!(0.5))).collect();
            let txid = a.rpc("sendmany", json!(["", outs])).as_str().unwrap().to_string();
            let tx = a.rpc("getrawtransaction", json!([txid, true]));
            for o in tx["vout"].as_array().unwrap() {
                if let Some(k) = o["scriptPubKey"]["address"].as_str().and_then(|addr| by_address.get(addr)) {
                    coins.push((*k, Utxo { txid: txid.parse().unwrap(), vout: o["n"].as_u64().unwrap() as u32, value: 50_000_000 }));
                }
            }
        }
        // 2,400 transactions of ~78 kvB were found to fill a 300 MB mempool to only 290 MB.
        assert_eq!(coins.len(), 2700);
        a.mine(1);
        let s = setup(a, b, 1);
        let claim_b = s.taker.claim(&s.visit.locked, a.time()).unwrap();
        b.send(&claim_b);
        b.mine(1);
        let ladder = s.visit.finisher.finish_all(&claim_b).unwrap();
        let low = a.send(&ladder[0]);
        let limit = a.rpc("getmempoolinfo", json!([]))["maxmempool"].as_u64().unwrap();
        assert_eq!(limit, 300_000_000, "the node's own default");
        let mut filled = 0;
        for (k, coin) in &coins {
            if !a.known(&low) {
                break;
            }
            a.send(&flood_tx(a.chain, k, coin, 2500, 8));
            filled += 1;
        }
        let info = a.rpc("getmempoolinfo", json!([]));
        let floor = (info["mempoolminfee"].as_f64().unwrap() * 1e5 * 100.0).round() / 100.0;
        assert!(!a.known(&low), "the payout was not evicted after {filled} large transactions: {info}");
        let verdicts: Vec<String> = ladder.iter().enumerate().map(|(i, t)| {
            let rate = (s.terms.amount_a - t.output[0].value.to_sat()) as f64 / t.vsize() as f64;
            format!("step {} at {rate:.1} sat/vB: {}", i + 1, a.refuses(t).map_or("accepted".into(), |why| format!("refused ({why})")))
        }).collect();
        println!("U2 default mempool {:?}: after {filled} transactions of ~78 kvB at 8 sat/vB ({} transactions, {} bytes of {limit} in use) the node evicted payout {low} and takes nothing under {floor} sat/vB. The ladder now: {}",
            a.chain, info["size"], info["usage"], verdicts.join("; "));
        assert!(a.refuses(&ladder[0]).is_some());
        assert_eq!(a.refuses(&ladder[2]), None, "the highest step is above the floor");
        let top = a.send(&ladder[2]);
        let block = a.mine(1).remove(0);
        let mined = a.rpc("getblock", json!([block, 1]));
        println!("U2 default mempool {:?}: the top step {top} was mined in the next block ({} transactions, weight {}; {} conf)", a.chain, mined["nTx"], mined["weight"], a.confirmations(&top));
        assert_eq!(a.confirmations(&top), 1);
    });
}

fn address_of(k: &[u8; 32]) -> String {
    Address::from_script(&sign::p2wpkh_script(&sign::pubkey(k).unwrap()), Network::Regtest).unwrap().to_string()
}

/// One large transaction the node's wallet knows nothing of: `coin`, at `k`'s address, to
/// `outputs` outputs of 1,000 sats and the change, all back to `k`, at `rate` sat/vB.
fn flood_tx(chain: Chain, k: &[u8; 32], coin: &Utxo, outputs: usize, rate: u64) -> Transaction {
    use bitcoin::{absolute::LockTime, transaction::Version, Amount, OutPoint, Sequence, TxIn, TxOut, Witness};
    let pubkey = sign::pubkey(k).unwrap();
    let spk = sign::p2wpkh_script(&pubkey);
    let mut tx = Transaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: vec![TxIn { previous_output: OutPoint { txid: coin.txid, vout: coin.vout }, script_sig: ScriptBuf::new(), sequence: Sequence::ENABLE_RBF_NO_LOCKTIME, witness: Witness::new() }],
        output: (0..=outputs).map(|_| TxOut { value: Amount::from_sat(1000), script_pubkey: spk.clone() }).collect(),
    };
    let spent = [TxOut { value: Amount::from_sat(coin.value), script_pubkey: spk.clone() }];
    let signed = |tx: &mut Transaction| {
        let hash = chain.sighash_p2wpkh_input(tx, 0, &pubkey, &spent).unwrap();
        tx.input[0].witness = sign::p2wpkh_witness(&chain.sign(k, &hash).unwrap(), &pubkey);
    };
    signed(&mut tx);
    let fee = rate * tx.vsize() as u64 + 100;
    tx.output[outputs].value = Amount::from_sat(coin.value - 1000 * outputs as u64 - fee);
    signed(&mut tx);
    tx
}

/// Pinning. A transaction is "pinned" when someone hangs descendants on it so that replacing
/// it costs more than the replacement pays. Who can hang anything on the payout? Its one
/// output pays the seller, so: only the seller. The buyer, the server and strangers cannot,
/// and the node says so. The seller's own child does pin the ladder (the node refuses a
/// higher step that pays less than parent and child together), but that child is the seller
/// paying for its own payout, and the pair confirms.
#[test]
fn nobody_but_the_seller_can_pin_the_payout() {
    both_ways(|a, b| {
        let seller_key = key("seller wallet");
        let seller_spk = sign::p2wpkh_script(&sign::pubkey(&seller_key).unwrap());
        let now = sync(a, b);
        let terms = Terms { chain_a: a.chain, chain_b: b.chain, amount_a: 30_000_000, amount_b: 80_000_000, fee_rate_a: FEE_RATE, fee_rate_b: FEE_RATE, service_fee: None };
        let (funder, deposit) = (key("funder"), key("deposit"));
        let mut seller = Seller::new(terms.clone(), key("ks"), seller_spk.clone(), script("seller refund")).unwrap();
        let deposit_coin = b.coin(&deposit, terms.amount_b + 10_000);
        let taker_key = key("kt");
        let taker = Taker::new(terms.clone(), taker_key, key("y"), seller.listing().unwrap(), script("taker recv"), script("taker refund"), now).unwrap();
        let funding = a.coin(&funder, terms.amount_a + 50_000);
        let lock_a_tx = wallet::pay(a.chain, &funder, &[funding], taker.lock_a_script().unwrap().to_p2wsh(), terms.amount_a, FEE_RATE, script("change")).unwrap();
        a.send(&lock_a_tx);
        a.mine(1);
        let (take, _) = taker.take(&lock_a_tx).unwrap();
        let visit = seller.lock(&take, &deposit, &[deposit_coin], now).unwrap();
        b.send(&visit.lock_b_tx);
        b.mine(1);
        let claim_b = taker.claim(&visit.locked, now).unwrap();
        b.send(&claim_b);
        let ladder = visit.finisher.finish_all(&claim_b).unwrap();
        let payout = a.send(&ladder[0]);
        let coin = Utxo { txid: ladder[0].compute_txid(), vout: 0, value: ladder[0].output[0].value.to_sat() };
        // The buyer (or anyone without the seller's key) tries to spend the payout's output.
        let by_buyer = wallet::sweep(a.chain, &taker_key, &[coin.clone()], script("pin"), 50_000).unwrap();
        let why = a.refuses(&by_buyer).expect("only the seller's key spends the payout's output");
        // The seller's own child, paying 40 sat/vB.
        let child = wallet::sweep(a.chain, &seller_key, &[coin], script("seller elsewhere"), 40_000).unwrap();
        let child_txid = a.send(&child);
        let child_fee = ladder[0].output[0].value.to_sat() - child.output[0].value.to_sat();
        let steps: Vec<String> = ladder.iter().skip(1).enumerate().map(|(i, t)| {
            let fee = terms.amount_a - t.output[0].value.to_sat();
            format!("step {} ({fee} sats): {}", i + 2, a.refuses(t).map_or("accepted".into(), |w| format!("refused ({w})")))
        }).collect();
        a.mine(1);
        println!("pinning {:?}: a child of payout {payout} signed by the buyer's key: refused ({why}). The seller's own child {child_txid} ({child_fee} sats): accepted; against parent and child the ladder: {}. Mined: payout {} conf, child {} conf",
            a.chain, steps.join("; "), a.confirmations(&payout), a.confirmations(&child_txid));
        assert_eq!((a.confirmations(&payout), a.confirmations(&child_txid)), (1, 1));
    });
}

/// U2, the second remedy. A payout that pays too little to be mined can be pulled in by the seller's
/// own wallet spending its output with a higher fee. The node takes the pair.
#[test]
fn u2_the_seller_can_bump_its_payout_with_a_child() {
    both_ways(|a, b| {
        let seller_key = key("seller wallet");
        let seller_spk = sign::p2wpkh_script(&sign::pubkey(&seller_key).unwrap());
        // As setup(), with the seller's address one whose key this test holds.
        let now = sync(a, b);
        let terms = Terms { chain_a: a.chain, chain_b: b.chain, amount_a: 30_000_000, amount_b: 80_000_000, fee_rate_a: 1000, fee_rate_b: FEE_RATE, service_fee: None };
        let (funder, deposit) = (key("funder"), key("deposit"));
        let mut seller = Seller::new(terms.clone(), key("ks"), seller_spk.clone(), script("seller refund")).unwrap();
        let deposit_coin = b.coin(&deposit, terms.amount_b + 10_000);
        let taker = Taker::new(terms.clone(), key("kt"), key("y"), seller.listing().unwrap(), script("taker recv"), script("taker refund"), now).unwrap();
        let funding = a.coin(&funder, terms.amount_a + 50_000);
        let lock_a_tx = wallet::pay(a.chain, &funder, &[funding], taker.lock_a_script().unwrap().to_p2wsh(), terms.amount_a, FEE_RATE, script("change")).unwrap();
        a.send(&lock_a_tx);
        a.mine(1);
        let (take, _) = taker.take(&lock_a_tx).unwrap();
        let visit = seller.lock(&take, &deposit, &[deposit_coin], now).unwrap();
        b.send(&visit.lock_b_tx);
        b.mine(1);
        let claim_b = taker.claim(&visit.locked, now).unwrap();
        b.send(&claim_b);
        let payout = visit.finisher.finish(&claim_b).unwrap();
        let payout_txid = a.send(&payout);
        let coin = Utxo { txid: payout.compute_txid(), vout: 0, value: payout.output[0].value.to_sat() };
        let child = wallet::sweep(a.chain, &seller_key, &[coin], script("seller elsewhere"), 60_000).unwrap();
        let child_txid = a.send(&child);
        a.mine(1);
        println!("U2 remedy {:?}: payout {payout_txid} (1 sat/vB) pulled in by child {child_txid} (60 sat/vB): {} and {} confirmations", a.chain, a.confirmations(&payout_txid), a.confirmations(&child_txid));
        assert_eq!((a.confirmations(&payout_txid), a.confirmations(&child_txid)), (1, 1));
    });
}

/// U3. A payment that is only in the mempool can be replaced by its sender. The seller's page
/// asks for confirmations for this reason; here is the node agreeing that it must.
#[test]
fn u3_an_unconfirmed_payment_to_lock_a_can_be_replaced() {
    both_ways(|a, _b| {
        let now = a.time();
        let terms = Terms { chain_a: a.chain, chain_b: if a.chain == Chain::Btc { Chain::Xbt } else { Chain::Btc }, amount_a: 30_000_000, amount_b: 80_000_000, fee_rate_a: FEE_RATE, fee_rate_b: FEE_RATE, service_fee: None };
        let seller = Seller::new(terms.clone(), key("ks"), script("r"), script("f")).unwrap();
        let taker = Taker::new(terms.clone(), key("kt"), key("y"), seller.listing().unwrap(), script("tr"), script("tf"), now).unwrap();
        let funder = key("funder");
        let funding = a.coin(&funder, terms.amount_a + 50_000);
        let lock_spk = taker.lock_a_script().unwrap().to_p2wsh();
        let lock_a_tx = wallet::pay(a.chain, &funder, &[funding.clone()], lock_spk, terms.amount_a, FEE_RATE, script("change")).unwrap();
        let lock_txid = a.send(&lock_a_tx);
        // The same coin, sent back to the taker at a higher fee.
        let back = wallet::sweep(a.chain, &funder, &[funding], script("taker again"), FEE_RATE * 10).unwrap();
        let back_txid = a.send(&back);
        a.mine(1);
        println!("U3 replacement {:?}: unconfirmed payment to lock A {lock_txid} replaced by {back_txid} ({} conf); lock A known to the node: {}", a.chain, a.confirmations(&back_txid), a.known(&lock_txid));
        assert_eq!(a.confirmations(&back_txid), 1);
        assert!(!a.known(&lock_txid), "the payment to lock A no longer exists");
    });
}

/// U3. A reorganisation deeper than the confirmations the seller waited for. Lock A is buried
/// by one block when the seller locks; the swap completes; then the chain is rewound past lock
/// A and the taker spends its coin elsewhere. The payout to the seller no longer has an input.
#[test]
fn u3_a_reorg_deeper_than_the_confirmations_undoes_lock_a() {
    both_ways(|a, b| {
        let s = setup(a, b, 1);
        let lock_block = a.rpc("getbestblockhash", json!([])).as_str().unwrap().to_string();
        let claim_b = s.taker.claim(&s.visit.locked, a.time()).unwrap();
        let claim_txid = b.send(&claim_b);
        b.mine(1);
        let payout = s.visit.finisher.finish(&claim_b).unwrap();
        let payout_txid = a.send(&payout);
        a.mine(1);
        assert_eq!(a.confirmations(&payout_txid), 1, "the swap completed");
        let height = a.rpc("getblockcount", json!([])).as_u64().unwrap();
        // A miner with enough hashrate rewinds chain A to before lock A and builds a longer chain
        // in which the taker's coin goes back to the taker.
        a.rpc("invalidateblock", json!([lock_block]));
        let back = wallet::sweep(a.chain, &s.funder, &[s.funding.clone()], script("taker again"), FEE_RATE * 10).unwrap();
        let back_txid = a.send(&back);
        a.mine(3);
        let depth = height + 1 - (a.rpc("getblockcount", json!([])).as_u64().unwrap() - 3);
        println!("U3 reorg {:?}: {depth} blocks rewound; taker kept B (claim {claim_txid}, {} conf) and took A back ({back_txid}, {} conf); payout {payout_txid} now: {}",
            a.chain, b.confirmations(&claim_txid), a.confirmations(&back_txid), a.refuses(&payout).unwrap_or_else(|| "still valid".into()));
        assert_eq!(a.confirmations(&payout_txid), 0);
        assert!(a.confirmations(&back_txid) >= 1);
        assert!(a.refuses(&payout).is_some(), "the payout has no input any more");
        let _ = (&s.taker_recv, &s.refund_a_tx);
    });
}

/// Not an attack: the property's happy case under the same harness, so that the attacks above
/// are known to start from a swap that works.
#[test]
fn the_same_setup_completes_when_nobody_attacks() {
    both_ways(|a, b| {
        let s = setup(a, b, 1);
        let claim_b = s.taker.claim(&s.visit.locked, a.time()).unwrap();
        let claim = b.send(&claim_b);
        let payout = a.send(&s.visit.finisher.finish(&claim_b).unwrap());
        a.mine(1);
        b.mine(1);
        println!("baseline {:?}->{:?}: claim {claim} and payout {payout} confirmed", a.chain, b.chain);
        assert_eq!((b.confirmations(&claim), a.confirmations(&payout)), (1, 1));
        assert!(a.refuses(&s.refund_a_tx).is_some() && b.refuses(&s.visit.refund_b_tx).is_some());
    });
}
