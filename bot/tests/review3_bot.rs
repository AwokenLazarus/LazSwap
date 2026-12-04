use lazswap_bot::limits::{allowed, Limits, Trade, Verdict};
use lazswap_bot::price::{worst_over, Quote, Side, SATS};

fn quote(at_amount: u64) -> Quote {
    Quote { side: Side::BuyXbt, amount_a: SATS, amount_b: at_amount, refill_btc: at_amount, book_xbt: 0, price: at_amount as f64 / SATS as f64, mid: 0.0028 }
}

#[test]
fn full_window_equal_time_and_backward_clock_edges_fail_closed() {
    let q = quote(280_000);
    let mut h = Vec::new();
    for _ in 0..5 {
        assert!(worst_over(&mut h, 0, &q, 900, 900).is_none());
    }
    for at in (90..900).step_by(90) {
        assert!(worst_over(&mut h, at, &q, 900, 900).is_none());
    }
    assert!(worst_over(&mut h, 900, &q, 900, 900).is_some());
    assert!(worst_over(&mut h, 450, &q, 900, 900).is_none());
}

#[test]
fn expired_samples_and_a_gap_over_five_minutes_both_delay_quoting() {
    let q = quote(280_000);
    let mut h = Vec::new();
    for at in (0..=900).step_by(90) {
        let _ = worst_over(&mut h, at, &q, 900, 900);
    }
    // Exactly five minutes does not force a reset, and the sample just before the window (270)
    // still covers its start: watched without a break from 270 to 1200 (launch fix,
    // 2026-12-03). A later >5-minute gap resets it.
    assert!(worst_over(&mut h, 1200, &q, 900, 900).is_some());
    assert!(worst_over(&mut h, 1260, &q, 900, 900).is_some());
    assert!(worst_over(&mut h, 1600, &q, 900, 900).is_none());
}

#[test]
fn loss_pause_trips_at_exactly_half_an_xbt_of_net_loss() {
    let limits = Limits::default();
    let loss = |sats| Trade { time: 10, xbt: SATS, pnl_xbt: sats };
    assert!(matches!(allowed(0, &[loss(-49_999_999)], u64::MAX, 0, &[], 100, &limits), Verdict::Ok { .. }));
    assert!(matches!(allowed(0, &[loss(-50_000_000)], u64::MAX, 0, &[], 100, &limits), Verdict::Pause(_)));
    let netted = loss(20_000_000).pnl_xbt - 70_000_000;
    assert!(matches!(allowed(0, &[loss(netted)], u64::MAX, 0, &[], 100, &limits), Verdict::Pause(_)));
}

#[test]
fn pilot_largest_slot_fits_five_xbt_but_not_less() {
    let limits = Limits::default();
    let size = SATS + SATS / 2;
    assert!(matches!(allowed(size, &[], 5 * SATS, 0, &[], 100, &limits), Verdict::Ok { .. }));
    assert!(matches!(allowed(size, &[], 5 * SATS - 1, 0, &[], 100, &limits), Verdict::No(_)));
}
