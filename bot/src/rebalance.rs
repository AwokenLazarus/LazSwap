//! Keeping the two wallets in balance through the exchange, without a person.
//!
//! Mike (2026-12-02): all funds live in the two wallets (one XBT, one BTC). When one side runs
//! low, the bot sends coins of the heavy side to the exchange, trades them there, and withdraws
//! the proceeds to the other wallet. Coins are at the exchange only while in transit; at the end
//! of a batch everything there is withdrawn. One batch at a time, each step saved before the next.
//!
//! Safety:
//! - withdrawals go only to the bot's own two wallet addresses (they come from the wallet keys);
//!   the exchange's deposit addresses are pinned, and any other stops everything;
//! - every payment, order and withdrawal is saved as an intent BEFORE it is made. After a crash or
//!   an answer that never came, the bot looks for it at the exchange (an order by the bot's own
//!   name for it, a withdrawal by coin, amount and address) before asking again;
//! - the account is shared with Mike's own use: what it held when a batch began is never touched;
//! - orders never go past a limit set when the batch begins: `max_slip` from the mid, or, undoing
//!   the bot's own sales or purchases, as far as their price covers (`undo`);
//! - a standing balance at the exchange (Mike, 2026-12-06: "have liquidity for XBT and SPM on
//!   nonkyc that stays there, so that when trades are taken on lazswap, we can execute the inverse
//!   trade (for profit) immediately") is the bot's `float` there: small, capped, counted by the
//!   bot's own books and never by the account's balance. A `Hedge` batch trades out of it at once
//!   and brings the proceeds home; a `Topup` batch refills it from the wallet; a `Drain` batch
//!   brings what is beyond its target home. Without a target there is no float and none of these;
//! - every stage has a deadline that runs with or without a price. Pausing the bot ends trading
//!   and brings the coins home. Whatever cannot be finished ends in `Hold`, and a person is told.

use crate::exchange::{Balances, ExErr, Exchange, Side, SATS};
use crate::price::Level;
use bitcoin::{Transaction, Txid};
use lazswap_taker::sign::Chain as Coin;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dir {
    /// The XBT wallet is heavy: sell XBT for BTC.
    XbtToBtc,
    /// The BTC wallet is heavy: buy XBT with BTC.
    BtcToXbt,
}

impl Dir {
    pub fn source(self) -> Coin {
        match self {
            Dir::XbtToBtc => Coin::Xbt,
            Dir::BtcToXbt => Coin::Btc,
        }
    }
    pub fn side(self) -> Side {
        match self {
            Dir::XbtToBtc => Side::Sell,
            Dir::BtcToXbt => Side::Buy,
        }
    }
}

/// What a batch is (see the module's notes on the float). Older records are `Deposit`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    /// Wallet to exchange, trade, everything home.
    #[default]
    Deposit,
    /// Trades the float's source coin at once; the proceeds come home, what is unspent stays.
    Hedge,
    /// Wallet to exchange, to stay: the float's refill. No trade.
    Topup,
    /// Float to wallet: what is beyond the target comes home. No trade.
    Drain,
}

/// The standing balance and what may be hedged this round, in sats: (XBT, BTC).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Hedge {
    /// What the bot's books say it keeps at the exchange.
    pub float: (u64, u64),
    /// What it is meant to keep there.
    pub target: (u64, u64),
    /// XBT of the bot's own sales still open, to buy back; of its purchases, to sell: from the
    /// moment a swap is locked both ways (`buyer::unlocked` is left out).
    pub buy: u64,
    pub sell: u64,
}

#[derive(Debug, Clone)]
pub struct Cfg {
    /// The share of the total value (at mid) the XBT wallet should hold.
    pub target: f64,
    /// Rebalance when either wallet's share falls below this.
    pub low: f64,
    /// A fixed BTC float instead of a share (Mike, 2026-12-05): BTC is brought back to it when it
    /// is above 1.5 times it (buying XBT) or below half of it (selling XBT); `target` and `low` are
    /// then unused. `None`: the share rule.
    pub btc_float: Option<u64>,
    /// A batch moves at least and at most this much, in sats of XBT value. Small batches are
    /// eaten by the withdrawal fees; the pricing counts those fees against `min_batch`.
    pub min_batch: u64,
    pub max_batch: u64,
    /// XBT value rebalanced in 24 hours, at most.
    pub per_day: u64,
    /// No batch in that direction has finished yet: the first is at most `first_batch`, a small
    /// trial of the exchange's real answers before larger ones (review 8, review 9).
    pub first_xbt_to_btc: bool,
    pub first_btc_to_xbt: bool,
    pub first_batch: u64,
    /// Orders never go further than this from the mid when trading began.
    pub max_slip: f64,
    /// A mid that has moved this far since trading began ends the batch.
    pub max_move: f64,
    /// Seconds an order rests before the price steps towards the market.
    pub stage_secs: u64,
    /// Seconds: trading at most; waiting for a deposit to be credited; for a withdrawal to arrive.
    pub trade_secs: u64,
    pub deposit_secs: u64,
    pub withdraw_secs: u64,
    /// Seconds before a request whose answer never came, and which the exchange does not show, is
    /// taken as never made.
    pub lost_order_secs: u64,
    pub lost_withdrawal_secs: u64,
    /// The exchange's trade fee (for sizing a buy).
    pub trade_fee: f64,
    /// The smallest order worth placing, in sats of BTC.
    pub min_quote: u64,
    /// The float at the exchange and what to hedge with it; `None`: no float (as before).
    pub hedge: Option<Hedge>,
    /// A hedge is at least this much, in sats of XBT value; it trades for at most `hedge_secs`,
    /// and its order goes no further than `hedge_slip` from the mid (and never past `undo`'s price).
    /// Its first order rests just inside the spread for `hedge_rest_secs`; what that leaves is
    /// taken at the limit (Mike, 2026-12-06: "Resting order first").
    pub hedge_min: u64,
    pub hedge_secs: u64,
    pub hedge_slip: f64,
    pub hedge_rest_secs: u64,
}

