//! RSA signature verification for [`super::provider`]: PKCS#1 v1.5 for
//! certificate signatures and RSASSA-PSS for TLS 1.3's CertificateVerify,
//! each with SHA-256 or SHA-384.
//!
//! Portable under the provider's rules and included by the host proof the
//! same way. The public operation is `super::backend::rsa_public`; padding
//! checks rebuild or fully decode the encoded message and accept nothing
//! else.

extern crate alloc;

use alloc::vec;

use rustls::pki_types::{
    AlgorithmIdentifier, InvalidSignature, SignatureVerificationAlgorithm, alg_id,
};
use sha2::{Digest, Sha384};

use super::backend::{Sha256, rsa_public};
use super::provider::before_op;

/// Accepted modulus sizes, in bits.
const MIN_BITS: usize = 2048;
const MAX_BITS: usize = 4096;

#[derive(Debug, Clone, Copy)]
enum Padding {
    Pkcs1,
    /// MGF1 with the signature's hash and a salt as long as the digest.
    Pss,
}

#[derive(Debug, Clone, Copy)]
enum Hash {
    Sha256,
    Sha384,
}

/// The longest digest, SHA-384's.
const MAX_DIGEST: usize = 48;

impl Hash {
    fn len(self) -> usize {
        match self {
            Hash::Sha256 => 32,
            Hash::Sha384 => 48,
        }
    }

    /// Hashes the concatenation of `parts` into the front of `out`.
    fn digest<'o>(self, parts: &[&[u8]], out: &'o mut [u8; MAX_DIGEST]) -> &'o [u8] {
        match self {
            Hash::Sha256 => {
                let mut h = Sha256::new();
                for p in parts {
                    h.update(p);
                }
                out[..32].copy_from_slice(&h.finalize());
            }
            Hash::Sha384 => {
                let mut h = Sha384::new();
                for p in parts {
                    h.update(p);
                }
                out.copy_from_slice(&h.finalize());
            }
        }
        &out[..self.len()]
    }

    /// The DER `DigestInfo` up to the digest, from RFC 8017 section 9.2,
    /// note 1.
    fn digest_info_prefix(self) -> &'static [u8] {
        match self {
            Hash::Sha256 => &[
                0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02,
                0x01, 0x05, 0x00, 0x04, 0x20,
            ],
            Hash::Sha384 => &[
                0x30, 0x41, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02,
                0x02, 0x05, 0x00, 0x04, 0x30,
            ],
        }
    }
}

/// RSA signature verification with an `rsaEncryption` key of 2048 to 4096
/// bits and an odd public exponent from 3 to 2^32 - 1.
#[derive(Debug)]
pub struct Rsa {
    padding: Padding,
    hash: Hash,
}

pub static RSA_PKCS1_SHA256: Rsa = Rsa {
    padding: Padding::Pkcs1,
    hash: Hash::Sha256,
};
pub static RSA_PKCS1_SHA384: Rsa = Rsa {
    padding: Padding::Pkcs1,
    hash: Hash::Sha384,
};
pub static RSA_PSS_SHA256: Rsa = Rsa {
    padding: Padding::Pss,
    hash: Hash::Sha256,
};
pub static RSA_PSS_SHA384: Rsa = Rsa {
    padding: Padding::Pss,
    hash: Hash::Sha384,
};

impl Rsa {
    /// [`SignatureVerificationAlgorithm::verify_signature`] without the
    /// provider's [`before_op`] hook, so it runs before the provider is
    /// installed.
    pub(super) fn verify(
        &self,
        public_key: &[u8],
        message: &[u8],
        signature: &[u8],
    ) -> Result<(), InvalidSignature> {
        let (n, e) = parse_public_key(public_key).ok_or(InvalidSignature)?;
        // Same length and big-endian, so byte order is numeric order.
        if signature.len() != n.len() || signature >= n {
            return Err(InvalidSignature);
        }
        let mut em = vec![0u8; n.len()];
        rsa_public(n, e, signature, &mut em);
        let ok = match self.padding {
            Padding::Pkcs1 => pkcs1_matches(&em, self.hash, message),
            Padding::Pss => pss_matches(&em, bit_len(n), self.hash, message),
        };
        if ok { Ok(()) } else { Err(InvalidSignature) }
    }
}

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
        match (self.padding, self.hash) {
            (Padding::Pkcs1, Hash::Sha256) => alg_id::RSA_PKCS1_SHA256,
            (Padding::Pkcs1, Hash::Sha384) => alg_id::RSA_PKCS1_SHA384,
            (Padding::Pss, Hash::Sha256) => alg_id::RSA_PSS_SHA256,
            (Padding::Pss, Hash::Sha384) => alg_id::RSA_PSS_SHA384,
        }
    }
}

