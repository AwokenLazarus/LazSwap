//! The taker's side of a LazSwap atomic swap.
//!
//! - [`protocol`]: a swap as two parties run it, message by message.
//! - [`messages`]: the messages the two parties exchange, in BasicSwap's wire format.
//! - [`sighash`]: the message an XBT signature signs.
//! - [`sign`]: signing those transactions on either chain.
//! - [`swap_tx`]: the scripts and transactions of a swap.
//! - [`adaptor`]: the encrypted signatures the two parties trade, as BasicSwap makes them.

pub mod adaptor;
pub mod messages;
pub mod protocol;
pub mod sighash;
pub mod sign;
pub mod swap_tx;
