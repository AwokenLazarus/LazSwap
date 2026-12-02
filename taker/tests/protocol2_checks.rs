//! The public checks (what the server runs), the judging of spends by their signatures, the
//! listing's proof, and every limit at its exact edge. Mutation testing showed these were only
//! exercised from JavaScript; here they are pinned down in Rust.

use bitcoin::absolute::LockTime;
use bitcoin::{Amount, OutPoint, ScriptBuf, Sequence, Transaction, TxIn, TxOut, Witness};
use lazswap_taker::protocol2::FeeTerms;
use lazswap_taker::protocol2::*;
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
        lock_time: LockTime::ZERO,
        input: vec![TxIn { previous_output: OutPoint::null(), ..Default::default() }],
        output: vec![TxOut { value: Amount::from_sat(sats), script_pubkey: spk }],
    }
}

fn terms() -> Terms {
    Terms { chain_a: Chain::Btc, chain_b: Chain::Xbt, amount_a: 300_000, amount_b: 80_000_000, fee_rate_a: 2000, fee_rate_b: 2000, service_fee: None }
}

struct World {
    seller: Seller,
    listing: Listing,
    taker: Taker,
    lock_a_tx: Transaction,
    take: Take,
    refund_a: Transaction,
    visit: SellerVisit,
    claim_b: Transaction,
}

fn utxos() -> [Utxo; 1] {
    [Utxo { txid: paying(script(9), 1).compute_txid(), vout: 0, value: 80_010_000 }]
}

fn world() -> World {
    let seller = Seller::new(terms(), [1; 32], script(2), script(3)).unwrap();
    let listing = seller.listing().unwrap();
    let taker = Taker::new(terms(), [4; 32], [5; 32], listing.clone(), script(6), script(7), NOW).unwrap();
    let lock_a_tx = paying(taker.lock_a_script().unwrap().to_p2wsh(), 300_000);
    let (take, refund_a) = taker.take(&lock_a_tx).unwrap();
    let visit = seller.clone().lock(&take, &[8u8; 32], &utxos(), NOW).unwrap();
    let claim_b = taker.claim(&visit.locked, NOW).unwrap();
    World { seller, listing, taker, lock_a_tx, take, refund_a, visit, claim_b }
}

#[test]
fn check_take_accepts_the_real_one_and_refuses_each_change() {
    let w = world();
    let spk = check_take(&terms(), &w.listing, &w.take, NOW).unwrap();
    assert_eq!(spk, w.taker.lock_a_script().unwrap().to_p2wsh(), "it returns the lock's output script");
    assert_eq!(w.taker.refund_time(), w.take.refund_a_time);
    assert_eq!(w.take.refund_a_time, NOW + TAKER_LOCK_SECS);
    let refused = |change: &dyn Fn(&mut Take)| {
        let mut t = w.take.clone();
        change(&mut t);
        check_take(&terms(), &w.listing, &t, NOW).is_err()
    };
    assert!(refused(&|t| t.lock_a_tx.output[0].value = Amount::from_sat(299_999)));
    assert!(refused(&|t| t.lock_a_tx.output[0].script_pubkey = script(9)));
    assert!(refused(&|t| t.kt = sign::pubkey(&[9; 32]).unwrap()));
    assert!(refused(&|t| t.kt = [2; 33]), "not a point");
    assert!(refused(&|t| t.y = [2; 33]));
    assert!(refused(&|t| t.y = sign::pubkey(&[9; 32]).unwrap()), "the signature is for another point");
    assert!(refused(&|t| t.claim_a_esig.0[70] ^= 1));
    assert!(refused(&|t| t.recv_b = ScriptBuf::from(vec![0x51])));
    assert!(refused(&|t| t.refund_a_time += 1), "another lock script than the one paid");
    // The time limits, at their edges: the lock must have at least SELLER_MIN_LEFT left, and
    // may not run more than CLOCK_SLACK past the agreed length.
    let at = |now: u32| check_take(&terms(), &w.listing, &w.take, now);
    assert!(at(w.take.refund_a_time - SELLER_MIN_LEFT_SECS).is_ok());
    assert_eq!(at(w.take.refund_a_time - SELLER_MIN_LEFT_SECS + 1).unwrap_err(), Error::TooLate("the taker's lock runs out too soon"));
    assert!(at(w.take.refund_a_time - TAKER_LOCK_SECS - CLOCK_SLACK_SECS).is_ok());
    assert_eq!(at(w.take.refund_a_time - TAKER_LOCK_SECS - CLOCK_SLACK_SECS - 1).unwrap_err(), Error::Refused("the taker's lock runs longer than agreed"));
    assert!(at(400_000_000).is_err(), "a block height is not a time");
    // Other terms, another listing.
    assert!(check_take(&Terms { amount_a: 300_001, ..terms() }, &w.listing, &w.take, NOW).is_err());
    let other = Seller::new(terms(), [11; 32], script(2), script(3)).unwrap().listing().unwrap();
    assert!(check_take(&terms(), &other, &w.take, NOW).is_err());
    assert!(check_take(&terms(), &Listing { recv_a: script(9), ..w.listing.clone() }, &w.take, NOW).is_err(), "the payout was signed for another address");
    assert!(check_take(&terms(), &Listing { recv_a: ScriptBuf::new(), ..w.listing.clone() }, &w.take, NOW).is_err());
    assert!(check_take(&terms(), &Listing { ks: [2; 33], ..w.listing.clone() }, &w.take, NOW).is_err());
    assert!(check_take(&Terms { fee_rate_a: 0, ..terms() }, &w.listing, &w.take, NOW).is_err(), "terms are validated");
}

#[test]
fn the_sellers_own_checks_have_the_same_edges() {
    let w = world();
    let lock = |now: u32| w.seller.clone().lock(&w.take, &[8u8; 32], &utxos(), now);
    assert!(lock(w.take.refund_a_time - SELLER_MIN_LEFT_SECS).is_ok());
    assert!(matches!(lock(w.take.refund_a_time - SELLER_MIN_LEFT_SECS + 1), Err(Error::TooLate(_))));
    assert!(lock(w.take.refund_a_time - TAKER_LOCK_SECS - CLOCK_SLACK_SECS).is_ok());
    assert!(matches!(lock(w.take.refund_a_time - TAKER_LOCK_SECS - CLOCK_SLACK_SECS - 1), Err(Error::Refused(_))));
    // Lock B runs for exactly SELLER_LOCK from the seller's clock, and pays exactly amount_b.
    let v = lock(NOW + 777).unwrap();
    assert_eq!(v.locked.refund_b_time, NOW + 777 + SELLER_LOCK_SECS);
    assert_eq!(v.refund_b_tx.lock_time.to_consensus_u32(), v.locked.refund_b_time);
    let script_b = w.taker.lock_b_script(v.locked.refund_b_time).unwrap();
    assert_eq!(swap2::locked(&v.lock_b_tx, &script_b).unwrap().1, 80_000_000);
    assert_eq!(v.finisher.lock_b_script, script_b);
    assert_eq!(v.finisher.lock_a_value, 300_000);
    // The taker's claim, at the edge of its margin.
    let claim = |now: u32| w.taker.claim(&w.visit.locked, now);
    assert!(claim(w.visit.locked.refund_b_time - CLAIM_MARGIN_SECS).is_ok());
    assert!(matches!(claim(w.visit.locked.refund_b_time - CLAIM_MARGIN_SECS + 1), Err(Error::TooLate(_))));
    let mut height = w.visit.locked.clone();
    height.refund_b_time = 900_000;
    assert!(matches!(w.taker.claim(&height, NOW), Err(Error::TooLate(_))), "a block height is not a time");
}

