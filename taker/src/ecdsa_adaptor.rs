//! ECDSA adaptor signatures as specified for Discreet Log Contracts and implemented in
//! `secp256k1-zkp` (`src/modules/ecdsa_adaptor`), byte for byte: the same 162-byte format, the
//! same proof, the same nonce derivation. This is the construction the website's swap uses.
//!
//! It replaces a variant of BasicSwap's `ecdsaotves` (module [`crate::adaptor`]), whose proof
//! does not cover the encryption key. That is sound where the verifier picks the encryption
//! key, as in BasicSwap, and unsound in this swap, where the taker both signs and picks it.
//! Here the proof's challenge covers the encryption key, so the question does not arise.
//!
//! An adaptor signature on message `m` by key `x` (public `X`), encrypted to `Y = y·G`:
//!
//! | bytes    | field | meaning                                                    |
//! |----------|-------|------------------------------------------------------------|
//! | 0..33    | R     | k·Y                                                        |
//! | 33..66   | R'    | k·G                                                        |
//! | 66..98   | s'    | k⁻¹·(m + R.x·x)                                            |
//! | 98..130  | e     | proof that R and R' share k: e = H(R' ‖ Y ‖ R ‖ j·G ‖ j·Y) |
//! | 130..162 | s     | j + e·k                                                    |
//!
//! Decrypting with `y` gives the ECDSA signature `(R.x, s'·y⁻¹)`; that signature and the
//! adaptor signature together give `y`.

use bitcoin::hashes::{sha256, Hash, HashEngine};
use k256::elliptic_curve::scalar::IsHigh;
use k256::elliptic_curve::PrimeField;
use k256::{FieldBytes, ProjectivePoint, Scalar};

use crate::adaptor::{invert, point, reduce, seckey, ser, x_scalar};
pub use crate::adaptor::Error;

pub const ADAPTOR_SIG_LEN: usize = 162;

/// SHA256 with the BIP340-style tag prefix: SHA256(tag) ‖ SHA256(tag).
fn tagged(tag: &[u8]) -> sha256::HashEngine {
    let t = sha256::Hash::hash(tag).to_byte_array();
    let mut engine = sha256::Hash::engine();
    engine.input(&t);
    engine.input(&t);
    engine
}

/// `nonce_function_ecdsa_adaptor`: H_tag(key ‖ pk33 ‖ msg), with the key first masked by
/// H_"ECDSAadaptor/aux"(aux) when auxiliary randomness is given.
fn nonce(tag: &[u8], key: &[u8; 32], pk33: &[u8; 33], msg: &[u8; 32], aux: Option<&[u8; 32]>) -> [u8; 32] {
    let mut key = *key;
    if let Some(aux) = aux {
        let mut engine = tagged(b"ECDSAadaptor/aux");
        engine.input(aux);
        let mask = sha256::Hash::from_engine(engine).to_byte_array();
        key.iter_mut().zip(mask).for_each(|(k, m)| *k ^= m);
    }
    let mut engine = tagged(tag);
    engine.input(&key);
    engine.input(pk33);
    engine.input(msg);
    sha256::Hash::from_engine(engine).to_byte_array()
}

/// The proof's challenge: the tagged hash of (P1, Y, P2, R1, R2). The encryption key is in it.
fn dleq_challenge(p1: &[u8; 33], y: &[u8; 33], p2: &[u8; 33], r1: &[u8; 33], r2: &[u8; 33]) -> Scalar {
    let mut engine = tagged(b"DLEQ");
    for part in [p1, y, p2, r1, r2] {
        engine.input(part);
    }
    reduce(&sha256::Hash::from_engine(engine).to_byte_array())
}

fn nonzero(bytes: &[u8; 32]) -> Result<Scalar, Error> {
    let s = reduce(bytes);
    if bool::from(s.is_zero()) {
        return Err(Error::Degenerate);
    }
    Ok(s)
}

