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
//! # A level for renderers, events for counters
//!
//! One completed brew is also a *fact*, and a fact cannot go on a watch: a
//! watch keeps only the newest value, so two brews pulled back to back while a
//! consumer was busy would arrive as one, and a statistic that quietly loses a
//! cup is worse than no statistic. So this module publishes both — [`BREW`],
//! the level a screen renders, and [`EVENTS`], a queue of [`BrewEvent`]s for
//! the consumers that count ([`crate::history`] now, an MQTT publisher later).
//!
//! Only *real* observations reach that queue, and only completions do. What
//! does not: a demo brew (see below), a link that dropped mid-brew (see
//! [`reset`]), and an abort — which gets [`ABORTED`] instead, because an abort
//! is the absence of a brew rather than a small one.
//!
//! # The demo lease
//!
//! There is a second, occasional feeder: [`crate::demo`], which plays a
//! scripted brew into the same tracker so that the screen's animations can be
//! looked at on real glass with no coffee involved. Two feeders polling the
//! same tracker a second apart would fight — the session's idle payloads would
//! end the demo's brew the second after it started — so a demo takes a *lease* on the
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
//! [`crate::metrics`] never hears about it, no [`BrewEvent`] is published, no
//! abort is counted, no counter moves, no record is written. The only honest
//! smudges are the two *level* readings — `jura_brewing` and
//! `jura_last_brew_duration_seconds` — which are read off [`snapshot`] and
//! [`last_duration_secs`] and so describe the demo for as long as it is the
//! most recent thing that happened.

use core::cell::RefCell;

use coffee_core::brew::{Brew, Tracker};
use coffee_core::clock::Uptime;
use coffee_core::event::BrewEvent;
use critical_section::Mutex;
use defmt::info;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::pubsub::{PubSubChannel, Subscriber};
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

/// Completed brews, one message each, for the consumers that *count* rather
/// than render (see the module docs for why this cannot be a second [`Watch`]).
///
/// The three const parameters, in order:
///
/// * **Capacity 4.** The shortest brew observed end to end was 31 s, so four
///   queued events is minutes of slack — enough that a consumer stalled on
///   something slow (a 17 KiB aggregate behind an async mutex, a flash write)
///   cannot lose one. Overflow drops the *oldest* rather than blocking the
///   publisher; see [`publish_event`] for why that is the right way round.
/// * **2 subscribers, both taken.** [`crate::history`] has one and
///   [`crate::mqtt`] — the publisher these events were shaped for — has the
///   other on every board with a broker configured (it returns before
///   subscribing on a board without one). Same rule as [`BREW`]'s
///   slots: the next consumer raises this count in its own change, because
///   [`PubSubChannel::subscriber`] hands back an error past this count rather
///   than failing loudly.
/// * **1 publisher**, nominal. The publish site uses
///   [`PubSubChannel::immediate_publisher`], which takes no publisher slot at
///   all — this is the number of *awaiting* publishers, and there are none by
///   construction: the only feeder is a sync BLE poll that must never block.
static EVENTS: PubSubChannel<CriticalSectionRawMutex, BrewEvent, 4, 2, 1> = PubSubChannel::new();

/// The tracker itself. One per boot, not one per session: [`reset`] clears it
/// on a lost link rather than replacing it, so the watch always has *some*
/// published state to hand a late subscriber.
static TRACKER: Mutex<RefCell<Tracker>> = Mutex::new(RefCell::new(Tracker::new()));

/// The most recently completed brew's duration, in whole seconds. Zero means
/// no brew has completed since boot.
static LAST_DURATION: AtomicU32 = AtomicU32::new(0);

/// Real brews that started and then ended without ever completing, since boot.
///
/// A counter rather than an event, because an abort is not a cup of coffee and
/// has nothing to publish about itself: whatever came out before the user
/// cancelled belongs to no product, which is exactly why the tracker turns an
/// abort into [`Brew::Idle`] rather than a completion. What it is worth is
/// telling a flat `jura_brews_total` that was nobody making coffee from one
/// that was somebody cancelling three.
///
/// Two things deliberately do not land here: a demo brew (module docs), and a
/// brew in flight when the link dropped ([`reset`]).
static ABORTED: AtomicU32 = AtomicU32::new(0);

/// Whether a demo brew has taken the lease on the tracker.
static DEMO: AtomicBool = AtomicBool::new(false);

/// Whether a real brew has broken that lease. Meaningless while [`DEMO`] is
/// clear; cleared by [`demo_begin`] rather than by [`demo_end`], so that the
/// demo task can still read it after it has let go.
static DEMO_CANCELLED: AtomicBool = AtomicBool::new(false);

/// Which feeder a sample came from.
///
/// The tracker itself does not care — a sample is a sample, and both feeders go
/// through the same [`publish_observation`] — but everything *cumulative* on
/// the far side of it does: a scripted brew must not publish a [`BrewEvent`] or
/// count as an abort, or the statistics would carry coffee nobody drank.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Feeder {
    /// The BLE session's poll, or the `sim` feature standing in for one. The
    /// simulator is deliberately on this side: its whole purpose is to exercise
    /// the real pipeline, statistics included.
    Real,
    /// [`crate::demo`]'s scripted brew, on the lease.
    Demo,
}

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

    publish_observation(mask, progress, Feeder::Real)
}

