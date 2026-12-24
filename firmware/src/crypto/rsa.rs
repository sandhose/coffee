//! The RSA accelerator behind the backend's `rsa_public`.
//!
//! The blocking driver lives in `DRIVER` from [`start`] on. Moduli of
//! exactly 2048 or 3072 bits run on it; any other size, or a call before
//! [`start`], runs `soft::rsa_public`. The accelerator handles at most 3072
//! bits, and most public RSA roots are 4096-bit.

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec;
use core::cell::RefCell;

use critical_section::Mutex;
use crypto_bigint::Uint;
use esp_hal::Blocking;
use esp_hal::peripherals::RSA;
use esp_hal::rsa::operand_sizes::{Op2048, Op3072};
use esp_hal::rsa::{Rsa, RsaMode, RsaModularExponentiation};

use crate::push::tls::soft;

static DRIVER: Mutex<RefCell<Option<Rsa<'static, Blocking>>>> = Mutex::new(RefCell::new(None));

/// Takes the accelerator for [`rsa_public`] for the rest of the program.
pub fn start(rsa: RSA<'static>) {
    let driver = Rsa::new(rsa);
    critical_section::with(|cs| DRIVER.borrow_ref_mut(cs).replace(driver));
}

/// `soft::rsa_public`, with the same contract.
pub fn rsa_public(n: &[u8], e: u32, s: &[u8], out: &mut [u8]) {
    if !accelerated(n, e, s, out, true) {
        soft::rsa_public(n, e, s, out);
    }
}

/// Runs `s^e mod n` on the accelerator if it is started and `n` has an
/// operand size it handles; `false` otherwise, with `out` untouched.
fn accelerated(n: &[u8], e: u32, s: &[u8], out: &mut [u8], fast: bool) -> bool {
    // Out of the mutex while it runs, so no critical section spans the
    // operation.
    let Some(mut driver) = critical_section::with(|cs| DRIVER.borrow_ref_mut(cs).take()) else {
        return false;
    };
    let done = match n.len() {
        256 => modexp::<Op2048, 64>(&mut driver, n, e, s, out, fast),
        384 => modexp::<Op3072, 96>(&mut driver, n, e, s, out, fast),
        _ => false,
    };
    critical_section::with(|cs| *DRIVER.borrow_ref_mut(cs) = Some(driver));
    done
}

/// One modular exponentiation of `N` 32-bit words. `fast` enables the
/// exponent-dependent shortcuts, which leak the exponent through timing and
/// so suit public exponents only.
fn modexp<Op, const N: usize>(
    driver: &mut Rsa<'static, Blocking>,
    n: &[u8],
    e: u32,
    s: &[u8],
    out: &mut [u8],
    fast: bool,
) -> bool
where
    Op: RsaMode<InputType = [u32; N]>,
{
    if n.len() != 4 * N || s.len() != 4 * N || out.len() != 4 * N {
        return false;
    }
    // Operands in the driver's word order: least significant word first.
    let mut words = Box::new([[0u32; N]; 5]);
    let [m, x, y, r, z] = &mut words[..] else {
        return false;
    };
    for (w, b) in m.iter_mut().zip(n.rchunks_exact(4)) {
        *w = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    }
    for (w, b) in x.iter_mut().zip(s.rchunks_exact(4)) {
        *w = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    }
    y[0] = e;
    // `Uint<N>` has `N` 32-bit limbs on this target: R = 2^(32·N), the
    // operand width, as the accelerator requires.
    let mut r2 = Uint::<N>::ZERO;
    let m_prime = soft::montgomery_params(&Uint::<N>::from_words(*m), &mut r2).0;
    *r = r2.to_words();

    // `disable_constant_time(false)` writes 0 to RSA_CONSTANT_TIME_REG,
    // which the reference manual defines as "with acceleration".
    driver.disable_constant_time(!fast);
    driver.search_acceleration(fast);
    let mut exp = RsaModularExponentiation::<Op, Blocking>::new(driver, y, m, m_prime);
    exp.start_exponentiation(x, r);
    exp.read_results(z);

    for (b, w) in out.rchunks_exact_mut(4).zip(z.iter()) {
        b.copy_from_slice(&w.to_be_bytes());
    }
    true
}

// ------------------------------------------------------------------ selftest

/// `xorshift32` bytes from `seed`, the generator the known answers below
/// were computed with.
fn pattern(seed: u32, out: &mut [u8]) {
    let mut state = seed;
    for b in out {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        *b = state as u8;
    }
}

