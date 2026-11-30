//! The scripts and transactions of an adaptor-signature swap, as BasicSwap builds them.
//!
//! From `basicswap/interface/btc/btc.py` and `protocols/xmr_swap_1.py` of the LazSwap fork. The
//! coin locked in a script ("coin A") moves through at most four transactions:
//!
//! ```text
//! lock ──► lock spend            the swap completes: payout, plus the service fee output
//!   └────► lock refund ──► refund spend     the swap is called off: back to the leader
//! ```
//!
//! `Kal` and `Kaf` are the leader's and the follower's keys for coin A. Every transaction but
//! the lock itself is built by one party and rebuilt and compared by the other, so both must
//! arrive at the same bytes: sizes, fees and output order here are BasicSwap's exactly.

use bitcoin::absolute::LockTime;
use bitcoin::blockdata::opcodes::all::*;
use bitcoin::blockdata::script::{Builder, PushBytes};
use bitcoin::transaction::Version;
use bitcoin::{Amount, OutPoint, Script, ScriptBuf, Sequence, Transaction, TxIn, TxOut, Witness};

/// Sats added to a lock spend's mining fee over the lock refund's
/// (`ADAPTOR_SIG_LOCK_SPEND_FEE_BUFFER`).
pub const LOCK_SPEND_FEE_BUFFER: u64 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The transaction has no output paying the script.
    OutputNotFound,
    /// The lock refund must have exactly one output, worth less than the locked coin.
    BadLockRefund,
    /// Nothing is left of the locked coin after the fees.
    AmountTooLow,
    /// More than 10%.
    ServiceFeeTooHigh,
}

/// The service's cut of a completed swap: an extra output of the lock spend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceFee {
    pub script: ScriptBuf,
    pub value: u64,
}

impl ServiceFee {
    /// `ppm` millionths of the locked coin, at least `min_sats`.
    pub fn of(locked_coin: u64, ppm: u64, min_sats: u64, script: ScriptBuf) -> Result<Self, Error> {
        if ppm > 100_000 {
            return Err(Error::ServiceFeeTooHigh);
        }
        let value = ((u128::from(locked_coin) * u128::from(ppm) / 1_000_000) as u64).max(min_sats);
        Ok(Self { script, value })
    }

    fn txout(&self) -> TxOut {
        TxOut { value: Amount::from_sat(self.value), script_pubkey: self.script.clone() }
    }
}

fn key(k: &[u8; 33]) -> &PushBytes {
    k.as_slice().try_into().expect("33 bytes")
}

/// Coin A's lock: both keys.
pub fn lock_script(kal: &[u8; 33], kaf: &[u8; 33]) -> ScriptBuf {
    Builder::new().push_int(2).push_slice(key(kal)).push_slice(key(kaf)).push_int(2).push_opcode(OP_CHECKMULTISIG).into_script()
}

/// The lock refund's output: both keys after one block, or the follower alone after `csv`.
pub fn lock_refund_script(kal: &[u8; 33], kaf: &[u8; 33], csv: u32) -> ScriptBuf {
    Builder::new()
        .push_opcode(OP_IF)
        .push_int(1)
        .push_opcode(OP_CSV)
        .push_opcode(OP_DROP)
        .push_int(2)
        .push_slice(key(kal))
        .push_slice(key(kaf))
        .push_int(2)
        .push_opcode(OP_CHECKMULTISIG)
        .push_opcode(OP_ELSE)
        .push_int(i64::from(csv))
        .push_opcode(OP_CSV)
        .push_opcode(OP_DROP)
        .push_slice(key(kaf))
        .push_opcode(OP_CHECKSIG)
        .push_opcode(OP_ENDIF)
        .into_script()
}

pub fn p2wpkh(pkh: &[u8; 20]) -> ScriptBuf {
    Builder::new().push_int(0).push_slice(pkh).into_script()
}

fn compact_size_len(n: usize) -> usize {
    match n {
        0..=252 => 1,
        253..=0xffff => 3,
        _ => 5,
    }
}

/// Serialized size of one input's witness of these element sizes, with the marker and flag.
fn witness_len(elements: &[usize]) -> usize {
    compact_size_len(elements.len()) + elements.iter().map(|e| compact_size_len(*e) + e).sum::<usize>() + 2
}

/// Virtual size of `tx` (which carries no witness yet) once a witness of `witness_bytes` is on.
fn vsize(tx: &Transaction, witness_bytes: usize) -> u64 {
    let base = bitcoin::consensus::serialize(tx).len();
    ((base * 4 + witness_bytes + 3) / 4) as u64
}

/// `fee_rate` is sats per 1000 virtual bytes, rounded up.
fn fee_for(fee_rate: u64, vsize: u64) -> u64 {
    (fee_rate * vsize + 999) / 1000
}

fn spend_of(prev: &Transaction, script: &Script, sequence: Sequence) -> Result<(Transaction, u64), Error> {
    let spk = script.to_p2wsh();
    let n = prev.output.iter().position(|o| o.script_pubkey == spk).ok_or(Error::OutputNotFound)?;
    let tx = Transaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: vec![TxIn {
            previous_output: OutPoint { txid: prev.compute_txid(), vout: n as u32 },
            script_sig: ScriptBuf::new(),
            sequence,
            witness: Witness::new(),
        }],
        output: Vec::new(),
    };
    Ok((tx, prev.output[n].value.to_sat()))
}

fn set_value(tx: &mut Transaction, locked: u64, minus: u64) -> Result<(), Error> {
    let value = locked.checked_sub(minus).filter(|v| *v > 0).ok_or(Error::AmountTooLow)?;
    tx.output[0].value = Amount::from_sat(value);
    Ok(())
}

