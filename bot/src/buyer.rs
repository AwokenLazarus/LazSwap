//! Taking other people's listings (Mike, 2026-12-03): the buyer's half of `web/flow.mjs`, rule for
//! rule, and the decision whether a listing is worth taking.
//!
//! One difference from the page: the bot pays from its own wallet, so the payment is signed and saved
//! before it is sent, and its refund and its message to the seller are made from it at once.

use crate::chain::{self, Lock, CLAIM_BUMP_AFTER, CLAIM_BUMP_ALL_BEFORE};
use crate::price::{self, Assets, Book, Config, Fees, Side, Stock};
use crate::seller::{permanent, random32, sha256hex, Bot, Error, SETTLED};
use bitcoin::{ScriptBuf, Transaction, Txid};
use lazswap_taker::protocol2::{self, Listing, Locked, Take, Taker, Terms};
use lazswap_taker::sign::Chain as Coin;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// How long the payment stays locked if the seller never answers. The seller needs 20 h left when it
/// locks, so this gives it about four; meanwhile the seller may walk away if the price moves its way,
/// which is why a listing must be well worth taking.
pub const LOCK_SECS: u32 = 24 * 3600;
/// What a listing must be better than the exchange by, over every cost.
pub const TAKE_MARGIN: f64 = 0.02;
/// A listing that moves the bot's wallets toward their targets (Mike, 2026-12-05: "take listings to re-up
/// … to rebalance wallets, so long as trade is good") must beat the market by this much after the
/// swap's own mining fees: it replaces a batch on the exchange, so no exchange cost is counted.
pub const REBALANCE_MARGIN: f64 = 0.01;
/// Prices must have been watched this long (a price propped up for a moment decides nothing).
pub const WATCH_SECS: u64 = 15 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Pay,
    Paid,
    Taken,
    Cancelling,
    Claiming,
    Lost,
    Done,
    Refunded,
}

