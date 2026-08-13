//! The brew-history task: a thin I/O shell around
//! [`coffee_core::history::History`].
//!
//! Everything with a decision in it — which bucket a delta lands in, when a gap
//! is a gap, what an epoch break does to the ticker — lives in the core crate,
//! where it is host-tested. What lives here is what cannot leave the target:
//! the two statics, the timer, and the rule for when to wake up. The task body
//! is deliberately boring; if it ever stops being boring, the logic has leaked
//! out of [`coffee_core`].
//!
//! # Two statics, two locks, for one reason
//!
//! docs/archive/STATS.md's ownership table splits the read API in two, and the split is not
//! cosmetic:
//!
//! - [`SUMMARY`] is ~200 bytes behind a `critical_section::Mutex`, because
//!   [`crate::metrics::render`] is a plain `fn` called from the HTTP handler
//!   and can only get data out from behind one of those. Cloning 200 bytes with
//!   interrupts masked is the same order as the snapshot clone next to it.
//! - [`DETAIL`] is ~17 KiB behind an *async* mutex, held across `await`s
//!   exactly like [`crate::http`]'s body buffer, because memcpying 17 KiB with
//!   interrupts masked is not.
//!
//! Both are `static`s rather than locals, so neither lands in the task's future
//! (task-pool `.bss` that nothing lints). docs/archive/STATS.md asks for a `StaticCell`;
//! a const-initialised `static` gets the same result more simply, which is why
//! [`coffee_core::history::History::new`] is `const`.
//!
//! [`DETAIL`] holds the state machine itself rather than a second copy of its
//! aggregate: the task mutates it under the lock and the display reads
//! [`History::detail`] under the same lock, which halves the RAM and removes
//! the question of which copy is current.
//!
//! # Scheduling, in UTC only
//!
//! The task wakes on four things: a completed brew, an accepted publish, an
//! hour tick, and a clock step. The tick is always a **UTC** hour mark — local
//! time only ever *classifies* a tick that already happened, which is what
//! kills the DST double-fire/skip bug class (docs/archive/STATS.md, "Schedule
//! in UTC, always"). Before the first sync the grid is uptime hours instead;
//! the clock arriving is its own wakeup precisely so the first synced tick
//! re-aligns to the UTC grid immediately rather than up to an hour late.
//!
//! The brew wakeup is the only one of the four that is not a level being
//! re-read: it is a [`coffee_core::event::BrewEvent`] off [`crate::brew`]'s
//! queue, one per brew the session watched from its first grind to the terminal
//! payload, and it is here so that a cup is credited at the second it happened
//! rather than at whichever counter read would have noticed it minutes later.
//! The queue drops its oldest event rather than blocking the session that fills
//! it, so this arm is *allowed* to miss things — and misses nothing in the end,
//! because the next publish reconciles the counters against what it was told
//! and synthesises the difference.
//!
//! # Reading, once, before anything else
//!
//! [`replay`] is called from `main` — **not** from this task — between
//! [`crate::storage::init`] and the radios coming up. Three reasons, all
//! docs/archive/STATS.md's:
//!
//! - Replay needs no clock and no network: every record carries its own time.
//! - Doing it before Wi-Fi and BLE exist means its interrupt-off read windows
//!   cannot stall a radio that is not there yet.
//! - Its result is the clock's floor. The newest record in flash is a hard
//!   monotonic lower bound on "now", and [`crate::clock::init`] — which restores
//!   the RTC anchor — has to be able to check a candidate against it, so the
//!   floor must be set before that runs.
//!
//! It is `await`ed rather than spawned for the same reason: everything after it
//! in `main` depends on it having finished.
//!
//! # Writing
//!
//! [`History::on_brew`], [`History::on_publish`], [`History::on_boundary`] and
//! [`History::on_clock_sync`] return the records that should be written, and
//! [`write`] pushes them into [`crate::storage`]'s rings.
//!
//! Flash is strictly optional to this task. If [`crate::storage::init`] found no
//! usable partition, or if the rings later fault, the records are dropped and
//! everything above them keeps working: the RAM aggregates, `/metrics` and the
//! BLE bridge are never casualties of a bad ring (docs/archive/STATS.md, "Failure model").

