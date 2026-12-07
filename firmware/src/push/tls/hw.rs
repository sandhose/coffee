//! The board's backend of [`super::provider`]. Each item is either the chip's
//! accelerator or re-exported from `soft`, with the contract
//! documented there.

pub use super::soft::{Aes128, Sha256};

/// Checks each accelerated primitive against `soft` at boot, under
/// the `crypto-selftest` feature.
pub fn selftest() {
    defmt::info!("crypto selftest: no accelerated primitives to test");
}