impl Phase {
    pub fn is_final(self) -> bool {
        matches!(self, Phase::Done | Phase::Refunded)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockB {
    pub tx: Transaction,
    pub vout: u32,
    pub script: ScriptBuf,
    pub refund_time: u32,
}

/// A listing the bot has taken. Holds the keys of its payment's way back.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Purchase {
    pub id: String,
    pub created: u64,
    pub token: String,
    pub terms: Terms,
    pub taker: Taker,
    /// The seller's deposit, to know a seller again.
    pub seller: ScriptBuf,
    pub pay_tx: Transaction,
    pub pay_vout: u32,
    pub pay_fee: u64,
    pub take: Take,
    pub refund_tx: Transaction,
    pub reserved_until: u64,
    pub phase: Phase,
    pub note: String,
    pub lost_votes: u32,
    pub refund_left: bool,
    pub cancel_tx: Option<Transaction>,
    pub lock_b: Option<LockB>,
    pub claims: Vec<Transaction>,
    pub claim_first: Option<u64>,
    /// The claim that confirmed.
    pub claimed: Option<Txid>,
    /// The mid when it was taken, for the ledger.
    #[serde(default)]
    pub mid: f64,
    /// What actually arrived: the confirmed claim's output (sats of chain B).
    #[serde(default)]
    pub got: Option<u64>,
    /// The transaction that brought the payment back (refund or cancel), once buried.
    #[serde(default)]
    pub returned: Option<Transaction>,
    /// Taken to bring the wallets back toward their targets (it brought in the coin the bot was short of):
    /// it does not count toward the day's volume caps (Mike, 2026-12-05). Its gain or loss counts.
    #[serde(default)]
    pub rebalance: bool,
}

/// One deal of the bot's: (when, sold XBT?, XBT sats, BTC sats).
pub type Deal = (Option<u64>, bool, u64, u64);

/// The bot's open deals, newest first, and what is on its way back to the wallets (XBT sats, BTC
/// sats). A deal counts from the moment its coins leave the wallet, not when it is finished (review
/// 10b, B10-1): a listing from its lock until it is refunded or voided, a take from its payment until
/// its payment comes back. A take whose payment is coming back counts as coins at home.
/// The payout ladder's guard rung (`price::Config::guard_bump`): the dearest payout a price allows.
const GUARD: u64 = 3;

/// Fee in sats of `vbytes` at `rate` sats per 1000 vbytes, rounded up.
fn at(rate: u64, vbytes: u64) -> u64 {
    (rate * vbytes).div_ceil(1000)
}

/// Coins on hand: an outpoint set (the wallets' coins as read this round).
pub type Coins = std::collections::HashSet<(Txid, u32)>;

/// What a listing still owes out of its wallet, in sats of the coin it gives, while the coins it
/// is to be locked from are still there: its amount and its lock's mining fee. 0 once its lock has
/// taken them, or when it is over (review 14, R14-1).
pub fn listing_owes(r: &crate::seller::Record, there: &Coins) -> u64 {
    use crate::seller::Phase as S;
    if !matches!(r.phase, S::Listed | S::Taken | S::Locking) {
        return 0;
    }
    let from: Vec<(Txid, u32)> = match &r.lock_b_tx {
        Some(tx) => tx.input.iter().map(|i| (i.previous_output.txid, i.previous_output.vout)).collect(),
        None => r.alloc.clone(),
    };
    if !from.is_empty() && !from.iter().any(|o| there.contains(o)) {
        return 0;
    }
    r.terms.amount_b + at(r.terms.fee_rate_b, price::VB_LOCK)
}

/// What a listing that is not over would take from the exchange's book to be refilled, in XBT
/// sats, and on which side (true: it sells XBT, so it needs asks): a sale's amount with its lock
/// fee at its own saved rate and the XBT withdrawal fee; a purchase's XBT. 0 once it is over
/// (review 16: every live and pending listing is reserved before any new one is priced).
pub fn book_reserve(r: &crate::seller::Record, xbt_withdraw: u64) -> (bool, u64) {
    let sells = r.terms.chain_b == Coin::Xbt;
    if r.phase.is_final() {
        return (sells, 0);
    }
    (sells, if sells { r.terms.amount_b + at(r.terms.fee_rate_b, price::VB_LOCK) + xbt_withdraw } else { r.terms.amount_a })
}

/// Everything still owed out of each wallet (XBT sats, BTC sats) whose coins have not left it yet:
/// live and pending listings, the bot's own payments for a take, and a rebalancing deposit
/// (`deposit`: the signed payment, its coin and amount with fee). A swap is absorbed, or a take is
/// made, only if the giving wallet keeps 35% of the total after all of these (review 14, R14-1).
pub fn owed(records: &[crate::seller::Record], pending: &[crate::seller::Record], takes: &[Purchase], deposit: Option<(&Transaction, Coin, u64)>, there: &Coins) -> (u64, u64) {
    let mut out = (0u64, 0u64);
    let mut add = |c: Coin, n: u64| if c == Coin::Xbt { out.0 += n } else { out.1 += n };
    let still = |tx: &Transaction| tx.input.iter().any(|i| there.contains(&(i.previous_output.txid, i.previous_output.vout)));
    for r in records {
        add(r.terms.chain_b, listing_owes(r, there));
    }
    for r in pending {
        add(r.terms.chain_b, r.terms.amount_b + at(r.terms.fee_rate_b, price::VB_LOCK));
    }
    for p in takes.iter().filter(|p| p.phase == Phase::Pay && still(&p.pay_tx)) {
        add(p.terms.chain_a, p.terms.amount_a + p.pay_fee);
    }
    if let Some((tx, c, n)) = deposit {
        if still(tx) {
            add(c, n);
        }
    }
    out
}

pub fn deals(records: &[crate::seller::Record], takes: &[Purchase]) -> (Vec<Deal>, (u64, u64)) {
    use crate::seller::Phase as S;
    let mut out = Vec::new();
    for r in records.iter().filter(|r| r.lock_b_tx.is_some() && !matches!(r.phase, S::Refunded | S::Expired | S::Cancelled | S::Lost)) {
        let sold = r.terms.chain_b == Coin::Xbt;
        // Net of every mining fee, both coins (reviews 14 and 15, R14-2): what left the giving
        // wallet with its lock's fee, and what arrives less the payout's at the guard rung (3x),
        // the dearest the price allows for. Each makes `undo` stricter.
        let lock = at(r.terms.fee_rate_b, price::VB_LOCK);
        let payout = at(r.terms.fee_rate_a * GUARD, price::VB_PAYOUT);
        let (x, b) = if sold { (r.terms.amount_b + lock, r.terms.amount_a.saturating_sub(payout)) } else { (r.terms.amount_a.saturating_sub(payout), r.terms.amount_b + lock) };
        out.push((r.locked_at, sold, x, b));
    }
    let mut back = (0u64, 0u64);
    for p in takes {
        let sold = p.terms.chain_a == Coin::Xbt;
        match p.phase {
            Phase::Refunded => {}
            // Coming back: at home, not a deal.
            Phase::Cancelling | Phase::Lost => {
                if p.terms.chain_a == Coin::Xbt { back.0 += p.terms.amount_a } else { back.1 += p.terms.amount_a }
            }
            // Paid out and never collected: nothing came; a loss in the ledger, not a position.
            // The same for a purchase ended as lost with nothing received (review 57): kept as a
            // deal it was a sale for nothing, the newest one, and the refill priced from it.
            Phase::Done if p.got.is_none() || p.got == Some(0) => {}
            _ => {
                // What was paid, with its fee; what came, or will come less the claim's fee at
                // the guard rung (review 15).
                let got = p.got.unwrap_or_else(|| p.terms.amount_b.saturating_sub(at(p.terms.fee_rate_b * GUARD, price::VB_PAYOUT)));
                let paid = p.terms.amount_a + p.pay_fee;
                let (x, b) = if sold { (paid, got) } else { (got, paid) };
                out.push((Some(p.created), sold, x, b));
            }
        }
    }
    out.sort_by_key(|d| std::cmp::Reverse(d.0));
    (out, back)
}

/// XBT of the bot's deals that `deals` already counts but whose swap is not yet locked both ways,
/// (sold, bought): a sale whose own lock is signed but not yet seen on its chain (it may still be
/// voided), a purchase the seller has not locked for (the payment may still come back). The hedge
/// on the exchange leaves these alone, and takes a deal from the moment it is locked (Mike,
/// 2026-12-06: "Hedge at lock". The first version waited until the swap was done, about 95
/// minutes, in which the exchange's price moved 3.8% on average: as much as the bot's margin).
/// A locked swap that is refunded after all leaves what the hedge bought as a purchase of the
/// bot's own, to be sold again at no less than it cost. Counted at the full amount, never less
/// than `deals` counts them.
pub fn unlocked(records: &[crate::seller::Record], takes: &[Purchase]) -> (u64, u64) {
    use crate::seller::Phase as S;
    let (mut sold, mut bought) = (0u64, 0u64);
    for r in records.iter().filter(|r| r.lock_b_tx.is_some() && matches!(r.phase, S::Listed | S::Taken | S::Locking)) {
        if r.terms.chain_b == Coin::Xbt { sold += r.terms.amount_b + at(r.terms.fee_rate_b, price::VB_LOCK) } else { bought += r.terms.amount_a }
    }
    for p in takes.iter().filter(|p| matches!(p.phase, Phase::Pay | Phase::Paid | Phase::Taken)) {
        if p.terms.chain_a == Coin::Xbt { sold += p.terms.amount_a + p.pay_fee } else { bought += p.terms.amount_b }
    }
    (sold, bought)
}

/// The bot's sales of XBT that tell of demand, as (when, sats of XBT), for `price::demand_markup`:
/// each sale it locked its own coins for, by the time of that lock, and each listing of someone
/// buying XBT that the bot took and the seller locked for, by the time of its payment. The lock's
/// time is kept for good; the time a payment was first seen (`paid_at`) is not, it is consumed the
/// moment the payment is read (review 68, Kimi: counted by it, a sale told of demand for a round
/// or two and then of none). A sale that ends with the buyer not collecting (refunded, expired,
/// cancelled, lost) is left out from then on, and a payment that never led to a lock is never in:
/// paying without collecting must not keep the price up for others.
pub fn demand_sales(records: &[crate::seller::Record], takes: &[Purchase]) -> Vec<(u64, u64)> {
    use crate::seller::Phase as S;
    let mut out: Vec<(u64, u64)> = records
        .iter()
        .filter(|r| r.terms.chain_b == Coin::Xbt && r.lock_b_tx.is_some() && !matches!(r.phase, S::Refunded | S::Expired | S::Cancelled | S::Lost))
        .filter_map(|r| r.locked_at.map(|at| (at, r.terms.amount_b)))
        .collect();
    out.extend(takes.iter().filter(|p| p.terms.chain_a == Coin::Xbt && matches!(p.phase, Phase::Claiming | Phase::Done) && p.got != Some(0)).map(|p| (p.created, p.terms.amount_a)));
    out
}

impl Purchase {
    /// Its size in sats of XBT.
    pub fn xbt(&self) -> u64 {
        if self.terms.chain_b == Coin::Xbt { self.terms.amount_b } else { self.terms.amount_a }
    }
}

/// At most this many listings taken and not finished, and this many taken in a day.
pub const OPEN_TAKES: usize = 1;
pub const TAKES_A_DAY: usize = 3;

/// The mids seen over the watch window, lowest and highest; an error when the watch has a gap.
fn watched_range(mids: &[(u64, f64)], now: u64) -> Result<(f64, f64), String> {
    let mut seen: Vec<&(u64, f64)> = mids.iter().filter(|(at, _)| at + WATCH_SECS + 300 >= now && *at <= now).collect();
    seen.sort_by_key(|x| x.0);
    let gap = seen.windows(2).any(|w| w[1].0.abs_diff(w[0].0) > 300) || seen.last().is_none_or(|x| now.saturating_sub(x.0) > 300);
    if gap || seen.first().is_none_or(|x| now.saturating_sub(x.0) < WATCH_SECS) {
        return Err("prices have not been watched long enough".into());
    }
    Ok(seen.iter().fold((f64::MAX, 0f64), |(l, h), (_, m)| (l.min(*m), h.max(*m))))
}

/// What the dearest of a purchase's claims pays, in sats per 1000 vbytes: the lock's amount less
/// what the claim pays out, over its size as signed.
pub fn top_claim_rate(claims: &[bitcoin::Transaction], amount_b: u64) -> u64 {
    claims
        .iter()
        .map(|t| {
            let out: u64 = t.output.iter().map(|o| o.value.to_sat()).sum();
            amount_b.saturating_sub(out).saturating_mul(1000) / (t.vsize() as u64).max(1)
        })
        .max()
        .unwrap_or(0)
}

/// The fee rates a take is costed at: the bot's own, but for the coin it collects never less than
/// the listing's own rate, which is what its claim is signed at (deep review, 2026-12-05: a
/// listing with a high rate of its own cost more to collect than was allowed for).
fn claim_fees(t: &Terms, fees: Fees) -> Fees {
    match t.chain_b {
        Coin::Xbt => Fees { xbt: fees.xbt.max(t.fee_rate_b), ..fees },
        Coin::Btc => Fees { btc: fees.btc.max(t.fee_rate_b), ..fees },
    }
}

/// Whether a listing is good enough to take as a rebalance: after the bot's lock fee and the payout's
/// fee at the guard rung, it is at least `REBALANCE_MARGIN` better than the worst mid of the watch
/// window. (Whether it moves the wallets toward their targets is the caller's to check.)
pub fn rebalances(t: &Terms, fees: Fees, mids: &[(u64, f64)], now: u64) -> Result<(), String> {
    rebalances_against(t, fees, mids, now, None)
}

/// The same, judged against a second price as well (`cross`: XBT/USDT over BTC/USDT): the listing
/// must be that much better than both. The book's mid is its best bid and ask, with no size behind
/// them; on a thin book a small order held there for the watch window moves it by up to the band
/// the two prices may differ by, which is more than this margin (deep review, 2026-12-05).
pub fn rebalances_against(t: &Terms, fees: Fees, mids: &[(u64, f64)], now: u64, cross: Option<f64>) -> Result<(), String> {
    let (low, high) = watched_range(mids, now)?;
    let (low, high) = match cross.filter(|c| c.is_finite() && *c > 0.0) {
        Some(c) => (low.min(c), high.max(c)),
        None => (low, high),
    };
    let fees = claim_fees(t, fees);
    let rate = |c: Coin| if c == Coin::Xbt { fees.xbt } else { fees.btc };
    let paid = t.amount_a + at(rate(t.chain_a), crate::price::VB_LOCK);
    let got = t.amount_b.saturating_sub(at(rate(t.chain_b) * GUARD, crate::price::VB_PAYOUT));
    let ok = match t.chain_b {
        // Gets XBT for BTC: what it pays is under the XBT's worth at the lowest mid, less the margin.
        Coin::Xbt => (paid as f64) <= got as f64 * low * (1.0 - REBALANCE_MARGIN),
        // Gets BTC for XBT: what it gets is over the XBT's worth at the highest mid, plus the margin.
        Coin::Btc => got as f64 >= paid as f64 * high * (1.0 + REBALANCE_MARGIN),
    };
    ok.then_some(()).ok_or_else(|| format!("{got} for {paid} is not {:.0}% better than the market", REBALANCE_MARGIN * 100.0))
}

/// Whether a listing beats the exchange by `TAKE_MARGIN` after every cost of undoing the trade there,
/// at today's book and at the worst mid of the last quarter hour. `mids`: (time, mid), watched since.
pub fn worth(t: &Terms, book: &Book, assets: &Assets, fees: Fees, mids: &[(u64, f64)], now: u64) -> Result<(), String> {
    let (low, high) = watched_range(mids, now)?;
    let fees = claim_fees(t, fees);
    let cfg = Config { spread: TAKE_MARGIN, ..Config::default() };
    let even = Stock { have: 1, target: 0, committed: 0, floor: 0 };
    let no = |e: price::NoQuote| e.to_string();
    match t.chain_b {
        // The bot pays BTC for XBT: no more than it would give for that XBT itself.
        Coin::Xbt => {
            let most = price::quote(Side::BuyXbt, t.amount_b, book, assets, fees, even, &cfg).map_err(no)?.amount_b.min((t.amount_b as f64 * low * (1.0 - TAKE_MARGIN)) as u64);
            (t.amount_a <= most).then_some(()).ok_or(format!("it asks {} sats of BTC, worth {most}", t.amount_a))
        }
        // The bot pays XBT for BTC: no less than it would ask for that XBT itself.
        Coin::Btc => {
            let least = price::quote(Side::SellXbt, t.amount_a, book, assets, fees, even, &cfg).map_err(no)?.amount_a.max((t.amount_a as f64 * high * (1.0 + TAKE_MARGIN)) as u64);
            (t.amount_b >= least).then_some(()).ok_or(format!("it gives {} sats of BTC, needs {least}", t.amount_b))
        }
    }
}

impl Bot<'_> {
    pub fn purchases(&self) -> Result<Vec<Purchase>, Error> {
        let mut out = Vec::new();
        for k in self.store.keys("take-")? {
            if let Some(p) = self.store.get::<Purchase>(&k)? {
                out.push(p);
            }
        }
        Ok(out)
    }

