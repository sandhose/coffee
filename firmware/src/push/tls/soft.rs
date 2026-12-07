//! The software backend of [`super::provider`]: RustCrypto implementations
//! of the primitives the provider reaches through `super::backend`.
//!
//! Portable under the same rules as the provider, so the host proof in
//! `tools/tls-proof` uses this file as its whole backend. Every backend
//! exports the same names with the same trait contracts, listed per item.

/// SHA-256: digest 0.10 `Digest + Clone + BlockSizeUser`.
pub type Sha256 = sha2::Sha256;

/// AES-128 block encryption: cipher 0.4 `BlockEncrypt + KeyInit +
/// BlockSizeUser<BlockSize = U16>`, as `aes_gcm::AesGcm<Aes128, U12>` needs.
pub type Aes128 = aes_gcm::aes::Aes128;

/// P-256 scalar multiplication `k·P`.
///
/// `k` is a big-endian scalar; `point` is P's affine coordinates x then y,
/// each 32 bytes big-endian, and so is the result. `None` when `k` is not in
/// `[1, n-1]` or P is not on the curve; otherwise the result is never the
/// point at infinity, the group order being prime. Not constant-time in `k`
/// on every backend.
pub fn p256_mul(k: &[u8; 32], point: &[u8; 64]) -> Option<[u8; 64]> {
    use p256::elliptic_curve::sec1::{FromEncodedPoint, ToEncodedPoint};

    let k = Option::<p256::NonZeroScalar>::from(p256::NonZeroScalar::from_repr((*k).into()))?;
    let (x, y) = point.split_at(32);
    let encoded = p256::EncodedPoint::from_affine_coordinates(x.into(), y.into(), false);
    let p = Option::<p256::AffinePoint>::from(p256::AffinePoint::from_encoded_point(&encoded))?;
    let q = (p256::ProjectivePoint::from(p) * *k).to_affine();
    let q = q.to_encoded_point(false);
    let mut out = [0; 64];
    out[..32].copy_from_slice(q.x()?);
    out[32..].copy_from_slice(q.y()?);
    Some(out)
}
