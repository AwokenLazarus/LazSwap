//! Failing regression tests from the 2026-12-02 audit; behavior at eef530f plus the copied bot.

use bitcoin::absolute::LockTime;
use bitcoin::consensus::encode::serialize_hex;
use bitcoin::transaction::Version;
use bitcoin::{Amount, OutPoint, ScriptBuf, Sequence, Transaction, TxIn, TxOut, Witness};
use lazswap_bot::chain::{Chain, Http};
use lazswap_taker::sign::Chain as Coin;
use std::collections::HashMap;
use std::sync::Arc;

const A: &str = "https://a";
const B: &str = "https://b";
const C: &str = "https://c";

#[derive(Default)]
struct Fake {
    get: HashMap<String, Option<String>>,
}

impl Fake {
    fn all(mut self, path: &str, body: Option<&str>) -> Self {
        for base in [A, B, C] {
            self.get.insert(format!("{base}/api{path}"), body.map(String::from));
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

    fn post(&self, _url: &str, _body: &str) -> Result<String, String> {
        unreachable!()
    }
}

fn tx(spending: OutPoint, value: u64) -> Transaction {
    Transaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: vec![TxIn { previous_output: spending, script_sig: ScriptBuf::new(), sequence: Sequence::MAX, witness: Witness::new() }],
        output: vec![TxOut { value: Amount::from_sat(value), script_pubkey: ScriptBuf::new() }],
    }
}

#[test]
fn one_explorer_cannot_hide_the_real_spend_behind_twelve_sorted_fake_ids() {
    let lock = tx(OutPoint::null(), 9000);
    let lock_id = lock.compute_txid();
    let outpoint = OutPoint { txid: lock_id, vout: 0 };
    let spend = (8000..)
        .map(|value| tx(outpoint, value))
        .find(|tx| tx.compute_txid().to_string().starts_with(['c', 'd', 'e', 'f']))
        .unwrap();
    let spend_id = spend.compute_txid();
    let fake_ids: Vec<String> = (1..=12).map(|n| format!("{n:064x}")).collect();
    let junk = serialize_hex(&tx(OutPoint::null(), 1));
    let real_outspends = format!(r#"[{{"spent":true,"txid":"{spend_id}"}}]"#);
    let history = |ids: &[String]| serde_json::to_string(&ids.iter().map(|txid| serde_json::json!({
        "txid": txid,
        "vin": [{"txid": lock_id.to_string(), "vout": 0}],
    })).collect::<Vec<_>>()).unwrap();

    let mut fake = Fake::default()
        .all(&format!("/tx/{lock_id}/outspends"), Some(&real_outspends))
        .all("/address/lock/txs", Some(&history(&[spend_id.to_string()])))
        .all(&format!("/tx/{spend_id}/hex"), Some(&serialize_hex(&spend)));
    fake = fake.one(A, "/address/lock/txs", Some(&history(&fake_ids)));
    for id in fake_ids {
        fake = fake.one(A, &format!("/tx/{id}/hex"), Some(&junk));
    }

    let chain = Chain::new(Coin::Btc, &[A, B, C], Arc::new(fake));
    let seen = chain.spends(&lock_id, 0, Some("lock"));
    assert_eq!(seen.unspent, Some(false));
    assert!(seen.candidates.iter().any(|(id, _)| *id == spend_id), "the real spend was truncated before its bytes were checked");
}
