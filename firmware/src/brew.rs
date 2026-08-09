//! Live brew state, published for the display's now-brewing screen (and any
//! future consumer) to render.
//!
//! [`coffee_core::brew::Tracker`] is the edge detector — host-tested, pure,
//! clocked through [`coffee_core::clock::Uptime`] — and everything here is the
//! seam that cannot leave the target: the shared statics, the critical
//! section around the tracker, the `Instant` <-> `Uptime` conversion (shared
//! with [`crate::metrics`] and [`crate::clock`], not duplicated), and the
//! logging of a transition worth a human's attention.
//!
//! Like [`crate::status`], [`Brew`] is a *level*: [`observe`] and [`reset`]
//! publish to a [`Watch`], so a late consumer only ever sees the current
//! state, never a queue of stale ones.

use core::cell::RefCell;

use coffee_core::brew::{Brew, Tracker};
use critical_section::Mutex;
use defmt::info;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::watch::{Receiver, Watch};
use embassy_time::Instant;
use jura_protocol::progress::BrewProgress;
use portable_atomic::{AtomicU32, Ordering};

/// Two slots: [`crate::display`]'s now-brewing screen takes one, and the
/// second stays spare for a future consumer (e.g. the LED, or a
/// `coffee_brew_active` gauge on `/metrics`) so that adding one is not also
/// an edit here.
///
/// A slot is a *receiver*, not a subscriber count: [`Watch::receiver`] hands
/// out `None` past this number rather than failing loudly, so a build that
/// outgrows it degrades to a consumer that never sees a brew — which is why
/// the count is raised with the consumer that takes the slot, in the same
/// change.
static BREW: Watch<CriticalSectionRawMutex, Brew, 2> = Watch::new();

/// The tracker itself. One per boot, not one per session: [`reset`] clears it
/// on a lost link rather than replacing it, so the watch always has *some*
/// published state to hand a late subscriber.
static TRACKER: Mutex<RefCell<Tracker>> = Mutex::new(RefCell::new(Tracker::new()));

/// The most recently completed brew's duration, in whole seconds. Zero means
/// no brew has completed since boot.
static LAST_DURATION: AtomicU32 = AtomicU32::new(0);

/// Feeds one sample to the tracker and publishes the result. Never blocks,
/// never fails.
///
/// `mask` is the alert bitfield from the same status read that already calls
/// [`crate::metrics::publish_alerts`]; `progress` is the PROGRESS payload
/// when the dongle serves it and the read succeeded, or `None` for a fallback
/// sample or a failed read. Returns the current state, so a caller that wants
/// to log or render the outcome does not need a second lookup.
pub fn observe(mask: u64, progress: Option<&BrewProgress>) -> Brew {
    let now = crate::clock::uptime(Instant::now());
    let before = critical_section::with(|cs| TRACKER.borrow_ref(cs).state());

    let Some(changed) =
        critical_section::with(|cs| TRACKER.borrow_ref_mut(cs).observe(mask, progress, now))
    else {
        return before;
    };

    BREW.sender().send(changed);
    log_transition(before, changed);
    changed
}

/// Drops whatever brew was being tracked, for a lost link: everything the
/// machine did while nobody was looking is unobserved, not idle.
pub fn reset() {
    let was_active = critical_section::with(|cs| TRACKER.borrow_ref(cs).state()).active();
    let Some(changed) = critical_section::with(|cs| TRACKER.borrow_ref_mut(cs).reset()) else {
        return;
    };

    BREW.sender().send(changed);
    if was_active {
        info!("[brew] reset (link lost)");
    }
}

/// Logs a transition worth a human's attention. Percent/millilitre movement
/// within an ongoing brew is deliberately silent — at a ~1 s poll cadence
/// that would be a log line a second.
fn log_transition(before: Brew, after: Brew) {
    match (before, after) {
        (Brew::Idle, Brew::Active { product, .. }) => {
            info!("[brew] started (product 0x{=u8:02x})", product.unwrap_or(0));
        }
        (Brew::Active { phase: from, .. }, Brew::Active { phase: to, .. }) if from != to => {
            info!("[brew] phase -> {}", to.label());
        }
        (Brew::Active { .. }, Brew::Done { since, at, .. }) => {
            let secs = at.as_millis().saturating_sub(since.as_millis()) / 1000;
            LAST_DURATION.store(secs as u32, Ordering::Relaxed);
            info!("[brew] done after {=u32} s", secs as u32);
        }
        (Brew::Active { .. }, Brew::Idle) => {
            info!("[brew] aborted");
        }
        _ => {}
    }
}

/// The current brew state, or [`Brew::Idle`] before anything has been
/// observed.
pub fn snapshot() -> Brew {
    BREW.try_get().unwrap_or(Brew::Idle)
}

/// Subscribes to brew changes. Returns `None` if more than one receiver is
/// already registered (see [`BREW`]'s slot count).
pub fn receiver() -> Option<Receiver<'static, CriticalSectionRawMutex, Brew, 2>> {
    BREW.receiver()
}

/// The most recently completed brew's duration in whole seconds, or `None` if
/// no brew has completed since boot.
pub fn last_duration_secs() -> Option<u32> {
    match LAST_DURATION.load(Ordering::Relaxed) {
        0 => None,
        secs => Some(secs),
    }
}

/// The inverse of [`crate::clock::uptime`]: an [`embassy_time::Instant`] from
/// a [`coffee_core::clock::Uptime`], for a caller that has a [`Brew`]'s
/// stored instant and needs to compare it against [`Instant::now`].
pub fn at(u: coffee_core::clock::Uptime) -> Instant {
    Instant::from_millis(u.as_millis())
}
