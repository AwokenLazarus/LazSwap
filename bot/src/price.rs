//! What the bot asks and offers, from the NonKYC XBT/BTC book (BTCB2/BTC until NonKYC renamed it on 2026-12-02). Pure: no network, no clock
//! of its own. Amounts are in sats, prices in BTC per XBT.
//!
//! Mike's rules this keeps:
//! - never quote below cost: the price covers the worst-case refill for that size (the book
//!   walked for the whole amount, not its best price), exchange and withdrawal fees, the
//!   swap's own mining fees up to the `guard_bump` rung of the payout ladder (Mike, 2026-12-01:
//!   the 3x rung; a payout that needs the 10x rung can cost a few dollars, which the daily loss
//!   limit counts), and the margin;
//! - stay out rather than guess: a stale, thin, wide or paused book, or an exchange that is
//!   not taking deposits or paying out, means no quote on that side;
//! - quotes lean with stock, so that users refill what is running low.

use serde::Deserialize;

pub const SATS: u64 = 100_000_000;

/// The swap's transactions as the bot pays for them (vbytes). The deposit funding and lock B
/// come out of the bot's coin B; the payout arrives on chain A less its fee.
/// A payment to the exchange: at most four inputs and two outputs (swapbot `Hands::pay`), as a lock.
pub const VB_DEPOSIT: u64 = 357;
/// Lock B with as many inputs as it may have (seller::MAX_LOCK_INPUTS, 4): 153 + 3 x 68.
pub const VB_LOCK: u64 = 357;
pub const VB_PAYOUT: u64 = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// The bot gives XBT (chain B) and is paid BTC (chain A).
    SellXbt,
    /// The bot gives BTC (chain B) and is paid XBT (chain A).
    BuyXbt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XbtRefill {
    /// XBT stock comes back from pool income, valued at mid.
    Pool,
    /// XBT is bought back on NonKYC.
    Book,
}

#[derive(Debug, Clone)]
pub struct Config {
    /// Margin over every cost (Mike: 2% on 2026-12-01, 1.5% on 2026-12-02).
    pub spread: f64,
    /// NonKYC trade fee. CHECK against the account's real rate.
    pub trade_fee: f64,
    /// Walk the book no further than this from mid: what is listed, the exchange can refill within it
    /// and the price covers it (Mike, 2026-12-03: 6%; a thin book makes it dear, not absent).
    pub max_impact: f64,
    /// Seconds.
    pub max_book_age: u64,
    /// Best ask over best bid, as a fraction of mid.
    pub max_book_spread: f64,
    /// The smallest rebalancing batch, in sats of XBT (rebalance.rs `min_batch`). A swap carries
    /// the share of one batch's fixed costs (the exchange's withdrawal fee, the deposit's mining
    /// fee) that its size is of this: the whole of them at or above it.
    pub batch_xbt: u64,
    /// Up to this much added when a side's stock is low.
    pub skew: f64,
    pub xbt_refill: XbtRefill,
    /// The payout ladder's rung (fee multiple) at which a quote still loses nothing.
    pub guard_bump: u64,
    /// Margin over the mid for a swap the wallets absorb without a refill (Mike, 2026-12-03: 4%).
    pub absorb_margin: f64,
    /// A swap is absorbed only if the giving wallet keeps at least this share of the total value
    /// afterwards (the rebalancer's `low`, 35%): no batch is needed to undo it.
    pub absorb_floor: f64,
}

