//! The bot's pricing and limits on made-up books (the same cases as the first JS draft).

use lazswap_bot::limits::{allowed, swap_cap, Limits, Trade, Verdict};
use lazswap_bot::price::*;

const NOW: u64 = 1_800_000_000;

fn raw(bids: &[(f64, f64)], asks: &[(f64, f64)], age: u64) -> RawBook {
    let lv = |v: &[(f64, f64)]| v.iter().map(|(p, q)| RawLevel { price: p.to_string(), quantity: q.to_string() }).collect();
    RawBook { timestamp: (NOW - age) * 1000, bids: lv(bids), asks: lv(asks) }
}
fn market() -> Market {
    Market { is_active: true, ..Default::default() }
}
fn asset(fee: &str) -> Asset {
    Asset { withdraw_fee: fee.into(), deposit_active: true, withdrawal_active: true }
}
fn assets() -> Assets {
    Assets { btc: asset("0.00005"), xbt: asset("0.0054") }
}
const FEES: Fees = Fees { btc: 4000, xbt: 2000 };
const FULL: Stock = Stock { have: 20 * SATS, target: 10 * SATS, committed: 0, floor: 0 };
fn cfg() -> Config {
    Config::default()
}
fn deep() -> Book {
    read_book(&raw(&[(0.00299, 4.0), (0.00298, 4.0), (0.00297, 4.0)], &[(0.00301, 4.0), (0.00302, 4.0), (0.00303, 4.0)], 5), &market(), NOW, &cfg()).unwrap()
}
fn err<T: std::fmt::Debug>(r: Result<T, NoQuote>) -> String {
    r.unwrap_err().0
}

#[test]
fn book_refused_when_stale_crossed_wide_empty_or_paused() {
    let c = cfg();
    assert!(err(read_book(&raw(&[(0.003, 1.0)], &[(0.00301, 1.0)], 500), &market(), NOW, &c)).contains("old"));
    assert!(err(read_book(&raw(&[(0.0031, 1.0)], &[(0.003, 1.0)], 5), &market(), NOW, &c)).contains("crossed"));
    assert!(err(read_book(&raw(&[(0.002, 1.0)], &[(0.003, 1.0)], 5), &market(), NOW, &c)).contains("spread"));
    assert!(err(read_book(&raw(&[], &[(0.003, 1.0)], 5), &market(), NOW, &c)).contains("empty"));
    assert!(err(read_book(&raw(&[(0.003, 1.0)], &[(0.00301, 1.0)], 5), &Market { is_paused: true, ..market() }, NOW, &c)).contains("paused"));
    // A book stamped in the future is as suspect as an old one.
    let mut future = raw(&[(0.003, 1.0)], &[(0.00301, 1.0)], 0);
    future.timestamp = (NOW + 3600) * 1000;
    assert!(read_book(&future, &market(), NOW, &c).is_err());
}

#[test]
fn walk_prices_the_whole_size_and_stops_at_the_impact_limit() {
    let b = deep();
    let got = walk(&b.bids, 5 * SATS, b.mid, 0.02, true).unwrap();
    assert_eq!(got.round(), (4.0 * SATS as f64 * 0.00299 + SATS as f64 * 0.00298).round());
    assert!(err(walk(&b.bids, 20 * SATS, b.mid, 0.02, true)).contains("less than"));
    assert_eq!(depth(&b.bids, b.mid, 0.005, true), 4 * SATS);
}

#[test]
fn selling_xbt_covers_cost_margin_and_the_top_fee() {
    let b = deep();
    for refill in [XbtRefill::Pool, XbtRefill::Book] {
        let c = Config { xbt_refill: refill, ..cfg() };
        let q = quote(Side::SellXbt, 2 * SATS, &b, &assets(), FEES, FULL, &c).unwrap();
        assert_eq!(q.amount_b, 2 * SATS);
        assert!(q.amount_a as f64 >= q.refill_btc as f64 * (1.0 + c.spread), "margin");
        assert!(q.amount_a - (FEES.btc * c.guard_bump * 200).div_ceil(1000) >= q.refill_btc, "payout fee at the guard rung");
        assert_eq!(c.guard_bump, 3);
        assert!(q.price > b.mid * (1.0 + c.spread), "above mid by more than the margin");
        assert_eq!(c.spread, 0.015, "1.5% (Mike, 2026-12-02)");
    }
}

