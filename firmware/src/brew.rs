//! Live brew state, published for the display's now-brewing screen (and any
//! future consumer) to render.
//!
//! [`coffee_core::brew::Tracker`] is the edge detector — host-tested, pure,
//! clocked through [`coffee_core::clock::Uptime`] — and everything here is the
//! seam that cannot leave the target: the shared statics, the critical
//! section around the tracker, the `Instant` -> `Uptime` conversion (shared
//! with [`crate::machine`] and [`crate::clock`]), and the logging of a
//! transition worth a human's attention.
//!
//! Like [`crate::status`], [`Brew`] is a *level*: [`observe`] and [`reset`]
//! publish to a [`Watch`], so a late consumer only ever sees the current
//! state, never a queue of stale ones.
//!
//! # A level for renderers, events for counters
//!
//! One completed brew is also an event, which cannot go on a watch: a watch
//! keeps only the newest value, so two brews pulled back to back while a
//! consumer was busy would arrive as one. So this module publishes both:
//! [`BREW`], the level a screen renders, and [`EVENTS`], a queue of
//! [`BrewEvent`]s for the consumers that count ([`crate::history`]).
//!
//! Only real completions reach that queue. Not a demo brew (see below), not a
//! link that dropped mid-brew (see [`reset`]), and not an abort, which is
//! counted in [`ABORTED`] instead.
//!
//! # The demo lease
//!
//! There is a second, occasional feeder: [`crate::demo`], which plays a
//! scripted brew into the same tracker so that the screen's animations can be
//! looked at on real glass with no coffee involved. The session's idle
//! payloads would end the demo's brew the second after it started, so a demo
//! takes a lease on the tracker ([`demo_begin`]) and holds it to the end
//! ([`demo_end`]).
//!
//! The lease is not a lock: real coffee always outranks a demo.
//!
//! * While the lease is held, a real sample that shows no brew is dropped
//!   ([`observe`] returns the current state without touching the tracker).
//! * A real sample that shows a brew running breaks the lease on the spot: the
//!   tracker is reset so the real brew gets its own start instant (and its own
//!   scene) rather than inheriting the demo's, [`demo_observe`] starts
//!   answering `false`, and the demo task stops where it is.
//!
//! A demo touches nothing cumulative: [`crate::machine`] never hears about it,
//! no [`BrewEvent`] is published, no abort is counted, no record is written.
//! Only the two level readings, `jura_brewing` and
//! `jura_last_brew_duration_seconds`, read off [`snapshot`] and
//! [`last_duration_secs`], describe the demo while it is the most recent brew.

use core::cell::RefCell;

use coffee_core::brew::{Brew, Interrupted, Tracker};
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
/// second is spare.
///
/// [`Watch::receiver`] returns `None` past this number rather than failing
/// loudly, so a consumer beyond it silently never sees a brew. Raise the count
/// together with adding a consumer.
static BREW: Watch<CriticalSectionRawMutex, Brew, 2> = Watch::new();

/// Completed brews, one message each, for the consumers that *count* rather
/// than render (see the module docs for why this cannot be a second [`Watch`]).
///
/// The three const parameters, in order:
///
/// * Capacity 4. The shortest brew observed end to end was 31 s, so four
///   queued events is minutes of slack for a consumer stalled on something
///   slow (an 18 KiB aggregate behind an async mutex, a flash write). Overflow
///   drops the oldest rather than blocking the publisher; see
///   [`publish_event`].
/// * 1 subscriber, [`crate::history`]'s. [`PubSubChannel::subscriber`]
///   returns an error past this count, so raise it together with adding a
///   consumer.
/// * 1 publisher, nominal. [`PubSubChannel::immediate_publisher`] takes no
///   publisher slot; this counts awaiting publishers, of which there are none.
static EVENTS: PubSubChannel<CriticalSectionRawMutex, BrewEvent, 4, 1, 1> = PubSubChannel::new();

/// The tracker itself. One per boot, not one per session: [`reset`] clears it
/// on a lost link rather than replacing it, so the watch always has *some*
/// published state to hand a late subscriber.
static TRACKER: Mutex<RefCell<Tracker>> = Mutex::new(RefCell::new(Tracker::new()));

/// The duration of the most recent brew watched from its start to its
/// completion, in whole seconds. Zero means there was none since boot.
static LAST_DURATION: AtomicU32 = AtomicU32::new(0);

/// Real brews that started and then ended without ever completing, since boot.
///
/// A counter rather than an event: whatever came out before the user cancelled
/// belongs to no product, which is why the tracker turns an abort into
/// [`Brew::Idle`] rather than a completion. It distinguishes a flat
/// `jura_brews_total` from nobody making coffee from one with cancelled brews.
///
/// Excludes demo brews (module docs) and a brew in flight when the link
/// dropped ([`reset`]).
static ABORTED: AtomicU32 = AtomicU32::new(0);

