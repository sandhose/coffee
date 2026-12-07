//! The rustls crypto provider and client configuration of the pusher's TLS
//! connector.
//!
//! Portable: no esp-hal, no defmt, no `crate::` paths, so the host proof in
//! `tools/tls-proof` includes this file by path and runs the provider,
//! verifier and roots the firmware links.
//!
//! SHA-256 (transcript, HMAC, HKDF, ECDSA prehash) and the AES-128 block
//! cipher under AES-GCM come from `super::backend`, a sibling module each
//! includer declares: the board's `hw`, or `soft` on the host, with the trait
//! contracts documented in `soft`. SHA-384 and the P-384 arithmetic
//! are RustCrypto's directly. RSA verification is the sibling `super::rsa`.
//!
//! Every P-256 scalar multiplication goes through `backend::p256_mul`: the key
//! exchange's two, and the two of each P-256 ECDSA verification, which
//! [`p256_verify_prehash`] composes with RustCrypto's DER and SEC1 parsing,
//! scalar arithmetic and point addition.
//!
//! What it offers, and why that is enough for Cloudflare's edge:
//!
//! - TLS 1.3 only, `TLS_AES_128_GCM_SHA256` only.
//! - Key exchange P-256 only. The verifier needs P-256 arithmetic anyway, and
//!   an X25519 implementation does not fit the OTA slot next to it.
//! - ECDSA verification over P-256 and P-384 with SHA-256 and SHA-384, which
//!   covers every ECDSA chain Cloudflare's CAs issue: a P-256 leaf key signs
//!   CertificateVerify, and intermediates and roots are P-256 or P-384.
//! - RSA verification, 2048 to 4096 bits: PKCS#1 v1.5 and PSS with SHA-256
//!   and SHA-384, for chains to the CAs' RSA roots. ECDSA schemes are
//!   advertised first, so a server holding both kinds of certificate picks
//!   ECDSA. There is no Ed25519.
//!
//! Every key exchange and signature verification calls
//! [`Platform::before_op`] first: rustls runs the whole chain verification
//! inside one synchronous `process_tls_records` call.

extern crate alloc;

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::sync::atomic::{AtomicPtr, Ordering};

use aes_gcm::aead::AeadInPlace;
use aes_gcm::aead::consts::U12;
use aes_gcm::{AesGcm, KeyInit};
use coffee_core::push::ticket::TicketSlot;
use p256::elliptic_curve::zeroize::Zeroizing;
use rustls::client::{
    ClientSessionStore, Resumption, Tls12ClientSessionValue, Tls13ClientSessionValue,
};
use rustls::crypto::cipher::{
    AeadKey, InboundOpaqueMessage, InboundPlainMessage, Iv, MessageDecrypter, MessageEncrypter,
    Nonce, OutboundOpaqueMessage, OutboundPlainMessage, PrefixedPayload, Tls13AeadAlgorithm,
    UnsupportedOperationError, make_tls13_aad,
};
use rustls::crypto::{
    ActiveKeyExchange, CipherSuiteCommon, CryptoProvider, GetRandomFailed, KeyProvider,
    SecureRandom, SharedSecret, SupportedKxGroup, WebPkiSupportedAlgorithms, hash, hmac,
};
use rustls::pki_types::{
    AlgorithmIdentifier, CertificateDer, InvalidSignature, PrivateKeyDer, ServerName,
    SignatureVerificationAlgorithm, UnixTime, alg_id,
};
use rustls::time_provider::TimeProvider;
use rustls::{
    CipherSuite, ClientConfig, ConnectionTrafficSecrets, ContentType, Error, NamedGroup,
    PeerMisbehaved, ProtocolVersion, RootCertStore, SignatureScheme, SupportedCipherSuite,
    Tls13CipherSuite,
};
use sha2::{Digest, Sha384};

use super::backend::{Aes128, Sha256};
use super::rsa;

type Aes128Gcm = AesGcm<Aes128, U12>;

