//! Known-answer tests of `rsa_verify.rs` and the software `rsa_public`.

use rustls::pki_types::SignatureVerificationAlgorithm;

use crate::{backend, provider, rsa_verify};

mod vectors;

#[derive(Clone, Copy)]
pub enum Alg {
    Pkcs1Sha256,
    Pkcs1Sha384,
    PssSha256,
    PssSha384,
}

impl Alg {
    fn verifier(self) -> &'static dyn SignatureVerificationAlgorithm {
        match self {
            Alg::Pkcs1Sha256 => &rsa_verify::RSA_PKCS1_SHA256,
            Alg::Pkcs1Sha384 => &rsa_verify::RSA_PKCS1_SHA384,
            Alg::PssSha256 => &rsa_verify::RSA_PSS_SHA256,
            Alg::PssSha384 => &rsa_verify::RSA_PSS_SHA384,
        }
    }
}

fn hex(s: &str) -> Vec<u8> {
    assert!(s.len().is_multiple_of(2), "odd hex length");
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
        .collect()
}

fn install() {
    provider::install(&crate::PLATFORM);
}

#[test]
fn wycheproof() {
    install();
    let mut failures = Vec::new();
    let mut count = 0;
    for group in vectors::GROUPS {
        let key = hex(group.key);
        let verifier = group.alg.verifier();
        for case in group.tests {
            count += 1;
            let ok = verifier
                .verify_signature(&key, &hex(case.msg), &hex(case.sig))
                .is_ok();
            if ok != case.valid {
                failures.push(format!(
                    "{} #{} ({}): expected valid={}, got {ok}",
                    group.file, case.id, case.comment, case.valid
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(count > 100);
}

#[test]
fn soft_modexp() {
    for (n, cases) in vectors::MODEXP {
        let n = hex(n);
        for (e, s, expected) in *cases {
            let mut out = vec![0xa5; n.len()];
            backend::rsa_public(&n, *e, &hex(s), &mut out);
            assert_eq!(out, hex(expected), "{}-bit modulus, e = {e}", n.len() * 8);
        }
    }
}

/// DER `RSAPublicKey` with the given INTEGER contents.
fn rsa_public_key(n: &[u8], e: &[u8]) -> Vec<u8> {
    fn element(tag: u8, contents: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        match contents.len() {
            len @ 0..=0x7f => out.push(len as u8),
            len @ 0x80..=0xff => out.extend([0x81, len as u8]),
            len => out.extend([0x82, (len >> 8) as u8, len as u8]),
        }
        out.extend_from_slice(contents);
        out
    }
    let mut body = element(0x02, n);
    body.extend(element(0x02, e));
    element(0x30, &body)
}

/// The first valid 2048-bit PKCS#1 SHA-256 case: its modulus with the DER
/// sign byte, its exponent, message and signature.
fn valid_case() -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
    let group = vectors::GROUPS
        .iter()
        .find(|g| g.file == "rsa_signature_2048_sha256")
        .unwrap();
    let case = group.tests.iter().find(|c| c.valid).unwrap();
    let key = hex(group.key);
    // 30 82 01 0a | 02 82 01 01 <257 bytes> | 02 03 01 00 01
    assert_eq!(&key[4..8], &[0x02, 0x82, 0x01, 0x01]);
    let n = key[8..8 + 257].to_vec();
    assert_eq!(&key[8 + 257..], &[0x02, 0x03, 0x01, 0x00, 0x01]);
    (n, vec![1, 0, 1], hex(case.msg), hex(case.sig))
}

#[test]
fn key_encoding() {
    install();
    let alg = &rsa_verify::RSA_PKCS1_SHA256;
    let (n, e, msg, sig) = valid_case();
    let verify = |key: &[u8]| alg.verify_signature(key, &msg, &sig).is_ok();

    assert!(verify(&rsa_public_key(&n, &e)), "the reassembled key");

    let mut trailing = rsa_public_key(&n, &e);
    trailing.push(0);
    assert!(!verify(&trailing), "trailing data");

    let mut padded_e = vec![0];
    padded_e.extend(&e);
    assert!(
        !verify(&rsa_public_key(&n, &padded_e)),
        "non-minimal exponent"
    );

    let mut padded_n = vec![0];
    padded_n.extend(&n);
    assert!(
        !verify(&rsa_public_key(&padded_n, &e)),
        "non-minimal modulus"
    );

    assert!(!verify(&rsa_public_key(&n[1..], &e)), "negative modulus");

    let mut long_len = rsa_public_key(&n, &e);
    // The exponent's short-form length rewritten in long form.
    let at = long_len.len() - 4;
    long_len.splice(at..at + 1, [0x81, 0x03]);
    long_len[3] += 1;
    assert!(!verify(&long_len), "non-minimal length");
}

#[test]
fn key_limits() {
    install();
    for (label, key, msg, sig, valid) in vectors::LIMITS {
        let ok = rsa_verify::RSA_PKCS1_SHA256
            .verify_signature(&hex(key), &hex(msg), &hex(sig))
            .is_ok();
        assert_eq!(ok, *valid, "{label}");
    }
}

/// With e = 1 the encoded message is its own signature, so only the key
/// checks stand between it and acceptance.
#[test]
fn exponent_one() {
    use sha2::Digest;

    install();
    let (n, e, msg, _) = valid_case();
    let n = &n[1..];
    let prefix = [
        0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01,
        0x05, 0x00, 0x04, 0x20,
    ];
    let mut em = vec![0x00, 0x01];
    em.resize(n.len() - prefix.len() - 32 - 1, 0xff);
    em.push(0x00);
    em.extend(prefix);
    em.extend(sha2::Sha256::digest(&msg));
    assert_eq!(em.len(), n.len());

    let mut signed = vec![0];
    signed.extend(n);
    let verify = |e: &[u8], sig: &[u8]| {
        rsa_verify::RSA_PKCS1_SHA256
            .verify_signature(&rsa_public_key(&signed, e), &msg, sig)
            .is_ok()
    };
    assert!(!verify(&[1], &em), "e = 1");
    let mut even = signed.clone();
    *even.last_mut().unwrap() &= !1;
    assert!(
        !rsa_verify::RSA_PKCS1_SHA256
            .verify_signature(&rsa_public_key(&even, &e), &msg, &em)
            .is_ok(),
        "even modulus"
    );
    assert!(!verify(&[2], &em), "even exponent");
}