/// Whether a demo brew has taken the lease on the tracker.
static DEMO: AtomicBool = AtomicBool::new(false);

/// Whether a real brew has broken that lease. Meaningless while [`DEMO`] is
/// clear; cleared by [`demo_begin`] rather than by [`demo_end`], so that the
/// demo task can still read it after it has let go.
static DEMO_CANCELLED: AtomicBool = AtomicBool::new(false);

/// Which feeder a sample came from.
///
/// The tracker treats both alike, but a scripted brew must not publish a
/// [`BrewEvent`] or count as an abort, or the statistics would carry coffee
/// nobody drank.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Feeder {
    /// The BLE session's poll, or the `sim` feature standing in for one, which
    /// exists to exercise the real pipeline, statistics included.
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
/// [`crate::machine::publish_alerts`]; `progress` is the PROGRESS payload
/// when the dongle serves it and the read succeeded, or `None` for a fallback
/// sample or a failed read. Returns the current state, so a caller that wants
/// to log or render the outcome does not need a second lookup.
///
/// This is the path every real sample takes: the BLE session's, and the `sim`
/// feature's. A demo brew holding the lease diverts it; see the module docs.
pub(crate) fn observe(mask: u64, progress: Option<&BrewProgress>) -> Brew {
    observe_real(Some(mask), progress)
}

/// [`observe`] for a payload read while the session's answers are still
/// settling, when there is no mask to believe and an idle payload says nothing
/// (see [`Tracker::observe_settling`]).
pub(crate) fn observe_settling(progress: &BrewProgress) -> Brew {
    observe_real(None, Some(progress))
}

/// The body of [`observe`] and [`observe_settling`]. `mask` is `None` while the
/// session settles.
fn observe_real(mask: Option<u64>, progress: Option<&BrewProgress>) -> Brew {
    if demo_owns() {
        if !progress.is_some_and(BrewProgress::active) {
            // An idle payload, or a sample that cannot tell. Feeding it to the
            // tracker would end the demo's brew immediately.
            return snapshot();
        }
        // Real coffee. Break the lease and drop the synthetic brew so the real
        // one gets its own start instant, and its own scene on the glass.
        DEMO_CANCELLED.store(true, Ordering::Release);
        critical_section::with(|cs| TRACKER.borrow_ref_mut(cs).reset());
        info!("[brew] a real brew has taken over from a demo");
    }

    publish_observation(mask, progress, Feeder::Real)
}

/// Feeds one sample to the tracker and publishes the result. The body
/// [`observe`] and [`demo_observe`] share; `feeder` is the one thing that tells
/// them apart downstream (see [`Feeder`]).
fn publish_observation(mask: Option<u64>, progress: Option<&BrewProgress>, feeder: Feeder) -> Brew {
    let now = crate::clock::uptime(Instant::now());
    let before = critical_section::with(|cs| TRACKER.borrow_ref(cs).state());

    let Some((changed, completed)) = critical_section::with(|cs| {
        let mut tracker = TRACKER.borrow_ref_mut(cs);
        let changed = match mask {
            Some(mask) => tracker.observe(mask, progress, now),
            None => tracker.observe_settling(progress?, now),
        }?;
        Some((changed, tracker.completed()))
    }) else {
        return before;
    };

    BREW.sender().send(changed);
    on_transition(before, changed, completed, now, feeder);
    changed
}

/// Drops whatever brew was being tracked, for a lost link: everything the
/// machine did while nobody was looking is unobserved, not idle.
///
/// A demo holding the lease is not dropped by it: what a demo plays does not
/// come from the link.
///
/// Nothing cumulative happens here. A brew that was running when the link went
/// is not a completion (there is no terminal payload, and a [`BrewEvent`] here
/// would double-count the cup the machine's counters are about to report), nor
/// an abort (it may have finished while nobody was watching).
/// [`coffee_core::history::History::on_publish`]'s reconciliation finds it in
/// the counter delta a refresh later and synthesises it, from what the tracker
/// kept of it ([`interrupted`]), unless the next session finds it still running.
pub(crate) fn reset() {
    if demo_owns() {
        return;
    }

    let was_active = critical_section::with(|cs| TRACKER.borrow_ref(cs).state()).active();
    let Some(changed) = critical_section::with(|cs| TRACKER.borrow_ref_mut(cs).link_lost()) else {
        return;
    };

    BREW.sender().send(changed);
    if was_active {
        info!("[brew] reset (link lost)");
    }
}

/// The brew the last lost link cut, if nothing has accounted for it yet. See
/// [`Tracker::interrupted`].
pub fn interrupted() -> Option<Interrupted> {
    critical_section::with(|cs| TRACKER.borrow_ref(cs).interrupted())
}

