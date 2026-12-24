//! The machine's counters: the shared [`Snapshot`], and the watch that
//! announces what it accepts.
//!
//! The data model and the sanity window live in [`coffee_core::snapshot`]; this
//! module adds the static, the critical sections and the publish signal. The BLE
//! session ([`crate::ble`]) and the `sim` publisher write through it, and
//! everything else reads it. Readers and writers are different tasks, so the
//! snapshot sits behind a [`critical_section::Mutex<RefCell<..>>`] and nobody
//! can observe a half-updated one.
//!
//! Critical sections are kept short: [`snapshot`] clones the snapshot out (a bit
//! over half a kilobyte) so it is used with interrupts enabled, and [`publish`]
//! parses its counters into a [`Candidate`] before taking the lock.
//!
//! # The publish seam
//!
//! [`publish`] does three things:
//!
//! 1. It runs the sanity window.
//! 2. It classifies an accepted candidate as [`Accepted::Normal`] or
//!    [`Accepted::Discontinuity`]: the escape hatch firing is the machine-swap
//!    case, and a consumer that re-baselines needs to know.
//! 3. It bumps [`PUBLISHED`] itself, in its accepted branch, so no call site
//!    has to remember to signal.
//!
//! The watch carries `{generation, accepted}` rather than a bare notification,
//! so a consumer that wakes late can tell "the publish I was told about" from
//! "three newer ones landed while I was busy", which is what makes folding a
//! publish into an aggregate idempotent by construction.

use core::cell::RefCell;

use coffee_core::record::CARE_KINDS;
use coffee_core::snapshot::Candidate;
use critical_section::Mutex;
use defmt::{info, warn};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::watch::{Receiver, Watch};
use embassy_time::Instant;
use portable_atomic::{AtomicU32, Ordering};

use crate::clock::uptime;

pub use coffee_core::snapshot::{Accepted, MAX_COUNTERS, MachineId, Rejected, Snapshot, Trigger};

static SNAPSHOT: Mutex<RefCell<Snapshot>> = Mutex::new(RefCell::new(Snapshot::new()));

/// Tracked receiver slots on [`PUBLISHED`]: one for the history task, one for
/// the display task, one spare.
const PUBLISHED_SLOTS: usize = 3;

/// Every accepted publish, in order.
///
/// A [`Watch`] rather than a `Signal` because the payload matters: see the
/// module docs on the generation counter.
static PUBLISHED: Watch<CriticalSectionRawMutex, Published, PUBLISHED_SLOTS> = Watch::new();

/// Accepted publishes since boot. Bumped inside [`publish`]'s accepted branch
/// and nowhere else, so it counts exactly the events [`PUBLISHED`] carries.
///
/// `Relaxed` throughout: there is one writer (the BLE loop, or the `sim`
/// publisher when no machine is in range), and readers only ever compare it
/// with a value that came out of the same watch.
static GENERATION: AtomicU32 = AtomicU32::new(0);

/// What [`PUBLISHED`] carries.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub struct Published {
    /// Accepted publishes since boot, this one included. Monotonic.
    pub generation: u32,
    /// Whether the new counters are comparable with the previous ones.
    pub accepted: Accepted,
}

/// Subscribes to accepted publishes. `None` once [`PUBLISHED_SLOTS`] receivers
/// exist.
pub fn published() -> Option<Receiver<'static, CriticalSectionRawMutex, Published, PUBLISHED_SLOTS>>
{
    PUBLISHED.receiver()
}

