//! Review 10b (B10-1): a sale or take still in flight is part of the position the refill cap and
//! the loss pause see, from the moment its coins leave the wallet.
use bitcoin::hashes::Hash;
use bitcoin::{absolute::LockTime, transaction::Version, Amount, ScriptBuf, Transaction, TxOut};
use lazswap_bot::buyer::{deals, Phase as BP, Purchase};
use lazswap_bot::price::{Level, SATS};
use lazswap_bot::rebalance::{open_loss, undo, Cfg};
use lazswap_bot::seller::{Phase, Record};
use lazswap_taker::protocol2::{Seller, Taker, Terms};
use lazswap_taker::sign::Chain as Coin;
use serde_json::json;

const MID: f64 = 0.0028;
const X: u64 = SATS;

fn spk() -> ScriptBuf { ScriptBuf::new_p2wpkh(&bitcoin::WPubkeyHash::all_zeros()) }
fn tx() -> Transaction { Transaction { version: Version::TWO, lock_time: LockTime::ZERO, input: vec![], output: vec![TxOut { value: Amount::from_sat(1), script_pubkey: spk() }] } }

/// A listing of 1.5 XBT sold at +8%, in a given phase, with or without its lock.
fn listing(phase: Phase, locked: bool) -> Record {
    let terms = Terms { chain_a: Coin::Btc, chain_b: Coin::Xbt, amount_a: (1.5 * X as f64 * MID * 1.08) as u64, amount_b: 3 * X / 2, fee_rate_a: 4000, fee_rate_b: 2000, service_fee: None };
    let seller = Seller::new(terms.clone(), [7; 32], spk(), spk()).unwrap();
    let mut r: Record = serde_json::from_value(json!({"id": "aa", "created": 1, "updated": 1, "token": "t", "terms": terms, "seller": seller, "listing": seller.listing().unwrap(),
        "deposit_key": "07".repeat(32), "deposit_address": "x", "deposit_sats": 1, "funded": true, "phase": phase, "note": "", "locked_at": 1_000})).unwrap();
    if locked { r.lock_b_tx = Some(tx()); }
    r
}

/// A take of 1.5 XBT, bought at -8%, in a given phase.
fn take(phase: BP) -> Purchase {
    let terms = Terms { chain_a: Coin::Btc, chain_b: Coin::Xbt, amount_a: (1.5 * X as f64 * MID * 0.92) as u64, amount_b: 3 * X / 2, fee_rate_a: 4000, fee_rate_b: 2000, service_fee: None };
    let seller = Seller::new(terms.clone(), [8; 32], spk(), spk()).unwrap();
    let taker = Taker::with_lock(terms.clone(), [9; 32], [10; 32], seller.listing().unwrap(), spk(), spk(), 1_796_000_000, 24 * 3600).unwrap();
    let pay = Transaction { output: vec![TxOut { value: Amount::from_sat(terms.amount_a), script_pubkey: taker.lock_a().unwrap().0.to_p2wsh() }], ..tx() };
    let (take, refund_tx) = taker.take(&pay).unwrap();
    serde_json::from_value(json!({"id": "bb", "created": 2_000, "token": "t", "terms": terms, "taker": taker, "seller": spk(), "pay_tx": pay, "pay_vout": 0, "pay_fee": 300,
        "take": take, "refund_tx": refund_tx, "reserved_until": 0, "phase": phase, "note": "", "lost_votes": 0, "refund_left": false, "cancel_tx": null, "lock_b": null,
        "claims": [], "claim_first": null, "claimed": null})).unwrap()
}

#[test]
fn a_locked_sale_is_part_of_the_position_before_it_is_paid_out() {
    let cfg = Cfg::default();
    let moved = MID * 1.20;
    let asks = vec![Level { price: moved * 1.001, qty: 10 * X }];
    for phase in [Phase::Locking, Phase::Locked, Phase::Done] {
        let (d, back) = deals(&[listing(phase, true)], &[]);
        assert_eq!(d.len(), 1, "{phase:?}");
        assert_eq!(back, (0, 0));
        let sold: Vec<(u64, u64)> = d.iter().filter(|x| x.1).map(|x| (x.2, x.3)).collect();
        // The book has moved 20% past the sale: no batch, and the gap counts now.
        assert_eq!(undo(moved, &sold, 3 * X / 2, &asks, true, 0.01, 0.06, &cfg).1, 0, "{phase:?}");
        assert!(open_loss(&sold, 3 * X / 2, true, moved) > X / 10, "{phase:?}");
    }
    // Not yet locked, or come back: not a position.
    for (phase, locked) in [(Phase::Listed, false), (Phase::Taken, false), (Phase::Refunded, true), (Phase::Expired, true), (Phase::Cancelled, false)] {
        assert!(deals(&[listing(phase, locked)], &[]).0.is_empty(), "{phase:?}");
    }
}

