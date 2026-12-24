//! The brew-history task: a thin I/O shell around
//! [`coffee_core::history::History`].
//!
//! Everything with a decision in it — which bucket a delta lands in, when a gap
//! is a gap, what an epoch break does to the ticker — lives in the core crate,
//! where it is host-tested. What lives here is what cannot leave the target:
//! the two statics, the timer, and the rule for when to wake up. Decisions
//! belong in [`coffee_core`], not in the task body.
//!
//! # Three statics, two kinds of lock
//!
//! - [`SUMMARY`] is ~200 bytes behind a `critical_section::Mutex`, because
//!   [`crate::metrics::render`] is a plain `fn` called from the HTTP handler
//!   and can only get data out from behind one of those. Cloning 200 bytes with
//!   interrupts masked is the same order as the snapshot clone next to it.
//! - [`DETAIL`] is ~18 KiB behind an async mutex, held across `await`s like
//!   [`crate::http`]'s body buffer, because copying 18 KiB with interrupts
//!   masked is too long.
//!
//! - [`ANCHORS`] is a copy of the ~130 bytes of [`DETAIL`] that date a record,
//!   behind a `critical_section::Mutex`, so that the pusher dates what it sends
//!   without waiting for [`DETAIL`]. It is written under [`DETAIL`]'s lock, by
//!   the two places that register an anchor: [`replay`] and [`anchor`].
//!
//! All are `static`s rather than locals, so none lands in the task's future
//! (task-pool `.bss` that nothing lints); [`coffee_core::history::History::new`]
//! is `const` for this.
//!
//! [`DETAIL`] holds the state machine itself rather than a second copy of its
//! aggregate: the task mutates it under the lock and the display reads
//! [`History::detail`] under the same lock, so there is one copy.
//!
//! # Scheduling, in UTC only
//!
//! The task wakes on five things: a completed brew, an accepted publish, an
//! hour tick, a clock step, and a graceful reboot asking for its record
//! ([`flush_shutdown`], the only one of the five that is a request and gets an
//! answer). The tick is always a UTC hour mark; local time only classifies a
//! tick that already happened, so DST cannot make a tick fire twice or be
//! skipped. Before the first sync the grid is uptime hours instead; the clock
//! arriving is its own wakeup so the first synced tick re-aligns to the UTC
//! grid immediately rather than up to an hour late.
//!
//! The brew wakeup is the only one of the five that is not a level being
//! re-read: it is a [`coffee_core::event::BrewEvent`] off [`crate::brew`]'s
//! queue, one per brew the session watched from its first grind to the terminal
//! payload, so a cup is credited at the second it happened rather than at the
//! next counter read. The queue drops its oldest event rather than blocking the
//! session that fills it, so this arm may miss brews; the next publish
//! reconciles the counters against what it was told and synthesises the
//! difference.
//!
//! A care programme's end is not a wakeup: it writes nothing and only matters to
//! the publish whose maintenance counters report it, so the publish arm takes
//! the ends [`crate::care::take_ends`] latched before folding the publish in.
//!
//! # Reading, once, before anything else
//!
//! [`replay`] is called from `main`, not from this task, between
//! [`crate::storage::init`] and the radios coming up:
//!
//! - Replay needs no clock and no network: every record carries its own time.
//! - Doing it before Wi-Fi and BLE exist means its interrupt-off read windows
//!   cannot stall a radio that is not there yet.
//! - Its result is the clock's floor. The newest record in flash is a hard
//!   monotonic lower bound on "now", and [`crate::clock::init`] — which restores
//!   the RTC anchor — has to be able to check a candidate against it, so the
//!   floor must be set before that runs.
//!
//! It is `await`ed rather than spawned: everything after it in `main` depends
//! on it having finished.
//!
//! # Writing
//!
//! [`History::on_brew`], [`History::on_publish`], [`History::on_boundary`] and
//! [`History::on_clock_sync`] return the records that should be written, and
//! [`write`] pushes them into [`crate::storage`]'s rings and hands each to
//! [`crate::push::note_written`], which wakes the pusher for an event record.
//! The boot replay feeds every record to [`crate::push::note_replayed`] too,
//! for the machine serials the Baseline ring carries.
//!
//! [`History::on_shutdown`] is the fifth. It is requested by the graceful-reboot
//! path ([`flush_shutdown`], reached from [`crate::ota::rebooter`]), and it
//! changes nothing in the aggregate: it writes a timestamp for the next boot to
//! be continuous against.
//!
//! Flash is optional to this task. If [`crate::storage::init`] found no usable
//! partition, or if the rings later fault, the records are dropped and the RAM
//! aggregates, `/metrics` and the BLE bridge keep working.

