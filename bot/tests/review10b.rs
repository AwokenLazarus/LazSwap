//! Review 10b (B10-1): a sale or take still in flight is part of the position the refill cap and
//! the loss pause see, from the moment its coins leave the wallet.
use bitcoin::hashes::Hash;
use bitcoin::{absolute::LockTime, transaction::Version, Amount, ScriptBuf, Transaction, TxOut};
use lazswap_bot::buyer::{deals, demand_sales, unlocked, Phase as BP, Purchase};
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

#[test]
fn a_deal_is_hedged_from_the_moment_it_is_locked_both_ways_and_not_before() {
    // Mike, 2026-12-06: "Hedge at lock". What `deals` counts and the hedge still leaves alone:
    // a sale whose lock is signed but not yet seen, a purchase the seller has not locked for.
    let sale = 3 * X / 2 + 2000 * lazswap_bot::price::VB_LOCK / 1000;
    assert_eq!(unlocked(&[listing(Phase::Locking, true)], &[]), (sale, 0));
    for phase in [Phase::Locked, Phase::Done, Phase::Refunded, Phase::Lost] {
        assert_eq!(unlocked(&[listing(phase, true)], &[]), (0, 0), "{phase:?}: locked, or over");
    }
    assert_eq!(unlocked(&[listing(Phase::Listed, false), listing(Phase::Taken, false)], &[]), (0, 0), "no lock yet: not a deal at all");
    for phase in [BP::Pay, BP::Paid, BP::Taken] {
        assert_eq!(unlocked(&[], &[take(phase)]), (0, 3 * X / 2), "{phase:?}");
    }
    for phase in [BP::Claiming, BP::Done, BP::Refunded, BP::Cancelling, BP::Lost] {
        assert_eq!(unlocked(&[], &[take(phase)]), (0, 0), "{phase:?}");
    }
    // Never less than `deals` counts for them: the hedge sees none of a deal that is not locked.
    let (d, _) = deals(&[listing(Phase::Locking, true)], &[take(BP::Paid)]);
    let (sold, bought): (u64, u64) = (d.iter().filter(|x| x.1).map(|x| x.2).sum(), d.iter().filter(|x| !x.1).map(|x| x.2).sum());
    let (us, ub) = unlocked(&[listing(Phase::Locking, true)], &[take(BP::Paid)]);
    assert!(us >= sold && ub >= bought, "{us} {sold} {ub} {bought}");
}

#[test]
fn a_sale_tells_of_demand_from_its_lock_through_the_reading_of_its_payment_and_not_once_it_failed() {
    // Review 68 (Kimi): counted by `paid_at`, which is consumed when the payment is read, a sale
    // added to the price for a round or two and then not at all.
    use lazswap_bot::price::demand_markup;
    let cap = 12 * X;
    let mut r = listing(Phase::Locked, true);
    r.paid_at = Some(900);
    assert_eq!(demand_sales(std::slice::from_ref(&r), &[]), vec![(1_000, 3 * X / 2)]);
    // The payment is read: `paid_at` is gone, the sale is not.
    assert!(r.record_payment(bitcoin::Txid::all_zeros(), 950));
    assert!(r.paid_at.is_none());
    let sales = demand_sales(std::slice::from_ref(&r), &[]);
    assert_eq!(sales, vec![(1_000, 3 * X / 2)]);
    // 1.5 XBT sold: 0.75% at once, a step less with each hour and a half, nothing after six hours.
    assert_eq!(demand_markup(1_000, &sales, cap), 0.0075);
    assert_eq!(demand_markup(1_000 + 3 * 3600, &sales, cap), 0.0025);
    assert_eq!(demand_markup(1_000 + 6 * 3600, &sales, cap), 0.0);
    // Done, it still counts (the six hours run from its lock).
    assert_eq!(demand_sales(&[listing(Phase::Done, true)], &[]).len(), 1);
    // The buyer never collected, or the lock was voided: out, from then on.
    for phase in [Phase::Refunded, Phase::Expired, Phase::Cancelled, Phase::Lost] {
        assert!(demand_sales(&[listing(phase, true)], &[]).is_empty(), "{phase:?}");
    }
    // A payment that never led to a lock (the listing went back on the board) was never in.
    let mut back = listing(Phase::Listed, false);
    back.paid_at = Some(900);
    back.back_on_board();
    assert_eq!(back.payment_times(), vec![900], "it still counts toward the day's volume");
    assert!(demand_sales(std::slice::from_ref(&back), &[]).is_empty());
    // A purchase of XBT by the bot is no sale.
    for phase in [BP::Paid, BP::Claiming, BP::Done] {
        assert!(demand_sales(&[], &[take(phase)]).is_empty(), "{phase:?}");
    }
}

