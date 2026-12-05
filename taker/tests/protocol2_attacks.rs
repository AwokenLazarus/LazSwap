//! Attacks found in review, each as a test that must now fail for the attacker.

use bitcoin::hashes::{sha256, Hash};
use bitcoin::{Amount, OutPoint, ScriptBuf, Transaction, TxIn, TxOut};
use k256::elliptic_curve::ops::Reduce;
use k256::elliptic_curve::point::AffineCoordinates;
use k256::elliptic_curve::sec1::ToSec1Point;
use k256::{FieldBytes, ProjectivePoint, Scalar};
use lazswap_taker::ecdsa_adaptor;
use lazswap_taker::protocol2::FeeTerms;
use lazswap_taker::protocol2::{Error, Esig, Finisher, Seller, Taker, Terms, TAKER_LOCK_SECS};
use lazswap_taker::sign::{self, Chain};
use lazswap_taker::swap2;
use lazswap_taker::wallet::Utxo;

const NOW: u32 = 1_800_000_000;

fn script(n: u8) -> ScriptBuf {
    sign::p2wpkh_script(&sign::pubkey(&[n; 32]).unwrap())
}

fn paying(spk: ScriptBuf, sats: u64) -> Transaction {
    Transaction {
        version: bitcoin::transaction::Version::TWO,
        lock_time: bitcoin::absolute::LockTime::ZERO,
        input: vec![TxIn { previous_output: OutPoint::null(), ..Default::default() }],
        output: vec![TxOut { value: Amount::from_sat(sats), script_pubkey: spk }],
    }
}

fn terms() -> Terms {
    Terms { chain_a: Chain::Btc, chain_b: Chain::Xbt, amount_a: 300_000, amount_b: 80_000_000, fee_rate_a: 2000, fee_rate_b: 2000, service_fee: None }
}

fn utxos() -> [Utxo; 1] {
    [Utxo { txid: paying(script(9), 1).compute_txid(), vout: 0, value: 80_010_000 }]
}

fn red(b: [u8; 32]) -> Scalar {
    <Scalar as Reduce<FieldBytes>>::reduce(&FieldBytes::from(b))
}

fn h(label: &str) -> Scalar {
    red(sha256::Hash::hash(label.as_bytes()).to_byte_array())
}

fn ser(p: ProjectivePoint) -> [u8; 33] {
    p.to_affine().to_sec1_point(true).as_bytes().try_into().unwrap()
}

/// A forged adaptor signature. The signer picks R' = k·G and R = u·G unrelated, commits to
/// proof nonces a·G and b·G, and only then solves for the encryption key Y that makes the
/// proof's equations hold. That works against a proof whose challenge leaves Y out (the
/// format this code first used, since removed). Against the published proof it cannot: Y is
/// in the challenge, so it must be fixed before the challenge is, and the solved-for Y is
/// another one.
struct Forgery {
    standard: [u8; 162],
    standard_keys: [[u8; 33]; 2],
}

fn forge(d: [u8; 32], m: [u8; 32]) -> Forgery {
    let g = ProjectivePoint::GENERATOR;
    let (d, m) = (red(d), red(m));
    let (k, u, a, b) = (h("k"), h("u"), h("a"), h("b"));
    let (r1, r2, k1, k2) = (g * k, g * u, g * a, g * b);
    let x: [u8; 32] = r2.to_affine().x().into();
    let s = k.invert().unwrap() * (m + red(x) * d);

    // The standard layout: R (= "k·Y"), R' (= k·G), s', e, s with e = H_DLEQ(R' Y R a·G b·G).
    // The forger must put some Y0 into the hash, then needs s·Y = b·G + e·R, which gives Y1.
    let tagged = |parts: &[[u8; 33]]| {
        let t = sha256::Hash::hash(b"DLEQ").to_byte_array();
        let mut bytes = [t, t].concat();
        parts.iter().for_each(|p| bytes.extend_from_slice(p));
        red(sha256::Hash::hash(&bytes).to_byte_array())
    };
    let y0 = ser(g * h("y0"));
    let e = tagged(&[ser(r1), y0, ser(r2), ser(k1), ser(k2)]);
    let s_proof = a + e * k;
    let y1 = ser((k2 + r2 * e) * s_proof.invert().unwrap());
    let mut std_sig = [0u8; 162];
    std_sig[..33].copy_from_slice(&ser(r2));
    std_sig[33..66].copy_from_slice(&ser(r1));
    std_sig[66..98].copy_from_slice(&s.to_bytes());
    std_sig[98..130].copy_from_slice(&e.to_bytes());
    std_sig[130..].copy_from_slice(&s_proof.to_bytes());
    Forgery { standard: std_sig, standard_keys: [y0, y1] }
}