    /// Saves a purchase as it is.
    pub fn save_purchase(&self, p: &Purchase) -> Result<(), Error> {
        Ok(self.store.put(&format!("take-{}", p.id), p)?)
    }

    fn keep(&self, p: &mut Purchase, phase: Option<Phase>, text: impl Into<String>) -> Result<(), Error> {
        if let Some(x) = phase {
            p.phase = x;
        }
        p.note = text.into();
        Ok(self.store.put(&format!("take-{}", p.id), p)?)
    }

    /// Takes a listing from the board: holds it, signs the payment with `pay` (script, sats; the
    /// transaction and its fee, not sent), saves everything, and sends it.
    pub fn take(&self, l: &Value, receive: &str, refund: &str, mid: f64, pay: &dyn Fn(Coin, ScriptBuf, u64) -> Result<(Transaction, u64), Error>) -> Result<Purchase, Error> {
        let retry = |e: String| Error::Retry(format!("not taken: {e}"));
        let id = l["id"].as_str().filter(|i| i.len() == 18 && i.bytes().all(|b| b.is_ascii_hexdigit())).ok_or_else(|| retry("no id".into()))?.to_string();
        // One record per listing: a second take must never write over the keys of a first.
        if self.store.get::<Purchase>(&format!("take-{id}"))?.is_some() {
            return Err(retry("already taken by this bot".into()));
        }
        let terms: Terms = serde_json::from_value(l["terms"].clone()).map_err(|e| retry(e.to_string()))?;
        let listing: Listing = serde_json::from_value(l["listing"].clone()).map_err(|e| retry(e.to_string()))?;
        terms.validate().map_err(|e| retry(format!("{e:?}")))?;
        if terms.service_fee.is_some() {
            return Err(retry("it carries a fee".into()));
        }
        self.check_fees(&terms).map_err(retry)?;
        // The board's word is checked here: the deposit address is the one whose key signed the
        // listing, and the coins are there, confirmed.
        let bytes = |k: &str| l[k].as_str().and_then(|s| hex::decode(s).ok()).ok_or_else(|| retry(format!("no {k}")));
        let pubkey: [u8; 33] = bytes("deposit_pubkey")?.try_into().map_err(|_| retry("deposit_pubkey".into()))?;
        // A listing whose proof signs its terms (the second form) is checked against the very
        // terms being taken; older listings by the first form.
        let seller = if l["proof_v"] == 2 { protocol2::check_listing_terms(&listing, &pubkey, &bytes("deposit_proof")?, &terms) } else { protocol2::check_listing(&listing, &pubkey, &bytes("deposit_proof")?) }.map_err(|e| retry(format!("{e:?}")))?;
        let asked = l["deposit_sats"].as_u64().unwrap_or(0);
        let there: u64 = self.chain(terms.chain_b).utxos(&self.address(&seller)?)?.iter().filter(|u| u.confirmed).map(|u| u.value).sum();
        if asked < terms.amount_b || there < asked {
            return Err(retry("it is not funded".into()));
        }
        let (recv_b, refund_a, now) = (self.script(receive).map_err(Error::Stop)?, self.script(refund).map_err(Error::Stop)?, self.now()?);
        let token = hex::encode(random32());
        let held = self.api.call("POST", &format!("/api/listings/{id}/reserve"), Some(json!({"auth_hash": sha256hex(&token)})), None)?;
        let taker = Taker::with_lock(terms.clone(), random32(), random32(), listing, recv_b, refund_a, now as u32, LOCK_SECS).map_err(|e| Error::Stop(format!("{e:?}")))?;
        let (script, _, _) = taker.lock_a().map_err(|e| Error::Stop(format!("{e:?}")))?;
        let lock = script.to_p2wsh();
        let (pay_tx, pay_fee) = pay(terms.chain_a, lock.clone(), terms.amount_a)?;
        let vout = pay_tx.output.iter().position(|o| o.script_pubkey == lock && o.value.to_sat() == terms.amount_a).ok_or_else(|| Error::Stop("the payment does not pay the lock".into()))?;
        // The way back exists before the payment does.
        let (take, refund_tx) = taker.take(&pay_tx).map_err(|e| Error::Stop(format!("take: {e:?}")))?;
        let mut p = Purchase {
            id, created: now, token, terms, taker, seller, pay_tx, pay_vout: vout as u32, pay_fee, take, refund_tx,
            reserved_until: held["reserved_until"].as_u64().unwrap_or(0), phase: Phase::Pay, note: String::new(), lost_votes: 0, refund_left: false,
            cancel_tx: None, lock_b: None, claims: Vec::new(), claim_first: None, claimed: None, mid, got: None, returned: None, rebalance: false,
        };
        self.keep(&mut p, None, "Paying.")?;
        self.chain(p.terms.chain_a).broadcast(&p.pay_tx);
        Ok(p)
    }