use core::cell::RefCell;

use coffee_core::anchors::BootAnchors;
use coffee_core::clock::ClockAnchor;
use coffee_core::history::{Batch, History, Now, Summary};
use coffee_core::time::next_utc_hour_boundary;
use critical_section::Mutex as CsMutex;
use defmt::{debug, info, warn};
use embassy_futures::select::{Either, Either5, select, select5};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_sync::pubsub::WaitResult;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer};

use crate::clock::{self, now_uptime, uptime};
use crate::metrics;
use crate::storage::{self, Health, Rings};
use crate::{brew, care};

/// Seconds in an hour, as an `embassy_time` duration.
const HOUR: Duration = Duration::from_secs(3600);

/// The small view, for `/metrics` and the display.
///
/// `None` until the task has folded in its first event, so the exposition can
/// leave out a window it cannot vouch for rather than report zero.
static SUMMARY: CsMutex<RefCell<Option<Summary>>> = CsMutex::new(RefCell::new(None));

/// The state machine and its ~18 KiB aggregate (see the module docs).
static DETAIL: Mutex<CriticalSectionRawMutex, History> = Mutex::new(History::new());

/// The boot anchors [`DETAIL`] knows (see the module docs).
static ANCHORS: CsMutex<RefCell<BootAnchors>> = CsMutex::new(RefCell::new(BootAnchors::new()));

/// Raised by [`flush_shutdown`], served by [`run`]'s fifth arm: "this boot is
/// ending on purpose, write the record that says when".
///
/// A [`Signal`] rather than a channel: it carries no payload, and two racing
/// reboot requests must ask for one record, not queue two.
static SHUTDOWN: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// The other half of [`SHUTDOWN`]: "written (or there was nothing to write)".
///
/// Lets [`flush_shutdown`] wait, so the reset that follows it does not land
/// between the batch being built and the sector being programmed.
static FLUSHED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Longest [`flush_shutdown`] will hold a reboot up for its record.
///
/// One sector write is an erase plus a program with interrupts masked, tens of
/// milliseconds, and the only thing between the ask and the write is [`run`]
/// coming round its select; 500 ms is an order of magnitude of headroom. The
/// budget bounds the cases where nobody is listening (the task returned early
/// for want of a publish receiver) or the task is busy elsewhere (a boundary
/// batch already being written), so neither turns a reboot into a hang.
const FLUSH_BUDGET: Duration = Duration::from_millis(500);

/// A copy of the current summary, or `None` before the first one.
///
/// Cheap enough to call from a plain `fn`: one critical section around a
/// ~200-byte copy.
pub fn summary() -> Option<Summary> {
    critical_section::with(|cs| *SUMMARY.borrow_ref(cs))
}

/// A copy of the boot anchors, which date any record in the rings.
///
/// It changes when [`replay`] runs and on the first clock sync. Take it between
/// two awaits: held across one, its ~130 bytes land in the caller's future.
pub fn anchors() -> BootAnchors {
    critical_section::with(|cs| *ANCHORS.borrow_ref(cs))
}

