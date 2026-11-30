//! Signing a swap's transactions on either chain, and putting the signatures on them.
//!
//! The two chains differ in one thing: what a signature signs. On XBT every swap signature is
//! `SIGHASH_ALL | SIGHASH_UNIFIED`, which the SHA-256 fork does not accept; on the SHA-256 fork
//! it is plain `SIGHASH_ALL` over the BIP143 message.

use bitcoin::hashes::{hash160, Hash};
use bitcoin::sighash::{EcdsaSighashType, SighashCache};
use bitcoin::{Amount, Script, ScriptBuf, Transaction, TxOut, Witness};
use k256::ecdsa::signature::hazmat::{PrehashSigner, PrehashVerifier};
use k256::ecdsa::{Signature, SigningKey, VerifyingKey};

use crate::curve;
use crate::sighash::{unified_sighash, ScriptType, SWAP_HASH_TYPE};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Chain {
    /// The SHA-256 fork.
    Btc,
    /// Bitcoin on BLAKE2b.
    Xbt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidKey,
    /// Not DER, or the last byte is not this chain's swap hash type.
    InvalidSignature,
    /// A good signature, by another key or on another message.
    WrongSignature,
    Sighash,
    Adaptor(curve::Error),
}

impl From<curve::Error> for Error {
    fn from(e: curve::Error) -> Self {
        Error::Adaptor(e)
    }
}

impl Chain {
    /// The hash type byte at the end of every swap signature on this chain.
    pub fn hash_type(self) -> u8 {
        match self {
            Chain::Btc => 0x01,
            Chain::Xbt => SWAP_HASH_TYPE,
        }
    }

    /// What a signature for the one input of `tx` signs, when that input spends `value` locked in
    /// the P2WSH of `script`.
    pub fn sighash_p2wsh(self, tx: &Transaction, script: &Script, value: u64) -> Result<[u8; 32], Error> {
        self.sighash(tx, script, TxOut { value: Amount::from_sat(value), script_pubkey: script.to_p2wsh() })
    }

    /// What a signature for input `input` of `tx` signs when that input spends a P2WPKH output
    /// of `pubkey`. `spent` is the output each input of `tx` spends, in order.
    pub fn sighash_p2wpkh_input(self, tx: &Transaction, input: usize, pubkey: &[u8; 33], spent: &[TxOut]) -> Result<[u8; 32], Error> {
        let pkh = hash160::Hash::hash(pubkey).to_byte_array();
        let script_code = ScriptBuf::new_p2pkh(&bitcoin::PubkeyHash::from_byte_array(pkh));
        self.sighash_input(tx, input, &script_code, spent)
    }

    fn sighash(self, tx: &Transaction, script_code: &Script, spent: TxOut) -> Result<[u8; 32], Error> {
        self.sighash_input(tx, 0, script_code, &[spent])
    }

    fn sighash_input(self, tx: &Transaction, input: usize, script_code: &Script, spent: &[TxOut]) -> Result<[u8; 32], Error> {
        if tx.input.len() != spent.len() || input >= spent.len() {
            return Err(Error::Sighash);
        }
        match self {
            Chain::Btc => SighashCache::new(tx)
                .p2wsh_signature_hash(input, script_code, spent[input].value, EcdsaSighashType::All)
                .map(|h| h.to_byte_array())
                .map_err(|_| Error::Sighash),
            Chain::Xbt => unified_sighash(script_code.as_bytes(), tx, input, SWAP_HASH_TYPE, ScriptType::WitnessV0, spent).map_err(|_| Error::Sighash),
        }
    }

    /// A signature with this chain's hash type byte on the end.
    pub fn sign(self, key: &[u8; 32], sighash: &[u8; 32]) -> Result<Vec<u8>, Error> {
        let key = SigningKey::from_slice(key).map_err(|_| Error::InvalidKey)?;
        let sig: Signature = key.sign_prehash(sighash).map_err(|_| Error::InvalidKey)?;
        let sig = sig.normalize_s().unwrap_or(sig);
        let (r, s) = sig.split_scalars();
        Ok(self.finish(curve::der(&r, &s)))
    }

    /// Checks a signature that carries its hash type byte.
    pub fn verify(self, pubkey: &[u8; 33], sighash: &[u8; 32], sig: &[u8]) -> Result<(), Error> {
        let der = self.strip(sig)?;
        let (r, s) = curve::parse_der(der).map_err(|_| Error::InvalidSignature)?;
        let sig = Signature::from_scalars(r, s).map_err(|_| Error::InvalidSignature)?;
        let key = VerifyingKey::from_sec1_bytes(pubkey).map_err(|_| Error::InvalidKey)?;
        key.verify_prehash(sighash, &sig).map_err(|_| Error::WrongSignature)
    }

    /// Decrypts an adaptor signature ([`crate::ecdsa_adaptor`]) into one ready for a witness.
    pub fn decrypt(self, decrypt_key: &[u8; 32], sig: &[u8; crate::ecdsa_adaptor::ADAPTOR_SIG_LEN]) -> Result<Vec<u8>, Error> {
        Ok(self.finish(crate::ecdsa_adaptor::decrypt_der(decrypt_key, sig)?))
    }

    /// The decryption key, from a signature seen on chain (hash type byte still on) and the
    /// adaptor signature it was decrypted from.
    pub fn recover(self, encrypt_pubkey: &[u8; 33], sig: &[u8; crate::ecdsa_adaptor::ADAPTOR_SIG_LEN], seen: &[u8]) -> Result<[u8; 32], Error> {
        Ok(crate::ecdsa_adaptor::recover_der(self.strip(seen)?, sig, encrypt_pubkey)?)
    }

    fn finish(self, mut der: Vec<u8>) -> Vec<u8> {
        der.push(self.hash_type());
        der
    }

    fn strip(self, sig: &[u8]) -> Result<&[u8], Error> {
        match sig.split_last() {
            Some((ty, der)) if *ty == self.hash_type() => Ok(der),
            _ => Err(Error::InvalidSignature),
        }
    }
}

pub fn pubkey(key: &[u8; 32]) -> Result<[u8; 33], Error> {
    let key = SigningKey::from_slice(key).map_err(|_| Error::InvalidKey)?;
    Ok(key.verifying_key().to_encoded_point(true).as_bytes().try_into().expect("compressed"))
}

pub fn p2wpkh_script(pubkey: &[u8; 33]) -> ScriptBuf {
    bitcoin::blockdata::script::Builder::new().push_int(0).push_slice(hash160::Hash::hash(pubkey).to_byte_array()).into_script()
}

pub fn p2wpkh_witness(sig: &[u8], pubkey: &[u8; 33]) -> Witness {
    Witness::from_slice(&[sig, &pubkey[..]])
}

/// A compressed point on the curve.
pub fn check_pubkey(pubkey: &[u8; 33]) -> Result<(), Error> {
    curve::point(pubkey).map(|_| ()).map_err(|_| Error::InvalidKey)
}
