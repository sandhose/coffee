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
