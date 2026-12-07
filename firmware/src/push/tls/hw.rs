//! The board's backend of [`super::provider`]. Each item is either the chip's
//! accelerator or re-exported from `soft`, with the contract
//! documented there.

pub mod aes;
pub mod ecc;
pub mod sha;

pub use aes::Aes128;
pub use ecc::p256_mul;
pub use sha::Sha256;

pub use super::soft::rsa_public;

/// Checks each accelerated primitive against `soft` at boot, under
/// the `crypto-selftest` feature.
pub fn selftest() {
    sha::selftest();
    aes::selftest();
    ecc::selftest();
}