/// The parts of a serialized adaptor signature, checked as `secp256k1-zkp` checks them.
struct Parts {
    r: ProjectivePoint,
    rp: ProjectivePoint,
    sigr: Scalar,
    sp: Scalar,
    e: Scalar,
    s: Scalar,
}

fn parse(sig: &[u8; ADAPTOR_SIG_LEN]) -> Result<Parts, Error> {
    let r = point(&sig[..33])?;
    // The signature's r is R's x coordinate, reduced; it must not be zero.
    let sigr = reduce(sig[1..33].try_into().expect("32 bytes"));
    if bool::from(sigr.is_zero()) {
        return Err(Error::InvalidScalar);
    }
    let rp = point(&sig[33..66])?;
    let sp = seckey(&sig[66..98])?;
    // e is reduced; the proof's s must be below the group order.
    let e = reduce(sig[98..130].try_into().expect("32 bytes"));
    let s_bytes: [u8; 32] = sig[130..].try_into().expect("32 bytes");
    let s = Option::<Scalar>::from(Scalar::from_repr(FieldBytes::from(s_bytes))).ok_or(Error::InvalidScalar)?;
    Ok(Parts { r, rp, sigr, sp, e, s })
}

/// Whether the bytes are a well-formed adaptor signature (nothing about whose, or on what).
pub fn well_formed(sig: &[u8; ADAPTOR_SIG_LEN]) -> bool {
    parse(sig).is_ok()
}

/// Sign `msg` with `sign_key`, encrypted to `encrypt_pubkey`. Deterministic without `aux`.
pub fn encrypt(sign_key: &[u8; 32], encrypt_pubkey: &[u8; 33], msg: &[u8; 32], aux: Option<&[u8; 32]>) -> Result<[u8; ADAPTOR_SIG_LEN], Error> {
    let y = point(encrypt_pubkey)?;
    let x = seckey(sign_key)?;
    let k = nonzero(&nonce(b"ECDSAadaptor/non", sign_key, encrypt_pubkey, msg, aux))?;
    let (r, rp) = (y * k, ProjectivePoint::GENERATOR * k);
    let (r33, rp33) = (ser(&r)?, ser(&rp)?);

    // Proof that R' = k·G and R = k·Y share k. Its nonce is derived from k and the statement.
    let mut statement = sha256::Hash::engine();
    statement.input(&rp33);
    statement.input(&r33);
    let statement = sha256::Hash::from_engine(statement).to_byte_array();
    let k_bytes: [u8; 32] = k.to_bytes().into();
    let j = nonzero(&nonce(b"DLEQ", &k_bytes, encrypt_pubkey, &statement, aux))?;
    let e = dleq_challenge(&rp33, encrypt_pubkey, &r33, &ser(&(ProjectivePoint::GENERATOR * j))?, &ser(&(y * j))?);
    let s = j + e * k;

    let sigr = x_scalar(&r);
    let sp = invert(&k)? * (reduce(msg) + sigr * x);
    if bool::from(sigr.is_zero()) || bool::from(sp.is_zero()) {
        return Err(Error::Degenerate);
    }
    let mut out = [0u8; ADAPTOR_SIG_LEN];
    out[..33].copy_from_slice(&r33);
    out[33..66].copy_from_slice(&rp33);
    out[66..98].copy_from_slice(&sp.to_bytes());
    out[98..130].copy_from_slice(&e.to_bytes());
    out[130..].copy_from_slice(&s.to_bytes());
    Ok(out)
}

