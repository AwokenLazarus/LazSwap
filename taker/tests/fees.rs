//! Fees to the satoshi. Every transaction of the swap pays its agreed rate on its real size:
//! never under it (the node would not relay it), never more than one signature's slack over.
//! Mutation testing showed the fee arithmetic was checked only by nodes accepting the result.

use bitcoin::hashes::Hash;
use bitcoin::{Amount, OutPoint, ScriptBuf, Transaction, TxIn, TxOut};
use lazswap_taker::protocol2::{Seller, Taker, Terms};
use lazswap_taker::sign::{self, Chain};
use lazswap_taker::wallet::{self, Utxo, DUST};

const NOW: u32 = 1_800_000_000;

fn script(n: u8) -> ScriptBuf {
    sign::p2wpkh_script(&sign::pubkey(&[n; 32]).unwrap())
}

fn coin(n: u8, value: u64) -> Utxo {
    Utxo { txid: bitcoin::Txid::from_byte_array([n; 32]), vout: 0, value }
}

/// The fee a transaction must pay at `rate` (sats per 1000 vbytes) for its real size, rounded up.
fn due(tx: &Transaction, rate: u64) -> u64 {
    (tx.vsize() as u64 * rate).div_ceil(1000)
}

/// Paid is at least what is due, and over by no more than a few bytes of signature slack.
fn fair(paid: u64, tx: &Transaction, rate: u64) {
    let due = due(tx, rate);
    assert!(paid >= due && paid <= due + rate / 1000 + 1, "paid {paid}, due {due}, vsize {}", tx.vsize());
}

#[test]
fn every_swap_transaction_pays_its_rate_on_its_real_size() {
    for (rate_a, rate_b) in [(1000, 1000), (2000, 4254), (37_123, 250_000)] {
        let terms = Terms { chain_a: Chain::Btc, chain_b: Chain::Xbt, amount_a: 3_000_000, amount_b: 80_000_000, fee_rate_a: rate_a, fee_rate_b: rate_b, service_fee: None };
        let seller = Seller::new(terms.clone(), [1; 32], script(2), script(3)).unwrap();
        let taker = Taker::new(terms.clone(), [4; 32], [5; 32], seller.listing().unwrap(), script(6), script(7), NOW).unwrap();
        let lock_a = Transaction {
            version: bitcoin::transaction::Version::TWO,
            lock_time: bitcoin::absolute::LockTime::ZERO,
            input: vec![TxIn { previous_output: OutPoint::null(), ..Default::default() }],
            output: vec![TxOut { value: Amount::from_sat(terms.amount_a), script_pubkey: taker.lock_a_script().unwrap().to_p2wsh() }],
        };
        let (take, refund_a) = taker.take(&lock_a).unwrap();
        let deposit = wallet::deposit_for(terms.amount_b, rate_b);
        let visit = seller.clone().lock(&take, &[8u8; 32], &[coin(9, deposit)], NOW).unwrap();
        let claim_b = taker.claim(&visit.locked, NOW).unwrap();
        let payout = visit.finisher.finish(&claim_b).unwrap();
        let out = |t: &Transaction| t.output.iter().map(|o| o.value.to_sat()).sum::<u64>();
        fair(terms.amount_a - out(&refund_a), &refund_a, rate_a);
        fair(terms.amount_a - out(&payout), &payout, rate_a);
        fair(terms.amount_b - out(&claim_b), &claim_b, rate_b);
        fair(terms.amount_b - out(&visit.refund_b_tx), &visit.refund_b_tx, rate_b);
        // The deposit asked for is enough for the lock, exactly amount_b locked, and not wasteful.
        // (With no change output the lock is smaller than the 153 vbytes allowed for; the rest is fee.)
        let paid = deposit - out(&visit.lock_b_tx);
        assert!(paid >= due(&visit.lock_b_tx, rate_b) && paid <= (153 * rate_b).div_ceil(1000), "{paid}");
        assert_eq!(visit.lock_b_tx.output[0].value.to_sat(), terms.amount_b);
        assert_eq!(deposit, terms.amount_b + (153 * rate_b).div_ceil(1000));
    }
}

#[test]
fn the_wallet_pays_change_to_the_satoshi() {
    let key = [8u8; 32];
    let rate = 3000;
    // With change: outputs are the amount and exactly what is left after the fee.
    let tx = wallet::pay(Chain::Btc, &key, &[coin(1, 600_000), coin(2, 500_000)], script(2), 700_000, rate, script(3)).unwrap();
    assert_eq!(tx.output.len(), 2);
    assert_eq!(tx.output[0].value.to_sat(), 700_000);
    let paid = 1_100_000 - 700_000 - tx.output[1].value.to_sat();
    fair(paid, &tx, rate);
    assert_eq!(tx.output[1].script_pubkey, script(3));
    assert_eq!(tx.input.len(), 2);
    // Change under the dust line is left to the fee; change exactly at it is kept.
    let one = wallet::pay(Chain::Btc, &key, &[coin(1, 700_000 + 2000)], script(2), 700_000, rate, script(3)).unwrap();
    assert_eq!(one.output.len(), 2);
    let fee_with_change = 700_000 + 2000 - one.output.iter().map(|o| o.value.to_sat()).sum::<u64>();
    let at = wallet::pay(Chain::Btc, &key, &[coin(1, 700_000 + fee_with_change + DUST)], script(2), 700_000, rate, script(3)).unwrap();
    assert_eq!((at.output.len(), at.output[1].value.to_sat()), (2, DUST));
    let under = wallet::pay(Chain::Btc, &key, &[coin(1, 700_000 + fee_with_change + DUST - 1)], script(2), 700_000, rate, script(3)).unwrap();
    assert_eq!(under.output.len(), 1);
    // Too little: refused, saying by how much.
    let no_change_fee = due(&under, rate);
    let short = wallet::pay(Chain::Btc, &key, &[coin(1, 700_000 + no_change_fee - 30)], script(2), 700_000, rate, script(3)).unwrap_err();
    assert_eq!(format!("{short:?}"), "Short(30)", "says by exactly how much");
    assert!(wallet::pay(Chain::Btc, &key, &[coin(1, 700_000 + no_change_fee + 3)], script(2), 700_000, rate, script(3)).is_ok());
    // A sweep sends everything but its fee.
    let sweep = wallet::sweep(Chain::Xbt, &key, &[coin(1, 400_000), coin(2, 300_000)], script(2), rate).unwrap();
    assert_eq!(sweep.output.len(), 1);
    fair(700_000 - sweep.output[0].value.to_sat(), &sweep, rate);
}
