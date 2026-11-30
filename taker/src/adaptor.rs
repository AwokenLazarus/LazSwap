//! ECDSA adaptor signatures ("one-time verifiably encrypted signatures"), byte for byte as
//! BasicSwap makes them.
//!
//! A port of the `ecdsaotves` module of BasicSwap's secp256k1 fork (tecnovert, MIT;
//! `src/modules/ecdsaotves/main_impl.h`). A swap's payout is signed twice. One party hands the
//! other its signature encrypted to a public key `E`. Whoever knows `E`'s secret can decrypt it
//! and publish the payout, and the published signature then reveals that secret to the one who
//! made the ciphertext. That exchange of a secret for a payout is the swap.
//!
//! Ciphertext, 196 bytes:
//!
//! | bytes   | field | meaning                                   |
//! |---------|-------|-------------------------------------------|
//! | 0..33   | R1    | G · k                                     |
//! | 33..66  | R2    | E · k                                     |
//! | 66..98  | s     | k⁻¹ · (m + R2.x · d)                      |
//! | 98..131 | K1    | G · j, with K2 the proof that R1 and R2   |
//! | 131..164| K2    | E · j   share the same k                  |
//! | 164..196| r     | j − c·k, c = SHA256(R1 ‖ R2 ‖ K1 ‖ K2)    |

use bitcoin::hashes::{sha256, Hash, HashEngine, Hmac, HmacEngine};
use k256::elliptic_curve::ops::Reduce;
use k256::elliptic_curve::point::AffineCoordinates;
use k256::elliptic_curve::scalar::IsHigh;
use k256::elliptic_curve::sec1::{FromEncodedPoint, ToEncodedPoint};
use k256::elliptic_curve::PrimeField;
use k256::{AffinePoint, EncodedPoint, FieldBytes, ProjectivePoint, Scalar, U256};

pub const CIPHERTEXT_LEN: usize = 196;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Not a compressed point on the curve.
    InvalidPoint,
    /// Zero, or not below the group order.
    InvalidScalar,
    /// Not a strict DER signature with both values in range.
    InvalidSignature,
    /// The ciphertext is not this signer's signature on this message encrypted to this key.
    VerifyFailed,
    /// The signature is not a decryption of the ciphertext under this encryption key.
    KeyNotRecovered,
    /// A value that must not be zero came out zero (never seen in practice).
    Degenerate,
}

pub(crate) fn point(bytes: &[u8]) -> Result<ProjectivePoint, Error> {
    if bytes.len() != 33 || (bytes[0] != 2 && bytes[0] != 3) {
        return Err(Error::InvalidPoint);
    }
    let encoded = EncodedPoint::from_bytes(bytes).map_err(|_| Error::InvalidPoint)?;
    Option::<AffinePoint>::from(AffinePoint::from_encoded_point(&encoded))
        .map(ProjectivePoint::from)
        .ok_or(Error::InvalidPoint)
}

pub(crate) fn ser(p: &ProjectivePoint) -> Result<[u8; 33], Error> {
    let encoded = p.to_affine().to_encoded_point(true);
    encoded.as_bytes().try_into().map_err(|_| Error::Degenerate) // the identity encodes as 1 byte
}

/// A secret-key-like scalar: in range and not zero.
pub(crate) fn seckey(bytes: &[u8]) -> Result<Scalar, Error> {
    let bytes: [u8; 32] = bytes.try_into().map_err(|_| Error::InvalidScalar)?;
    match Option::<Scalar>::from(Scalar::from_repr(FieldBytes::from(bytes))) {
        Some(s) if !bool::from(s.is_zero()) => Ok(s),
        _ => Err(Error::InvalidScalar),
    }
}

pub(crate) fn reduce(bytes: &[u8; 32]) -> Scalar {
    <Scalar as Reduce<U256>>::reduce_bytes(&FieldBytes::from(*bytes))
}

fn invert(s: &Scalar) -> Result<Scalar, Error> {
    Option::<Scalar>::from(s.invert()).ok_or(Error::Degenerate)
}

