//! Conditions check (RED, 2026-12-02): every buyer payment counts once at its own time, through
//! reject, request-gone, restart and repeated payments; legacy single-field voids are watched.
use bitcoin::hashes::Hash;
use bitcoin::{ScriptBuf, Txid};
use lazswap_bot::seller::{Phase, Record};
use lazswap_taker::protocol2::{Seller, Terms};
use lazswap_taker::sign::Chain as Coin;
use serde_json::json;

fn record() -> Record {
    let terms = Terms { chain_a: Coin::Btc, chain_b: Coin::Xbt, amount_a: 280_000, amount_b: 100_000_000, fee_rate_a: 4000, fee_rate_b: 2000, service_fee: None };
    let spk = ScriptBuf::new_p2wpkh(&bitcoin::WPubkeyHash::all_zeros());
    let seller = Seller::new(terms.clone(), [7; 32], spk.clone(), spk).unwrap();
    let listing = seller.listing().unwrap();
    serde_json::from_value(json!({
        "id": "aaaaaaaaaaaaaaaaaa", "created": 0, "updated": 0, "token": "t", "terms": terms, "seller": seller, "listing": listing,
        "deposit_key": "07".repeat(32), "deposit_address": "x", "deposit_sats": 100_100_000u64, "funded": true, "phase": Phase::Listed, "note": ""
    }))
    .unwrap()
}
fn txid(n: u8) -> Txid {
    Txid::from_byte_array([n; 32])
}

#[test]
fn a_rejected_take_still_counts_once_at_its_own_time() {
    let mut r = record();
    r.paid_at = Some(1_000); // the bot saw the listing taken
    assert!(r.record_payment(txid(1), 1_005)); // read before the checks; then rejected
    assert!(!r.record_payment(txid(1), 1_010), "the same payment once");
    r.back_on_board(); // reject -> Listed
    assert_eq!(r.payment_times(), vec![1_000]);
}

#[test]
fn a_take_that_vanished_unread_still_counts() {
    let mut r = record();
    r.paid_at = Some(2_000);
    assert_eq!(r.payment_times(), vec![2_000], "seen, not yet read: counted");
    r.back_on_board(); // "request gone" -> Listed, txid never known
    assert_eq!(r.payment_times(), vec![2_000]);
    assert_eq!(r.unknown_paid, vec![2_000]);
}

#[test]
fn repeated_payments_on_one_listing_each_count_at_their_own_time_across_a_restart() {
    let mut r = record();
    r.paid_at = Some(1_000);
    r.record_payment(txid(1), 1_000);
    r.back_on_board();
    // A restart: the record is written and read back.
    let mut r: Record = serde_json::from_value(serde_json::to_value(&r).unwrap()).unwrap();
    r.paid_at = Some(5_000);
    assert_eq!(r.payment_times(), vec![1_000, 5_000], "the second, seen but unread, counts too");
    r.record_payment(txid(2), 5_003);
    assert_eq!(r.payment_times(), vec![1_000, 5_000], "and once read, still once");
    r.back_on_board();
    r.paid_at = Some(9_000);
    r.back_on_board(); // a third, gone unread
    assert_eq!(r.payment_times(), vec![1_000, 5_000, 9_000]);
}

#[test]
fn a_legacy_single_field_void_is_watched_and_booked() {
    let mut r = record();
    r.void_txid = Some(txid(9));
    assert_eq!(r.void_candidates(), vec![txid(9)]);
    r.void_txids = vec![txid(8)];
    assert_eq!(r.void_candidates(), vec![txid(8), txid(9)]);
    r.void_txids = vec![txid(9)];
    assert_eq!(r.void_candidates(), vec![txid(9)], "no duplicate");
}

// ---- conditions check 2

#[test]
fn c3_a_clock_that_steps_back_cannot_hide_a_payment() {
    // The reviewer's case: a payment recorded at 10,000, then a new one seen at 9,000.
    let mut r = record();
    r.paid_at = Some(10_000);
    r.record_payment(txid(1), 10_000);
    r.back_on_board();
    r.paid_at = Some(9_000);
    assert_eq!(r.payment_times(), vec![10_000, 9_000], "seen, unread, counted despite the earlier time");
    r.back_on_board(); // gone before it was read
    assert_eq!(r.payment_times(), vec![10_000, 9_000], "and kept");
}

#[test]
fn c3_equal_timestamps_are_two_payments() {
    let mut r = record();
    r.paid_at = Some(5_000);
    r.record_payment(txid(1), 5_000);
    r.back_on_board();
    r.paid_at = Some(5_000);
    r.record_payment(txid(2), 5_000);
    r.back_on_board();
    r.paid_at = Some(5_000);
    r.back_on_board(); // a third, never read
    assert_eq!(r.payment_times(), vec![5_000, 5_000, 5_000]);
    // The same payment taken again (after a reject) is still one payment.
    r.paid_at = Some(6_000);
    assert!(r.record_payment(txid(2), 6_000), "no new txid, but the pending time was consumed: a change");
    r.back_on_board();
    assert_eq!(r.payment_times().len(), 3);
}

