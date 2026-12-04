//! The bot's seller, driven one command at a time by `regtest/cross.mjs` against regtest chains,
//! the real server code and the page's own buyer. Test use only.
//!
//!   regtest_seller list <xbt|btc> <amount> <want> <receive> <refund>
//!   regtest_seller step <id>
//!   regtest_seller cancel <id>
//!   regtest_seller decline <id>
//!
//! From the environment: LAZSWAP_API, LAZSWAP_BTC_EXPLORERS and LAZSWAP_XBT_EXPLORERS (comma
//! separated), LAZSWAP_STORE (a directory), LAZSWAP_SKEW (seconds added to this machine's clock,
//! since the test moves the nodes' clocks ahead). Optional: LAZSWAP_NETWORK=main with
//! LAZSWAP_CONF_BTC / LAZSWAP_CONF_XBT (default 2 and 3 on main) and LAZSWAP_OPERATOR, for the
//! operator-run mainnet test. Prints one line of JSON.
use bitcoin::Network;
use lazswap_bot::chain::{Chain, Ureq};
use lazswap_bot::seller::{random32, Bot, Error, HttpApi};
use lazswap_bot::store::Store;
use lazswap_taker::sign::Chain as Coin;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| panic!("{k} is not set"))
}

fn main() {
    let http = Arc::new(Ureq::new(Duration::from_secs(60)));
    let list = |k: &str| env(k).split(',').map(String::from).collect::<Vec<_>>();
    let btc = Chain::new(Coin::Btc, &list("LAZSWAP_BTC_EXPLORERS"), http.clone());
    let xbt = Chain::new(Coin::Xbt, &list("LAZSWAP_XBT_EXPLORERS"), http.clone());
    let main = std::env::var("LAZSWAP_NETWORK").as_deref() == Ok("main");
    let conf = |k: &str, d: u64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let api = HttpApi::new(&env("LAZSWAP_API"), std::env::var("LAZSWAP_OPERATOR").ok(), Duration::from_secs(60));
    let store = Store::open(env("LAZSWAP_STORE").as_ref()).expect("store");
    let skew: i64 = env("LAZSWAP_SKEW").parse().expect("LAZSWAP_SKEW");
    let clock = move || (SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64 + skew) as u64;
    let bot = Bot { api: &api, btc: &btc, xbt: &xbt, store: &store, clock: &clock, network: if main { Network::Bitcoin } else { Network::Regtest },
        conf_btc: conf("LAZSWAP_CONF_BTC", if main { 2 } else { 1 }), conf_xbt: conf("LAZSWAP_CONF_XBT", if main { 6 } else { 2 }),
        // LAZSWAP_SPARE_WALLET=1: the deposit is a wallet shared by several listings (as swapbot).
        spare_wallet: std::env::var("LAZSWAP_SPARE_WALLET").as_deref() == Ok("1") };

    let args: Vec<String> = std::env::args().skip(1).collect();
    let find = |id: &str| bot.records().expect("records").into_iter().find(|r| r.id == id).expect("no such record");
    let done = |r: Result<(), Error>, rec: &lazswap_bot::seller::Record| {
        let error = r.err().map(|e| e.to_string());
        println!("{}", json!({"id": rec.id, "phase": rec.phase, "note": rec.note, "funded": rec.funded, "refund_time": rec.refund_time, "error": error}));
    };
    match args.first().map(String::as_str) {
        Some("list") => {
            let chain_b = if args[1] == "xbt" { Coin::Xbt } else { Coin::Btc };
            // LAZSWAP_DEPOSIT_KEY: list on that key (the bot's wallet as its own deposit).
            let given: Option<[u8; 32]> = std::env::var("LAZSWAP_DEPOSIT_KEY").ok().and_then(|h| hex::decode(h).ok()).and_then(|v| v.try_into().ok());
            // On mainnet no key is ever made here: only a wallet key that is backed up (check 6, C12).
            if main && given.is_none() {
                return println!("{}", json!({"error": "on mainnet LAZSWAP_DEPOSIT_KEY (a backed-up wallet key) is required: no key is made here"}));
            }
            let key = given.unwrap_or_else(random32);
            match bot.list(chain_b, args[2].parse().unwrap(), args[3].parse().unwrap(), key, &args[4], &args[5]) {
                Ok(r) => println!("{}", json!({"id": r.id, "deposit_address": r.deposit_address, "deposit_sats": r.deposit_sats, "phase": r.phase})),
                Err(e) => println!("{}", json!({"error": e.to_string()})),
            }
        }
        // take <listing id>: the bot as buyer, paying from and receiving at the key in
        // LAZSWAP_DEPOSIT_KEY. tstep <id>: one step of it. Regtest only.
        Some("take") if !main => {
            let key: [u8; 32] = hex::decode(env("LAZSWAP_DEPOSIT_KEY")).unwrap().try_into().unwrap();
            let spk = lazswap_taker::sign::p2wpkh_script(&lazswap_taker::sign::pubkey(&key).unwrap());
            let addr = bot.address(&spk).unwrap();
            let l = lazswap_bot::seller::Api::call(&api, "GET", &format!("/api/listings/{}", args[1]), None, None).expect("the listing");
            let pay = |c: Coin, to: bitcoin::ScriptBuf, sats: u64| {
                let have: Vec<_> = bot.chain(c).utxos(&addr)?.into_iter().filter(|u| u.confirmed).map(|u| lazswap_taker::wallet::Utxo { txid: u.txid, vout: u.vout, value: u.value }).collect();
                lazswap_taker::wallet::pay(c, &key, &have, to, sats, 2000, spk.clone()).map(|t| (t, 0)).map_err(|e| Error::Stop(format!("{e:?}")))
            };
            match bot.take(&l, &addr, &addr, 0.0, &pay) {
                Ok(p) => println!("{}", json!({"id": p.id, "phase": p.phase, "refund_time": p.taker.refund_time()})),
                Err(e) => println!("{}", json!({"error": e.to_string()})),
            }
        }
        Some("tstep") => {
            let mut p = bot.purchases().expect("purchases").into_iter().find(|p| p.id == args[1]).expect("no such purchase");
            let e = bot.take_step(&mut p).err().map(|e| e.to_string());
            println!("{}", json!({"id": p.id, "phase": p.phase, "note": p.note, "error": e}));
        }
        Some("step") => {
            let mut rec = find(&args[1]);
            let r = bot.step(&mut rec);
            done(r, &rec);
        }
        Some("decline") => {
            let mut rec = find(&args[1]);
            let r = bot.decline(&mut rec, "test");
            done(r, &rec);
        }
        Some("cancel") => {
            let mut rec = find(&args[1]);
            // A wallet-backed listing is only taken off the board: its coins are already home.
            let r = if std::env::var("LAZSWAP_DEPOSIT_KEY").is_ok() && rec.phase == lazswap_bot::seller::Phase::Listed { bot.cancel_listing(&mut rec) } else { bot.withdraw(&mut rec) };
            done(r, &rec);
        }
        _ => eprintln!("see the top of this file"),
    }
}
