//! Review 3 conditions: real fees and commitment-time prices through the 0.5-XBT loss boundary.
use bitcoin::{absolute::LockTime, transaction::Version, Amount, ScriptBuf, Transaction, TxOut};
use lazswap_bot::ledger::*;
use lazswap_bot::limits::{allowed, Limits, Trade, Verdict};
use lazswap_taker::sign::Chain as Coin;

const MID: f64 = 0.0028; // BTC per XBT
const XBT: u64 = 100_000_000;

fn tx_paying(outputs: &[u64]) -> Transaction {
    Transaction { version: Version::TWO, lock_time: LockTime::ZERO, input: vec![], output: outputs.iter().map(|v| TxOut { value: Amount::from_sat(*v), script_pubkey: ScriptBuf::new() }).collect() }
}

fn paused(net: i64) -> bool {
    let trades = [Trade { time: 1_000, xbt: XBT, pnl_xbt: net }];
    matches!(allowed(0, &trades, u64::MAX, 0, &[], 2_000, &Limits::default()), Verdict::Pause(_))
}

#[test]
fn fees_are_read_from_the_transactions() {
    assert_eq!(tx_fee(100_000, &tx_paying(&[60_000, 39_000])), Some(1_000));
    assert_eq!(tx_fee(100_000, &tx_paying(&[100_001])), None, "outputs above inputs: the inputs given are wrong");
}

#[test]
fn a_completed_sale_books_its_real_lock_and_payout_fees() {
    // Sold 1 XBT for 0.0028 BTC (exactly mid): the result is minus the two real fees.
    let lock = tx_paying(&[XBT, 4_000_000]); // lock output + change, from 104,001,500 in
    let lock_fee = tx_fee(104_001_500, &lock).unwrap();
    assert_eq!(lock_fee, 1_500);
    let c = commit_pnl(Coin::Btc, 280_000, Coin::Xbt, XBT, lock_fee, MID);
    assert_eq!(c, -1_500);
    // The payout's 10x rung paid 2,800 sats of BTC = 1,000,000 sats of XBT at this mid.
    let payout = tx_paying(&[277_200]);
    let e = end_pnl(c, End::Done { payout_fee: tx_fee(280_000, &payout).unwrap() }, Coin::Btc, Coin::Xbt, MID);
    assert_eq!(c + e, -1_500 - 1_000_000);
}

#[test]
fn refunded_and_voided_swaps_book_only_what_they_really_cost() {
    // Bought 1 XBT for 0.0027 BTC: booked +3.57% at lock.
    let c = commit_pnl(Coin::Xbt, XBT, Coin::Btc, 270_000, 500, MID);
    // The buyer never collected: the booking is reversed; lock and refund fees are lost.
    let r = end_pnl(c, End::Refunded { lock_fee: 500, refund_fee: 700 }, Coin::Xbt, Coin::Btc, MID);
    assert_eq!(c + r, -((500.0 / MID).round() as i64) - ((700.0 / MID).round() as i64));
    // The lock never confirmed and was voided: only the sweep's fee is lost, not the lock's.
    let v = end_pnl(c, End::Voided { void_fee: 600 }, Coin::Xbt, Coin::Btc, MID);
    assert_eq!(c + v, -((600.0 / MID).round() as i64));
}

#[test]
fn the_loss_pause_trips_at_exactly_half_an_xbt_of_real_net_loss_in_both_directions() {
    // Selling XBT at a stale price: committed at a mid 10% above the listing's price.
    for (ca, got, cb, gave) in [(Coin::Btc, 280_000u64, Coin::Xbt, 5 * XBT), (Coin::Xbt, 5 * XBT, Coin::Btc, 1_540_000u64)] {
        let lock_fee = 1_000;
        let net_at = |mid: f64, payout_fee: u64| {
            let c = commit_pnl(ca, got, cb, gave, lock_fee, mid);
            c + end_pnl(c, End::Done { payout_fee }, ca, cb, mid)
        };
        let net = net_at(MID, 300);
        assert!(net < 0);
        assert_eq!(paused(net), net <= -(XBT as i64) / 2, "net {net}");
    }
    // And the boundary itself.
    assert!(paused(-(XBT as i64) / 2));
    assert!(!paused(-(XBT as i64) / 2 + 1));
}

#[test]
fn a_lock_is_booked_at_the_market_of_its_moment_or_the_worst_since() {
    let pnl = |m: f64| commit_pnl(Coin::Btc, 280_000, Coin::Xbt, XBT, 0, m);
    let samples = [(1_000, 0.0028), (1_090, 0.0029), (5_000, 0.0026)];
    // A sample within five minutes of the lock: that one.
    assert_eq!(commit_mid(Some(1_080), &samples, 0.0030, pnl), 0.0029);
    // The bot was not watching (no sample near the lock): the worst for the bot since, never
    // a kinder price guessed afterwards. Selling XBT, the worst is the highest mid.
    assert_eq!(commit_mid(Some(3_000), &samples, 0.0027, pnl), 0.0027_f64.max(0.0026));
    assert_eq!(commit_mid(Some(3_000), &samples, 0.0031, pnl), 0.0031);
    // Unknown lock time: the worst over every sample and now.
    assert_eq!(commit_mid(None, &samples, 0.0027, pnl), 0.0029);
}

#[test]
fn a_sale_the_bot_was_never_paid_for_is_booked_as_all_it_gave() {
    // Deep review, 2026-12-05 (the owner's pick, 2026-12-06): the buyer collected and took its own
    // payment back; the record ends `Lost` and the ledger shows the whole of it.
    use lazswap_bot::ledger::{end_pnl, End};
    use lazswap_bot::seller::Phase;
    use lazswap_taker::sign::Chain as Coin;
    assert!(Phase::Lost.is_final());
    let mid = 0.0033;
    // Sold 1 XBT for 0.00346 BTC: booked at the lock as a gain of about 0.048 XBT less the lock fee.
    let (amount_a, amount_b, lock_fee) = (346_000u64, 100_000_000i64, 400i64);
    let commit = (amount_a as f64 / mid).round() as i64 - amount_b - lock_fee;
    let end = end_pnl(commit, End::Lost { amount_a }, Coin::Btc, Coin::Xbt, mid);
    // Booking and end together: everything given, and its fee, gone.
    assert_eq!(commit + end, -amount_b - lock_fee);
}
