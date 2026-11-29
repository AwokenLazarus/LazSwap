//! The unified sighash against Bitcoin Knots' own vectors.

use bitcoin::consensus::deserialize;
use bitcoin::absolute::LockTime;
use bitcoin::transaction::Version;
use bitcoin::{Amount, ScriptBuf, Transaction, TxIn, TxOut};
use lazswap_taker::sighash::{
    unified_sighash, Error, ScriptType, SIGHASH_ALL, SIGHASH_SINGLE, SIGHASH_UNIFIED,
};

#[test]
fn knots_vectors() {
    let rows: serde_json::Value =
        serde_json::from_str(include_str!("data/unified_sighash.json")).unwrap();
    let (mut base, mut witness, mut unreadable) = (0, 0, 0);
    for row in rows.as_array().unwrap().iter().skip(1) {
        let script_type = match row[4].as_u64().unwrap() {
            0 => ScriptType::Base,
            1 => ScriptType::WitnessV0,
            _ => continue, // taproot: not ours to compute
        };
        let script_code = hex::decode(row[0].as_str().unwrap()).unwrap();
        // The vectors are random bytes shaped like transactions; a few are not ones this
        // parser reads. They are counted, and the count is bounded below.
        let Ok(tx) = deserialize::<Transaction>(&hex::decode(row[1].as_str().unwrap()).unwrap()) else {
            unreadable += 1;
            continue;
        };
        let input = row[2].as_u64().unwrap() as usize;
        let hash_type = (row[3].as_i64().unwrap() & 0xff) as u8;
        let spent: Vec<TxOut> = row[5]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| TxOut {
                value: Amount::from_sat(o[0].as_i64().unwrap() as u64),
                script_pubkey: ScriptBuf::from_bytes(hex::decode(o[1].as_str().unwrap()).unwrap()),
            })
            .collect();
        let got = unified_sighash(&script_code, &tx, input, hash_type, script_type, &spent).unwrap();
        assert_eq!(hex::encode(got), row[6].as_str().unwrap(), "{row}");
        match script_type {
            ScriptType::Base => base += 1,
            ScriptType::WitnessV0 => witness += 1,
        }
    }
    assert!(base > 10 && witness > 10, "checked {base} bare and {witness} segwit vectors");
    assert!(unreadable * 10 < base + witness, "{unreadable} vectors could not be read");
}

#[test]
fn refuses_what_it_cannot_sign() {
    let tx = Transaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: vec![TxIn::default()],
        output: vec![TxOut { value: Amount::from_sat(1_000), script_pubkey: ScriptBuf::new() }],
    };
    let spent = vec![TxOut { value: Amount::from_sat(2_000), script_pubkey: ScriptBuf::new() }];
    let unified = SIGHASH_ALL | SIGHASH_UNIFIED;
    let hash = |input, hash_type, spent: &[TxOut]| {
        unified_sighash(&[0x51], &tx, input, hash_type, ScriptType::WitnessV0, spent)
    };
    assert_eq!(hash(0, SIGHASH_ALL, &spent), Err(Error::NotUnified));
    assert_eq!(hash(0, unified, &[]), Err(Error::SpentOutputsMismatch));
    assert_eq!(hash(1, unified, &spent), Err(Error::InputOutOfRange));
    assert_eq!(hash(1, SIGHASH_SINGLE | SIGHASH_UNIFIED, &spent), Err(Error::InputOutOfRange));
    let all = hash(0, unified, &spent).unwrap();
    // every spent amount is committed to
    let other = vec![TxOut { value: Amount::from_sat(2_001), script_pubkey: ScriptBuf::new() }];
    assert_ne!(hash(0, unified, &other).unwrap(), all);
    // and so is the hash type byte
    assert_ne!(hash(0, SIGHASH_SINGLE | SIGHASH_UNIFIED, &spent).unwrap(), all);
}