impl Default for Cfg {
    fn default() -> Self {
        Cfg {
            target: 0.5,
            low: 0.35,
            btc_float: None,
            min_batch: SATS,
            max_batch: 3 * SATS,
            per_day: 9 * SATS,
            first_xbt_to_btc: true,
            first_btc_to_xbt: true,
            first_batch: SATS,
            max_slip: 0.015,
            max_move: 0.05,
            stage_secs: 600,
            trade_secs: 4 * 3600,
            deposit_secs: 8 * 3600,
            withdraw_secs: 6 * 3600,
            lost_order_secs: 180,
            lost_withdrawal_secs: 1800,
            trade_fee: 0.0025,
            min_quote: 2_000,
            hedge: None,
            // As `min_batch`: the price a hedge may pay (`undo`, `refill_keep`) spreads the fixed
            // fees over a batch of that size, so a smaller one could cost more than it may.
            hedge_min: SATS,
            hedge_secs: 1800,
            hedge_slip: 0.03,
            hedge_rest_secs: 300,
        }
    }
}

/// The exchange's deposit addresses, written once by the operator after checking them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pins {
    pub xbt: String,
    pub btc: String,
}

impl Pins {
    pub fn of(&self, c: Coin) -> &str {
        match c {
            Coin::Xbt => &self.xbt,
            Coin::Btc => &self.btc,
        }
    }
}

/// What the wallets hold, in sats: all of it, and the part free to send (confirmed, and not
/// backing a listing or a swap).
#[derive(Debug, Clone, Copy, Default)]
pub struct Wallets {
    pub xbt: u64,
    pub xbt_free: u64,
    pub btc: u64,
    pub btc_free: u64,
}

/// Whether to rebalance now, which way, and how much of the heavy coin to send (sats of it).
/// `done_today`: XBT value already rebalanced in the last 24 hours.
pub fn plan(w: Wallets, mid: f64, done_today: u64, cfg: &Cfg) -> Option<(Dir, u64)> {
    if !(mid.is_finite() && mid > 0.0) {
        return None;
    }
    let btc_as_xbt = w.btc as f64 / mid;
    let total = w.xbt as f64 + btc_as_xbt;
    if total <= 0.0 {
        return None;
    }
    let share_xbt = w.xbt as f64 / total;
    let (dir, excess_xbt_value) = if let Some(float) = cfg.btc_float {
        // The float: the excess BTC bought into XBT, the shortfall sold out of XBT, in XBT value.
        match crate::price::float_excess(w.btc, float) {
            e if e > 0 => (Dir::BtcToXbt, e as f64 / mid),
            e if e < 0 => (Dir::XbtToBtc, (-e) as f64 / mid),
            _ => return None,
        }
    } else if share_xbt > 1.0 - cfg.low {
        (Dir::XbtToBtc, w.xbt as f64 - cfg.target * total)
    } else if share_xbt < cfg.low {
        (Dir::BtcToXbt, btc_as_xbt - (1.0 - cfg.target) * total)
    } else {
        return None;
    };
    let room = cfg.per_day.saturating_sub(done_today);
    let free_value = match dir {
        Dir::XbtToBtc => w.xbt_free,
        Dir::BtcToXbt => (w.btc_free as f64 / mid) as u64,
    };
    let first = if dir == Dir::XbtToBtc { cfg.first_xbt_to_btc } else { cfg.first_btc_to_xbt };
    let most = if first { cfg.max_batch.min(cfg.first_batch) } else { cfg.max_batch };
    let value = (excess_xbt_value.max(0.0) as u64).min(most).min(room).min(free_value);
    if value < cfg.min_batch {
        return None;
    }
    Some((dir, match dir {
        Dir::XbtToBtc => value,
        Dir::BtcToXbt => (value as f64 * mid) as u64,
    }))
}

/// What the account already held when a batch began. The account is shared with Mike's own use
/// (he chose one API key, 2026-12-03): these coins are his, and are never traded or withdrawn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Base {
    pub xbt: u64,
    pub btc: u64,
    pub xbt_held: u64,
    pub btc_held: u64,
}

impl Base {
    fn of(b: &Balances) -> Base {
        Base { xbt: b.xbt.available, btc: b.btc.available, xbt_held: b.xbt.held, btc_held: b.btc.held }
    }
    /// The batch's own free coins: what is there beyond the baseline.
    fn ours(&self, b: &Balances, c: Coin) -> u64 {
        match c {
            Coin::Xbt => b.xbt.available.saturating_sub(self.xbt),
            Coin::Btc => b.btc.available.saturating_sub(self.btc),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Batch {
    /// Names the batch's orders and its ledger entries.
    pub id: String,
    pub dir: Dir,
    /// Sats of the source coin sent.
    pub sats: u64,
    /// Its value in sats of XBT, and the mid, when it began: what the day's cap and the ledger use.
    pub xbt_value: u64,
    pub mid: f64,
    /// Orders never go past this price.
    pub limit: f64,
    /// The mining fee of the payment to the exchange, in sats of the source coin: part of the cost.
    #[serde(default)]
    pub fee: u64,
    pub base: Base,
    pub started: u64,
    #[serde(default)]
    pub kind: Kind,
    /// A hedge buying XBT: the XBT it set out to buy. Its coins are sized for its limit, and would
    /// buy more at the lower price its first order rests at.
    #[serde(default)]
    pub want_xbt: Option<u64>,
}

/// An order the bot means to have on the book under the name `cid`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Resting {
    pub cid: String,
    pub xbt: u64,
    pub price: f64,
    /// When it was sent.
    pub at: u64,
    /// The exchange has been seen to have it.
    pub known: bool,
}

/// A withdrawal the bot means to have made.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ask {
    pub xbt: bool,
    pub sats: u64,
    /// When it was sent.
    pub at: u64,
    pub id: Option<String>,
    /// Withdrawals that already looked like this one before it was sent.
    pub before: Vec<String>,
    /// What the chain shows it paid to the bot's wallet.
    pub got: Option<u64>,
    /// Its chain transaction, once the exchange names one: the scoreboard tells by it whether
    /// the coins are already in the wallet (review 69, Kimi).
    #[serde(default)]
    pub txid: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub enum State {
    #[default]
    Idle,
    /// The payment to the exchange, signed and saved; sent until the exchange credits it.
    Depositing { b: Batch, tx: Transaction },
    Trading { b: Batch, at: u64, stage: u8, seq: u32, order: Option<Resting>, ending: bool },
    /// Trading is over: what the batch has at the exchange comes home.
    Settling { b: Batch, at: u64, asks: Vec<Ask> },
    /// A person looks. `was` is where it stood: `swapbot resume` goes on from there.
    Hold { why: String, at: u64, was: Box<State> },
}

/// The most the bot may keep at the exchange, whatever its target says (Mike, 2026-12-06:
/// "0.012 SPM + 1 XBT"): sats of XBT, of BTC.
pub const FLOAT_MOST: (u64, u64) = (SATS, 1_200_000);

/// The bot's own books of what it keeps at the exchange, in sats. The account is shared with its
/// owner, so the balance there says nothing of whose the coins are: the float is what top-ups put
/// there, less what hedges and drains took out. Each batch moves it once, by name.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Float {
    pub xbt: u64,
    pub btc: u64,
    /// The moves already made ("out-<batch>", "in-<batch>"): the newest few.
    #[serde(default)]
    pub applied: Vec<String>,
}

impl Float {
    pub fn pair(&self) -> (u64, u64) {
        (self.xbt, self.btc)
    }
    fn once(&mut self, name: String) -> bool {
        if self.applied.contains(&name) {
            return false;
        }
        self.applied.push(name);
        let n = self.applied.len();
        self.applied.drain(..n.saturating_sub(40));
        true
    }
    fn coin(&mut self, c: Coin) -> &mut u64 {
        if c == Coin::Xbt { &mut self.xbt } else { &mut self.btc }
    }
    /// A hedge or a drain takes its whole amount out of the float when it begins. True if the
    /// books changed (and must be saved before anything else is done).
    pub fn take(&mut self, b: &Batch) -> bool {
        if !matches!(b.kind, Kind::Hedge | Kind::Drain) || !self.once(format!("out-{}", b.id)) {
            return false;
        }
        let c = self.coin(b.dir.source());
        *c = c.saturating_sub(b.sats);
        true
    }
    /// A finished hedge gives back what it did not spend; a top-up adds what it brought.
    pub fn give(&mut self, d: &Done) -> bool {
        if !matches!(d.b.kind, Kind::Hedge | Kind::Topup) || !self.once(format!("in-{}", d.b.id)) {
            return false;
        }
        *self.coin(d.b.dir.source()) += d.kept.min(d.b.sats);
        true
    }
}

impl State {
    /// The batch under way, held or not.
    pub fn batch(&self) -> Option<&Batch> {
        match self {
            State::Idle => None,
            State::Depositing { b, .. } | State::Trading { b, .. } | State::Settling { b, .. } => Some(b),
            State::Hold { was, .. } => was.batch(),
        }
    }

