//! The defmt logger: every frame to the serial port, and the ones worth
//! keeping to a ring in RTC memory that `GET /log` reads.
//!
//! The ring holds the encoded frames, so decoding them takes the ELF file they
//! were built with; `scripts/logs.sh` does that. Its rules are
//! [`coffee_core::log_ring`]'s.
//!
//! # Why RTC memory
//!
//! The chip has 16 KiB of it beside the main RAM, so the ring takes nothing
//! from the heap or the stack. It keeps its contents through every reset but a
//! power-on, so what a crash logged is there after the reboot: esp-backtrace
//! logs a panic's location and backtrace as ordinary frames.
//!
//! # What is kept
//!
//! Frames at `info` and above. `DEFMT_LOG` in `firmware/.cargo/config.toml`
//! decides which `debug` lines are compiled in at all; those go to the serial
//! port only. Whatever identifies a card held to the reader is logged at
//! `debug`, so that it cannot be read over the network.

use core::cell::{RefCell, UnsafeCell};

use coffee_core::log_ring::{Boot, Cursor, Report, Ring, Store};
use critical_section::{CriticalSection, Mutex, RestoreState};
use embassy_time::Instant;
use esp_println::Printer;

/// Bytes of frames the ring holds. With the store's own fields and the 20 bytes
/// of [`crate::retained`] this leaves about 750 of the 16 KiB of RTC memory.
const RING_LEN: usize = 15 * 1024;

/// What espflash looks for ahead of a defmt frame on the serial port.
const SERIAL_PREFIX: [u8; 2] = [0xFF, 0x00];

/// Bytes gathered before they are written out: one USB packet. The encoder
/// emits single bytes, and each write to the port ends in a flush.
const STAGE_LEN: usize = 64;

struct Retained(UnsafeCell<Store<RING_LEN>>);

// SAFETY: only `open` touches the cell, once.
unsafe impl Sync for Retained {}

/// In a section of its own, which `build.rs` places after
/// [`crate::retained::RETAINED`]: that one may not move. Nothing initialises
/// it, not even at power-up, so `open` can find anything in it. `Store` is made
/// of integers, for which any bit pattern is a value.
///
/// `#[used]` keeps LLVM from reasoning about what the memory holds from the
/// initialiser, which never reaches it.
#[used]
#[unsafe(link_section = ".rtc_log")]
static STORE: Retained = Retained(UnsafeCell::new(Store::EMPTY));

struct State {
    encoder: defmt::Encoder,
    stage: Stage,
    /// Calls to `acquire` without their `release`.
    depth: u8,
    restore: RestoreState,
}

struct Stage {
    buf: [u8; STAGE_LEN],
    len: usize,
    /// Where the frame starts in `buf`, past [`SERIAL_PREFIX`] if that is
    /// still there.
    frame_at: usize,
    /// Whether the current frame goes to the ring.
    kept: bool,
    ring: Option<Ring<'static, RING_LEN>>,
}

static STATE: Mutex<RefCell<State>> = Mutex::new(RefCell::new(State {
    encoder: defmt::Encoder::new(),
    stage: Stage {
        buf: [0; STAGE_LEN],
        len: 0,
        frame_at: 0,
        kept: false,
        ring: None,
    },
    depth: 0,
    restore: RestoreState::invalid(),
}));

impl Stage {
    fn push(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if self.len == STAGE_LEN {
                self.write_out();
            }
            self.buf[self.len] = byte;
            self.len += 1;
        }
    }

    fn write_out(&mut self) {
        Printer::write_bytes(&self.buf[..self.len]);
        if self.kept
            && let Some(ring) = &mut self.ring
        {
            ring.write(&self.buf[self.frame_at..self.len]);
        }
        self.len = 0;
        self.frame_at = 0;
    }
}

impl State {
    fn start_frame(&mut self) {
        self.stage.push(&SERIAL_PREFIX);
        self.stage.frame_at = self.stage.len;
        // The separator the encoder puts ahead of its first frame is dropped:
        // the prefix and the ring each mark the start of a frame already.
        self.encoder.start_frame(|_| ());
    }

    fn end_frame(&mut self) {
        let Self { encoder, stage, .. } = self;
        encoder.end_frame(|bytes| stage.push(bytes));
        stage.write_out();
    }