    fn lock_a(&self, p: &Purchase) -> Result<Lock, Error> {
        let (script, kt, ks) = p.taker.lock_a().map_err(|e| Error::Stop(format!("{e:?}")))?;
        Ok(Lock { tx: p.pay_tx.clone(), vout: p.pay_vout, address: self.address(&script.to_p2wsh())?, script, kt, ks, owner: kt })
    }

    /// The way out, whenever it is due. True when it had something to say.
    fn take_refund(&self, p: &mut Purchase) -> Result<bool, Error> {
        let a = self.chain(p.terms.chain_a);
        let spent = a.lock_spends(&self.lock_a(p)?);
        if let Some(r) = spent.refund.as_ref().filter(|r| r.confirmations >= SETTLED) {
            p.returned = Some(r.tx.clone());
            return self.keep(p, Some(Phase::Refunded), "The payment has come back.").map(|_| true);
        }
        if let Some(c) = &spent.claim {
            // Both keys spend lock A in two cases: the seller's payout, and the cancel made here.
            let ours = p.cancel_tx.as_ref().is_some_and(|t| t.compute_txid() == c.txid);
            let over = c.confirmations >= SETTLED;
            let (phase, text) = match (ours, over) {
                (true, true) => {
                    p.returned = Some(c.tx.clone());
                    (Some(Phase::Refunded), "The seller declined and the payment has come back.")
                }
                (true, false) => (Some(Phase::Cancelling), "The seller declined; the payment is on its way back."),
                // Only the bot's own claim of lock B shows the secret the seller needs: the claim is
                // where this ends, and what really arrived is read there (review 10b).
                (false, _) if p.lock_b.is_some() => (Some(Phase::Claiming), "The seller is being paid: collecting."),
                (false, _) => (None, "The payment is being paid out to the seller (without a lock seen here: check by hand)."),
            };
            return self.keep(p, phase, text).map(|_| true);
        }
        if a.tip()?.mediantime <= p.taker.refund_time() as u64 {
            return Ok(false);
        }
        a.broadcast(&p.refund_tx);
        self.keep(p, None, "The refund has been sent and is confirming.").map(|_| true)
    }

