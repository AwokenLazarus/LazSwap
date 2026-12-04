//! NonKYC, where the bot prices and refills. Only the public market data so far; the account
//! side (balances, limit orders, withdrawals) comes with the key, which lives on the Pi alone.

use crate::chain::Http;
use crate::price::{Asset, Assets, Market, RawBook};
use serde::de::DeserializeOwned;

pub const API: &str = "https://api.nonkyc.io/api/v2";
/// NonKYC renamed BTCB2 to XBT on 2026-12-02: the market is XBT/BTC, the asset XBT.
pub const SYMBOL: &str = "XBT_BTC";

fn get<T: DeserializeOwned>(http: &dyn Http, path: &str) -> Result<T, String> {
    let body = http.get(&format!("{API}{path}"))?.ok_or_else(|| format!("{path}: not found"))?;
    serde_json::from_str(&body).map_err(|e| format!("{path}: {e}"))
}

/// The order book, the market's flags and both assets, fetched together.
pub fn snapshot(http: &(dyn Http + Sync)) -> Result<(RawBook, Market, Assets), String> {
    std::thread::scope(|s| {
        let book = s.spawn(|| get::<RawBook>(http, &format!("/market/orderbook?symbol={SYMBOL}&limit=200")));
        let market = s.spawn(|| get::<Market>(http, &format!("/market/getbysymbol/{SYMBOL}")));
        let btc = s.spawn(|| get::<Asset>(http, "/asset/getbyticker/BTC-MAIN"));
        let xbt = s.spawn(|| get::<Asset>(http, "/asset/getbyticker/XBT"));
        let gone = || "panicked".to_string();
        let (book, market) = (book.join().map_err(|_| gone())??, market.join().map_err(|_| gone())??);
        let (btc, xbt) = (btc.join().map_err(|_| gone())??, xbt.join().map_err(|_| gone())??);
        Ok((book, market, Assets { btc, xbt }))
    })
}
