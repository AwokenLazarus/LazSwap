//! The website's swap between a taker, a seller and a finisher on two regtest chains
//! (`scripts/regtest-nodes.sh start`). Skipped unless LAZSWAP_BTC_RPC and LAZSWAP_XBT_RPC are set.
//!
//! Refund times are real times, so the tests move both nodes' clocks forward together.

use bitcoin::consensus::{deserialize, serialize};
use bitcoin::hashes::{sha256, Hash};
use bitcoin::{Address, Network, Script, ScriptBuf, Transaction};
use lazswap_taker::protocol2::FeeTerms;
use lazswap_taker::protocol2::{Error, Finisher, Locked, Seller, Take, Taker, Terms, CLAIM_MARGIN_SECS};
use lazswap_taker::sign::{self, Chain};
use lazswap_taker::wallet::Utxo;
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

    /// The time of the latest block.
    fn time(&self) -> u32 {
        self.rpc("getblockchaininfo", json!([]))["time"].as_u64().unwrap() as u32
    }

    /// Someone's wallet pays `sats` to `spk`. Returns the confirmed transaction.
    fn pay(&self, spk: &Script, sats: u64) -> Transaction {
        let address = Address::from_script(spk, Network::Regtest).unwrap().to_string();
        let txid = self.rpc("sendtoaddress", json!([address, sats as f64 / 1e8]));
        self.mine(1);
        let raw = self.rpc("getrawtransaction", json!([txid]));
        deserialize(&hex::decode(raw.as_str().unwrap()).unwrap()).unwrap()
    }

    fn send(&self, tx: &Transaction) {
        self.rpc("sendrawtransaction", json!([hex::encode(serialize(tx)), 0]));
    }

    fn refuses(&self, tx: &Transaction) -> Option<String> {
        let r = self.rpc("testmempoolaccept", json!([[hex::encode(serialize(tx))], 0]));
        (r[0]["allowed"] != true).then(|| r[0]["reject-reason"].as_str().unwrap_or("").to_string())
    }

    /// The transaction as the node has it, in a block or in its mempool.
    fn fetch(&self, tx: &Transaction) -> Transaction {
        let raw = self.rpc("getrawtransaction", json!([tx.compute_txid().to_string()]));
        deserialize(&hex::decode(raw.as_str().unwrap()).unwrap()).unwrap()
    }

    fn unspent(&self, tx: &Transaction, n: u32, spk: &Script) -> u64 {
        let out = self.rpc("gettxout", json!([tx.compute_txid().to_string(), n]));
        assert!(out["confirmations"].as_u64().unwrap_or(0) >= 1, "{:?}: not confirmed or spent: {out}", self.chain);
        assert_eq!(out["scriptPubKey"]["hex"], hex::encode(spk.as_bytes()));
        (out["value"].as_f64().unwrap() * 1e8).round() as u64
    }
}

/// The clock, as both parties read it.
fn now(a: &Node, b: &Node) -> u32 {
    a.time().max(b.time())
}

/// Moves both chains' clocks to `to` and their median times past it.
fn advance(a: &Node, b: &Node, to: u32) {
    for node in [a, b] {
        node.rpc("setmocktime", json!([to + 1]));
        node.mine(12);
    }
}

fn key(label: &str) -> [u8; 32] {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    sha256::Hash::hash(format!("lazswap regtest2 {label} {nanos} {}", std::process::id()).as_bytes()).to_byte_array()
}

fn script(label: &str) -> ScriptBuf {
    sign::p2wpkh_script(&sign::pubkey(&key(label)).unwrap())
}

fn vout(tx: &Transaction, spk: &Script) -> u32 {
    tx.output.iter().position(|o| o.script_pubkey.as_script() == spk).unwrap() as u32
}

