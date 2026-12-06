use bitcoin::Txid;
use lazswap_bot::price::*;
use lazswap_bot::seller::{pick, MAX_INPUTS};

const NOW: u64 = 1_796_224_469;
const FEES: Fees = Fees { btc: 4000, xbt: 2000 };

fn raw(bids: &[(f64, f64)], asks: &[(f64, f64)]) -> RawBook {
    let levels = |rows: &[(f64, f64)]| rows.iter().map(|(price, quantity)| RawLevel { price: price.to_string(), quantity: quantity.to_string() }).collect();
    RawBook { timestamp: NOW * 1000, bids: levels(bids), asks: levels(asks) }
}

fn assets() -> Assets {
    let asset = |fee: &str| Asset { withdraw_fee: fee.into(), deposit_active: true, withdrawal_active: true };
    Assets { btc: asset("0.00005"), xbt: asset("0.0054") }
}

fn book(bids: &[(f64, f64)]) -> Book {
    let market = Market { is_active: true, ..Default::default() };
    read_book(&raw(bids, &[(0.00280032, 10.0)]), &market, NOW, &Config::default()).unwrap()
}

#[test]
fn spoofed_full_size_bids_make_the_bot_overpay_and_the_unhedged_refill_loses() {
    // Depth and prices are from the public XBT/BTC snapshot at NOW, shortened after the levels
    // needed by this two-XBT quote. The attacker's two-XBT bid need never execute.
    let honest = book(&[
        (0.00278774, 0.0953),
        (0.00278577, 0.0009),
        (0.00278183, 0.0745),
        (0.00278117, 0.001),
        (0.00278010, 0.1281),
        (0.00277418, 0.001),
        (0.00276671, 0.001),
        (0.00276133, 0.0009),
        (0.00276000, 0.3218),
        (0.00275434, 0.001),
        (0.00274387, 0.001),
        (0.00274049, 1.4718),
    ]);
    let mut rows = vec![(0.00279900, 2.0)];
    rows.extend(honest.bids.iter().map(|l| (l.price, l.qty as f64 / SATS as f64)));
    let spoofed = book(&rows);
    let cfg = Config::default();
    let stock = Stock { have: 20 * SATS, target: 10 * SATS, committed: 0, floor: 0 };
    let before = quote(Side::BuyXbt, 2 * SATS, &honest, &assets(), FEES, stock, &cfg).unwrap();
    let after = quote(Side::BuyXbt, 2 * SATS, &spoofed, &assets(), FEES, stock, &cfg).unwrap();
    let own_fees = (FEES.btc * 350).div_ceil(1000);

    println!("honest quote: {} sats BTC; spoofed quote: {} sats BTC", before.amount_b, after.amount_b);
    println!("after cancelling the spoof, honest-book proceeds: {} sats BTC; BTC given plus deposit/lock fees: {}", before.refill_btc, after.amount_b + own_fees);
    assert!(after.amount_b > before.amount_b);
    assert!(after.amount_b + own_fees > before.refill_btc);
}

#[test]
fn wallet_coin_selection_uses_twenty_inputs_even_for_a_small_payment() {
    let coins: Vec<_> = (1..=21)
        .map(|n| lazswap_bot::chain::Utxo {
            txid: Txid::from_raw_hash(bitcoin::hashes::Hash::from_byte_array([n; 32])),
            vout: 0,
            value: 100_000 + n as u64,
            confirmed: true,
        })
        .collect();
    assert_eq!(pick(&coins, u64::MAX, MAX_INPUTS).len(), 20);
}

// ---- the fixes (2026-12-02)

#[test]
fn h2_fix_a_spoof_that_is_not_kept_up_for_the_whole_window_never_reaches_a_listing() {
    let honest = book(&[(0.00278774, 0.0953), (0.00278010, 0.1281), (0.00276000, 0.3218), (0.00274049, 1.4718), (0.00272000, 4.0)]);
    let mut rows = vec![(0.00279900, 2.0)];
    rows.extend(honest.bids.iter().map(|l| (l.price, l.qty as f64 / SATS as f64)));
    let spoofed = book(&rows);
    let cfg = Config::default();
    let stock = Stock { have: 20 * SATS, target: 10 * SATS, committed: 0, floor: 0 };
    let q = |b: &Book| quote(Side::BuyXbt, 2 * SATS, b, &assets(), FEES, stock, &cfg).unwrap();
    let (h, s) = (q(&honest), q(&spoofed));
    assert!(s.amount_b > h.amount_b);
    let mut hist = Vec::new();
    // Warming up: nothing to list until five minutes of prices have been seen.
    assert!(worst_over(&mut hist, 0, &h, 900, 300).is_none());
    for t in (90..=810).step_by(90) {
        // The spoof sits there from minute 5 to minute 13.5: still the honest price is listed.
        let fresh = if t >= 300 { &s } else { &h };
        if let Some(w) = worst_over(&mut hist, t, fresh, 900, 300) {
            assert_eq!(w.amount_b, h.amount_b, "at {t} s");
        }
    }
    // Only a spoof kept up (and open to fills) for the whole fifteen minutes, and the round before
    // them, shows.
    let mut last = None;
    for t in (900..=1350).step_by(90) {
        last = worst_over(&mut hist, t, &s, 900, 300);
    }
    assert_eq!(last.unwrap().amount_b, s.amount_b);
}

#[test]
fn m4_fix_a_small_payment_takes_only_the_coins_it_needs() {
    let coins: Vec<_> = (1..=21)
        .map(|n| lazswap_bot::chain::Utxo { txid: Txid::from_raw_hash(bitcoin::hashes::Hash::from_byte_array([n; 32])), vout: 0, value: 100_000 + n as u64, confirmed: true })
        .collect();
    // What swapbot's pay() asks for: the amount, a few inputs' fee and the dust margin.
    let rate = 4000;
    assert_eq!(pick(&coins, 150_000 + rate * 400 / 1000 + 1000, MAX_INPUTS).len(), 2);
}

#[test]
fn rounds_off_the_minute_still_finish_warming_up() {
    // Launch, 2026-12-03: rounds came every 93 s and the 15-minute warm-up never ended.
    let honest = book(&[(0.00278774, 0.0953), (0.00278010, 0.1281), (0.00276000, 0.3218), (0.00274049, 1.4718), (0.00272000, 4.0)]);
    let stock = Stock { have: 20 * SATS, target: 10 * SATS, committed: 0, floor: 0 };
    let h = quote(Side::BuyXbt, 2 * SATS, &honest, &assets(), FEES, stock, &Config::default()).unwrap();
    let mut hist = Vec::new();
    let mut first = None;
    for i in 0..40u64 {
        let t = 1_000 + i * 93;
        if worst_over(&mut hist, t, &h, 900, 900).is_some() && first.is_none() {
            first = Some(t - 1_000);
        }
        assert!(hist.len() <= 12, "history stays one sample past the window: {}", hist.len());
    }
    let first = first.expect("never listed");
    assert!((900..=900 + 93).contains(&first), "listed after {first} s");
}
