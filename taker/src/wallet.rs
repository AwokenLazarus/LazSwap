//! The page's own key: the address a user deposits to, and paying a lock from it.
//!
//! A swap is funded from a single-key P2WPKH address made for that swap. The user sends coins
//! there from any wallet; the page then pays the lock from it, and the change goes to the
//! address the user gave. On XBT the payment is signed with the unified sighash, so it cannot
//! be replayed on the SHA-256 fork.

use bitcoin::absolute::LockTime;
use bitcoin::transaction::Version;
use bitcoin::{Amount, OutPoint, ScriptBuf, Sequence, Transaction, TxIn, TxOut, Txid, Witness};
use serde::{Deserialize, Serialize};

use crate::sign::{self, Chain};

/// Change below this is left to the miners.
pub const DUST: u64 = 1000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Utxo {
    pub txid: Txid,
    pub vout: u32,
    pub value: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The coins do not cover the amount and the mining fee. Holds what is missing.
    Short(u64),
    NoCoins,
    Sign(sign::Error),
}

impl From<sign::Error> for Error {
    fn from(e: sign::Error) -> Self {
        Error::Sign(e)
    }
}

fn fee(tx: &Transaction, fee_rate: u64) -> u64 {
    // Each input's witness: a count, a signature of up to 72 bytes and a 33-byte key.
    let weight = bitcoin::consensus::serialize(tx).len() * 4 + 2 + tx.input.len() * 108;
    fee_rate.saturating_mul((weight as u64 + 3) / 4).saturating_add(999) / 1000
}

/// What must be at the address for [`pay`] to send `amount` from one coin.
pub fn deposit_for(amount: u64, fee_rate: u64) -> u64 {
    // One input, the payment and a change output: 153 virtual bytes at most.
    amount.saturating_add(fee_rate.saturating_mul(153).saturating_add(999) / 1000)
}

/// Pays `amount` to `dest` from every coin in `utxos`, all at `key`'s address. What is left
/// after the mining fee goes to `change`.
pub fn pay(chain: Chain, key: &[u8; 32], utxos: &[Utxo], dest: ScriptBuf, amount: u64, fee_rate: u64, change: ScriptBuf) -> Result<Transaction, Error> {
    if utxos.is_empty() {
        return Err(Error::NoCoins);
    }
    let pubkey = sign::pubkey(key)?;
    let spk = sign::p2wpkh_script(&pubkey);
    let total: u64 = utxos.iter().fold(0u64, |sum, u| sum.saturating_add(u.value));
    let mut tx = Transaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: utxos
            .iter()
            .map(|u| TxIn { previous_output: OutPoint { txid: u.txid, vout: u.vout }, script_sig: ScriptBuf::new(), sequence: Sequence::ENABLE_RBF_NO_LOCKTIME, witness: Witness::new() })
            .collect(),
        output: vec![TxOut { value: Amount::from_sat(amount), script_pubkey: dest }, TxOut { value: Amount::ZERO, script_pubkey: change }],
    };
    let with_change = amount.saturating_add(fee(&tx, fee_rate));
    if total >= with_change.saturating_add(DUST) {
        tx.output[1].value = Amount::from_sat(total - with_change);
    } else {
        tx.output.pop();
        let needed = amount.saturating_add(fee(&tx, fee_rate));
        if total < needed {
            return Err(Error::Short(needed - total));
        }
    }
    let spent: Vec<TxOut> = utxos.iter().map(|u| TxOut { value: Amount::from_sat(u.value), script_pubkey: spk.clone() }).collect();
    for n in 0..tx.input.len() {
        let hash = chain.sighash_p2wpkh_input(&tx, n, &pubkey, &spent)?;
        tx.input[n].witness = sign::p2wpkh_witness(&chain.sign(key, &hash)?, &pubkey);
    }
    Ok(tx)
}

/// Sends every coin in `utxos` at `key`'s address to `dest`, less the mining fee: how a seller
/// takes back the deposit of a listing nobody took.
pub fn sweep(chain: Chain, key: &[u8; 32], utxos: &[Utxo], dest: ScriptBuf, fee_rate: u64) -> Result<Transaction, Error> {
    let total: u64 = utxos.iter().fold(0u64, |sum, u| sum.saturating_add(u.value));
    // One output, so `pay` is asked for all that is left after the fee of such a transaction.
    let probe = Transaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: utxos.iter().map(|u| TxIn { previous_output: OutPoint { txid: u.txid, vout: u.vout }, script_sig: ScriptBuf::new(), sequence: Sequence::ENABLE_RBF_NO_LOCKTIME, witness: Witness::new() }).collect(),
        output: vec![TxOut { value: Amount::ZERO, script_pubkey: dest.clone() }],
    };
    let cost = fee(&probe, fee_rate);
    let amount = total.checked_sub(cost).filter(|a| *a >= DUST).ok_or(Error::Short(cost.saturating_add(DUST).saturating_sub(total)))?;
    let tx = pay(chain, key, utxos, dest.clone(), amount, fee_rate, dest)?;
    debug_assert_eq!(tx.output.len(), 1);
    Ok(tx)
}