use core::cell::RefCell;

use coffee_core::clock::ClockAnchor;
use coffee_core::history::{Batch, History, Now, Summary};
use coffee_core::time::next_utc_hour_boundary;
use critical_section::Mutex as CsMutex;
use defmt::{debug, info, warn};
use embassy_futures::select::{Either4, select4};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_sync::pubsub::WaitResult;
use embassy_time::{Duration, Instant, Timer};

use crate::brew;
use crate::clock::{self, now_uptime, uptime};
use crate::metrics;
use crate::storage::{self, Health, Rings};

/// Seconds in an hour, as an `embassy_time` duration.
const HOUR: Duration = Duration::from_secs(3600);

/// The small view, for `/metrics` and (later) the e-paper's text lines.
///
/// `None` until the task has folded in its first event, so the exposition can
/// keep its promise that a window it cannot vouch for is absent rather than
/// zero.
static SUMMARY: CsMutex<RefCell<Option<Summary>>> = CsMutex::new(RefCell::new(None));

/// The state machine and its ~17 KiB aggregate (see the module docs).
static DETAIL: Mutex<CriticalSectionRawMutex, History> = Mutex::new(History::new());

/// A copy of the current summary, or `None` before the first one.
///
/// Cheap enough to call from a plain `fn`: one critical section around a
/// ~200-byte copy.
pub fn summary() -> Option<Summary> {
    critical_section::with(|cs| *SUMMARY.borrow_ref(cs))
}

/// Rebuilds the aggregates from the rings, and hands the clock its floor.
///
/// Call once from `main`, after [`crate::storage::init`] and before
/// [`crate::clock::init`] and the radios — see the module docs for why each of
/// those matters. Cheap and silent on a fresh or empty partition: an unwritten
/// ring iterates to zero items, which is not an error and not worth a log line
/// of its own.
///
/// `rings` is [`crate::storage::init`]'s handle; `None` means this build has no
/// usable history partition, and then there is nothing to replay and no floor to
/// set.
pub async fn replay(rings: Option<Rings>) {
    let Some(rings) = rings else { return };
    if storage::health() != Health::Ok {
        return;
    }

    let mut history = DETAIL.lock().await;
    let replayed = rings
        .replay(|ring, view| history.replay_record(ring, view))
        .await;
    let floor = history.newest_record_unix_minute();
    drop(history);

    info!(
        "history: replayed {=u32} records ({=u32} unreadable) in {=u32} ms",
        replayed.items, replayed.corrupt, replayed.millis
    );

    // The rings are a monotonic lower bound on "now", and — unlike the network
    // — they are available here. A sync answer that lands before this is
    // refused (see `clock::set_floor`).
    if let Some(minute) = floor {
        clock::set_floor(minute);
    }
}

/// Runs `f` against the full aggregate.
///
/// `async` because the lock is: this is the seam the display task and the HTML
/// dashboard read through, and neither may take 17 KiB out from under a
/// critical section.
pub async fn with_detail<R>(f: impl FnOnce(&History) -> R) -> R {
    f(&*DETAIL.lock().await)
}

/// "Now", in whichever clock the device currently has.
fn now() -> Now {
    let uptime = now_uptime();
    match clock::now_unix() {
        Some(unix) => Now::synced(unix, uptime),
        None => Now::unsynced(uptime),
    }
}

/// When the next hour tick is due, as a monotonic instant.
///
/// Synced: the next UTC hour mark, translated back through the anchor — so the
/// grid is the calendar's, not the boot's, and it stays the calendar's across a
/// clock step. Unsynced: the next whole hour of uptime, which is the same code
/// path downstream, only stamped differently.
fn next_tick(anchor: Option<ClockAnchor>) -> Instant {
    let fallback = Instant::now() + HOUR;
    let Some(anchor) = anchor else {
        let secs = Instant::now().as_secs();
        return Instant::from_secs((secs / 3600 + 1) * 3600);
    };
    let Some(unix) = anchor.unix_at(uptime(Instant::now())) else {
        return fallback;
    };
    anchor
        .uptime_at(next_utc_hour_boundary(unix))
        .map_or(fallback, |at| Instant::from_millis(at.as_millis()))
}

