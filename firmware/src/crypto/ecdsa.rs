//! P-256 ECDSA verification composed over the backend's scalar
//! multiplication.
//!
//! Portable under [`super::soft`]'s rules: `p256_mul` is whatever the parent
//! module names so.

use rustls::pki_types::InvalidSignature;

/// The P-256 generator's affine coordinates, x then y, big-endian.
pub const P256_G: [u8; 64] = [
    0x6b, 0x17, 0xd1, 0xf2, 0xe1, 0x2c, 0x42, 0x47, 0xf8, 0xbc, 0xe6, 0xe5, 0x63, 0xa4, 0x40, 0xf2,
    0x77, 0x03, 0x7d, 0x81, 0x2d, 0xeb, 0x33, 0xa0, 0xf4, 0xa1, 0x39, 0x45, 0xd8, 0x98, 0xc2, 0x96,
    0x4f, 0xe3, 0x42, 0xe2, 0xfe, 0x1a, 0x7f, 0x9b, 0x8e, 0xe7, 0xeb, 0x4a, 0x7c, 0x0f, 0x9e, 0x16,
    0x2b, 0xce, 0x33, 0x57, 0x6b, 0x31, 0x5e, 0xce, 0xcb, 0xb6, 0x40, 0x68, 0x37, 0xbf, 0x51, 0xf5,
];

/// ECDSA P-256 verification of a prehashed message, with both scalar
/// multiplications of `u1·G + u2·Q` on the backend's `p256_mul` and the rest in
/// software. Accepts exactly what `p256::ecdsa::VerifyingKey::verify_prehash`
/// does, high-s signatures included; `signature` is ASN.1 DER and
/// `public_key` SEC1.
pub fn p256_verify_prehash(
    public_key: &[u8],
    prehash: &[u8],
    signature: &[u8],
) -> Result<(), InvalidSignature> {
    use p256::elliptic_curve::Field;
    use p256::elliptic_curve::group::Group;
    use p256::elliptic_curve::ops::Reduce;
    use p256::elliptic_curve::point::AffineCoordinates;
    use p256::elliptic_curve::sec1::{FromEncodedPoint, ToEncodedPoint};
    use p256::{AffinePoint, FieldBytes, ProjectivePoint, Scalar, U256};

    let key = p256::PublicKey::from_sec1_bytes(public_key).map_err(|_| InvalidSignature)?;
    // Rejects r or s outside [1, n-1].
    let sig = p256::ecdsa::Signature::from_der(signature).map_err(|_| InvalidSignature)?;

    // bits2field, as the `ecdsa` crate does it: the leftmost 256 bits of a
    // longer hash, a shorter one left-padded, under 128 bits refused.
    let mut z = FieldBytes::default();
    match prehash.len() {
        0..16 => return Err(InvalidSignature),
        n @ 16..32 => z[32 - n..].copy_from_slice(prehash),
        _ => z.copy_from_slice(&prehash[..32]),
    }
    let z = <Scalar as Reduce<U256>>::reduce_bytes(&z);

    let (r, s) = sig.split_scalars();
    let w = Option::<Scalar>::from(s.as_ref().invert()).ok_or(InvalidSignature)?;
    let u1 = z * w;
    let u2 = *r * w;

    let mul = |k: &Scalar, point: &[u8; 64]| -> Result<ProjectivePoint, InvalidSignature> {
        let xy = super::p256_mul(&k.to_bytes().into(), point).ok_or(InvalidSignature)?;
        let encoded =
            p256::EncodedPoint::from_affine_coordinates(xy[..32].into(), xy[32..].into(), false);
        Option::<AffinePoint>::from(AffinePoint::from_encoded_point(&encoded))
            .map(ProjectivePoint::from)
            .ok_or(InvalidSignature)
    };
    let q = key.to_encoded_point(false);
    let q: &[u8; 64] = q.as_bytes()[1..].try_into().map_err(|_| InvalidSignature)?;
    // u1 is zero when z is a multiple of n; u2 never is, r and w being units.
    let p1 = if bool::from(u1.is_zero()) {
        ProjectivePoint::IDENTITY
    } else {
        mul(&u1, &P256_G)?
    };
    // Complete addition: correct for u1·G == u2·Q, and the identity for
    // u1·G == -u2·Q.
    let big_r = p1 + mul(&u2, q)?;
    if bool::from(big_r.is_identity()) {
        return Err(InvalidSignature);
    }
    let x = big_r.to_affine().x();
    if <Scalar as Reduce<U256>>::reduce_bytes(&x) == *r {
        Ok(())
    } else {
        Err(InvalidSignature)
    }
}
