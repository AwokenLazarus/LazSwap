//! Points, scalars and DER signatures on secp256k1: the pieces [`crate::ecdsa_adaptor`] and
//! [`crate::sign`] share.

use k256::elliptic_curve::ops::Reduce;
use k256::elliptic_curve::point::AffineCoordinates;
use k256::elliptic_curve::sec1::{FromEncodedPoint, ToEncodedPoint};
use k256::elliptic_curve::PrimeField;
use k256::{AffinePoint, EncodedPoint, FieldBytes, ProjectivePoint, Scalar, U256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Not a compressed point on the curve.
    InvalidPoint,
    /// Zero, or not below the group order.
    InvalidScalar,
    /// Not a strict DER signature with both values in range.
    InvalidSignature,
    /// The adaptor signature is not this signer's signature on this message encrypted to this key.
    VerifyFailed,
    /// The signature is not a decryption of the adaptor signature under this encryption key.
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

pub(crate) fn invert(s: &Scalar) -> Result<Scalar, Error> {
    Option::<Scalar>::from(s.invert()).ok_or(Error::Degenerate)
}

/// The x coordinate of a point, reduced into the scalar field.
pub(crate) fn x_scalar(p: &ProjectivePoint) -> Scalar {
    let x: [u8; 32] = p.to_affine().x().into();
    reduce(&x)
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
