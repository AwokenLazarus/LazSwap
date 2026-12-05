//! Deep review, 2026-12-05: a claim (or refund) whose signer used another hash type for their own
//! signature is the same transaction and as valid on the chain. It must be seen for what it is:
//! otherwise the seller never reads the secret, and the buyer keeps both coins.

use bitcoin::absolute::LockTime;
use bitcoin::secp256k1::{ecdsa::Signature, Message, PublicKey, Secp256k1, SecretKey};
use bitcoin::sighash::{EcdsaSighashType, SighashCache};
use bitcoin::{Amount, OutPoint, ScriptBuf, Transaction, TxIn, TxOut, Witness};
use lazswap_taker::protocol2::*;
use lazswap_taker::sighash::{unified_sighash, ScriptType};
use lazswap_taker::sign::{self, Chain};
use lazswap_taker::swap2;
use lazswap_taker::wallet::Utxo;

const NOW: u32 = 1_800_000_000;
const KT: [u8; 32] = [4; 32];

fn script(n: u8) -> ScriptBuf { sign::p2wpkh_script(&sign::pubkey(&[n; 32]).unwrap()) }
fn paying(spk: ScriptBuf, sats: u64) -> Transaction {
    Transaction { version: bitcoin::transaction::Version::TWO, lock_time: LockTime::ZERO, input: vec![TxIn { previous_output: OutPoint::null(), ..Default::default() }], output: vec![TxOut { value: Amount::from_sat(sats), script_pubkey: spk }] }
}

/// Emulates CHECKMULTISIG for one signature: the hash type byte picks the message.
fn consensus_sig_ok(chain_b: Chain, tx: &Transaction, script: &ScriptBuf, value: u64, pubkey: &[u8; 33], sig: &[u8]) -> bool {
    let (ty, der) = sig.split_last().unwrap();
    let mut unsigned = tx.clone();
    unsigned.input[0].witness = Witness::new();
    let hash: [u8; 32] = if ty & 0x20 != 0 {
        assert_eq!(chain_b, Chain::Xbt);
        unified_sighash(script.as_bytes(), &unsigned, 0, *ty, ScriptType::WitnessV0, &[TxOut { value: Amount::from_sat(value), script_pubkey: script.to_p2wsh() }]).unwrap()
    } else {
        use bitcoin::hashes::Hash;
        SighashCache::new(&unsigned).p2wsh_signature_hash(0, script, Amount::from_sat(value), EcdsaSighashType::from_consensus(*ty as u32)).unwrap().to_byte_array()
    };
    let secp = Secp256k1::verification_only();
    secp.verify_ecdsa(&Message::from_digest(hash), &Signature::from_der(der).unwrap(), &PublicKey::from_slice(pubkey).unwrap()).is_ok()
}