/// Feeds one sample to the tracker and publishes the result. The body
/// [`observe`] and [`demo_observe`] share; `feeder` is the one thing that tells
/// them apart downstream (see [`Feeder`]).
fn publish_observation(mask: u64, progress: Option<&BrewProgress>, feeder: Feeder) -> Brew {
    let now = crate::clock::uptime(Instant::now());
    let before = critical_section::with(|cs| TRACKER.borrow_ref(cs).state());

    let Some(changed) =
        critical_section::with(|cs| TRACKER.borrow_ref_mut(cs).observe(mask, progress, now))
    else {
        return before;
    };

    BREW.sender().send(changed);
    on_transition(before, changed, now, feeder);
    changed
}

/// Drops whatever brew was being tracked, for a lost link: everything the
/// machine did while nobody was looking is unobserved, not idle.
///
/// A demo holding the lease is not dropped by it. What a demo is playing does
/// not come from the link and is not made unobserved by losing it, and a
/// board that drops its connection every so often should not have the screen
/// somebody is standing there looking at taken away.
///
/// Nothing cumulative happens here, and that is the point rather than an
/// omission. A brew that was running when the link went is neither a
/// completion — there is no terminal payload to vouch for one, and inventing a
/// [`BrewEvent`] out of a reconnect would double-count the cup the machine's
/// own counters are about to report — nor an abort, because it may very well
/// have finished perfectly while nobody was watching. It is *unobserved*, and
/// the honest path for it is
/// [`coffee_core::history::History::on_publish`]'s reconciliation, which will
/// find it in the counter delta a refresh later and synthesise it.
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

/// Handles a transition worth somebody's attention: the log line, the
/// last-duration reading, and — for a [`Feeder::Real`] sample only — the two
/// things that outlive the brew, its [`BrewEvent`] and the abort count.
///
/// This is the sole detector of the two terminal edges, which is why it is also
/// where they are recorded: an edge found twice is an edge that can be found
/// twice differently. Percent/millilitre movement within an ongoing brew is
/// deliberately silent — at the poll cadence a pour is sampled on (twice a
/// second) that would be two log lines a second.
fn on_transition(before: Brew, after: Brew, now: Uptime, feeder: Feeder) {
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
            if feeder == Feeder::Real {
                publish_event(after);
            }
        }
        (
            Brew::Active {
                since,
                product,
                percent,
                dispensed_ml,
                target_ml,
                ..
            },
            Brew::Idle,
        ) => {
            match feeder {
                // A scripted brew that never reached its terminal payload is a
                // bug in the script, not a fact about coffee.
                Feeder::Demo => info!("[brew] the demo brew ended without completing"),
                Feeder::Real => {
                    ABORTED.fetch_add(1, Ordering::Relaxed);
                    // Everything the tracker knew, on one line, because the
                    // open question this counter exists to answer is what the
                    // *machine's* own counters do with a brew that was
                    // cancelled part-way — and that is only answerable by
                    // lining this line up against the next refresh's delta.
                    //
                    // Note that the wedged-payload backstop
                    // (coffee_core::brew::MAX_BREW_SECS) lands here too: an
                    // "abort" whose elapsed time is 180 s is that, not a
                    // person.
                    info!(
                        "[brew] aborted after {=u32} s (product 0x{=u8:02x}, {=u8} % of \
                         {=u16} ml, {=u16} ml dispensed this step), {=u32} abort(s) since boot",
                        now.saturating_secs_since(since) as u32,
                        product.unwrap_or(0),
                        percent.unwrap_or(0),
                        target_ml.unwrap_or(0),
                        dispensed_ml.unwrap_or(0),
                        aborted(),
                    );
                }
            }
        }
        _ => {}
    }
}

/// Puts a completed brew on the event bus, if there is one honest to publish.
///
/// `publish_immediate` because the only caller is a sync poll on the BLE
/// session's task: it cannot await, and it must not be made to. When the queue
/// is full that drops the **oldest** event, which is the right way round twice
/// over — a stalled consumer must never be able to stall the session, and a
/// dropped event is not a lost brew: the machine's counters still hold it, and
/// [`coffee_core::history::History::on_publish`] reconciles whatever it was
/// never told about.
///
/// [`BrewEvent::from_done`] declines a completion carrying no product code —
/// the status-bit fallback's, which knows a brew happened but not what it was —
/// and there is nothing to log about that either: the counters are its only
/// witness to the product, so reconciliation is its path by design.
fn publish_event(done: Brew) {
    let Some(event) = BrewEvent::from_done(done) else {
        return;
    };
    EVENTS.immediate_publisher().publish_immediate(event);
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
    publish_observation(mask, Some(progress), Feeder::Demo);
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

/// Subscribes to completed-brew events. Returns `None` if both subscriber slots
/// are already taken (see [`EVENTS`]'s slot count).
///
/// Defensive in exactly the same way as [`receiver`], and for the same reason:
/// a build that outgrows the count degrades to one consumer that never hears
/// about a brew, so it is the caller's job to say so out loud rather than this
/// one's to panic. Losing this subscription is a resolution loss and not a
/// correctness one — reconciliation still finds the brews in the counters.
pub fn events() -> Option<Subscriber<'static, CriticalSectionRawMutex, BrewEvent, 4, 2, 1>> {
    EVENTS.subscriber().ok()
}

/// Real brews that started and then ended without completing, since boot. See
/// [`ABORTED`] for what is deliberately not in here.
pub fn aborted() -> u32 {
    ABORTED.load(Ordering::Relaxed)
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
pub fn at(u: Uptime) -> Instant {
    Instant::from_millis(u.as_millis())
}
