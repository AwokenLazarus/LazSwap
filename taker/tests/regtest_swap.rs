//! Whole swaps between two parties on two regtest chains (`scripts/regtest-nodes.sh start`).
//!
//! Skipped unless LAZSWAP_BTC_RPC and LAZSWAP_XBT_RPC are set, e.g. http://127.0.0.1:19443 and
//! http://127.0.0.1:19543. The nodes stand in for what a browser will get from an explorer:
//! funding a lock, broadcasting, and reading a transaction back.

use bitcoin::consensus::{deserialize, serialize};
use bitcoin::hashes::{sha256, Hash};
use bitcoin::{Address, Network, Script, ScriptBuf, Transaction};
use lazswap_taker::adaptor;
use lazswap_taker::sign::{self, Chain};
use lazswap_taker::swap_tx::{self, ServiceFee};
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

    /// A signed, unpublished transaction from the node's wallet paying `sats` to `spk`.
    fn fund(&self, spk: &Script, sats: u64) -> Transaction {
        let address = Address::from_script(spk, Network::Regtest).unwrap().to_string();
        let raw = self.rpc("createrawtransaction", json!([[], [{address: sats as f64 / 1e8}]]));
        let funded = self.rpc("fundrawtransaction", json!([raw]));
        let signed = self.rpc("signrawtransactionwithwallet", json!([funded["hex"]]));
        assert_eq!(signed["complete"], true);
        deserialize(&hex::decode(signed["hex"].as_str().unwrap()).unwrap()).unwrap()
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

struct Party {
    /// Key for coin A's scripts.
    ka: [u8; 32],
    /// Share of the key coin B is locked to.
    kbs: [u8; 32],
    /// Where this party is paid, on either chain.
    dest: [u8; 32],
}

impl Party {
    fn new(name: &str) -> Self {
        Party { ka: key(&format!("{name} a")), kbs: key(&format!("{name} bs")), dest: key(&format!("{name} dest")) }
    }
    fn pa(&self) -> [u8; 33] {
        sign::pubkey(&self.ka).unwrap()
    }
    fn pbs(&self) -> [u8; 33] {
        sign::pubkey(&self.kbs).unwrap()
    }
    fn dest_script(&self) -> ScriptBuf {
        sign::p2wpkh_script(&sign::pubkey(&self.dest).unwrap())
    }
    fn dest_pkh(&self) -> [u8; 20] {
        self.dest_script().as_bytes()[2..].try_into().unwrap()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Outcome {
    /// Both locks made, the swap completes.
    Completes,
    /// The leader calls it off after both locks: each gets its own coin back.
    Refunded,
    /// The leader starts a refund and walks away: the follower takes coin A.
    Swiped,
}

fn service_fee(amount: u64) -> ServiceFee {
    ServiceFee::of(amount, 10_000, 546, swap_tx::p2wpkh(&[0x11; 20])).unwrap()
}

/// The leader sells `amount_a` on chain A for `amount_b` on chain B.
fn swap(a: &Node, b: &Node, outcome: Outcome) {
    let (amount_a, amount_b) = (50_000_000u64, 20_000_000u64);
    let (leader, follower) = (Party::new("leader"), Party::new("follower"));
    let (kal, kaf) = (leader.pa(), follower.pa());

    // Coin A's lock and its way back, agreed and signed before anything is on a chain.
    let lock_script = swap_tx::lock_script(&kal, &kaf);
    let lock_tx = a.fund(&lock_script.to_p2wsh(), amount_a);
    let (mut refund_tx, refund_script) = swap_tx::lock_refund_tx(&lock_tx, &lock_script, &kal, &kaf, LOCK1, CSV, FEE_RATE).unwrap();
    let refund_value = refund_tx.output[0].value.to_sat();
    let mut refund_spend_tx = swap_tx::lock_refund_spend_tx(&refund_tx, &refund_script, &leader.dest_pkh(), FEE_RATE).unwrap();

    let refund_hash = a.chain.sighash_p2wsh(&refund_tx, &lock_script, amount_a).unwrap();
    let refund_sig_l = a.chain.sign(&leader.ka, &refund_hash).unwrap();
    let refund_sig_f = a.chain.sign(&follower.ka, &refund_hash).unwrap();
    a.chain.verify(&kaf, &refund_hash, &refund_sig_f).unwrap();
    a.chain.verify(&kal, &refund_hash, &refund_sig_l).unwrap();
    // The follower signs the refund's spend encrypted to the leader's coin B share: to take
    // coin A back the leader must publish that signature, and with it the share.
    let refund_spend_hash = a.chain.sighash_p2wsh(&refund_spend_tx, &refund_script, refund_value).unwrap();
    let refund_spend_esig = adaptor::enc_sign(&follower.ka, &leader.pbs(), &refund_spend_hash).unwrap();
    adaptor::enc_verify(&kaf, &leader.pbs(), &refund_spend_hash, &refund_spend_esig).unwrap();

    // Both locks.
    a.send(&lock_tx);
    a.mine(1);
    let shared = sign::sum_pubkeys(&leader.pbs(), &follower.pbs()).unwrap();
    let b_spk = sign::p2wpkh_script(&shared);
    let b_lock_tx = b.fund(&b_spk, amount_b);
    b.send(&b_lock_tx);
    b.mine(1);

    refund_tx.input[0].witness = sign::lock_witness(&refund_sig_l, &refund_sig_f, &lock_script);

    if outcome == Outcome::Completes {
        // The follower builds coin A's payout to itself; the leader rebuilds it, compares, and
        // signs it encrypted to the follower's coin B share.
        let fee = service_fee(amount_a);
        let mut spend_tx = swap_tx::lock_spend_tx(&lock_tx, &lock_script, follower.dest_script(), FEE_RATE, Some(&fee), Some(&refund_tx)).unwrap();
        let spend_hash = a.chain.sighash_p2wsh(&spend_tx, &lock_script, amount_a).unwrap();
        let spend_esig = adaptor::enc_sign(&leader.ka, &follower.pbs(), &spend_hash).unwrap();
        adaptor::enc_verify(&kal, &follower.pbs(), &spend_hash, &spend_esig).unwrap();

        let sig_l = a.chain.decrypt(&follower.kbs, &spend_esig).unwrap();
        let sig_f = a.chain.sign(&follower.ka, &spend_hash).unwrap();
        spend_tx.input[0].witness = sign::lock_witness(&sig_l, &sig_f, &lock_script);
        // The refund cannot overtake the payout: its relative lock has not passed.
        assert!(a.refuses(&refund_tx).is_some());
        a.send(&spend_tx);
        a.mine(1);
        assert_eq!(a.unspent(&spend_tx, 0, &follower.dest_script()), spend_tx.output[0].value.to_sat());
        assert_eq!(a.unspent(&spend_tx, 1, &fee.script), amount_a / 100, "the service's 1%");

        // The leader reads its own signature off the chain, and with it the follower's share.
        let seen = a.fetch(&spend_tx);
        let share = a.chain.recover(&follower.pbs(), &spend_esig, seen.input[0].witness.nth(1).unwrap()).unwrap();
        assert_eq!(share, follower.kbs);
        take_b(b, &b_lock_tx, &sign::sum_keys(&leader.kbs, &share).unwrap(), &leader, amount_b);
        return;
    }

    // Called off. The refund waits out its relative lock.
    let early = a.refuses(&refund_tx).expect("the refund is locked for LOCK1 blocks");
    assert!(early.contains("non-BIP68-final"), "{early}");
    a.mine(LOCK1);
    a.send(&refund_tx);
    a.mine(1);

    if outcome == Outcome::Refunded {
        let sig_f = a.chain.decrypt(&leader.kbs, &refund_spend_esig).unwrap();
        let sig_l = a.chain.sign(&leader.ka, &refund_spend_hash).unwrap();
        refund_spend_tx.input[0].witness = sign::refund_spend_witness(&sig_l, &sig_f, &refund_script);
        a.send(&refund_spend_tx);
        a.mine(1);
        assert_eq!(a.unspent(&refund_spend_tx, 0, &leader.dest_script()), refund_spend_tx.output[0].value.to_sat());
        assert_eq!(refund_spend_tx.output.len(), 1, "no service fee on a refund");

        // The follower reads its decrypted signature off the chain: the leader's share.
        let seen = a.fetch(&refund_spend_tx);
        let share = a.chain.recover(&leader.pbs(), &refund_spend_esig, seen.input[0].witness.nth(2).unwrap()).unwrap();
        assert_eq!(share, leader.kbs);
        take_b(b, &b_lock_tx, &sign::sum_keys(&follower.kbs, &share).unwrap(), &follower, amount_b);
        return;
    }

    // The leader never spends the refund. After CSV blocks the follower takes coin A.
    let mut swipe_tx = swap_tx::lock_refund_swipe_tx(&refund_tx, &refund_script, CSV, &follower.dest_pkh(), FEE_RATE).unwrap();
    let swipe_hash = a.chain.sighash_p2wsh(&swipe_tx, &refund_script, refund_value).unwrap();
    swipe_tx.input[0].witness = sign::refund_swipe_witness(&a.chain.sign(&follower.ka, &swipe_hash).unwrap(), &refund_script);
    assert!(a.refuses(&swipe_tx).is_some(), "not before CSV blocks");
    a.mine(CSV);
    a.send(&swipe_tx);
    a.mine(1);
    assert_eq!(a.unspent(&swipe_tx, 0, &follower.dest_script()), swipe_tx.output[0].value.to_sat());
}

/// Whoever holds both shares spends coin B's lock to itself.
fn take_b(b: &Node, b_lock_tx: &Transaction, shared_key: &[u8; 32], to: &Party, amount_b: u64) {
    let shared = sign::pubkey(shared_key).unwrap();
    let spk = sign::p2wpkh_script(&shared);
    let mut tx = swap_tx::b_lock_spend_tx(b_lock_tx, &spk, to.dest_script(), FEE_RATE).unwrap();
    let hash = b.chain.sighash_p2wpkh(&tx, &shared, amount_b).unwrap();
    tx.input[0].witness = sign::p2wpkh_witness(&b.chain.sign(shared_key, &hash).unwrap(), &shared);
    b.send(&tx);
    b.mine(1);
    let got = b.unspent(&tx, 0, &to.dest_script());
    assert!(got > amount_b - 1000 && got < amount_b, "{got}");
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