/// Keeps the RAM aggregates current and the flash rings fed.
///
/// Spawn once, after [`replay`] and [`crate::clock::init`]; it needs neither the
/// network nor the radios and waits for nothing. `rings` is whatever
/// [`crate::storage::init`] handed back — `None` means this build has no usable
/// history partition, and the task then does exactly what it did before the
/// rings existed.
///
/// It picks up the aggregate [`replay`] left behind rather than starting from
/// empty; the two share [`DETAIL`], so the ordering is the whole handover.
#[embassy_executor::task]
pub async fn run(rings: Option<Rings>) {
    let mut published = match metrics::published() {
        Some(receiver) => receiver,
        None => {
            // Only reachable if more consumers subscribed than `metrics`
            // budgeted for. Without the watch this task cannot do its job, so
            // say so rather than spinning on a timer.
            defmt::error!("history: no publish receiver left, aggregates disabled");
            return;
        }
    };
    let mut clock_steps = clock::receiver();
    // Brews watched happening. Unlike the publish watch above, a missing
    // subscription is not fatal: the aggregates fall back to reconciling the
    // machine's counters, which is a loss of resolution (a cup dated to its
    // refresh interval rather than to its second, and no volume) and not a loss
    // of cups. So it is said out loud and the task carries on with three arms.
    let mut brews = brew::events();
    if brews.is_none() {
        defmt::error!(
            "history: no brew-event slot left, live brews will only be reconciled from counters"
        );
    }

    {
        let mut history = DETAIL.lock().await;
        // Truncated, exactly like the record prefix's field: the boot id only
        // has to distinguish the boots whose uptime stamps are still waiting
        // for an anchor.
        history.set_boot_id(metrics::boot_count() as u16);
        // Settles whatever [`replay`] could not date, and seeds the diff
        // baseline from whatever the BLE loop already published. **Never from
        // zero**: a zero baseline turns the first publish of the session into
        // one fabricated event per product, each the size of the machine's
        // lifetime counter.
        history.finish_replay(now(), &metrics::snapshot());
    }
    republish().await;

    match rings {
        Some(_) => info!("history: aggregating, writing records to flash"),
        None => info!("history: aggregating, no usable rings (nothing will be written)"),
    }

    // A clock restored from RTC memory is already set by the time this task
    // starts, so the anchor cannot wait for a *step* to be signalled.
    let mut anchored = false;
    anchor(rings, &mut anchored).await;

    loop {
        let deadline = next_tick(clock::anchor());
        let step = async {
            match clock_steps.as_mut() {
                Some(receiver) => receiver.changed().await,
                // No receiver slot left: fall back to noticing the clock at the
                // next tick instead of never.
                None => core::future::pending().await,
            }
        };
        let brewed = async {
            match brews.as_mut() {
                Some(subscriber) => subscriber.next_message().await,
                // No subscriber slot left: the counters are the only witness
                // this boot, which the error above already said.
                None => core::future::pending().await,
            }
        };

        match select4(published.changed(), Timer::at(deadline), step, brewed).await {
            Either4::First(published) => {
                let snapshot = metrics::snapshot();
                let mut history = DETAIL.lock().await;
                let batch = history.on_publish(now(), &snapshot, published.accepted);
                drop(history);
                debug!(
                    "history: publish #{=u32} ({}), {=usize} records to write",
                    published.generation,
                    published.accepted,
                    batch.len()
                );
                write(rings, &batch).await;
            }
            Either4::Second(()) => {
                let snapshot = metrics::snapshot();
                let mut history = DETAIL.lock().await;
                let batch = history.on_boundary(now(), &snapshot);
                drop(history);
                debug!("history: hour tick, {=usize} records to write", batch.len());
                write(rings, &batch).await;
            }
            // A clock step re-arms the timer and nothing else: the aggregates
            // are keyed on the stamps the *next* event carries, and nothing
            // already folded in moves. The **first** sync additionally owes the
            // rings the two records that only it can write.
            Either4::Third(_) => {
                debug!("history: clock stepped, re-aligning to the UTC hour grid");
                anchor(rings, &mut anchored).await;
                continue;
            }
            // A brew the session watched from its first grind to the terminal
            // payload, credited at its own instant. `on_brew` carries the
            // reconciliation obligation itself, so nothing here has to remember
            // that the counters are about to report this cup too.
            Either4::Fourth(WaitResult::Message(event)) => {
                let mut history = DETAIL.lock().await;
                let batch = history.on_brew(now(), &event);
                drop(history);
                debug!(
                    "history: brew event (product 0x{=u8:02x}, {}), {=usize} records to write",
                    event.code,
                    event.source,
                    batch.len()
                );
                write(rings, &batch).await;
            }
            // More brews arrived than the queue could hold while this task was
            // busy. Self-healing rather than lost: the next publish's
            // reconciliation finds every cup this arm never saw in the counter
            // delta and synthesises it, so the cost is the resolution of those
            // `n` — dated to a refresh interval, and without their volume.
            Either4::Fourth(WaitResult::Lagged(missed)) => {
                warn!(
                    "history: dropped {=u64} brew event(s), the counters will reconcile them",
                    missed
                );
                continue;
            }
        }

        republish().await;
    }
}

