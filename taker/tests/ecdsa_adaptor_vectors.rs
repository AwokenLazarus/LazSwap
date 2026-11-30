//! The adaptor signature against vectors published by others: the eleven spec vectors in
//! secp256k1-zkp's tests (`src/modules/ecdsa_adaptor/tests_impl.h`, commit 6a01f716) and the
//! same eleven as the DLC specification publishes them (dlcspecs master,
//! `test/ecdsa_adaptor.json`).

use lazswap_taker::ecdsa_adaptor::{decrypt, encrypt, recover, verify, well_formed, ADAPTOR_SIG_LEN};
use serde_json::Value;

fn h<const N: usize>(v: &Value, field: &str) -> [u8; N] {
    hex::decode(v[field].as_str().unwrap_or_else(|| panic!("{field}"))).unwrap().try_into().unwrap_or_else(|_| panic!("{field} length"))
}

fn split(sig64: &[u8; 64]) -> ([u8; 32], [u8; 32]) {
    (sig64[..32].try_into().unwrap(), sig64[32..].try_into().unwrap())
}

#[test]
fn secp256k1_zkp_spec_vectors() {
    let vectors: Vec<Value> = serde_json::from_str(include_str!("data/ecdsa_adaptor_zkp_vectors.json")).unwrap();
    assert_eq!(vectors.len(), 11);
    let (mut verified, mut decrypted, mut recovered, mut serial) = (0, 0, 0, 0);
    for v in &vectors {
        let n = v["n"].as_u64().unwrap();
        let sig: [u8; ADAPTOR_SIG_LEN] = h(v, "adaptor_sig");
        if let Some(expected) = v["expect_verify"].as_u64() {
            let got = verify(&sig, &h(v, "pubkey"), &h(v, "message_hash"), &h(v, "encryption_key"));
            assert_eq!(got.is_ok(), expected == 1, "vector {n}: verify");
            verified += 1;
        }
        if let Some(expected) = v["expect_decrypt"].as_u64() {
            // The reference decrypts whatever it is given; "0" means the result is another signature.
            let (r, s) = decrypt(&h(v, "decryption_key"), &sig).unwrap();
            let same = [r, s].concat() == h::<64>(v, "signature");
            assert_eq!(same, expected == 1, "vector {n}: decrypt");
            decrypted += 1;
        }
        if let Some(expected) = v["expect_recover"].as_u64() {
            let (r, s) = split(&h(v, "signature"));
            let got = recover(&r, &s, &sig, &h(v, "encryption_key"));
            assert_eq!(got.is_ok(), expected == 1, "vector {n}: recover");
            if v["recover_key_arg"] == "decryption_key" && expected == 1 {
                assert_eq!(got.unwrap(), h::<32>(v, "decryption_key"), "vector {n}: the recovered key");
            }
            recovered += 1;
        }
        if let Some(expected) = v["expect_serialization"].as_u64() {
            assert_eq!(well_formed(&sig), expected == 1, "vector {n}: serialization");
            serial += 1;
        }
    }
    assert_eq!((verified, decrypted, recovered, serial), (3, 5, 6, 5));
}

#[test]
fn dlc_specification_vectors() {
    // The specification's own file (dlcspecs master, test/ecdsa_adaptor.json): the same eleven
    // adaptor signatures as the reference implementation tests, read here from the spec's side.
    let vectors: Vec<Value> = serde_json::from_str(include_str!("data/ecdsa_adaptor_dlcspec.json")).unwrap();
    let zkp: Vec<Value> = serde_json::from_str(include_str!("data/ecdsa_adaptor_zkp_vectors.json")).unwrap();
    assert_eq!(vectors.len(), 11);
    for (n, v) in vectors.iter().enumerate() {
        assert_eq!(v["adaptor_sig"], zkp[n]["adaptor_sig"], "vector {n} is the same in both sources");
        let sig: [u8; ADAPTOR_SIG_LEN] = h(v, "adaptor_sig");
        let failing = v["error"].is_string();
        match v["kind"].as_str().unwrap() {
            "verification" => {
                let ok = verify(&sig, &h(v, "public_signing_key"), &h(v, "message_hash"), &h(v, "encryption_key")).is_ok();
                assert_eq!(ok, !failing, "vector {n}: {}", v["comment"]);
                if !failing {
                    let (r, s) = decrypt(&h(v, "decryption_key"), &sig).unwrap();
                    assert_eq!([r, s].concat(), h::<64>(v, "signature"), "vector {n}: decrypts to the published signature");
                    assert_eq!(recover(&r, &s, &sig, &h(v, "encryption_key")).unwrap(), h::<32>(v, "decryption_key"));
                }
            }
            "recovery" => {
                let (r, s) = split(&h(v, "signature"));
                let got = recover(&r, &s, &sig, &h(v, "encryption_key"));
                // A recovery vector with an error either fails to recover, or (when it carries a
                // decryption key) is one where decrypting does not give the listed signature.
                if let (Ok(key), Some(want)) = (&got, v["decryption_key"].as_str()) {
                    assert_eq!(hex::encode(key), want, "vector {n}: the recovered key");
                } else {
                    assert!(failing, "vector {n}: {}", v["comment"]);
                }
            }
            "serialization" => assert_eq!(well_formed(&sig), !failing, "vector {n}: {}", v["comment"]),
            other => panic!("unknown kind {other}"),
        }
    }
}

