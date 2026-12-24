//! The software backend of [`super`]: RustCrypto implementations of the
//! primitives the portable modules and the TLS provider reach by name.
//!
//! Portable: no esp-hal, no defmt, no `crate::` paths, so the host proof in
//! `tools/tls-proof` includes this file by path and uses it as its whole
//! backend. Every backend exports the same names with the same trait
//! contracts, listed per item.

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

extern crate alloc;

use alloc::vec;

use crypto_bigint::modular::montgomery_reduction;
use crypto_bigint::{Limb, U4096, Uint, Word};

/// The RSA public operation: writes `s^e mod n` to `out`, big-endian and
/// `n.len()` bytes long.
///
/// The caller guarantees: `n` is odd, 2048 to 4096 bits, without a leading
/// zero byte; `s` and `out` are `n.len()` bytes and `s < n`; `e` is odd and
/// at least 3. Other inputs leave `out` unspecified.
pub fn rsa_public(n: &[u8], e: u32, s: &[u8], out: &mut [u8]) {
    if n.last().is_none_or(|b| b & 1 == 0) || e < 3 {
        return;
    }
    // 512 bytes each, so on the heap.
    let mut v = vec![U4096::ZERO; 3];
    let [m, base, acc] = &mut v[..] else {
        return;
    };
    load_be(n, m);
    load_be(s, acc);
    let neg_inv = montgomery_params(m, base);
    // Into Montgomery form: s·R²·R⁻¹ = s·R.
    mont_mul_assign(acc, base, m, neg_inv);
    base.clone_from(acc);
    for i in (0..u32::BITS - 1 - e.leading_zeros()).rev() {
        mont_square_assign(acc, m, neg_inv);
        if (e >> i) & 1 == 1 {
            mont_mul_assign(acc, base, m, neg_inv);
        }
    }
    mont_mul_assign(acc, &U4096::ONE, m, neg_inv);
    store_be(acc, out);
}

/// Montgomery constants of an odd modulus `m` for R = 2^`Uint::<LIMBS>::BITS`:
/// writes R² mod m to `r2` and returns -m⁻¹ mod 2^`Limb::BITS`.
pub fn montgomery_params<const LIMBS: usize>(m: &Uint<LIMBS>, r2: &mut Uint<LIMBS>) -> Limb {
    let low = Uint::<1>::from_words([m.as_words()[0]]);
    let neg_inv = Limb(low.inv_mod2k_vartime(Limb::BITS).as_words()[0]).wrapping_neg();

    // R mod m = (R - 1) mod m + 1, since an odd m > 1 does not divide R.
    *r2 = Uint::MAX.const_rem(m).0.wrapping_add(&Uint::ONE);
    // With BITS = c·2^j, c doublings give 2^c·R, and each Montgomery squaring
    // maps 2^k·R to 2^(2k)·R, so j of them reach 2^BITS·R = R².
    let j = Uint::<LIMBS>::BITS.trailing_zeros();
    for _ in 0..Uint::<LIMBS>::BITS >> j {
        *r2 = r2.add_mod(r2, m);
    }
    for _ in 0..j {
        mont_square_assign(r2, m, neg_inv);
    }
    neg_inv
}

/// `x = x·y·R⁻¹ mod m`, for `x, y < m`.
#[inline(never)]
fn mont_mul_assign<const LIMBS: usize>(
    x: &mut Uint<LIMBS>,
    y: &Uint<LIMBS>,
    m: &Uint<LIMBS>,
    neg_inv: Limb,
) {
    *x = montgomery_reduction(&x.mul_wide(y), m, neg_inv);
}

/// `x = x²·R⁻¹ mod m`, for `x < m`.
#[inline(never)]
fn mont_square_assign<const LIMBS: usize>(x: &mut Uint<LIMBS>, m: &Uint<LIMBS>, neg_inv: Limb) {
    *x = montgomery_reduction(&x.square_wide(), m, neg_inv);
}

const WORD_BYTES: usize = core::mem::size_of::<Word>();

/// Reads a big-endian integer into `u`; bytes beyond its width are dropped.
fn load_be<const LIMBS: usize>(bytes: &[u8], u: &mut Uint<LIMBS>) {
    let words = u.as_words_mut();
    words.fill(0);
    for (i, b) in bytes.iter().rev().take(LIMBS * WORD_BYTES).enumerate() {
        words[i / WORD_BYTES] |= Word::from(*b) << (8 * (i % WORD_BYTES));
    }
}

/// Writes the low `out.len()` bytes of `u`, big-endian.
fn store_be<const LIMBS: usize>(u: &Uint<LIMBS>, out: &mut [u8]) {
    let words = u.as_words();
    for (i, b) in out.iter_mut().rev().take(LIMBS * WORD_BYTES).enumerate() {
        *b = (words[i / WORD_BYTES] >> (8 * (i % WORD_BYTES))) as u8;
    }
}
