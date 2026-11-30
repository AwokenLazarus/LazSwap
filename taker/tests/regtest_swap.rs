//! Whole swaps between two parties on two regtest chains (`scripts/regtest-nodes.sh start`).
//!
//! Skipped unless LAZSWAP_BTC_RPC and LAZSWAP_XBT_RPC are set, e.g. http://127.0.0.1:19443 and
//! http://127.0.0.1:19543. The nodes stand in for what a browser will get from an explorer:
//! funding a lock, broadcasting, and reading a transaction back.

use bitcoin::consensus::{deserialize, serialize};
use bitcoin::hashes::{sha256, Hash};
use bitcoin::{Address, Network, Script, ScriptBuf, Transaction};
use lazswap_taker::messages::{SwapAccept, SwapInit, SwapRelease, SwapSigs};
use lazswap_taker::protocol::{Error, FeeTerms, Follower, Leader, Terms};
use lazswap_taker::sign::{self, Chain};
use lazswap_taker::swap_tx;
use lazswap_taker::wallet::{self, Utxo};
use serde_json::{json, Value};

const AUTH: &str = "Basic bGF6c3dhcDpyZWd0ZXN0";
const FEE_RATE: u64 = 2000;
const LOCK1: u32 = 20;
const CSV: u32 = 30;

struct Node {
    chain: Chain,
    url: String,
}

impl Node {
    fn of(chain: Chain) -> Option<Self> {
        let var = if chain == Chain::Btc { "LAZSWAP_BTC_RPC" } else { "LAZSWAP_XBT_RPC" };
        std::env::var(var).ok().map(|url| Node { chain, url: format!("{url}/wallet/funds") })
    }

    fn rpc(&self, method: &str, params: Value) -> Value {
        let reply = ureq::post(&self.url).set("Authorization", AUTH).send_json(json!({"method": method, "params": params, "id": 1}));
        let body: Value = match reply {
            Ok(r) => r.into_json().unwrap(),
            Err(ureq::Error::Status(_, r)) => r.into_json().unwrap(),
            Err(e) => panic!("{method}: {e}"),
        };
        assert!(body["error"].is_null(), "{:?} {method}: {}", self.chain, body["error"]);
        body["result"].clone()
    }

    fn mine(&self, blocks: u32) {
        let to = self.rpc("getnewaddress", json!([]));
        self.rpc("generatetoaddress", json!([blocks, to]));
    }

    /// A signed, unpublished transaction paying `sats` to `spk`, made as the page makes it:
    /// someone's wallet (the node's) pays a deposit address, and the address's key pays on.
    fn fund(&self, spk: &Script, sats: u64) -> Transaction {
        let deposit_key = key("deposit");
        let deposit_spk = sign::p2wpkh_script(&sign::pubkey(&deposit_key).unwrap());
        let address = Address::from_script(&deposit_spk, Network::Regtest).unwrap().to_string();
        // In two payments, one short of the fee and a top-up, so that two coins are spent.
        let mut utxos = Vec::new();
        for part in [sats, wallet::deposit_for(sats, FEE_RATE) - sats + 5000] {
            let txid = self.rpc("sendtoaddress", json!([address, part as f64 / 1e8]));
            let raw = self.rpc("getrawtransaction", json!([txid]));
            let tx: Transaction = deserialize(&hex::decode(raw.as_str().unwrap()).unwrap()).unwrap();
            utxos.push(Utxo { txid: tx.compute_txid(), vout: lock_vout(&tx, &deposit_spk), value: part });
        }
        self.mine(1);
        assert!(matches!(wallet::pay(self.chain, &deposit_key, &utxos[..1], spk.to_owned(), sats, FEE_RATE, script("change")), Err(wallet::Error::Short(_))));
        let tx = wallet::pay(self.chain, &deposit_key, &utxos, spk.to_owned(), sats, FEE_RATE, script("change")).unwrap();
        assert_eq!(tx.output.len(), 2, "change above dust is returned");
        assert!(self.refuses(&tx).is_none(), "{:?}", self.refuses(&tx));
        tx
    }

