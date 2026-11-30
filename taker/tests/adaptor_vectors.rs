//! The adaptor signatures against BasicSwap's own library (`scripts/adaptor_vectors.py`).

use lazswap_taker::adaptor::{dec_sig, enc_sign, enc_verify, rec_enc_key, Error, CIPHERTEXT_LEN};
use serde_json::Value;

fn bytes<const N: usize>(v: &Value, field: &str) -> [u8; N] {
    hex::decode(v[field].as_str().unwrap()).unwrap().try_into().unwrap_or_else(|_| panic!("{field}"))
}

fn vectors() -> Value {
    serde_json::from_str(include_str!("data/adaptor_vectors.json")).unwrap()
}

#[test]
fn every_step_matches_basicswap_byte_for_byte() {
    let all = vectors();
    let valid = all["valid"].as_array().unwrap();
    assert_eq!(valid.len(), 64);
    for v in valid {
        let (sk_s, sk_e): ([u8; 32], [u8; 32]) = (bytes(v, "sign_key"), bytes(v, "encrypt_key"));
        let (pk_s, pk_e): ([u8; 33], [u8; 33]) = (bytes(v, "sign_pubkey"), bytes(v, "encrypt_pubkey"));
        let msg: [u8; 32] = bytes(v, "msg");
        let ct: [u8; CIPHERTEXT_LEN] = bytes(v, "ciphertext");
        let sig = hex::decode(v["signature"].as_str().unwrap()).unwrap();

        assert_eq!(enc_sign(&sk_s, &pk_e, &msg).unwrap(), ct, "the same ciphertext");
        assert_eq!(enc_verify(&pk_s, &pk_e, &msg, &ct), Ok(()));
        assert_eq!(dec_sig(&sk_e, &ct).unwrap(), sig, "the same signature");
        assert_eq!(rec_enc_key(&pk_e, &ct, &sig).unwrap(), bytes::<32>(v, "recovered_key"));
    }
}

#[test]
fn what_basicswap_refuses_is_refused() {
    let all = vectors();
    let invalid = all["invalid"].as_array().unwrap();
    assert_eq!(invalid.len(), 144);
    for v in invalid {
        let got = enc_verify(&bytes(v, "sign_pubkey"), &bytes(v, "encrypt_pubkey"), &bytes(v, "msg"), &bytes(v, "ciphertext"));
        assert!(got.is_err(), "{}: accepted", v["why"]);
    }
}

#[test]
fn a_signature_from_another_ciphertext_recovers_no_key() {
    let all = vectors();
    let valid = all["valid"].as_array().unwrap();
    let (a, b) = (&valid[3], &valid[4]);
    let sig_b = hex::decode(b["signature"].as_str().unwrap()).unwrap();
    assert_eq!(rec_enc_key(&bytes(a, "encrypt_pubkey"), &bytes(a, "ciphertext"), &sig_b), Err(Error::KeyNotRecovered));
    // A signature with its hash type byte still on is not DER.
    let mut sig_a = hex::decode(a["signature"].as_str().unwrap()).unwrap();
    sig_a.push(0x21);
    assert_eq!(rec_enc_key(&bytes(a, "encrypt_pubkey"), &bytes(a, "ciphertext"), &sig_a), Err(Error::InvalidSignature));
}
