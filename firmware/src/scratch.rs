//! The one large scratch buffer, shared by `/metrics` and the pusher.
//!
//! A scrape renders the exposition into it and sends it; the pusher carves its
//! connection buffers and working state out of it for one drain (see
//! [`coffee_core::push::arena`]). Both are rare and short, so one
//! [`BODY_LEN`] buffer serves both and neither costs separate `.bss` or heap.
//!
//! # Who waits for whom
//!
//! A scrape waits at most [`SCRAPE_WAIT`] for the buffer and is answered `503`
//! with a `Retry-After` beyond that ([`for_scrape`] returns `None`). The
//! pusher waits as long as it takes, gives way to any scrape already waiting
//! before it takes the buffer ([`for_push`]), and checks [`scrape_waiting`]
//! between requests so it can close its connection and let the scrape in. A
//! scrape is therefore delayed by at most the pusher's current step: a ring
//! pass, a connect, or one request and its response.
//!
//! Nothing else depends on this lock: the OTA self-test watches
//! `http::is_listening`, and the update, configuration and provisioning
//! routes have buffers of their own.

use core::sync::atomic::{AtomicU8, Ordering};

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::{Mutex, MutexGuard};
use embassy_time::{Duration, Timer, with_timeout};

/// The buffer's length. `coffee_core::render` sizes it against the worst-case
/// exposition (`the_body_fits_the_firmware_buffer`).
pub const BODY_LEN: usize = coffee_core::render::BODY_LEN;

/// How long a scrape waits for the pusher before it is refused.
pub const SCRAPE_WAIT: Duration = Duration::from_secs(2);

/// What a refused scrape is told to wait, in seconds.
pub const RETRY_AFTER: &str = "5";

/// How often [`for_push`] looks again while a scrape is waiting.
const GIVE_WAY_POLL: Duration = Duration::from_millis(20);

/// The buffer, 8-aligned so that typed state can be placed at its start.
#[repr(C, align(8))]
pub struct Scratch(pub [u8; BODY_LEN]);

const _: () = assert!(coffee_core::push::arena::WORK_ALIGN <= 8);

/// A [`CriticalSectionRawMutex`] because this is a `static` and therefore has
/// to be `Sync`; it is only ever contended between tasks on the one executor.
static SCRATCH: Mutex<CriticalSectionRawMutex, Scratch> = Mutex::new(Scratch([0; BODY_LEN]));

/// Scrapes currently waiting in [`for_scrape`].
static SCRAPES_WAITING: AtomicU8 = AtomicU8::new(0);

/// The buffer, held.
pub type Guard = MutexGuard<'static, CriticalSectionRawMutex, Scratch>;

/// The buffer for a scrape, or `None` when the pusher kept it past
/// [`SCRAPE_WAIT`].
pub async fn for_scrape() -> Option<Guard> {
    SCRAPES_WAITING.fetch_add(1, Ordering::Relaxed);
    let guard = with_timeout(SCRAPE_WAIT, SCRATCH.lock()).await.ok();
    SCRAPES_WAITING.fetch_sub(1, Ordering::Relaxed);
    guard
}

/// The buffer for the pusher, once no scrape is waiting for it.
pub async fn for_push() -> Guard {
    loop {
        while scrape_waiting() {
            Timer::after(GIVE_WAY_POLL).await;
        }
        let guard = SCRATCH.lock().await;
        if !scrape_waiting() {
            return guard;
        }
        drop(guard);
    }
}

/// Whether a scrape is waiting for the buffer.
pub fn scrape_waiting() -> bool {
    SCRAPES_WAITING.load(Ordering::Relaxed) > 0
}

/// A value moved into a borrowed byte region, dropped in place when this is.
pub struct Placed<'a, T>(&'a mut T);

impl<'a, T> Placed<'a, T> {
    /// Moves `value` into the start of `region`, or gives it back when
    /// `region` is misaligned for `T` or too short.
    pub fn new(region: &'a mut [u8], value: T) -> Result<Self, T> {
        let ptr = region.as_mut_ptr();
        if !ptr.cast::<T>().is_aligned() || region.len() < core::mem::size_of::<T>() {
            return Err(value);
        }
        let ptr = ptr.cast::<T>();
        // SAFETY: `ptr` is aligned for `T` and starts `size_of::<T>()` bytes
        // that `region` borrows exclusively for `'a`; the value is written
        // before the reference to it is made.
        unsafe {
            ptr.write(value);
            Ok(Self(&mut *ptr))
        }
    }
}

impl<T> core::ops::Deref for Placed<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.0
    }
}

impl<T> core::ops::DerefMut for Placed<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        self.0
    }
}

impl<T> Drop for Placed<'_, T> {
    fn drop(&mut self) {
        // SAFETY: the value was written in `new` and is dropped only here.
        unsafe { core::ptr::drop_in_place(self.0) }
    }
}