    /// The withdrawals of a batch that is coming home: (is it XBT, sats, its chain transaction,
    /// whether the chain has shown it paid to the wallet).
    pub fn withdrawals(&self) -> Vec<(bool, u64, Option<&str>, bool)> {
        match self {
            State::Settling { asks, .. } => asks.iter().map(|a| (a.xbt, a.sats, a.txid.as_deref(), a.got.is_some())).collect(),
            State::Hold { was, .. } => was.withdrawals(),
            _ => Vec::new(),
        }
    }

    /// What the wallets are short of (sats of XBT, of BTC) less what a batch on the exchange is
    /// already fetching: a hedge or an ordinary batch buying XBT answers the XBT shortfall, one
    /// selling answers the BTC shortfall, and until it is home neither the wallets nor the
    /// position show it. A listing taken "to rebalance" meanwhile would buy the same coins twice
    /// (review 67, Kimi). That side's need is none while such a batch runs, held or not.
    pub fn need_less_incoming(&self, need: (u64, u64)) -> (u64, u64) {
        match self.batch().filter(|b| matches!(b.kind, Kind::Deposit | Kind::Hedge)).map(|b| b.dir) {
            Some(Dir::BtcToXbt) => (0, need.1),
            Some(Dir::XbtToBtc) => (need.0, 0),
            None => need,
        }
    }

    /// Wallet coins a payment to the exchange spends: nothing else may use them.
    /// Whether all the bot's coins are in its wallets (no batch away at the exchange). The loss
    /// pause counts only inventory beyond each coin's target when they are; while a batch is away
    /// in any state, what it holds where cannot be counted exactly (an unconfirmed withdrawal is
    /// already in the wallet, coins can still be at the exchange, an order may be part filled), so
    /// the whole open position counts (reviews 48, 49, 50).
    pub fn all_home(&self) -> bool {
        matches!(self, State::Idle)
    }

    pub fn coins(&self) -> Vec<(Txid, u32)> {
        match self {
            State::Depositing { tx, .. } => tx.input.iter().map(|i| (i.previous_output.txid, i.previous_output.vout)).collect(),
            State::Hold { was, .. } => was.coins(),
            _ => Vec::new(),
        }
    }

    /// The signed deposit this state still holds, held or not: (payment, coin, amount with fee).
    pub fn deposit(&self) -> Option<(&Transaction, Coin, u64)> {
        match self {
            State::Depositing { b, tx } => Some((tx, b.dir.source(), b.sats + b.fee)),
            State::Hold { was, .. } => was.deposit(),
            _ => None,
        }
    }

