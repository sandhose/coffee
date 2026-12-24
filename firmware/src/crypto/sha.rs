//! SHA-256 on the SHA accelerator, shared by [`crate::ota`] and the TLS
//! provider through esp-hal's SHA work queue.

extern crate alloc;

use esp_hal::peripherals::SHA;
use esp_hal::sha::{Sha256Context, ShaBackend, ShaWorkQueueDriver};
use sha2::digest::consts::{U32, U64};
use sha2::digest::core_api::BlockSizeUser;
use sha2::digest::{FixedOutput, HashMarker, Output, OutputSizeUser, Update};
use static_cell::StaticCell;

const BLOCK_LEN: usize = 64;

static BACKEND: StaticCell<ShaBackend<'static>> = StaticCell::new();
static DRIVER: StaticCell<ShaWorkQueueDriver<'static, 'static>> = StaticCell::new();

/// Starts the work queue every [`Sha256`] posts to, for the rest of the
/// program.
///
/// Call once, before anything hashes: until the queue has a driver, a posted
/// operation never completes and `wait_blocking` spins forever.
pub fn start(sha: SHA<'static>) {
    DRIVER.init(BACKEND.init(ShaBackend::new(sha)).start());
}

/// SHA-256 on the accelerator, under `soft::Sha256`'s contract.
///
/// Any number may be live at once, in any task, and their updates may
/// interleave. Each operation restores its own context's intermediate hash
/// into the hardware, runs to completion and saves it back before the queue
/// starts the next one, and every call here waits for its operation before
/// returning. [`Update::update`] posts at most one 64-byte block per
/// operation, because esp-hal 1.2.3 can end a multi-block operation with its
/// last block in the hardware's message registers and not yet hashed, for the
/// context's next operation to start after another context may have
/// overwritten it.
#[derive(Clone, Default)]
pub struct Sha256 {
    ctx: Sha256Context,
    /// Bytes past the last block boundary, held in the context's own buffer.
    partial: usize,
}

// Safety: `Sha256Context` is neither `Send` nor `Sync` only because of the
// raw pointers in its work item, which the queue dereferences only while an
// operation is posted; no method here returns with one posted.
unsafe impl Send for Sha256 {}
unsafe impl Sync for Sha256 {}

impl HashMarker for Sha256 {}

impl OutputSizeUser for Sha256 {
    type OutputSize = U32;
}

impl BlockSizeUser for Sha256 {
    type BlockSize = U64;
}

impl Update for Sha256 {
    fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let (piece, rest) = data.split_at(data.len().min(BLOCK_LEN - self.partial));
            self.ctx.update(piece).wait_blocking();
            self.partial = (self.partial + piece.len()) % BLOCK_LEN;
            data = rest;
        }
    }
}

impl FixedOutput for Sha256 {
    fn finalize_into(self, out: &mut Output<Self>) {
        FixedOutput::finalize_into(self.ctx, out);
    }
}

/// Compares [`Sha256`] with `soft::Sha256` on fixed inputs and times 16 KiB
/// on each, logging the result.
pub fn selftest() {
    use alloc::vec::Vec;
    use esp_hal::time::Instant;
    use sha2::Digest;

    use super::report::{self, Backend, Primitive};
    use crate::push::tls::soft;

    let pattern: Vec<u8> = (0..1024u32).map(|i| (i * 31 + 7) as u8).collect();
    let mut pass = true;

    for input in [&b""[..], b"abc"] {
        pass &= Sha256::digest(input) == soft::Sha256::digest(input);
    }

    // 1000 bytes in pieces that straddle block boundaries, forked and the
    // fork finalized partway through.
    let mut hw = Sha256::new();
    let mut sw = soft::Sha256::new();
    let mut at = 0;
    for (i, len) in [1, 63, 7, 129, 64, 3, 200, 65, 31, 437]
        .into_iter()
        .enumerate()
    {
        let piece = &pattern[at..at + len];
        Digest::update(&mut hw, piece);
        Digest::update(&mut sw, piece);
        at += len;
        if i == 4 {
            pass &= hw.clone().finalize() == sw.clone().finalize();
        }
    }
    pass &= hw.finalize() == sw.finalize();

    // Two contexts fed alternately, in pieces of different sizes.
    let expected = soft::Sha256::digest(&pattern);
    let (mut a, mut b) = (Sha256::new(), Sha256::new());
    let (mut xs, mut ys) = (pattern.chunks(100), pattern.chunks(77));
    loop {
        match (xs.next(), ys.next()) {
            (None, None) => break,
            (x, y) => {
                if let Some(x) = x {
                    Digest::update(&mut a, x);
                }
                if let Some(y) = y {
                    Digest::update(&mut b, y);
                }
            }
        }
    }
    pass &= a.finalize() == expected && b.finalize() == expected;

    let started = Instant::now();
    let mut hw = Sha256::new();
    for _ in 0..16 {
        Digest::update(&mut hw, &pattern);
    }
    let hw_digest = hw.finalize();
    let hw_us = started.elapsed().as_micros();

    let started = Instant::now();
    let mut sw = soft::Sha256::new();
    for _ in 0..16 {
        Digest::update(&mut sw, &pattern);
    }
    let sw_digest = sw.finalize();
    let sw_us = started.elapsed().as_micros();
    pass &= hw_digest == sw_digest;
    report::record_pass(Primitive::Sha256, pass);
    report::record_micros(Primitive::Sha256, Backend::Hw, hw_us);
    report::record_micros(Primitive::Sha256, Backend::Soft, sw_us);

    defmt::info!(
        "crypto selftest: SHA-256 {=str}; 16 KiB in {=u64} us on the accelerator, {=u64} us in software",
        if pass { "pass" } else { "FAIL" },
        hw_us,
        sw_us
    );
}