    fn send(&self, tx: &Transaction) {
        self.rpc("sendrawtransaction", json!([hex::encode(serialize(tx)), 0]));
    }

    /// Whether the node refuses the transaction, and why.
    fn refuses(&self, tx: &Transaction) -> Option<String> {
        let r = self.rpc("testmempoolaccept", json!([[hex::encode(serialize(tx))], 0]));
        (r[0]["allowed"] != true).then(|| r[0]["reject-reason"].as_str().unwrap_or("").to_string())
    }

    /// The transaction as the chain has it: how one party reads the other's signatures.
    fn fetch(&self, tx: &Transaction) -> Transaction {
        let raw = self.rpc("getrawtransaction", json!([tx.compute_txid().to_string()]));
        deserialize(&hex::decode(raw.as_str().unwrap()).unwrap()).unwrap()
    }

    /// Sats in the unspent output `n` of `tx`, which must pay `spk` and be confirmed.
    fn unspent(&self, tx: &Transaction, n: u32, spk: &Script) -> u64 {
        let out = self.rpc("gettxout", json!([tx.compute_txid().to_string(), n]));
        assert!(out["confirmations"].as_u64().unwrap_or(0) >= 1, "{:?}: not confirmed or spent: {out}", self.chain);
        assert_eq!(out["scriptPubKey"]["hex"], hex::encode(spk.as_bytes()));
        (out["value"].as_f64().unwrap() * 1e8).round() as u64
    }
}

fn key(label: &str) -> [u8; 32] {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    sha256::Hash::hash(format!("lazswap regtest {label} {nanos} {}", std::process::id()).as_bytes()).to_byte_array()
}

#[derive(Clone, Copy, PartialEq)]
enum Outcome {
    /// Both locks made, the swap completes.
    Completes,
    /// The leader calls it off after both locks: each gets its own coin back.
    Refunded,
    /// The leader goes quiet after both locks. The follower publishes the refund and, as the
    /// leader never spends it, takes coin A.
    Swiped,
}

fn script(label: &str) -> ScriptBuf {
    sign::p2wpkh_script(&sign::pubkey(&key(label)).unwrap())
}

