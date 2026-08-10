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
//!
//! # The demo lease
//!
//! There is a second, occasional feeder: [`crate::demo`], which plays a
//! scripted brew into the same tracker so that the screen's animations can be
//! looked at on real glass with no coffee involved. Two feeders at the same
//! 1 Hz cadence would fight — the session's idle payloads would end the
//! demo's brew the second after it started — so a demo takes a *lease* on the
//! tracker ([`demo_begin`]) and holds it to the end ([`demo_end`]).
//!
//! The lease is not a lock, because the priority is not symmetric: real coffee
//! outranks a demonstration of coffee, always.
//!
//! * While the lease is held, a real sample that shows **no** brew is dropped
//!   ([`observe`] returns the current state without touching the tracker).
//!   Those samples are idle payloads and there is nothing in them worth
//!   interrupting a demo for.
//! * A real sample that shows a brew **running** breaks the lease on the
//!   spot: the tracker is reset so the real brew gets its own start instant
//!   (and its own scene) rather than inheriting the demo's, [`demo_observe`]
//!   starts answering `false`, and the demo task stops where it is. A demo cut
//!   short by somebody actually pressing a button on the machine is the
//!   correct outcome, not a lost race.
//!
//! What a demo deliberately does *not* touch is anything cumulative:
//! [`crate::metrics`] never hears about it, no counter moves, no record is
//! written. The one honest smudge is `jura_brewing`, which is read off
//! [`snapshot`] and so reads 1 for the half-minute a demo runs.

use core::cell::RefCell;

use coffee_core::brew::{Brew, Tracker};
use critical_section::Mutex;
use defmt::info;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::watch::{Receiver, Watch};
use embassy_time::Instant;
use jura_protocol::progress::BrewProgress;
use portable_atomic::{AtomicBool, AtomicU32, Ordering};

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

/// Whether a demo brew has taken the lease on the tracker.
static DEMO: AtomicBool = AtomicBool::new(false);

/// Whether a real brew has broken that lease. Meaningless while [`DEMO`] is
/// clear; cleared by [`demo_begin`] rather than by [`demo_end`], so that the
/// demo task can still read it after it has let go.
static DEMO_CANCELLED: AtomicBool = AtomicBool::new(false);

/// Whether a demo currently owns the tracker: leased, and not yet broken by a
/// real brew. See the module docs' "The demo lease".
fn demo_owns() -> bool {
    DEMO.load(Ordering::Acquire) && !DEMO_CANCELLED.load(Ordering::Acquire)
}

/// Feeds one sample to the tracker and publishes the result. Never blocks,
/// never fails.
///
/// `mask` is the alert bitfield from the same status read that already calls
/// [`crate::metrics::publish_alerts`]; `progress` is the PROGRESS payload
/// when the dongle serves it and the read succeeded, or `None` for a fallback
/// sample or a failed read. Returns the current state, so a caller that wants
/// to log or render the outcome does not need a second lookup.
///
/// This is the path every *real* sample takes — the BLE session's, and
/// the `sim` feature's, which stands in for one. A demo brew holding the lease
/// diverts it; see the module docs.
pub fn observe(mask: u64, progress: Option<&BrewProgress>) -> Brew {
    if demo_owns() {
        if !progress.is_some_and(BrewProgress::active) {
            // An idle payload, or a sample that cannot tell. Nothing here is
            // worth cutting a demo short for, and feeding it to the tracker
            // would end the demo's brew immediately.
            return snapshot();
        }
        // Real coffee. Break the lease and drop the synthetic brew rather than
        // let this payload be published into it: the real one gets its own
        // start instant, which is also its own scene on the glass.
        DEMO_CANCELLED.store(true, Ordering::Release);
        critical_section::with(|cs| TRACKER.borrow_ref_mut(cs).reset());
        info!("[brew] a real brew has taken over from a demo");
    }

    publish_observation(mask, progress)
}

/// Feeds one sample to the tracker and publishes the result, with no view on
/// who the sample belongs to. The body [`observe`] and [`demo_observe`] share.
fn publish_observation(mask: u64, progress: Option<&BrewProgress>) -> Brew {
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
///
/// A demo holding the lease is not dropped by it. What a demo is playing does
/// not come from the link and is not made unobserved by losing it, and a
/// board that drops its connection every so often should not have the screen
/// somebody is standing there looking at taken away.
pub fn reset() {
    if demo_owns() {
        return;
    }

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

/// Takes the demo lease on the tracker, or refuses.
///
/// Refuses if a brew — real or demo — is already being tracked, so the two
/// callers of this that could ever exist (a held button, and a second demo
/// queued behind the first) cannot start a demo over the top of anything.
/// Every taken lease must be released with [`demo_end`], including one whose
/// demo was cut short.
#[must_use]
pub fn demo_begin() -> bool {
    if snapshot().active() {
        return false;
    }
    if DEMO
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    DEMO_CANCELLED.store(false, Ordering::Release);
    true
}

/// Feeds one scripted sample to the tracker, on the demo's lease.
///
/// Returns `false` — having published nothing — once a real brew has broken
/// the lease, which is the demo task's cue to stop where it is. Calling this
/// without a lease is a no-op for the same reason.
pub fn demo_observe(mask: u64, progress: &BrewProgress) -> bool {
    if !demo_owns() {
        return false;
    }
    publish_observation(mask, Some(progress));
    true
}

/// Releases the demo lease. Whatever the tracker holds at that moment stays
/// published — a demo ends on its own terminal payload, so that is a
/// [`Brew::Done`] the real samples will let linger and then clear.
pub fn demo_end() {
    DEMO.store(false, Ordering::Release);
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
