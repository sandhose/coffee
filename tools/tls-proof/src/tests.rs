//! The provider's P-256 key exchange and ECDSA verification, composed over
//! `backend::p256_mul`, checked against Wycheproof vectors and against
//! RustCrypto's own `p256` on random inputs.

use p256::ecdsa::signature::hazmat::{PrehashSigner, PrehashVerifier};
use p256::elliptic_curve::sec1::ToEncodedPoint;
use sha2::{Digest, Sha256, Sha512};

use crate::wycheproof::{P256_SHA256, P256_SHA512, Vector};
use crate::{PLATFORM, backend, ecdsa, provider};

const N: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xbc, 0xe6, 0xfa, 0xad, 0xa7, 0x17, 0x9e, 0x84, 0xf3, 0xb9, 0xca, 0xc2, 0xfc, 0x63, 0x25, 0x51,
];

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn random<const L: usize>() -> [u8; L] {
    let mut b = [0; L];
    getrandom::fill(&mut b).unwrap();
    b
}

fn signing_key() -> p256::ecdsa::SigningKey {
    loop {
        if let Ok(key) = p256::ecdsa::SigningKey::from_bytes(&random::<32>().into()) {
            return key;
        }
    }
}

/// What `p256` itself decides for the same inputs.
fn reference(key: &[u8], prehash: &[u8], sig: &[u8]) -> bool {
    let Ok(key) = p256::ecdsa::VerifyingKey::from_sec1_bytes(key) else {
        return false;
    };
    let Ok(sig) = p256::ecdsa::Signature::from_der(sig) else {
        return false;
    };
    key.verify_prehash(prehash, &sig).is_ok()
}

fn ours(key: &[u8], prehash: &[u8], sig: &[u8]) -> bool {
    ecdsa::p256_verify_prehash(key, prehash, sig).is_ok()
}

fn check(vectors: &[Vector], hash: fn(&[u8]) -> Vec<u8>) {
    for v in vectors {
        let (key, digest, sig) = (hex(v.key), hash(&hex(v.msg)), hex(v.sig));
        assert_eq!(
            ours(&key, &digest, &sig),
            v.valid,
            "tcId {} ({})",
            v.id,
            v.flag
        );
        assert_eq!(
            reference(&key, &digest, &sig),
            v.valid,
            "reference, tcId {}",
            v.id
        );
    }
}

#[test]
fn wycheproof_sha256() {
    check(P256_SHA256, |m| Sha256::digest(m).to_vec());
}

/// A 64-byte prehash: exercises the truncation a 48-byte SHA-384 one takes.
#[test]
fn wycheproof_sha512() {
    check(P256_SHA512, |m| Sha512::digest(m).to_vec());
}

#[test]
fn mul_contract() {
    let g = ecdsa::P256_G;
    let mut one = [0; 32];
    one[31] = 1;
    assert_eq!(backend::p256_mul(&one, &g), Some(g));
    let mut n_minus_1 = N;
    n_minus_1[31] -= 1;
    let neg_g = (-p256::ProjectivePoint::GENERATOR)
        .to_affine()
        .to_encoded_point(false);
    assert_eq!(
        &backend::p256_mul(&n_minus_1, &g).unwrap()[..],
        &neg_g.as_bytes()[1..]
    );
    assert_eq!(backend::p256_mul(&[0; 32], &g), None);
    assert_eq!(backend::p256_mul(&N, &g), None);
    assert_eq!(backend::p256_mul(&[0xff; 32], &g), None);
    let mut off = g;
    off[63] ^= 1;
    assert_eq!(backend::p256_mul(&one, &off), None);
}

/// z ≡ 0 mod n makes u1 zero, so R = u2·Q alone.
#[test]
fn zero_u1() {
    for prehash in [[0u8; 32], N] {
        let key = signing_key();
        let sig: p256::ecdsa::Signature = key.sign_prehash(&prehash).unwrap();
        let pk = key.verifying_key().to_encoded_point(false);
        let der = sig.to_der();
        assert!(ours(pk.as_bytes(), &prehash, der.as_bytes()));
        assert!(reference(pk.as_bytes(), &prehash, der.as_bytes()));
        let mut other = prehash;
        other[0] ^= 0x80;
        assert!(!ours(pk.as_bytes(), &other, der.as_bytes()));
    }
}

