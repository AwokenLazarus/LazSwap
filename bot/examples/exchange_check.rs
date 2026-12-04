//! Read-only look at the exchange account through the bot's own client: balances, the two
//! deposit addresses, the withdrawal fees. Changes nothing.
//!   EXCHANGE_CREDS=/path/to/key:secret-file cargo run --example exchange_check
use lazswap_bot::exchange::{Exchange, NonKyc};
use lazswap_taker::sign::Chain as Coin;

fn main() {
    let creds = std::fs::read_to_string(std::env::var("EXCHANGE_CREDS").expect("EXCHANGE_CREDS")).expect("the credentials file");
    let ex = NonKyc::new(&creds).expect("credentials");
    println!("balances: {:?}", ex.balances());
    for c in [Coin::Xbt, Coin::Btc] {
        println!("{c:?}: deposit address {:?}, withdrawal fee {:?} sats", ex.deposit_address(c), ex.withdraw_fee(c));
    }
}
