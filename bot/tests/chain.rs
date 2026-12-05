//! The explorer client against made-up explorers, some of them lying.

use bitcoin::absolute::LockTime;
use bitcoin::consensus::encode::serialize_hex;
use bitcoin::transaction::Version;
use bitcoin::{Amount, OutPoint, ScriptBuf, Sequence, Transaction, TxIn, TxOut, Txid, Witness};
use lazswap_bot::chain::*;
use lazswap_taker::sign::Chain as Coin;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const A: &str = "https://a";
const B: &str = "https://b";
const C: &str = "https://c";

/// Explorers that answer from a table: url -> body (None for a 404). Missing urls fail.
#[derive(Default)]
struct Fake {
    get: HashMap<String, Option<String>>,
    posted: Mutex<Vec<String>>,
    refuse: Vec<String>,
    /// Transactions (as hex) every explorer refuses, and with what words.
    refuse_tx: Vec<(String, String)>,
}

impl Fake {
    fn all(mut self, path: &str, body: Option<&str>) -> Self {
        for b in [A, B, C] {
            self.get.insert(format!("{b}/api{path}"), body.map(String::from));
        }
        self
    }
    fn one(mut self, base: &str, path: &str, body: Option<&str>) -> Self {
        self.get.insert(format!("{base}/api{path}"), body.map(String::from));
        self
    }
}

impl Http for Fake {
    fn get(&self, url: &str) -> Result<Option<String>, String> {
        self.get.get(url).cloned().ok_or_else(|| format!("{url}: down"))
    }
    fn post(&self, url: &str, body: &str) -> Result<String, String> {
        self.posted.lock().unwrap().push(url.to_string());
        if let Some((_, why)) = self.refuse_tx.iter().find(|(hex, _)| hex == body) {
            return Err(why.clone());
        }
        if self.refuse.iter().any(|r| url.starts_with(r.as_str())) {
            return Err(if url.starts_with(C) { "Transaction already in block chain".into() } else { "bad-txns".into() });
        }
        Ok(body.chars().take(8).collect())
    }
}

fn chain(f: Fake) -> Chain {
    Chain::new(Coin::Btc, &[A, B, C], Arc::new(f))
}

fn tx(spending: OutPoint, value: u64) -> Transaction {
    Transaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: vec![TxIn { previous_output: spending, script_sig: ScriptBuf::new(), sequence: Sequence::MAX, witness: Witness::new() }],
        output: vec![TxOut { value: Amount::from_sat(value), script_pubkey: ScriptBuf::new() }],
    }
}

