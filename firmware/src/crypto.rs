//! The chip's cryptographic accelerators, their software fallback [`soft`],
//! and the signature verifications built on them. Each primitive is either an
//! accelerator or falls back to `soft`, with the contract documented there.

pub mod aes;
pub mod ecc;
pub mod ecdsa;
pub mod report;
pub mod rsa;
pub mod rsa_verify;
pub mod sha;
pub mod soft;

pub use aes::Aes128;
pub use ecc::p256_mul;
pub use rsa::rsa_public;
pub use sha::Sha256;

/// Checks each accelerated primitive against `soft` at boot, under
/// the `crypto-selftest` feature, and records the outcomes and timings in
/// [`report`] for `/metrics`.
///
/// Call after every `start` and after `crate::wdt::arm`. It feeds the
/// watchdog between checks and never inside one, so a check that hangs resets
/// the board. The slowest check, a 4096-bit public operation in software,
/// takes well under a second; [`crate::wdt::MWDT_TIMEOUT`] is 8 s.
pub fn selftest() {
    crate::wdt::feed_now();
    sha::selftest();
    crate::wdt::feed_now();
    aes::selftest();
    crate::wdt::feed_now();
    ecc::selftest();
    crate::wdt::feed_now();
    rsa::selftest();
}