#[test]
fn buying_xbt_gives_less_than_the_sale_fetches() {
    let b = deep();
    let c = cfg();
    let q = quote(Side::BuyXbt, 2 * SATS, &b, &assets(), FEES, FULL, &c).unwrap();
    assert_eq!(q.amount_a, 2 * SATS);
    assert!(q.amount_b as f64 * (1.0 + c.spread) <= q.refill_btc as f64, "margin");
    assert!(q.price < b.mid * (1.0 - c.spread), "below mid by more than the margin");
}

#[test]
fn no_quote_on_thin_book_closed_exchange_or_paused_side() {
    let c = cfg();
    let thin = read_book(&raw(&[(0.00299, 0.5)], &[(0.00301, 0.5)], 5), &market(), NOW, &c).unwrap();
    assert!(err(quote(Side::BuyXbt, 2 * SATS, &thin, &assets(), FEES, FULL, &c)).contains("less than"));
    let book = Config { xbt_refill: XbtRefill::Book, ..cfg() };
    assert!(err(quote(Side::SellXbt, 2 * SATS, &thin, &assets(), FEES, FULL, &book)).contains("less than"));
    let mut shut = assets();
    shut.xbt.deposit_active = false;
    assert!(err(quote(Side::BuyXbt, SATS, &deep(), &shut, FEES, FULL, &c)).contains("deposits"));
    let paused = read_book(&raw(&[(0.00299, 4.0)], &[(0.00301, 4.0)], 5), &Market { pause_sells: true, ..market() }, NOW, &c).unwrap();
    assert!(err(quote(Side::BuyXbt, SATS, &paused, &assets(), FEES, FULL, &c)).contains("paused"));
    let mut unknown = assets();
    unknown.btc.withdraw_fee = "n/a".into();
    assert!(err(quote(Side::BuyXbt, SATS, &deep(), &unknown, FEES, FULL, &c)).contains("unknown"));
    assert!(err(quote(Side::BuyXbt, 10_000, &deep(), &assets(), FEES, FULL, &c)).contains("too small"));
}

#[test]
fn low_stock_makes_the_side_it_gives_dearer() {
    let c = cfg();
    assert_eq!(skew(10, 10, &c), 0.0);
    assert_eq!(skew(0, 10, &c), c.skew);
    let b = deep();
    let plenty = quote(Side::SellXbt, SATS, &b, &assets(), FEES, FULL, &c).unwrap();
    let low = quote(Side::SellXbt, SATS, &b, &assets(), FEES, Stock { have: 2 * SATS, target: 10 * SATS, committed: 0, floor: 0 }, &c).unwrap();
    assert!(low.amount_a > plenty.amount_a);
}

#[test]
fn caps_per_swap_day_loss_stock_doubling_and_reset() {
    let l = Limits::default();
    let since = NOW - 3 * 86_400;
    let ok = |v: &Verdict| matches!(v, Verdict::Ok { .. });
    let why = |v: Verdict| match v {
        Verdict::No(s) | Verdict::Pause(s) => s,
        Verdict::Ok { .. } => String::new(),
    };
    // 3 XBT a swap (Mike, 2026-12-05; was 2).
    assert!(ok(&allowed(3 * SATS, &[], 100 * SATS, since, &[], NOW, &l)));
    assert!(why(allowed(3 * SATS + 1, &[], 100 * SATS, since, &[], NOW, &l)).contains("cap per swap"));
    let busy: Vec<Trade> = (0..6).map(|i| Trade { time: NOW - 1000 * i, xbt: 2 * SATS, pnl_xbt: 1000 }).collect();
    assert!(why(allowed(SATS, &busy, 100 * SATS, since, &[], NOW, &l)).contains("day's"));
    let losing = [Trade { time: NOW - 10, xbt: SATS, pnl_xbt: -(SATS as i64) / 2 }];
    assert!(matches!(allowed(SATS, &losing, 100 * SATS, since, &[], NOW, &l), Verdict::Pause(_)));
    assert!(why(allowed(2 * SATS, &[], 5 * SATS, since, &[], NOW, &l)).contains("stock"));
    let open = Limits { ceiling: 64 * SATS, ..Limits::default() };
    assert_eq!(swap_cap(NOW - 29 * 86_400, &[], NOW, &open), 12 * SATS);
    assert_eq!(swap_cap(NOW - 29 * 86_400, &[NOW - 86_400], NOW, &open), 3 * SATS);
    assert_eq!(swap_cap(NOW - 100 * 86_400, &[], NOW, &l), l.ceiling, "held at the ceiling");
}

