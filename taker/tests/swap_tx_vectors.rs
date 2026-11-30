//! The swap's scripts and transactions against the LazSwap fork of BasicSwap
//! (`scripts/swap_tx_vectors.py`).

use bitcoin::consensus::{deserialize, serialize};
use bitcoin::{ScriptBuf, Transaction};
use lazswap_taker::swap_tx::*;
use serde_json::Value;

fn raw(v: &Value, field: &str) -> Vec<u8> {
    hex::decode(v[field].as_str().unwrap_or_else(|| panic!("{field}"))).unwrap()
}

fn arr<const N: usize>(v: &Value, field: &str) -> [u8; N] {
    raw(v, field).try_into().unwrap()
}

fn cases() -> Vec<Value> {
    serde_json::from_str(include_str!("data/swap_tx_vectors.json")).unwrap()
}

#[test]
fn every_transaction_is_built_as_basicswap_builds_it() {
    let cases = cases();
    assert_eq!(cases.len(), 48);
    let mut with_fee = 0;
    for (i, c) in cases.iter().enumerate() {
        let (kal, kaf): ([u8; 33], [u8; 33]) = (arr(c, "kal"), arr(c, "kaf"));
        let fee_rate = c["fee_rate"].as_u64().unwrap();
        let (lock1, csv) = (c["lock1"].as_u64().unwrap() as u32, c["csv"].as_u64().unwrap() as u32);

        let script = lock_script(&kal, &kaf);
        assert_eq!(script.as_bytes(), raw(c, "lock_script"), "{i}: lock script");
        let lock_tx: Transaction = deserialize(&raw(c, "lock_tx")).unwrap();

        let (refund, refund_script) = lock_refund_tx(&lock_tx, &script, &kal, &kaf, lock1, csv, fee_rate).unwrap();
        assert_eq!(refund_script.as_bytes(), raw(c, "lock_refund_script"), "{i}: refund script, csv {csv}");
        assert_eq!(serialize(&refund), raw(c, "lock_refund_tx"), "{i}: lock refund");
        assert_eq!(refund.output[0].value.to_sat(), c["lock_refund_value"].as_u64().unwrap());

        let refund_spend = lock_refund_spend_tx(&refund, &refund_script, &arr(c, "refund_to"), fee_rate).unwrap();
        assert_eq!(serialize(&refund_spend), raw(c, "lock_refund_spend_tx"), "{i}: refund spend");

        let fee = (!c["service_fee"].is_null()).then(|| {
            let f = &c["service_fee"];
            let fee = ServiceFee::of(c["value"].as_u64().unwrap(), f["ppm"].as_u64().unwrap(), f["min_sats"].as_u64().unwrap(), ScriptBuf::from(raw(f, "script"))).unwrap();
            assert_eq!(fee.value, f["value"].as_u64().unwrap(), "{i}: service fee");
            with_fee += 1;
            fee
        });
        let dest = ScriptBuf::from(raw(c, "dest_script"));
        let spend = lock_spend_tx(&lock_tx, &script, dest.clone(), fee_rate, fee.as_ref(), Some(&refund)).unwrap();
        assert_eq!(serialize(&spend), raw(c, "lock_spend_tx"), "{i}: lock spend");
        assert_eq!(spend.output.len(), 1 + usize::from(fee.is_some()));
        let spend = lock_spend_tx(&lock_tx, &script, dest, fee_rate, fee.as_ref(), None).unwrap();
        assert_eq!(serialize(&spend), raw(c, "lock_spend_tx_own_fee"), "{i}: lock spend, own fee");
    }
    assert_eq!(with_fee, 32);
}

#[test]
fn what_cannot_be_built_is_an_error() {
    let c = &cases()[0];
    let (kal, kaf): ([u8; 33], [u8; 33]) = (arr(c, "kal"), arr(c, "kaf"));
    let lock_tx: Transaction = deserialize(&raw(c, "lock_tx")).unwrap();
    let script = lock_script(&kal, &kaf);
    let other = lock_script(&kaf, &kal);
    assert_eq!(lock_refund_tx(&lock_tx, &other, &kal, &kaf, 96, 144, 1000).unwrap_err(), Error::OutputNotFound);
    // A fee the coin cannot pay.
    assert_eq!(lock_refund_tx(&lock_tx, &script, &kal, &kaf, 96, 144, u64::MAX / 1000).unwrap_err(), Error::AmountTooLow);
    assert_eq!(ServiceFee::of(1, 100_001, 546, ScriptBuf::new()).unwrap_err(), Error::ServiceFeeTooHigh);
    // The payout's fee is taken from a refund of this lock, not of another.
    assert_eq!(lock_spend_tx(&lock_tx, &script, ScriptBuf::new(), 1000, None, Some(&lock_tx)).unwrap_err(), Error::BadLockRefund);
}