/// Moves the locked coin to the refund script once `lock1` (a relative lock, as a sequence
/// number) has passed. Returns the transaction and the refund script; the value it carries is
/// its one output's.
pub fn lock_refund_tx(lock_tx: &Transaction, lock_script: &Script, kal: &[u8; 33], kaf: &[u8; 33], lock1: u32, csv: u32, fee_rate: u64) -> Result<(Transaction, ScriptBuf), Error> {
    let (mut tx, locked) = spend_of(lock_tx, lock_script, Sequence(lock1))?;
    let refund_script = lock_refund_script(kal, kaf, csv);
    tx.output.push(TxOut { value: Amount::from_sat(locked), script_pubkey: refund_script.to_p2wsh() });
    let fee = fee_for(fee_rate, vsize(&tx, witness_len(&[0, 72, 72, lock_script.len()])));
    set_value(&mut tx, locked, fee)?;
    Ok((tx, refund_script))
}

/// Returns the refunded coin to the leader, signed by both. The follower's signature is handed
/// over encrypted, so publishing this reveals the leader's coin B key share to the follower.
pub fn lock_refund_spend_tx(lock_refund_tx: &Transaction, refund_script: &Script, refund_to: &[u8; 20], fee_rate: u64) -> Result<Transaction, Error> {
    let (mut tx, locked) = spend_of(lock_refund_tx, refund_script, Sequence(1))?;
    tx.output.push(TxOut { value: Amount::from_sat(locked), script_pubkey: p2wpkh(refund_to) });
    let fee = fee_for(fee_rate, vsize(&tx, witness_len(&[0, 72, 72, 1, refund_script.len()])));
    set_value(&mut tx, locked, fee)?;
    Ok(tx)
}

/// What a lock refund pays in mining fees out of the locked coin.
fn lock_refund_fee(locked: u64, lock_refund_tx: &Transaction) -> Result<u64, Error> {
    match lock_refund_tx.output.as_slice() {
        [only] if only.value.to_sat() < locked => Ok(locked - only.value.to_sat()),
        _ => Err(Error::BadLockRefund),
    }
}

/// Pays the locked coin out to `dest` (a script), less the mining fee and the service fee,
/// which is the second output.
///
/// With `lock_refund_tx`, the mining fee is the refund's plus [`LOCK_SPEND_FEE_BUFFER`] plus
/// the cost of the service fee output, which is how a swap's payout is built. Without it, the
/// fee is `fee_rate` over the transaction's own size.
pub fn lock_spend_tx(lock_tx: &Transaction, lock_script: &Script, dest: ScriptBuf, fee_rate: u64, service_fee: Option<&ServiceFee>, lock_refund_tx: Option<&Transaction>) -> Result<Transaction, Error> {
    let (mut tx, locked) = spend_of(lock_tx, lock_script, Sequence::ZERO)?; // BasicSwap leaves the sequence at 0
    tx.output.push(TxOut { value: Amount::from_sat(locked), script_pubkey: dest });
    tx.output.extend(service_fee.map(ServiceFee::txout));
    let mining_fee = match lock_refund_tx {
        None => fee_for(fee_rate, vsize(&tx, witness_len(&[0, 72, 72, lock_script.len()]))),
        Some(refund) => {
            let fee_output = service_fee.map_or(0, |f| fee_for(fee_rate, bitcoin::consensus::serialize(&f.txout()).len() as u64));
            lock_refund_fee(locked, refund)? + LOCK_SPEND_FEE_BUFFER + fee_output
        }
    };
    set_value(&mut tx, locked, mining_fee + service_fee.map_or(0, |f| f.value))?;
    Ok(tx)
}

/// The follower takes the refunded coin for itself, once `csv` has passed without the leader
/// spending the refund. `csv` is the value in the refund script.
pub fn lock_refund_swipe_tx(lock_refund_tx: &Transaction, refund_script: &Script, csv: u32, dest: &[u8; 20], fee_rate: u64) -> Result<Transaction, Error> {
    let (mut tx, locked) = spend_of(lock_refund_tx, refund_script, Sequence(csv))?;
    tx.output.push(TxOut { value: Amount::from_sat(locked), script_pubkey: p2wpkh(dest) });
    let fee = fee_for(fee_rate, vsize(&tx, witness_len(&[72, 0, refund_script.len()])));
    set_value(&mut tx, locked, fee)?;
    Ok(tx)
}

/// Spends coin B's lock, a plain P2WPKH output of the key the two parties share, to `dest`.
/// `lock_tx` is the transaction holding that output and `spk` its script.
pub fn b_lock_spend_tx(lock_tx: &Transaction, spk: &Script, dest: ScriptBuf, fee_rate: u64) -> Result<Transaction, Error> {
    let n = lock_tx.output.iter().position(|o| o.script_pubkey.as_script() == spk).ok_or(Error::OutputNotFound)?;
    let locked = lock_tx.output[n].value.to_sat();
    let mut tx = Transaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: vec![TxIn {
            previous_output: OutPoint { txid: lock_tx.compute_txid(), vout: n as u32 },
            script_sig: ScriptBuf::new(),
            sequence: Sequence::ZERO,
            witness: Witness::new(),
        }],
        output: vec![TxOut { value: Amount::from_sat(locked), script_pubkey: dest }],
    };
    let fee = fee_for(fee_rate, vsize(&tx, 109));
    set_value(&mut tx, locked, fee)?;
    Ok(tx)
}