// ---- Absorbed swaps (Mike, 2026-12-03: "we should offer both directions"; margin 4%)

fn thin_bids() -> Book {
    read_book(&raw(&[(0.00299, 0.01)], &[(0.00301, 4.0), (0.00302, 4.0)], 5), &market(), NOW, &cfg()).unwrap()
}
fn thin_asks() -> Book {
    read_book(&raw(&[(0.00299, 4.0), (0.00298, 4.0)], &[(0.00301, 0.01)], 5), &market(), NOW, &cfg()).unwrap()
}
/// Even wallets: 3 XBT and 3 XBT of BTC, seen from the side that gives.
fn even(side: Side, mid: f64) -> Stock {
    match side {
        Side::SellXbt => Stock { have: 3 * SATS, target: 3 * SATS, committed: 0, floor: 0 },
        Side::BuyXbt => Stock { have: (3.0 * SATS as f64 * mid) as u64, target: (3.0 * SATS as f64 * mid) as u64, committed: 0, floor: 0 },
    }
}

#[test]
fn a_thin_book_still_lists_both_directions_when_the_wallets_absorb_the_swap() {
    for (side, b) in [(Side::BuyXbt, thin_bids()), (Side::SellXbt, thin_asks())] {
        assert!(quote(side, SATS / 2, &b, &assets(), FEES, even(side, b.mid), &cfg()).is_err(), "{side:?}: the book alone cannot refill");
        let q = listing_quote(side, SATS / 2, &b, &assets(), FEES, even(side, b.mid), even(side, b.mid), &cfg()).unwrap();
        assert_eq!(q.book_xbt, 0, "{side:?}: absorbed, nothing drawn from the book");
        let vs_mid = q.price / b.mid - 1.0;
        match side {
            // 4% plus the swap's own mining fees, and no more than a few tenths of a percent of it.
            Side::SellXbt => assert!((0.04..0.05).contains(&vs_mid), "{side:?}: {vs_mid}"),
            Side::BuyXbt => assert!((-0.05..-0.04).contains(&vs_mid), "{side:?}: {vs_mid}"),
        }
    }
}

#[test]
fn a_swap_that_would_need_a_refill_is_not_absorbed() {
    let b = thin_bids();
    // The BTC side at 40% of the total: giving 0.5 XBT of BTC would leave it under 35%.
    let total = (6.0 * SATS as f64 * b.mid) as u64;
    let low = Stock { have: total * 40 / 100, target: total / 2, committed: 0, floor: 0 };
    assert!(absorbed(Side::BuyXbt, SATS / 2, b.mid, FEES, low, &cfg()).is_none());
    assert!(listing_quote(Side::BuyXbt, SATS / 2, &b, &assets(), FEES, low, low, &cfg()).is_err(), "the book rule stays");
    // Listings before it on the same side count. Even wallets of 3 and 3: the 35% floor leaves
    // 0.9 XBT of room, so one 0.5 XBT listing is absorbed and a second is not.
    let s = even(Side::BuyXbt, b.mid);
    let first = absorbed(Side::BuyXbt, SATS / 2, b.mid, FEES, s, &cfg()).unwrap();
    assert!(absorbed(Side::BuyXbt, SATS / 2, b.mid, FEES, Stock { committed: first.amount_b, ..s }, &cfg()).is_none());
    assert!(absorbed(Side::BuyXbt, SATS / 3, b.mid, FEES, Stock { committed: first.amount_b, ..s }, &cfg()).is_some(), "0.33 more still fits");
    // The buyer's own check passes no target: never absorbed.
    assert!(absorbed(Side::BuyXbt, SATS / 2, b.mid, FEES, Stock { have: 1, target: 0, committed: 0, floor: 0 }, &cfg()).is_none());
}

