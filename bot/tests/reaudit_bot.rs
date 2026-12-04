use lazswap_bot::limits::{allowed, Limits, Verdict};
use lazswap_bot::price::{worst_over, Quote, Side, SATS};

fn quote(amount_b: u64) -> Quote {
    Quote {
        side: Side::BuyXbt,
        amount_a: 2 * SATS,
        amount_b,
        refill_btc: amount_b, book_xbt: 0,
        price: amount_b as f64 / (2 * SATS) as f64,
        mid: 0.0028,
    }
}

#[test]
fn after_a_restart_only_five_minutes_of_spoofed_depth_is_needed() {
    let spoofed = quote(550_000);
    let mut history = Vec::new();
    assert!(worst_over(&mut history, 0, &spoofed, 900, 300).is_none());
    for at in [90, 180, 270] {
        assert!(worst_over(&mut history, at, &spoofed, 900, 300).is_none());
    }
    let quoted = worst_over(&mut history, 300, &spoofed, 900, 300).expect("warm-up elapsed");
    assert_eq!(quoted.amount_b, spoofed.amount_b);
}

#[test]
fn six_xbt_does_not_satisfy_the_two_xbt_stock_share_limit() {
    let limits = Limits::default();
    assert!(matches!(allowed(2 * SATS, &[], 6 * SATS, 0, &[], 100, &limits), Verdict::No(_)));
    assert!(matches!(allowed(SATS, &[], 6 * SATS, 0, &[], 100, &limits), Verdict::Ok { .. }));
}

#[test]
fn n2_fix_a_gap_in_the_record_starts_the_window_again() {
    use lazswap_bot::price::{worst_over, Quote, Side};
    let q = |amount_b: u64| Quote { side: Side::BuyXbt, amount_a: 100_000_000, amount_b, refill_btc: 0, book_xbt: 0, price: amount_b as f64 / 1e8, mid: 0.0028 };
    let mut h = Vec::new();
    // Fifteen minutes watched without a gap: a quote, the worst of them.
    for t in (0..=900).step_by(90) {
        let _ = worst_over(&mut h, t, &q(280_000), 900, 900);
    }
    assert_eq!(worst_over(&mut h, 990, &q(281_000), 900, 900).unwrap().amount_b, 280_000);
    // Down for ten minutes: the window starts again, and nothing is quoted until it is full.
    assert!(worst_over(&mut h, 1600, &q(300_000), 900, 900).is_none());
    for t in (1690..2500).step_by(90) {
        assert!(worst_over(&mut h, t, &q(300_000), 900, 900).is_none(), "at {t}");
    }
    assert_eq!(worst_over(&mut h, 2500, &q(300_000), 900, 900).unwrap().amount_b, 300_000);
}