impl Default for Config {
    fn default() -> Self {
        Config { spread: 0.015, trade_fee: 0.0025, max_impact: 0.06, max_book_age: 120, max_book_spread: 0.03, batch_xbt: SATS, skew: 0.02, xbt_refill: XbtRefill::Book, guard_bump: 3, absorb_margin: 0.04, absorb_floor: 0.35 }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NoQuote(pub String);

impl std::fmt::Display for NoQuote {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoQuote {}

fn no<T>(why: impl Into<String>) -> Result<T, NoQuote> {
    Err(NoQuote(why.into()))
}

/// The book as NonKYC sends it.
#[derive(Debug, Clone, Deserialize)]
pub struct RawBook {
    /// Milliseconds.
    pub timestamp: u64,
    pub bids: Vec<RawLevel>,
    pub asks: Vec<RawLevel>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RawLevel {
    pub price: String,
    pub quantity: String,
}

/// The market's flags, as NonKYC sends them.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Market {
    pub is_active: bool,
    pub is_paused: bool,
    pub pause_buys: bool,
    pub pause_sells: bool,
}

/// One asset as NonKYC sends it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Asset {
    /// In whole coins, as text.
    pub withdraw_fee: String,
    pub deposit_active: bool,
    pub withdrawal_active: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Level {
    pub price: f64,
    pub qty: u64,
}

#[derive(Debug, Clone)]
pub struct Book {
    pub bids: Vec<Level>,
    pub asks: Vec<Level>,
    pub mid: f64,
    pub pause_buys: bool,
    pub pause_sells: bool,
}

/// The book checked and turned into numbers. `now` in Unix seconds.
pub fn read_book(raw: &RawBook, market: &Market, now: u64, cfg: &Config) -> Result<Book, NoQuote> {
    let side = |rows: &[RawLevel]| -> Vec<Level> {
        rows.iter()
            .filter_map(|r| {
                let price: f64 = r.price.parse().ok()?;
                let qty: f64 = r.quantity.parse().ok()?;
                let qty = (qty * SATS as f64).round();
                (price.is_finite() && price > 0.0 && qty.is_finite() && qty > 0.0).then_some(Level { price, qty: qty as u64 })
            })
            .collect()
    };
    let mut bids = side(&raw.bids);
    let mut asks = side(&raw.asks);
    bids.sort_by(|x, y| y.price.total_cmp(&x.price));
    asks.sort_by(|x, y| x.price.total_cmp(&y.price));
    if bids.is_empty() || asks.is_empty() {
        return no("the book is empty on one side");
    }
    let age = now.saturating_sub(raw.timestamp / 1000);
    if raw.timestamp / 1000 > now + 60 || age > cfg.max_book_age {
        return no(format!("the book is {age} s old"));
    }
    if market.is_paused || !market.is_active {
        return no("the market is paused");
    }
    if asks[0].price <= bids[0].price {
        return no("the book is crossed");
    }
    let mid = (bids[0].price + asks[0].price) / 2.0;
    if (asks[0].price - bids[0].price) / mid > cfg.max_book_spread {
        return no("the book's spread is too wide");
    }
    Ok(Book { bids, asks, mid, pause_buys: market.pause_buys, pause_sells: market.pause_sells })
}

fn within(price: f64, mid: f64, max_impact: f64, bids: bool) -> bool {
    if bids {
        price >= mid * (1.0 - max_impact)
    } else {
        price <= mid * (1.0 + max_impact)
    }
}

/// What `qty` sats of XBT fetch (bids) or cost (asks), in sats of BTC, walking no further than
/// `max_impact` from mid. Refuses if the book cannot take that much within it.
pub fn walk(levels: &[Level], qty: u64, mid: f64, max_impact: f64, bids: bool) -> Result<f64, NoQuote> {
    let (mut left, mut btc) = (qty, 0.0);
    for l in levels {
        if !within(l.price, mid, max_impact, bids) {
            break;
        }
        let take = left.min(l.qty);
        btc += take as f64 * l.price;
        left -= take;
        if left == 0 {
            return Ok(btc);
        }
    }
    no(format!("the book holds less than {} XBT within {}% of mid", qty as f64 / SATS as f64, max_impact * 100.0))
}

/// One side of the book after `taken` sats of XBT have been filled from its best levels: what is
/// left for the next order. The bot's listings on one side draw on the same book, so each is
/// priced off what the ones before it leave (Mike, 2026-12-02: what is listed must be what the
/// exchange can actually take).
pub fn after(levels: &[Level], taken: u64) -> Vec<Level> {
    let mut left = taken;
    let mut out = Vec::with_capacity(levels.len());
    for l in levels {
        if left >= l.qty {
            left -= l.qty;
        } else {
            out.push(Level { price: l.price, qty: l.qty - left });
            left = 0;
        }
    }
    out
}

/// The most XBT the book holds on one side within `max_impact` of mid.
pub fn depth(levels: &[Level], mid: f64, max_impact: f64, bids: bool) -> u64 {
    levels.iter().take_while(|l| within(l.price, mid, max_impact, bids)).map(|l| l.qty).sum()
}

/// Extra margin when the stock the bot gives is below its target: 0 at or above target, up to
/// `cfg.skew` when empty.
pub fn skew(have: u64, target: u64, cfg: &Config) -> f64 {
    if target == 0 || have >= target {
        return 0.0;
    }
    cfg.skew * (1.0 - have as f64 / target as f64)
}

#[derive(Debug, Clone)]
pub struct Assets {
    pub btc: Asset,
    pub xbt: Asset,
}

/// Fee rates the swap would be signed at, in sat/kvB.
#[derive(Debug, Clone, Copy)]
pub struct Fees {
    pub btc: u64,
    pub xbt: u64,
}

/// Stock of the coin the bot gives, in its own sats.
#[derive(Debug, Clone, Copy, Default)]
pub struct Stock {
    pub have: u64,
    /// This coin's target (price::targets): the fixed float for BTC, the rest for XBT. 0: nothing is absorbed.
    pub target: u64,
    /// What the listings on this side priced before this one could take from `have` if all were
    /// taken: they are counted before this one is absorbed.
    pub committed: u64,
    /// The least this coin's wallet keeps after a swap is absorbed. 0: `absorb_floor` of twice
    /// `target` (35% of the total when the target is half), as before the fixed float.
    pub floor: u64,
}

/// What a refill batch costs, as a share of its value, at the smallest batch (`batch` XBT sats,
/// where fixed fees weigh most): the trade fee, the exchange's withdrawal fee for the coin brought
/// home, the deposit's mining fee, and `safety` on top. `buying` XBT back (after the bot sold XBT):
/// XBT is withdrawn and BTC deposited; selling XBT (after it bought): the other way. Used as the
/// `keep` of `rebalance::undo`, so that undoing a deal never costs more than the deal brought in
/// and every round trip leaves both coins at least where they were (Mike's goal, 2026-12-04).
pub fn refill_keep(buying: bool, mid: f64, batch: u64, trade_fee: f64, assets: &Assets, fees: Fees, safety: f64) -> Result<f64, NoQuote> {
    if !(mid.is_finite() && mid > 0.0) || batch == 0 {
        return no("no price");
    }
    let value_btc = batch as f64 * mid;
    let fixed_btc = if buying {
        coin_sats(&assets.xbt.withdraw_fee)? as f64 * mid + vb(fees.btc, VB_DEPOSIT) as f64
    } else {
        coin_sats(&assets.btc.withdraw_fee)? as f64 + vb(fees.xbt, VB_DEPOSIT) as f64 * mid
    };
    Ok(trade_fee + fixed_btc / value_btc + safety)
}

/// A quote for a swap the bot's wallets absorb: the giving wallet keeps at least `absorb_floor` of
/// the total value even if this and every listing before it on the same side are taken, so no
/// rebalancing batch is needed to undo it, and the price is the mid with `absorb_margin` (and the
/// stock skew) over the swap's own mining fees. None when the swap would need a refill (Mike,
/// 2026-12-03: "we should offer both directions"; the book rule stays for those).
/// The bot's fixed BTC float (Mike, 2026-12-05: "hold a fixed amount of SPM and the bot trades to
/// maintain that fixed supply of SPM while increasing its supply of XBT"): it keeps this much BTC
/// to trade both ways and holds everything else as XBT, so its profit is counted, and kept, in XBT.
/// 0.01 BTC since 2026-12-06 (Mike: "Hold less SPM"; it was 0.02): the buy bids it backs had bought
/// 0.5 XBT in all, the buy-backs now happen on the exchange, and BTC held is XBT not held.
pub const BTC_FLOAT: u64 = 1_000_000;
/// The float is at most this share of the bot's whole value.
pub const FLOAT_MOST: f64 = 0.3;
/// The float's band: between these multiples of it the BTC wallet is "at the float". Inside, no
/// batch on the exchange starts and nothing counts as held beyond target (one rule for both:
/// review 53 found the rebalancer resting where the loss guard was still counting).
pub const FLOAT_BAND: (f64, f64) = (0.5, 1.5);

/// How far the BTC wallet is from the float, in BTC sats: positive above the band (BTC to turn
/// into XBT), negative below it (BTC short), zero inside it.
pub fn float_excess(btc: u64, float: u64) -> i128 {
    let (lo, hi) = (float as f64 * FLOAT_BAND.0, float as f64 * FLOAT_BAND.1);
    if (btc as f64) > hi || (btc as f64) < lo { btc as i128 - float as i128 } else { 0 }
}

/// Each coin's target and floor, from the total value of both wallets in XBT sats and the mid:
/// `((xbt target, xbt floor), (btc target, btc floor))`. BTC aims at the float (never more than
/// the whole), and keeps at least half of it; XBT aims at the rest, and keeps at least
/// `absorb_floor` of the total. With no price, nothing (no target: nothing is absorbed).
pub fn targets(total_xbt: f64, mid: f64, cfg: &Config) -> ((u64, u64), (u64, u64)) {
    if !(mid.is_finite() && mid > 0.0 && total_xbt.is_finite() && total_xbt > 0.0) {
        return ((0, 0), (0, 0));
    }
    // Never more than FLOAT_MOST of the whole: a small bot, or a low XBT price, must not turn the
    // float into nearly everything and leave no XBT to sell (deep review, 2026-12-05).
    let btc = (BTC_FLOAT as f64).min(total_xbt * mid * FLOAT_MOST);
    let xbt = (total_xbt - btc / mid).max(0.0);
    ((xbt as u64, (total_xbt * cfg.absorb_floor) as u64), (btc as u64, (btc / 2.0) as u64))
}

/// The least a wallet keeps after an absorbed swap: the stock's own floor when it has one.
fn floor_of(stock: Stock, total: f64, cfg: &Config) -> f64 {
    if stock.floor > 0 { stock.floor as f64 } else { total * cfg.absorb_floor }
}

pub fn absorbed(side: Side, size: u64, mid: f64, fees: Fees, stock: Stock, cfg: &Config) -> Option<Quote> {
    if stock.target == 0 || size == 0 || !(mid.is_finite() && mid > 0.0) {
        return None;
    }
    let total = stock.target as f64 * 2.0;
    let margin = 1.0 + cfg.absorb_margin + skew(stock.have, stock.target, cfg);
    let top = cfg.guard_bump.max(1);
    match side {
        Side::SellXbt => {
            let out = size + vb(fees.xbt, VB_LOCK);
            let left = stock.have.checked_sub(stock.committed)?.checked_sub(out)?;
            if (left as f64) < floor_of(stock, total, cfg) {
                return None;
            }
            // Worth `out` XBT at the mid, plus the BTC payout it collects, with the margin.
            let cost = out as f64 * mid;
            let want = (((cost + vb(fees.btc, VB_PAYOUT) as f64) * margin).ceil() as u64).max(cost.ceil() as u64 + vb(fees.btc * top, VB_PAYOUT));
            Some(Quote { side, amount_a: want, amount_b: size, book_xbt: 0, refill_btc: cost.ceil() as u64, price: want as f64 / size as f64, mid })
        }
        Side::BuyXbt => {
            // The XBT it receives, after its payout fee, at the mid; its BTC lock fee out of that.
            let net = |bump: u64| (size.saturating_sub(vb(fees.xbt * bump, VB_PAYOUT))) as f64 * mid - vb(fees.btc, VB_LOCK) as f64;
            let give = (net(1) / margin).floor().min(net(top).floor());
            if give < 1.0 {
                return None;
            }
            let give = give as u64;
            let left = stock.have.checked_sub(stock.committed)?.checked_sub(give + vb(fees.btc, VB_LOCK))?;
            if (left as f64) < floor_of(stock, total, cfg) {
                return None;
            }
            Some(Quote { side, amount_a: size, amount_b: give, book_xbt: 0, refill_btc: net(1).floor() as u64, price: give as f64 / size as f64, mid })
        }
    }
}

/// The quote to list: the book's (a refill on NonKYC), or the absorbed one when the wallets can
/// take the swap, whichever is better for the counterparty. Without absorption, only the book's.
/// `stock` prices the book quote's skew; `firm` (confirmed coins only) decides absorption.
#[allow(clippy::too_many_arguments)]
pub fn listing_quote(side: Side, size: u64, book: &Book, assets: &Assets, fees: Fees, stock: Stock, firm: Stock, cfg: &Config) -> Result<Quote, NoQuote> {
    listing_quote_at(side, size, book, book.mid, assets, fees, stock, firm, cfg)
}

/// The same, with the wallet-absorbed quote priced from `absorb_mid` in place of the book's mid
/// (the safer of the book's mid and the cross price). The book-backed quote keeps the book and
/// its own mid, which is what its depth band and the refill are measured from (review 60).
#[allow(clippy::too_many_arguments)]
pub fn listing_quote_at(side: Side, size: u64, book: &Book, absorb_mid: f64, assets: &Assets, fees: Fees, stock: Stock, firm: Stock, cfg: &Config) -> Result<Quote, NoQuote> {
    let by_book = quote(side, size, book, assets, fees, stock, cfg);
    let Some(a) = absorbed(side, size, absorb_mid, fees, firm, cfg) else { return by_book };
    Ok(match by_book {
        Ok(b) if (side == Side::SellXbt && b.amount_a <= a.amount_a) || (side == Side::BuyXbt && b.amount_b >= a.amount_b) => b,
        _ => a,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Quote {
    pub side: Side,
    /// What the bot is paid, on chain A.
    pub amount_a: u64,
    /// What the bot gives, on chain B.
    pub amount_b: u64,
    /// For the ledger: the BTC the bot must refill at or better (selling XBT), or what the sale
    /// on NonKYC is expected to fetch (buying XBT).
    pub refill_btc: u64,
    /// What undoing this trade takes from the exchange's book, in sats of XBT.
    pub book_xbt: u64,
    pub price: f64,
    pub mid: f64,
}

fn vb(rate: u64, n: u64) -> u64 {
    (rate * n).div_ceil(1000)
}

pub fn coin_sats(text: &str) -> Result<u64, NoQuote> {
    match text.parse::<f64>() {
        Ok(v) if v.is_finite() && v >= 0.0 => Ok((v * SATS as f64).ceil() as u64),
        _ => no("NonKYC's withdrawal fees are unknown"),
    }
}

/// A quote for `size` sats of XBT on `side`.
pub fn quote(side: Side, size: u64, book: &Book, assets: &Assets, fees: Fees, stock: Stock, cfg: &Config) -> Result<Quote, NoQuote> {
    if size == 0 {
        return no("no size");
    }
    let margin = 1.0 + cfg.spread + skew(stock.have, stock.target, cfg);
    // This swap's share of one rebalancing batch's fixed costs.
    let batch = cfg.batch_xbt.max(1);
    let share = |fee: u64| (fee as u128 * size.min(batch) as u128).div_ceil(batch as u128) as u64;
    let btc_withdraw = share(coin_sats(&assets.btc.withdraw_fee)?);
    let xbt_withdraw = share(coin_sats(&assets.xbt.withdraw_fee)?);
    let top = cfg.guard_bump.max(1);
    match side {
        Side::SellXbt => {
            // The bot gives `size` XBT plus the XBT mining fees of its deposit and lock, and must
            // replace all of it.
            let out = size + vb(fees.xbt, VB_LOCK);
            let refill = match cfg.xbt_refill {
                XbtRefill::Book => {
                    if book.pause_buys {
                        return no("buying is paused on NonKYC");
                    }
                    if !assets.btc.deposit_active {
                        return no("NonKYC is not taking BTC deposits");
                    }
                    if !assets.xbt.withdrawal_active {
                        return no("NonKYC is not paying out XBT");
                    }
                    // BTC sent in (its mining fee shared across a batch), XBT bought with the
                    // trade fee on top, XBT withdrawn.
                    walk(&book.asks, out + xbt_withdraw, book.mid, cfg.max_impact, false)? * (1.0 + cfg.trade_fee) + share(vb(fees.btc, VB_DEPOSIT)) as f64
                }
                XbtRefill::Pool => out as f64 * book.mid,
            };
            let payout1 = vb(fees.btc, VB_PAYOUT);
            let payout_top = vb(fees.btc * top, VB_PAYOUT);
            // Paid at least cost x margin after the usual payout fee, and never less than cost
            // if the guard rung of the ladder is what confirms.
            let want = (((refill + payout1 as f64) * margin).ceil() as u64).max(refill.ceil() as u64 + payout_top);
            let book_xbt = out + xbt_withdraw;
            Ok(Quote { side, amount_a: want, amount_b: size, book_xbt, refill_btc: refill.ceil() as u64, price: want as f64 / size as f64, mid: book.mid })
        }
        Side::BuyXbt => {
            if book.pause_sells {
                return no("selling is paused on NonKYC");
            }
            if !assets.xbt.deposit_active {
                return no("NonKYC is not taking XBT deposits");
            }
            if !assets.btc.withdrawal_active {
                return no("NonKYC is not paying out BTC");
            }
            // The bot receives `size` XBT less the payout fee, sends it to NonKYC, sells it, and
            // withdraws the BTC. What it gives must be below that, after its own BTC mining fees.
            let proceeds = |bump: u64| -> Result<f64, NoQuote> {
                // The payout to the bot, and this swap's share of sending a batch to the exchange.
                let fees_in = vb(fees.xbt * bump, VB_PAYOUT) + share(vb(fees.xbt, VB_DEPOSIT));
                if size <= fees_in {
                    return no("too small for its mining fees");
                }
                Ok(walk(&book.bids, size - fees_in, book.mid, cfg.max_impact, true)? * (1.0 - cfg.trade_fee) - btc_withdraw as f64)
            };
            let own_fees = vb(fees.btc, VB_LOCK) as f64;
            let usual = proceeds(1)?;
            let give = ((usual - own_fees) / margin).floor().min(proceeds(top)?.floor() - own_fees);
            if give < 1.0 {
                return no("too small for its fees");
            }
            let give = give as u64;
            Ok(Quote { side, amount_a: size, amount_b: give, book_xbt: size, refill_btc: usual.floor() as u64, price: give as f64 / size as f64, mid: book.mid })
        }
    }
}

/// The refill bid: this far under the market, and at least this far under the bot's own sales.
pub const REFILL_UNDER_MID: f64 = 0.01;
pub const REFILL_UNDER_SALE: f64 = 0.02;

/// A bid to buy back XBT the bot has sold (Mike, 2026-12-06): `REFILL_UNDER_MID` under `mid`, and
/// never above `REFILL_UNDER_SALE` under `sale`, the average price (BTC per XBT) of the sales it
/// undoes. Each XBT bought at it costs less than it was sold for, after the swap's own mining
/// fees, so the round trip ends with more XBT. None unless the BTC wallet can absorb it (as
/// [`absorbed`]) and the price is real.
pub fn refill_quote(size: u64, mid: f64, sale: Option<f64>, fees: Fees, firm: Stock, cfg: &Config) -> Option<Quote> {
    // `sale` None: BTC beyond the float that no open sale accounts for; the market alone bounds it.
    let target = match sale {
        Some(s) if s.is_finite() && s > 0.0 => (mid * (1.0 - REFILL_UNDER_MID)).min(s * (1.0 - REFILL_UNDER_SALE)),
        Some(_) => return None,
        None => mid * (1.0 - REFILL_UNDER_MID),
    };
    let plain = Config { absorb_margin: 0.0, skew: 0.0, ..cfg.clone() };
    absorbed(Side::BuyXbt, size, target, fees, firm, &plain)
}

/// What the wallets would ask (selling XBT) or give (buying) for `size` at this mid if they could
/// absorb it, at the full stock skew: the amount `worst_over` watches. Recorded for a slot in a
/// round where it has no quote for want of coins or of book, so that its price record goes on (deep
/// review, 2026-12-05: every such round emptied the record, and the slot then waited out a whole
/// new window after the coins were back, though prices had been read all along). The full skew is
/// the worst a real quote could have been for whoever takes it, so the sample can only make the
/// next listing dearer for them, never cheaper.
pub fn watch_sample(side: Side, size: u64, mid: f64, fees: Fees, cfg: &Config) -> Option<u64> {
    if size == 0 || !(mid.is_finite() && mid > 0.0) {
        return None;
    }
    let margin = 1.0 + cfg.absorb_margin + cfg.skew;
    let top = cfg.guard_bump.max(1);
    match side {
        Side::SellXbt => {
            let cost = (size + vb(fees.xbt, VB_LOCK)) as f64 * mid;
            Some((((cost + vb(fees.btc, VB_PAYOUT) as f64) * margin).ceil() as u64).max(cost.ceil() as u64 + vb(fees.btc * top, VB_PAYOUT)))
        }
        Side::BuyXbt => {
            let net = |bump: u64| (size.saturating_sub(vb(fees.xbt * bump, VB_PAYOUT))) as f64 * mid - vb(fees.btc, VB_LOCK) as f64;
            let give = (net(1) / margin).floor().min(net(top).floor());
            (give >= 1.0).then_some(give as u64)
        }
    }
}

/// Adds a sample to a slot's record without asking for a quote (see [`watch_sample`]); the window
/// and gap rules are `worst_over`'s.
pub fn keep_watching(history: &mut Vec<(u64, u64)>, now: u64, sample: u64, window: u64) {
    history.push((now, sample));
    if let Some(edge) = history.iter().rposition(|(at, _)| at + window < now) {
        history.drain(..edge);
    }
    let gap = (window / 3).max(1);
    if let Some(cut) = history.windows(2).rposition(|w| w[1].0.saturating_sub(w[0].0) > gap) {
        history.drain(..=cut);
    }
}

/// Recent quotes for one standing offer, and the one worst for the bot among them: the most BTC
/// asked when it sells XBT, the least BTC given when it buys. A price someone props up on the
/// exchange with orders they can cancel must then stay there, open to be filled, for the whole
/// window before a listing shows it (bot audit 2026-12-02, H2).
pub fn worst_over(history: &mut Vec<(u64, u64)>, now: u64, fresh: &Quote, window: u64, warmup: u64) -> Option<Quote> {
    let moving = |q: &Quote| if q.side == Side::SellXbt { q.amount_a } else { q.amount_b };
    history.push((now, moving(fresh)));
    // A gap in the record (the bot was down, or had no price) starts the window again: the worst
    // price must be the worst over a stretch actually watched (re-audit N2).
    let gap = (window / 3).max(1);
    // The window, plus the one sample just before it, so that rounds that do not fall exactly on
    // the window's edge still cover it: with only the window kept, the span never reached
    // `warmup` and nothing was ever listed (launch, 2026-12-03). One more sample only makes the
    // worst price as bad or worse for the bot's counterparty, never better.
    if let Some(edge) = history.iter().rposition(|(at, _)| at + window < now) {
        history.drain(..edge);
    }
    if let Some(cut) = history.windows(2).rposition(|w| w[1].0.saturating_sub(w[0].0) > gap) {
        history.drain(..=cut);
    }
    let span = now.saturating_sub(history.first().map_or(now, |x| x.0));
    if span < warmup {
        return None;
    }
    let mut q = fresh.clone();
    if q.side == Side::SellXbt {
        q.amount_a = history.iter().map(|x| x.1).max()?;
        q.price = q.amount_a as f64 / q.amount_b as f64;
    } else {
        q.amount_b = history.iter().map(|x| x.1).min()?;
        q.price = q.amount_b as f64 / q.amount_a as f64;
    }
    Some(q)
}

/// What a new listing is counted as giving from its wallet while the round's other listings and
/// takes are priced: its ordinary quote, or the price finally chosen for it when that gives more
/// (review 62, Kimi: the refill bid pays more than the ordinary quote it replaces, and the slots
/// after it counted only the smaller).
pub fn new_listing_gives(ordinary: u64, chosen: Option<u64>) -> u64 {
    ordinary.max(chosen.unwrap_or(0))
}

/// Added to the sell margin per XBT sold lately, fading to nothing over `DEMAND_FADE` seconds.
pub const DEMAND_PER_XBT: f64 = 0.005;
pub const DEMAND_FADE: u64 = 6 * 3600;
/// Added as the day's sales go from half of the day's cap to all of it.
pub const DEMAND_BUSY: f64 = 0.02;
/// The most demand adds, and the step it moves in (so a listing is not repriced for a hair).
pub const DEMAND_MOST: f64 = 0.05;
pub const DEMAND_STEP: f64 = 0.0025;

/// What demand adds to the margin of the bot's XBT sell listings (Mike, 2026-12-06: "Demand-based
/// sell price"). The listings sold out at about 6% over the market and reached the day's cap, so
/// buyers would pay more; how much is found by asking. `sales`: the bot's own sales to buyers,
/// (when the buyer paid, sats of XBT). Two parts: each XBT sold in the last six hours adds
/// `DEMAND_PER_XBT`, less as it ages; and the nearer the day's sales are to `day_cap`, the more the
/// little that is left costs. With no sales it is nothing, and the price is as it was. Never
/// below the ordinary margin: demand only adds.
pub fn demand_markup(now: u64, sales: &[(u64, u64)], day_cap: u64) -> f64 {
    let age = |at: u64| now.saturating_sub(at);
    let recent: f64 = sales.iter().filter(|s| s.0 <= now && age(s.0) < DEMAND_FADE).map(|s| s.1 as f64 / SATS as f64 * (1.0 - age(s.0) as f64 / DEMAND_FADE as f64)).sum();
    let day: u64 = sales.iter().filter(|s| s.0 <= now && age(s.0) < 86_400).map(|s| s.1).sum();
    let used = day as f64 / day_cap.max(1) as f64;
    let busy = ((used - 0.5) / 0.5).clamp(0.0, 1.0) * DEMAND_BUSY;
    let m = (recent * DEMAND_PER_XBT + busy).min(DEMAND_MOST);
    // A hair under a step counts as the step (floating point), never over the most.
    ((m / DEMAND_STEP + 1e-9).floor() * DEMAND_STEP).min(DEMAND_MOST)
}

/// Whether a sell listing the day's cap keeps off the board is kept off by the bot's own buy bids
/// alone: with them gone, and with the sell listings already waiting counted, it would fit. Such a
/// listing is waited for: the buy bids make room. One that would not fit even then waits for the
/// day to roll on, and takes no bid off the board. All in sats of XBT; `others`: what is on the
/// board besides this slot's own listing, the buy bids (`bids`) among it.
pub fn sell_waits_for_bids(side: Side, size: u64, day_paid: u64, others: u64, bids: u64, waiting: u64, cap: u64) -> bool {
    side == Side::SellXbt && bids > 0 && day_paid + others.saturating_sub(bids) + waiting + size <= cap
}