/// Puts `history`'s boot anchors where [`anchors`] can reach them.
fn publish_anchors(history: &History) {
    critical_section::with(|cs| *ANCHORS.borrow_ref_mut(cs) = *history.anchors());
}

/// Rebuilds the aggregates from the rings, and hands the clock its floor.
///
/// Call once from `main`, after [`crate::storage::init`] and before
/// [`crate::clock::init`] and the radios; see the module docs. Cheap and silent
/// on a fresh or empty partition: an unwritten ring iterates to zero items.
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
        .replay(|ring, view| {
            history.replay_record(ring, view);
            crate::push::note_replayed(ring, view);
        })
        .await;
    let floor = history.newest_record_unix_minute();
    publish_anchors(&history);
    drop(history);

    info!(
        "history: replayed {=u32} records ({=u32} unreadable) in {=u32} ms",
        replayed.items, replayed.corrupt, replayed.millis
    );

    // The rings are a monotonic lower bound on "now", available before the
    // network. A sync answer earlier than this is refused (see
    // `clock::set_floor`).
    if let Some(minute) = floor {
        clock::set_floor(minute);
    }
}

/// Runs `f` against the full aggregate.
///
/// `async` because the lock is: the display task and the HTML dashboard read
/// through this, and 18 KiB is too much to copy inside a critical section.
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
/// Synced: the next UTC hour mark, translated back through the anchor, so the
/// grid is the calendar's, not the boot's, across clock steps too. Unsynced:
/// the next whole hour of uptime, which is the same code path downstream, only
/// stamped differently.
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
/// [`crate::storage::init`] handed back; `None` means there is no usable
/// history partition, and the task keeps RAM aggregates only.
///
/// It picks up the aggregate [`replay`] left behind rather than starting from
/// empty; the two share [`DETAIL`], so the ordering is the handover.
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
    // machine's counters, which dates a cup to its refresh interval rather than
    // its second and loses its volume, but loses no cups.
    let mut brews = brew::events();
    if brews.is_none() {
        defmt::error!(
            "history: no brew-event slot left, live brews will only be reconciled from counters"
        );
    }

    {
        let mut history = DETAIL.lock().await;
        // Truncated, like the record prefix's field: the boot id only has to
        // distinguish the boots whose uptime stamps are still waiting for an
        // anchor.
        history.set_boot_id(metrics::boot_count() as u16);
        // Settles whatever [`replay`] could not date, and, if no baseline record
        // on flash carried counters, seeds the diff baseline from whatever the
        // BLE loop already published. Never from
        // zero: a zero baseline turns the first publish of the session into one
        // fabricated event per product, each the size of the machine's lifetime
        // counter.
        history.finish_replay(now(), &metrics::snapshot());
    }
    republish().await;

    match rings {
        Some(_) => info!("history: aggregating, writing records to flash"),
        None => info!("history: aggregating, no usable rings (nothing will be written)"),
    }

    // A clock restored from RTC memory is already set by the time this task
    // starts, so the anchor cannot wait for a step to be signalled.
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

        // Whether this pass owes [`flush_shutdown`] an answer. Set by the fifth
        // arm and acted on below, after the write it acknowledges.
        let mut shutting_down = false;
        // Every arm hands its records back and one `write` follows the match:
        // each call site of the async `write` is its own ~630-byte slot in this
        // task's generator (a [`Batch`] plus its push), and `.bss` on this chip
        // comes straight off the CPU0 stack (`build.rs`'s floor, and the table
        // above `bsp::init`'s `heap_allocator!` calls). The arms that write
        // nothing diverge.
        let batch = match select5(
            published.changed(),
            Timer::at(deadline),
            step,
            brewed,
            SHUTDOWN.wait(),
        )
        .await
        {
            Either5::First(published) => {
                let snapshot = metrics::snapshot();
                let mut history = DETAIL.lock().await;
                let now = now();
                for (kind, at) in care::take_ends() {
                    if let Some(at) = at {
                        history.on_care_done(now, kind, at);
                    }
                }
                let mut interrupted = brew::interrupted();
                let batch =
                    history.on_publish(now, &snapshot, published.accepted, &mut interrupted);
                if interrupted.is_none() {
                    brew::forget_interrupted();
                }
                drop(history);
                debug!(
                    "history: publish #{=u32} ({}), {=usize} records to write",
                    published.generation,
                    published.accepted,
                    batch.len()
                );
                batch
            }
            Either5::Second(()) => {
                let snapshot = metrics::snapshot();
                let mut history = DETAIL.lock().await;
                let batch = history.on_boundary(now(), &snapshot);
                drop(history);
                debug!("history: hour tick, {=usize} records to write", batch.len());
                batch
            }
            // A clock step re-arms the timer and nothing else: the aggregates
            // are keyed on the stamps the next event carries, and nothing
            // already folded in moves. The first sync additionally owes the
            // rings the two records that only it can write.
            Either5::Third(_) => {
                debug!("history: clock stepped, re-aligning to the UTC hour grid");
                anchor(rings, &mut anchored).await;
                continue;
            }
            // A brew the session watched from its first grind to the terminal
            // payload, credited at its own instant. `on_brew` itself keeps the
            // counters' later report of this cup from counting it twice.
            Either5::Fourth(WaitResult::Message(event)) => {
                let mut history = DETAIL.lock().await;
                let batch = history.on_brew(now(), &event);
                drop(history);
                debug!(
                    "history: brew event (product 0x{=u8:02x}, {}), {=usize} records to write",
                    event.code,
                    event.source,
                    batch.len()
                );
                batch
            }
            // More brews arrived than the queue could hold while this task was
            // busy. The next publish's reconciliation finds them in the counter
            // delta and synthesises them, dated to a refresh interval and
            // without their volume.
            Either5::Fourth(WaitResult::Lagged(missed)) => {
                warn!(
                    "history: dropped {=u64} brew event(s), the counters will reconcile them",
                    missed
                );
                continue;
            }
            // This boot is ending on purpose (an update, a commanded restart),
            // and [`crate::ota::rebooter`] is holding the reset until this arm
            // answers. One prefix-only baseline record, stamped now, for the
            // next boot's replay: a hole of seconds between it and the first
            // publish after the restart is inside the observation window, so the
            // hour the reboot happened in stays observed instead of being
            // hatched (see `History::on_shutdown` and `restored_coverage`).
            //
            // `on_shutdown` takes `&self`, so a second call cannot damage an
            // aggregate. An empty batch is the no-clock case (no datable record
            // to write), and `FLUSHED` is raised either way: the caller waits
            // for "settled", not "wrote".
            Either5::Fifth(()) => {
                let snapshot = metrics::snapshot();
                let batch = DETAIL.lock().await.on_shutdown(now(), &snapshot);
                info!(
                    "history: graceful shutdown, {=usize} record(s) to write",
                    batch.len()
                );
                shutting_down = true;
                batch
            }
        };

        write(rings, &batch).await;
        // The reboot is waiting on the line above, so signal before the
        // republish.
        if shutting_down {
            FLUSHED.signal(());
        }
        republish().await;
    }
}