    fn acquire(&mut self, restore: RestoreState) {
        if self.depth == 0 {
            self.restore = restore;
        } else {
            // A panic inside a `Format` implementation: the frame it
            // interrupted will never be finished.
            self.stage.kept = false;
            self.end_frame();
            if let Some(ring) = &mut self.stage.ring {
                ring.abandon();
            }
            // SAFETY: gives back the nested section just entered. The outer
            // one still holds.
            unsafe { critical_section::release(restore) };
        }
        self.depth = self.depth.saturating_add(1);
        self.start_frame();
    }

    fn write(&mut self, bytes: &[u8]) {
        // A frame opens with its format string's index, in one write.
        if self.stage.len == self.stage.frame_at
            && self.stage.frame_at > 0
            && let Ok(index) = bytes.try_into()
        {
            self.stage.kept = is_kept(u16::from_le_bytes(index));
        }
        let Self { encoder, stage, .. } = self;
        encoder.write(bytes, |bytes| stage.push(bytes));
    }

    /// Returns the state to restore if this ends the critical section.
    fn release(&mut self) -> Option<RestoreState> {
        self.end_frame();
        if self.stage.kept
            && let Some(ring) = &mut self.stage.ring
        {
            ring.commit();
        }
        self.stage.kept = false;
        self.depth = self.depth.saturating_sub(1);
        (self.depth == 0).then_some(self.restore)
    }
}

/// Whether a frame with this index is at `info` or above. defmt's linker
/// script orders the indices by level.
fn is_kept(index: u16) -> bool {
    unsafe extern "C" {
        static __DEFMT_MARKER_INFO_START: u8;
    }
    // Only the symbol's address means anything; nothing is stored there.
    index >= (&raw const __DEFMT_MARKER_INFO_START).addr() as u16
}

#[defmt::global_logger]
struct Logger;

/// Runs `f` on the state. Does nothing if the state is already borrowed, which
/// takes a panic in this module: panicking again would never reach the end of
/// the panic handler.
///
/// # Safety
///
/// The caller must be in a critical section.
unsafe fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    // SAFETY: the caller's.
    let cs = unsafe { CriticalSection::new() };
    STATE
        .borrow(cs)
        .try_borrow_mut()
        .ok()
        .map(|mut s| f(&mut s))
}

// SAFETY: `acquire` enters a critical section that lasts until the matching
// `release`, so frames never interleave.
unsafe impl defmt::Logger for Logger {
    fn acquire() {
        // SAFETY: `release` ends the section.
        unsafe {
            let restore = critical_section::acquire();
            with(|state| state.acquire(restore));
        }
    }

    unsafe fn flush() {}

    unsafe fn write(bytes: &[u8]) {
        // SAFETY: called between `acquire` and `release`.
        unsafe { with(|state| state.write(bytes)) };
    }

    unsafe fn release() {
        // SAFETY: as `write`; the restored state is the matching `acquire`'s.
        unsafe {
            if let Some(Some(restore)) = with(State::release) {
                critical_section::release(restore);
            }
        }
    }
}

defmt::timestamp!("{=u64:ms}", Instant::now().as_millis());

/// Opens the ring, which keeps what earlier boots left in it, and starts
/// keeping frames. Call exactly once, early in `main()`.
///
/// `elf` is the start of the SHA-256 of the ELF file this image was made from,
/// which espflash writes into the application descriptor.
pub fn open(boot_count: u32, reset_reason: Option<u8>, elf: [u8; 8]) {
    let boot = Boot::new(boot_count, reset_reason.unwrap_or(0), elf, crate::BUILD_ID);
    critical_section::with(|cs| {
        let mut state = STATE.borrow_ref_mut(cs);
        // A second call must not make a second reference to the store.
        if state.stage.ring.is_none() {
            // SAFETY: this is the only reference ever made to it.
            let store = unsafe { &mut *STORE.0.get() };
            state.stage.ring = Some(Ring::open(store, boot));
        }
    });
}

/// What the ring holds, or `None` before [`open`].
pub(crate) fn report() -> Option<Report> {
    let uptime_ms = Instant::now().as_millis();
    critical_section::with(|cs| {
        let state = STATE.borrow_ref(cs);
        state.stage.ring.as_ref().map(|ring| ring.report(uptime_ms))
    })
}

/// Copies the next frames under `cursor` into `out` and returns how many
/// bytes. Masks interrupts for the copy, so `out` should be short.
pub(crate) fn read(cursor: &mut Cursor, out: &mut [u8]) -> usize {
    critical_section::with(|cs| {
        let state = STATE.borrow_ref(cs);
        let ring = state.stage.ring.as_ref();
        ring.map_or(0, |ring| ring.read(cursor, out))
    })
}
