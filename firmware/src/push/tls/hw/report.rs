//! The `jura_crypto_selftest_*` series: what [`super::selftest`] found at
//! boot, rendered on `/metrics` under the `crypto-selftest` feature.
//!
//! A primitive's series are absent until its check has run, so a missing
//! `jura_crypto_selftest_pass` means "not run" and a 0 means "failed". Each
//! timing is one run of what the check measures: 16 KiB of SHA-256, an
//! AES-128-GCM seal of 1 KiB, one P-256 multiplication, one P-256 ECDSA
//! verification, one RSA public operation per modulus size, and one RSA
//! signature verification. `backend="hw_ct"` is the RSA accelerator with
//! its constant-time mode on, `backend="hw"` with it off.
//!
//! The block is about 1.9 KiB and goes last in the body. Beside
//! `coffee_core::render`'s 24-product worst case it fits
//! [`crate::scratch::BODY_LEN`] only by using up the 1 KiB margin that
//! budget keeps, so an exposition that outgrows the buffer loses these lines
//! first.

use core::fmt::Write as _;
use core::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use coffee_core::render::BufWriter;

/// A selftested primitive, and its `primitive` label.
#[derive(Clone, Copy)]
pub enum Primitive {
    Sha256,
    /// AES-128 block encryption.
    Aes128,
    Aes128Gcm,
    P256Mul,
    P256Verify,
    /// The public operation at each modulus size.
    Rsa2048,
    Rsa3072,
    Rsa4096,
    /// PKCS#1 v1.5 verification with a 2048-bit key.
    RsaPkcs1,
    /// PSS verification with a 3072-bit key.
    RsaPss,
}

impl Primitive {
    const ALL: [Self; 10] = [
        Self::Sha256,
        Self::Aes128,
        Self::Aes128Gcm,
        Self::P256Mul,
        Self::P256Verify,
        Self::Rsa2048,
        Self::Rsa3072,
        Self::Rsa4096,
        Self::RsaPkcs1,
        Self::RsaPss,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Sha256 => "sha256",
            Self::Aes128 => "aes128",
            Self::Aes128Gcm => "aes128_gcm",
            Self::P256Mul => "p256_mul",
            Self::P256Verify => "p256_verify",
            Self::Rsa2048 => "rsa2048",
            Self::Rsa3072 => "rsa3072",
            Self::Rsa4096 => "rsa4096",
            Self::RsaPkcs1 => "rsa_pkcs1",
            Self::RsaPss => "rsa_pss",
        }
    }
}

/// Where a timed run happened, and its `backend` label.
#[derive(Clone, Copy)]
pub enum Backend {
    Hw,
    /// The RSA accelerator in constant-time mode.
    HwCt,
    Soft,
}

impl Backend {
    const ALL: [Self; 3] = [Self::Hw, Self::HwCt, Self::Soft];

    fn label(self) -> &'static str {
        match self {
            Self::Hw => "hw",
            Self::HwCt => "hw_ct",
            Self::Soft => "soft",
        }
    }
}

const NOT_RUN: u8 = 0;
const FAILED: u8 = 1;
const PASSED: u8 = 2;

/// Stands for a timing that was not taken; [`record_micros`] stores at most
/// one less.
const UNMEASURED: u32 = u32::MAX;

static PASS: [AtomicU8; Primitive::ALL.len()] =
    [const { AtomicU8::new(NOT_RUN) }; Primitive::ALL.len()];

static MICROS: [[AtomicU32; Backend::ALL.len()]; Primitive::ALL.len()] =
    [const { [const { AtomicU32::new(UNMEASURED) }; Backend::ALL.len()] }; Primitive::ALL.len()];

/// Records the outcome of `primitive`'s check.
pub fn record_pass(primitive: Primitive, pass: bool) {
    PASS[primitive as usize].store(if pass { PASSED } else { FAILED }, Ordering::Relaxed);
}

/// Records one timed run of `primitive` on `backend`.
pub fn record_micros(primitive: Primitive, backend: Backend, micros: u64) {
    let micros = u32::try_from(micros)
        .unwrap_or(u32::MAX)
        .min(UNMEASURED - 1);
    MICROS[primitive as usize][backend as usize].store(micros, Ordering::Relaxed);
}

/// Appends the series recorded so far to a `/metrics` body.
pub fn render(out: &mut BufWriter<'_>) {
    let mut header = true;
    for primitive in Primitive::ALL {
        let pass = match PASS[primitive as usize].load(Ordering::Relaxed) {
            NOT_RUN => continue,
            state => u8::from(state == PASSED),
        };
        if core::mem::take(&mut header) {
            let _ = out.write_str(
                "# HELP jura_crypto_selftest_pass Boot selftest outcome; absent until run.\n\
                 # TYPE jura_crypto_selftest_pass gauge\n",
            );
        }
        let _ = writeln!(
            out,
            "jura_crypto_selftest_pass{{primitive=\"{}\"}} {pass}",
            primitive.label()
        );
    }

    let mut header = true;
    for primitive in Primitive::ALL {
        for backend in Backend::ALL {
            let micros = MICROS[primitive as usize][backend as usize].load(Ordering::Relaxed);
            if micros == UNMEASURED {
                continue;
            }
            if core::mem::take(&mut header) {
                let _ = out.write_str(
                    "# HELP jura_crypto_selftest_micros Boot selftest timing in microseconds.\n\
                     # TYPE jura_crypto_selftest_micros gauge\n",
                );
            }
            let _ = writeln!(
                out,
                "jura_crypto_selftest_micros{{primitive=\"{}\",backend=\"{}\"}} {micros}",
                primitive.label(),
                backend.label()
            );
        }
    }
}