/// Writes the two records the first clock sync of a boot owes the rings, once.
///
/// An `ANCHOR` record, which lets the next boot's replay date everything this
/// one wrote before the clock arrived, and a `BOOT` baseline, rate-limited to
/// one an hour across reboots, measured from the newest boot record [`replay`]
/// found in the ring.
///
/// `done` is the once-per-boot latch. It is set even when there are no rings to
/// write to: [`History::on_clock_sync`] advances the rate limit and registers
/// the anchor internally, and calling it twice would do both twice.
async fn anchor(rings: Option<Rings>, done: &mut bool) {
    if *done || !clock::is_synced() {
        return;
    }
    let mut history = DETAIL.lock().await;
    // The snapshot is a temporary because a binding would live until the end of
    // this function, and put its ~650 bytes in the task's future.
    //
    // The reset reason rides along on the boot record; it is the one field
    // whose type cannot leave the firmware (see `metrics::reset_reason_code`).
    let batch = history.on_clock_sync(now(), &metrics::snapshot(), metrics::reset_reason_code());
    publish_anchors(&history);
    drop(history);

    info!(
        "history: clock is set, writing {=usize} record(s) (anchor + boot baseline)",
        batch.len()
    );
    write(rings, &batch).await;
    *done = true;
}

/// Asks for the shutdown record and waits for it, so a graceful reboot leaves a
/// timestamp behind.
///
/// Call it from a reboot path immediately before the reset; see
/// [`crate::ota::rebooter`], the one choke point every requested reset goes
/// through. What gets written is one small baseline-ring record
/// ([`History::on_shutdown`]: the prefix and nothing else, stamped now) for the
/// next boot: [`replay`] raises the newest-record bound to this instant, so the
/// first publish after the restart measures a hole of seconds instead of up to
/// an hour, and the hour the reboot happened in stays observed instead of being
/// hatched.
///
/// # Why this asks rather than writes
///
/// Awaiting [`write`] here would put a [`Batch`] and its push (~2 KiB) into
/// [`crate::ota::rebooter`]'s future, and `.bss` on this chip comes off the
/// CPU0 stack byte for byte (see `build.rs`'s floor). It also keeps every
/// stored record written by the history task, under the [`DETAIL`] lock it
/// mutates under.
///
/// The wait is bounded by [`FLUSH_BUDGET`] and the failure is a log line: if the
/// task is mid-write, or never started (no publish receiver, see [`run`]), a
/// requested reboot still happens on time. Losing this record costs the next
/// boot an hour of coverage.
///
/// Safe to call more than once, and safe to be cancelled by the reset it is
/// racing: [`History::on_shutdown`] takes `&self` and mutates nothing, so a
/// second record is a duplicate that replay's duplicate window folds away.
pub async fn flush_shutdown() {
    // Cleared before asking, not after waiting: a previous call that timed out
    // may have completed a moment later and left this set, and inheriting that
    // would make this one return before its own record was written.
    FLUSHED.reset();
    SHUTDOWN.signal(());
    match select(FLUSHED.wait(), Timer::after(FLUSH_BUDGET)).await {
        Either::First(()) => {}
        Either::Second(()) => warn!(
            "history: no shutdown record within {=u64} ms, rebooting without one",
            FLUSH_BUDGET.as_millis()
        ),
    }
}