/// The x coordinate of a point, reduced into the scalar field.
fn x_scalar(p: &ProjectivePoint) -> Scalar {
    let x: [u8; 32] = p.to_affine().x().into();
    reduce(&x)
}

fn hmac(key: &[u8; 32], parts: &[&[u8]]) -> [u8; 32] {
    let mut engine = HmacEngine::<sha256::Hash>::new(key);
    for part in parts {
        engine.input(part);
    }
    Hmac::<sha256::Hash>::from_engine(engine).to_byte_array()
}

/// libsecp256k1's default nonce function: RFC 6979 over key ‖ message ‖ data ‖ algorithm name,
/// taking output number `counter`.
fn nonce(msg: &[u8; 32], key: &[u8; 32], algo16: &[u8; 16], data: &[u8; 32], counter: u32) -> [u8; 32] {
    let msg_mod: [u8; 32] = reduce(msg).to_bytes().into();
    let mut seed = [0u8; 112];
    seed[..32].copy_from_slice(key);
    seed[32..64].copy_from_slice(&msg_mod);
    seed[64..96].copy_from_slice(data);
    seed[96..].copy_from_slice(algo16);

    let (mut k, mut v) = ([0u8; 32], [1u8; 32]);
    for round in [0u8, 1] {
        k = hmac(&k, &[&v, &[round], &seed]);
        v = hmac(&k, &[&v]);
    }
    for i in 0..=counter {
        if i > 0 {
            k = hmac(&k, &[&v, &[0]]);
            v = hmac(&k, &[&v]);
        }
        v = hmac(&k, &[&v]);
    }
    v
}

fn nonce_scalar(msg: &[u8; 32], key: &[u8; 32], algo16: &[u8; 16], data: &[u8; 32]) -> Result<Scalar, Error> {
    (0..1000).find_map(|count| seckey(&nonce(msg, key, algo16, data, count)).ok()).ok_or(Error::Degenerate)
}

/// What the proof's challenge covers beyond the ciphertext's own points.
#[derive(Clone, Copy)]
enum Bind<'a> {
    /// Nothing: BasicSwap's format. Sound only when the verifier chose the encryption key.
    Nothing,
    /// The signer's key, the encryption key and the message.
    Statement { sign_pubkey: &'a [u8; 33], encrypt_pubkey: &'a [u8; 33], msg: &'a [u8; 32] },
}

fn challenge(ct: &[u8], bind: Bind) -> Scalar {
    let mut engine = sha256::Hash::engine();
    if let Bind::Statement { sign_pubkey, encrypt_pubkey, msg } = bind {
        engine.input(b"LazSwap/adaptor/v1");
        engine.input(sign_pubkey);
        engine.input(encrypt_pubkey);
        engine.input(msg);
    }
    engine.input(&ct[..66]);
    engine.input(&ct[98..164]);
    reduce(&sha256::Hash::from_engine(engine).to_byte_array())
}

/// Sign `msg` with `sign_key`, encrypted to `encrypt_pubkey`. Deterministic. BasicSwap's format:
/// use it only where the party that verifies chose `encrypt_pubkey`.
pub fn enc_sign(sign_key: &[u8; 32], encrypt_pubkey: &[u8; 33], msg: &[u8; 32]) -> Result<[u8; CIPHERTEXT_LEN], Error> {
    enc_sign_inner(sign_key, encrypt_pubkey, msg, false)
}

/// The same, with the proof bound to the signer, the encryption key and the message. This is
/// the one to use when the signer has a say in the encryption key: with [`enc_sign`]'s proof
/// a signer who picks that key last can make a ciphertext that verifies and decrypts to
/// nothing. Not readable by BasicSwap.
pub fn enc_sign_bound(sign_key: &[u8; 32], encrypt_pubkey: &[u8; 33], msg: &[u8; 32]) -> Result<[u8; CIPHERTEXT_LEN], Error> {
    enc_sign_inner(sign_key, encrypt_pubkey, msg, true)
}

