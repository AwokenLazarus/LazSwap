//! The bot's scoreboard (Mike, 2026-12-06: "Daily XBT scoreboard"): everything it holds, counted
//! in XBT, against what was put in, and what the last day's trading did. Pure: the wallets, the
//! records and the clock come in as arguments. Printed by `swapbot report` and mailed once a day.
//!
//! XBT is the unit of account (the bot's goal is more XBT). BTC is counted at the exchange's mid
//! of the moment, so the total moves with the price as long as any BTC is held: the report says
//! how much of the stack that is.

use crate::price::SATS;

/// Where a ledger row comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    /// One of the bot's own listings, taken.
    Swap,
    /// Someone else's listing, taken by the bot.
    Take,
    /// A batch on the exchange: its fees, spread and slippage.
    Exchange,
    /// A mining fee paid outside a swap.
    Fee,
}

/// One swap of the bot's, for the day's figures: when, sats of XBT, its price (BTC per XBT) and
/// the exchange's mid when it was locked.
#[derive(Debug, Clone, Copy)]
pub struct Trade {
    pub time: u64,
    pub xbt: u64,
    pub price: f64,
    pub mid: f64,
}

/// Coins a swap under way is to bring to a wallet, with what tells whether they, or the coins of
/// its other ending, are there already. `true` is the XBT chain throughout.
#[derive(Debug, Clone, PartialEq)]
pub struct Expect {
    pub xbt: bool,
    pub sats: u64,
    /// The transactions that end the swap for the bot, each with the chain it pays on: the one
    /// that brings these coins, and the refunds that bring back the bot's own instead.
    pub by: Vec<(bool, String)>,
    /// The coins the bot's own payment into the swap spends: (chain, txid, output).
    pub spends: Vec<(bool, String, u32)>,
}

/// What every swap under way is still to bring: a locked sale its price, a purchase what it
/// collects, a payment coming back itself.
pub fn expected(recs: &[crate::seller::Record], takes: &[crate::buyer::Purchase]) -> Vec<Expect> {
    use crate::buyer::Phase as BP;
    use lazswap_taker::sign::Chain as Coin;
    let id = |t: &bitcoin::Transaction| t.compute_txid().to_string();
    let spends = |xbt: bool, t: &bitcoin::Transaction| t.input.iter().map(|i| (xbt, i.previous_output.txid.to_string(), i.previous_output.vout)).collect();
    let mut out = Vec::new();
    for r in recs.iter().filter(|r| !r.phase.is_final()) {
        let Some(lock) = &r.lock_b_tx else { continue };
        let (a, b) = (r.terms.chain_a == Coin::Xbt, r.terms.chain_b == Coin::Xbt);
        // Paid on the buyer's chain, or its own lock back on its own.
        let by = r.payout_txid.iter().map(|t| (a, t.to_string())).chain(r.refund_tx.iter().map(|t| (b, id(t)))).collect();
        out.push(Expect { xbt: a, sats: r.terms.amount_a, by, spends: spends(b, lock) });
    }
    for p in takes.iter().filter(|p| !p.phase.is_final()) {
        let (a, b) = (p.terms.chain_a == Coin::Xbt, p.terms.chain_b == Coin::Xbt);
        let (xbt, sats) = match p.phase {
            BP::Cancelling | BP::Lost => (a, p.terms.amount_a),
            _ => (b, p.terms.amount_b),
        };
        // Collected on the seller's chain, or its payment back on its own.
        let back = p.returned.iter().chain(&p.cancel_tx).chain(std::iter::once(&p.refund_tx));
        let by = p.claims.iter().map(|t| (b, id(t))).chain(back.map(|t| (a, id(t)))).collect();
        out.push(Expect { xbt, sats, by, spends: spends(a, &p.pay_tx) });
    }
    out
}