#[test]
fn the_better_price_for_the_counterparty_is_listed() {
    // A deep book refills for about 1.5% plus fees: cheaper than the 4% absorbed price.
    let b = deep();
    for side in [Side::SellXbt, Side::BuyXbt] {
        let by_book = quote(side, SATS / 2, &b, &assets(), FEES, even(side, b.mid), &cfg()).unwrap();
        let by_wallet = absorbed(side, SATS / 2, b.mid, FEES, even(side, b.mid), &cfg()).unwrap();
        let listed = listing_quote(side, SATS / 2, &b, &assets(), FEES, even(side, b.mid), even(side, b.mid), &cfg()).unwrap();
        match side {
            Side::SellXbt => assert_eq!(listed.amount_a, by_book.amount_a.min(by_wallet.amount_a)),
            Side::BuyXbt => assert_eq!(listed.amount_b, by_book.amount_b.max(by_wallet.amount_b)),
        }
    }
}

// ---- Every round trip gains (Mike's goal, 2026-12-04): undoing a deal at the worst price
// `rebalance::undo` allows still leaves the bot with at least the value it started with.

#[test]
fn the_refill_keep_covers_every_cost_of_the_refill_in_both_directions() {
    let mid = 0.0028;
    let a = assets(); // live NonKYC fees: 0.0054 XBT and 0.00005 BTC per withdrawal
    let c = rebalance_cfg();
    for buying in [true, false] {
        let keep = refill_keep(buying, mid, c.min_batch, c.trade_fee, &a, FEES, 0.0025).unwrap();
        // A deal of the smallest batch, at the mid with the absorbed 4% (the worst case is the
        // smallest margin the bot ever lists at, so use none at all: the deal at the mid itself).
        let x = c.min_batch as f64;
        let deal_btc = x * mid;
        // The refill at the cap undo allows, all its costs paid.
        let cap = mid * if buying { 1.0 - keep } else { 1.0 + keep };
        let (xbt_w, btc_w) = (540_000.0, 5_000.0);
        let (dep_btc, dep_xbt) = ((FEES.btc * VB_DEPOSIT / 1000) as f64, (FEES.xbt * VB_DEPOSIT / 1000) as f64);
        if buying {
            // Sold x XBT for deal_btc; buy x back at cap, pay the trade fee, deposit and withdrawal.
            let spent = x * cap * (1.0 + c.trade_fee) + dep_btc + xbt_w * mid;
            assert!(spent <= deal_btc, "buying back: {spent} > {deal_btc} (keep {keep})");
        } else {
            // Bought x XBT for deal_btc; sell x at cap, pay the trade fee, deposit and withdrawal.
            let got = x * cap * (1.0 - c.trade_fee) - btc_w - dep_xbt * mid;
            assert!(got >= deal_btc, "selling back: {got} < {deal_btc} (keep {keep})");
        }
    }
    // Selling XBT back for BTC carries the 0.00005 BTC withdrawal: about 2.3% on a 1 XBT batch,
    // more than the old fixed 1%.
    let sell = refill_keep(false, mid, c.min_batch, c.trade_fee, &a, FEES, 0.0025).unwrap();
    assert!(sell > 0.02, "{sell}");
}

fn rebalance_cfg() -> lazswap_bot::rebalance::Cfg {
    lazswap_bot::rebalance::Cfg::default()
}