/// Both (r, s) and (r, n - s) verify.
#[test]
fn high_s() {
    for _ in 0..16 {
        let key = signing_key();
        let prehash = random::<32>();
        let sig: p256::ecdsa::Signature = key.sign_prehash(&prehash).unwrap();
        let (r, s) = sig.split_scalars();
        let flipped = p256::ecdsa::Signature::from_scalars(r.to_bytes(), (-*s).to_bytes()).unwrap();
        let pk = key.verifying_key().to_encoded_point(false);
        for sig in [sig, flipped] {
            assert!(ours(pk.as_bytes(), &prehash, sig.to_der().as_bytes()));
        }
    }
}

/// Random keys, prehash lengths and corruptions, against `p256`.
#[test]
fn random_against_reference() {
    let mut accepted = 0;
    for i in 0..400 {
        let key = signing_key();
        let len = [32, 48, 64, 20][i % 4];
        let mut prehash = random::<64>()[..len].to_vec();
        let sig: p256::ecdsa::Signature = key.sign_prehash(&prehash).unwrap();
        let mut der = sig.to_der().as_bytes().to_vec();
        let mut pk = key
            .verifying_key()
            .to_encoded_point(false)
            .as_bytes()
            .to_vec();
        let byte = usize::from(random::<1>()[0]);
        match i / 4 % 5 {
            0 => {}
            1 => prehash[byte % len] ^= 1 << (byte % 8),
            2 => {
                let at = byte % der.len();
                der[at] ^= 1 << (byte % 8);
            }
            3 => {
                pk = signing_key()
                    .verifying_key()
                    .to_encoded_point(false)
                    .as_bytes()
                    .to_vec()
            }
            _ => {
                // Leaves the leftmost 256 bits alone: invisible for a long prehash.
                let at = len - 1;
                prehash[at] ^= 1;
            }
        }
        let expected = reference(&pk, &prehash, &der);
        assert_eq!(ours(&pk, &prehash, &der), expected, "iteration {i}");
        accepted += usize::from(expected);
    }
    assert!(accepted > 100, "only {accepted} accepted");
}

#[test]
fn short_prehash() {
    let key = signing_key();
    let pk = key.verifying_key().to_encoded_point(false);
    let sig: p256::ecdsa::Signature = key.sign_prehash(&random::<16>()).unwrap();
    let der = sig.to_der();
    for len in [0, 8, 15, 16, 24, 31] {
        let prehash = vec![0x5a; len];
        assert_eq!(
            ours(pk.as_bytes(), &prehash, der.as_bytes()),
            reference(pk.as_bytes(), &prehash, der.as_bytes()),
            "length {len}"
        );
    }
}

#[test]
fn key_exchange_round_trip() {
    provider::install(&PLATFORM);
    let group = provider::provider().kx_groups[0];
    for _ in 0..8 {
        let active = group.start().unwrap();
        let ours_pub = p256::PublicKey::from_sec1_bytes(active.pub_key()).unwrap();
        let peer = p256::SecretKey::from_bytes(&random::<32>().into()).unwrap();
        let peer_pub = peer.public_key().to_encoded_point(false);
        let expected = p256::ecdh::diffie_hellman(peer.to_nonzero_scalar(), ours_pub.as_affine());
        let shared = active.complete(peer_pub.as_bytes()).unwrap();
        assert_eq!(shared.secret_bytes(), &expected.raw_secret_bytes()[..]);
    }

    let mut off = p256::PublicKey::from_sec1_bytes(group.start().unwrap().pub_key())
        .unwrap()
        .to_encoded_point(false)
        .as_bytes()
        .to_vec();
    off[64] ^= 1;
    for bad in [&off[..], &[0x00][..], &[0x04; 65][..], &[][..]] {
        assert!(group.start().unwrap().complete(bad).is_err());
    }
}