/// What the provider needs from the machine it runs on.
pub struct Platform {
    /// Called before every public-key operation. Each one runs to completion
    /// without yielding.
    pub before_op: fn(),
    /// Fills the buffer from a cryptographically secure source.
    pub fill_random: fn(&mut [u8]),
    /// Unix seconds, or `None` while the wall clock is unknown. `None` fails
    /// every handshake with `Error::FailedToGetCurrentTime`.
    pub unix_now: fn() -> Option<u64>,
}

static PLATFORM: AtomicPtr<Platform> = AtomicPtr::new(core::ptr::null_mut());

/// Installs the platform hooks. Must run before [`client_config`].
pub fn install(platform: &'static Platform) {
    PLATFORM.store(
        platform as *const Platform as *mut Platform,
        Ordering::Release,
    );
}

fn platform() -> &'static Platform {
    let ptr = PLATFORM.load(Ordering::Acquire);
    assert!(!ptr.is_null(), "tls provider used before install()");
    // SAFETY: only ever set from a `&'static Platform` in `install`.
    unsafe { &*ptr }
}

pub(super) fn before_op<T>(f: impl FnOnce() -> T) -> T {
    (platform().before_op)();
    f()
}

struct Rng;

impl rand_core::RngCore for Rng {
    fn next_u32(&mut self) -> u32 {
        let mut b = [0; 4];
        (platform().fill_random)(&mut b);
        u32::from_le_bytes(b)
    }
    fn next_u64(&mut self) -> u64 {
        let mut b = [0; 8];
        (platform().fill_random)(&mut b);
        u64::from_le_bytes(b)
    }
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        (platform().fill_random)(dest);
    }
    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), rand_core::Error> {
        (platform().fill_random)(dest);
        Ok(())
    }
}

impl rand_core::CryptoRng for Rng {}

#[derive(Debug)]
struct Random;

impl SecureRandom for Random {
    fn fill(&self, buf: &mut [u8]) -> Result<(), GetRandomFailed> {
        (platform().fill_random)(buf);
        Ok(())
    }
}

impl KeyProvider for Random {
    fn load_private_key(
        &self,
        _key_der: PrivateKeyDer<'static>,
    ) -> Result<Arc<dyn rustls::sign::SigningKey>, Error> {
        Err(Error::General("this provider has no signing keys".into()))
    }
}

#[derive(Debug)]
struct Clock;

impl TimeProvider for Clock {
    fn current_time(&self) -> Option<UnixTime> {
        (platform().unix_now)()
            .map(|secs| UnixTime::since_unix_epoch(core::time::Duration::from_secs(secs)))
    }
}

// ---------------------------------------------------------------- hashing

struct Sha256Hash;

impl hash::Hash for Sha256Hash {
    fn start(&self) -> Box<dyn hash::Context> {
        Box::new(Sha256Context(Sha256::new()))
    }
    fn hash(&self, data: &[u8]) -> hash::Output {
        hash::Output::new(&Sha256::digest(data)[..])
    }
    fn output_len(&self) -> usize {
        32
    }
    fn algorithm(&self) -> hash::HashAlgorithm {
        hash::HashAlgorithm::SHA256
    }
}

struct Sha256Context(Sha256);

impl hash::Context for Sha256Context {
    fn fork_finish(&self) -> hash::Output {
        hash::Output::new(&self.0.clone().finalize()[..])
    }
    fn fork(&self) -> Box<dyn hash::Context> {
        Box::new(Sha256Context(self.0.clone()))
    }
    fn finish(self: Box<Self>) -> hash::Output {
        hash::Output::new(&self.0.finalize()[..])
    }
    fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }
}

struct HmacSha256;

impl hmac::Hmac for HmacSha256 {
    fn with_key(&self, key: &[u8]) -> Box<dyn hmac::Key> {
        Box::new(HmacSha256Key(
            <::hmac::SimpleHmac<Sha256> as ::hmac::Mac>::new_from_slice(key)
                .expect("HMAC takes any key length"),
        ))
    }
    fn hash_output_len(&self) -> usize {
        32
    }
}