#[test]
fn what_it_makes_verifies_decrypts_and_gives_the_key_back() {
    for i in 1u8..=40 {
        let (x, y, msg) = ([i; 32], [i.wrapping_mul(7).max(1); 32], [i.wrapping_add(100); 32]);
        let (xp, yp) = (lazswap_taker::sign::pubkey(&x).unwrap(), lazswap_taker::sign::pubkey(&y).unwrap());
        let aux = [i ^ 0x5a; 32];
        for sig in [encrypt(&x, &yp, &msg, None).unwrap(), encrypt(&x, &yp, &msg, Some(&aux)).unwrap()] {
            verify(&sig, &xp, &msg, &yp).unwrap();
            let (r, s) = decrypt(&y, &sig).unwrap();
            assert_eq!(recover(&r, &s, &sig, &yp).unwrap(), y);
            // The decrypted signature is a valid ECDSA signature by x on msg.
            let mut der = lazswap_taker::ecdsa_adaptor::decrypt_der(&y, &sig).unwrap();
            der.push(0x01);
            lazswap_taker::sign::Chain::Btc.verify(&xp, &msg, &der).unwrap();
            // Bound to each of signer, message and encryption key.
            assert!(verify(&sig, &yp, &msg, &yp).is_err());
            assert!(verify(&sig, &xp, &[0u8; 32], &yp).is_err());
            assert!(verify(&sig, &xp, &msg, &xp).is_err());
        }
        assert_eq!(encrypt(&x, &yp, &msg, None).unwrap(), encrypt(&x, &yp, &msg, None).unwrap(), "deterministic without aux");
    }
}

/// Signatures made by secp256k1-zkp itself (commit a2c9ab3, `scripts/zkp_encrypt_vectors.c`,
/// built with gcc): what this code encrypts must be the same 162 bytes, with and without
/// auxiliary randomness. This covers encryption, which the published vectors do not.
#[test]
fn encrypts_exactly_as_secp256k1_zkp_does() {
    let vectors: Vec<Value> = serde_json::from_str(include_str!("data/ecdsa_adaptor_zkp_encrypt.json")).unwrap();
    assert_eq!(vectors.len(), 24);
    for (n, v) in vectors.iter().enumerate() {
        let (sk, dk, msg, aux): ([u8; 32], [u8; 32], [u8; 32], [u8; 32]) = (h(v, "sk"), h(v, "dk"), h(v, "msg"), h(v, "aux"));
        let (pk, ek): ([u8; 33], [u8; 33]) = (h(v, "pk"), h(v, "ek"));
        assert_eq!(lazswap_taker::sign::pubkey(&sk).unwrap(), pk);
        assert_eq!(hex::encode(encrypt(&sk, &ek, &msg, None).unwrap()), v["sig"].as_str().unwrap(), "vector {n}: without aux");
        assert_eq!(hex::encode(encrypt(&sk, &ek, &msg, Some(&aux)).unwrap()), v["sig_aux"].as_str().unwrap(), "vector {n}: with aux");
        let theirs: [u8; ADAPTOR_SIG_LEN] = h(v, "sig_aux");
        verify(&theirs, &pk, &msg, &ek).unwrap();
        let (r, s) = decrypt(&dk, &theirs).unwrap();
        assert_eq!(recover(&r, &s, &theirs, &ek).unwrap(), dk);
    }
}