/// EMSA-PKCS1-v1_5 (RFC 8017 section 9.2): `em` must equal
/// `00 01 FF..FF 00 DigestInfo` byte for byte.
fn pkcs1_matches(em: &[u8], hash: Hash, message: &[u8]) -> bool {
    let prefix = hash.digest_info_prefix();
    let t_len = prefix.len() + hash.len();
    let Some(ps_len) = em.len().checked_sub(t_len + 3) else {
        return false;
    };
    let mut digest = [0u8; MAX_DIGEST];
    let digest = hash.digest(&[message], &mut digest);
    let (head, rest) = em.split_at(2);
    let (ps, rest) = rest.split_at(ps_len);
    let (sep, rest) = rest.split_at(1);
    let (info, h) = rest.split_at(prefix.len());
    ps_len >= 8
        && head == [0x00, 0x01]
        && ps.iter().all(|&b| b == 0xff)
        && sep == [0x00]
        && info == prefix
        && h == digest
}

/// EMSA-PSS-VERIFY (RFC 8017 section 9.1.2) after the RSAVP1 output `m` of
/// a `mod_bits`-bit modulus, with MGF1 over `hash` and a salt of the
/// digest's length.
fn pss_matches(m: &[u8], mod_bits: usize, hash: Hash, message: &[u8]) -> bool {
    let em_bits = mod_bits - 1;
    let em_len = em_bits.div_ceil(8);
    // I2OSP(m, emLen): when emLen is one byte short of k, the top byte of m
    // must be zero.
    let (top, em) = m.split_at(m.len() - em_len);
    if top.iter().any(|&b| b != 0) {
        return false;
    }
    let h_len = hash.len();
    let s_len = h_len;
    if em_len < h_len + s_len + 2 || em[em_len - 1] != 0xbc {
        return false;
    }
    let (masked_db, rest) = em.split_at(em_len - h_len - 1);
    let h = &rest[..h_len];
    let unused_mask = !(0xffu8 >> (8 * em_len - em_bits));
    if masked_db[0] & unused_mask != 0 {
        return false;
    }

    let mut db = vec![0u8; masked_db.len()];
    db.copy_from_slice(masked_db);
    let mut block = [0u8; MAX_DIGEST];
    for (counter, chunk) in (0u32..).zip(db.chunks_mut(h_len)) {
        let mask = hash.digest(&[h, &counter.to_be_bytes()[..]], &mut block);
        for (d, k) in chunk.iter_mut().zip(mask) {
            *d ^= k;
        }
    }
    db[0] &= !unused_mask;

    let ps_len = em_len - h_len - s_len - 2;
    let (ps, rest) = db.split_at(ps_len);
    let (one, salt) = rest.split_at(1);
    if ps.iter().any(|&b| b != 0) || one != [0x01] {
        return false;
    }

    let mut m_hash = [0u8; MAX_DIGEST];
    let m_hash = hash.digest(&[message], &mut m_hash);
    let mut h2 = [0u8; MAX_DIGEST];
    let h2 = hash.digest(&[&[0u8; 8][..], m_hash, salt], &mut h2);
    h == h2
}

/// Parses a DER `RSAPublicKey` (RFC 8017 appendix A.1.1) into the modulus,
/// without leading zeros, and the exponent; `None` unless the encoding is
/// strict DER and the key is in the accepted range.
fn parse_public_key(der: &[u8]) -> Option<(&[u8], u32)> {
    let (body, rest) = der_element(der, 0x30)?;
    if !rest.is_empty() {
        return None;
    }
    let (n, body) = der_element(body, 0x02)?;
    let (e, body) = der_element(body, 0x02)?;
    if !body.is_empty() {
        return None;
    }
    let n = positive_integer(n)?;
    let e = positive_integer(e)?;

    let bits = bit_len(n);
    if !(MIN_BITS..=MAX_BITS).contains(&bits) || n[n.len() - 1] & 1 == 0 {
        return None;
    }
    if e.len() > 4 {
        return None;
    }
    let e = e.iter().fold(0u32, |acc, &b| (acc << 8) | u32::from(b));
    if e < 3 || e & 1 == 0 {
        return None;
    }
    Some((n, e))
}

/// Splits one DER element with tag `tag` off the front of `input`: its
/// contents and what follows. Lengths must be in minimal form.
fn der_element(input: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    let (&t, input) = input.split_first()?;
    let (&first, input) = input.split_first()?;
    if t != tag {
        return None;
    }
    let (len, input) = match first {
        0..=0x7f => (usize::from(first), input),
        0x81 => {
            let (&len, input) = input.split_first()?;
            if len < 0x80 {
                return None;
            }
            (usize::from(len), input)
        }
        0x82 => {
            let (len, input) = input.split_at_checked(2)?;
            let len = usize::from(u16::from_be_bytes([len[0], len[1]]));
            if len < 0x100 {
                return None;
            }
            (len, input)
        }
        _ => return None,
    };
    input.split_at_checked(len)
}

/// The magnitude of a minimally encoded, positive DER INTEGER's contents.
fn positive_integer(contents: &[u8]) -> Option<&[u8]> {
    match contents {
        [] => None,
        [first, ..] if first & 0x80 != 0 => None,
        [0, rest @ ..] => match rest.first() {
            Some(b) if b & 0x80 != 0 => Some(rest),
            _ => None,
        },
        _ => Some(contents),
    }
}

/// The bit length of a big-endian magnitude without leading zero bytes.
fn bit_len(n: &[u8]) -> usize {
    n.first()
        .map_or(0, |&b| 8 * n.len() - b.leading_zeros() as usize)
}
