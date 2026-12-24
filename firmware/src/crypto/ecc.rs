//! P-256 scalar multiplication on the ESP32-C6's ECC accelerator.
//!
//! The blocking driver lives in [`DRIVER`] from [`start`] on; each
//! multiplication takes it out under a critical section, busy-waits on the
//! peripheral with interrupts enabled, and puts it back. Before [`start`],
//! [`p256_mul`] runs in software.
//!
//! The accelerator has no constant-time mode on this chip, so the duration
//! and power draw of a multiplication may depend on the scalar. The one
//! secret scalar it sees is the ephemeral ECDH key, used for a single
//! handshake: a remote observer gets one timing sample per key, blurred by
//! Wi-Fi and TCP jitter, which is not enough to recover it; a probe on the
//! board's power or EM emissions is outside what this device defends against.

use core::cell::RefCell;

use critical_section::Mutex;
use esp_hal::Blocking;
use esp_hal::ecc::{Config, Ecc, EllipticCurve};
use esp_hal::peripherals::ECC;
use p256::elliptic_curve::zeroize::Zeroize;

use crate::push::tls::provider::{P256_G, p256_verify_prehash};
use crate::push::tls::soft;

static DRIVER: Mutex<RefCell<Option<Ecc<'static, Blocking>>>> = Mutex::new(RefCell::new(None));

/// Starts the accelerator and keeps its driver for the life of the program.
pub fn start(ecc: ECC<'static>) {
    let driver = Ecc::new(ecc, Config::default());
    critical_section::with(|cs| *DRIVER.borrow_ref_mut(cs) = Some(driver));
}

/// [`soft::p256_mul`]'s contract, on the accelerator once [`start`] has run.
pub fn p256_mul(k: &[u8; 32], point: &[u8; 64]) -> Option<[u8; 64]> {
    // The accelerator returns a wrong point for a scalar of one.
    if *k == scalar(1) {
        return soft::p256_mul(k, point);
    }
    hw_mul(k, point).unwrap_or_else(|| soft::p256_mul(k, point))
}

/// The accelerator's multiplication, or `None` while the driver is not
/// started or is in use.
fn hw_mul(k: &[u8; 32], point: &[u8; 64]) -> Option<Option<[u8; 64]>> {
    // The accelerator's result for a scalar of zero or at least n is
    // unspecified, so such scalars never reach it.
    let in_range: bool = p256::NonZeroScalar::from_repr((*k).into()).is_some().into();
    if !in_range {
        return Some(None);
    }
    let mut ecc = critical_section::with(|cs| DRIVER.borrow_ref_mut(cs).take())?;

    // The driver's operands and results are little-endian.
    let mut k_le = *k;
    k_le.reverse();
    let mut px = [0; 32];
    let mut py = [0; 32];
    px.copy_from_slice(&point[..32]);
    py.copy_from_slice(&point[32..]);
    px.reverse();
    py.reverse();

    let mut qx = [0; 32];
    let mut qy = [0; 32];
    let on_curve = ecc
        .affine_point_verification_multiplication(EllipticCurve::P256, &k_le, &px, &py)
        .is_ok_and(|result| result.read_affine_point_result(&mut qx, &mut qy).is_ok());
    k_le.zeroize();
    // The scalar and, after a key exchange, the shared secret stay in the
    // peripheral's memory until overwritten.
    let regs = ECC::regs();
    regs.k_mem_iter().for_each(|word| word.reset());
    regs.px_mem_iter().for_each(|word| word.reset());
    regs.py_mem_iter().for_each(|word| word.reset());
    critical_section::with(|cs| *DRIVER.borrow_ref_mut(cs) = Some(ecc));

    if !on_curve {
        return Some(None);
    }
    let mut out = [0; 64];
    for (o, b) in out[..32].iter_mut().zip(qx.iter().rev()) {
        *o = *b;
    }
    for (o, b) in out[32..].iter_mut().zip(qy.iter().rev()) {
        *o = *b;
    }
    Some(Some(out))
}