fn enc_sign_inner(sign_key: &[u8; 32], encrypt_pubkey: &[u8; 33], msg: &[u8; 32], bound: bool) -> Result<[u8; CIPHERTEXT_LEN], Error> {
    let pe = point(encrypt_pubkey)?;
    let sec = seckey(sign_key)?;
    // The nonce is bound to the encryption key, all 33 bytes of it.
    let pe_hash = sha256::Hash::hash(encrypt_pubkey).to_byte_array();
    let k = nonce_scalar(msg, sign_key, b"ECDSAOTVES/nonce", &pe_hash)?;
    let j = nonce_scalar(msg, sign_key, b"DLEQDLEQDLEQDLEQ", &pe_hash)?;

    let r2 = pe * k;
    let mut ct = [0u8; CIPHERTEXT_LEN];
    ct[..33].copy_from_slice(&ser(&(ProjectivePoint::GENERATOR * k))?);
    ct[33..66].copy_from_slice(&ser(&r2)?);
    ct[98..131].copy_from_slice(&ser(&(ProjectivePoint::GENERATOR * j))?);
    ct[131..164].copy_from_slice(&ser(&(pe * j))?);
    let sign_pubkey = ser(&(ProjectivePoint::GENERATOR * sec))?;
    let bind = if bound { Bind::Statement { sign_pubkey: &sign_pubkey, encrypt_pubkey, msg } } else { Bind::Nothing };
    let r = j - challenge(&ct, bind) * k;
    ct[164..].copy_from_slice(&r.to_bytes());

    let r2x = x_scalar(&r2);
    let s = invert(&k)? * (reduce(msg) + r2x * sec);
    if bool::from(r2x.is_zero()) || bool::from(s.is_zero()) {
        return Err(Error::Degenerate);
    }
    ct[66..98].copy_from_slice(&s.to_bytes());
    Ok(ct)
}

/// Check that `ct` is `sign_pubkey`'s signature on `msg`, encrypted to `encrypt_pubkey`, as
/// [`enc_sign`] makes it. Sound only when the caller chose `encrypt_pubkey` itself.
pub fn enc_verify(sign_pubkey: &[u8; 33], encrypt_pubkey: &[u8; 33], msg: &[u8; 32], ct: &[u8; CIPHERTEXT_LEN]) -> Result<(), Error> {
    enc_verify_inner(sign_pubkey, encrypt_pubkey, msg, ct, Bind::Nothing)
}

/// Check a ciphertext made by [`enc_sign_bound`].
pub fn enc_verify_bound(sign_pubkey: &[u8; 33], encrypt_pubkey: &[u8; 33], msg: &[u8; 32], ct: &[u8; CIPHERTEXT_LEN]) -> Result<(), Error> {
    enc_verify_inner(sign_pubkey, encrypt_pubkey, msg, ct, Bind::Statement { sign_pubkey, encrypt_pubkey, msg })
}

fn enc_verify_inner(sign_pubkey: &[u8; 33], encrypt_pubkey: &[u8; 33], msg: &[u8; 32], ct: &[u8; CIPHERTEXT_LEN], bind: Bind) -> Result<(), Error> {
    let g = ser(&ProjectivePoint::GENERATOR)?;
    let ps = point(sign_pubkey)?;
    let pe = point(encrypt_pubkey)?;
    if ct[..33] == g || ct[33..66] == g {
        return Err(Error::VerifyFailed);
    }
    let r1 = point(&ct[..33])?;
    let r2 = point(&ct[33..66])?;
    let s = seckey(&ct[66..98])?;
    let r = seckey(&ct[164..])?;
    for k in [&ct[98..131], &ct[131..164]] {
        if k == g || k == encrypt_pubkey {
            return Err(Error::VerifyFailed);
        }
    }

    // R1 and R2 are the same multiple of G and E.
    let c = challenge(ct, bind);
    let t1 = ProjectivePoint::GENERATOR * r + r1 * c;
    let t2 = pe * r + r2 * c;
    if ser(&t1).ok().as_ref().map(|b| &b[..]) != Some(&ct[98..131]) || ser(&t2).ok().as_ref().map(|b| &b[..]) != Some(&ct[131..164]) {
        return Err(Error::VerifyFailed);
    }

    // R1 = s⁻¹ · (m·G + R2.x·P): an ECDSA signature once the nonce is taken off R2.
    let r2x = x_scalar(&r2);
    let m = reduce(msg);
    if bool::from(r2x.is_zero()) || bool::from(m.is_zero()) {
        return Err(Error::VerifyFailed);
    }
    let t = (ProjectivePoint::GENERATOR * m + ps * r2x) * invert(&s)?;
    if ser(&t).ok().as_ref().map(|b| &b[..]) != Some(&ct[..33]) {
        return Err(Error::VerifyFailed);
    }
    Ok(())
}

