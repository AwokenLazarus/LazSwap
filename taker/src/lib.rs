//! The taker's side of a LazSwap atomic swap.
//!
//! - [`sighash`]: the message an XBT signature signs.
//! - [`adaptor`]: the encrypted signatures the two parties trade, as BasicSwap makes them.

pub mod adaptor;
pub mod sighash;