fn run(chain_a: Chain, chain_b: Chain, new_type: u8) {
    let terms = Terms { chain_a, chain_b, amount_a: 300_000, amount_b: 80_000_000, fee_rate_a: 2000, fee_rate_b: 2000, service_fee: None };
    let mut seller = Seller::new(terms.clone(), [1; 32], script(2), script(3)).unwrap();
    let listing = seller.listing().unwrap();
    let taker = Taker::new(terms.clone(), KT, [5; 32], listing.clone(), script(6), script(7), NOW).unwrap();
    let lock_a_tx = paying(taker.lock_a_script().unwrap().to_p2wsh(), 300_000);
    let (take, _) = taker.take(&lock_a_tx).unwrap();
    let utxos = [Utxo { txid: paying(script(9), 1).compute_txid(), vout: 0, value: 80_010_000 }];
    let visit = seller.lock(&take, &[8u8; 32], &utxos, NOW).unwrap();
    let claim = taker.claim(&visit.locked, NOW).unwrap();
    let lock_b_script = visit.finisher.lock_b_script.clone();
    let (kt, ks) = (take.kt, listing.ks);

    // The honest claim is recognised.
    assert_eq!(classify_spend(chain_b, &visit.lock_b_tx, &lock_b_script, &kt, &ks, &ks, &claim), Ok(SpendKind::Claim));

    // The buyer re-signs ITS OWN half with another hash type. Same transaction, same txid.
    let mut unsigned = claim.clone();
    unsigned.input[0].witness = Witness::new();
    let hash: [u8; 32] = if new_type & 0x20 != 0 {
        unified_sighash(lock_b_script.as_bytes(), &unsigned, 0, new_type, ScriptType::WitnessV0, &[TxOut { value: Amount::from_sat(80_000_000), script_pubkey: lock_b_script.to_p2wsh() }]).unwrap()
    } else {
        use bitcoin::hashes::Hash;
        SighashCache::new(&unsigned).p2wsh_signature_hash(0, &lock_b_script, Amount::from_sat(80_000_000), EcdsaSighashType::from_consensus(new_type as u32)).unwrap().to_byte_array()
    };
    let secp = Secp256k1::new();
    let mut sig_t = secp.sign_ecdsa(&Message::from_digest(hash), &SecretKey::from_slice(&KT).unwrap()).serialize_der().to_vec();
    sig_t.push(new_type);
    let items: Vec<Vec<u8>> = claim.input[0].witness.iter().map(|i| i.to_vec()).collect();
    let sig_s = items[2].clone();
    let mut evil = claim.clone();
    evil.input[0].witness = swap2::claim_witness(&sig_t, &sig_s, &lock_b_script);
    assert_eq!(evil.compute_txid(), claim.compute_txid(), "the very same transaction");

    // Both signatures are valid as the chain would check them.
    assert!(consensus_sig_ok(chain_b, &evil, &lock_b_script, 80_000_000, &kt, &sig_t), "buyer's signature valid under its own hash type");
    assert!(consensus_sig_ok(chain_b, &evil, &lock_b_script, 80_000_000, &ks, &sig_s), "seller's signature valid");

    // It is judged the claim it is, and the secret comes out of it (before the fix of 2026-12-05 it
    // was thrown away: the seller never paid itself, and the buyer took its own payment back too).
    assert_eq!(classify_spend(chain_b, &visit.lock_b_tx, &lock_b_script, &kt, &ks, &ks, &evil), Ok(SpendKind::Claim));
    assert!(!visit.finisher.finish_all(&evil).unwrap().is_empty());

    // A high S, which a block may carry: still the claim.
    let mut high = evil.clone();
    let flipped = {
        let (ty, der) = sig_t.split_last().unwrap();
        let mut s = Signature::from_der(der).unwrap().serialize_compact();
        let n = k256_order_minus(&s[32..]);
        s[32..].copy_from_slice(&n);
        let mut v = der_of(&s);
        v.push(*ty);
        v
    };
    high.input[0].witness = swap2::claim_witness(&flipped, &sig_s, &lock_b_script);
    assert_eq!(classify_spend(chain_b, &visit.lock_b_tx, &lock_b_script, &kt, &ks, &ks, &high), Ok(SpendKind::Claim));

    // A signature by another key, or on another transaction, is still nothing.
    let mut wrong = secp.sign_ecdsa(&Message::from_digest(hash), &SecretKey::from_slice(&[9; 32]).unwrap()).serialize_der().to_vec();
    wrong.push(new_type);
    let mut fake = claim.clone();
    fake.input[0].witness = swap2::claim_witness(&wrong, &sig_s, &lock_b_script);
    assert!(classify_spend(chain_b, &visit.lock_b_tx, &lock_b_script, &kt, &ks, &ks, &fake).is_err());
    let mut moved = evil.clone();
    moved.output[0].value = Amount::from_sat(moved.output[0].value.to_sat() - 1);
    assert!(classify_spend(chain_b, &visit.lock_b_tx, &lock_b_script, &kt, &ks, &ks, &moved).is_err(), "the seller signed these outputs and no others");
}

/// The curve's order less `s`, big-endian.
fn k256_order_minus(s: &[u8]) -> [u8; 32] {
    const N: [u8; 32] = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xfe, 0xba, 0xae, 0xdc, 0xe6, 0xaf, 0x48, 0xa0, 0x3b, 0xbf, 0xd2, 0x5e, 0x8c, 0xd0, 0x36, 0x41, 0x41];
    let (mut out, mut borrow) = ([0u8; 32], 0i16);
    for i in (0..32).rev() {
        let d = N[i] as i16 - s[i] as i16 - borrow;
        out[i] = d.rem_euclid(256) as u8;
        borrow = (d < 0) as i16;
    }
    out
}

/// DER of a compact (r, s), without the low-S rule.
fn der_of(rs: &[u8; 64]) -> Vec<u8> {
    let int = |b: &[u8]| {
        let mut v: Vec<u8> = b.iter().copied().skip_while(|x| *x == 0).collect();
        if v.first().map_or(true, |x| x & 0x80 != 0) { v.insert(0, 0); }
        let mut out = vec![0x02, v.len() as u8];
        out.extend(v);
        out
    };
    let (r, s) = (int(&rs[..32]), int(&rs[32..]));
    let mut out = vec![0x30, (r.len() + s.len()) as u8];
    out.extend(r);
    out.extend(s);
    out
}

#[test]
fn btc_lock_b_claimed_with_anyonecanpay() { run(Chain::Xbt, Chain::Btc, 0x81); }
#[test]
fn btc_lock_b_claimed_with_sighash_none() { run(Chain::Xbt, Chain::Btc, 0x02); }
#[test]
fn xbt_lock_b_claimed_with_plain_all() { run(Chain::Btc, Chain::Xbt, 0x01); }
#[test]
fn xbt_lock_b_claimed_with_unified_anyonecanpay() { run(Chain::Btc, Chain::Xbt, 0xa1); }