/// Wycheproof ecdsa_secp256r1_sha256 test 1: public key (SEC1 uncompressed),
/// SHA-256 of the empty message, DER signature.
const ECDSA_KEY: [u8; 65] = [
    0x04, 0x04, 0xaa, 0xec, 0x73, 0x63, 0x57, 0x26, 0xf2, 0x13, 0xfb, 0x8a, 0x9e, 0x64, 0xda, 0x3b,
    0x86, 0x32, 0xe4, 0x14, 0x95, 0xa9, 0x44, 0xd0, 0x04, 0x5b, 0x52, 0x2e, 0xba, 0x72, 0x40, 0xfa,
    0xd5, 0x87, 0xd9, 0x31, 0x57, 0x98, 0xaa, 0xa3, 0xa5, 0xba, 0x01, 0x77, 0x57, 0x87, 0xce, 0xd0,
    0x5e, 0xaa, 0xf7, 0xb4, 0xe0, 0x9f, 0xc8, 0x1d, 0x6d, 0x1a, 0xa5, 0x46, 0xe8, 0x36, 0x5d, 0x52,
    0x5d,
];
const ECDSA_DIGEST: [u8; 32] = [
    0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f, 0xb9, 0x24,
    0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b, 0x78, 0x52, 0xb8, 0x55,
];
const ECDSA_SIG: [u8; 71] = [
    0x30, 0x45, 0x02, 0x21, 0x00, 0xb2, 0x92, 0xa6, 0x19, 0x33, 0x9f, 0x6e, 0x56, 0x7a, 0x30, 0x5c,
    0x95, 0x1c, 0x0d, 0xcb, 0xcc, 0x42, 0xd1, 0x6e, 0x47, 0xf2, 0x19, 0xf9, 0xe9, 0x8e, 0x76, 0xe0,
    0x9d, 0x87, 0x70, 0xb3, 0x4a, 0x02, 0x20, 0x01, 0x77, 0xe6, 0x04, 0x92, 0xc5, 0xa8, 0x24, 0x2f,
    0x76, 0xf0, 0x7b, 0xfe, 0x36, 0x61, 0xbd, 0xe5, 0x9e, 0xc2, 0xa1, 0x7c, 0xe5, 0xbd, 0x2d, 0xab,
    0x2a, 0xbe, 0xbd, 0xf8, 0x9a, 0x62, 0xe2,
];

fn scalar(low: u8) -> [u8; 32] {
    let mut k = [0; 32];
    k[31] = low;
    k
}

fn elapsed_us(f: impl FnOnce() -> bool) -> (bool, u64) {
    let started = esp_hal::time::Instant::now();
    let ok = f();
    (ok, started.elapsed().as_micros())
}

/// Compares the accelerator with [`soft::p256_mul`] on fixed operands, checks
/// that an off-curve point is refused, and logs the timings of one
/// multiplication on each and of one P-256 ECDSA verification.
pub fn selftest() {
    use defmt::{info, warn};

    use super::report::{self, Backend, Primitive};

    let mut q = [0; 64];
    q.copy_from_slice(&ECDSA_KEY[1..]);
    let n_minus_1: [u8; 32] = [
        0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xbc, 0xe6, 0xfa, 0xad, 0xa7, 0x17, 0x9e, 0x84, 0xf3, 0xb9, 0xca, 0xc2, 0xfc, 0x63,
        0x25, 0x50,
    ];
    let scalars = [scalar(2), scalar(3), scalar(7), n_minus_1, ECDSA_DIGEST];

    let mut mismatches = 0u32;
    let mut unavailable = false;
    for point in [&P256_G, &q] {
        for k in &scalars {
            crate::wdt::feed_now();
            match hw_mul(k, point) {
                None => unavailable = true,
                Some(hw) => {
                    let sw = soft::p256_mul(k, point);
                    if hw.is_none() || hw != sw {
                        mismatches += 1;
                    }
                }
            }
        }
    }
    if unavailable {
        report::record_pass(Primitive::P256Mul, false);
        warn!("crypto selftest: P-256 FAIL, the ECC accelerator is not started");
        return;
    }

    crate::wdt::feed_now();
    let mut off_curve = q;
    off_curve[63] ^= 1;
    let off_curve_refused = hw_mul(&scalars[4], &off_curve) == Some(None);
    let zero_refused = hw_mul(&scalar(0), &P256_G) == Some(None);

    let pass = mismatches == 0 && off_curve_refused && zero_refused;
    report::record_pass(Primitive::P256Mul, pass);
    if pass {
        info!("crypto selftest: P-256 multiplication pass");
    } else {
        warn!(
            "crypto selftest: P-256 multiplication FAIL: {=u32} mismatches, off-curve refused {=bool}, zero refused {=bool}",
            mismatches, off_curve_refused, zero_refused
        );
    }

    crate::wdt::feed_now();
    let (_, hw_us) = elapsed_us(|| hw_mul(&ECDSA_DIGEST, &q).is_some());
    crate::wdt::feed_now();
    let (_, sw_us) = elapsed_us(|| soft::p256_mul(&ECDSA_DIGEST, &q).is_some());
    crate::wdt::feed_now();
    let (verified, verify_us) =
        elapsed_us(|| p256_verify_prehash(&ECDSA_KEY, &ECDSA_DIGEST, &ECDSA_SIG).is_ok());
    report::record_micros(Primitive::P256Mul, Backend::Hw, hw_us);
    report::record_micros(Primitive::P256Mul, Backend::Soft, sw_us);
    report::record_pass(Primitive::P256Verify, verified);
    report::record_micros(Primitive::P256Verify, Backend::Hw, verify_us);
    let ms = |us: u64| us as f32 / 1000.0;
    info!(
        "crypto selftest: P-256 mul {=f32} ms on the accelerator, {=f32} ms in software; ECDSA verify {} in {=f32} ms",
        ms(hw_us),
        ms(sw_us),
        if verified { "pass" } else { "FAIL" },
        ms(verify_us)
    );
}