#[test]
fn a_take_is_part_of_the_position_from_its_payment_and_coming_back_counts_as_home() {
    for phase in [BP::Pay, BP::Paid, BP::Taken, BP::Claiming] {
        let (d, back) = deals(&[], &[take(phase)]);
        assert_eq!(d.len(), 1, "{phase:?}");
        // What will arrive: the amount less the claim's fee at the guard rung (3x), and the BTC
        // paid with its mining fee (review 15).
        let p = take(phase);
        let claim = (p.terms.fee_rate_b * 3 * 200).div_ceil(1000);
        assert_eq!((d[0].1, d[0].2, d[0].3), (false, 3 * X / 2 - claim, p.terms.amount_a + p.pay_fee), "bought XBT");
        assert_eq!(back, (0, 0));
        // Bought at -8%, the market down 20%: the gap counts while the payment is still out.
        let bought: Vec<(u64, u64)> = d.iter().map(|x| (x.2, x.3)).collect();
        assert!(open_loss(&bought, 3 * X / 2, false, MID * 0.80) > X / 10, "{phase:?}");
    }
    for phase in [BP::Cancelling, BP::Lost] {
        let p = take(phase);
        let (d, back) = deals(&[], std::slice::from_ref(&p));
        assert!(d.is_empty(), "{phase:?}: coming back is not a position");
        assert_eq!(back, (0, p.terms.amount_a), "{phase:?}: the BTC on its way back counts as at home");
    }
    assert!(deals(&[], &[take(BP::Refunded)]).0.is_empty());
    assert!(deals(&[], &[take(BP::Done)]).0.is_empty(), "paid out but never collected: a ledger loss, not a position");
    // Ended as lost with nothing received (review 57): a ledger loss too, never a sale for nothing.
    let mut lost = take(BP::Done);
    lost.got = Some(0);
    let (d, back) = deals(&[], std::slice::from_ref(&lost));
    assert!(d.is_empty() && back == (0, 0), "{d:?} {back:?}");
}

// ---- Review 14, R14-1: everything owed out of a wallet, while its coins are still there.

fn outpoint(n: u8) -> (bitcoin::Txid, u32) {
    (bitcoin::Txid::from_raw_hash(Hash::from_byte_array([n; 32])), 0)
}

#[test]
fn a_listing_owes_its_amount_and_lock_fee_until_its_coins_leave() {
    use lazswap_bot::buyer::{listing_owes, owed, Coins};
    let mut r = listing(Phase::Listed, false);
    r.alloc = vec![outpoint(1)];
    let want = r.terms.amount_b + (r.terms.fee_rate_b * 357).div_ceil(1000);
    let here: Coins = [outpoint(1)].into_iter().collect();
    let gone: Coins = Coins::default();
    assert_eq!(listing_owes(&r, &here), want, "listed, its coin still in the wallet");
    assert_eq!(listing_owes(&r, &gone), 0, "its coin has left: the wallet total already shows it");
    for phase in [Phase::Taken, Phase::Locking] {
        r.phase = phase;
        assert_eq!(listing_owes(&r, &here), want, "{phase:?}");
    }
    for phase in [Phase::Locked, Phase::Done, Phase::Refunded, Phase::Expired, Phase::Cancelled] {
        r.phase = phase;
        assert_eq!(listing_owes(&r, &here), 0, "{phase:?}");
    }
    // Totals by coin: an XBT listing, a pending one, and a take paying BTC that has not left.
    r.phase = Phase::Listed;
    let p = take(BP::Pay);
    let mut there = here.clone();
    there.extend(p.pay_tx.input.iter().map(|i| (i.previous_output.txid, i.previous_output.vout)));
    let (xbt, btc) = owed(std::slice::from_ref(&r), std::slice::from_ref(&r), std::slice::from_ref(&p), None, &there);
    assert_eq!(xbt, 2 * want, "the live listing and the pending one");
    // A payment with no inputs here (the test transaction has none) is not counted as still here.
    assert_eq!(btc, if p.pay_tx.input.is_empty() { 0 } else { p.terms.amount_a + p.pay_fee });
    // A deposit whose coins are still in the wallet counts; one that has left does not.
    let dep = Transaction { input: vec![bitcoin::TxIn { previous_output: bitcoin::OutPoint { txid: outpoint(9).0, vout: 0 }, ..Default::default() }], ..tx() };
    let with: Coins = [outpoint(9)].into_iter().collect();
    assert_eq!(owed(&[], &[], &[], Some((&dep, Coin::Btc, 777)), &with), (0, 777));
    assert_eq!(owed(&[], &[], &[], Some((&dep, Coin::Btc, 777)), &Coins::default()), (0, 0));
}

