//! The website's swap: two locks, each with its owner's way back after a time, traded with
//! adaptor signatures, and finished by transactions that are signed in advance.
//!
//! The taker T goes first and holds the secret `y`. The seller S listed earlier and comes back
//! once.
//!
//! ```text
//! lock A (taker's coin):  T and S together,  or T alone from height `refund_a`
//! lock B (seller's coin): T and S together,  or S alone from height `refund_b`
//!
//! take      T pays lock A; signs its refund; gives S a signature on "A to S", encrypted to Y
//! S's visit S checks lock A on chain; pays lock B; gives T a signature on "B to T", encrypted
//!           to Y; signs its own half of "A to S" and its refund, and leaves
//! T claims  T decrypts with y and publishes "B to T", which shows y to everyone
//! finish    anyone decrypts T's signature with y and publishes "A to S"
//! ```
//!
//! Every transaction but the two locks pays an address fixed when it was signed, so whoever
//! holds them (the site, as a watchtower) can publish them and do nothing else with them.
//!
//! `refund_b` must fall well before `refund_a` in real time, and T must not publish its claim
//! close to `refund_b`: see [`crate::protocol2`] for those checks.

use bitcoin::absolute::LockTime;
use bitcoin::blockdata::opcodes::all::*;
use bitcoin::blockdata::script::{Builder, PushBytes};
use bitcoin::transaction::Version;
use bitcoin::{Amount, OutPoint, Script, ScriptBuf, Sequence, Transaction, TxIn, TxOut, Witness};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The transaction has no output paying the script.
    OutputNotFound,
    /// Nothing is left of the locked coin after the fees.
    AmountTooLow,
    /// More than 10%.
    ServiceFeeTooHigh,
}

/// The service's cut of a completed swap: an extra output of the payout.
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
}

fn key(k: &[u8; 33]) -> &PushBytes {
    k.as_slice().try_into().expect("33 bytes")
}

/// A lock: `kt` and `ks` together, or `owner` alone once the chain reaches `refund_height`.
pub fn lock_script(kt: &[u8; 33], ks: &[u8; 33], owner: &[u8; 33], refund_height: u32) -> ScriptBuf {
    Builder::new()
        .push_opcode(OP_IF)
        .push_int(2)
        .push_slice(key(kt))
        .push_slice(key(ks))
        .push_int(2)
        .push_opcode(OP_CHECKMULTISIG)
        .push_opcode(OP_ELSE)
        .push_int(i64::from(refund_height))
        .push_opcode(OP_CLTV)
        .push_opcode(OP_DROP)
        .push_slice(key(owner))
        .push_opcode(OP_CHECKSIG)
        .push_opcode(OP_ENDIF)
        .into_script()
}

/// Virtual size of `tx` once a witness of these element sizes is on its one input.
fn vsize(tx: &Transaction, witness: &[usize]) -> u64 {
    let witness_bytes: usize = 2 + 1 + witness.iter().map(|e| 1 + e + usize::from(*e > 252) * 2).sum::<usize>();
    ((bitcoin::consensus::serialize(tx).len() * 4 + witness_bytes + 3) / 4) as u64
}

fn fee_for(fee_rate: u64, vsize: u64) -> u64 {
    fee_rate.saturating_mul(vsize).saturating_add(999) / 1000
}

/// The output of `lock_tx` that pays `script`, which must be there exactly once.
pub fn locked(lock_tx: &Transaction, script: &Script) -> Result<(OutPoint, u64), Error> {
    let spk = script.to_p2wsh();
    let mut found = lock_tx.output.iter().enumerate().filter(|(_, o)| o.script_pubkey == spk);
    match (found.next(), found.next()) {
        (Some((n, o)), None) => Ok((OutPoint { txid: lock_tx.compute_txid(), vout: n as u32 }, o.value.to_sat())),
        _ => Err(Error::OutputNotFound),
    }
}

