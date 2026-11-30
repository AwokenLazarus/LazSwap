//! Makes the keys of the mainnet test wallet, once, and prints their addresses. Never the keys.
//!
//!     cargo run --example test_wallet -- <key file> [address to check]...
//!
//! The file holds one line per chain, `XBT_KEY=<hex>` and `BTC_KEY=<hex>`, and is left alone if
//! it exists. Both chains use the same address format.

use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::str::FromStr;

use bitcoin::{Address, Network};
use lazswap_taker::sign;

fn address(key: &[u8; 32]) -> String {
    let script = sign::p2wpkh_script(&sign::pubkey(key).expect("key in range"));
    Address::from_script(&script, Network::Bitcoin).unwrap().to_string()
}

fn main() {
    // The derivation, against BIP173's example: the key 1.
    let mut one = [0u8; 32];
    one[31] = 1;
    assert_eq!(address(&one), "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4");

    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: test_wallet <key file> [address]...");
    if !std::path::Path::new(&path).exists() {
        let mut random = [0u8; 64];
        std::fs::File::open("/dev/urandom").unwrap().read_exact(&mut random).unwrap();
        let body = format!("XBT_KEY={}\nBTC_KEY={}\n", hex::encode(&random[..32]), hex::encode(&random[32..]));
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path).unwrap();
        std::io::Write::write_all(&mut file, body.as_bytes()).unwrap();
    }
    for line in std::fs::read_to_string(&path).unwrap().lines() {
        let (name, value) = line.split_once('=').expect("NAME=hex");
        let key: [u8; 32] = hex::decode(value).unwrap().try_into().unwrap();
        println!("{}: {}", name.trim_end_matches("_KEY"), address(&key));
    }
    for given in args {
        match Address::from_str(&given).map(|a| a.require_network(Network::Bitcoin)) {
            Ok(Ok(a)) => println!("valid {:?}: {given}", a.address_type().unwrap()),
            _ => println!("NOT VALID: {given}"),
        }
    }
}