#[test]
fn own_deals_are_counted_net_of_their_mining_fees() {
    // XBT sold: what left, with the lock's fee. The position is a little larger, so its refill
    // price is a little stricter.
    let r = listing(Phase::Locked, true);
    let (d, _) = deals(std::slice::from_ref(&r), &[]);
    assert_eq!(d[0].2, r.terms.amount_b + (r.terms.fee_rate_b * 357).div_ceil(1000));
}

// ---- Review 15: reviewer A's counterexample, and a deposit on Hold.

#[test]
fn reviewer_as_sale_is_refilled_within_what_it_really_brought_in() {
    use lazswap_bot::price::{refill_keep, Asset, Assets, Fees};
    // Sell 1 XBT at mid 0.003, XBT fee 2,000 and BTC fee 15,000 sat/kvB: quoted 315,123 BTC
    // sats; the ordinary payout leaves 312,123.
    let mid = 0.003;
    let mut r = listing(Phase::Locked, true);
    r.terms.amount_b = X;
    r.terms.amount_a = 315_123;
    r.terms.fee_rate_a = 15_000;
    r.terms.fee_rate_b = 2_000;
    let net_proceeds = 315_123 - (15_000 * 200u64).div_ceil(1000);
    let (d, _) = deals(std::slice::from_ref(&r), &[]);
    let (x, b) = (d[0].2 as f64, d[0].3 as f64);
    let asset = |fee: &str| Asset { withdraw_fee: fee.into(), deposit_active: true, withdrawal_active: true };
    let assets = Assets { btc: asset("0.00005"), xbt: asset("0.0054") };
    let fees = Fees { btc: 15_000, xbt: 2_000 };
    let cfg = Cfg::default();
    let keep = refill_keep(true, mid, cfg.min_batch, cfg.trade_fee, &assets, fees, 0.0025).unwrap();
    // The refill at undo's cap, with the trade fee, the BTC deposit's fee and the XBT withdrawal.
    let cap = b / x * (1.0 - keep);
    let cost = x * cap * (1.0 + cfg.trade_fee) + (15_000.0 * 357.0 / 1000.0) + 540_000.0 * mid;
    assert!(cost <= net_proceeds as f64, "refill {cost} > net proceeds {net_proceeds}");
}

#[test]
fn a_deposit_on_hold_still_counts_as_owed() {
    use lazswap_bot::rebalance::State;
    let s: State = serde_json::from_value(json!({"Hold": {"why": "x", "at": 1, "was": {"Depositing": {"b": {"id": "a", "dir": "XbtToBtc", "sats": 100, "xbt_value": 100, "mid": 0.003, "limit": 0.003, "fee": 7, "base": {"xbt": 0, "btc": 0, "xbt_held": 0, "btc_held": 0}, "started": 1}, "tx": tx()}}}})).unwrap();
    let (_, c, n) = s.deposit().expect("held deposit");
    assert_eq!((c, n), (Coin::Xbt, 107));
    assert!(State::Idle.deposit().is_none());
}

#[test]
fn every_listing_that_is_not_over_reserves_its_refill_on_the_book_at_its_saved_fee() {
    use lazswap_bot::buyer::book_reserve;
    let w = 540_000;
    let mut r = listing(Phase::Listed, false);
    r.terms.fee_rate_b = 9_000; // the saved rate, not today's
    let want = r.terms.amount_b + (9_000 * 357u64).div_ceil(1000) + w;
    for phase in [Phase::Listed, Phase::Taken, Phase::Locking, Phase::Locked] {
        r.phase = phase;
        assert_eq!(book_reserve(&r, w), (true, want), "{phase:?}: a sale needs asks");
    }
    for phase in [Phase::Done, Phase::Refunded, Phase::Expired, Phase::Cancelled] {
        r.phase = phase;
        assert_eq!(book_reserve(&r, w).1, 0, "{phase:?}");
    }
    // A purchase of XBT needs bids for the XBT it receives.
    let mut b = listing(Phase::Listed, false);
    b.terms.chain_a = Coin::Xbt;
    b.terms.chain_b = Coin::Btc;
    b.terms.amount_a = X;
    assert_eq!(book_reserve(&b, w), (false, X));
}

#[test]
fn a_take_saved_before_the_rebalance_mark_counts_as_an_ordinary_take() {
    // Older records have no `rebalance`: they count toward the day's volume, as they did.
    let p = take(BP::Taken);
    assert!(!p.rebalance);
    let mut v = serde_json::to_value(&p).unwrap();
    v["rebalance"] = serde_json::json!(true);
    let marked: Purchase = serde_json::from_value(v).unwrap();
    assert!(marked.rebalance);
}