#[test]
fn check_locked_accepts_the_real_one_and_refuses_each_change() {
    let w = world();
    let ok = |locked: &Locked, f: &Finisher, refund: &Transaction| check_locked(&terms(), &w.listing, &w.take, locked, f, refund);
    let spk = ok(&w.visit.locked, &w.visit.finisher, &w.visit.refund_b_tx).unwrap();
    assert_eq!(spk, w.taker.lock_b_script(w.visit.locked.refund_b_time).unwrap().to_p2wsh());

    // Every field of the finisher is held to what the swap implies.
    let f_refused = |change: &dyn Fn(&mut Finisher)| {
        let mut f = w.visit.finisher.clone();
        change(&mut f);
        ok(&w.visit.locked, &f, &w.visit.refund_b_tx).is_err()
    };
    assert!(f_refused(&|f| f.chain_a = Chain::Xbt));
    assert!(f_refused(&|f| f.chain_b = Chain::Btc));
    assert!(f_refused(&|f| f.y = sign::pubkey(&[9; 32]).unwrap()));
    assert!(f_refused(&|f| f.kt = sign::pubkey(&[9; 32]).unwrap()));
    assert!(f_refused(&|f| f.ks = sign::pubkey(&[9; 32]).unwrap()));
    assert!(f_refused(&|f| f.lock_a_script = script(9)));
    assert!(f_refused(&|f| f.lock_a_value += 1));
    assert!(f_refused(&|f| f.claim_a_tx.output[0].value = Amount::from_sat(1)));
    assert!(f_refused(&|f| f.claim_a_tx.output[0].script_pubkey = script(9)));
    assert!(f_refused(&|f| f.claim_a_esig.0[70] ^= 1));
    assert!(f_refused(&|f| f.lock_b_tx.output[0].value = Amount::from_sat(1)));
    assert!(f_refused(&|f| f.lock_b_script = script(9)));
    assert!(f_refused(&|f| f.claim_b_esig.0[70] ^= 1));
    assert!(f_refused(&|f| { let n = f.claim_a_sig_s.len(); f.claim_a_sig_s[n - 5] ^= 1 }));
    assert!(f_refused(&|f| f.claim_a_sig_s = w.refund_a.input[0].witness.nth(0).unwrap().to_vec()), "a valid signature, on something else");

    // The lock and the signature for the taker.
    let l_refused = |change: &dyn Fn(&mut Locked)| {
        let mut l = w.visit.locked.clone();
        change(&mut l);
        ok(&l, &w.visit.finisher, &w.visit.refund_b_tx).is_err()
    };
    assert!(l_refused(&|l| l.lock_b_tx.output[0].value = Amount::from_sat(79_999_999)));
    assert!(l_refused(&|l| l.claim_b_esig.0[40] ^= 1));
    assert!(l_refused(&|l| l.refund_b_time += 1), "another script than the one paid");
    assert!(l_refused(&|l| l.refund_b_time = 900_000));

    // Lock B must run out at least 18 hours before lock A: at the edge and one second past it.
    let gap = SELLER_MIN_LEFT_SECS - SELLER_LOCK_SECS;
    let visit_at = |now: u32| w.seller.clone().lock(&w.take, &[8u8; 32], &utxos(), now).unwrap();
    let edge = visit_at(w.take.refund_a_time - SELLER_MIN_LEFT_SECS);
    assert_eq!(edge.locked.refund_b_time + gap, w.take.refund_a_time);
    assert!(ok(&edge.locked, &edge.finisher, &edge.refund_b_tx).is_ok());
    // A seller that set its lock one second later than the rule allows (the taker's time is
    // moved one second earlier here, which is the same thing seen from the check).
    let mut tight = w.take.clone();
    tight.refund_a_time -= 1;
    assert!(check_locked(&terms(), &w.listing, &tight, &edge.locked, &edge.finisher, &edge.refund_b_tx).is_err());

    // The refund: this lock's, at this time, signed by the seller, not valid early.
    let script_b = w.taker.lock_b_script(w.visit.locked.refund_b_time).unwrap();
    let r_refused = |change: &dyn Fn(&mut Transaction)| {
        let mut r = w.visit.refund_b_tx.clone();
        change(&mut r);
        ok(&w.visit.locked, &w.visit.finisher, &r).is_err()
    };
    assert!(r_refused(&|r| r.input[0].previous_output.vout += 1));
    assert!(r_refused(&|r| r.lock_time = LockTime::from_consensus(w.visit.locked.refund_b_time - 1)), "valid a second early");
    assert!(r_refused(&|r| r.lock_time = LockTime::from_consensus(w.visit.locked.refund_b_time + 1)));
    assert!(r_refused(&|r| r.input[0].sequence = Sequence::MAX), "a final sequence switches the lock time off");
    assert!(r_refused(&|r| r.input[0].witness = Witness::new()));
    assert!(r_refused(&|r| r.output[0].value = Amount::from_sat(1)), "the signature no longer covers it");
    assert!(r_refused(&|r| r.input.push(TxIn::default())));
    assert!(ok(&w.visit.locked, &w.visit.finisher, &w.refund_a).is_err(), "the taker's refund is not the seller's");
    // A refund signed by someone else's key.
    let mut forged = swap2::refund_tx(&w.visit.lock_b_tx, &script_b, w.visit.locked.refund_b_time, script(3), 2000).unwrap();
    let hash = Chain::Xbt.sighash_p2wsh(&forged, &script_b, 80_000_000).unwrap();
    forged.input[0].witness = swap2::refund_witness(&Chain::Xbt.sign(&[9; 32], &hash).unwrap(), &script_b);
    assert_eq!(ok(&w.visit.locked, &w.visit.finisher, &forged).unwrap_err(), Error::Refused("the refund's signature"));
    assert!(check_locked(&Terms { fee_rate_b: 0, ..terms() }, &w.listing, &w.take, &w.visit.locked, &w.visit.finisher, &w.visit.refund_b_tx).is_err(), "terms are validated");
}

