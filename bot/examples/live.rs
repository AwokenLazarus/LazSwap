//! A look at the live world, changing nothing: both chains' tips and fee rates, and the bot's
//! quotes off the NonKYC book.   cargo run --example live
use lazswap_bot::chain::{Chain, Ureq, BTC_EXPLORERS, XBT_EXPLORERS};
use lazswap_bot::price::*;
use lazswap_taker::sign::Chain as Coin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn main() {
    let http = Arc::new(Ureq::new(Duration::from_secs(15)));
    let btc = Chain::new(Coin::Btc, &BTC_EXPLORERS, http.clone());
    let xbt = Chain::new(Coin::Xbt, &XBT_EXPLORERS, http.clone());
    for c in [&btc, &xbt] {
        println!("{:?}: tip {:?}, fee rate {:?} sat/kvB", c.coin, c.tip(), c.fee_rate());
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let (raw, market, assets) = lazswap_bot::nonkyc::snapshot(http.as_ref()).expect("NonKYC");
    let cfg = Config::default();
    let book = read_book(&raw, &market, now, &cfg).expect("book");
    println!("mid {:.8}; bids within 2%: {} XBT; asks within 2%: {} XBT", book.mid, depth(&book.bids, book.mid, 0.02, true) as f64 / 1e8, depth(&book.asks, book.mid, 0.02, false) as f64 / 1e8);
    let fees = Fees { btc: 2 * btc.fee_rate().unwrap_or(4000).max(1000), xbt: 2 * xbt.fee_rate().unwrap_or(2000).max(1000) };
    for side in [Side::SellXbt, Side::BuyXbt] {
        for x in [0.25, 0.5, 1.0, 2.0] {
            let size = (x * 1e8) as u64;
            match quote(side, size, &book, &assets, fees, Stock { have: 9 * SATS, target: 9 * SATS, committed: 0, floor: 0 }, &cfg) {
                Ok(q) => println!("{side:?} {x} XBT: {:.8} ({:+.2}% vs mid)", q.price, (q.price / book.mid - 1.0) * 100.0),
                Err(e) => println!("{side:?} {x} XBT: no quote: {e}"),
            }
        }
    }
}