/// Writes the two records the first clock sync of a boot owes the rings, once.
///
/// docs/archive/STATS.md's step 3: an `ANCHOR` record, which is what lets the *next* boot's
/// replay date everything this one wrote before the clock arrived, and a `BOOT`
/// baseline — rate-limited to one an hour across reboots, measured from the
/// newest boot record [`replay`] found in the ring.
///
/// `done` is the once-per-boot latch. It is set even when there are no rings to
/// write to: [`History::on_clock_sync`] advances the rate limit and registers
/// the anchor internally, and calling it twice would do both twice.
async fn anchor(rings: Option<Rings>, done: &mut bool) {
    if *done || !clock::is_synced() {
        return;
    }
    let snapshot = metrics::snapshot();
    let mut history = DETAIL.lock().await;
    // The reset reason rides along on the boot record; it is the one field
    // whose type cannot leave the firmware (see `metrics::reset_reason_code`).
    let batch = history.on_clock_sync(now(), &snapshot, metrics::reset_reason_code());
    drop(history);

    info!(
        "history: clock is set, writing {=usize} record(s) (anchor + boot baseline)",
        batch.len()
    );
    write(rings, &batch).await;
    *done = true;
}

/// Pushes a batch's records into their rings, if there are rings to push to.
///
/// Deliberately silent and infallible from the caller's point of view. Every
/// outcome is already counted (`jura_stats_pushes_total`,
/// `jura_stats_push_errors_total`, `jura_history_health`) and none of them is
/// worth changing the aggregates over: a record that does not reach flash costs
/// resolution after the *next* reboot, not correctness now. The two skip
/// conditions are the same statement in two shapes —
/// [`Health::Disabled`] is "there was never a ring", [`Health::Faulted`] is
/// "there was one and it broke" — and both mean docs/archive/STATS.md's rule: history stops
/// touching flash and keeps serving RAM aggregates.
///
/// The batch is written record by record rather than all-or-nothing. Records are
/// independent by construction (each carries an absolute total), so a ring that
/// refuses one must not stop the other two from getting theirs.
async fn write(rings: Option<Rings>, batch: &Batch) {
    let Some(rings) = rings else { return };
    if storage::health() != Health::Ok {
        return;
    }
    for (_, record) in batch.records() {
        // The error is already logged and counted inside `push_record`; there
        // is nothing useful to do with it here.
        let _ = rings.push_record(&record).await;
    }
}

/// Rebuilds the small view and puts it where `render` can reach it.
async fn republish() {
    let snapshot = metrics::snapshot();
    let summary = DETAIL.lock().await.summary(now(), &snapshot);
    critical_section::with(|cs| SUMMARY.borrow_ref_mut(cs).replace(summary));
}
