//! The board's backend of [`super::provider`]. Each item is either the chip's
//! accelerator or re-exported from `soft`, with the contract
//! documented there.

pub mod sha;

pub use super::soft::Aes128;
pub use sha::Sha256;

/// Checks each accelerated primitive against `soft` at boot, under
/// the `crypto-selftest` feature.
pub fn selftest() {
    sha::selftest();
}
