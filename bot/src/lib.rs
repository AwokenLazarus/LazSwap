//! The Lazarus bot: a LazSwap seller that is always there. It answers buyers with a fresh
//! price, locks its own coins with the swap code in `lazswap-taker`, and refills its stock
//! without trading at a loss. It runs on its own Raspberry Pi (`docs/bot-host.md`).
//!
//! - [`price`]: quotes from the NonKYC book.
//! - [`limits`]: how much it may trade.
//! - [`ledger`]: what each swap made or lost, from its real fees.
//! - [`buyer`]: taking other people's listings, when they are worth it.
//! - [`chain`]: block explorers, trusted only where a quorum agrees.
//! - [`nonkyc`]: the exchange it prices from and refills on.
//! - [`report`]: the scoreboard: what it holds in XBT, against what was put in.
//! - [`seller`]: the seller's side of each swap, step by step (a port of `web/flow.mjs`).
//! - [`store`]: its records, written so that a power cut never leaves half of one.

pub mod buyer;
pub mod chain;
pub mod exchange;
pub mod ledger;
pub mod limits;
pub mod nonkyc;
pub mod price;
pub mod rebalance;
pub mod report;
pub mod seller;
pub mod store;