/// SHA-256 of `s^65537 mod n` for `n` = `pattern(bits)` with the top and
/// bottom bits set and `s` = `pattern(bits + 1)` with the top bit clear.
const MODEXP_KAT: [(usize, [u8; 32]); 3] = [
    (
        2048,
        hex32("26051d9676749e68b1e347c984cb8d4338b2ddd885121d47a0abc9bff7192a4d"),
    ),
    (
        3072,
        hex32("44c12880dd1f7ec8b2e6e473707d0dc9fcfc3be53f6e350ffc7cd0ff194dd545"),
    ),
    (
        4096,
        hex32("cf5764dc8daa39cd4f01e4368cae7420b952efba11343a3342d57406bd5418c6"),
    ),
];

/// Wycheproof `rsa_signature_2048_sha256` case 1: PKCS#1 v1.5 over an empty
/// message.
const PKCS1_KEY: &str = "3082010a0282010100a2b451a07d0aa5f96e455671513550514a8a5b462ebef717094fa1fee82224e637f9746d3f7cafd31878d80325b6ef5a1700f65903b469429e89d6eac8845097b5ab393189db92512ed8a7711a1253facd20f79c15e8247f3d3e42e46e48c98e254a2fe9765313a03eff8f17e1a029397a1fa26a8dce26f490ed81299615d9814c22da610428e09c7d9658594266f5c021d0fceca08d945a12be82de4d1ece6b4c03145b5d3495d4ed5411eb878daf05fd7afc3e09ada0f1126422f590975a1969816f48698bcbba1b4d9cae79d460d8f9f85e7975005d9bc22c4e5ac0f7c1a45d12569a62807d3b9a02e5a530e773066f453d1f5b4c2e9cf7820283f742b9d50203010001";
const PKCS1_SIG: &str = "840f5dac53106dd1f9c57219224cf51289290c42f20466875ba8e830ac5690e541536fcc8ab03b731f82bf66d83f194e7e180b3963ec7a2f3f7904a7ce49aed47da4d4b79421eaf937d301b3e696169297b797c32c076a12be4de0b58e003c5123051a84a10c62f8dac2f42a8640008eb3c7cccd6760ff5b51b689763922582845f048fb8150e5a7a6ca2eccc7bdc85349ad5b26c52137a79fa3fe5c29ab5cd7615013219c1941b6708e9c3c23feff5febaf0c8ebca5750b54e3e6e99a3e876b396f27860b7f3ec4e9191703c6332d944f6f69751167680c79c4f6b57f1cc8755d24b6ec158ccdbacdb23107a33cb6b332516c13274d1f9dccc21dced869e486";

/// Wycheproof `rsa_pss_3072_sha256_mgf1_32` case 1: PSS over an empty
/// message.
const PSS_KEY: &str = "3082018a0282018100c6fe23792566023c265287c5ac6f71541c0994d11d059ee6403986efa21c24b51bd91d8862f9df79a4e328e3e27c83df260b25a9b43420affc44b51e8d7525b6f29c372a405104732007527a62ed82fac73f4892a80e09682a41a58cd347017f3be7d801334f92d9321aafd53b51bffabfc752cfccae0b1ee03bdaff9e428cc1c117f1ac96b4fe23f8c23e6381186a66fd59289339ae55c4bcdadbff84abdaa532240d4e1d28b2d0481dadd3b246557ca8fe18092817730b39e6ee378ffcc85b19ffdc916a9b991a6b66d4a9c7bab5f5e7a3722101142e7a4108c15d573b15289e07e46eaea07b42c2abcba330e99554b4656165bb4c0db2b6393a07eca575c51a93c4e15bdb0f747909447e3efe34c67ca8954b530e56a20a1b6d84d45ed1bcd3aa58ec06f184ee5857aaa819e1cca9a26f4e28d6b977d33916db9896d252d1afa762e287cb0d384cc75bfe53f4e922d02dd0a481c042e2d306b4b3c189371e575b25e0005a164cf69dd0976e4d5be476806ea6be6084e71ab4f5ac5c1b12030203010001";
const PSS_SIG: &str = "b520065682633ba54c9b713b2ef19cdc1fcf275ba1744c2350da7307a20971cc30eefa37d1667d23d20001a674f0e00df4f9b9e1d5fe7eb85cc45cab5dd625759de83017995c93d48b126df03aa74ef87daea0c1652dd370ad5d663598a383cac217a208b22c7cf0e448cc7ae0555f892ccb8ded6894cfb0c328cb542be0485d860ca77203081f3b04c6f55c5689b1a66b1c24819a4a7ea55f32e00f61accf4b411bb320a96c990173b63ccd74e7da7df5ceaf33a39a8acb89a845a594b164ec6e22cce940eb06f2d487a8bc4574451878c2bbf57d241f76586e0703bf5f86bee832d05b75fabaed6accadfc1ec2cd6e619dbb29b65d6e6f5e118ad52d82a955d21005ecd63fb382f32bb8e2e1e57220b345cd6422bdd84a91495d0ab5775b08139edee960dab1b4ffd9ea5b27398b58e6e35211c3581501e99bf5e3f17fd79381528d28a4927e28082f45bfa9519f98ea663dc84c50317adf0bd5da98b01459011cec61800534dd5afc5a567c19e4a400f06dee74112083b5322615c144ce3b";