#[test]
fn the_loss_pause_counts_only_what_is_held_beyond_the_targets() {
    use lazswap_bot::limits::beyond_target;
    let mid = 0.003;
    // Long BTC: the BTC above the 0.01 float counts once it is outside the float's band (over
    // 0.015), where the rebalancer and the refill bid act too. 0.036 BTC is 0.026 over: 8.667 XBT.
    let c = beyond_target(914_325_499, true, Some((24 * SATS, 3_600_000)), mid);
    assert!(c.abs_diff(866_666_667) <= 1, "{c}");
    // Inside the band (0.012), at the float or under it: none of it.
    assert_eq!(beyond_target(9 * SATS, true, Some((24 * SATS, 1_200_000)), mid), 0);
    assert_eq!(beyond_target(9 * SATS, true, Some((24 * SATS, BTC_FLOAT)), mid), 0);
    assert_eq!(beyond_target(9 * SATS, true, Some((24 * SATS, 600_000)), mid), 0);
    // Never more than the position itself.
    assert_eq!(beyond_target(SATS, true, Some((5 * SATS, 4_500_000)), mid), SATS);
    // Long XBT: XBT above its target (the total less the float) counts; 30 XBT and no BTC is 3.33 over.
    let x = beyond_target(9 * SATS, false, Some((30 * SATS, 0)), mid);
    assert!(x.abs_diff(333_333_333) <= 1, "{x}");
    // Not yet read, or no price: all of it, as before.
    assert_eq!(beyond_target(9 * SATS, true, None, mid), 9 * SATS);
    assert_eq!(beyond_target(9 * SATS, true, Some((24 * SATS, 2_400_000)), 0.0), 9 * SATS);
}

#[test]
fn the_btc_float_and_the_xbt_rest_are_the_targets_with_their_floors() {
    let cfg = Config::default();
    // 32 XBT of value at 0.003: BTC aims at the 0.01 float (3.33 XBT) and keeps 0.005; XBT aims at the rest.
    let ((xt, xf), (bt, bf)) = targets(32.0 * SATS as f64, 0.003, &cfg);
    assert_eq!((bt, bf), (BTC_FLOAT, BTC_FLOAT / 2));
    assert!(xt.abs_diff(32 * SATS - 333_333_333) <= 1);
    assert_eq!(xf, (32.0 * SATS as f64 * cfg.absorb_floor) as u64);
    // Less than the float in all: BTC aims at three tenths of the whole, XBT at the rest.
    let ((xt, _), (bt, _)) = targets(5.0 * SATS as f64, 0.003, &cfg);
    assert_eq!((xt, bt), (350_000_000, 450_000));
    // No price: no targets.
    assert_eq!(targets(32.0 * SATS as f64, 0.0, &cfg), ((0, 0), (0, 0)));
}

#[test]
fn a_slot_without_a_quote_keeps_its_price_record_and_lists_at_once_when_the_coins_are_back() {
    // Deep review, 2026-12-05.
    use lazswap_bot::price::{keep_watching, watch_sample, worst_over};
    let cfg = Config::default();
    let fees = Fees { btc: 2000, xbt: 2000 };
    let (mid, size, window) = (0.003, SATS, 900u64);
    let mut h: Vec<(u64, u64)> = Vec::new();
    // Twenty minutes with no quote (coins unconfirmed, a thin book), prices read every 90 s.
    let mut t = 1_000_000;
    while t < 1_000_000 + 1200 {
        keep_watching(&mut h, t, watch_sample(Side::SellXbt, size, mid, fees, &cfg).unwrap(), window);
        t += 90;
    }
    // The coins are back: an absorbed quote, and no new wait.
    let stock = Stock { have: 10 * SATS, target: 10 * SATS, committed: 0, floor: 0 };
    let q = absorbed(Side::SellXbt, size, mid, fees, stock, &cfg).unwrap();
    let listed = worst_over(&mut h, t, &q, window, window).expect("the window was watched throughout");
    // Never cheaper for the taker than the real quote: the samples carry the full skew.
    assert!(listed.amount_a >= q.amount_a);
    assert!((listed.amount_a as f64) <= q.amount_a as f64 * (1.0 + cfg.skew + 0.001));
    // Buying: the sample is the least the bot would give.
    let s = watch_sample(Side::BuyXbt, size, mid, fees, &cfg).unwrap();
    let qb = absorbed(Side::BuyXbt, size, mid, fees, Stock { have: 10_000_000, target: 3_000_000, committed: 0, floor: 0 }, &cfg).unwrap();
    assert!(s <= qb.amount_b);
    // A real gap (no price at all for over five minutes) still starts the window again.
    let mut g = vec![(1_000_000u64, 1u64)];
    keep_watching(&mut g, 1_000_400, 2, window);
    assert_eq!(g, vec![(1_000_400, 2)]);
}