struct HmacSha256Key(::hmac::SimpleHmac<Sha256>);

impl hmac::Key for HmacSha256Key {
    fn sign_concat(&self, first: &[u8], middle: &[&[u8]], last: &[u8]) -> hmac::Tag {
        use ::hmac::Mac;
        let mut ctx = self.0.clone();
        ctx.update(first);
        for m in middle {
            ctx.update(m);
        }
        ctx.update(last);
        hmac::Tag::new(&ctx.finalize().into_bytes()[..])
    }
    fn tag_len(&self) -> usize {
        32
    }
}

// ------------------------------------------------------------------- AEAD

const GCM_TAG_LEN: usize = 16;

struct Aes128GcmTls13;

impl Tls13AeadAlgorithm for Aes128GcmTls13 {
    fn encrypter(&self, key: AeadKey, iv: Iv) -> Box<dyn MessageEncrypter> {
        Box::new(GcmCipher(
            Aes128Gcm::new_from_slice(key.as_ref()).expect("rustls passes key_len() bytes"),
            iv,
        ))
    }
    fn decrypter(&self, key: AeadKey, iv: Iv) -> Box<dyn MessageDecrypter> {
        Box::new(GcmCipher(
            Aes128Gcm::new_from_slice(key.as_ref()).expect("rustls passes key_len() bytes"),
            iv,
        ))
    }
    fn key_len(&self) -> usize {
        16
    }
    fn extract_keys(
        &self,
        key: AeadKey,
        iv: Iv,
    ) -> Result<ConnectionTrafficSecrets, UnsupportedOperationError> {
        Ok(ConnectionTrafficSecrets::Aes128Gcm { key, iv })
    }
}

struct GcmCipher(Aes128Gcm, Iv);

impl MessageEncrypter for GcmCipher {
    fn encrypt(
        &mut self,
        m: OutboundPlainMessage<'_>,
        seq: u64,
    ) -> Result<OutboundOpaqueMessage, Error> {
        let total_len = self.encrypted_payload_len(m.payload.len());
        let mut payload = PrefixedPayload::with_capacity(total_len);
        payload.extend_from_chunks(&m.payload);
        payload.extend_from_slice(&m.typ.to_array());
        let nonce = Nonce::new(&self.1, seq).0;
        let aad = make_tls13_aad(total_len);
        let tag = self
            .0
            .encrypt_in_place_detached((&nonce).into(), &aad, payload.as_mut())
            .map_err(|_| Error::EncryptError)?;
        payload.extend_from_slice(&tag);
        Ok(OutboundOpaqueMessage::new(
            ContentType::ApplicationData,
            ProtocolVersion::TLSv1_2,
            payload,
        ))
    }

    fn encrypted_payload_len(&self, payload_len: usize) -> usize {
        payload_len + 1 + GCM_TAG_LEN
    }
}

impl MessageDecrypter for GcmCipher {
    fn decrypt<'a>(
        &mut self,
        mut m: InboundOpaqueMessage<'a>,
        seq: u64,
    ) -> Result<InboundPlainMessage<'a>, Error> {
        let payload = &mut m.payload;
        let len = payload.len();
        if len < GCM_TAG_LEN {
            return Err(Error::DecryptError);
        }
        let nonce = Nonce::new(&self.1, seq).0;
        let aad = make_tls13_aad(len);
        let (body, tag) = payload.split_at_mut(len - GCM_TAG_LEN);
        let tag = aes_gcm::Tag::clone_from_slice(tag);
        self.0
            .decrypt_in_place_detached((&nonce).into(), &aad, body, &tag)
            .map_err(|_| Error::DecryptError)?;
        payload.truncate(len - GCM_TAG_LEN);
        m.into_tls13_unpadded_message()
    }
}