#[test]
fn a_spend_is_judged_by_its_signatures() {
    let w = world();
    let (kt, ks) = (w.take.kt, w.listing.ks);
    let script_b = w.taker.lock_b_script(w.visit.locked.refund_b_time).unwrap();
    let judge = |seen: &Transaction| classify_spend(Chain::Xbt, &w.visit.lock_b_tx, &script_b, &kt, &ks, &ks, seen);
    assert_eq!(judge(&w.claim_b), Ok(SpendKind::Claim));
    assert_eq!(judge(&w.visit.refund_b_tx), Ok(SpendKind::Refund));
    // Lock A: the payout is a claim, the taker's refund a refund, each only against its own lock and chain.
    let script_a = w.taker.lock_a_script().unwrap();
    let payout = w.visit.finisher.finish(&w.claim_b).unwrap();
    let judge_a = |seen: &Transaction| classify_spend(Chain::Btc, &w.lock_a_tx, &script_a, &kt, &ks, &kt, seen);
    assert_eq!(judge_a(&payout), Ok(SpendKind::Claim));
    assert_eq!(judge_a(&w.refund_a), Ok(SpendKind::Refund));
    assert!(judge(&payout).is_err() && judge_a(&w.claim_b).is_err(), "a spend of the other lock");
    assert!(classify_spend(Chain::Btc, &w.visit.lock_b_tx, &script_b, &kt, &ks, &ks, &w.claim_b).is_err(), "signed for the other chain");
    assert!(classify_spend(Chain::Xbt, &w.visit.lock_b_tx, &script_b, &kt, &ks, &kt, &w.visit.refund_b_tx).is_err(), "a refund is the owner's alone");

    let changed = |from: &Transaction, change: &dyn Fn(&mut Transaction)| {
        let mut t = from.clone();
        change(&mut t);
        judge(&t)
    };
    let items = |t: &Transaction| t.input[0].witness.iter().map(|i| i.to_vec()).collect::<Vec<_>>();
    let with = |t: &mut Transaction, items: Vec<Vec<u8>>| t.input[0].witness = Witness::from_slice(&items);
    // Bytes that name the outpoint and are signed by nobody, or by the wrong keys.
    assert!(changed(&w.claim_b, &|t| t.input[0].witness = Witness::new()).is_err());
    assert!(changed(&w.claim_b, &|t| t.output[0].value = Amount::from_sat(1)).is_err(), "outputs the signatures do not cover");
    assert!(changed(&w.claim_b, &|t| { let mut i = items(t); i.swap(1, 2); with(t, i) }).is_err(), "signatures in the wrong places");
    assert!(changed(&w.claim_b, &|t| { let mut i = items(t); i[1] = i[2].clone(); with(t, i) }).is_err(), "the seller's signature twice");
    assert!(changed(&w.claim_b, &|t| { let mut i = items(t); i[2] = i[1].clone(); with(t, i) }).is_err(), "the taker's signature twice");
    assert!(changed(&w.claim_b, &|t| { let mut i = items(t); i[4] = vec![0x51]; with(t, i) }).is_err(), "another script");
    assert!(changed(&w.claim_b, &|t| { let mut i = items(t); i.remove(3); with(t, i) }).is_err(), "four items are neither shape");
    assert!(changed(&w.claim_b, &|t| { let mut i = items(t); i.push(vec![]); i.swap(4, 5); with(t, i) }).is_err(), "six items are neither shape");
    assert!(changed(&w.claim_b, &|t| t.input.push(TxIn::default())).is_err(), "a second input");
    assert!(changed(&w.claim_b, &|t| t.input[0].previous_output.vout += 1).is_err());
    assert!(changed(&w.visit.refund_b_tx, &|t| { let mut i = items(t); i[0] = items(&w.claim_b)[1].clone(); with(t, i) }).is_err(), "a refund signed by the taker");
    assert!(changed(&w.visit.refund_b_tx, &|t| { let mut i = items(t); i[2] = vec![0x51]; with(t, i) }).is_err());
    // A lock that is not in the transaction named.
    assert!(classify_spend(Chain::Xbt, &w.lock_a_tx, &script_b, &kt, &ks, &ks, &w.claim_b).is_err());
}

#[test]
fn a_listing_is_proven_by_its_deposit_key() {
    let w = world();
    let deposit = [8u8; 32];
    let (pubkey, proof) = prove_listing(&w.listing, &deposit).unwrap();
    assert_eq!(pubkey, sign::pubkey(&deposit).unwrap());
    assert_eq!(check_listing(&w.listing, &pubkey, &proof).unwrap(), sign::p2wpkh_script(&pubkey), "the deposit address is the key's");
    let (other_key, other_proof) = prove_listing(&w.listing, &[9; 32]).unwrap();
    assert!(check_listing(&w.listing, &other_key, &proof).is_err(), "another key");
    assert!(check_listing(&w.listing, &pubkey, &other_proof).is_err(), "another key's proof");
    assert!(check_listing(&w.listing, &pubkey, &[]).is_err());
    assert!(check_listing(&w.listing, &pubkey, &[1]).is_err());
    assert!(check_listing(&w.listing, &[0; 33], &proof).is_err() && check_listing(&w.listing, &[1; 33], &proof).is_err());
    // The proof covers the seller's key and its address: a copied proof does not fit another listing.
    assert!(check_listing(&Listing { ks: sign::pubkey(&[9; 32]).unwrap(), ..w.listing.clone() }, &pubkey, &proof).is_err());
    assert!(check_listing(&Listing { recv_a: script(9), ..w.listing.clone() }, &pubkey, &proof).is_err());
    assert!(check_listing(&Listing { recv_a: ScriptBuf::from(vec![0x51]), ..w.listing.clone() }, &pubkey, &proof).is_err());
    assert!(check_listing(&Listing { ks: [2; 33], ..w.listing.clone() }, &pubkey, &proof).is_err());
    // Two proofs by one key for two listings differ.
    let other = Listing { recv_a: script(9), ..w.listing.clone() };
    assert_ne!(prove_listing(&other, &deposit).unwrap().1, proof);
}

