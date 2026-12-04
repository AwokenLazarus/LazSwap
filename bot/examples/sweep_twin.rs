//! One-off: sweep XBT that landed at the BTC wallet's address on the XBT chain (a replayed test
//! refund, 2026-12-03) into the XBT wallet. Signs with the BTC wallet key on the XBT chain; pays
//! only to the XBT wallet. Prints no key. Dry run unless the first argument is `send`.
//!   SWAPBOT_DIR=~/.local/state/swapbot cargo run --release --example sweep_twin [send]
use bitcoin::{Address, Network};
use lazswap_bot::chain::{Chain, Ureq, XBT_EXPLORERS};
use lazswap_taker::sign::{self, Chain as Coin};
use lazswap_taker::wallet;
use std::sync::Arc;
use std::time::Duration;

const BTC_WALLET: &str = "bc1qrfjxk334rylt8e0g6tu5aljmljesh388qlzkgz";
const XBT_WALLET: &str = "bc1q43m9c3lckw6t42xdd0drfmva3jyfwe8vxhk9fd";

fn key(hex_key: &str) -> [u8; 32] {
    let b = hex::decode(hex_key.trim()).expect("key hex");
    b.try_into().expect("32-byte key")
}

fn main() {
    let send = std::env::args().nth(1).as_deref() == Some("send");
    let dir = std::path::PathBuf::from(std::env::var("SWAPBOT_DIR").expect("SWAPBOT_DIR"));
    let w: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("wallet.json")).expect("wallet.json")).expect("wallet.json");
    let btc_key = key(w["btc"].as_str().expect("btc key"));
    let xbt_key = key(w["xbt"].as_str().expect("xbt key"));
    let addr = |k: &[u8; 32]| Address::from_script(&sign::p2wpkh_script(&sign::pubkey(k).expect("pubkey")), Network::Bitcoin).expect("address").to_string();
    let (from, to) = (addr(&btc_key), addr(&xbt_key));
    // Only ever between Mike's two wallets.
    assert_eq!(from, BTC_WALLET, "the BTC key is not the BTC wallet");
    assert_eq!(to, XBT_WALLET, "the XBT key is not the XBT wallet");

    let xbt = Chain::new(Coin::Xbt, &XBT_EXPLORERS, Arc::new(Ureq::new(Duration::from_secs(30))));
    let coins: Vec<wallet::Utxo> = xbt.utxos(&from).expect("utxos").into_iter().filter(|u| u.confirmed).map(|u| wallet::Utxo { txid: u.txid, vout: u.vout, value: u.value }).collect();
    let total: u64 = coins.iter().map(|u| u.value).sum();
    println!("XBT chain, at {from}: {} confirmed coin(s), {total} sats", coins.len());
    if coins.is_empty() {
        return;
    }
    let rate = (xbt.fee_rate().expect("fee rate") * 5 / 4).max(1000);
    let dest = sign::p2wpkh_script(&sign::pubkey(&xbt_key).expect("pubkey"));
    let tx = wallet::sweep(Coin::Xbt, &btc_key, &coins, dest, rate).expect("sweep");
    let out: u64 = tx.output.iter().map(|o| o.value.to_sat()).sum();
    println!("sweep {} -> {to}: {out} sats, fee {} sats ({} sat/kvB)", tx.compute_txid(), total - out, rate);
    if !send {
        println!("dry run: nothing sent (pass `send`)");
        return;
    }
    let b = xbt.broadcast(&tx);
    println!("broadcast: accepted by {} explorer(s); errors: {:?}", b.accepted, b.errors);
}