static TLS13_AES_128_GCM_SHA256: Tls13CipherSuite = Tls13CipherSuite {
    common: CipherSuiteCommon {
        suite: CipherSuite::TLS13_AES_128_GCM_SHA256,
        hash_provider: &Sha256Hash,
        // RFC 8446 section 5.5 allows 2^24.5 full-size records under AES-GCM.
        confidentiality_limit: 1 << 24,
    },
    hkdf_provider: &rustls::crypto::tls13::HkdfUsingHmac(&HmacSha256),
    aead_alg: &Aes128GcmTls13,
    quic: None,
};

// ----------------------------------------------------------- key exchange

/// The P-256 generator's affine coordinates, x then y, big-endian.
pub const P256_G: [u8; 64] = [
    0x6b, 0x17, 0xd1, 0xf2, 0xe1, 0x2c, 0x42, 0x47, 0xf8, 0xbc, 0xe6, 0xe5, 0x63, 0xa4, 0x40, 0xf2,
    0x77, 0x03, 0x7d, 0x81, 0x2d, 0xeb, 0x33, 0xa0, 0xf4, 0xa1, 0x39, 0x45, 0xd8, 0x98, 0xc2, 0x96,
    0x4f, 0xe3, 0x42, 0xe2, 0xfe, 0x1a, 0x7f, 0x9b, 0x8e, 0xe7, 0xeb, 0x4a, 0x7c, 0x0f, 0x9e, 0x16,
    0x2b, 0xce, 0x33, 0x57, 0x6b, 0x31, 0x5e, 0xce, 0xcb, 0xb6, 0x40, 0x68, 0x37, 0xbf, 0x51, 0xf5,
];

/// ECDH over P-256 with both scalar multiplications on `backend::p256_mul`.
#[derive(Debug)]
struct P256;

impl SupportedKxGroup for P256 {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
        let secret = p256::SecretKey::random(&mut Rng);
        let k = Zeroizing::new(<[u8; 32]>::from(secret.to_bytes()));
        let xy = before_op(|| super::backend::p256_mul(&k, &P256_G))
            .ok_or_else(|| Error::General("P-256 key generation failed".into()))?;
        let mut public = [0x04; 65];
        public[1..].copy_from_slice(&xy);
        Ok(Box::new(P256Active { secret, public }))
    }
    fn name(&self) -> NamedGroup {
        NamedGroup::secp256r1
    }
}

struct P256Active {
    /// Zeroized on drop.
    secret: p256::SecretKey,
    /// SEC1 uncompressed.
    public: [u8; 65],
}

impl ActiveKeyExchange for P256Active {
    fn complete(self: Box<Self>, peer: &[u8]) -> Result<SharedSecret, Error> {
        use p256::elliptic_curve::sec1::ToEncodedPoint;

        // Rejects points off the curve and the point at infinity.
        let peer = p256::PublicKey::from_sec1_bytes(peer)
            .map_err(|_| Error::from(PeerMisbehaved::InvalidKeyShare))?;
        let peer = peer.to_encoded_point(false);
        let peer: &[u8; 64] = peer.as_bytes()[1..]
            .try_into()
            .map_err(|_| Error::from(PeerMisbehaved::InvalidKeyShare))?;
        let k = Zeroizing::new(<[u8; 32]>::from(self.secret.to_bytes()));
        let shared = before_op(|| super::backend::p256_mul(&k, peer).map(Zeroizing::new))
            .ok_or(Error::from(PeerMisbehaved::InvalidKeyShare))?;
        Ok(SharedSecret::from(&shared[..32]))
    }
    fn pub_key(&self) -> &[u8] {
        &self.public
    }
    fn group(&self) -> NamedGroup {
        NamedGroup::secp256r1
    }
}

// ------------------------------------------------------------ verification

/// ECDSA over a named curve with an explicit hash. Prehashes, so any hash
/// works with any curve, as webpki's algorithm table requires.
#[derive(Debug)]
struct Ecdsa {
    curve: Curve,
    sha384: bool,
}

#[derive(Debug, Clone, Copy)]
enum Curve {
    P256,
    P384,
}