#[test]
fn terms_are_held_to_their_limits_exactly() {
    let ok = |change: &dyn Fn(&mut Terms)| {
        let mut t = terms();
        change(&mut t);
        t.validate().is_ok()
    };
    assert!(ok(&|_| {}));
    assert!(ok(&|t| t.amount_a = MIN_AMOUNT) && !ok(&|t| t.amount_a = MIN_AMOUNT - 1));
    assert!(ok(&|t| t.amount_b = MIN_AMOUNT) && !ok(&|t| t.amount_b = MIN_AMOUNT - 1));
    let all = 21_000_000 * 100_000_000u64;
    assert!(ok(&|t| t.amount_a = all) && !ok(&|t| t.amount_a = all + 1));
    assert!(ok(&|t| t.amount_b = all) && !ok(&|t| t.amount_b = all + 1));
    for edge in [*FEE_RATE_RANGE.start(), *FEE_RATE_RANGE.end()] {
        assert!(ok(&|t| t.fee_rate_a = edge) && ok(&|t| t.fee_rate_b = edge));
    }
    assert!(!ok(&|t| t.fee_rate_a = FEE_RATE_RANGE.start() - 1) && !ok(&|t| t.fee_rate_b = FEE_RATE_RANGE.start() - 1));
    assert!(!ok(&|t| t.fee_rate_a = FEE_RATE_RANGE.end() + 1) && !ok(&|t| t.fee_rate_b = FEE_RATE_RANGE.end() + 1));
    assert!(!ok(&|t| t.chain_b = Chain::Btc) && !ok(&|t| t.chain_a = Chain::Xbt));
    // The service fee: at most a tenth of coin A, at least 546 sats, to a witness program.
    let fee = |ppm, min_sats, script: ScriptBuf| move |t: &mut Terms| t.service_fee = Some(FeeTerms { ppm, min_sats, script: script.clone() });
    assert!(ok(&fee(100_000, 546, script(1))), "exactly a tenth");
    assert!(ok(&fee(0, 30_000, script(1))) && !ok(&fee(0, 30_001, script(1))), "the minimum cannot lift it past a tenth");
    assert!(ok(&fee(0, 546, script(1))) && !ok(&fee(0, 545, script(1))));
    assert!(!ok(&fee(100_001, 546, script(1))));
    assert!(!ok(&fee(10_000, 546, ScriptBuf::from(vec![0x6a]))));
    // With a fee, the payout carries it as a second output of exactly that size.
    let mut with_fee = terms();
    with_fee.service_fee = Some(FeeTerms { ppm: 10_000, min_sats: 546, script: script(1) });
    let seller = Seller::new(with_fee.clone(), [1; 32], script(2), script(3)).unwrap();
    let taker = Taker::new(with_fee, [4; 32], [5; 32], seller.listing().unwrap(), script(6), script(7), NOW).unwrap();
    let (take, _) = taker.take(&paying(taker.lock_a_script().unwrap().to_p2wsh(), 300_000)).unwrap();
    let visit = seller.clone().lock(&take, &[8u8; 32], &utxos(), NOW).unwrap();
    let out = &visit.finisher.claim_a_tx.output;
    assert_eq!((out.len(), out[1].value.to_sat(), out[1].script_pubkey.clone()), (2, 3_000, script(1)));
    assert_eq!(out[0].script_pubkey, script(2));
}

/// The seller's encrypted signatures on the higher-fee claims of a lock, made from the public
/// pieces and the seller's key (which these tests hold).
fn claim_bumps(lock_b_tx: &Transaction, script_b: &ScriptBuf, recv_b: &ScriptBuf, y: &[u8; 33]) -> Vec<Esig> {
    CLAIM_BUMPS.iter().map(|times| {
        let claim = swap2::claim_tx(lock_b_tx, script_b, recv_b.clone(), 2000 * times, None).unwrap();
        let hash = Chain::Xbt.sighash_p2wsh(&claim, script_b, 80_000_000).unwrap();
        Esig(lazswap_taker::ecdsa_adaptor::encrypt(&[1u8; 32], y, &hash, None).unwrap())
    }).collect()
}

/// A seller that does not follow the rules for its own lock: any refund time it likes. Built
/// from the public pieces, as a hostile seller's own code would.
fn rogue_visit(w: &World, refund_b_time: u32) -> (Locked, Finisher, Transaction) {
    let ks_secret = [1u8; 32];
    let script_b = swap2::lock_script(&w.take.kt, &w.listing.ks, &w.listing.ks, refund_b_time);
    let lock_b_tx = paying(script_b.to_p2wsh(), 80_000_000);
    let claim = swap2::claim_tx(&lock_b_tx, &script_b, w.take.recv_b.clone(), 2000, None).unwrap();
    let claim_hash = Chain::Xbt.sighash_p2wsh(&claim, &script_b, 80_000_000).unwrap();
    let esig = Esig(lazswap_taker::ecdsa_adaptor::encrypt(&ks_secret, &w.take.y, &claim_hash, None).unwrap());
    let mut refund = swap2::refund_tx(&lock_b_tx, &script_b, refund_b_time, script(3), 2000).unwrap();
    let hash = Chain::Xbt.sighash_p2wsh(&refund, &script_b, 80_000_000).unwrap();
    refund.input[0].witness = swap2::refund_witness(&Chain::Xbt.sign(&ks_secret, &hash).unwrap(), &script_b);
    let mut locked = w.visit.locked.clone();
    locked.lock_b_tx = lock_b_tx.clone();
    locked.refund_b_time = refund_b_time;
    locked.claim_b_esig = esig.clone();
    locked.claim_b_bumps = claim_bumps(&lock_b_tx, &script_b, &w.take.recv_b, &w.take.y);
    let mut finisher = w.visit.finisher.clone();
    finisher.claim_b_bumps = locked.claim_b_bumps.clone();
    finisher.lock_b_tx = lock_b_tx;
    finisher.lock_b_script = script_b;
    finisher.claim_b_esig = esig;
    (locked, finisher, refund)
}

#[test]
fn a_sellers_lock_that_runs_too_close_to_the_takers_is_refused() {
    let w = world();
    let check = |tb: u32| {
        let (locked, finisher, refund) = rogue_visit(&w, tb);
        check_locked(&terms(), &w.listing, &w.take, &locked, &finisher, &refund)
    };
    let gap = SELLER_MIN_LEFT_SECS - SELLER_LOCK_SECS;
    assert_eq!(gap, 12 * 3600);
    let edge = w.take.refund_a_time - gap;
    assert!(check(edge).is_ok(), "{:?}", check(edge));
    assert_eq!(check(edge + 1).unwrap_err(), Error::Refused("the seller's lock runs out too close to the taker's"));
    assert!(check(w.take.refund_a_time - 2).is_err());
    // A lock by block height would pass the comparison of numbers; it is not a time.
    assert!(check(900_000).is_err());
    // The taker's own page holds the same line.
    let (locked, _, _) = rogue_visit(&w, 900_000);
    assert!(w.taker.claim(&locked, NOW).is_err());
}