/// Drops [`interrupted`], once the history accounted for it.
pub fn forget_interrupted() {
    critical_section::with(|cs| TRACKER.borrow_ref_mut(cs).forget_interrupted());
}

/// Handles a transition worth somebody's attention: the log line, the
/// last-duration reading, and — for a [`Feeder::Real`] sample only — the two
/// things that outlive the brew, its [`BrewEvent`] and the abort count.
///
/// This is the sole detector of the two terminal edges, so it is also where
/// they are recorded. Percent/millilitre movement within a brew is not logged:
/// a pour is sampled twice a second.
///
/// `completed` is [`Tracker::completed`] as of the same sample.
fn on_transition(
    before: Brew,
    after: Brew,
    completed: Option<BrewEvent>,
    now: Uptime,
    feeder: Feeder,
) {
    match (before, after) {
        (Brew::Idle, Brew::Active { product, .. }) => {
            info!("[brew] started (product 0x{=u8:02x})", product.unwrap_or(0));
        }
        (Brew::Active { phase: from, .. }, Brew::Active { phase: to, .. }) if from != to => {
            info!("[brew] phase -> {}", to.label());
        }
        (Brew::Active { .. }, Brew::Done { since, at, .. }) => {
            let secs = at.as_millis().saturating_sub(since.as_millis()) / 1000;
            if !completed.is_some_and(|event| event.partial) {
                LAST_DURATION.store(secs as u32, Ordering::Relaxed);
            }
            info!("[brew] done after {=u32} s", secs as u32);
            if feeder == Feeder::Real {
                publish_event(completed);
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
                // bug in the script.
                Feeder::Demo => info!("[brew] the demo brew ended without completing"),
                Feeder::Real => {
                    ABORTED.fetch_add(1, Ordering::Relaxed);
                    // Everything the tracker knew, on one line, to line up
                    // against the next refresh's counter delta: what the
                    // machine's counters do with a cancelled brew is unknown.
                    //
                    // The wedged-payload backstop
                    // (coffee_core::brew::MAX_BREW_SECS) lands here too: an
                    // "abort" after 180 s is that, not a person.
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

/// Puts a completed brew on the event bus, if it carries a product.
///
/// `publish_immediate` because the only caller is a sync poll on the BLE
/// session's task, which must not await. A full queue drops the oldest event,
/// so a stalled consumer cannot stall the session; a dropped event is not a
/// lost brew, because [`coffee_core::history::History::on_publish`] reconciles
/// it from the machine's counters.
///
/// [`Tracker::completed`] declines a completion carrying no product code (the
/// status-bit fallback's); reconciliation picks those up from the counters.
fn publish_event(completed: Option<BrewEvent>) {
    let Some(event) = completed else {
        return;
    };
    // The byte is logged because on a pair it is the only trace of the knob.
    info!(
        "[brew] product 0x{=u8:02x}: strength byte {=?}, first target {=?} ml, partial {=bool}",
        event.code,
        event.recipe.strength_byte(),
        event.recipe.target_ml(),
        event.partial,
    );
    EVENTS.immediate_publisher().publish_immediate(event);
}

/// Takes the demo lease on the tracker, or refuses.
///
/// Refuses if a brew, real or demo, is already being tracked. Every taken lease
/// must be released with [`demo_end`], including one whose demo was cut short.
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
/// Returns `false`, having published nothing, once a real brew has broken the
/// lease, which is the demo task's cue to stop. Without a lease it is likewise
/// a no-op.
pub fn demo_observe(mask: u64, progress: &BrewProgress) -> bool {
    if !demo_owns() {
        return false;
    }
    publish_observation(Some(mask), Some(progress), Feeder::Demo);
    true
}

/// Releases the demo lease. Whatever the tracker holds at that moment stays
/// published: a demo ends on its own terminal payload, so that is a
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

/// Subscribes to completed-brew events. Returns `None` if every subscriber slot
/// is already taken (see [`EVENTS`]'s slot count).
///
/// The caller reports a `None`; it is a loss of resolution, not correctness,
/// since reconciliation still finds the brews in the counters.
pub fn events() -> Option<Subscriber<'static, CriticalSectionRawMutex, BrewEvent, 4, 1, 1>> {
    EVENTS.subscriber().ok()
}

/// Real brews that started and then ended without completing, since boot. See
/// [`ABORTED`] for what is excluded.
pub fn aborted() -> u32 {
    ABORTED.load(Ordering::Relaxed)
}

/// The duration in whole seconds of the most recent brew watched from start to
/// completion, or `None` if there was none since boot.
pub fn last_duration_secs() -> Option<u32> {
    match LAST_DURATION.load(Ordering::Relaxed) {
        0 => None,
        secs => Some(secs),
    }
}