/// Replaces the stored counters with a freshly read set and marks the data as
/// current, unless the new set fails the sanity window; returns whether it was
/// accepted.
///
/// `counters` is expected to be [`jura_protocol::stats::counters`]'s output:
/// block 0 is the machine's total, blocks 1.. are per-product counters. Any
/// counter beyond [`MAX_COUNTERS`] is dropped (with a warning) rather than
/// growing the snapshot.
///
/// A rejected snapshot leaves every published value untouched and counts one
/// `jura_stats_rejected_total{reason="sanity"}`; see
/// [`coffee_core::snapshot::anomaly`] and
/// [`coffee_core::snapshot::MAX_CONSECUTIVE_REJECTS`].
///
/// `machine` only overwrites the stored identity when it is `Some`, so a round
/// that could not read it keeps whatever an earlier round learned.
///
/// This does not touch the round counters; call [`record_round`] for those.
///
/// Returns `None` if the candidate was turned away, otherwise how it relates to
/// the previous counters — and, in that case, signals [`PUBLISHED`] before
/// returning. See the module docs.
#[must_use = "a rejected snapshot must not be counted as a successful refresh"]
pub fn publish<I>(counters: I, machine: Option<MachineId>, at: Instant) -> Option<Accepted>
where
    I: Iterator<Item = (u8, u32)>,
{
    // Built outside the critical section: the iterator is the caller's parser
    // running over a 192-byte blob, which has no business holding interrupts.
    let candidate = Candidate::from_counters(counters);
    if candidate.dropped > 0 {
        warn!(
            "metrics: dropped {=u32} counters, snapshot holds at most {}",
            candidate.dropped, MAX_COUNTERS
        );
    }

    let verdict = critical_section::with(|cs| {
        SNAPSHOT
            .borrow_ref_mut(cs)
            .publish(candidate, machine, uptime(at))
    });

    if let Some(a) = verdict.anomaly {
        if verdict.accepted {
            warn!(
                "metrics: counter 0x{=u8:02x} {} ({=u32} -> {=u32}) for the {}th time, taking it \
                 (machine reset or swapped?)",
                a.code,
                a.what,
                a.prev,
                a.now,
                coffee_core::snapshot::MAX_CONSECUTIVE_REJECTS + 1
            );
        } else {
            warn!(
                "metrics: counter 0x{=u8:02x} {} ({=u32} -> {=u32}), keeping the previous \
                 snapshot",
                a.code, a.what, a.prev, a.now
            );
        }
    }

    let accepted = verdict.outcome()?;
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    PUBLISHED.sender().send(Published {
        generation,
        accepted,
    });
    Some(accepted)
}

/// Stores freshly read maintenance counters, read at `at`.
///
/// Separate from [`publish`] so a round whose maintenance query fails still
/// delivers its product counters (and vice versa keeps the last good care
/// values).
pub fn publish_care(values: [u16; CARE_KINDS], at: Instant) {
    critical_section::with(|cs| {
        SNAPSHOT.borrow_ref_mut(cs).record_care(values, uptime(at));
    });
}

/// Stores freshly read service-interval percentages, and logs them when they
/// moved. Returns the serial and total counter of the machine they are about,
/// once both have been read.
pub fn publish_wear(wear: jura_protocol::stats::Wear) -> Option<(u16, u32)> {
    let (change, machine, total) = critical_section::with(|cs| {
        let mut snapshot = SNAPSHOT.borrow_ref_mut(cs);
        let change = snapshot.record_wear(wear);
        (change, snapshot.machine.map(|m| m.serial), snapshot.total)
    });
    if let Some(change) = change {
        info!(
            "[wear] {:?} -> {:?} at total {:?}",
            change.previous, change.wear, change.total
        );
    }
    machine.zip(total)
}

/// Counts one statistics read thrown away before it reached the snapshot.
pub fn record_rejected(reason: Rejected) {
    critical_section::with(|cs| SNAPSHOT.borrow_ref_mut(cs).record_rejected(reason));
}

/// Counts one statistics refresh as it starts, by what scheduled it.
///
/// Not an outcome: pair it with
/// `jura_ble_rounds_total{result=..}` (or `jura_stats_rejected_total`) to see
/// how the event-triggered refreshes fare against the background ones.
pub fn record_refresh(trigger: Trigger) {
    critical_section::with(|cs| SNAPSHOT.borrow_ref_mut(cs).record_refresh(trigger));
}

/// Stores a freshly read alert bitmask (see
/// [`jura_protocol::status::alert_mask`]).
///
/// Separate from [`publish`] / [`publish_care`] for the same reason: the status
/// read is its own GATT round trip, so a failure there must not blank the
/// counters, and a stats failure must not blank the alerts.
pub fn publish_alerts(mask: u64) {
    critical_section::with(|cs| {
        SNAPSHOT.borrow_ref_mut(cs).alerts = Some(mask);
    });
}

/// Counts one statistics refresh as succeeded or failed.
///
/// The BLE session is long-lived and refreshes the counters periodically, so
/// this is called once per completed refresh — plus once with `false` whenever
/// an attempt produced no refresh at all (no dongle found, connect or GATT
/// setup failure, or a session that died before its first refresh).
pub fn record_round(ok: bool) {
    critical_section::with(|cs| SNAPSHOT.borrow_ref_mut(cs).record_round(ok));
}

/// Records whether the BLE session to the dongle is currently established.
///
/// Going from connected to disconnected also counts one ended session, so
/// `jura_ble_disconnects_total` measures link stability on its own: a session
/// that held for an hour and then dropped counts one disconnect and no failed
/// refresh.
pub fn set_connected(connected: bool) {
    critical_section::with(|cs| SNAPSHOT.borrow_ref_mut(cs).set_connected(connected));
}

/// Returns a copy of the current snapshot.
pub fn snapshot() -> Snapshot {
    critical_section::with(|cs| SNAPSHOT.borrow_ref(cs).clone())
}