#[test]
fn the_windows_are_the_ones_the_specification_states() {
    assert_eq!(TAKER_LOCK_SECS, 48 * 3600);
    assert_eq!(TAKER_LOCK_MAX_SECS, 48 * 3600);
    assert_eq!(TAKER_LOCK_MIN_SECS, 22 * 3600);
    assert_eq!(SELLER_MIN_LEFT_SECS, 20 * 3600);
    assert_eq!(SELLER_LOCK_SECS, 8 * 3600);
    // The shortest lock still leaves the seller time to answer.
    assert_eq!(TAKER_LOCK_MIN_SECS - SELLER_MIN_LEFT_SECS, 2 * 3600);
    assert_eq!(CLAIM_MARGIN_SECS, 3 * 3600);
    assert_eq!(CLOCK_SLACK_SECS, 2 * 3600);
}

#[test]
fn the_payout_is_signed_at_every_fee_of_the_ladder() {
    let w = world();
    // 300,000 sats at 2 sat/vB: both higher steps fit under a tenth of the coin.
    assert_eq!(w.take.claim_a_bumps.len(), PAYOUT_BUMPS.len());
    assert_eq!(w.visit.finisher.bumps.len(), PAYOUT_BUMPS.len());
    let all = w.visit.finisher.finish_all(&w.claim_b).unwrap();
    assert_eq!(all.len(), 1 + PAYOUT_BUMPS.len());
    assert_eq!(all[0], w.visit.finisher.finish(&w.claim_b).unwrap());
    let script_a = w.taker.lock_a_script().unwrap();
    let base_fee = 300_000 - all[0].output[0].value.to_sat();
    for (n, tx) in all.iter().enumerate() {
        // Each is a full payout of lock A to the seller's address and nowhere else, with both
        // signatures, and pays the agreed rate times its step.
        assert_eq!(tx.input[0].previous_output, all[0].input[0].previous_output);
        assert_eq!((tx.output.len(), tx.output[0].script_pubkey.clone()), (1, script(2)));
        assert_eq!(classify_spend(Chain::Btc, &w.lock_a_tx, &script_a, &w.take.kt, &w.listing.ks, &w.take.kt, tx), Ok(SpendKind::Claim));
        let times = if n == 0 { 1 } else { PAYOUT_BUMPS[n - 1] };
        let fee = 300_000 - tx.output[0].value.to_sat();
        assert!(fee >= (tx.vsize() as u64 * 2000 * times).div_ceil(1000) && fee <= base_fee * times + times, "step {n}: {fee}");
        assert!(fee <= 30_000);
    }

    // A step whose fee would pass a tenth of the coin is left out, by both sides alike.
    let small = Terms { amount_a: 20_000, ..terms() };
    let seller = Seller::new(small.clone(), [1; 32], script(2), script(3)).unwrap();
    let taker = Taker::new(small.clone(), [4; 32], [5; 32], seller.listing().unwrap(), script(6), script(7), NOW).unwrap();
    let (take, _) = taker.take(&paying(taker.lock_a_script().unwrap().to_p2wsh(), 20_000)).unwrap();
    assert_eq!(take.claim_a_bumps.len(), 1, "three times fits; ten times is over 2,000 sats");
    assert!(check_take(&small, &seller.listing().unwrap(), &take, NOW).is_ok());
    // And a rate past the range is left out.
    let dear = Terms { fee_rate_a: 400_000, amount_a: 50_000_000, ..terms() };
    let seller = Seller::new(dear.clone(), [1; 32], script(2), script(3)).unwrap();
    let taker = Taker::new(dear, [4; 32], [5; 32], seller.listing().unwrap(), script(6), script(7), NOW).unwrap();
    let (take, _) = taker.take(&paying(taker.lock_a_script().unwrap().to_p2wsh(), 50_000_000)).unwrap();
    assert_eq!(take.claim_a_bumps.len(), 0, "1,200,000 and 4,000,000 are both over the range");
}

#[test]
fn a_ladder_that_is_short_long_or_wrong_is_refused() {
    let w = world();
    let take_refused = |change: &dyn Fn(&mut Take)| {
        let mut t = w.take.clone();
        change(&mut t);
        let server = check_take(&terms(), &w.listing, &t, NOW).unwrap_err();
        let seller = w.seller.clone().lock(&t, &[8u8; 32], &utxos(), NOW).unwrap_err();
        assert_eq!(server, seller);
        server
    };
    let wrong = Error::Refused("the taker's signatures for higher fees");
    assert_eq!(take_refused(&|t| { t.claim_a_bumps.pop(); }), wrong);
    assert_eq!(take_refused(&|t| t.claim_a_bumps.clear()), wrong, "a take without the ladder");
    assert_eq!(take_refused(&|t| t.claim_a_bumps.push(t.claim_a_esig.clone())), wrong);
    assert_eq!(take_refused(&|t| t.claim_a_bumps.swap(0, 1)), wrong, "each signature is for its own step");
    assert_eq!(take_refused(&|t| t.claim_a_bumps[1] = t.claim_a_esig.clone()), wrong);
    assert_eq!(take_refused(&|t| t.claim_a_bumps[0].0[100] ^= 1), wrong);

    let finisher_refused = |change: &dyn Fn(&mut Finisher)| {
        let mut f = w.visit.finisher.clone();
        change(&mut f);
        check_locked(&terms(), &w.listing, &w.take, &w.visit.locked, &f, &w.visit.refund_b_tx).is_err()
    };
    assert!(finisher_refused(&|f| { f.bumps.pop(); }));
    assert!(finisher_refused(&|f| f.bumps.clear()));
    assert!(finisher_refused(&|f| f.bumps.push(f.bumps[0].clone())));
    assert!(finisher_refused(&|f| f.bumps.swap(0, 1)));
    assert!(finisher_refused(&|f| f.bumps[0].claim_a_tx.output[0].script_pubkey = script(9)), "a payout to someone else");
    assert!(finisher_refused(&|f| f.bumps[1].claim_a_tx.output[0].value = Amount::from_sat(1)), "a payout that burns the coin");
    assert!(finisher_refused(&|f| f.bumps[0].claim_a_esig.0[70] ^= 1));
    assert!(finisher_refused(&|f| f.bumps[0].claim_a_sig_s = f.claim_a_sig_s.clone()), "the seller's signature on another step");
    assert!(finisher_refused(&|f| f.bumps[1].claim_a_sig_s = f.bumps[0].claim_a_sig_s.clone()));
    // A finisher whose higher step is damaged still pays at the agreed fee, and at the steps
    // that are whole: a fault in an extra never holds the payout back.
    let mut damaged = w.visit.finisher.clone();
    damaged.bumps[0].claim_a_sig_s[10] ^= 1;
    let whole = w.visit.finisher.finish_all(&w.claim_b).unwrap();
    assert_eq!(damaged.finish(&w.claim_b).unwrap(), whole[0]);
    assert_eq!(damaged.finish_all(&w.claim_b).unwrap(), vec![whole[0].clone(), whole[2].clone()]);
}

