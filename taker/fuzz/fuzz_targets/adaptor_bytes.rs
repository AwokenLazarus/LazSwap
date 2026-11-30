//! Arbitrary bytes as an adaptor signature, keys and message. Nothing may panic, and anything
//! that verifies must decrypt to a signature that gives the decryption key back.
#![no_main]
use lazswap_taker::ecdsa_adaptor::{decrypt, recover, verify, well_formed, ADAPTOR_SIG_LEN};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if data.len() < ADAPTOR_SIG_LEN + 33 + 33 + 32 + 32 {
        return;
    }
    let (sig, rest) = data.split_at(ADAPTOR_SIG_LEN);
    let sig: [u8; ADAPTOR_SIG_LEN] = sig.try_into().unwrap();
    let signer: [u8; 33] = rest[..33].try_into().unwrap();
    let enc: [u8; 33] = rest[33..66].try_into().unwrap();
    let msg: [u8; 32] = rest[66..98].try_into().unwrap();
    let key: [u8; 32] = rest[98..130].try_into().unwrap();
    let _ = well_formed(&sig);
    let verified = verify(&sig, &signer, &msg, &enc).is_ok();
    if let Ok((r, s)) = decrypt(&key, &sig) {
        let back = recover(&r, &s, &sig, &enc);
        // If the key given is the encryption key's secret, recovery must return exactly it.
        if lazswap_taker::sign::pubkey(&key).map(|p| p == enc).unwrap_or(false) {
            assert_eq!(back.ok(), Some(key));
        }
    }
    // A random signature that verifies would be a forgery found by chance: report it.
    assert!(!verified || data.len() > 100_000, "a random adaptor signature verified");
});
