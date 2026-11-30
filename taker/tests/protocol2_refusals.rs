//! What each party of the website's swap does with input that is not what was agreed.

use bitcoin::{Amount, OutPoint, ScriptBuf, Transaction, TxIn, TxOut};
use lazswap_taker::protocol2::{Error, Seller, Taker, Terms, SELLER_MIN_LEFT_SECS};
use lazswap_taker::sign::{self, Chain};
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

#[test]
fn bad_input_is_refused_at_every_step() {
    let terms = Terms { chain_a: Chain::Btc, chain_b: Chain::Xbt, amount_a: 300_000, amount_b: 80_000_000, fee_rate_a: 2000, fee_rate_b: 2000, service_fee: None };
    let seller = Seller::new(terms.clone(), [1; 32], script(2), script(3)).unwrap();
    let listing = seller.listing().unwrap();
    let taker = Taker::new(terms.clone(), [4; 32], [5; 32], listing.clone(), script(6), script(7), NOW).unwrap();
    let lock_a_spk = taker.lock_a_script().unwrap().to_p2wsh();
    let utxos = [Utxo { txid: paying(script(9), 1).compute_txid(), vout: 0, value: 80_010_000 }];
    let deposit_key = [8u8; 32];

    // Addresses that are not segwit are not taken: a payout to them could not be built.
    assert!(matches!(Seller::new(terms.clone(), [1; 32], ScriptBuf::new(), script(3)), Err(Error::Refused(_))));
    assert!(matches!(Taker::new(terms.clone(), [4; 32], [5; 32], listing, ScriptBuf::from(vec![0x51]), script(7), NOW), Err(Error::Refused(_))));

    // The taker: a payment of the wrong amount, or to another script.
    assert!(matches!(taker.take(&paying(lock_a_spk.clone(), 299_999)), Err(Error::Refused(_))));
    assert!(matches!(taker.take(&paying(script(9), 300_000)), Err(Error::Refused(_))));
    let (take, _) = taker.take(&paying(lock_a_spk.clone(), 300_000)).unwrap();

    // The seller: a lock that is not the agreed one, a signature that is not the taker's on the
    // payout, a refund time that leaves too little room or is a block height.
    let mut bad = take.clone();
    bad.lock_a_tx = paying(lock_a_spk.clone(), 299_999);
    assert!(matches!(seller.lock(&bad, &deposit_key, &utxos, NOW), Err(Error::Refused(_))));
    let mut bad = take.clone();
    bad.claim_a_esig.0[70] ^= 1;
    assert_eq!(seller.lock(&bad, &deposit_key, &utxos, NOW).unwrap_err(), Error::Refused("the taker's signature"));
    let mut bad = take.clone();
    bad.refund_a_time -= 1; // another script than the one that was paid
    assert!(matches!(seller.lock(&bad, &deposit_key, &utxos, NOW), Err(Error::Refused(_))));
    let mut bad = take.clone();
    bad.refund_a_time = 900_000;
    assert!(matches!(seller.lock(&bad, &deposit_key, &utxos, NOW), Err(Error::TooLate(_))));
    assert!(matches!(seller.lock(&take, &deposit_key, &utxos, take.refund_a_time - SELLER_MIN_LEFT_SECS + 1), Err(Error::TooLate(_))));
    // A deposit that does not cover the lock.
    assert!(matches!(seller.lock(&take, &deposit_key, &[Utxo { value: 80_000_000, ..utxos[0].clone() }], NOW), Err(Error::Wallet(_))));
    let visit = seller.lock(&take, &deposit_key, &utxos, NOW).unwrap();

    // The taker: a lock B of the wrong amount, a forged signature, a refund time it was not
    // built with.
    let mut bad = visit.locked.clone();
    bad.lock_b_tx.output[0].value = Amount::from_sat(79_999_999);
    assert!(matches!(taker.claim(&bad, NOW), Err(Error::Refused(_))));
    let mut bad = visit.locked.clone();
    bad.claim_b_esig.0[40] ^= 1;
    assert_eq!(taker.claim(&bad, NOW).unwrap_err(), Error::Refused("the seller's signature"));
    let mut bad = visit.locked.clone();
    bad.refund_b_time += 60;
    assert!(matches!(taker.claim(&bad, NOW), Err(Error::Refused(_))));
    let claim_b = taker.claim(&visit.locked, NOW).unwrap();

    // The finisher: only the taker's claim of this lock B yields the payout, and that payout
    // is the one the seller signed.
    assert!(matches!(visit.finisher.finish(&visit.refund_b_tx), Err(Error::Refused(_))));
    assert!(matches!(visit.finisher.finish(&paying(script(9), 1)), Err(Error::Refused(_))));
    let claim_a = visit.finisher.finish(&claim_b).unwrap();
    assert_eq!(claim_a.output.len(), 1);
    assert_eq!(claim_a.output[0].script_pubkey, script(2), "it pays the seller's address and nothing else");
    let mut other = visit.finisher.clone();
    other.claim_a_tx.output[0].script_pubkey = script(9);
    let stolen = other.finish(&claim_b).unwrap();
    // Redirected outputs change what was signed, so both signatures on it are now invalid.
    let hash = Chain::Btc.sighash_p2wsh(&stolen, &other.lock_a_script, 300_000).unwrap();
    assert!(Chain::Btc.verify(&sign::pubkey(&[1; 32]).unwrap(), &hash, &other.claim_a_sig_s).is_err());
    assert!(Chain::Btc.verify(&sign::pubkey(&[4; 32]).unwrap(), &hash, stolen.input[0].witness.nth(1).unwrap()).is_err());
}