/// The sum of what is still to come, in sats (XBT, BTC), next to a wallet balance that counts
/// every coin the wallet shows (review 69, Kimi: coins were counted both there and here).
/// Left out:
/// - a swap one of whose ending transactions is `home(chain, txid)`: in the wallet as read, or
///   in a block. Each is looked for on its own chain, so a refund that has arrived takes the
///   place of the proceeds that will not;
/// - a swap whose own payment has not left the wallet as read (`unspent(chain, txid, output)`
///   still shows a coin it spends): the wallet's balance still holds what it pays with.
pub fn due(expected: &[Expect], home: impl Fn(bool, &str) -> bool, unspent: impl Fn(bool, &str, u32) -> bool) -> (u64, u64) {
    let mut due = (0u64, 0u64);
    for e in expected {
        if e.by.iter().any(|(c, t)| home(*c, t)) || e.spends.iter().any(|(c, t, v)| unspent(*c, t, *v)) {
            continue;
        }
        if e.xbt { due.0 += e.sats } else { due.1 += e.sats }
    }
    due
}

/// What a batch at the exchange still has away, in sats of XBT: its value when it began, less
/// every withdrawal `(is it XBT, sats, already home)` that is in the wallet. BTC at the batch's
/// own `mid`.
pub fn batch_left(xbt_value: u64, mid: f64, withdrawals: &[(bool, u64, bool)]) -> u64 {
    let home: f64 = withdrawals.iter().filter(|w| w.2).map(|w| if w.0 { w.1 as f64 } else if mid > 0.0 { w.1 as f64 / mid } else { 0.0 }).sum();
    xbt_value.saturating_sub(home as u64)
}

#[derive(Debug, Clone, Default)]
pub struct Inputs {
    pub now: u64,
    pub mid: f64,
    /// The two wallets, in sats: (XBT, BTC).
    pub wallet: (u64, u64),
    /// The float at the exchange, by the bot's books.
    pub float: (u64, u64),
    /// Coins that swaps under way are still to bring (`due`): none that the wallet already shows.
    pub due: (u64, u64),
    /// A batch away at the exchange, in sats of XBT (`batch_left`): what has not come home.
    pub batch: u64,
    /// What was put into the wallets, if the operator has recorded it (`baseline.json`).
    pub baseline: Option<(u64, u64)>,
    /// The ledger: (when, what, result in sats of XBT).
    pub ledger: Vec<(u64, Row, i64)>,
    /// XBT the bot sold to buyers, and bought from sellers.
    pub sold: Vec<Trade>,
    pub bought: Vec<Trade>,
    /// Batches on the exchange that traded: (when, sats of XBT).
    pub batches: Vec<(u64, u64)>,
}

const DAY: u64 = 86_400;

fn x(sats: f64) -> String {
    format!("{:.4}", sats / SATS as f64)
}

/// Everything held, in sats of XBT at `mid`: (the XBT itself, the BTC as XBT).
pub fn stack(i: &Inputs) -> (f64, f64) {
    let xbt = (i.wallet.0 + i.float.0 + i.due.0 + i.batch) as f64;
    let btc = (i.wallet.1 + i.float.1 + i.due.1) as f64;
    (xbt, if i.mid > 0.0 { btc / i.mid } else { 0.0 })
}

