//! The swap code of LazSwap: what the web page and the server both run.
//!
//! - [`api`]: all of it behind one JSON function, which is what the page and the server call.
//! - [`protocol2`]: a swap as the two parties run it, step by step, and the public checks.
//! - [`swap2`]: the lock script and the transactions that spend it.
//! - [`ecdsa_adaptor`]: the encrypted signatures the two parties trade.
//! - [`sighash`]: the message an XBT signature signs.
//! - [`sign`]: signing on either chain.
//! - [`wallet`]: the deposit address a swap is funded from.
//! - [`curve`]: points, scalars and DER on secp256k1.

pub mod api;
pub mod curve;
pub mod ecdsa_adaptor;
mod hexser;
pub mod protocol2;
pub mod sighash;
pub mod sign;
pub mod swap2;
pub mod wallet;