#[test]
fn the_safer_mid_prices_the_absorbed_quote_only_and_the_book_quote_keeps_its_own_band() {
    // Deep review round 60 and its review.
    use lazswap_bot::price::listing_quote_at;
    for (side, b) in [(Side::SellXbt, thin_asks()), (Side::BuyXbt, thin_bids())] {
        let safer = if side == Side::SellXbt { b.mid * 1.03 } else { b.mid * 0.97 };
        let plain = listing_quote(side, SATS / 2, &b, &assets(), FEES, even(side, b.mid), even(side, b.mid), &cfg()).unwrap();
        let safe = listing_quote_at(side, SATS / 2, &b, safer, &assets(), FEES, even(side, b.mid), even(side, b.mid), &cfg()).unwrap();
        assert_eq!(safe.book_xbt, 0, "{side:?}: absorbed");
        // Dearer for whoever takes it, by about the 3% between the two prices.
        match side {
            Side::SellXbt => assert!(safe.amount_a as f64 > plain.amount_a as f64 * 1.025 && (safe.amount_a as f64) < plain.amount_a as f64 * 1.035),
            Side::BuyXbt => assert!((safe.amount_b as f64) < plain.amount_b as f64 * 0.975 && safe.amount_b as f64 > plain.amount_b as f64 * 0.965),
        }
        // The book-backed quote is not touched by it: the same answer (here: none, the book is
        // thin) whatever the safer mid, because its band is measured from the book's own mid.
        assert!(quote(side, SATS / 2, &b, &assets(), FEES, even(side, b.mid), &cfg()).is_err());
        let none = Stock { have: 0, target: 1, committed: 0, floor: 0 };
        assert!(listing_quote_at(side, SATS / 2, &b, safer, &assets(), FEES, even(side, b.mid), none, &cfg()).is_err(), "{side:?}: not absorbed, and the book alone still cannot");
    }
}

#[test]
fn the_refill_bid_buys_back_near_the_market_and_always_for_less_than_the_xbt_was_sold_for() {
    // Mike, 2026-12-06: "re-up while maintaining profit"; the bot's prime goal is more XBT.
    use lazswap_bot::price::refill_quote;
    let cfg = Config::default();
    let fees = Fees { btc: 2000, xbt: 2000 };
    let firm = Stock { have: 5_000_000, target: 2_500_000, committed: 0, floor: 0 };
    let size = SATS;
    // The live case: sold at 0.003516, the market at 0.003208.
    let q = refill_quote(size, 0.003208, Some(0.003516), fees, firm, &cfg).unwrap();
    let paid_per_xbt = q.amount_b as f64 / size as f64;
    assert!(paid_per_xbt <= 0.003208 * 0.99, "at least 1% under the market: {paid_per_xbt}");
    assert!(paid_per_xbt > 0.003208 * 0.98, "and near it, not at the full margin");
    // The SPM received for one XBT buys back more than one XBT.
    assert!(0.003516 / paid_per_xbt > 1.09);
    // The market above the sales: bound by the sales, never by the market. Still a gain in XBT.
    let q = refill_quote(size, 0.0040, Some(0.003516), fees, firm, &cfg).unwrap();
    assert!(q.amount_b as f64 / size as f64 <= 0.003516 * 0.98);
    // Better for a seller than the ordinary absorbed bid at the same mid, which keeps 4%.
    let ordinary = absorbed(Side::BuyXbt, size, 0.003208, fees, firm, &cfg).unwrap();
    assert!(refill_quote(size, 0.003208, Some(0.003516), fees, firm, &cfg).unwrap().amount_b > ordinary.amount_b);
    // No sale price, or a BTC wallet that cannot absorb it: no refill bid.
    assert!(refill_quote(size, 0.003208, Some(0.0), fees, firm, &cfg).is_none());
    assert!(refill_quote(size, 0.003208, Some(0.003516), fees, Stock { have: 100_000, target: 2_500_000, committed: 0, floor: 0 }, &cfg).is_none());
}

