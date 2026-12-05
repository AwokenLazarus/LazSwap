//! When a listing is worth taking.
use lazswap_bot::buyer::{rebalances, worth};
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

#[test]
fn a_two_percent_bargain_after_every_cost_is_taken() {
    // Mike, 2026-12-05: TAKE_MARGIN 2% for more volume. On 3 XBT the fees and the exchange's
    // withdrawal add about 1 point, so a listing ~3% better than the market is taken, ~2.5% is not.
    let w = |t: &Terms| worth(t, &book(MID), &assets(), F, &watched(MID), NOW);
    assert!(w(&buys_xbt(3 * SATS, MID * 1.031)).is_ok());
    assert!(w(&buys_xbt(3 * SATS, MID * 1.025)).is_err());
    assert!(w(&sells_xbt(3 * SATS, MID * 0.968)).is_ok());
    assert!(w(&sells_xbt(3 * SATS, MID * 0.975)).is_err());
}

#[test]
fn a_rebalance_is_taken_one_percent_better_than_the_market_after_its_own_fees() {
    // Mike, 2026-12-05: listings that bring in the coin the bot is short of are taken "so long as
    // the trade is good": 1% better than the worst mid of the window, after the lock and payout fees.
    let r = |t: &Terms| rebalances(t, F, &watched(MID), NOW);
    // Someone buys 3 XBT with BTC (the bot gets BTC): +2.6% is taken, +1.0% is not (fees bring it under 1%).
    assert!(r(&buys_xbt(3 * SATS, MID * 1.026)).is_ok());
    assert!(r(&buys_xbt(3 * SATS, MID * 1.010)).is_err());
    assert!(r(&buys_xbt(3 * SATS, MID * 0.990)).is_err());
    // Someone sells 3 XBT for BTC (the bot gets XBT): −2% is taken, −0.5% is not.
    assert!(r(&sells_xbt(3 * SATS, MID * 0.980)).is_ok());
    assert!(r(&sells_xbt(3 * SATS, MID * 0.995)).is_err());
    // Judged by the worst mid of the window, as a trade is.
    let mut mids = watched(MID);
    mids.push((NOW, MID * 1.03));
    assert!(rebalances(&buys_xbt(3 * SATS, MID * 1.026), F, &mids, NOW).is_err(), "the highest mid seen decides");
    // And not at all without a full window.
    assert!(rebalances(&buys_xbt(3 * SATS, MID * 1.10), F, &watched(MID)[6..], NOW).is_err());
    // A book mid propped up 4% for the whole window by a small order (deep review, 2026-12-05):
    // someone sells XBT at 1% under that mid, 3% over the real price. The second price, which
    // the small order did not move, refuses it; a listing good against both is still taken.
    use lazswap_bot::buyer::rebalances_against;
    let propped = watched(MID * 1.04);
    assert!(rebalances(&sells_xbt(3 * SATS, MID * 1.04 * 0.98), F, &propped, NOW).is_ok(), "the book's mid alone is fooled");
    assert!(rebalances_against(&sells_xbt(3 * SATS, MID * 1.04 * 0.98), F, &propped, NOW, Some(MID)).is_err());
    assert!(rebalances_against(&sells_xbt(3 * SATS, MID * 0.98), F, &propped, NOW, Some(MID)).is_ok());
    assert!(rebalances_against(&buys_xbt(3 * SATS, MID * 1.026), F, &watched(MID * 0.96), NOW, Some(MID)).is_ok());
    assert!(rebalances_against(&buys_xbt(3 * SATS, MID * 0.96 * 1.026), F, &watched(MID * 0.96), NOW, Some(MID)).is_err());
    // The same listing is not worth it as a round-trip trade: only a rebalance takes it.
    assert!(worth(&buys_xbt(3 * SATS, MID * 1.026), &book(MID), &assets(), F, &watched(MID), NOW).is_err());
}

#[test]
fn the_top_claim_rate_is_what_the_dearest_claim_built_really_pays() {
    // Review 55: a rung left out of the ladder must not be counted on before the secret is shown.
    use bitcoin::{absolute::LockTime, transaction::Version, Amount, ScriptBuf, Transaction, TxIn, TxOut};
    use lazswap_bot::buyer::top_claim_rate;
    let claim = |out: u64| Transaction { version: Version::TWO, lock_time: LockTime::ZERO, input: vec![TxIn::default()], output: vec![TxOut { value: Amount::from_sat(out), script_pubkey: ScriptBuf::new() }] };
    let (one, three) = (claim(1_000_000 - 400), claim(1_000_000 - 1_200));
    let vb = one.vsize() as u64;
    assert_eq!(top_claim_rate(&[one.clone(), three.clone()], 1_000_000), 1_200 * 1000 / vb);
    assert_eq!(top_claim_rate(&[one], 1_000_000), 400 * 1000 / vb, "only the first rung was built: its rate, not ten times it");
    assert_eq!(top_claim_rate(&[], 1_000_000), 0);
}
