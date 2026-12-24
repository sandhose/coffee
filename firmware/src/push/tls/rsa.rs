//! [`super::rsa_verify`] as rustls signature algorithms for
//! [`super::provider`]: PKCS#1 v1.5 for certificate signatures and RSASSA-PSS
//! for TLS 1.3's CertificateVerify.
//!
//! Portable under the provider's rules and included by the host proof the
//! same way.

use rustls::pki_types::{
    AlgorithmIdentifier, InvalidSignature, SignatureVerificationAlgorithm, alg_id,
};

use super::provider::before_op;
use super::rsa_verify::Rsa;

impl SignatureVerificationAlgorithm for Rsa {
    fn verify_signature(
        &self,
        public_key: &[u8],
        message: &[u8],
        signature: &[u8],
    ) -> Result<(), InvalidSignature> {
        before_op(|| self.verify(public_key, message, signature))
    }

    fn public_key_alg_id(&self) -> AlgorithmIdentifier {
        alg_id::RSA_ENCRYPTION
    }

    fn signature_alg_id(&self) -> AlgorithmIdentifier {
        self.alg_id()
    }
}