/// The leader sells `amount_a` on chain A for `amount_b` on chain B. Each party is its own
/// value, and all that passes between them is the four messages and what is on the chains.
fn swap(a: &Node, b: &Node, outcome: Outcome) {
    let fee_script = swap_tx::p2wpkh(&[0x11; 20]);
    let terms = Terms {
        chain_a: a.chain,
        chain_b: b.chain,
        amount_a: 50_000_000,
        amount_b: 20_000_000,
        fee_rate_a: FEE_RATE,
        fee_rate_b: FEE_RATE,
        lock1: LOCK1,
        csv: CSV,
        service_fee: Some(FeeTerms { ppm: 10_000, min_sats: 546, script: fee_script.clone() }),
    };
    let (leader_dest, leader_refund) = (script("leader dest"), script("leader refund"));
    let (follower_dest, follower_refund) = (script("follower dest"), script("follower refund"));
    let mut leader = Leader::new(terms.clone(), key("kal"), key("kbsl"), leader_dest.clone(), leader_refund.as_bytes()[2..].try_into().unwrap());
    let (mut follower, init) = Follower::new(terms.clone(), key("kaf"), key("kbsf"), follower_dest.clone(), follower_refund.clone()).unwrap();

    // Coin A's lock and its way back, agreed and signed before anything is on a chain.
    let lock_spk = leader.on_init(&init).unwrap();
    let accept = leader.accept(a.fund(&lock_spk, terms.amount_a)).unwrap();
    let sigs = follower.on_accept(&accept).unwrap();
    let lock_tx = leader.on_sigs(&sigs).unwrap();
    // Each party's state is saved and loaded back, as a page does across a reload.
    let leader_saved = serde_json::to_string(&leader).unwrap();
    let mut leader: Leader = serde_json::from_str(&leader_saved).unwrap();
    let follower: Follower = serde_json::from_str(&serde_json::to_string(&follower).unwrap()).unwrap();
    assert!(leader_saved.contains("\"chain_a\":\""), "{leader_saved}");
    a.send(&lock_tx);
    a.mine(1);

    // The follower sees that lock confirmed, and locks coin B.
    let expected = follower.a_lock_tx().unwrap();
    assert_eq!(a.unspent(expected, lock_vout(expected, &lock_spk), &lock_spk), terms.amount_a);
    let b_spk = follower.b_lock_script().unwrap();
    let b_lock_tx = b.fund(&b_spk, terms.amount_b);
    b.send(&b_lock_tx);
    b.mine(1);
    let b_seen = b.fetch(&b_lock_tx);

    match outcome {
        Outcome::Completes => {
            let release = leader.release(&b_seen).unwrap();
            let spend_tx = follower.on_release(&release).unwrap();
            // The refund cannot overtake the payout: its relative lock has not passed.
            assert!(a.refuses(&leader.refund_tx().unwrap()).is_some());
            a.send(&spend_tx);
            a.mine(1);
            assert_eq!(a.unspent(&spend_tx, 0, &follower_dest), spend_tx.output[0].value.to_sat());
            assert_eq!(a.unspent(&spend_tx, 1, &fee_script), terms.amount_a / 100, "the service's 1%");

            // The leader reads the payout off the chain, and takes coin B.
            let take = leader.on_spend(&a.fetch(&spend_tx), &b_seen).unwrap();
            b.send(&take);
            b.mine(1);
            let got = b.unspent(&take, 0, &leader_dest);
            assert!(got > terms.amount_b - 1000 && got < terms.amount_b, "{got}");
        }
        Outcome::Refunded => {
            let refund_tx = leader.refund_tx().unwrap();
            let early = a.refuses(&refund_tx).expect("the refund is locked for LOCK1 blocks");
            assert!(early.contains("non-BIP68-final"), "{early}");
            a.mine(LOCK1);
            a.send(&refund_tx);
            a.mine(1);
            let refund_spend_tx = leader.refund_spend_tx().unwrap();
            a.send(&refund_spend_tx);
            a.mine(1);
            assert_eq!(a.unspent(&refund_spend_tx, 0, &leader_refund), refund_spend_tx.output[0].value.to_sat());
            assert_eq!(refund_spend_tx.output.len(), 1, "no service fee on a refund");

            // The follower reads that spend off the chain, and takes coin B back.
            let back = follower.on_refund_spend(&a.fetch(&refund_spend_tx), &b_seen).unwrap();
            b.send(&back);
            b.mine(1);
            let got = b.unspent(&back, 0, &follower_refund);
            assert!(got > terms.amount_b - 1000 && got < terms.amount_b, "{got}");
        }
        Outcome::Swiped => {
            let refund_tx = follower.refund_tx().unwrap();
            a.mine(LOCK1);
            a.send(&refund_tx);
            a.mine(1);
            let swipe_tx = follower.swipe_tx().unwrap();
            assert!(a.refuses(&swipe_tx).is_some(), "not before CSV blocks");
            a.mine(CSV);
            a.send(&swipe_tx);
            a.mine(1);
            assert_eq!(a.unspent(&swipe_tx, 0, &follower_dest), swipe_tx.output[0].value.to_sat());
        }
    }
}

fn lock_vout(tx: &Transaction, spk: &Script) -> u32 {
    tx.output.iter().position(|o| o.script_pubkey.as_script() == spk).unwrap() as u32
}