    /// After a person has looked: on from where it stood, with fresh deadlines.
    pub fn resume(self, now: u64) -> State {
        match self {
            State::Hold { was, .. } => match *was {
                State::Depositing { mut b, tx } => {
                    b.started = now;
                    State::Depositing { b, tx }
                }
                State::Trading { b, stage, seq, order, .. } => State::Trading { b, at: now, stage, seq, order, ending: true },
                State::Settling { b, asks, .. } => State::Settling { b, at: now, asks },
                other => other,
            },
            s => s,
        }
    }
}

/// A finished batch: what the chain shows came back to each wallet.
#[derive(Debug, Clone, PartialEq)]
pub struct Done {
    pub b: Batch,
    pub got_xbt: u64,
    pub got_btc: u64,
    /// Sats of the source coin that stay at the exchange as the bot's float: a hedge's unspent
    /// part, a top-up's whole amount. 0 for a batch that brings everything home.
    pub kept: u64,
}

/// Whether a finished batch traded at all: some of the other coin came back. A batch that came home
/// untraded gives back its own coin less the exchange's withdrawal fee, which is no trade.
pub fn traded(dir: Dir, got_xbt: u64, got_btc: u64) -> bool {
    match dir {
        Dir::XbtToBtc => got_btc > 0,
        Dir::BtcToXbt => got_xbt > 0,
    }
}

/// After a batch that traded nothing, how long until the next may start (Mike, 2026-12-05).
pub const PAUSE_AFTER_NOTHING: u64 = 6 * 3600;

/// The share of a finished batch that traded, 0 to 1: of the source coin sent, what did not come
/// back (a batch home untraded gets its own coin back less a withdrawal fee, which is no trade).
pub fn traded_share(dir: Dir, sats: u64, got_xbt: u64, got_btc: u64) -> f64 {
    if !traded(dir, got_xbt, got_btc) || sats == 0 {
        return 0.0;
    }
    let back = if dir == Dir::XbtToBtc { got_xbt } else { got_btc };
    (sats.saturating_sub(back) as f64 / sats as f64).clamp(0.0, 1.0)
}

/// When the next batch may start, given the newest finished one (the share of it that traded, and
/// when it ended): `None` if it may start now. A batch less than half traded is followed by the
/// pause, counted from its end (deep review: counted from its start, a batch that took seven hours
/// left none of it; one that traded a tenth skipped it). Older records without a share count as
/// traded.
pub fn waits_until(newest: Option<(Option<f64>, u64)>, now: u64) -> Option<u64> {
    let (share, ended) = newest?;
    (share.is_some_and(|s| s < 0.5) && now < ended + PAUSE_AFTER_NOTHING).then_some(ended + PAUSE_AFTER_NOTHING)
}

impl Done {
    /// What the batch cost, in sats of XBT at the mid it began at: fees, spread and slippage.
    pub fn cost_xbt(&self) -> i64 {
        let fee = if self.b.dir.source() == Coin::Xbt { self.b.fee as f64 } else { self.b.fee as f64 / self.b.mid };
        let kept = if self.b.dir.source() == Coin::Xbt { self.kept as f64 } else { self.kept as f64 / self.b.mid };
        (self.b.xbt_value as f64 + fee - self.got_xbt as f64 - self.got_btc as f64 / self.b.mid - kept).round() as i64
    }
}

/// What a round sees of the market.
#[derive(Debug, Clone, Copy)]
pub struct Market {
    pub bid: f64,
    pub ask: f64,
    pub mid: f64,
    /// The lowest price the bot may sell XBT at, the highest it may buy it back at, and the XBT sats
    /// the book trades within each.
    pub floor: f64,
    pub cap: f64,
    pub takes: u64,
    pub gives: u64,
    /// The most XBT that may be bought at `cap`, and sold at `floor` (see `undo`).
    pub buy_most: u64,
    pub sell_most: u64,
}

/// The open part of the bot's deals: `open` XBT sats of them, newest first, and the BTC sats they
/// were sold or bought for. None if nothing is open.
pub fn open_price(deals: &[(u64, u64)], open: u64) -> Option<(u64, f64)> {
    let (mut xbt, mut btc) = (0u64, 0.0);
    for (x, b) in deals {
        let take = (*x).min(open - xbt);
        btc += *b as f64 * take as f64 / (*x).max(1) as f64;
        xbt += take;
        if xbt == open {
            break;
        }
    }
    (xbt > 0).then_some((xbt, btc))
}

/// A finished batch as a deal of the bot's own (sold XBT?, XBT sats, BTC sats), so that the open
/// position and its prices come from one list (review 62, Kimi: the batches moved the open amount
/// while only the swaps gave its price, and a sale on the exchange was refilled at the price of
/// some other sale). `btc` is what the batch records: the BTC it brought in (a sale) or took (a
/// purchase), fees and all. A batch from before that was recorded is worked out from its ledger
/// entry (its cost in sats of XBT, and the mid it was valued at): a sale brought `(sold - cost)`
/// at the mid, less its payment's fee, which is not known and is left out (a little low, so the
/// refill is the stricter for it); a purchase took `(bought + cost)` at the mid. None when
/// nothing traded, or when neither is known: the open amount then has no price for that part and
/// nothing is bought or sold against it.
pub fn batch_deal(sold: u64, bought: u64, btc: Option<u64>, entry: Option<(i64, f64)>) -> Option<(bool, u64, u64)> {
    let (is_sale, xbt) = if sold > 0 { (true, sold) } else { (false, bought) };
    if xbt == 0 {
        return None;
    }
    let btc = match (btc, entry) {
        (Some(b), _) => b,
        (None, Some((cost, mid))) if mid.is_finite() && mid > 0.0 => {
            let x = if is_sale { xbt as f64 - cost as f64 } else { xbt as f64 + cost as f64 };
            (x.max(0.0) * mid) as u64
        }
        _ => return None,
    };
    Some((is_sale, xbt, btc))
}

/// The XBT a finished sale on the exchange took from the wallet: what was sent with its payment's
/// mining fee, less what came back unsold. The fee is part of what a buy-back must recover, as a
/// swap's lock fee is part of its deal (review 66, Kimi). 0 for a batch that traded nothing.
pub fn batch_sold(sats: u64, fee: u64, got_xbt: u64, traded: bool) -> u64 {
    if traded { (sats + fee).saturating_sub(got_xbt) } else { 0 }
}

/// What the open position would lose if it were undone at `mid` now, in sats of XBT: XBT sold
/// (`sold`) bought back dearer, or bought sold back cheaper. Zero when it would gain. This counts
/// towards the loss pause (review 9b, B9-1).
pub fn open_loss(deals: &[(u64, u64)], open: u64, sold: bool, mid: f64) -> u64 {
    let Some((xbt, btc)) = open_price(deals, open) else { return 0 };
    let now_btc = xbt as f64 * mid;
    let gap_btc = if sold { now_btc - btc } else { btc - now_btc };
    (gap_btc.max(0.0) / mid) as u64
}

/// How far a batch may go to undo the bot's own open position, and for how much XBT (review 8,
/// R8-1; review 9b, B9-1). `deals` (XBT sats, BTC sats), newest first, are the bot's sales of XBT
/// when `buying` back, or its purchases when selling; `open` XBT of them are not yet undone.
/// `levels` is the book's side the batch trades against, best first. The answer is the worst price
/// a taker order may reach, and how much: as much of `open` as the book within `band` gives at an
/// average no worse than the deals' own price, less (buying) or plus (selling) `keep` for the fees.
/// With a position open, never more, and never at today's price instead: when the book has moved
/// past the deals, the size is 0 and nothing starts. With nothing open: near the mid, any amount.
#[allow(clippy::too_many_arguments)]
pub fn undo(mid: f64, deals: &[(u64, u64)], open: u64, levels: &[Level], buying: bool, keep: f64, band: f64, cfg: &Cfg) -> (f64, u64) {
    let near = if buying { mid * (1.0 + cfg.max_slip) } else { mid * (1.0 - cfg.max_slip) };
    let Some((xbt, btc)) = open_price(deals, open) else {
        // A position open with no deal of known price behind it: nothing is undone, least of all
        // at today's price (review 66, Kimi). Only with nothing open is the answer "any amount".
        return (near, if open > 0 { 0 } else { u64::MAX });
    };
    let target = btc / xbt as f64 * if buying { 1.0 - keep } else { 1.0 + keep };
    let edge = if buying { mid * (1.0 + band) } else { mid * (1.0 - band) };
    let (mut q, mut last) = (0f64, near);
    for l in levels {
        let p = l.price;
        if (buying && p > edge) || (!buying && p < edge) || q >= xbt as f64 {
            break;
        }
        // Only levels that are themselves within the deals' own price (deep review, 2026-12-05):
        // the batch's limit is the worst of them, so whatever the book has become by the time the
        // deposit is credited, no fill is worse than break-even. (An average over the levels held
        // only for the book as it was at the start.)
        if (buying && p > target) || (!buying && p < target) {
            break;
        }
        q += (l.qty as f64).min(xbt as f64 - q);
        last = p;
    }
    if q < cfg.min_batch as f64 {
        return (near, 0);
    }
    (last, q as u64)
}

/// Coins on the shared account beyond what this batch can account for (deep review, 2026-12-05):
/// more of the source coin than it sent, or more of the other coin than its whole amount could
/// have fetched at a price a quarter better than its starting mid. The account is the owner's too;
/// a deposit or a filled order of theirs while the batch is away must never be traded or withdrawn
/// as the batch's. The answer is the reason to stop for a person.
pub fn stranger(b: &Batch, bal: &Balances) -> Option<String> {
    let (src, dst) = (b.dir.source(), if b.dir.source() == Coin::Xbt { Coin::Btc } else { Coin::Xbt });
    let have_src = b.base.ours(bal, src);
    if have_src > b.sats + b.sats / 1000 {
        return Some(format!("the exchange account holds {have_src} sats of {src:?} beyond its start, more than the {} this batch sent: coins it did not send are there", b.sats));
    }
    let most = match b.dir {
        Dir::XbtToBtc => b.sats as f64 * b.mid * 1.25,
        Dir::BtcToXbt => b.sats as f64 / (b.mid * 0.75),
    };
    let have_dst = b.base.ours(bal, dst);
    if b.mid > 0.0 && have_dst as f64 > most {
        return Some(format!("the exchange account holds {have_dst} sats of {dst:?} beyond its start, more than this batch could have fetched: coins it did not trade for are there"));
    }
    None
}

/// What the rebalancer needs of the bot besides the exchange.
pub trait Host {
    /// Keeps the state. It must be on disk before this returns: what follows relies on it.
    fn save(&self, s: &State) -> Result<(), String>;
    /// A signed payment from the wallet, not sent, and its mining fee.
    fn pay(&self, c: Coin, address: &str, sats: u64) -> Result<(Transaction, u64), String>;
    fn send(&self, c: Coin, tx: &Transaction);
    /// What a transaction the chain shows pays to the bot's own wallet of that coin.
    fn received(&self, c: Coin, txid: &str) -> Option<u64>;
    fn wallet(&self, c: Coin) -> String;
    fn deposit_pin(&self, c: Coin) -> String;
    fn log(&self, line: String);
}

const TICK: f64 = 0.000_000_01;

/// Passive at first, then the mid, then the touch, and at last whatever the limit allows.
fn order_price(dir: Dir, stage: u8, m: Market, limit: f64) -> f64 {
    match dir {
        Dir::XbtToBtc => {
            let p = match stage {
                0 => (m.ask - TICK).max(m.bid + TICK),
                1 => m.mid,
                2 => m.bid,
                _ => limit,
            };
            p.max(limit)
        }
        Dir::BtcToXbt => {
            let p = match stage {
                0 => (m.bid + TICK).min(m.ask - TICK),
                1 => m.mid,
                2 => m.ask,
                _ => limit,
            };
            p.min(limit)
        }
    }
}

/// Carries the rebalancing on by one step. `market`: None without a trustworthy price. `go`: false
/// while the bot is paused or must take no new risk: nothing starts, and trading ends. The state
/// returned is to be saved by the caller, after the finished batch (if any) has been booked.
#[allow(clippy::too_many_arguments)]
pub fn step(state: State, ex: &dyn Exchange, host: &dyn Host, w: Wallets, market: Option<Market>, done_today: u64, go: bool, now: u64, cfg: &Cfg) -> (State, Option<Done>) {
    let hold = |was: State, why: String| {
        host.log(format!("rebalance: ON HOLD: {why}"));
        (State::Hold { why, at: now, was: Box::new(was) }, None)
    };
    match state {
        // Nothing moves on hold, but an order still on the book is cancelled if it can be: its
        // price is from before the stop (deep review).
        State::Hold { ref was, .. } => {
            if let State::Trading { order: Some(o), .. } = &**was {
                if let Ok(Some(x)) = ex.find(&o.cid) {
                    if !x.closed {
                        if let Err(e) = ex.cancel(&x.id) {
                            host.log(format!("rebalance: on hold, cancelling {}: {e}", o.cid));
                        }
                    }
                }
            }
            (state, None)
        }
        State::Idle => {
            let Some(m) = market else { return (State::Idle, None) };
            let coin_of = |d: Dir| d.source();
            let of = |pair: (u64, u64), c: Coin| if c == Coin::Xbt { pair.0 } else { pair.1 };
            let value = |c: Coin, sats: u64| if c == Coin::Xbt { sats } else { (sats as f64 / m.mid) as u64 };
            // What to do, in this order: hedge out of the float; an ordinary batch from the
            // wallets; bring home what the float holds beyond its target; refill the float. A drain
            // needs no `go`: a pause, or a target taken away, still brings the coins home.
            let mut job: Option<(Kind, Dir, u64, f64)> = None;
            let mut want_xbt = None;
            if let (Some(h), true) = (cfg.hedge, go) {
                for (dir, want) in [(Dir::BtcToXbt, h.buy), (Dir::XbtToBtc, h.sell)] {
                    let c = coin_of(dir);
                    let float = of(h.float, c);
                    // Its order is marketable, and goes no further than the bot's own price for
                    // the deals it undoes (`undo`), nor far from the mid.
                    let (limit, depth) = match dir {
                        Dir::BtcToXbt => (m.cap.min(m.mid * (1.0 + cfg.hedge_slip)), m.gives.min(m.buy_most)),
                        Dir::XbtToBtc => (m.floor.max(m.mid * (1.0 - cfg.hedge_slip)), m.takes.min(m.sell_most)),
                    };
                    let xbt = want.min(depth).min(cfg.per_day.saturating_sub(done_today));
                    let sats = match dir {
                        Dir::BtcToXbt => ((xbt as f64 * limit * (1.0 + cfg.trade_fee)) as u64).min(float),
                        Dir::XbtToBtc => xbt.min(float),
                    };
                    if job.is_none() && value(c, sats) >= cfg.hedge_min {
                        job = Some((Kind::Hedge, dir, sats, limit));
                        want_xbt = (dir == Dir::BtcToXbt).then_some(xbt);
                    }
                }
            }
            if job.is_none() && go {
                if let Some((dir, sats)) = plan(w, m.mid, done_today, cfg) {
                    let c = dir.source();
                    // Nothing is sent that the book could not trade near the mid now: in a thin market the
                    // coins would only travel there and back, for the fees.
                    let depth = if dir == Dir::XbtToBtc { m.takes.min(m.sell_most) } else { m.gives.min(m.buy_most) };
                    if depth < cfg.min_batch {
                        host.log(format!("rebalance {dir:?}: wanted, but the exchange's book gives {depth} sats of XBT within the bot's price (a batch is at least {}); nothing sent", cfg.min_batch));
                    } else {
                        let v = value(c, sats);
                        let sats = if depth < v { (sats as f64 * (depth as f64 / v as f64)) as u64 } else { sats };
                        job = Some((Kind::Deposit, dir, sats, if dir == Dir::XbtToBtc { m.floor } else { m.cap }));
                    }
                }
            }
            if let (None, Some(h)) = (job, cfg.hedge) {
                for dir in [Dir::BtcToXbt, Dir::XbtToBtc] {
                    let c = coin_of(dir);
                    let (float, target) = (of(h.float, c), of(h.target, c));
                    // Beyond the target by more than a tenth of it (or any of it, with no target).
                    if job.is_none() && float > target + target / 10 && value(c, float - target) >= cfg.hedge_min / 5 {
                        job = Some((Kind::Drain, dir, float - target, 0.0));
                    }
                }
                for dir in [Dir::BtcToXbt, Dir::XbtToBtc] {
                    let c = coin_of(dir);
                    let (float, target) = (of(h.float, c), of(h.target, c));
                    // A fifth or more short: refilled from what the wallet has free beyond its own
                    // float (BTC), never from coins a listing or a swap has a claim to.
                    let spare = match c {
                        Coin::Xbt => w.xbt_free,
                        Coin::Btc => w.btc_free.min(w.btc.saturating_sub(cfg.btc_float.unwrap_or(0))),
                    };
                    let sats = target.saturating_sub(float).min(spare);
                    if job.is_none() && go && float + target / 5 <= target && value(c, sats) >= cfg.hedge_min / 5 && sats * 5 >= target.saturating_sub(float) {
                        job = Some((Kind::Topup, dir, sats, 0.0));
                    }
                }
            }
            let Some((kind, dir, sats, limit)) = job else { return (State::Idle, None) };
            let c = dir.source();
            let (addr, bal) = match (ex.deposit_address(c), ex.balances()) {
                (Ok(a), Ok(b)) => (a, b),
                (a, b) => {
                    host.log(format!("rebalance: the exchange cannot be read ({:?} {:?}); later", a.err(), b.err()));
                    return (State::Idle, None);
                }
            };
            // Mike's own open orders could fill during the batch and look like its proceeds: no batch
            // starts while the account has any (review 8, R8-2).
            if bal.xbt.held > 0 || bal.btc.held > 0 {
                host.log("rebalance: the exchange account has open orders; no batch starts until it has none".into());
                return (State::Idle, None);
            }
            let xbt_value = value(c, sats);
            let id = format!("{now:x}");
            if matches!(kind, Kind::Hedge | Kind::Drain) {
                // Out of the float: the coins are there already. The batch's baseline is the
                // account less its own amount, so that exactly that much is its own. If the account
                // holds less than the books say, nothing starts and a person is told.
                let mut base = Base::of(&bal);
                let there = if c == Coin::Xbt { &mut base.xbt } else { &mut base.btc };
                if *there < sats {
                    return hold(State::Idle, format!("the exchange account holds {} sats of {c:?}, less than the {sats} of the bot's float this batch would use", *there));
                }
                *there -= sats;
                let b = Batch { id, dir, sats, xbt_value, mid: m.mid, limit, fee: 0, base, started: now, kind, want_xbt: if kind == Kind::Hedge { want_xbt } else { None } };
                let next = if kind == Kind::Hedge {
                    host.log(format!("rebalance {dir:?}: hedging {xbt_value} sats of XBT value out of the float at the exchange, no further than {limit:.8}"));
                    // Its first order rests just inside the spread (stage 0); what is left after
                    // `hedge_rest_secs` is taken at the limit (stage 3).
                    State::Trading { b, at: now, stage: 0, seq: 0, order: None, ending: false }
                } else {
                    host.log(format!("rebalance: bringing {sats} sats of {c:?} home from the float at the exchange"));
                    State::Settling { b, at: now, asks: Vec::new() }
                };
                if let Err(e) = host.save(&next) {
                    host.log(format!("rebalance: the record cannot be saved ({e}); nothing started"));
                    return (State::Idle, None);
                }
                return (next, None);
            }
            if addr != host.deposit_pin(c) {
                return hold(State::Idle, format!("the exchange's {c:?} deposit address is {addr}, not the pinned {}", host.deposit_pin(c)));
            }
            let (tx, fee) = match host.pay(c, &addr, sats) {
                Ok(x) => x,
                Err(e) => {
                    host.log(format!("rebalance: no payment could be made ({e}); later"));
                    return (State::Idle, None);
                }
            };
            let b = Batch { id, dir, sats, xbt_value, mid: m.mid, limit, fee, base: Base::of(&bal), started: now, kind, want_xbt: None };
            host.log(format!("rebalance {dir:?}: sending {sats} sats of {c:?} to the exchange ({}){}", tx.compute_txid(), if kind == Kind::Topup { ", to stay there as the float" } else { "" }));
            let next = State::Depositing { b, tx: tx.clone() };
            if let Err(e) = host.save(&next) {
                host.log(format!("rebalance: the record cannot be saved ({e}); nothing sent"));
                return (State::Idle, None);
            }
            host.send(c, &tx);
            (next, None)
        }
        State::Depositing { b, tx } => {
            let c = b.dir.source();
            match ex.balances() {
                // More of the source coin than the batch sent: coins it did not send have arrived
                // on the shared account. Nothing of them is traded; a person checks (deep review).
                Ok(bal) if stranger(&b, &bal).is_some() => {
                    let why = stranger(&b, &bal).unwrap_or_default();
                    return hold(State::Depositing { b, tx }, why);
                }
                // The exchange takes no deposit fee; a hair is allowed for rounding.
                Ok(bal) if b.base.ours(&bal, c) + b.sats / 1000 >= b.sats => {
                    host.log(format!("rebalance {:?}: the deposit is credited", b.dir));
                    if b.kind == Kind::Topup {
                        // It stays: the float's refill. The caller adds it to the books.
                        let kept = b.sats;
                        return (State::Idle, Some(Done { b, got_xbt: 0, got_btc: 0, kept }));
                    }
                    return (State::Trading { b, at: now, stage: 0, seq: 0, order: None, ending: !go }, None);
                }
                Ok(_) => {}
                Err(e) => host.log(format!("rebalance: balances: {e}")),
            }
            if now.saturating_sub(b.started) > cfg.deposit_secs {
                let why = format!("the deposit {} of {} sats was not credited in time", tx.compute_txid(), b.sats);
                return hold(State::Depositing { b, tx }, why);
            }
            // Sent again until credited: a broadcast may have been lost. The same transaction, so it
            // can only ever pay once.
            host.send(c, &tx);
            (State::Depositing { b, tx }, None)
        }
        State::Trading { b, at, stage, seq, order, ending } => {
            let moved = market.is_some_and(|m| (m.mid / b.mid - 1.0).abs() > cfg.max_move);
            let late = now.saturating_sub(at) > if b.kind == Kind::Hedge { cfg.hedge_secs } else { cfg.trade_secs };
            let ending = ending || !go || moved || late;
            let keep = |order: Option<Resting>| State::Trading { b: b.clone(), at, stage, seq, order, ending };
            if now.saturating_sub(at) > cfg.trade_secs + cfg.withdraw_secs {
                // One more try to take the order off the book before stopping for a person: it must
                // not rest there, at a price hours old, while nobody looks (deep review).
                if let Some(o) = &order {
                    if let Ok(Some(x)) = ex.find(&o.cid) {
                        if !x.closed {
                            if let Err(e) = ex.cancel(&x.id) {
                                host.log(format!("rebalance: cancelling {}: {e}", o.cid));
                            }
                        }
                    }
                }
                return hold(keep(order), "an order could not be closed, or the exchange could not be read, in time".into());
            }
            if let Some(mut o) = order {
                return match ex.find(&o.cid) {
                    Err(e) => {
                        host.log(format!("rebalance: order {}: {e}", o.cid));
                        (keep(Some(o)), None)
                    }
                    Ok(None) if o.known => {
                        // The lists may be short: an order once seen and now in none of them.
                        host.log(format!("rebalance: order {} is no longer shown", o.cid));
                        (keep(Some(o)), None)
                    }
                    // Never shown: it was not made, once there has been time for it to appear.
                    Ok(None) if now.saturating_sub(o.at) > cfg.lost_order_secs => (keep(None), None),
                    Ok(None) => (keep(Some(o)), None),
                    Ok(Some(x)) if x.closed => {
                        host.log(format!("rebalance {:?}: order at {:.8} closed, {} sats of XBT filled", b.dir, o.price, x.executed));
                        // Unfilled (in part or whole) steps the price on. NonKYC reports a
                        // cancelled order's `remainQuantity` as 0, so what was filled against what
                        // was asked is the test, not `remaining` (live 2026-12-04: three cancelled
                        // 3 XBT orders left the batch at stage 0, never nearer the bids).
                        // A hedge goes from its resting order straight to its limit.
                        let stage = if x.executed >= o.xbt { stage } else if b.kind == Kind::Hedge { 3 } else { (stage + 1).min(3) };
                        (State::Trading { b: b.clone(), at, stage, seq, order: None, ending }, None)
                    }
                    Ok(Some(x)) => {
                        o.known = true;
                        // Off the book when trading ends, when the price is due to step, or when
                        // there is no price to judge it by. It counts as closed only once the
                        // exchange shows it so.
                        let rest = if b.kind == Kind::Hedge && stage < 3 { cfg.hedge_rest_secs } else { cfg.stage_secs };
                        if ending || market.is_none() || now.saturating_sub(o.at) > rest {
                            if let Err(e) = ex.cancel(&x.id) {
                                host.log(format!("rebalance: cancelling {}: {e}", o.cid));
                            }
                        }
                        (keep(Some(o)), None)
                    }
                };
            }
            if ending {
                host.log(format!("rebalance {:?}: trading is over ({}); bringing the coins home", b.dir, if moved { "the market has moved" } else if late { "out of time" } else { "stopped" }));
                return (State::Settling { b, at: now, asks: Vec::new() }, None);
            }
            let Some(m) = market else { return (keep(None), None) };
            let bal = match ex.balances() {
                Ok(x) => x,
                Err(e) => {
                    host.log(format!("rebalance: balances: {e}"));
                    return (keep(None), None);
                }
            };
            if bal.xbt.held > b.base.xbt_held || bal.btc.held > b.base.btc_held {
                return (keep(None), None); // a closed order's coins are still being released
            }
            if let Some(why) = stranger(&b, &bal) {
                return hold(keep(None), why);
            }
            let price = order_price(b.dir, stage, m, b.limit);
            let xbt = match b.dir {
                Dir::XbtToBtc => b.base.ours(&bal, Coin::Xbt),
                Dir::BtcToXbt => (b.base.ours(&bal, Coin::Btc) as f64 / (price * (1.0 + cfg.trade_fee))) as u64,
            };
            // A hedge buys no more XBT than it set out to, whatever its coins would buy at this price.
            let xbt = b.want_xbt.map_or(xbt, |want| xbt.min(want.saturating_sub(b.base.ours(&bal, Coin::Xbt))));
            // Whole 0.0001 XBT, as the exchange takes them.
            let xbt = xbt / 10_000 * 10_000;
            if (xbt as f64 * price) < cfg.min_quote as f64 {
                host.log(format!("rebalance {:?}: traded; bringing the coins home", b.dir));
                return (State::Settling { b, at: now, asks: Vec::new() }, None);
            }
            let o = Resting { cid: format!("lazswap-bot-{}-{seq}", b.id), xbt, price, at: now, known: false };
            let next = State::Trading { b: b.clone(), at, stage, seq: seq + 1, order: Some(o.clone()), ending };
            if let Err(e) = host.save(&next) {
                host.log(format!("rebalance: the record cannot be saved ({e}); no order placed"));
                return (keep(None), None);
            }
            match ex.place(&o.cid, b.dir.side(), xbt, price) {
                Ok(()) => host.log(format!("rebalance {:?}: {:?} {xbt} sats of XBT at {price:.8} (stage {stage}, mid {:.8})", b.dir, b.dir.side(), m.mid)),
                Err(ExErr::Refused(e)) => {
                    host.log(format!("rebalance: the order was refused ({e})"));
                    return (State::Trading { b, at, stage, seq: seq + 1, order: None, ending }, None);
                }
                // It may be there: the next round looks for it by name.
                Err(e) => host.log(format!("rebalance: the order: {e}")),
            }
            (next, None)
        }
        State::Settling { b, at, mut asks } => {
            let late = now.saturating_sub(at) > cfg.withdraw_secs;
            let c_of = |xbt: bool| if xbt { Coin::Xbt } else { Coin::Btc };
            let mut trouble = String::new();
            // 1. Every withdrawal already sent: found, and followed to the bot's wallet.
            if asks.iter().any(|a| a.got.is_none()) {
                let list = match ex.withdrawals() {
                    Ok(l) => l,
                    Err(e) => {
                        host.log(format!("rebalance: withdrawals: {e}"));
                        let s = State::Settling { b, at, asks };
                        return if late { hold(s, format!("the withdrawals could not be read in time ({e})")) } else { (s, None) };
                    }
                };
                let taken: Vec<String> = asks.iter().filter_map(|a| a.id.clone()).collect();
                for a in asks.iter_mut().filter(|a| a.got.is_none()) {
                    let c = c_of(a.xbt);
                    let row = match &a.id {
                        Some(id) => list.iter().find(|x| &x.id == id),
                        None => list.iter().find(|x| x.coin == c && x.sats == a.sats && x.address == host.wallet(c) && !a.before.contains(&x.id) && !taken.contains(&x.id)),
                    };
                    if let Some(x) = row {
                        a.id = Some(x.id.clone());
                        a.txid = x.txid.clone().or(a.txid.take());
                        a.got = x.txid.as_deref().and_then(|t| host.received(c, t)).filter(|g| *g > 0);
                    }
                }
                // Sent, never answered and never shown: not made, after a good while.
                asks.retain(|a| a.id.is_some() || now.saturating_sub(a.at) <= cfg.lost_withdrawal_secs);
            }
            // 2. What the batch still has there, one coin at a time.
            if asks.iter().all(|a| a.id.is_some()) {
                match ex.balances() {
                    Err(e) => trouble = e.to_string(),
                    Ok(bal) if bal.xbt.held > b.base.xbt_held || bal.btc.held > b.base.btc_held => trouble = "coins are still held by an order".into(),
                    // Nothing is withdrawn that the batch cannot account for (deep review).
                    Ok(bal) if stranger(&b, &bal).is_some() => {
                        let why = stranger(&b, &bal).unwrap_or_default();
                        return hold(State::Settling { b, at, asks }, why);
                    }
                    Ok(bal) => {
                        for xbt in [true, false] {
                            let c = c_of(xbt);
                            if asks.iter().any(|a| a.xbt == xbt) {
                                continue; // one withdrawal of each coin a batch
                            }
                            // A hedge's unspent source coin stays at the exchange: it is the float.
                            if b.kind == Kind::Hedge && c == b.dir.source() {
                                continue;
                            }
                            let fee = match ex.withdraw_fee(c) {
                                Ok(f) => f,
                                Err(e) => {
                                    trouble = e.to_string();
                                    continue;
                                }
                            };
                            let have = b.base.ours(&bal, c);
                            if have <= fee * 2 {
                                continue;
                            }
                            let (sats, to) = (have - fee, host.wallet(c));
                            let before = match ex.withdrawals() {
                                Ok(l) => l.into_iter().filter(|x| x.coin == c && x.sats == sats && x.address == to).map(|x| x.id).collect(),
                                Err(e) => {
                                    trouble = e.to_string();
                                    continue;
                                }
                            };
                            asks.push(Ask { xbt, sats, at: now, id: None, before, got: None, txid: None });
                            if let Err(e) = host.save(&State::Settling { b: b.clone(), at, asks: asks.clone() }) {
                                asks.pop();
                                trouble = format!("the record cannot be saved ({e})");
                                break;
                            }
                            match ex.withdraw(c, sats, &to) {
                                Ok(id) => {
                                    host.log(format!("rebalance {:?}: withdrawing {sats} sats of {c:?} to the bot's wallet {to} ({id})", b.dir));
                                    asks.last_mut().expect("just added").id = Some(id);
                                }
                                Err(ExErr::Refused(e)) => {
                                    asks.pop();
                                    trouble = format!("the {c:?} withdrawal was refused: {e}");
                                }
                                Err(e) => trouble = e.to_string(),
                            }
                            // Saved by the caller before anything else is asked for.
                            break;
                        }
                        // 3. All home: nothing of the batch is left there, and every withdrawal has arrived.
                        if trouble.is_empty() && asks.iter().all(|a| a.got.is_some()) {
                            let sum = |xbt: bool| asks.iter().filter(|a| a.xbt == xbt).filter_map(|a| a.got).sum::<u64>();
                            // No more than it began with: a hedge keeps what it did not spend.
                            let kept = if b.kind == Kind::Hedge { b.base.ours(&bal, b.dir.source()).min(b.sats) } else { 0 };
                            let done = Done { b: b.clone(), got_xbt: sum(true), got_btc: sum(false), kept };
                            // Half of it missing is not a fee.
                            if done.cost_xbt() > b.xbt_value as i64 / 2 {
                                let why = format!("only {} sats of XBT and {} of BTC came back of {} XBT value", done.got_xbt, done.got_btc, b.xbt_value);
                                return hold(State::Settling { b, at, asks }, why);
                            }
                            host.log(format!("rebalance {:?}: done; back in the wallets: {} sats of XBT, {} of BTC", b.dir, done.got_xbt, done.got_btc));
                            return (State::Idle, Some(done));
                        }
                    }
                }
            }
            if !trouble.is_empty() {
                host.log(format!("rebalance: bringing the coins home: {trouble}"));
            }
            let s = State::Settling { b, at, asks };
            if late {
                return hold(s, if trouble.is_empty() { "the withdrawals have not arrived in time".into() } else { trouble });
            }
            (s, None)
        }
    }
}