// Review 69 (Kimi): the scoreboard counted coins twice between their arrival in the wallet and
// the swap's last confirmation: once in the wallet's balance and once as still due.
#[test]
fn coins_already_in_the_wallet_are_not_also_counted_as_due_from_their_swap() {
    use bitcoin::{OutPoint, ScriptBuf, Sequence, TxIn, Witness};
    use lazswap_bot::report::{batch_left, due, expected};
    let nowhere = |_: bool, _: &str| false;
    let gone = |_: bool, _: &str, _: u32| false;
    let at = |xbt: bool, t: &Transaction| { let id = t.compute_txid().to_string(); move |c: bool, x: &str| c == xbt && x == id };
    let numbered = |n: u32| Transaction { lock_time: LockTime::from_consensus(n), ..tx() };
    // A locked sale is to bring its price in BTC, and nothing of it has been seen.
    let mut sale = listing(Phase::Locked, true);
    let price = (0, sale.terms.amount_a);
    assert_eq!(due(&expected(std::slice::from_ref(&sale), &[]), nowhere, gone), price);
    // Its payout is sent and shows in the BTC wallet, blocks short of the end: not due any more.
    let payout = numbered(5);
    sale.payout_txid = Some(payout.compute_txid());
    let e = expected(std::slice::from_ref(&sale), &[]);
    assert_eq!(e[0].by, vec![(false, payout.compute_txid().to_string())]);
    assert_eq!(due(&e, at(false, &payout), gone), (0, 0));
    // The same transaction id on the XBT chain says nothing, and one not seen leaves it due.
    assert_eq!(due(&e, at(true, &payout), gone), price);
    assert_eq!(due(&e, nowhere, gone), price);
    // The buyer never collects: the sale's own XBT comes back by its refund, on the XBT chain.
    // Once that shows in the XBT wallet the price is not coming, and is not counted on top.
    let mut unpaid = listing(Phase::Locked, true);
    let refund = numbered(6);
    unpaid.refund_tx = Some(refund.clone());
    let e = expected(std::slice::from_ref(&unpaid), &[]);
    assert_eq!(due(&e, nowhere, gone), price);
    assert_eq!(due(&e, at(true, &refund), gone), (0, 0));
    assert_eq!(due(&e, at(false, &refund), gone), price, "a refund is looked for on its own chain");
    // A lock signed and not yet out of the wallet: the wallet still shows the coin it spends,
    // so the XBT is counted there and the price is not added to it.
    let coin = OutPoint { txid: numbered(9).compute_txid(), vout: 3 };
    let mut signed = listing(Phase::Locking, false);
    signed.lock_b_tx = Some(Transaction { input: vec![TxIn { previous_output: coin, script_sig: ScriptBuf::new(), sequence: Sequence::MAX, witness: Witness::new() }], ..tx() });
    let e = expected(std::slice::from_ref(&signed), &[]);
    assert_eq!(e[0].spends, vec![(true, coin.txid.to_string(), 3)]);
    let shown = |xbt: bool, t: &str, v: u32| xbt && t == coin.txid.to_string() && v == 3;
    assert_eq!(due(&e, nowhere, shown), (0, 0));
    assert_eq!(due(&e, nowhere, |xbt: bool, t: &str, v: u32| !xbt && t == coin.txid.to_string() && v == 3), price, "the same coin on the other chain is another coin");
    assert_eq!(due(&e, nowhere, gone), price);
    // A sale that has ended is in the wallet or nowhere: never due.
    sale.phase = Phase::Done;
    assert!(expected(std::slice::from_ref(&sale), &[]).is_empty());

    // A purchase collects its XBT: due until a claim of its is in the XBT wallet.
    let mut p = take(BP::Claiming);
    let xbt = (p.terms.amount_b, 0);
    assert_eq!(due(&expected(&[], std::slice::from_ref(&p)), nowhere, gone), xbt);
    let claim = numbered(7);
    p.claims.push(claim.clone());
    let e = expected(&[], std::slice::from_ref(&p));
    assert_eq!(due(&e, at(true, &claim), gone), (0, 0));
    assert_eq!(due(&e, nowhere, gone), xbt);
    // One still waiting for its seller (not yet Cancelling) whose payment has already come
    // back to the BTC wallet: the XBT is not coming, and is not counted on top of the BTC.
    for phase in [BP::Pay, BP::Paid, BP::Taken] {
        let w = take(phase);
        let e = expected(&[], std::slice::from_ref(&w));
        assert_eq!(due(&e, nowhere, gone), xbt, "{phase:?}");
        assert_eq!(due(&e, at(false, &w.refund_tx), gone), (0, 0), "{phase:?}");
        assert_eq!(due(&e, at(true, &w.refund_tx), gone), xbt, "{phase:?}");
        let mut cancelled = take(phase);
        cancelled.cancel_tx = Some(claim.clone());
        assert_eq!(due(&expected(&[], std::slice::from_ref(&cancelled)), at(false, &claim), gone), (0, 0), "{phase:?}");
    }
    // One being cancelled gets its payment back: due in BTC until the return is in the wallet.
    let mut c = take(BP::Cancelling);
    assert_eq!(due(&expected(&[], std::slice::from_ref(&c)), nowhere, gone), (0, c.terms.amount_a));
    c.returned = Some(claim.clone());
    assert_eq!(due(&expected(&[], std::slice::from_ref(&c)), at(false, &claim), gone), (0, 0));
    // A payment saved and not yet out of the BTC wallet: nothing is due on top of the wallet.
    let mut unsent = take(BP::Pay);
    unsent.pay_tx.input = vec![TxIn { previous_output: coin, script_sig: ScriptBuf::new(), sequence: Sequence::MAX, witness: Witness::new() }];
    let e = expected(&[], std::slice::from_ref(&unsent));
    assert_eq!(due(&e, nowhere, |xbt: bool, t: &str, v: u32| !xbt && t == coin.txid.to_string() && v == 3), (0, 0));
    assert_eq!(due(&e, nowhere, gone), xbt);

    // A batch of 3 XBT value coming home by two withdrawals: 2 XBT have arrived, the BTC
    // (0.0031 BTC = 1 XBT at the batch's 0.0031) has not. One XBT is still away, not three.
    let mid = 0.0031;
    assert_eq!(batch_left(3 * X, mid, &[]), 3 * X);
    assert_eq!(batch_left(3 * X, mid, &[(true, 2 * X, false), (false, 310_000, false)]), 3 * X);
    assert_eq!(batch_left(3 * X, mid, &[(true, 2 * X, true), (false, 310_000, false)]), X);
    let both = batch_left(3 * X, mid, &[(true, 2 * X, true), (false, 310_000, true)]);
    assert!(both <= 1, "{both}");
    // More home than it began with (a price that moved) is nothing away, not a negative.
    assert_eq!(batch_left(X, mid, &[(true, 2 * X, true)]), 0);
}
