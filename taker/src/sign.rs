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
use k256::{ProjectivePoint, Scalar};

use crate::adaptor;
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
    Adaptor(adaptor::Error),
}

impl From<adaptor::Error> for Error {
    fn from(e: adaptor::Error) -> Self {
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

    /// The same for a P2WPKH output of `pubkey`.
    pub fn sighash_p2wpkh(self, tx: &Transaction, pubkey: &[u8; 33], value: u64) -> Result<[u8; 32], Error> {
        self.sighash_p2wpkh_input(tx, 0, pubkey, &[TxOut { value: Amount::from_sat(value), script_pubkey: p2wpkh_script(pubkey) }])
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
        Ok(self.finish(adaptor::der(&r, &s)))
    }

    /// Checks a signature that carries its hash type byte.
    pub fn verify(self, pubkey: &[u8; 33], sighash: &[u8; 32], sig: &[u8]) -> Result<(), Error> {
        let der = self.strip(sig)?;
        let (r, s) = adaptor::parse_der(der).map_err(|_| Error::InvalidSignature)?;
        let sig = Signature::from_scalars(r, s).map_err(|_| Error::InvalidSignature)?;
        let key = VerifyingKey::from_sec1_bytes(pubkey).map_err(|_| Error::InvalidKey)?;
        key.verify_prehash(sighash, &sig).map_err(|_| Error::WrongSignature)
    }

    /// Decrypts an adaptor signature into one ready for a witness.
    pub fn decrypt(self, encrypt_key: &[u8; 32], ct: &[u8; adaptor::CIPHERTEXT_LEN]) -> Result<Vec<u8>, Error> {
        Ok(self.finish(adaptor::dec_sig(encrypt_key, ct)?))
    }

    /// The encryption key's secret, from a signature seen on chain (hash type byte still on).
    pub fn recover(self, encrypt_pubkey: &[u8; 33], ct: &[u8; adaptor::CIPHERTEXT_LEN], sig: &[u8]) -> Result<[u8; 32], Error> {
        Ok(adaptor::rec_enc_key(encrypt_pubkey, ct, self.strip(sig)?)?)
    }

    /// Decrypts a standard adaptor signature ([`crate::ecdsa_adaptor`]) into one ready for a witness.
    pub fn decrypt_std(self, decrypt_key: &[u8; 32], sig: &[u8; crate::ecdsa_adaptor::ADAPTOR_SIG_LEN]) -> Result<Vec<u8>, Error> {
        Ok(self.finish(crate::ecdsa_adaptor::decrypt_der(decrypt_key, sig)?))
    }

    /// The decryption key, from a signature seen on chain (hash type byte still on) and the
    /// standard adaptor signature it was decrypted from.
    pub fn recover_std(self, encrypt_pubkey: &[u8; 33], sig: &[u8; crate::ecdsa_adaptor::ADAPTOR_SIG_LEN], seen: &[u8]) -> Result<[u8; 32], Error> {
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
    crate::swap_tx::p2wpkh(&hash160::Hash::hash(pubkey).to_byte_array())
}

/// The key coin B is locked to: the sum of the two parties' shares.
pub fn sum_pubkeys(a: &[u8; 33], b: &[u8; 33]) -> Result<[u8; 33], Error> {
    let sum: ProjectivePoint = adaptor::point(a)? + adaptor::point(b)?;
    Ok(adaptor::ser(&sum).map_err(|_| Error::InvalidKey)?)
}

/// Its secret, once one party holds both shares.
pub fn sum_keys(a: &[u8; 32], b: &[u8; 32]) -> Result<[u8; 32], Error> {
    let sum: Scalar = adaptor::seckey(a)? + adaptor::seckey(b)?;
    if bool::from(sum.is_zero()) {
        return Err(Error::InvalidKey);
    }
    Ok(sum.to_bytes().into())
}

/// Witness of a lock spend or a lock refund: both signatures, leader's first.
pub fn lock_witness(sig_leader: &[u8], sig_follower: &[u8], lock_script: &Script) -> Witness {
    Witness::from_slice(&[&[][..], sig_leader, sig_follower, lock_script.as_bytes()])
}

/// Witness of a refund spend: both signatures, down the script's first branch.
pub fn refund_spend_witness(sig_leader: &[u8], sig_follower: &[u8], refund_script: &Script) -> Witness {
    Witness::from_slice(&[&[][..], sig_leader, sig_follower, &[1], refund_script.as_bytes()])
}

/// Witness of a refund swipe: the follower alone, down the second branch.
pub fn refund_swipe_witness(sig_follower: &[u8], refund_script: &Script) -> Witness {
    Witness::from_slice(&[sig_follower, &[], refund_script.as_bytes()])
}

pub fn p2wpkh_witness(sig: &[u8], pubkey: &[u8; 33]) -> Witness {
    Witness::from_slice(&[sig, &pubkey[..]])
}

fn key_proof_hash(pubkey: &[u8; 33]) -> [u8; 32] {
    use bitcoin::hashes::{sha256, HashEngine};
    let mut engine = sha256::Hash::engine();
    engine.input(b"LazSwap key share proof");
    engine.input(pubkey);
    sha256::Hash::from_engine(engine).to_byte_array()
}

/// Proof that the maker of a coin B key share knows its secret. Without it a party could offer
/// a share computed from the other's, and so know the whole shared key from the start.
pub fn prove_key(key: &[u8; 32]) -> Result<Vec<u8>, Error> {
    Chain::Btc.sign(key, &key_proof_hash(&pubkey(key)?))
}

pub fn check_key_proof(pubkey: &[u8; 33], proof: &[u8]) -> Result<(), Error> {
    Chain::Btc.verify(pubkey, &key_proof_hash(pubkey), proof)
}

/// A compressed point on the curve.
pub fn check_pubkey(pubkey: &[u8; 33]) -> Result<(), Error> {
    adaptor::point(pubkey).map(|_| ()).map_err(|_| Error::InvalidKey)
}