impl SignatureVerificationAlgorithm for Ecdsa {
    fn verify_signature(
        &self,
        public_key: &[u8],
        message: &[u8],
        signature: &[u8],
    ) -> Result<(), InvalidSignature> {
        use p384::ecdsa::signature::hazmat::PrehashVerifier;

        before_op(|| {
            let mut digest = [0u8; 48];
            let digest = if self.sha384 {
                digest.copy_from_slice(&Sha384::digest(message));
                &digest[..48]
            } else {
                digest[..32].copy_from_slice(&Sha256::digest(message));
                &digest[..32]
            };
            match self.curve {
                Curve::P256 => p256_verify_prehash(public_key, digest, signature),
                Curve::P384 => {
                    let key = p384::ecdsa::VerifyingKey::from_sec1_bytes(public_key)
                        .map_err(|_| InvalidSignature)?;
                    let sig = p384::ecdsa::Signature::from_der(signature)
                        .map_err(|_| InvalidSignature)?;
                    key.verify_prehash(digest, &sig)
                        .map_err(|_| InvalidSignature)
                }
            }
        })
    }

    fn public_key_alg_id(&self) -> AlgorithmIdentifier {
        match self.curve {
            Curve::P256 => alg_id::ECDSA_P256,
            Curve::P384 => alg_id::ECDSA_P384,
        }
    }

    fn signature_alg_id(&self) -> AlgorithmIdentifier {
        if self.sha384 {
            alg_id::ECDSA_SHA384
        } else {
            alg_id::ECDSA_SHA256
        }
    }
}

/// ECDSA P-256 verification of a prehashed message, with both scalar
/// multiplications of `u1·G + u2·Q` on `backend::p256_mul` and the rest in
/// software. Accepts exactly what `p256::ecdsa::VerifyingKey::verify_prehash`
/// does, high-s signatures included; `signature` is ASN.1 DER and
/// `public_key` SEC1.
pub fn p256_verify_prehash(
    public_key: &[u8],
    prehash: &[u8],
    signature: &[u8],
) -> Result<(), InvalidSignature> {
    use p256::elliptic_curve::Field;
    use p256::elliptic_curve::group::Group;
    use p256::elliptic_curve::ops::Reduce;
    use p256::elliptic_curve::point::AffineCoordinates;
    use p256::elliptic_curve::sec1::{FromEncodedPoint, ToEncodedPoint};
    use p256::{AffinePoint, FieldBytes, ProjectivePoint, Scalar, U256};

    let key = p256::PublicKey::from_sec1_bytes(public_key).map_err(|_| InvalidSignature)?;
    // Rejects r or s outside [1, n-1].
    let sig = p256::ecdsa::Signature::from_der(signature).map_err(|_| InvalidSignature)?;

    // bits2field, as the `ecdsa` crate does it: the leftmost 256 bits of a
    // longer hash, a shorter one left-padded, under 128 bits refused.
    let mut z = FieldBytes::default();
    match prehash.len() {
        0..16 => return Err(InvalidSignature),
        n @ 16..32 => z[32 - n..].copy_from_slice(prehash),
        _ => z.copy_from_slice(&prehash[..32]),
    }
    let z = <Scalar as Reduce<U256>>::reduce_bytes(&z);

    let (r, s) = sig.split_scalars();
    let w = Option::<Scalar>::from(s.as_ref().invert()).ok_or(InvalidSignature)?;
    let u1 = z * w;
    let u2 = *r * w;

    let mul = |k: &Scalar, point: &[u8; 64]| -> Result<ProjectivePoint, InvalidSignature> {
        let xy = super::backend::p256_mul(&k.to_bytes().into(), point).ok_or(InvalidSignature)?;
        let encoded =
            p256::EncodedPoint::from_affine_coordinates(xy[..32].into(), xy[32..].into(), false);
        Option::<AffinePoint>::from(AffinePoint::from_encoded_point(&encoded))
            .map(ProjectivePoint::from)
            .ok_or(InvalidSignature)
    };
    let q = key.to_encoded_point(false);
    let q: &[u8; 64] = q.as_bytes()[1..].try_into().map_err(|_| InvalidSignature)?;
    // u1 is zero when z is a multiple of n; u2 never is, r and w being units.
    let p1 = if bool::from(u1.is_zero()) {
        ProjectivePoint::IDENTITY
    } else {
        mul(&u1, &P256_G)?
    };
    // Complete addition: correct for u1·G == u2·Q, and the identity for
    // u1·G == -u2·Q.
    let big_r = p1 + mul(&u2, q)?;
    if bool::from(big_r.is_identity()) {
        return Err(InvalidSignature);
    }
    let x = big_r.to_affine().x();
    if <Scalar as Reduce<U256>>::reduce_bytes(&x) == *r {
        Ok(())
    } else {
        Err(InvalidSignature)
    }
}