/// What crosses between the parties is JSON.
fn wire<T: serde::Serialize + serde::de::DeserializeOwned>(v: &T) -> T {
    serde_json::from_str(&serde_json::to_string(v).unwrap()).unwrap()
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Outcome {
    Completes,
    /// The seller never answers the take: the taker's coin comes back.
    SellerAbsent,
    /// The seller locks and the taker never collects: both coins come back.
    TakerAbsent,
    /// The seller declines the taker and signs its coin back at once.
    SellerDeclines,
}

/// The taker buys `amount_b` on chain B with `amount_a` on chain A.
fn swap(a: &Node, b: &Node, outcome: Outcome) {
    let fee_script = sign::p2wpkh_script(&sign::pubkey(&[0x11; 32]).unwrap());
    let terms = Terms { chain_a: a.chain, chain_b: b.chain, amount_a: 30_000_000, amount_b: 80_000_000, fee_rate_a: FEE_RATE, fee_rate_b: FEE_RATE,
        service_fee: Some(FeeTerms { ppm: 10_000, min_sats: 546, script: fee_script.clone() }) };
    let (seller_recv, seller_refund, taker_recv, taker_refund) = (script("seller recv"), script("seller refund"), script("taker recv"), script("taker refund"));

    // The seller lists, funds a deposit address of its own, and leaves.
    let seller = Seller::new(terms.clone(), key("ks"), seller_recv.clone(), seller_refund.clone()).unwrap();
    let deposit_key = key("deposit");
    let deposit_spk = sign::p2wpkh_script(&sign::pubkey(&deposit_key).unwrap());
    let deposit_tx = b.pay(&deposit_spk, terms.amount_b + 10_000);
    let utxos = [Utxo { txid: deposit_tx.compute_txid(), vout: vout(&deposit_tx, &deposit_spk), value: terms.amount_b + 10_000 }];
    let listing = wire(&seller.listing().unwrap());
    let mut seller: Seller = wire(&seller);

    // The taker pays lock A straight from a wallet.
    let taker = Taker::new(terms.clone(), key("kt"), key("y"), listing, taker_recv.clone(), taker_refund.clone(), now(a, b)).unwrap();
    let lock_a_spk = taker.lock_a_script().unwrap().to_p2wsh();
    let lock_a_tx = a.pay(&lock_a_spk, terms.amount_a);
    let (take, refund_a_tx) = taker.take(&lock_a_tx).unwrap();
    let take: Take = wire(&take);
    let taker: Taker = wire(&taker);
    assert!(a.refuses(&refund_a_tx).unwrap().contains("non-final"), "the taker's refund waits for its time");

    if outcome == Outcome::SellerAbsent {
        advance(a, b, take.refund_a_time);
        // Too late now for the seller to join.
        assert!(matches!(seller.lock(&take, &deposit_key, &utxos, now(a, b)), Err(Error::TooLate(_))));
        a.send(&refund_a_tx);
        a.mine(1);
        let back = a.unspent(&refund_a_tx, 0, &taker_refund);
        assert!(back > terms.amount_a - 1000 && back < terms.amount_a, "{back}");
        return;
    }

    if outcome == Outcome::SellerDeclines {
        // Signed back with no waiting: the node takes the cancel at once, lock time or not.
        let sig = seller.decline(&take).unwrap();
        let mut seller: Seller = wire(&seller);
        let cancel = taker.cancel(&lock_a_tx, &wire(&sig)).unwrap();
        a.send(&cancel);
        a.mine(1);
        let back = a.unspent(&cancel, 0, &taker_refund);
        assert!(back > terms.amount_a - 1000 && back < terms.amount_a, "{back}");
        // The seller never locks for a payment it signed back, and the taker's timed refund is spent.
        assert!(matches!(seller.lock(&take, &deposit_key, &utxos, now(a, b)), Err(Error::Refused(_))));
        assert!(a.refuses(&refund_a_tx).is_some());
        return;
    }

    // The seller's one visit.
    let visit = seller.lock(&take, &deposit_key, &utxos, now(a, b)).unwrap();
    assert!(visit.locked.refund_b_time + 18 * 3600 <= take.refund_a_time, "lock B runs out well before lock A");
    assert_eq!(seller.lock(&take, &deposit_key, &utxos, now(a, b)).unwrap_err(), Error::AlreadyLocked);
    b.send(&visit.lock_b_tx);
    b.mine(1);
    let locked: Locked = wire(&visit.locked);
    let finisher: Finisher = wire(&visit.finisher);
    assert!(b.refuses(&visit.refund_b_tx).unwrap().contains("non-final"));

    if outcome == Outcome::TakerAbsent {
        // Close to the seller's refund the taker must not collect.
        assert!(matches!(taker.claim(&locked, locked.refund_b_time - CLAIM_MARGIN_SECS + 1), Err(Error::TooLate(_))));
        advance(a, b, locked.refund_b_time);
        b.send(&visit.refund_b_tx);
        b.mine(1);
        let back = b.unspent(&visit.refund_b_tx, 0, &seller_refund);
        assert!(back > terms.amount_b - 1000 && back < terms.amount_b, "{back}");
        // A refund shows no secret: there is nothing to finish with.
        assert!(matches!(finisher.finish(&b.fetch(&visit.refund_b_tx)), Err(Error::Refused(_))));
        assert!(a.refuses(&refund_a_tx).is_some(), "lock A's refund is later than lock B's");
        advance(a, b, take.refund_a_time);
        a.send(&refund_a_tx);
        a.mine(1);
        a.unspent(&refund_a_tx, 0, &taker_refund);
        return;
    }

    // The taker collects. The finisher sees that in the mempool and pays the seller.
    let claim_b_tx = taker.claim(&locked, now(a, b)).unwrap();
    b.send(&claim_b_tx);
    let claim_a_tx = finisher.finish(&b.fetch(&claim_b_tx)).unwrap();
    a.send(&claim_a_tx);
    a.mine(1);
    b.mine(1);
    let got_b = b.unspent(&claim_b_tx, 0, &taker_recv);
    assert!(got_b > terms.amount_b - 1000 && got_b < terms.amount_b, "{got_b}");
    assert_eq!(claim_b_tx.output.len(), 1);
    let got_a = a.unspent(&claim_a_tx, 0, &seller_recv);
    assert_eq!(a.unspent(&claim_a_tx, 1, &fee_script), terms.amount_a / 100, "the service's 1%");
    assert!(got_a > terms.amount_a * 99 / 100 - 1000 && got_a < terms.amount_a * 99 / 100, "{got_a}");
    // Nothing is left for either refund.
    assert!(a.refuses(&refund_a_tx).is_some() && b.refuses(&visit.refund_b_tx).is_some());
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
fn buying_xbt_with_btc() {
    let Some((btc, xbt)) = nodes() else { return };
    for outcome in [Outcome::Completes, Outcome::SellerAbsent, Outcome::TakerAbsent, Outcome::SellerDeclines] {
        swap(&btc, &xbt, outcome);
    }
}

#[test]
fn buying_btc_with_xbt() {
    let Some((btc, xbt)) = nodes() else { return };
    for outcome in [Outcome::Completes, Outcome::SellerAbsent, Outcome::TakerAbsent, Outcome::SellerDeclines] {
        swap(&xbt, &btc, outcome);
    }
}