fn tip(f: Fake, heights: [&str; 3]) -> Fake {
    let f = f.one(A, "/blocks/tip/height", Some(heights[0])).one(B, "/blocks/tip/height", Some(heights[1])).one(C, "/blocks/tip/height", Some(heights[2]));
    f.all("/block-height/100", Some("h100")).all("/block/h100", Some(r#"{"id":"h100","timestamp":1800000000,"mediantime":1799997000}"#))
}

#[test]
fn tip_is_the_highest_block_a_quorum_has_reached() {
    // One explorer claims a far higher tip: the second highest is used.
    let c = chain(tip(Fake::default(), ["100", "100", "999"]));
    assert_eq!(c.tip().unwrap(), Tip { height: 100, time: 1_800_000_000, mediantime: 1_799_997_000 });
    // Only one explorer answers: no quorum.
    let c = chain(Fake::default().one(A, "/blocks/tip/height", Some("100")));
    assert!(matches!(c.tip(), Err(Error::NoQuorum(_))));
}

#[test]
fn a_transaction_counts_only_when_a_quorum_shows_the_same_bytes() {
    let t = tx(OutPoint::null(), 5000);
    let id = t.compute_txid();
    let hex = serialize_hex(&t);
    let status = r#"{"confirmed":true,"block_height":99,"block_hash":"h99"}"#;
    let f = tip(Fake::default(), ["100", "100", "100"]).all(&format!("/tx/{id}/hex"), Some(&hex)).all(&format!("/tx/{id}/status"), Some(status));
    let seen = chain(f).tx(&id).unwrap().unwrap();
    assert_eq!(seen.confirmations, 2);

    // Two explorers say there is no such transaction; the third shows one: not there.
    let f = Fake::default().one(A, &format!("/tx/{id}/hex"), None).one(B, &format!("/tx/{id}/hex"), None).one(C, &format!("/tx/{id}/hex"), Some(&hex));
    assert_eq!(chain(f).tx(&id).unwrap(), None);

    // Each explorer says something different: no answer at all.
    let other = serialize_hex(&tx(OutPoint::null(), 6000));
    let f = Fake::default().one(A, &format!("/tx/{id}/hex"), Some(&hex)).one(B, &format!("/tx/{id}/hex"), Some(&other)).one(C, &format!("/tx/{id}/hex"), None);
    assert!(matches!(chain(f).tx(&id), Err(Error::NoQuorum(_))));

    // A quorum that agrees on bytes of another transaction is refused.
    let f = Fake::default().all(&format!("/tx/{id}/hex"), Some(&other));
    assert!(matches!(chain(f).tx(&id), Err(Error::Bad(_))));

    // Unconfirmed when the explorers do not agree on the status.
    let f = tip(Fake::default(), ["100", "100", "100"]).all(&format!("/tx/{id}/hex"), Some(&hex)).one(A, &format!("/tx/{id}/status"), Some(status));
    assert_eq!(chain(f).tx(&id).unwrap().unwrap().confirmations, 0);
}

#[test]
fn coins_need_a_quorum_and_a_lone_liar_cannot_add_one() {
    let id = "11".repeat(32);
    let real = format!(r#"[{{"txid":"{id}","vout":0,"value":5000,"status":{{"confirmed":true}}}}]"#);
    let fake = format!(r#"[{{"txid":"{id}","vout":0,"value":5000,"status":{{"confirmed":true}}}},{{"txid":"{id}","vout":1,"value":99999999,"status":{{"confirmed":true}}}}]"#);
    let f = Fake::default().one(A, "/address/x/utxo", Some(&real)).one(B, "/address/x/utxo", Some(&real)).one(C, "/address/x/utxo", Some(&fake));
    let coins = chain(f).utxos("x").unwrap();
    assert_eq!(coins, vec![Utxo { txid: id.parse::<Txid>().unwrap(), vout: 0, value: 5000, confirmed: true }]);
}

#[test]
fn spends_keep_only_bytes_that_spend_the_output() {
    let lock = tx(OutPoint::null(), 9000);
    let lid = lock.compute_txid();
    let spend = tx(OutPoint { txid: lid, vout: 0 }, 8000);
    let junk = tx(OutPoint::null(), 1);
    let (sid, jid) = (spend.compute_txid(), junk.compute_txid());
    let outspends = |id: Txid| format!(r#"[{{"spent":true,"txid":"{id}"}}]"#);
    let f = Fake::default()
        .one(A, &format!("/tx/{lid}/outspends"), Some(&outspends(sid)))
        .one(B, &format!("/tx/{lid}/outspends"), Some(&outspends(sid)))
        .one(C, &format!("/tx/{lid}/outspends"), Some(&outspends(jid)))
        .all(&format!("/tx/{sid}/hex"), Some(&serialize_hex(&spend)))
        .all(&format!("/tx/{jid}/hex"), Some(&serialize_hex(&junk)));
    let s = chain(f).spends(&lid, 0, None);
    assert_eq!(s.unspent, Some(false));
    assert_eq!(s.candidates.iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![sid]);
}

#[test]
fn broadcast_counts_already_known_as_taken() {
    let f = Fake { refuse: vec![B.into(), C.into()], ..Default::default() };
    let b = chain(f).broadcast(&tx(OutPoint::null(), 1));
    assert_eq!(b.accepted, 2);
    assert_eq!(b.errors, vec!["bad-txns".to_string()]);
}

#[test]
fn fee_rate_is_the_median_so_one_explorer_cannot_push_it() {
    let f = Fake::default()
        .one(A, "/v1/fees/recommended", Some(r#"{"fastestFee":3}"#))
        .one(B, "/v1/fees/recommended", Some(r#"{"fastestFee":5}"#))
        .one(C, "/v1/fees/recommended", None)
        .one(C, "/fee-estimates", Some(r#"{"2":900}"#));
    assert_eq!(chain(f).fee_rate().unwrap(), 5000);
    let f = Fake::default().one(A, "/v1/fees/recommended", Some(r#"{"fastestFee":3}"#));
    assert!(chain(f).fee_rate().is_err());
}

#[test]
fn the_bots_own_fee_is_the_highest_estimate_but_at_most_three_times_the_median() {
    // 2026-12-05: one explorer said 1 sat/vB while the others said 8 and 10 and blocks cleared at 11.
    let f = Fake::default()
        .one(A, "/v1/fees/recommended", Some(r#"{"fastestFee":8}"#))
        .one(B, "/v1/fees/recommended", Some(r#"{"fastestFee":1}"#))
        .one(C, "/v1/fees/recommended", Some(r#"{"fastestFee":10}"#));
    assert_eq!(chain(f).fee_rate_own().unwrap(), 10_000);
    // One lying high is held to three times the median.
    let f = Fake::default()
        .one(A, "/v1/fees/recommended", Some(r#"{"fastestFee":4}"#))
        .one(B, "/v1/fees/recommended", Some(r#"{"fastestFee":5}"#))
        .one(C, "/v1/fees/recommended", Some(r#"{"fastestFee":900}"#));
    assert_eq!(chain(f).fee_rate_own().unwrap(), 15_000);
    // The same quorum as the median.
    let f = Fake::default().one(A, "/v1/fees/recommended", Some(r#"{"fastestFee":3}"#));
    assert!(chain(f).fee_rate_own().is_err());
}

#[test]
fn the_ladder_steps_up_every_two_hours_and_all_the_way_near_the_end() {
    assert_eq!(ladder_step(3, 0, 40 * 3600), 0);
    assert_eq!(ladder_step(3, 2 * 3600, 40 * 3600), 1);
    assert_eq!(ladder_step(3, 9 * 3600, 40 * 3600), 2);
    assert_eq!(ladder_step(3, 0, 5 * 3600), 2);
}

#[test]
fn a_rung_refused_for_its_fee_is_followed_at_once_by_the_next_and_an_outage_is_not() {
    // Deep review, 2026-12-05: as the page and the watchtower do.
    let ladder = [tx(OutPoint::null(), 1000), tx(OutPoint::null(), 900), tx(OutPoint::null(), 700)];
    let hex = |t: &Transaction| bitcoin::consensus::encode::serialize_hex(t);
    let f = Fake { refuse_tx: vec![(hex(&ladder[0]), "sendrawtransaction RPC error: min relay fee not met".into()), (hex(&ladder[1]), "mempool min fee not met".into())], ..Default::default() };
    let paid = chain(f).pay_out(&ladder, 1000, 1000, 1000 + 86_400).unwrap();
    assert_eq!(paid.step, 2, "the first rung the mempools take");
    assert_eq!(paid.sent.unwrap().accepted, 3);
    // Refused for another reason, or nobody answering: the rung that is due, and no higher.
    let f = Fake { refuse_tx: vec![(hex(&ladder[0]), "connection reset".into())], ..Default::default() };
    assert_eq!(chain(f).pay_out(&ladder, 1000, 1000, 1000 + 86_400).unwrap().step, 0);
}

#[test]
fn with_two_fee_answers_the_higher_counts_up_to_three_times_the_lower() {
    // Deep review, 2026-12-05: the lower was taken.
    let two = |a: &str, b: &str| Fake::default().one(A, "/v1/fees/recommended", Some(a)).one(B, "/v1/fees/recommended", Some(b));
    assert_eq!(chain(two(r#"{"fastestFee":1}"#, r#"{"fastestFee":2}"#)).fee_rate().unwrap(), 2000);
    assert_eq!(chain(two(r#"{"fastestFee":1}"#, r#"{"fastestFee":11}"#)).fee_rate().unwrap(), 3000);
}
