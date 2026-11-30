//! The taker's side of a LazSwap atomic swap.
//!
//! - [`messages`]: the messages the two parties exchange, in BasicSwap's wire format.
//! - [`sighash`]: the message an XBT signature signs.
//! - [`adaptor`]: the encrypted signatures the two parties trade, as BasicSwap makes them.

pub mod adaptor;
pub mod messages;
pub mod sighash;