/// The report, as plain text.
pub fn text(i: &Inputs) -> String {
    let mut out = Vec::new();
    let day = |t: u64| t <= i.now && t + DAY > i.now;
    let hm = (i.now % DAY / 3600, i.now % 3600 / 60);
    out.push(format!("Lazarus bot, {:02}:{:02} UTC. NonKYC price: {:.6} SPM per XBT.", hm.0, hm.1, i.mid));
    if !(i.mid.is_finite() && i.mid > 0.0) {
        out.push("No price: nothing can be counted in XBT now.".into());
        return out.join("\n");
    }
    let btc = |sats: u64| format!("{:.5} SPM (= {} XBT)", sats as f64 / SATS as f64, x(sats as f64 / i.mid));
    let (in_xbt, in_btc) = stack(i);
    let total = in_xbt + in_btc;
    out.push(String::new());
    out.push("WHAT IT HOLDS".into());
    out.push(format!("  XBT wallet        {} XBT", x(i.wallet.0 as f64)));
    out.push(format!("  SPM wallet        {}", btc(i.wallet.1)));
    if i.float != (0, 0) {
        out.push(format!("  on NonKYC         {} XBT and {}", x(i.float.0 as f64), btc(i.float.1)));
    }
    if i.due != (0, 0) {
        out.push(format!("  due from swaps    {} XBT and {}", x(i.due.0 as f64), btc(i.due.1)));
    }
    if i.batch > 0 {
        out.push(format!("  in a batch on NonKYC, about {} XBT", x(i.batch as f64)));
    }
    out.push(format!("  TOTAL             {} XBT at today's price ({:.0}% of it held as SPM)", x(total), if total > 0.0 { in_btc / total * 100.0 } else { 0.0 }));
    if let Some((bx, bb)) = i.baseline {
        let put_in = bx as f64 + bb as f64 / i.mid;
        let change = total - put_in;
        out.push(format!("  put in            {} XBT{}", x(put_in), if bb > 0 { format!(" ({} XBT and {:.5} SPM, at today's price)", x(bx as f64), bb as f64 / SATS as f64) } else { String::new() }));
        out.push(format!("  CHANGE            {}{} XBT ({:+.2}%)", if change >= 0.0 { "+" } else { "" }, x(change), if put_in > 0.0 { change / put_in * 100.0 } else { 0.0 }));
    } else {
        out.push("  (what was put in is not recorded: no change figure)".into());
    }
    out.push(String::new());
    out.push("LAST 24 HOURS".into());
    let side = |name: &str, list: &[Trade], over: bool| {
        let d: Vec<&Trade> = list.iter().filter(|t| day(t.time)).collect();
        let vol: f64 = d.iter().map(|t| t.xbt as f64).sum();
        if d.is_empty() {
            return format!("  {name}  none");
        }
        // By how much each price beat the exchange's when it was locked, weighted by size.
        let edge: f64 = d.iter().filter(|t| t.mid > 0.0).map(|t| (if over { t.price / t.mid - 1.0 } else { 1.0 - t.price / t.mid }) * t.xbt as f64).sum::<f64>() / vol.max(1.0);
        format!("  {name}  {} swap{}, {} XBT, on average {:.1}% {} the exchange's price", d.len(), if d.len() == 1 { "" } else { "s" }, x(vol), edge * 100.0, if over { "over" } else { "under" })
    };
    out.push(side("sold   ", &i.sold, true));
    out.push(side("bought ", &i.bought, false));
    let b: Vec<&(u64, u64)> = i.batches.iter().filter(|b| day(b.0)).collect();
    let sum = |rows: &dyn Fn(u64) -> bool, kind: Option<Row>| i.ledger.iter().filter(|r| rows(r.0) && kind.is_none_or(|k| r.1 == k)).map(|r| r.2 as f64).sum::<f64>();
    let today = |t: u64| day(t);
    let ever = |_: u64| true;
    let signed = |v: f64| format!("{}{}", if v >= 0.0 { "+" } else { "-" }, x(v.abs()));
    out.push(format!("  NonKYC   {} batch{}, {} XBT bought or sold there, cost {} XBT", b.len(), if b.len() == 1 { "" } else { "es" }, x(b.iter().map(|b| b.1 as f64).sum()), x(-sum(&today, Some(Row::Exchange)))));
    out.push(format!("  result   {} XBT (swaps {}, takes {}, NonKYC {}, mining fees {})", signed(sum(&today, None)), signed(sum(&today, Some(Row::Swap))), signed(sum(&today, Some(Row::Take))), signed(sum(&today, Some(Row::Exchange))), signed(sum(&today, Some(Row::Fee)))));
    out.push(String::new());
    out.push(format!("SINCE THE START: result {} XBT (swaps {}, takes {}, NonKYC {}, mining fees {})", signed(sum(&ever, None)), signed(sum(&ever, Some(Row::Swap))), signed(sum(&ever, Some(Row::Take))), signed(sum(&ever, Some(Row::Exchange))), signed(sum(&ever, Some(Row::Fee)))));
    out.push("The results value each trade at the exchange's price when it was made; the TOTAL values everything at today's.".into());
    out.join("\n")
}
