//! How much the bot may trade, in XBT (Mike, 2026-12-01: "measure in XBT not in $"). A BTC
//! amount counts at the NonKYC mid. Pure: the ledger and the clock come in as arguments.
//!
//! Stage 1: 2 XBT a swap, 12 XBT a day, 0.5 XBT lost in a day pauses the bot and alerts Mike.
//! Stage 2 (Mike, 2026-12-05): 3 XBT a swap, so the bot can take the ~3 XBT listings others post.
//! The confirmation rule: swaps wait for 6 XBT confirmations. Rentable blake2b hashpower can
//! rewrite blocks, and the replacement blocks pay the attacker, so this is an accepted risk, not
//! a proof: Mike reviewed that analysis (review 38) and chose 6 confirmations with 3 XBT a swap.
//! The per-swap cap doubles after each 14 days without a pause or a balance mismatch
//! ("automatic doubling"), up to `ceiling`, which the XBT confirmation rule sets. No swap takes
//! more than `float_share` of the stock it is paid from.

use crate::price::SATS;

const DAY: u64 = 86_400;

#[derive(Debug, Clone)]
pub struct Limits {
    pub per_swap: u64,
    pub per_day: u64,
    pub loss_per_day: u64,
    pub clean_days: u64,
    /// Raise only with the XBT confirmations to match.
    pub ceiling: u64,
    pub float_share: f64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { per_swap: 3 * SATS, per_day: 12 * SATS, loss_per_day: SATS / 2, clean_days: 14, ceiling: 3 * SATS, float_share: 0.3 }
    }
}

/// A finished swap as the ledger keeps it, in XBT value.
#[derive(Debug, Clone, Copy)]
pub struct Trade {
    pub time: u64,
    pub xbt: u64,
    pub pnl_xbt: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Ok { cap: u64 },
    No(String),
    /// Stop quoting altogether and alert.
    Pause(String),
}

/// The per-swap cap now: doubled for each full `clean_days` since the bot started or since its
/// last incident (a pause or a balance mismatch), whichever is later. An incident puts the cap
/// back to stage 1.
pub fn swap_cap(since: u64, incidents: &[u64], now: u64, limits: &Limits) -> u64 {
    let from = incidents.iter().copied().filter(|&t| t <= now).fold(since, u64::max);
    let n = now.saturating_sub(from) / (limits.clean_days.max(1) * DAY);
    limits.per_swap.saturating_mul(1u64 << n.min(30)).min(limits.ceiling)
}

/// Whether a swap worth `xbt` sats of XBT may be offered now. `stock` is the coin the bot would
/// give, in XBT value.
pub fn allowed(xbt: u64, trades: &[Trade], stock: u64, since: u64, incidents: &[u64], now: u64, limits: &Limits) -> Verdict {
    let today: Vec<&Trade> = trades.iter().filter(|t| t.time + DAY > now).collect();
    let loss: u64 = today.iter().map(|t| t.pnl_xbt.min(0).unsigned_abs()).sum();
    if loss >= limits.loss_per_day {
        return Verdict::Pause(format!("lost {} XBT in the last 24 h", loss as f64 / SATS as f64));
    }
    let cap = swap_cap(since, incidents, now, limits);
    if xbt > cap {
        return Verdict::No(format!("above the {} XBT cap per swap", cap as f64 / SATS as f64));
    }
    let volume: u64 = today.iter().map(|t| t.xbt).sum();
    if volume + xbt > limits.per_day {
        return Verdict::No(format!("the day's {} XBT would be passed", limits.per_day as f64 / SATS as f64));
    }
    if xbt as f64 > stock as f64 * limits.float_share {
        return Verdict::No("more than the stock allows for one swap".into());
    }
    Verdict::Ok { cap }
}

/// How much of an open position counts toward the loss pause (Mike, 2026-12-05): only what the bot
/// holds beyond its target in the coin it is long (`price::targets`: BTC the fixed float, XBT the
/// rest). The target is the inventory the bot is meant to hold, and a price move on it is not a
/// trading loss; beyond it the bot is betting, and that counts. `open` XBT sold (`sold`, so the bot
/// is long BTC) or bought; `held` (XBT sats, BTC sats) as last read, or `None` (all counts).
pub fn beyond_target(open: u64, sold: bool, held: Option<(u64, u64)>, mid: f64) -> u64 {
    let Some((xbt, btc)) = held else { return open };
    if !(mid.is_finite() && mid > 0.0) {
        return open;
    }
    let total = xbt as f64 + btc as f64 / mid;
    let ((xbt_target, _), (btc_target, _)) = crate::price::targets(total, mid, &crate::price::Config::default());
    // Long BTC: only outside the float's band, where the rebalancer and the refill bid act too.
    let beyond = if sold { crate::price::float_excess(btc, btc_target).max(0) as f64 / mid } else { xbt as f64 - xbt_target as f64 };
    open.min(beyond.max(0.0) as u64)
}