#[test]
fn a_ladder_step_costing_exactly_a_tenth_of_the_coin_is_kept_and_one_satoshi_less_coin_drops_it() {
    // What the first higher step costs is found from a large swap, where it is certainly kept.
    let rate = 5000;
    let ladder_of = |amount_a: u64| {
        let t = Terms { amount_a, fee_rate_a: rate, ..terms() };
        let seller = Seller::new(t.clone(), [1; 32], script(2), script(3)).unwrap();
        let taker = Taker::new(t, [4; 32], [5; 32], seller.listing().unwrap(), script(6), script(7), NOW).unwrap();
        let (take, _) = taker.take(&paying(taker.lock_a_script().unwrap().to_p2wsh(), amount_a)).unwrap();
        let visit = seller.clone().lock(&take, &[8u8; 32], &utxos(), NOW).unwrap();
        visit.finisher.bumps.iter().map(|b| amount_a - b.claim_a_tx.output[0].value.to_sat()).collect::<Vec<u64>>()
    };
    let fee = ladder_of(10_000_000)[0];
    assert_eq!(ladder_of(fee * 10), vec![fee], "exactly a tenth: kept (the next step up is far over)");
    assert_eq!(ladder_of(fee * 10 - 1), Vec::<u64>::new(), "a satoshi over a tenth: dropped");
}

#[test]
fn a_spend_of_another_output_with_the_same_script_and_value_is_not_a_spend_of_the_lock() {
    let w = world();
    // The buyer paid the lock twice, the same amount: two outputs, one script.
    let script_a = w.taker.lock_a_script().unwrap();
    let mut second = paying(script_a.to_p2wsh(), 300_000);
    second.lock_time = LockTime::from_consensus(7); // another transaction, so another outpoint
    let refund_of_second = w.taker.refund(&second).unwrap();
    let (kt, ks) = (w.take.kt, w.listing.ks);
    // It is a real refund of the second payment, by the same key...
    assert_eq!(classify_spend(Chain::Btc, &second, &script_a, &kt, &ks, &kt, &refund_of_second), Ok(SpendKind::Refund));
    // ...and says nothing about the first.
    assert_eq!(classify_spend(Chain::Btc, &w.lock_a_tx, &script_a, &kt, &ks, &kt, &refund_of_second).unwrap_err(), Error::Refused("not a spend of that lock"));

    // The seller hands in, as its refund, a refund of a second lock B it made beside the real one.
    let tb = w.visit.locked.refund_b_time;
    let script_b = w.taker.lock_b_script(tb).unwrap();
    let mut twin = paying(script_b.to_p2wsh(), 80_000_000);
    twin.lock_time = LockTime::from_consensus(7);
    let mut refund = swap2::refund_tx(&twin, &script_b, tb, script(3), 2000).unwrap();
    let hash = Chain::Xbt.sighash_p2wsh(&refund, &script_b, 80_000_000).unwrap();
    refund.input[0].witness = swap2::refund_witness(&Chain::Xbt.sign(&[1u8; 32], &hash).unwrap(), &script_b);
    assert_eq!(check_locked(&terms(), &w.listing, &w.take, &w.visit.locked, &w.visit.finisher, &refund).unwrap_err(), Error::Refused("the refund does not spend the seller's lock"));
}

#[test]
fn a_refund_that_switches_its_own_time_lock_off_is_refused_though_the_seller_signed_it() {
    let w = world();
    let tb = w.visit.locked.refund_b_time;
    let script_b = w.taker.lock_b_script(tb).unwrap();
    let mut refund = swap2::refund_tx(&w.visit.lock_b_tx, &script_b, tb, script(3), 2000).unwrap();
    refund.input[0].sequence = Sequence::MAX;
    let hash = Chain::Xbt.sighash_p2wsh(&refund, &script_b, 80_000_000).unwrap();
    refund.input[0].witness = swap2::refund_witness(&Chain::Xbt.sign(&[1u8; 32], &hash).unwrap(), &script_b);
    // Validly signed, right lock, right time: only the sequence is wrong (a node would refuse it for ever).
    assert_eq!(check_locked(&terms(), &w.listing, &w.take, &w.visit.locked, &w.visit.finisher, &refund).unwrap_err(), Error::Refused("the refund's time is not the lock's"));
}

#[test]
fn a_clock_reading_that_is_not_a_time_is_refused_even_when_the_arithmetic_would_pass() {
    // Lock times below 500,000,000 are block heights. A swap made at the first second that is
    // a time, checked by a clock one second earlier: every comparison of numbers passes.
    let first = 500_000_000u32;
    let seller = Seller::new(terms(), [1; 32], script(2), script(3)).unwrap();
    let listing = seller.listing().unwrap();
    let taker = Taker::new(terms(), [4; 32], [5; 32], listing.clone(), script(6), script(7), first).unwrap();
    let (take, _) = taker.take(&paying(taker.lock_a_script().unwrap().to_p2wsh(), 300_000)).unwrap();
    assert!(check_take(&terms(), &listing, &take, first).is_ok());
    assert!(seller.clone().lock(&take, &[8u8; 32], &utxos(), first).is_ok());
    assert_eq!(check_take(&terms(), &listing, &take, first - 1).unwrap_err(), Error::TooLate("the taker's lock runs out too soon"));
    assert_eq!(seller.clone().lock(&take, &[8u8; 32], &utxos(), first - 1).unwrap_err(), Error::TooLate("the taker's lock runs out too soon"));
}