/// Pushes a batch's records into their rings, if there are rings to push to.
///
/// Silent and infallible from the caller's point of view. Every outcome is
/// already counted (`jura_stats_pushes_total`, `jura_stats_push_errors_total`,
/// `jura_history_health`), and a record that does not reach flash costs
/// resolution after the next reboot, not correctness now. Both
/// [`Health::Disabled`] (there was never a ring) and [`Health::Faulted`] (there
/// was one and it broke) mean history stops touching flash and keeps serving
/// RAM aggregates.
///
/// The batch is written record by record rather than all-or-nothing. Records are
/// independent (each carries an absolute total), so a ring that refuses one
/// must not stop the other two from getting theirs.
async fn write(rings: Option<Rings>, batch: &Batch) {
    let Some(rings) = rings else { return };
    if storage::health() != Health::Ok {
        return;
    }
    for (_, record) in batch.records() {
        // The error is already logged and counted inside `push_record`; there
        // is nothing useful to do with it here.
        let _ = rings.push_record(&record).await;
        crate::push::note_written(&record);
    }
}

/// Rebuilds the small view and puts it where `render` can reach it.
async fn republish() {
    let snapshot = metrics::snapshot();
    let summary = DETAIL.lock().await.summary(now(), &snapshot);
    critical_section::with(|cs| SUMMARY.borrow_ref_mut(cs).replace(summary));
}