static ECDSA_P256_SHA256: Ecdsa = Ecdsa {
    curve: Curve::P256,
    sha384: false,
};
static ECDSA_P256_SHA384: Ecdsa = Ecdsa {
    curve: Curve::P256,
    sha384: true,
};
static ECDSA_P384_SHA256: Ecdsa = Ecdsa {
    curve: Curve::P384,
    sha384: false,
};
static ECDSA_P384_SHA384: Ecdsa = Ecdsa {
    curve: Curve::P384,
    sha384: true,
};

static ALGORITHMS: WebPkiSupportedAlgorithms = WebPkiSupportedAlgorithms {
    all: &[
        &ECDSA_P256_SHA256,
        &ECDSA_P256_SHA384,
        &ECDSA_P384_SHA256,
        &ECDSA_P384_SHA384,
        &rsa::RSA_PKCS1_SHA256,
        &rsa::RSA_PKCS1_SHA384,
        &rsa::RSA_PSS_SHA256,
        &rsa::RSA_PSS_SHA384,
    ],
    // TLS 1.3 binds the curve to the scheme for CertificateVerify. The order
    // is the order of preference advertised to the server.
    mapping: &[
        (
            SignatureScheme::ECDSA_NISTP256_SHA256,
            &[&ECDSA_P256_SHA256],
        ),
        (
            SignatureScheme::ECDSA_NISTP384_SHA384,
            &[&ECDSA_P384_SHA384],
        ),
        (SignatureScheme::RSA_PSS_SHA256, &[&rsa::RSA_PSS_SHA256]),
        (SignatureScheme::RSA_PSS_SHA384, &[&rsa::RSA_PSS_SHA384]),
        (SignatureScheme::RSA_PKCS1_SHA256, &[&rsa::RSA_PKCS1_SHA256]),
        (SignatureScheme::RSA_PKCS1_SHA384, &[&rsa::RSA_PKCS1_SHA384]),
    ],
};

/// The provider: one suite, two groups, ECDSA and RSA verification.
pub fn provider() -> CryptoProvider {
    CryptoProvider {
        cipher_suites: vec![SupportedCipherSuite::Tls13(&TLS13_AES_128_GCM_SHA256)],
        kx_groups: vec![&P256],
        signature_verification_algorithms: ALGORITHMS,
        secure_random: &Random,
        key_provider: &Random,
    }
}

// ------------------------------------------------------------------- roots

