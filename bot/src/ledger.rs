//! What each swap made or lost, in sats of XBT, from the swap's own transactions (review 3, R3).
//! Pure: the caller reads the chains and the market and passes the numbers in.
//!
//! A swap is booked when the bot signs its lock, at the market of that moment: what it was paid
//! less what it gave and the lock's real fee. Its end books the rest: the payout's real fee if it
//! completed; if the buyer never collected and the lock was refunded, the booking is reversed and
//! the lock's and the refund's real fees are the loss; if the lock never confirmed and its coins
//! were swept back (voided), the booking is reversed and only the sweep's fee is lost.

use bitcoin::Transaction;
use lazswap_taker::sign::Chain as Coin;

/// Sats of `c` in sats of XBT at `mid` (BTC per XBT).
pub fn to_xbt(c: Coin, sats: f64, mid: f64) -> f64 {
    match c {
        Coin::Xbt => sats,
        Coin::Btc => sats / mid,
    }
}

/// A transaction's fee: what its inputs held less what its outputs pay. None if the outputs
/// claim more than the inputs (the inputs given are wrong).
pub fn tx_fee(inputs: u64, tx: &Transaction) -> Option<u64> {
    inputs.checked_sub(tx.output.iter().map(|o| o.value.to_sat()).sum())
}

/// The booking at lock: `got` of chain A for `gave` of chain B, less the lock's fee (chain B).
pub fn commit_pnl(chain_a: Coin, got: u64, chain_b: Coin, gave: u64, lock_fee: u64, mid: f64) -> i64 {
    (to_xbt(chain_a, got as f64, mid) - to_xbt(chain_b, gave as f64, mid) - to_xbt(chain_b, lock_fee as f64, mid)).round() as i64
}

#[derive(Debug, Clone, Copy)]
pub enum End {
    /// Completed: the payout to the bot (chain A) paid this fee out of what it was owed.
    Done { payout_fee: u64 },
    /// The buyer never collected: the lock (whose fee is in the booking) was refunded at this fee.
    Refunded { lock_fee: u64, refund_fee: u64 },
    /// The lock never confirmed: its coins were swept back at this fee.
    Voided { void_fee: u64 },
    /// The buyer collected and the bot was never paid: what it was owed (`amount_a`) never came.
    Lost { amount_a: u64 },
}

/// The end entry, so that booking + end is the swap's whole result.
pub fn end_pnl(commit: i64, end: End, chain_a: Coin, chain_b: Coin, mid: f64) -> i64 {
    let f = |c: Coin, s: u64| to_xbt(c, s as f64, mid).round() as i64;
    match end {
        End::Done { payout_fee } => -f(chain_a, payout_fee),
        // net = -(lock fee) - (refund fee); the booking already holds -(lock fee).
        End::Refunded { lock_fee, refund_fee } => -commit - f(chain_b, lock_fee) - f(chain_b, refund_fee),
        // net = -(sweep fee): the lock never cost anything.
        End::Voided { void_fee } => -commit - f(chain_b, void_fee),
        // The booking counted what was owed as received; it never came. What was given, and its
        // lock's fee, stay in the booking: the net is all of that, lost.
        End::Lost { amount_a } => -f(chain_a, amount_a),
    }
}

/// The mid to book a lock at. The market sample within five minutes of the lock if there is one;
/// otherwise (the bot was not watching then) the sample since the lock, or now, that books the
/// worst result, never a better one guessed after the fact.
pub fn commit_mid(locked_at: Option<u64>, samples: &[(u64, f64)], now_mid: f64, pnl_at: impl Fn(f64) -> i64) -> f64 {
    if let Some(t0) = locked_at {
        if let Some(&(_, m)) = samples.iter().filter(|(t, _)| t.abs_diff(t0) <= 300).min_by_key(|(t, _)| t.abs_diff(t0)) {
            return m;
        }
    }
    let since = samples.iter().filter(|(t, _)| locked_at.is_none_or(|t0| *t >= t0)).map(|x| x.1);
    since.chain(std::iter::once(now_mid)).min_by_key(|m| pnl_at(*m)).unwrap_or(now_mid)
}
