//! When a listing is worth taking.
use lazswap_bot::buyer::worth;
use lazswap_bot::price::*;
use lazswap_taker::protocol2::Terms;
use lazswap_taker::sign::Chain as Coin;

const MID: f64 = 0.0028;
const NOW: u64 = 10_000_000;

fn book(mid: f64) -> Book {
    let lv = |p: f64| Level { price: p, qty: 50 * SATS };
    Book { bids: vec![lv(mid * 0.999), lv(mid * 0.99)], asks: vec![lv(mid * 1.001), lv(mid * 1.01)], mid, pause_buys: false, pause_sells: false }
}
fn assets() -> Assets {
    let a = |fee: &str| Asset { withdraw_fee: fee.into(), deposit_active: true, withdrawal_active: true };
    Assets { btc: a("0.00005"), xbt: a("0.0061") }
}
fn watched(mid: f64) -> Vec<(u64, f64)> { (0..=12).map(|i| (NOW - 1200 + i * 100, mid)).collect() }
fn sells_xbt(xbt: u64, price: f64) -> Terms { Terms { chain_a: Coin::Btc, chain_b: Coin::Xbt, amount_a: (xbt as f64 * price) as u64, amount_b: xbt, fee_rate_a: 4000, fee_rate_b: 2000, service_fee: None } }
fn buys_xbt(xbt: u64, price: f64) -> Terms { Terms { chain_a: Coin::Xbt, chain_b: Coin::Btc, amount_a: xbt, amount_b: (xbt as f64 * price) as u64, fee_rate_a: 2000, fee_rate_b: 4000, service_fee: None } }
const F: Fees = Fees { btc: 4000, xbt: 2000 };

#[test]
fn only_a_clear_bargain_is_taken() {
    let w = |t: &Terms| worth(t, &book(MID), &assets(), F, &watched(MID), NOW);
    // Someone sells XBT: taken well under the market, not near it.
    assert!(w(&sells_xbt(SATS, MID * 0.90)).is_ok());
    assert!(w(&sells_xbt(SATS, MID * 0.99)).is_err());
    assert!(w(&sells_xbt(SATS, MID * 1.05)).is_err());
    // Someone buys XBT: taken well over the market, not near it.
    assert!(w(&buys_xbt(SATS, MID * 1.10)).is_ok());
    assert!(w(&buys_xbt(SATS, MID * 1.01)).is_err());
}

#[test]
fn a_price_propped_up_for_a_moment_decides_nothing() {
    // The book says XBT jumped 10% this minute; the quarter hour before says otherwise.
    let mut mids = watched(MID);
    mids.push((NOW, MID * 1.10));
    let t = buys_xbt(SATS, MID * 1.08);
    assert!(worth(&t, &book(MID * 1.10), &assets(), F, &mids, NOW).is_err(), "judged by the highest mid seen");
    let t = sells_xbt(SATS, MID * 1.02);
    assert!(worth(&t, &book(MID * 1.10), &assets(), F, &mids, NOW).is_err(), "judged by the lowest mid seen");
}

#[test]
fn nothing_is_taken_before_prices_have_been_watched_without_a_gap() {
    let t = sells_xbt(SATS, MID * 0.85);
    let short: Vec<_> = watched(MID).into_iter().skip(8).collect();
    assert!(worth(&t, &book(MID), &assets(), F, &short, NOW).is_err());
    let mut gap = watched(MID);
    gap.remove(6);
    gap.remove(6);
    gap.remove(6);
    assert!(worth(&t, &book(MID), &assets(), F, &gap, NOW).is_err());
    assert!(worth(&t, &book(MID), &assets(), F, &[], NOW).is_err());
}