/// Decrypt `ct` with the encryption key's secret. Returns a DER signature with low s, without
/// a hash type byte.
pub fn dec_sig(encrypt_key: &[u8; 32], ct: &[u8; CIPHERTEXT_LEN]) -> Result<Vec<u8>, Error> {
    let r2 = point(&ct[33..66])?;
    let s = seckey(&ct[66..98])?;
    let e = seckey(encrypt_key)?;
    let mut sig_s = s * invert(&e)?;
    if bool::from(sig_s.is_high()) {
        sig_s = -sig_s;
    }
    Ok(der(&x_scalar(&r2), &sig_s))
}

/// The encryption key's secret, from the ciphertext and the signature decrypted from it.
/// `sig_der` carries no hash type byte.
pub fn rec_enc_key(encrypt_pubkey: &[u8; 33], ct: &[u8; CIPHERTEXT_LEN], sig_der: &[u8]) -> Result<[u8; 32], Error> {
    let s_ct = seckey(&ct[66..98])?;
    let (_, sig_s) = parse_der(sig_der)?;
    let y = invert(&sig_s)? * s_ct;
    for y in [y, -y] {
        if ser(&(ProjectivePoint::GENERATOR * y)).ok().as_ref() == Some(encrypt_pubkey) {
            return Ok(y.to_bytes().into());
        }
    }
    Err(Error::KeyNotRecovered)
}

fn der_int(out: &mut Vec<u8>, v: &Scalar) {
    let bytes: [u8; 32] = v.to_bytes().into();
    let start = bytes.iter().position(|b| *b != 0).unwrap_or(31);
    let pad = bytes[start] >= 0x80;
    out.push(0x02);
    out.push((32 - start + usize::from(pad)) as u8);
    if pad {
        out.push(0);
    }
    out.extend_from_slice(&bytes[start..]);
}

pub(crate) fn der(r: &Scalar, s: &Scalar) -> Vec<u8> {
    let mut body = Vec::with_capacity(70);
    der_int(&mut body, r);
    der_int(&mut body, s);
    let mut out = vec![0x30, body.len() as u8];
    out.extend_from_slice(&body);
    out
}

fn parse_der_int(rest: &[u8]) -> Result<(Scalar, &[u8]), Error> {
    let bad = Error::InvalidSignature;
    if rest.len() < 2 {
        return Err(bad);
    }
    let (tag, len, rest) = (rest[0], usize::from(rest[1]), &rest[2..]);
    if tag != 0x02 || len == 0 || len > 33 || rest.len() < len {
        return Err(bad);
    }
    let (mut v, rest) = rest.split_at(len);
    // No negative values, and no padding that is not needed.
    if v[0] >= 0x80 || (len > 1 && v[0] == 0 && v[1] < 0x80) {
        return Err(bad);
    }
    if v[0] == 0 {
        v = &v[1..];
    }
    if v.len() > 32 {
        return Err(bad);
    }
    let mut bytes = [0u8; 32];
    bytes[32 - v.len()..].copy_from_slice(v);
    Ok((seckey(&bytes).map_err(|_| bad)?, rest))
}

pub(crate) fn parse_der(sig: &[u8]) -> Result<(Scalar, Scalar), Error> {
    let bad = Error::InvalidSignature;
    if sig.len() < 8 || sig.len() > 72 || sig[0] != 0x30 || usize::from(sig[1]) != sig.len() - 2 {
        return Err(bad);
    }
    let (r, rest) = parse_der_int(&sig[2..])?;
    let (s, rest) = parse_der_int(rest)?;
    if !rest.is_empty() {
        return Err(bad);
    }
    Ok((r, s))
}