fn spend(outpoint: OutPoint, lock_time: u32, outputs: Vec<TxOut>) -> Transaction {
    Transaction {
        version: Version::TWO,
        lock_time: LockTime::from_consensus(lock_time),
        // Not final, so that a lock time is enforced; no relative lock.
        input: vec![TxIn { previous_output: outpoint, script_sig: ScriptBuf::new(), sequence: Sequence::ENABLE_LOCKTIME_NO_RBF, witness: Witness::new() }],
        output: outputs,
    }
}

/// Pays a lock out to `dest` with both signatures, less the mining fee and the service fee,
/// which is the second output.
pub fn claim_tx(lock_tx: &Transaction, script: &Script, dest: ScriptBuf, fee_rate: u64, service_fee: Option<&ServiceFee>) -> Result<Transaction, Error> {
    let (outpoint, value) = locked(lock_tx, script)?;
    let mut outputs = vec![TxOut { value: Amount::ZERO, script_pubkey: dest }];
    outputs.extend(service_fee.map(|f| TxOut { value: Amount::from_sat(f.value), script_pubkey: f.script.clone() }));
    let mut tx = spend(outpoint, 0, outputs);
    let mining = fee_for(fee_rate, vsize(&tx, &[0, 72, 72, 1, script.len()]));
    let left = value.checked_sub(mining.saturating_add(service_fee.map_or(0, |f| f.value))).filter(|v| *v >= 546).ok_or(Error::AmountTooLow)?;
    tx.output[0].value = Amount::from_sat(left);
    Ok(tx)
}

/// Returns a lock to its owner, valid from `refund_height`.
pub fn refund_tx(lock_tx: &Transaction, script: &Script, refund_height: u32, dest: ScriptBuf, fee_rate: u64) -> Result<Transaction, Error> {
    let (outpoint, value) = locked(lock_tx, script)?;
    let mut tx = spend(outpoint, refund_height, vec![TxOut { value: Amount::ZERO, script_pubkey: dest }]);
    let mining = fee_for(fee_rate, vsize(&tx, &[72, 0, script.len()]));
    let left = value.checked_sub(mining).filter(|v| *v >= 546).ok_or(Error::AmountTooLow)?;
    tx.output[0].value = Amount::from_sat(left);
    Ok(tx)
}

/// Witness of a claim: the taker's signature, then the seller's.
pub fn claim_witness(sig_t: &[u8], sig_s: &[u8], script: &Script) -> Witness {
    Witness::from_slice(&[&[][..], sig_t, sig_s, &[1], script.as_bytes()])
}

pub fn refund_witness(sig_owner: &[u8], script: &Script) -> Witness {
    Witness::from_slice(&[sig_owner, &[], script.as_bytes()])
}

#[cfg(test)]
mod size {
    use super::*;

    /// The size this module predicts is the size the transaction has once the witness is on
    /// it, for small witness items and for ones past 252 bytes, whose length takes three bytes.
    #[test]
    fn vsize_is_the_real_size_for_short_and_long_witness_items() {
        let outpoint = OutPoint { txid: bitcoin::Txid::from_raw_hash(bitcoin::hashes::Hash::from_byte_array([7; 32])), vout: 1 };
        for items in [vec![0, 72, 72, 1, 80], vec![72, 0, 80], vec![0, 72, 72, 1, 252], vec![0, 72, 72, 1, 253], vec![0, 72, 72, 1, 300], vec![253, 253, 600], vec![252, 252, 252, 252], vec![253, 253, 253, 253]] {
            let mut tx = spend(outpoint, 0, vec![TxOut { value: Amount::from_sat(1), script_pubkey: ScriptBuf::from(vec![0u8; 22]) }]);
            let predicted = vsize(&tx, &items);
            let parts: Vec<Vec<u8>> = items.iter().map(|n| vec![0xaa; *n]).collect();
            tx.input[0].witness = Witness::from_slice(&parts);
            assert_eq!(predicted, tx.vsize() as u64, "{items:?}");
        }
        assert_eq!(fee_for(2000, 150), 300);
        assert_eq!(fee_for(2001, 150), 301, "rounded up");
    }
}