#[test]
fn the_finisher_takes_the_secret_only_from_a_claim_of_its_own_lock() {
    let w = world();
    // The seller made a second lock B with the same script and value, and the buyer claimed that one.
    let tb = w.visit.locked.refund_b_time;
    let script_b = w.taker.lock_b_script(tb).unwrap();
    let mut twin = paying(script_b.to_p2wsh(), 80_000_000);
    twin.lock_time = LockTime::from_consensus(7);
    let claim = swap2::claim_tx(&twin, &script_b, w.take.recv_b.clone(), 2000, None).unwrap();
    let hash = Chain::Xbt.sighash_p2wsh(&claim, &script_b, 80_000_000).unwrap();
    let esig = Esig(lazswap_taker::ecdsa_adaptor::encrypt(&[1u8; 32], &w.take.y, &hash, None).unwrap());
    let claim_b_bumps = claim_bumps(&twin, &script_b, &w.take.recv_b, &w.take.y);
    let locked = Locked { refund_b_time: tb, lock_b_tx: twin, claim_b_esig: esig, claim_b_bumps };
    let claim_of_twin = w.taker.claim(&locked, NOW).unwrap();
    // A real claim, with both signatures, of a lock that is not this finisher's.
    assert_eq!(w.visit.finisher.finish(&claim_of_twin).unwrap_err(), Error::Refused("not a spend of lock B"));
    assert_eq!(w.visit.finisher.finish_all(&claim_of_twin).unwrap_err(), Error::Refused("not a spend of lock B"));
    // (The same secret opens both, so the claim of the real lock still finishes the swap.)
    assert!(w.visit.finisher.finish(&w.claim_b).is_ok());
}

#[test]
fn the_taker_chooses_its_lock_period_within_the_range() {
    let w = world();
    let make = |secs: u32| Taker::with_lock(terms(), [4; 32], [5; 32], w.listing.clone(), script(6), script(7), NOW, secs);
    assert_eq!(make(TAKER_LOCK_MIN_SECS - 1).unwrap_err(), Error::Terms("the lock period is out of range"));
    assert_eq!(make(TAKER_LOCK_MAX_SECS + 1).unwrap_err(), Error::Terms("the lock period is out of range"));
    for secs in [TAKER_LOCK_MIN_SECS, 24 * 3600, TAKER_LOCK_MAX_SECS] {
        let taker = make(secs).unwrap();
        assert_eq!(taker.refund_time(), NOW + secs);
        let lock = paying(taker.lock_a_script().unwrap().to_p2wsh(), 300_000);
        let (take, _) = taker.take(&lock).unwrap();
        // The seller may lock while SELLER_MIN_LEFT is left, and not a second later.
        let last = NOW + secs - SELLER_MIN_LEFT_SECS;
        assert!(check_take(&terms(), &w.listing, &take, last).is_ok());
        assert!(w.seller.clone().lock(&take, &[8u8; 32], &utxos(), last).is_ok());
        assert!(matches!(w.seller.clone().lock(&take, &[8u8; 32], &utxos(), last + 1), Err(Error::TooLate(_))));
    }
    // The shortest choice leaves the seller two hours to answer.
    let short = make(TAKER_LOCK_MIN_SECS).unwrap();
    let (take, _) = short.take(&paying(short.lock_a_script().unwrap().to_p2wsh(), 300_000)).unwrap();
    assert!(w.seller.clone().lock(&take, &[8u8; 32], &utxos(), NOW + 2 * 3600).is_ok());
}

#[test]
fn a_seller_that_declines_signs_the_payment_back_and_never_locks_for_it() {
    let w = world();
    let mut seller = w.seller.clone();
    let sig = seller.decline(&w.take).unwrap();
    // The taker completes the cancel: it spends lock A through both keys to the taker's
    // refund address, now, with no lock time.
    let cancel = w.taker.cancel(&w.lock_a_tx, &sig).unwrap();
    assert_eq!(cancel.output.len(), 1);
    assert_eq!(cancel.output[0].script_pubkey, script(7), "the taker's refund address");
    assert_eq!(cancel.lock_time, LockTime::ZERO);
    assert_eq!(cancel.input[0].previous_output.txid, w.lock_a_tx.compute_txid());
    // Judged by its signatures it is a spend of lock A by both keys.
    let kt = w.take.kt;
    let script_a = swap2::lock_script(&kt, &w.listing.ks, &kt, w.take.refund_a_time);
    assert_eq!(classify_spend(Chain::Btc, &w.lock_a_tx, &script_a, &kt, &w.listing.ks, &kt, &cancel).unwrap(), SpendKind::Claim);
    // Having signed it back, the seller refuses to lock for that payment, even after a reload.
    assert_eq!(seller.clone().lock(&w.take, &[8u8; 32], &utxos(), NOW).unwrap_err(), Error::Refused("this seller has signed that payment back"));
    let reloaded: Seller = serde_json::from_value(serde_json::to_value(&seller).unwrap()).unwrap();
    assert!(reloaded.clone().lock(&w.take, &[8u8; 32], &utxos(), NOW).is_err());
    // A seller that has locked does not sign back.
    let mut locked = w.seller.clone();
    locked.lock(&w.take, &[8u8; 32], &utxos(), NOW).unwrap();
    assert_eq!(locked.decline(&w.take).unwrap_err(), Error::AlreadyLocked);
}

#[test]
fn a_cancel_needs_the_sellers_real_signature_and_a_refund_address() {
    let w = world();
    let sig = w.seller.clone().decline(&w.take).unwrap();
    let mut bad = sig.clone();
    let n = bad.len() - 2;
    bad[n] ^= 1;
    assert!(w.taker.cancel(&w.lock_a_tx, &bad).is_err());
    let other = Seller::new(terms(), [11; 32], script(2), script(3)).unwrap();
    let forged = other.clone().decline(&w.take);
    assert!(forged.is_err() || w.taker.cancel(&w.lock_a_tx, &forged.unwrap()).is_err(), "another seller's key cannot sign it back");
    let mut take = w.take.clone();
    take.refund_a = None;
    assert_eq!(w.seller.clone().decline(&take).unwrap_err(), Error::Refused("the take names no refund address"));
    take.refund_a = Some(ScriptBuf::from(vec![0x51]));
    assert!(w.seller.clone().decline(&take).is_err(), "not a witness address");
    // A payment of the wrong size comes back whole too.
    let short = paying(w.taker.lock_a_script().unwrap().to_p2wsh(), 250_000);
    let mut t = w.take.clone();
    t.lock_a_tx = short.clone();
    let sig = w.seller.clone().decline(&t).unwrap();
    assert!(w.taker.cancel(&short, &sig).unwrap().output[0].value.to_sat() > 249_000);
}