fn legacy_void(record: &mut Record, input_value: u64, output_value: u64) {
    use bitcoin::{absolute::LockTime, transaction::Version, Amount, OutPoint, Sequence, Transaction, TxIn, TxOut, Witness};
    let coin = lazswap_taker::wallet::Utxo { txid: txid(3), vout: 1, value: input_value };
    record.coins = vec![coin];
    let tx = Transaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: vec![TxIn { previous_output: OutPoint { txid: txid(3), vout: 1 }, script_sig: ScriptBuf::new(), sequence: Sequence::ENABLE_RBF_NO_LOCKTIME, witness: Witness::from_slice(&[vec![0u8; 72], vec![2u8; 33]]) }],
        output: vec![TxOut { value: Amount::from_sat(output_value), script_pubkey: ScriptBuf::new_p2wpkh(&bitcoin::WPubkeyHash::all_zeros()) }],
    };
    record.void_txid = Some(tx.compute_txid());
    record.void_tx = Some(tx);
}

#[test]
fn c4_a_legacy_sweep_gets_its_real_rate_and_a_fresh_wait() {
    let mut r = record();
    // An old sweep that paid 1,100 sats: about 10 sat/vB (10,000 sat/kvB) on its ~110 vB,
    // above both a listing rate of 4,000 and a going rate of 6,000.
    legacy_void(&mut r, 100_000_000, 100_000_000 - 1_100);
    let vsize = r.void_tx.as_ref().unwrap().vsize() as u64;
    assert!(r.migrate_void_meta(50_000));
    assert_eq!(r.void_rate, (1_100 * 1000u64).div_ceil(vsize));
    assert!(r.void_rate > 9_000, "rate {}", r.void_rate);
    assert_eq!(r.void_sent, 50_000, "the wait starts at migration");
    // A replacement then has to pay at least 1.5x that, not today's 6,000.
    assert!(r.void_rate * 3 / 2 > 6_000);
    assert!(!r.migrate_void_meta(60_000), "once");
}

#[test]
fn c4_a_legacy_sweep_whose_rate_cannot_be_read_is_left_alone() {
    let mut r = record();
    r.void_txid = Some(txid(4)); // no transaction kept
    assert!(!r.migrate_void_meta(50_000));
    assert_eq!(r.void_rate, 0, "unknown: void_lock never replaces it");
    let mut r = record();
    legacy_void(&mut r, 100_000_000, 100_000_000 - 1_100);
    r.coins.clear(); // its inputs unknown
    assert!(!r.migrate_void_meta(50_000));
    assert_eq!(r.void_rate, 0);
}

// ---- conditions check 3

#[test]
fn c6_a_known_payment_retaken_changes_the_record_so_it_is_saved() {
    let mut r = record();
    r.paid_at = Some(1_000);
    assert!(r.record_payment(txid(1), 1_000));
    r.back_on_board();
    // The same payment taken again after a reject: no new txid, but the pending time is consumed,
    // and that change must be saved before the next fallible read.
    r.paid_at = Some(2_000);
    assert!(r.record_payment(txid(1), 2_000), "changed: must be saved");
    // Saved and read back (a restart, or the service reloading records): counted once.
    let r: Record = serde_json::from_value(serde_json::to_value(&r).unwrap()).unwrap();
    assert_eq!(r.payment_times(), vec![1_000]);
    // Nothing pending and nothing new: nothing to save.
    let mut r = r;
    assert!(!r.record_payment(txid(1), 3_000));
}

#[test]
fn c5_an_earlier_sweep_of_unknown_rate_is_never_replaced_seen_or_not() {
    use lazswap_bot::seller::VoidAction;
    let coins = Some((150_000_000u64, 1usize));
    let mut r = record();
    // No earlier sweep: make one, at least today's rate.
    assert_eq!(r.void_action(false, 100_000, 6_000, coins), VoidAction::Sweep(6_000));
    // A legacy sweep with no transaction to read its rate from.
    r.void_txid = Some(txid(4));
    assert_eq!(r.void_action(true, 100_000, 6_000, coins), VoidAction::Wait, "seen: wait, never replace");
    assert!(matches!(r.void_action(false, 100_000, 6_000, coins), VoidAction::ManualCheck(_)), "not seen: a person checks");
    // A known rate, seen: wait two hours and for fees up over 25%.
    r.void_rate = 10_000;
    r.void_sent = 100_000;
    assert_eq!(r.void_action(true, 100_000 + 3_600, 20_000, coins), VoidAction::Wait, "not yet two hours");
    assert_eq!(r.void_action(true, 100_000 + 7_201, 12_000, coins), VoidAction::Wait, "fees up only 20%");
    assert_eq!(r.void_action(true, 100_000 + 7_201, 12_501, coins), VoidAction::Sweep(15_000));
}