/// A taker who chose its point Y to fit a made-up proof had the seller lock
/// coin B against a "signature" that decrypts to nothing, then collected B and refunded A.
#[test]
fn a_taker_cannot_forge_its_signature_on_the_sellers_payout() {
    let mut seller = Seller::new(terms(), [1; 32], script(2), script(3)).unwrap();
    let listing = seller.listing().unwrap();
    let kt = [4u8; 32];
    let kt_pub = sign::pubkey(&kt).unwrap();
    let honest = Taker::new(terms(), kt, [5; 32], listing.clone(), script(6), script(7), NOW).unwrap();
    let lock_a_tx = paying(honest.lock_a_script().unwrap().to_p2wsh(), 300_000);
    let (mut take, _) = honest.take(&lock_a_tx).unwrap();

    let script_a = swap2::lock_script(&kt_pub, &listing.ks, &kt_pub, take.refund_a_time);
    let claim_a = swap2::claim_tx(&lock_a_tx, &script_a, listing.recv_a.clone(), 2000, None).unwrap();
    let m = Chain::Btc.sighash_p2wsh(&claim_a, &script_a, 300_000).unwrap();
    let f = forge(kt, m);
    // The move fails under either key the forger can offer.
    for y in f.standard_keys {
        assert!(ecdsa_adaptor::verify(&f.standard, &kt_pub, &m, &y).is_err());
        take.y = y;
        take.claim_a_esig = Esig(f.standard);
        assert_eq!(seller.lock(&take, &[8u8; 32], &utxos(), NOW).unwrap_err(), Error::Refused("the taker's signature"));
    }
}

/// Review finding 2. Terms that make the seller's payout impossible to mine, or hand most of
/// it to the fee address.
#[test]
fn terms_that_would_spoil_the_payout_are_refused() {
    let with = |change: &dyn Fn(&mut Terms)| {
        let mut t = terms();
        change(&mut t);
        (Seller::new(t.clone(), [1; 32], script(2), script(3)).map(|_| ()), t.validate())
    };
    let fee = |ppm, min_sats, script| Some(FeeTerms { ppm, min_sats, script });
    for (why, change) in [
        ("a minimum fee near the whole coin", Box::new(|t: &mut Terms| t.service_fee = fee(0, 299_000, script(1))) as Box<dyn Fn(&mut Terms)>),
        ("a minimum fee that overflows", Box::new(|t: &mut Terms| t.service_fee = fee(0, u64::MAX, script(1)))),
        ("a fee below dust", Box::new(|t: &mut Terms| t.service_fee = fee(0, 0, script(1)))),
        ("a fee script no node relays", Box::new(|t: &mut Terms| t.service_fee = fee(10_000, 546, ScriptBuf::from(vec![0x6a])))),
        ("a fee above 10%", Box::new(|t: &mut Terms| t.service_fee = fee(100_001, 546, script(1)))),
        ("no mining fee", Box::new(|t: &mut Terms| t.fee_rate_a = 0)),
        ("an absurd mining fee", Box::new(|t: &mut Terms| t.fee_rate_b = u64::MAX)),
        ("one chain twice", Box::new(|t: &mut Terms| t.chain_b = Chain::Btc)),
        ("a dust amount", Box::new(|t: &mut Terms| t.amount_a = 1000)),
        ("more coins than exist", Box::new(|t: &mut Terms| t.amount_b = u64::MAX)),
    ] {
        let (seller, valid) = with(&*change);
        assert!(seller.is_err() && valid.is_err(), "{why}");
    }
    let mut ok = terms();
    ok.service_fee = fee(10_000, 546, script(1));
    assert_eq!(ok.validate(), Ok(()));
    assert!(Taker::new(Terms { fee_rate_a: 0, ..terms() }, [4; 32], [5; 32], Seller::new(terms(), [1; 32], script(2), script(3)).unwrap().listing().unwrap(), script(6), script(7), NOW).is_err());
}

/// Review finding 11. A refund time far in the future would hold the taker's coin to ransom.
#[test]
fn refund_times_out_of_range_are_refused() {
    let listing = Seller::new(terms(), [1; 32], script(2), script(3)).unwrap().listing().unwrap();
    assert!(Taker::new(terms(), [4; 32], [5; 32], listing.clone(), script(6), script(7), u32::MAX - 10).is_err());
    assert!(Taker::new(terms(), [4; 32], [5; 32], listing.clone(), script(6), script(7), 900_000).is_err(), "a block height is not a time");
    let far = Taker::new(terms(), [4; 32], [5; 32], listing, script(6), script(7), 4_000_000_000).unwrap();
    let (take, _) = far.take(&paying(far.lock_a_script().unwrap().to_p2wsh(), 300_000)).unwrap();
    assert!(take.refund_a_time > NOW + TAKER_LOCK_SECS);
    let mut seller = Seller::new(terms(), [1; 32], script(2), script(3)).unwrap();
    assert_eq!(seller.lock(&take, &[8u8; 32], &utxos(), NOW).unwrap_err(), Error::Refused("the taker's lock runs longer than agreed"));
}