#[test]
fn the_float_has_one_band_and_btc_beyond_it_is_bought_into_xbt_under_the_market() {
    // Mike, 2026-12-05/06: a fixed BTC float (0.01 since "Hold less SPM"), everything else XBT; never at a loss.
    use lazswap_bot::price::{float_excess, refill_quote, targets, BTC_FLOAT, FLOAT_MOST};
    assert_eq!(BTC_FLOAT, 1_000_000);
    assert_eq!(float_excess(1_450_000, BTC_FLOAT), 0, "inside the band");
    assert_eq!(float_excess(550_000, BTC_FLOAT), 0);
    assert_eq!(float_excess(5_400_000, BTC_FLOAT), 4_400_000);
    assert_eq!(float_excess(400_000, BTC_FLOAT), -600_000);
    // No open sale: the market alone bounds the bid, 1% under it.
    let cfg = Config::default();
    let fees = Fees { btc: 2000, xbt: 2000 };
    let firm = Stock { have: 5_400_000, target: BTC_FLOAT, committed: 0, floor: BTC_FLOAT / 2 };
    let q = refill_quote(SATS, 0.0032, None, fees, firm, &cfg).unwrap();
    let per = q.amount_b as f64 / SATS as f64;
    assert!(per <= 0.0032 * 0.99 && per > 0.0032 * 0.98, "{per}");
    // Never below half the float: a bid that would take the wallet under it is not made.
    let low = Stock { have: 700_000, target: BTC_FLOAT, committed: 0, floor: BTC_FLOAT / 2 };
    assert!(refill_quote(SATS, 0.0032, None, fees, low, &cfg).is_none());
    // A bot worth less than the float keeps most of itself in XBT all the same.
    let ((xbt_target, _), (btc_target, _)) = targets(5.0 * SATS as f64, 0.0033, &cfg);
    assert_eq!(btc_target, (5.0 * SATS as f64 * 0.0033 * FLOAT_MOST) as u64);
    assert!(xbt_target as f64 > 3.4 * SATS as f64);
}

#[test]
fn a_new_listing_reserves_the_price_finally_chosen_when_it_gives_more() {
    // Review 62 (Kimi, 2026-12-06): two buy slots; the first's refill bid pays more BTC than its
    // ordinary quote, and the second must see all of it as committed.
    use lazswap_bot::price::new_listing_gives;
    let (ordinary, refill) = (300_000u64, 338_000u64);
    assert_eq!(new_listing_gives(ordinary, Some(refill)), refill);
    // The ordinary quote stands, or nothing was chosen (still warming up): the ordinary figure.
    assert_eq!(new_listing_gives(ordinary, Some(ordinary)), ordinary);
    assert_eq!(new_listing_gives(ordinary, None), ordinary);
    assert_eq!(new_listing_gives(ordinary, Some(290_000)), ordinary);
}