/// The roots of the CAs Cloudflare issues edge certificates from: the ECDSA
/// roots (Google Trust Services, Let's Encrypt, SSL.com), all P-384, and the
/// RSA 4096 roots of Google Trust Services and Let's Encrypt. A chain to any
/// other root does not validate.
pub static ROOTS: &[(&str, CertificateDer<'static>)] = &[
    (
        "GTS Root R4",
        CertificateDer::from_slice(include_bytes!("roots/gts-root-r4.der")),
    ),
    (
        "ISRG Root X2",
        CertificateDer::from_slice(include_bytes!("roots/isrg-root-x2.der")),
    ),
    (
        "SSL.com Root Certification Authority ECC",
        CertificateDer::from_slice(include_bytes!("roots/sslcom-root-ecc.der")),
    ),
    (
        "SSL.com TLS ECC Root CA 2022",
        CertificateDer::from_slice(include_bytes!("roots/sslcom-tls-ecc-root-2022.der")),
    ),
    (
        "GTS Root R1",
        CertificateDer::from_slice(include_bytes!("roots/gts-root-r1.der")),
    ),
    (
        "ISRG Root X1",
        CertificateDer::from_slice(include_bytes!("roots/isrg-root-x1.der")),
    ),
];

// ------------------------------------------------------------- resumption

/// The session store: one TLS 1.3 ticket for one server, used once (see
/// [`TicketSlot`]). TLS 1.2 sessions are never offered.
#[derive(Debug)]
pub struct TicketStore {
    slot:
        critical_section::Mutex<RefCell<TicketSlot<ServerName<'static>, Tls13ClientSessionValue>>>,
    kx_hint: critical_section::Mutex<RefCell<Option<NamedGroup>>>,
}

impl Default for TicketStore {
    fn default() -> Self {
        Self {
            slot: critical_section::Mutex::new(RefCell::new(TicketSlot::new())),
            kx_hint: critical_section::Mutex::new(RefCell::new(None)),
        }
    }
}

impl TicketStore {
    /// Whether a ticket is waiting to be used.
    pub fn has_ticket(&self) -> bool {
        critical_section::with(|cs| self.slot.borrow(cs).borrow().is_full())
    }

    /// Drops any held ticket.
    pub fn clear(&self) {
        critical_section::with(|cs| self.slot.borrow(cs).borrow_mut().clear());
    }
}

impl ClientSessionStore for TicketStore {
    fn set_kx_hint(&self, _server_name: ServerName<'static>, group: NamedGroup) {
        critical_section::with(|cs| *self.kx_hint.borrow(cs).borrow_mut() = Some(group));
    }

    fn kx_hint(&self, _server_name: &ServerName<'_>) -> Option<NamedGroup> {
        critical_section::with(|cs| *self.kx_hint.borrow(cs).borrow())
    }

    fn set_tls12_session(&self, _: ServerName<'static>, _: Tls12ClientSessionValue) {}

    fn tls12_session(&self, _: &ServerName<'_>) -> Option<Tls12ClientSessionValue> {
        None
    }

    fn remove_tls12_session(&self, _: &ServerName<'static>) {}

    fn insert_tls13_ticket(
        &self,
        server_name: ServerName<'static>,
        value: Tls13ClientSessionValue,
    ) {
        critical_section::with(|cs| self.slot.borrow(cs).borrow_mut().insert(server_name, value));
    }

    fn take_tls13_ticket(
        &self,
        server_name: &ServerName<'static>,
    ) -> Option<Tls13ClientSessionValue> {
        critical_section::with(|cs| self.slot.borrow(cs).borrow_mut().take(server_name))
    }
}

/// Builds a client configuration: the provider above, the pinned roots
/// through full webpki path validation, and `store` for resumption.
///
/// About 1.3 KiB of heap, kept for as long as tickets should resume: rustls
/// resumes a ticket only under the verifier that issued it, compared by
/// pointer, so a configuration built per connection never resumes.
pub fn client_config(store: Arc<TicketStore>) -> Result<Arc<ClientConfig>, Error> {
    // Borrowed from the `'static` DER; `RootCertStore::add` would copy each
    // root's subject and key to the heap.
    let roots = ROOTS
        .iter()
        .map(|(_, der)| webpki::anchor_from_trusted_cert(der))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| Error::General("a pinned root failed to parse".into()))?;
    let roots = RootCertStore { roots };

    let mut config = ClientConfig::builder_with_details(Arc::new(provider()), Arc::new(Clock))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.resumption = Resumption::store(store);
    config.alpn_protocols = Vec::from([b"http/1.1".to_vec()]);
    Ok(Arc::new(config))
}
