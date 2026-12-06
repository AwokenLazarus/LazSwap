//! The scoreboard (Mike, 2026-12-06): what the bot holds in XBT, against what was put in.
use lazswap_bot::price::SATS;
use lazswap_bot::report::{stack, text, Inputs, Row, Trade};

const NOW: u64 = 1_796_540_000;
const H: u64 = 3600;

fn inputs() -> Inputs {
    Inputs {
        now: NOW,
        mid: 0.0031,
        wallet: (14 * SATS + SATS / 2, 3_100_000),
        float: (0, 1_240_000),
        due: (0, 310_000),
        batch: SATS,
        baseline: Some((29 * SATS + SATS / 2, 0)),
        ledger: vec![(NOW - 2 * H, Row::Swap, 6_000_000), (NOW - 3 * H, Row::Take, 2_000_000), (NOW - 4 * H, Row::Exchange, -3_000_000), (NOW - 5 * H, Row::Fee, -100_000), (NOW - 40 * H, Row::Swap, 10_000_000), (NOW - 50 * H, Row::Exchange, -8_000_000)],
        sold: vec![Trade { time: NOW - 2 * H, xbt: SATS, price: 0.0033, mid: 0.0031 }, Trade { time: NOW - 3 * H, xbt: 3 * SATS, price: 0.003255, mid: 0.0031 }, Trade { time: NOW - 30 * H, xbt: 2 * SATS, price: 0.0040, mid: 0.0031 }],
        bought: vec![],
        batches: vec![(NOW - 4 * H, 3 * SATS), (NOW - 50 * H, 3 * SATS)],
    }
}

#[test]
fn everything_held_is_counted_once_in_xbt_at_todays_price() {
    let i = inputs();
    let (xbt, btc) = stack(&i);
    // XBT: the wallet and the batch away. BTC: the wallet, the float and what a locked sale is to
    // bring, 0.0465 BTC in all, which is 15 XBT at 0.0031.
    assert_eq!(xbt, 15.5 * SATS as f64);
    assert!((btc - 15.0 * SATS as f64).abs() < 1.0, "{btc}");
    let t = text(&i);
    assert!(t.contains("TOTAL             30.5000 XBT at today's price (49% of it held as SPM)"), "{t}");
    assert!(t.contains("put in            29.5000 XBT"), "{t}");
    assert!(t.contains("CHANGE            +1.0000 XBT (+3.39%)"), "{t}");
    assert!(t.contains("on NonKYC         0.0000 XBT and 0.01240 SPM (= 4.0000 XBT)"), "{t}");
    assert!(t.contains("in a batch on NonKYC, about 1.0000 XBT"), "{t}");
}

#[test]
fn the_day_and_the_whole_record_are_summed_by_kind() {
    let t = text(&inputs());
    // Two sales in the day, 4 XBT: 6.45% and 5% over the exchange's price, 5.4% by size.
    assert!(t.contains("sold     2 swaps, 4.0000 XBT, on average 5.4% over the exchange's price"), "{t}");
    assert!(t.contains("bought   none"), "{t}");
    assert!(t.contains("NonKYC   1 batch, 3.0000 XBT bought or sold there, cost 0.0300 XBT"), "{t}");
    assert!(t.contains("result   +0.0490 XBT (swaps +0.0600, takes +0.0200, NonKYC -0.0300, mining fees -0.0010)"), "{t}");
    assert!(t.contains("SINCE THE START: result +0.0690 XBT (swaps +0.1600, takes +0.0200, NonKYC -0.1100, mining fees -0.0010)"), "{t}");
}

#[test]
fn a_loss_no_baseline_and_no_price_are_said_plainly() {
    // The price has risen: the BTC is worth less XBT, and the stack is under what was put in.
    let up = Inputs { mid: 0.0040, ..inputs() };
    let t = text(&up);
    assert!(t.contains("CHANGE            -2.3750 XBT (-8.05%)"), "{t}");
    // A baseline with BTC in it is counted at today's price too.
    let both = Inputs { baseline: Some((20 * SATS, 3_100_000)), ..inputs() };
    assert!(text(&both).contains("put in            30.0000 XBT (20.0000 XBT and 0.03100 SPM, at today's price)"), "{}", text(&both));
    let none = Inputs { baseline: None, ..inputs() };
    assert!(text(&none).contains("what was put in is not recorded") && !text(&none).contains("CHANGE"));
    let blind = Inputs { mid: 0.0, ..inputs() };
    assert!(text(&blind).contains("No price") && !text(&blind).contains("TOTAL"));
    assert_eq!(stack(&blind).1, 0.0);
}