/// Review finding 10. A payment of the wrong size to lock A is not the agreed swap, and it is
/// not lost either.
#[test]
fn a_payment_of_the_wrong_size_can_still_be_refunded() {
    let listing = Seller::new(terms(), [1; 32], script(2), script(3)).unwrap().listing().unwrap();
    let taker = Taker::new(terms(), [4; 32], [5; 32], listing, script(6), script(7), NOW).unwrap();
    let short = paying(taker.lock_a_script().unwrap().to_p2wsh(), 299_500);
    assert!(taker.take(&short).is_err());
    let refund = taker.refund(&short).unwrap();
    assert_eq!(refund.output[0].script_pubkey, script(7));
    assert!(refund.output[0].value.to_sat() > 299_000);
    let hash = Chain::Btc.sighash_p2wsh(&refund, &taker.lock_a_script().unwrap(), 299_500).unwrap();
    Chain::Btc.verify(&sign::pubkey(&[4; 32]).unwrap(), &hash, refund.input[0].witness.nth(0).unwrap()).unwrap();
}

/// A stored finisher is untrusted data by the time it is used: it must fail cleanly, and what
/// it returns must be a valid transaction.
#[test]
fn a_damaged_finisher_fails_without_stopping_the_program() {
    let mut seller = Seller::new(terms(), [1; 32], script(2), script(3)).unwrap();
    let taker = Taker::new(terms(), [4; 32], [5; 32], seller.listing().unwrap(), script(6), script(7), NOW).unwrap();
    let (take, _) = taker.take(&paying(taker.lock_a_script().unwrap().to_p2wsh(), 300_000)).unwrap();
    let visit = seller.lock(&take, &[8u8; 32], &utxos(), NOW).unwrap();
    let claim_b = taker.claim(&visit.locked, NOW).unwrap();
    visit.finisher.finish(&claim_b).unwrap();

    let damage = |change: &dyn Fn(&mut serde_json::Value)| {
        let mut v = serde_json::to_value(&visit.finisher).unwrap();
        change(&mut v);
        serde_json::from_value::<Finisher>(v).map_err(|_| ()).and_then(|f| f.finish(&claim_b).map_err(|_| ()))
    };
    assert!(damage(&|v| v["claim_a_tx"]["input"] = serde_json::json!([])).is_err());
    assert!(damage(&|v| v["claim_a_tx"]["output"][0]["value"] = serde_json::json!(1)).is_err(), "a changed payout is not signed");
    assert!(damage(&|v| v["claim_a_sig_s"] = serde_json::json!("3006020101020101")).is_err());
    assert!(damage(&|v| v["lock_a_value"] = serde_json::json!(1)).is_err());
}

/// Replay (Mike, 2026-12-04): a payment from coins that exist on both chains can be copied to
/// the other chain. The twin refund returns that copy to the same refund script, signed the other
/// chain's way; the ordinary refund is signed this chain's way.
#[test]
fn a_replayed_payment_has_a_refund_signed_for_the_other_chain() {
    let listing = Seller::new(terms(), [1; 32], script(2), script(3)).unwrap().listing().unwrap();
    let taker = Taker::new(terms(), [4; 32], [5; 32], listing, script(6), script(7), NOW).unwrap();
    let paid = paying(taker.lock_a_script().unwrap().to_p2wsh(), 300_000);
    let lock = taker.lock_a_script().unwrap();
    let key = sign::pubkey(&[4; 32]).unwrap();
    let here = taker.refund(&paid).unwrap();
    let twin = taker.refund_twin(&paid).unwrap();
    assert_eq!(twin.output[0].script_pubkey, script(6), "the receive address: the one given for that chain (deep review, 2026-12-05)");
    assert_eq!(here.output[0].script_pubkey, script(7), "the ordinary refund still goes to the refund address");
    assert_eq!(twin.input[0].previous_output, here.input[0].previous_output, "the same outpoint: the copy has the same txid");
    // The twin verifies on XBT and not on BTC; the ordinary refund the other way round.
    let on = |c: Chain, tx: &Transaction| {
        let hash = c.sighash_p2wsh(tx, &lock, 300_000).unwrap();
        c.verify(&key, &hash, tx.input[0].witness.nth(0).unwrap()).is_ok()
    };
    assert!(on(Chain::Btc, &here));
    assert!(on(Chain::Xbt, &twin));
    assert!(!on(Chain::Btc, &twin));
    assert!(!on(Chain::Xbt, &here) || here.input[0].witness.nth(0).unwrap().last() != twin.input[0].witness.nth(0).unwrap().last(), "signed differently");
}