/// What a party does with a message that is not what was agreed.
#[test]
fn a_party_refuses_what_does_not_check_out() {
    let terms = Terms { chain_a: Chain::Xbt, chain_b: Chain::Btc, amount_a: 50_000_000, amount_b: 20_000_000, fee_rate_a: FEE_RATE, fee_rate_b: FEE_RATE, lock1: LOCK1, csv: CSV, service_fee: None };
    let lock = |spk: &Script, sats: u64| Transaction {
        version: bitcoin::transaction::Version::TWO,
        lock_time: bitcoin::absolute::LockTime::ZERO,
        input: vec![bitcoin::TxIn::default()],
        output: vec![bitcoin::TxOut { value: bitcoin::Amount::from_sat(sats), script_pubkey: spk.to_owned() }],
    };
    let parties = || {
        let leader = Leader::new(terms.clone(), key("kal"), key("kbsl"), script("ld"), [1; 20]);
        let (follower, init) = Follower::new(terms.clone(), key("kaf"), key("kbsf"), script("fd"), script("fr")).unwrap();
        (leader, follower, init)
    };

    // A key share without proof that its maker knows the secret.
    let (mut leader, _, init) = parties();
    let mut m = SwapInit::from_bytes(&init).unwrap();
    m.kbsf = sign::pubkey(&key("another")).unwrap().to_vec();
    assert_eq!(leader.on_init(&m.to_bytes()).unwrap_err(), Error::Refused("kbsf"));

    // A lock that holds less than agreed.
    let (mut leader, mut follower, init) = parties();
    let spk = leader.on_init(&init).unwrap();
    let accept = leader.accept(lock(&spk, terms.amount_a)).unwrap();
    let mut m = SwapAccept::from_bytes(&accept).unwrap();
    m.lock_tx = serialize(&lock(&spk, terms.amount_a - 1));
    assert!(matches!(follower.on_accept(&m.to_bytes()), Err(Error::Refused(_))));
    assert_eq!(leader.accept(lock(&spk, terms.amount_a - 1)).unwrap_err(), Error::Refused("coin A's lock does not hold the agreed amount, once"));

    // Refund signatures that are not the follower's on this refund.
    let sigs = follower.on_accept(&accept).unwrap();
    let mut m = SwapSigs::from_bytes(&sigs).unwrap();
    m.refund_spend_esig[70] ^= 1;
    assert_eq!(leader.on_sigs(&m.to_bytes()).unwrap_err(), Error::Refused("refund spend signature"));
    assert_eq!(leader.refund_tx().unwrap_err(), Error::TooEarly, "nothing was kept from a refused message");
    assert_eq!(leader.release(&lock(&spk, 1)).unwrap_err(), Error::TooEarly);
    leader.on_sigs(&sigs).unwrap();

    // A coin B lock that pays the shared key too little, or pays something else.
    let b_spk = follower.b_lock_script().unwrap();
    assert!(matches!(leader.release(&lock(&b_spk, terms.amount_b - 1)), Err(Error::Refused(_))));
    assert!(matches!(leader.release(&lock(&spk, terms.amount_b)), Err(Error::Refused(_))));
    let release = leader.release(&lock(&b_spk, terms.amount_b)).unwrap();

    // A release that is not the leader's signature on this payout.
    let mut m = SwapRelease::from_bytes(&release).unwrap();
    m.spend_esig[40] ^= 1;
    assert!(follower.on_release(&m.to_bytes()).is_err());
    follower.on_release(&release).unwrap();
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

#[test]
fn xbt_for_btc() {
    let Some((btc, xbt)) = nodes() else { return };
    for outcome in [Outcome::Completes, Outcome::Refunded, Outcome::Swiped] {
        swap(&xbt, &btc, outcome);
    }
}

#[test]
fn btc_for_xbt() {
    let Some((btc, xbt)) = nodes() else { return };
    for outcome in [Outcome::Completes, Outcome::Refunded, Outcome::Swiped] {
        swap(&btc, &xbt, outcome);
    }
}

#[test]
fn an_xbt_swap_signature_is_not_valid_on_the_sha256_fork() {
    let msg = [7u8; 32];
    let k = key("replay");
    let sig = Chain::Xbt.sign(&k, &msg).unwrap();
    assert_eq!(*sig.last().unwrap(), 0x21);
    assert_eq!(Chain::Btc.verify(&sign::pubkey(&k).unwrap(), &msg, &sig), Err(sign::Error::InvalidSignature));
}