    /// The same verdict has to come `votes` times in a row before a swap is given up on.
    fn take_lost(&self, p: &mut Purchase, text: &str, votes: u32) -> Result<(), Error> {
        p.lost_votes += 1;
        if p.lost_votes < votes {
            return self.keep(p, None, "Checking with the server again.");
        }
        if !p.refund_left {
            let l = self.lock_a(p)?;
            let body = json!({"chain": p.terms.chain_a, "lock_txid": p.pay_tx.compute_txid(), "script": hex::encode(l.script.as_bytes()), "kt": hex::encode(l.kt), "ks": hex::encode(l.ks), "refund_tx": bitcoin::consensus::encode::serialize_hex(&p.refund_tx)});
            p.refund_left = self.api.call("POST", "/api/refunds", Some(body), None).is_ok();
        }
        self.keep(p, Some(Phase::Lost), format!("{text} The payment comes back by itself."))
    }

    /// Carries one purchase on by as much as can be done now.
    pub fn take_step(&self, p: &mut Purchase) -> Result<(), Error> {
        let (a, b) = (self.chain(p.terms.chain_a), self.chain(p.terms.chain_b));
        if p.phase == Phase::Pay {
            let now = (self.clock)();
            let seen = a.tx(&p.pay_tx.compute_txid())?;
            if !seen.as_ref().is_some_and(|s| s.confirmations > 0) {
                // The same payment, sent until it is in a block; the hold is kept alive meanwhile.
                a.broadcast(&p.pay_tx);
                if p.reserved_until < now + 15 * 60 {
                    if let Ok(h) = self.api.call("POST", &format!("/api/listings/{}/reserve", p.id), Some(json!({"auth_hash": sha256hex(&p.token)})), None) {
                        p.reserved_until = h["reserved_until"].as_u64().unwrap_or(p.reserved_until);
                    }
                }
                if now > p.taker.refund_time() as u64 && seen.is_none() {
                    return Err(Error::Stop(format!("purchase {}: the payment {} was never seen; check it by hand", p.id, p.pay_tx.compute_txid())));
                }
                return self.keep(p, None, "Waiting for the payment's first confirmation.");
            }
            self.keep(p, Some(Phase::Paid), "Payment confirmed. Telling the seller.")?;
        }
        // Until the secret is shown the refund comes first, whatever anyone is saying.
        if matches!(p.phase, Phase::Paid | Phase::Taken) && self.take_refund(p)? {
            return Ok(());
        }
        if p.phase == Phase::Cancelling {
            if let Some(t) = &p.cancel_tx {
                a.broadcast(t);
            }
            self.take_refund(p)?;
            return Ok(());
        }
        if p.phase == Phase::Paid {
            let body = json!({"take": p.take, "refund_a_tx": bitcoin::consensus::encode::serialize_hex(&p.refund_tx), "auth_hash": sha256hex(&p.token)});
            match self.api.call("POST", &format!("/api/listings/{}/take", p.id), Some(body), None) {
                Ok(_) => {}
                Err(e) if e.status == Some(409) => match self.api.call("GET", &format!("/api/listings/{}/swap", p.id), None, Some(&p.token)) {
                    Ok(_) => {} // taken already, by an earlier try of this bot
                    Err(x) if matches!(x.status, Some(403 | 404)) => return self.take_lost(p, "Someone else took this listing first, or it was withdrawn.", 3),
                    Err(_) => return self.keep(p, None, "Waiting for the server."),
                },
                Err(e) if e.status == Some(400) => return self.take_lost(p, &format!("The server could not accept this payment ({}).", e.message), 3),
                Err(e) => return self.keep(p, None, format!("Waiting to tell the seller ({}).", e.message)),
            }
            p.lost_votes = 0;
            p.refund_left = true; // an accepted take leaves the refund with the server
            self.keep(p, Some(Phase::Taken), "The seller has been told. Waiting for its lock.")?;
        }
        if p.phase == Phase::Taken {
            let sw = match self.api.call("GET", &format!("/api/listings/{}/swap", p.id), None, Some(&p.token)) {
                Ok(v) => v,
                Err(e) if matches!(e.status, Some(403 | 404)) => return self.take_lost(p, "The seller turned this request down.", 3),
                Err(e) => return self.keep(p, None, format!("Waiting for the server ({}).", e.message)),
            };
            if sw["status"] == "declined" {
                let sig = sw["cancel_sig"].as_str().and_then(|s| hex::decode(s).ok()).unwrap_or_default();
                let Ok(tx) = p.taker.cancel(&p.pay_tx, &sig) else { return self.take_lost(p, "The seller declined, but its signature did not check out.", 3) };
                // Saved before it is sent, as the page does: a crash in between must not make the
                // bot take its own cancel for the seller's payout (review 9, R9-3).
                p.cancel_tx = Some(tx.clone());
                self.keep(p, Some(Phase::Cancelling), "The seller declined; the payment is on its way back.")?;
                a.broadcast(&tx);
                return Ok(());
            }
            if sw["locked"].is_null() {
                p.lost_votes = 0;
                return self.keep(p, None, "Waiting for the seller to lock.");
            }
            let Ok(locked) = serde_json::from_value::<Locked>(sw["locked"].clone()) else { return self.take_lost(p, "The seller's answer could not be read.", 3) };
            p.lost_votes = 0;
            let (have, need) = (b.tx(&locked.lock_b_tx.compute_txid())?.map_or(0, |s| s.confirmations), self.confirmations(p.terms.chain_b));
            if have < need {
                return self.keep(p, None, format!("The seller has locked: {have} of {need} confirmations."));
            }
            // Collecting shows the secret: only on a lock that checks out, in good time.
            let claims = match p.taker.claim_all(&locked, self.now()? as u32) {
                Ok(c) => c,
                Err(e) if permanent(&e) => return self.take_lost(p, &format!("The seller's lock cannot be collected safely ({e:?})."), 1),
                Err(e) => return Err(Error::Retry(format!("claim: {e:?}"))),
            };
            // Collecting shows the secret, so it must be able to confirm (deep review, 2026-12-05):
            // the claim's fees are the listing's rate times 1, 3 and 10. If even the top is not
            // twice today's rate, nothing is shown, and the payment comes back at its refund time.
            // The top is the highest claim actually built (a rung out of the fee range, or costing
            // over a tenth of the swap, is left out), by the fee it really pays (review 55).
            let going = b.fee_rate().map_err(|e| Error::Retry(format!("fee rate: {e}")))?;
            if top_claim_rate(&claims, p.terms.amount_b) < going.saturating_mul(2) {
                return self.take_lost(p, "Mining fees on the seller's chain have run past what this swap's claim could pay.", 1);
            }
            let script = p.taker.lock_b_script(locked.refund_b_time).map_err(|e| Error::Stop(format!("{e:?}")))?;
            let spk = script.to_p2wsh();
            let vout = locked.lock_b_tx.output.iter().position(|o| o.script_pubkey == spk).ok_or_else(|| Error::Stop("the seller's lock pays no lock".into()))?;
            p.lock_b = Some(LockB { tx: locked.lock_b_tx.clone(), vout: vout as u32, script, refund_time: locked.refund_b_time });
            p.claims = claims;
            self.keep(p, Some(Phase::Claiming), "Collecting.")?;
        }
        if p.phase == Phase::Claiming {
            let lb = p.lock_b.clone().ok_or_else(|| Error::Stop("claiming without a lock".into()))?;
            let (_, kt, ks) = p.taker.lock_a().map_err(|e| Error::Stop(format!("{e:?}")))?;
            let mut best: Option<chain::SeenTx> = None;
            for c in &p.claims {
                if let Some(s) = b.tx(&c.compute_txid()).ok().flatten() {
                    if best.as_ref().is_none_or(|x| s.confirmations > x.confirmations) {
                        best = Some(s);
                    }
                }
            }
            let have = best.as_ref().map_or(0, |s| s.confirmations);
            if have >= SETTLED {
                // What really arrived, after the claim's own fee (review 9, R9-2).
                p.got = best.as_ref().map(|s| s.tx.output.iter().map(|o| o.value.to_sat()).sum());
                p.claimed = best.map(|s| s.txid);
                return self.keep(p, Some(Phase::Done), "Done: the coins have arrived.");
            }
            let spent = b.lock_spends(&Lock { tx: lb.tx.clone(), vout: lb.vout, address: self.address(&lb.script.to_p2wsh())?, script: lb.script.clone(), kt, ks, owner: ks });
            // The seller's own refund, buried: nothing else ends this phase.
            if spent.claim.is_none() && spent.refund.as_ref().is_some_and(|r| r.confirmations >= SETTLED) {
                // And was paid the bot's payment as well (it had the secret from a claim that never
                // confirmed): that is a loss, and the end. It is booked (nothing arrived) and a
                // person is told; before, the record went back and forth between two phases for
                // ever, was never booked, and stopped every later take (deep review, 2026-12-05).
                let paid_out = a.lock_spends(&self.lock_a(p)?).claim.filter(|c| c.confirmations >= SETTLED && p.cancel_tx.as_ref().is_none_or(|t| t.compute_txid() != c.txid));
                if paid_out.is_some() {
                    p.got = Some(0);
                    self.keep(p, Some(Phase::Done), "Lost: the seller took its coins back and collected the payment as well.")?;
                    return Err(Error::Stop(format!("purchase {}: the seller refunded its lock and collected the bot's payment of {} sats of {:?}; nothing arrived. Booked as a loss", p.id, p.terms.amount_a, p.terms.chain_a)));
                }
                return self.take_lost(p, "The seller took its coins back first.", 1);
            }
            if p.claim_first.is_none() {
                // Before the secret is shown for the first time.
                if spent.refund.is_some() {
                    return self.take_lost(p, "The seller is taking its coins back.", 1);
                }
                let first = self.now()?;
                if first + protocol2::CLAIM_MARGIN_SECS as u64 > lb.refund_time as u64 {
                    return self.take_lost(p, "Too little time is left to collect safely.", 1);
                }
                p.claim_first = Some(first);
                self.keep(p, None, "Collecting.")?;
            }
            if have > 0 {
                return self.keep(p, None, format!("The coins are on their way ({have} of {SETTLED} confirmations)."));
            }
            // Once sent it is pushed until it is buried: the secret is out.
            let now = self.now().unwrap_or_else(|_| (self.clock)());
            b.pay_out_at(&p.claims, p.claim_first.unwrap_or(now), now, lb.refund_time as u64, CLAIM_BUMP_AFTER, CLAIM_BUMP_ALL_BEFORE)?;
            return self.keep(p, None, "The coins are on their way.");
        }
        if p.phase == Phase::Lost {
            self.take_refund(p)?;
        }
        Ok(())
    }
}
