//! The taker's side of a LazSwap atomic swap.
//!
//! - [`api`]: all of it behind one JSON function, which is what the web page calls.
//! - [`protocol`]: a swap as two parties run it, message by message.
//! - [`messages`]: the messages the two parties exchange, in BasicSwap's wire format.
//! - [`sighash`]: the message an XBT signature signs.
//! - [`sign`]: signing those transactions on either chain.
//! - [`wallet`]: the deposit address a swap is funded from.
//! - [`swap_tx`]: the scripts and transactions of a swap.
//! - [`adaptor`]: the encrypted signatures the two parties trade, as BasicSwap makes them.

pub mod adaptor;
pub mod api;
pub mod ecdsa_adaptor;
mod hexser;
pub mod messages;
pub mod protocol;
pub mod protocol2;
pub mod sighash;
pub mod sign;
pub mod swap2;
pub mod swap_tx;
pub mod wallet;
