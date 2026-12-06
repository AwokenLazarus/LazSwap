//! Deep review, 2026-12-05: the seller can sign its refund of lock B again at a higher fee.

use bitcoin::absolute::LockTime;
use bitcoin::{Amount, OutPoint, ScriptBuf, Transaction, TxIn, TxOut};
use lazswap_taker::protocol2::*;
use lazswap_taker::sign::{self, Chain};
use lazswap_taker::wallet::Utxo;

const NOW: u32 = 1_800_000_000;

fn script(n: u8) -> ScriptBuf { sign::p2wpkh_script(&sign::pubkey(&[n; 32]).unwrap()) }
fn paying(spk: ScriptBuf, sats: u64) -> Transaction {
    Transaction { version: bitcoin::transaction::Version::TWO, lock_time: LockTime::ZERO, input: vec![TxIn { previous_output: OutPoint::null(), ..Default::default() }], output: vec![TxOut { value: Amount::from_sat(sats), script_pubkey: spk }] }
}

#[test]
fn a_refund_signed_again_at_a_higher_fee_is_the_same_refund_paying_more() {
    for (chain_a, chain_b) in [(Chain::Xbt, Chain::Btc), (Chain::Btc, Chain::Xbt)] {
        let terms = Terms { chain_a, chain_b, amount_a: 300_000, amount_b: 80_000_000, fee_rate_a: 2000, fee_rate_b: 2000, service_fee: None };
        let mut seller = Seller::new(terms.clone(), [1; 32], script(2), script(3)).unwrap();
        let listing = seller.listing().unwrap();
        let taker = Taker::new(terms.clone(), [4; 32], [5; 32], listing.clone(), script(6), script(7), NOW).unwrap();
        let (take, _) = taker.take(&paying(taker.lock_a_script().unwrap().to_p2wsh(), 300_000)).unwrap();
        let utxos = [Utxo { txid: paying(script(9), 1).compute_txid(), vout: 0, value: 80_010_000 }];
        let visit = seller.lock(&take, &[8u8; 32], &utxos, NOW).unwrap();
        let lock_script = visit.finisher.lock_b_script.clone();
        let bumped = seller.refund_at(&visit.lock_b_tx, &lock_script, visit.locked.refund_b_time, 30_000).unwrap();
        let (first, again) = (&visit.refund_b_tx, &bumped);
        assert_eq!(again.input[0].previous_output, first.input[0].previous_output, "the same lock");
        assert_eq!(again.lock_time, first.lock_time, "not before the same time");
        assert_eq!(again.output[0].script_pubkey, first.output[0].script_pubkey, "to the same refund script");
        assert!(again.output[0].value < first.output[0].value, "paying a higher fee");
        // Judged a refund, by the owner's signature, as the first is.
        let ks = listing.ks;
        assert_eq!(classify_spend(chain_b, &visit.lock_b_tx, &lock_script, &take.kt, &ks, &ks, again), Ok(SpendKind::Refund));
    }
}