#[test]
fn demand_adds_to_the_sell_margin_while_listings_sell_fast_and_fades_when_they_do_not() {
    // Mike, 2026-12-06: "Demand-based sell price".
    use lazswap_bot::price::{demand_markup, DEMAND_MOST, DEMAND_STEP};
    let (now, cap, h) = (1_000_000u64, 12 * SATS, 3600u64);
    // No sales, or none for a day: nothing added; the price is as it was.
    assert_eq!(demand_markup(now, &[], cap), 0.0);
    assert_eq!(demand_markup(now, &[(now - 25 * h, 3 * SATS)], cap), 0.0);
    // One 1 XBT sale just now: half a percent; it fades to nothing over six hours.
    assert_eq!(demand_markup(now, &[(now, SATS)], cap), 0.005);
    assert_eq!(demand_markup(now, &[(now - 3 * h, SATS)], cap), 0.0025);
    assert_eq!(demand_markup(now, &[(now - 6 * h, SATS)], cap), 0.0);
    // A burst (5.5 XBT inside two hours, as on 2026-12-06): about 2%.
    let burst = [(now - 2 * h, 2 * SATS), (now - h, 2 * SATS), (now - h / 2, 3 * SATS / 2)];
    let m = demand_markup(now, &burst, cap);
    assert!((0.0175..=0.0225).contains(&m), "{m}");
    // The day's sales near the cap: the little that is left costs up to 2% more, from half the
    // cap on, even with nothing sold in the last hours.
    assert_eq!(demand_markup(now, &[(now - 10 * h, 6 * SATS)], cap), 0.0);
    assert_eq!(demand_markup(now, &[(now - 10 * h, 9 * SATS)], cap), 0.01);
    assert_eq!(demand_markup(now, &[(now - 10 * h, 12 * SATS)], cap), 0.02);
    // Never more than the most, always a whole step, and a sale dated ahead of the clock counts for nothing.
    let many: Vec<(u64, u64)> = (0..12).map(|i| (now - i * 600, SATS)).collect();
    assert_eq!(demand_markup(now, &many, cap), DEMAND_MOST);
    assert_eq!(demand_markup(now, &[(now + 10, 9 * SATS)], cap), 0.0);
    for age in (0..7 * h).step_by(977) {
        let m = demand_markup(now, &[(now - age, 3 * SATS), (now - age / 2, SATS / 2)], cap);
        assert!(((m / DEMAND_STEP).round() * DEMAND_STEP - m).abs() < 1e-12 && (0.0..=DEMAND_MOST).contains(&m), "{m}");
    }
    // It raises a sell quote and nothing else: the same book, 2% more margin, a dearer listing.
    let cfg = Config::default();
    let dear = Config { spread: cfg.spread + 0.02, absorb_margin: cfg.absorb_margin + 0.02, ..cfg.clone() };
    assert!(dear.spread > cfg.spread && dear.skew == cfg.skew && dear.max_impact == cfg.max_impact);
}

#[test]
fn a_sell_listing_kept_out_by_the_bots_own_bids_alone_is_waited_for() {
    // Mike, 2026-12-06: "Sell listings first on the cap". The day so far: 8 XBT paid; on the board
    // a 0.5 XBT sell listing and buy bids of 0.5, 1 and 2 XBT; the cap is 12.
    use lazswap_bot::price::sell_waits_for_bids;
    let (cap, paid, bids) = (12 * SATS, 8 * SATS, 7 * SATS / 2);
    let others = SATS / 2 + bids;
    // A 1 XBT sell listing does not fit (8 + 4 + 1 > 12); without the bids it would: waited for.
    assert!(sell_waits_for_bids(Side::SellXbt, SATS, paid, others, bids, 0, cap));
    // With it waiting, the 1.5 XBT one fits too (8 + 0.5 + 1 + 1.5 = 11); the 2 XBT one would not
    // fit even with every bid gone: it waits for the day to roll on, and takes no bid off.
    assert!(sell_waits_for_bids(Side::SellXbt, 3 * SATS / 2, paid, others, bids, SATS, cap));
    assert!(!sell_waits_for_bids(Side::SellXbt, 2 * SATS, paid, others, bids, 5 * SATS / 2, cap));
    // No bids on the board: nothing to make room. A buy bid never waits this way.
    assert!(!sell_waits_for_bids(Side::SellXbt, SATS, 11 * SATS + SATS / 2, SATS / 2, 0, 0, cap));
    assert!(!sell_waits_for_bids(Side::BuyXbt, SATS, paid, others, bids, 0, cap));
}
