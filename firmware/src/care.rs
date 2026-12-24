//! Live care-programme state — a descale or a clean, and how far through it
//! the machine is — published for the display to render.
//!
//! [`coffee_core::care::Tracker`] is the state machine (host-tested, pure,
//! clocked through [`coffee_core::clock::Uptime`], and the place the rules and
//! the captures behind them are written down); everything here is the seam that
//! cannot leave the target: the shared statics, the critical section around the
//! tracker, the `Instant` -> `Uptime` conversion, and the log lines a forty
//! minute programme is worth.
//!
//! The same shape as [`crate::brew`], except that nothing here counts a
//! programme: the machine's own maintenance counters already record every one
//! that ran ([`crate::history`] reads them on each refresh), and a programme
//! watched over a link that dropped mid-way would otherwise be double-counted.
//!
//! A watched end supplies two other things: the instant its counter step is
//! dated at ([`take_ends`]), and an early maintenance refresh
//! ([`take_finished`]).

use core::cell::{Cell, RefCell};

use coffee_core::care::{Kind, Programme, Tracker};
use coffee_core::clock::Uptime;
use critical_section::Mutex;
use defmt::info;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::watch::{Receiver, Watch};
use embassy_time::Instant;
use jura_protocol::progress::BrewProgress;
use portable_atomic::{AtomicBool, Ordering};

/// Two slots: [`crate::display`] takes one and the second is spare.
/// [`Watch::receiver`] returns `None` past this number rather than failing
/// loudly, so raise it together with adding a consumer.
static CARE: Watch<CriticalSectionRawMutex, Programme, 2> = Watch::new();

/// The tracker itself. One per boot, not one per session: a programme running
/// across a reconnect is still the same programme, and the alert history
/// [`coffee_core::care::Tracker`] keeps is worth more the longer it lives.
static TRACKER: Mutex<RefCell<Tracker>> = Mutex::new(RefCell::new(Tracker::new()));

/// Set on the edge into [`Programme::Done`], cleared by [`take_finished`].
static FINISHED: AtomicBool = AtomicBool::new(false);

/// Programme ends watched and not yet taken by [`take_ends`]: descaling, then
/// cleaning. A second end of a kind replaces the first.
static ENDS: Mutex<Cell<[Option<Uptime>; 2]>> = Mutex::new(Cell::new([None; 2]));

/// Feeds one sample to the tracker and publishes the result. Never blocks,
/// never fails.
///
/// `mask` and `progress` are the same pair [`crate::brew::observe`] is given,
/// from the same status poll: a programme is read off the PROGRESS payload's
/// product byte, and the mask only for the two service alerts that hint at
/// which programme it is.
pub(crate) fn observe(mask: u64, progress: Option<&BrewProgress>) -> Programme {
    let now = crate::clock::uptime(Instant::now());
    let before = critical_section::with(|cs| TRACKER.borrow_ref(cs).programme());
    let (after, timed_out) = critical_section::with(|cs| {
        let mut tracker = TRACKER.borrow_ref_mut(cs);
        let after = tracker.observe(mask, progress, now);
        (after, tracker.timed_out())
    });

    if after == before {
        return after;
    }

    CARE.sender().send(after);
    on_transition(before, after, timed_out);
    after
}

/// Drops whatever programme was being tracked, for a lost link.
///
/// The tracker keeps its alert history across this (that is a fact about the
/// machine, not about the link), and a programme still running when the link
/// comes back is picked up again from its payloads with a fresh start instant,
/// so its elapsed time restarts.
pub(crate) fn reset() {
    let before = critical_section::with(|cs| TRACKER.borrow_ref(cs).programme());
    critical_section::with(|cs| TRACKER.borrow_ref_mut(cs).reset());
    if before == Programme::Idle {
        return;
    }
    CARE.sender().send(Programme::Idle);
    info!("[care] reset (link lost)");
}

/// Whether a programme has finished since this was last asked, clearing the
/// flag.
///
/// The BLE session polls this to pull in a maintenance-counter refresh, on the
/// same delay the `CARE_EVENT_BITS` rising edge uses. Without it the
/// dashboard's "since descale" would wait for the background cadence: the
/// service alerts go quiet inside a programme and only move afterwards, so the
/// end phase is the earliest reliable cue that a counter has changed.
pub fn take_finished() -> bool {
    FINISHED.swap(false, Ordering::AcqRel)
}

/// The programme ends watched since this was last asked, by kind, clearing
/// them.
///
/// [`crate::history`] takes these on every publish, before folding the publish
/// in, so an end reaches [`coffee_core::history::History::on_care_done`] ahead
/// of any counter reading that can report its step.
pub fn take_ends() -> [(Kind, Option<Uptime>); 2] {
    let [descaling, cleaning] = critical_section::with(|cs| ENDS.borrow(cs).replace([None; 2]));
    [(Kind::Descaling, descaling), (Kind::Cleaning, cleaning)]
}

/// Logs a transition worth somebody's attention, and latches the completion.
///
/// A programme the tracker closed by timing out latches the refresh but no
/// end: its `at` is when the backstop fired.
fn on_transition(before: Programme, after: Programme, timed_out: bool) {
    match (before, after) {
        (Programme::Idle | Programme::Done { .. }, Programme::Running { kind, step, .. }) => {
            info!("[care] {} started ({})", kind.label(), step.label());
        }
        (
            Programme::Running {
                kind: was_kind,
                step: was_step,
                ..
            },
            Programme::Running { kind, step, .. },
        ) => {
            if was_kind != kind {
                info!("[care] programme is a {}", kind.label());
            }
            if was_step != step {
                info!("[care] {} -> {}", kind.label(), step.label());
            }
        }
        (Programme::Running { .. }, Programme::Done { since, at, kind }) => {
            FINISHED.store(true, Ordering::Release);
            let slot = match kind {
                Kind::Descaling => Some(0),
                Kind::Cleaning => Some(1),
                Kind::Unknown => None,
            };
            if let Some(slot) = slot.filter(|_| !timed_out) {
                critical_section::with(|cs| {
                    let ends = ENDS.borrow(cs);
                    let mut held = ends.get();
                    held[slot] = Some(at);
                    ends.set(held);
                });
            }
            info!(
                "[care] {} done after {=u32} s",
                kind.label(),
                at.saturating_secs_since(since) as u32
            );
        }
        _ => {}
    }
}

/// The current care-programme state, or [`Programme::Idle`] before anything has
/// been observed.
pub fn snapshot() -> Programme {
    CARE.try_get().unwrap_or(Programme::Idle)
}

/// Subscribes to care-programme changes. Returns `None` if both receiver slots
/// are already taken (see [`CARE`]).
pub fn receiver() -> Option<Receiver<'static, CriticalSectionRawMutex, Programme, 2>> {
    CARE.receiver()
}