#[test]
fn the_buyers_claim_is_signed_at_every_fee_of_its_ladder() {
    let w = world();
    let tb = w.visit.locked.refund_b_time;
    let script_b = w.taker.lock_b_script(tb).unwrap();
    assert_eq!(w.visit.locked.claim_b_bumps.len(), CLAIM_BUMPS.len());
    let all = w.taker.claim_all(&w.visit.locked, NOW).unwrap();
    assert_eq!(all.len(), 1 + CLAIM_BUMPS.len());
    assert_eq!(all[0], w.taker.claim(&w.visit.locked, NOW).unwrap());
    let whole = w.visit.finisher.finish_all(&all[0]).unwrap();
    for (n, tx) in all.iter().enumerate() {
        // Each is a full claim of lock B to the taker's address and nowhere else, with both
        // signatures, at the agreed rate times its step, on its real size.
        assert_eq!(tx.input[0].previous_output, all[0].input[0].previous_output);
        assert_eq!((tx.output.len(), tx.output[0].script_pubkey.clone()), (1, script(6)));
        assert_eq!(classify_spend(Chain::Xbt, &w.visit.lock_b_tx, &script_b, &w.take.kt, &w.listing.ks, &w.listing.ks, tx), Ok(SpendKind::Claim));
        let times = if n == 0 { 1 } else { CLAIM_BUMPS[n - 1] };
        let (fee, due) = (80_000_000 - tx.output[0].value.to_sat(), (tx.vsize() as u64 * 2000 * times).div_ceil(1000));
        assert!(fee >= due && fee <= due + 2 * times + 1, "step {n}: paid {fee}, due {due}");
        // Whichever version the chain shows, the finisher takes the same secret from it and
        // makes the same payouts.
        assert_eq!(w.visit.finisher.finish_all(tx).unwrap(), whole, "step {n}");
    }
    // The claim margin holds for the whole ladder.
    assert!(matches!(w.taker.claim_all(&w.visit.locked, tb - CLAIM_MARGIN_SECS + 1), Err(Error::TooLate(_))));
    assert!(w.taker.claim_all(&w.visit.locked, tb - CLAIM_MARGIN_SECS).is_ok());

    // A step whose fee would pass a tenth of the coin, or whose rate is past the range, is left out by both sides alike.
    for (amount_b, fee_rate_b, steps) in [(80_000_000u64, 2000u64, 2usize), (20_000, 2000, 1), (20_000, 5000, 0), (80_000_000, 400_000, 0)] {
        let t = Terms { amount_b, fee_rate_b, ..terms() };
        let seller = Seller::new(t.clone(), [1; 32], script(2), script(3)).unwrap();
        let taker = Taker::new(t.clone(), [4; 32], [5; 32], seller.listing().unwrap(), script(6), script(7), NOW).unwrap();
        let (take, _) = taker.take(&paying(taker.lock_a_script().unwrap().to_p2wsh(), 300_000)).unwrap();
        let coins = [Utxo { txid: paying(script(9), 1).compute_txid(), vout: 0, value: amount_b + 200_000 }];
        let visit = seller.clone().lock(&take, &[8u8; 32], &coins, NOW).unwrap();
        assert_eq!(visit.locked.claim_b_bumps.len(), steps, "{amount_b} at {fee_rate_b}");
        assert_eq!(taker.claim_all(&visit.locked, NOW).unwrap().len(), 1 + steps);
        assert!(check_locked(&t, &seller.listing().unwrap(), &take, &visit.locked, &visit.finisher, &visit.refund_b_tx).is_ok());
    }
}

#[test]
fn a_claim_ladder_that_is_short_long_or_wrong_is_refused_before_any_secret_is_shown() {
    let w = world();
    let refused = |change: &dyn Fn(&mut Locked)| {
        let mut l = w.visit.locked.clone();
        change(&mut l);
        let mut f = w.visit.finisher.clone();
        f.claim_b_bumps = l.claim_b_bumps.clone();
        // The taker's own page, and the server's public check, both refuse; and the taker's refusal
        // comes before it has signed or decrypted anything, for the first step as for the rest.
        let taker = w.taker.claim_all(&l, NOW).unwrap_err();
        assert_eq!(w.taker.claim(&l, NOW).unwrap_err(), taker);
        let server = check_locked(&terms(), &w.listing, &w.take, &l, &f, &w.visit.refund_b_tx).unwrap_err();
        assert_eq!(taker, server);
        taker
    };
    let wrong = Error::Refused("the seller's signatures for higher fees");
    assert_eq!(refused(&|l| { l.claim_b_bumps.pop(); }), wrong);
    assert_eq!(refused(&|l| l.claim_b_bumps.clear()), wrong, "a lock without the ladder");
    assert_eq!(refused(&|l| l.claim_b_bumps.push(l.claim_b_esig.clone())), wrong);
    assert_eq!(refused(&|l| l.claim_b_bumps.swap(0, 1)), wrong, "each signature is for its own step");
    assert_eq!(refused(&|l| l.claim_b_bumps[1] = l.claim_b_esig.clone()), wrong);
    assert_eq!(refused(&|l| l.claim_b_bumps[0].0[100] ^= 1), wrong);
    // A finisher that does not carry the same ladder as the lock is not the swap's.
    let mut f = w.visit.finisher.clone();
    f.claim_b_bumps.pop();
    assert_eq!(check_locked(&terms(), &w.listing, &w.take, &w.visit.locked, &f, &w.visit.refund_b_tx).unwrap_err(), Error::Refused("the finisher does not match the swap"));
    // And one without it cannot take the secret from a higher step, though it still can from the first.
    let all = w.taker.claim_all(&w.visit.locked, NOW).unwrap();
    assert!(f.finish(&all[0]).is_ok());
    assert!(f.finish(&all[1]).is_ok());
    assert_eq!(f.finish(&all[2]).unwrap_err(), Error::Refused("the claim's signature shows no secret"));
}

#[test]
fn a_claim_step_costing_exactly_a_tenth_of_the_coin_is_kept_and_one_satoshi_less_coin_drops_it() {
    let rate = 5000;
    let ladder_of = |amount_b: u64| {
        let t = Terms { amount_b, fee_rate_b: rate, ..terms() };
        let seller = Seller::new(t.clone(), [1; 32], script(2), script(3)).unwrap();
        let taker = Taker::new(t, [4; 32], [5; 32], seller.listing().unwrap(), script(6), script(7), NOW).unwrap();
        let (take, _) = taker.take(&paying(taker.lock_a_script().unwrap().to_p2wsh(), 300_000)).unwrap();
        let coins = [Utxo { txid: paying(script(9), 1).compute_txid(), vout: 0, value: amount_b + 200_000 }];
        let visit = seller.clone().lock(&take, &[8u8; 32], &coins, NOW).unwrap();
        taker.claim_all(&visit.locked, NOW).unwrap().iter().skip(1).map(|c| amount_b - c.output[0].value.to_sat()).collect::<Vec<u64>>()
    };
    let fee = ladder_of(10_000_000)[0];
    assert_eq!(ladder_of(fee * 10), vec![fee], "exactly a tenth: kept (the next step up is far over)");
    assert_eq!(ladder_of(fee * 10 - 1), Vec::<u64>::new(), "a satoshi over a tenth: dropped");
}
