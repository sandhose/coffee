//! Low-water marks of the two memory budgets that run out at run time: the
//! main stack and the heap. docs/memory.md has the map and the figures.
//!
//! The stack mark works by painting: [`paint_stack`] fills the unused stack
//! with a pattern at boot, and [`stack_free_min`] counts how much of it is
//! still there. Everything on the executor, the idle loop and most interrupt
//! handlers run on this stack; the radio's threads have their own, on the heap.

extern crate alloc;

use alloc::boxed::Box;
use core::alloc::Layout;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use defmt::warn;
use embassy_time::{Duration, Timer};

/// The pattern, unlikely as a return address, a pointer or a small integer.
const PAINT: u32 = 0xA5C3_5A3C;

/// Bytes at the stack's end left alone: esp-hal keeps its guard word 60 bytes
/// in, under a watchpoint that panics on any write.
const GUARD: usize = 64;

const _: () = assert!(GUARD.is_multiple_of(4));

/// Bytes under the stack pointer left unpainted, for [`paint_stack`] itself.
const OWN_FRAME: usize = 256;

/// The main stack's lowest address past the guard word, and its top.
fn stack_bounds() -> (usize, usize) {
    unsafe extern "C" {
        static _stack_end: u32;
        static _stack_start: u32;
    }
    (
        (&raw const _stack_end).addr() + GUARD,
        (&raw const _stack_start).addr(),
    )
}

/// Paints the unused part of the main stack. Call first thing in `main`: depth
/// reached before it is not seen.
#[inline(never)]
pub fn paint_stack() {
    let sp: usize;
    // SAFETY: only copies the stack pointer.
    unsafe { core::arch::asm!("mv {}, sp", out(reg) sp, options(nomem, nostack)) };
    let (bottom, top) = stack_bounds();
    if !(bottom..top).contains(&sp) {
        return;
    }
    for at in (bottom..sp.saturating_sub(OWN_FRAME)).step_by(4) {
        // SAFETY: an aligned word of the main stack below the stack pointer,
        // which this is running on, so nothing live is there. An interrupt
        // that uses it meanwhile is done with it when this resumes.
        unsafe { core::ptr::with_exposed_provenance_mut::<u32>(at).write_volatile(PAINT) };
    }
}

/// Bytes of the main stack never used since [`paint_stack`].
pub fn stack_free_min() -> u32 {
    let (bottom, top) = stack_bounds();
    let untouched = (bottom..top)
        .step_by(4)
        // SAFETY: an aligned word inside the main stack's memory.
        .take_while(|&at| unsafe {
            core::ptr::with_exposed_provenance::<u32>(at).read_volatile() == PAINT
        })
        .count();
    (untouched * 4) as u32
}

/// The lowest free heap since boot; `u32::MAX` before the first allocation.
static HEAP_FREE_MIN: AtomicU32 = AtomicU32::new(u32::MAX);

/// Whether a [`HeapWatch`] is alive.
static WATCHING: AtomicBool = AtomicBool::new(false);

/// The lowest free heap seen by any [`HeapWatch`]; `u32::MAX` before the first.
static WATCHED_FREE_MIN: AtomicU32 = AtomicU32::new(u32::MAX);

/// Free heap right now, in bytes.
pub fn heap_free() -> u32 {
    u32::try_from(esp_alloc::HEAP.free()).unwrap_or(u32::MAX)
}

/// The lowest free heap since boot, in bytes.
pub fn heap_free_min() -> u32 {
    HEAP_FREE_MIN.load(Ordering::Relaxed)
}

/// The lowest free heap while a [`HeapWatch`] was alive, or `None` before the
/// first.
pub fn watched_heap_free_min() -> Option<u32> {
    let min = WATCHED_FREE_MIN.load(Ordering::Relaxed);
    (min != u32::MAX).then_some(min)
}

/// Records the lowest free heap from creation to drop, for one kind of work.
/// At most one is alive at a time.
pub struct HeapWatch(());

impl HeapWatch {
    /// Starts watching.
    pub fn start() -> Self {
        WATCHED_FREE_MIN.fetch_min(heap_free(), Ordering::Relaxed);
        WATCHING.store(true, Ordering::Relaxed);
        Self(())
    }
}

impl Drop for HeapWatch {
    fn drop(&mut self) {
        WATCHING.store(false, Ordering::Relaxed);
    }
}

/// Called by esp-alloc after every allocation, from any context, outside its
/// lock.
#[unsafe(no_mangle)]
fn _esp_alloc_alloc(
    _heap: &esp_alloc::EspHeap,
    _caps: esp_alloc::export::enumset::EnumSet<esp_alloc::MemoryCapability>,
    _ptr: usize,
    _size: usize,
) {
    let free = heap_free();
    HEAP_FREE_MIN.fetch_min(free, Ordering::Relaxed);
    if WATCHING.load(Ordering::Relaxed) {
        WATCHED_FREE_MIN.fetch_min(free, Ordering::Relaxed);
    }
}

#[unsafe(no_mangle)]
fn _esp_alloc_dealloc(_heap: &esp_alloc::EspHeap, _ptr: usize, _size: usize) {}

/// How long [`claim`] waits before it asks again.
const CLAIM_RETRY: Duration = Duration::from_secs(5);

/// Moves `init`'s value to the heap, waiting for room rather than panicking
/// when there is none. `what` names it in the log.
///
/// For what only some boots need: a `static` would take the same bytes from
/// the stack on every boot.
pub async fn claim<T>(what: &'static str, init: impl FnOnce() -> T) -> Box<T> {
    const { assert!(size_of::<T>() > 0) };
    let layout = Layout::new::<T>();
    loop {
        // SAFETY: the layout is not zero-sized.
        let ptr = unsafe { alloc::alloc::alloc(layout) }.cast::<T>();
        if !ptr.is_null() {
            // SAFETY: a fresh allocation of `T`'s layout from the global
            // allocator, written before the box is made.
            return unsafe {
                ptr.write(init());
                Box::from_raw(ptr)
            };
        }
        warn!(
            "memory: no room for {} ({=usize} B), trying again",
            what,
            layout.size()
        );
        Timer::after(CLAIM_RETRY).await;
    }
}
