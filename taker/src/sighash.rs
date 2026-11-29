//! XBT's unified opt-in signature hash (`SIGHASH_UNIFIED`, 0x20).
//!
//! Written from `doc/unified-sighash.md` in Bitcoin Knots. A signature whose hash type has the
//! bit set signs this message in place of the legacy or BIP143 one. A node without the BLAKE2b
//! fork computes the old message for the same byte, so the signature does not verify there:
//! the transaction cannot be replayed on the SHA-256 fork, which shares XBT's history.
//!
//! Script types 0 (bare, P2SH) and 1 (segwit v0) only. A swap never signs a taproot input.

use bitcoin::consensus::Encodable;
use bitcoin::hashes::{sha256, Hash, HashEngine};
use bitcoin::{Transaction, TxOut};

pub const SIGHASH_ALL: u8 = 0x01;
pub const SIGHASH_NONE: u8 = 0x02;
pub const SIGHASH_SINGLE: u8 = 0x03;
pub const SIGHASH_UNIFIED: u8 = 0x20;
pub const SIGHASH_ANYONECANPAY: u8 = 0x80;

/// The hash type every swap signature on XBT carries.
pub const SWAP_HASH_TYPE: u8 = SIGHASH_ALL | SIGHASH_UNIFIED;

/// Which kind of script the signed input spends. The byte is part of the message, so a
/// signature made for one kind is never valid for another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptType {
    /// Bare or P2SH.
    Base = 0,
    /// P2WPKH or P2WSH.
    WitnessV0 = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The hash type does not have `SIGHASH_UNIFIED` set.
    NotUnified,
    /// `spent_outputs` must hold the output each input spends, in input order.
    SpentOutputsMismatch,
    InputOutOfRange,
    /// `SIGHASH_SINGLE` with no output at the input's index.
    SingleWithoutOutput,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Error::NotUnified => "hash type does not opt in to the unified sighash",
            Error::SpentOutputsMismatch => "need the spent output of every input",
            Error::InputOutOfRange => "input index out of range",
            Error::SingleWithoutOutput => "SIGHASH_SINGLE without an output at the input's index",
        })
    }
}

impl std::error::Error for Error {}

fn sha_of(write: impl FnOnce(&mut sha256::HashEngine)) -> [u8; 32] {
    let mut engine = sha256::Hash::engine();
    write(&mut engine);
    sha256::Hash::from_engine(engine).to_byte_array()
}

fn put(engine: &mut sha256::HashEngine, item: &impl Encodable) {
    // Writing to a hash engine cannot fail.
    item.consensus_encode(engine).expect("hash engine write");
}

/// The 32 bytes an opted-in signature signs for input `input` of `tx`.
///
/// `script_code` is what the legacy rules use: the witness script for P2WSH, the implied P2PKH
/// script for P2WPKH, the redeem script for P2SH. `spent_outputs` is the output each input of
/// `tx` spends, in input order: the message commits to every amount and every script.
pub fn unified_sighash(
    script_code: &[u8],
    tx: &Transaction,
    input: usize,
    hash_type: u8,
    script_type: ScriptType,
    spent_outputs: &[TxOut],
) -> Result<[u8; 32], Error> {
    if hash_type & SIGHASH_UNIFIED == 0 {
        return Err(Error::NotUnified);
    }
    if spent_outputs.len() != tx.input.len() {
        return Err(Error::SpentOutputsMismatch);
    }
    let txin = tx.input.get(input).ok_or(Error::InputOutOfRange)?;
    let output_type = hash_type & 0x1f;
    let anyonecanpay = hash_type & SIGHASH_ANYONECANPAY != 0;

    let mut msg: Vec<u8> = Vec::with_capacity(256);
    msg.push(0); // epoch
    msg.push(hash_type);
    msg.extend_from_slice(&tx.version.0.to_le_bytes());
    msg.extend_from_slice(&tx.lock_time.to_consensus_u32().to_le_bytes());
    msg.push(0); // the locktime is five bytes here

    if !anyonecanpay {
        msg.extend_from_slice(&sha_of(|e| tx.input.iter().for_each(|i| put(e, &i.previous_output))));
        msg.extend_from_slice(&sha_of(|e| spent_outputs.iter().for_each(|o| put(e, &o.value))));
        msg.extend_from_slice(&sha_of(|e| spent_outputs.iter().for_each(|o| put(e, &o.script_pubkey))));
        msg.extend_from_slice(&sha_of(|e| tx.input.iter().for_each(|i| put(e, &i.sequence))));
    }
    if output_type != SIGHASH_NONE && output_type != SIGHASH_SINGLE {
        msg.extend_from_slice(&sha_of(|e| tx.output.iter().for_each(|o| put(e, o))));
    }
    msg.push(script_type as u8);
    if anyonecanpay {
        txin.previous_output.consensus_encode(&mut msg).expect("vec write");
        spent_outputs[input].consensus_encode(&mut msg).expect("vec write");
        txin.sequence.consensus_encode(&mut msg).expect("vec write");
    } else {
        msg.extend_from_slice(&(input as u32).to_le_bytes());
    }
    bitcoin::consensus::encode::VarInt(script_code.len() as u64)
        .consensus_encode(&mut msg)
        .expect("vec write");
    msg.extend_from_slice(script_code);
    if output_type == SIGHASH_SINGLE {
        let out = tx.output.get(input).ok_or(Error::SingleWithoutOutput)?;
        msg.extend_from_slice(&sha_of(|e| put(e, out)));
    }

    // BIP340 tagged hash: SHA256(SHA256(tag) || SHA256(tag) || message)
    let tag = sha256::Hash::hash(b"UnifiedSighash").to_byte_array();
    Ok(sha_of(|e| {
        e.input(&tag);
        e.input(&tag);
        e.input(&msg);
    }))
}