/// Check that `sig` is `sign_pubkey`'s signature on `msg`, encrypted to `encrypt_pubkey`.
pub fn verify(sig: &[u8; ADAPTOR_SIG_LEN], sign_pubkey: &[u8; 33], msg: &[u8; 32], encrypt_pubkey: &[u8; 33]) -> Result<(), Error> {
    let p = parse(sig)?;
    let y = point(encrypt_pubkey)?;
    // The proof: R1 = s·G − e·R', R2 = s·Y − e·R, and e must be the challenge over them.
    let r1 = ProjectivePoint::GENERATOR * p.s - p.rp * p.e;
    let r2 = y * p.s - p.r * p.e;
    let (r1, r2) = (ser(&r1).map_err(|_| Error::VerifyFailed)?, ser(&r2).map_err(|_| Error::VerifyFailed)?);
    let (rp33, r33): ([u8; 33], [u8; 33]) = (sig[33..66].try_into().expect("33"), sig[..33].try_into().expect("33"));
    if dleq_challenge(&rp33, encrypt_pubkey, &r33, &r1, &r2) != p.e {
        return Err(Error::VerifyFailed);
    }
    // The signature: R' = s'⁻¹·(m·G + R.x·X).
    let x = point(sign_pubkey)?;
    let derived = (ProjectivePoint::GENERATOR * reduce(msg) + x * p.sigr) * invert(&p.sp)?;
    if ser(&derived).ok() != Some(rp33) {
        return Err(Error::VerifyFailed);
    }
    Ok(())
}

/// Decrypt with the encryption key's secret: the signature as (r, s), s low.
pub fn decrypt(decrypt_key: &[u8; 32], sig: &[u8; ADAPTOR_SIG_LEN]) -> Result<([u8; 32], [u8; 32]), Error> {
    let y = seckey(decrypt_key)?;
    // Only r and s' are read here, as in the reference.
    let sigr = reduce(sig[1..33].try_into().expect("32 bytes"));
    if bool::from(sigr.is_zero()) {
        return Err(Error::InvalidScalar);
    }
    let sp = seckey(&sig[66..98])?;
    let mut s = sp * invert(&y)?;
    if bool::from(s.is_high()) {
        s = -s;
    }
    Ok((sigr.to_bytes().into(), s.to_bytes().into()))
}

/// The same, as a DER signature.
pub fn decrypt_der(decrypt_key: &[u8; 32], sig: &[u8; ADAPTOR_SIG_LEN]) -> Result<Vec<u8>, Error> {
    let (r, s) = decrypt(decrypt_key, sig)?;
    Ok(crate::adaptor::der(&seckey(&r)?, &seckey(&s)?))
}

/// The encryption key's secret, from the adaptor signature and the signature decrypted from it.
pub fn recover(sig_r: &[u8; 32], sig_s: &[u8; 32], sig: &[u8; ADAPTOR_SIG_LEN], encrypt_pubkey: &[u8; 33]) -> Result<[u8; 32], Error> {
    let adaptor_r = reduce(sig[1..33].try_into().expect("32 bytes"));
    let sp = seckey(&sig[66..98])?;
    let (r, s) = (seckey(sig_r).map_err(|_| Error::InvalidSignature)?, seckey(sig_s).map_err(|_| Error::InvalidSignature)?);
    // Not some unrelated signature.
    if r != adaptor_r {
        return Err(Error::KeyNotRecovered);
    }
    let y = invert(&s)? * sp;
    let implied = ser(&(ProjectivePoint::GENERATOR * y))?;
    point(encrypt_pubkey)?;
    if implied[1..] != encrypt_pubkey[1..] {
        return Err(Error::KeyNotRecovered);
    }
    // ECDSA signatures can be negated: then so is the key that comes out.
    let y = if implied[0] == encrypt_pubkey[0] { y } else { -y };
    Ok(y.to_bytes().into())
}

/// The same, from a DER signature.
pub fn recover_der(der: &[u8], sig: &[u8; ADAPTOR_SIG_LEN], encrypt_pubkey: &[u8; 33]) -> Result<[u8; 32], Error> {
    let (r, s) = crate::adaptor::parse_der(der)?;
    recover(&r.to_bytes().into(), &s.to_bytes().into(), sig, encrypt_pubkey)
}