const fn hex32(s: &str) -> [u8; 32] {
    let s = s.as_bytes();
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = (nibble(s[2 * i]) << 4) | nibble(s[2 * i + 1]);
        i += 1;
    }
    out
}

const fn nibble(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => panic!("not lowercase hex"),
    }
}

fn unhex(s: &str) -> alloc::vec::Vec<u8> {
    s.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[hi, lo]| (nibble(*hi) << 4) | nibble(*lo))
        .collect()
}

/// Microseconds `f` took, and its result.
fn timed<T>(f: impl FnOnce() -> T) -> (u64, T) {
    let start = esp_hal::time::Instant::now();
    let result = f();
    (start.elapsed().as_micros(), result)
}

/// Checks the accelerator against the known answers and `soft`, and times
/// one public operation per size on each.
pub fn selftest() {
    use defmt::info;
    use sha2::Digest;

    use super::report::{self, Backend, Primitive};

    for (bits, expected) in MODEXP_KAT {
        let primitive = match bits {
            2048 => Primitive::Rsa2048,
            3072 => Primitive::Rsa3072,
            _ => Primitive::Rsa4096,
        };
        let len = bits / 8;
        let mut n = vec![0u8; len];
        pattern(bits as u32, &mut n);
        n[0] |= 0x80;
        n[len - 1] |= 1;
        let mut s = vec![0u8; len];
        pattern(bits as u32 + 1, &mut s);
        s[0] &= 0x7f;

        let mut soft_out = vec![0u8; len];
        crate::wdt::feed_now();
        let (soft_us, ()) = timed(|| soft::rsa_public(&n, 65537, &s, &mut soft_out));
        let soft_ok = sha2::Sha256::digest(&soft_out)[..] == expected;
        report::record_micros(primitive, Backend::Soft, soft_us);
        info!(
            "crypto selftest: rsa {=usize}-bit soft {}: {=u64}.{=u64:03} ms",
            bits,
            if soft_ok { "pass" } else { "FAIL" },
            soft_us / 1000,
            soft_us % 1000
        );
        if len > 384 {
            report::record_pass(primitive, soft_ok);
            continue;
        }
        let mut pass = soft_ok;
        for fast in [true, false] {
            let mut hw_out = vec![0u8; len];
            crate::wdt::feed_now();
            let (hw_us, ran) = timed(|| accelerated(&n, 65537, &s, &mut hw_out, fast));
            let verdict = match (ran, hw_out == soft_out && soft_ok) {
                (false, _) => "NOT RUN",
                (true, true) => "pass",
                (true, false) => "FAIL",
            };
            pass &= ran && hw_out == soft_out;
            if ran {
                let backend = if fast { Backend::Hw } else { Backend::HwCt };
                report::record_micros(primitive, backend, hw_us);
            }
            info!(
                "crypto selftest: rsa {=usize}-bit hw ({}) {}: {=u64}.{=u64:03} ms",
                bits,
                if fast { "accelerated" } else { "constant time" },
                verdict,
                hw_us / 1000,
                hw_us % 1000
            );
        }
        report::record_pass(primitive, pass);
    }

    let verifications = [
        (
            Primitive::RsaPkcs1,
            "PKCS#1 v1.5 2048",
            &crate::push::tls::rsa::RSA_PKCS1_SHA256,
            PKCS1_KEY,
            PKCS1_SIG,
        ),
        (
            Primitive::RsaPss,
            "PSS 3072",
            &crate::push::tls::rsa::RSA_PSS_SHA256,
            PSS_KEY,
            PSS_SIG,
        ),
    ];
    for (primitive, name, alg, key, sig) in verifications {
        let (key, mut sig) = (unhex(key), unhex(sig));
        crate::wdt::feed_now();
        let (us, good) = timed(|| alg.verify(&key, b"", &sig).is_ok());
        let mid = sig.len() / 2;
        sig[mid] ^= 1;
        crate::wdt::feed_now();
        let bad = alg.verify(&key, b"", &sig).is_ok();
        report::record_pass(primitive, good && !bad);
        report::record_micros(primitive, Backend::Hw, us);
        info!(
            "crypto selftest: rsa verify {} {}: {=u64}.{=u64:03} ms",
            name,
            if good && !bad { "pass" } else { "FAIL" },
            us / 1000,
            us % 1000
        );
    }
}