#[test]
fn c7_an_unseen_sweep_is_waited_for_and_replacements_are_bounded() {
    use lazswap_bot::seller::{VoidAction, MAX_FEE_RATE, VOID_BUMP_AFTER};
    let coins = Some((150_000_000u64, 1usize));
    let mut r = record();
    r.void_txid = Some(txid(5));
    r.void_rate = 10_001;
    r.void_sent = 0;
    // Unseen within its wait: sent again, not replaced (no per-round escalation).
    assert_eq!(r.void_action(false, 60, 6_000, coins), VoidAction::Wait);
    assert_eq!(r.void_action(false, VOID_BUMP_AFTER, 6_000, coins), VoidAction::Wait);
    // After the wait: replaced at 1.5x, rounded up.
    assert_eq!(r.void_action(false, VOID_BUMP_AFTER + 1, 6_000, coins), VoidAction::Sweep(15_002));
    // Replaced again and again while it stays unseen: every rate is bounded, and the chain of
    // replacements ends in a stop for a person, never a fee near the deposit.
    let mut t = 0u64;
    let mut stopped = false;
    for _ in 0..40 {
        t += VOID_BUMP_AFTER + 1;
        match r.void_action(false, t, 6_000, coins) {
            VoidAction::Sweep(rate) => {
                assert!(rate <= MAX_FEE_RATE);
                assert!((rate * 110).div_ceil(1000) * 20 <= 150_000_000, "fee within 5%");
                r.void_rate = rate;
                r.void_sent = t;
            }
            VoidAction::ManualCheck(_) => {
                stopped = true;
                break;
            }
            VoidAction::Wait => panic!("unseen and overdue: should replace or stop"),
        }
    }
    assert!(stopped, "escalation ends at the ceiling");
    assert!(r.void_rate <= MAX_FEE_RATE);
}

#[test]
fn c7_a_small_deposit_hits_the_fee_share_before_the_rate_ceiling() {
    use lazswap_bot::seller::VoidAction;
    let r = record();
    // 200,000 sats swept at 100,000 sat/kvB with one input: ~11,000 sats fee, over 5% (10,000).
    assert!(matches!(r.void_action(false, 0, 100_000, Some((200_000, 1))), VoidAction::ManualCheck(_)));
    assert_eq!(r.void_action(false, 0, 50_000, Some((200_000, 1))), VoidAction::Sweep(50_000));
    // Inputs not all known: a person.
    assert!(matches!(r.void_action(false, 0, 6_000, None), VoidAction::ManualCheck(_)));
}

// ---- check 6 (C8): one coin selection for the listing check and for the lock

fn coin(n: u8, value: u64) -> lazswap_bot::chain::Utxo {
    lazswap_bot::chain::Utxo { txid: txid(n), vout: 0, value, confirmed: true }
}

#[test]
fn c8_a_lock_takes_the_smallest_coin_that_covers_it_and_never_more_than_it_needs() {
    use lazswap_bot::seller::{lock_fee, lock_selection, MAX_LOCK_INPUTS};
    let rate = 10_000;
    let amount = 150_000_000;
    // One large and one fitting coin: the fitting one, alone; the large one stays for others.
    let free = vec![coin(1, 600_000_000), coin(2, 150_010_000), coin(3, 50_000_000)];
    let got = lock_selection(&free, amount, rate).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].value, 150_010_000);
    // No single coin covers it: the fewest of the largest, with the fee for that many inputs.
    let free = vec![coin(1, 80_000_000), coin(2, 70_010_000), coin(3, 60_000_000)];
    let got = lock_selection(&free, amount, rate).unwrap();
    assert_eq!(got.len(), 2);
    assert!(got.iter().map(|u| u.value).sum::<u64>() >= amount + lock_fee(2, rate));
    // The reviewer's case: exactly deposit_for(amount) split over 20 coins. It is NOT enough for
    // the real fee, so nothing is listed (and nothing could fail to lock later).
    let exact = amount + lock_fee(1, rate);
    let twenty: Vec<_> = (0..20).map(|n| coin(n as u8 + 10, exact / 20)).collect();
    assert!(lock_selection(&twenty, amount, rate).is_none());
    // Never more than MAX_LOCK_INPUTS coins, however many there are.
    let many: Vec<_> = (0..20).map(|n| coin(n as u8 + 40, 40_000_000)).collect();
    assert_eq!(lock_selection(&many, amount, rate).unwrap().len(), MAX_LOCK_INPUTS);
    let thin: Vec<_> = (0..20).map(|n| coin(n as u8 + 70, 30_000_000)).collect();
    assert!(lock_selection(&thin, amount, rate).is_none(), "four coins of 0.3 do not make 1.5");
    // Unconfirmed coins and dust are never used; a fee over a tenth of the amount is refused.
    let mut unconf = coin(5, 200_000_000);
    unconf.confirmed = false;
    assert!(lock_selection(&[unconf, coin(6, 900)], amount, rate).is_none());
    assert!(lock_selection(&[coin(7, 1_000_000)], 10_000, 10_000).is_none());
}
