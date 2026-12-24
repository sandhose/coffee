//! The brew-history state machine: RAM aggregates in, records out.
//!
//! [`History`] is pure. It has no clock, no flash and no tasks: the firmware's
//! `history` task awaits a publish or an hour tick, calls one method here, and
//! pushes whatever records come back. Every edge case — outages, reboots, epoch
//! breaks, both DST days, an unset clock, out-of-order replay — is therefore a
//! host test that runs in milliseconds.
//!
//! # The one idea
//!
//! The machine keeps the ground truth (absolute lifetime counters); this module
//! only ever remembers what those counters were at known instants. Every
//! window is a difference of two baselines, which is what makes the whole thing
//! self-healing: a missed hour widens an interval instead of losing brews, and
//! no record can double-count.
//!
//! # Live first, counters to reconcile
//!
//! A brew is *counted* by whichever path sees it first and by only one of them.
//! [`History::on_brew`] credits a brew the session watched happening — an
//! instant good to about a second, with a volume and a strength — and remembers
//! it; [`History::on_publish`] then subtracts what it remembers from the counter
//! delta and credits only the remainder, as approximate, quantity-less
//! *synthetic* events. The counters
//! keep the last word on how many brews there were (they are absolute, so
//! nothing can go missing), and the live path supplies the precision they never
//! had.
//!
//! Maintenance splits the same way: the counters decide how many operations
//! there were, and [`History::on_care_done`] remembers a watched programme end
//! that the next single step of that counter is dated at.
//!
//! # Honesty rules
//!
//! * **Absent is not zero.** A day slot the rolling year has not written this
//!   epoch reads as "no data" ([`Detail::daily`] returns `None`), never as 0.
//! * **A gap is not a quiet hour.** Every heatmap cell carries a bit saying
//!   whether the interval behind it was actually observed. A quiet but
//!   connected hour has the bit clear and a count of 0; an hour nobody watched
//!   has the bit set. Displays must hatch the second, not draw a zero. A
//!   *reboot* is neither of the two, and the rule that settles it is the
//!   tolerance this model already states: a hole no wider than
//!   [`MAX_OBSERVATION_GAP_SECS`] between the newest record on flash and the
//!   first publish of the new boot is continuous coverage
//!   ([`History::restored_coverage`], fed by [`History::on_shutdown`]).
//!   Otherwise every OTA update would hatch an hour the device spent only forty
//!   seconds of restarting.
//! * **Cross-boundary deltas land in the later bucket.** Counters are read
//!   every few minutes, so a delta spans an interval; it is credited to the
//!   bucket containing the *end* of that interval — exclusively, see
//!   [`credit_instant`] — and the whole span is marked as a gap when it was
//!   wider than [`MAX_OBSERVATION_GAP_SECS`].
//! * **Baselines are restored or seeded, never zeroed.** Replay rebuilds the
//!   product counters from the newest baseline that carries them plus the events
//!   recorded after it, and the first publish of a session credits what the
//!   machine counted since ([`History::check_restored`] says when it may). With
//!   nothing to restore, that publish only records where the counters are. A
//!   zero baseline would turn a lifetime counter into one fabricated morning.
//! * **An implausible delta is refused, not clamped.** Past
//!   [`MAX_PLAUSIBLE_BUCKET_BREWS`] the bucket is marked unknown and
//!   [`Summary::epoch_uncertain`] is set — "epoch reset, no reliable count"
//!   rather than a fabricated spike (a machine swapped *back* in is the case
//!   clamping gets wrong). The rule is not
//!   the total's alone: every *single* counter, product or maintenance, is
//!   held to [`MAX_PLAUSIBLE_COUNTER_DELTA`] as well, because a corrupt
//!   per-product counter next to a sane total would otherwise fabricate
//!   ticker entries and a window breakdown out of one misparse. A refused
//!   counter is refused alone — the total is the ground truth for the
//!   brew count and is not thrown away with it — and counted in
//!   [`Detail::implausible_deltas`].
//! * **A clock that steps backwards observed nothing.** Two readings on
//!   opposite sides of a backward clock step were dated by two different
//!   clocks, so the span between them is time nobody can place: it is treated
//!   exactly like an outage rather than as continuous coverage (see
//!   [`MAX_CLOCK_BACKSTEP_SECS`]). Believing the signed difference instead
//!   would mark cells as observed on the strength of a reading taken outside
//!   them, which is the one thing the gap bitmap exists to prevent.
//! * **A watched brew is a measurement; a counter delta is a lower bound with a
//!   gap bit.** Both are counted, and neither is counted twice, but they are not
//!   the same claim and nothing may present them as one: a live brew carries its
//!   real instant, its volume and the grounds it used, a synthetic one carries
//!   the publish instant and no quantities at all, and [`TickerEntry::approx`] is
//!   set on every one of the latter. Where the two disagree — a counter that
//!   never moved for a brew this device watched — the disagreement is *counted*
//!   ([`Detail::live_excess`]) and neither side is quietly adjusted to fit the
//!   other.
//! * **Unclocked data is counted, not dated.** Before the first SNTP sync
//!   nothing can be put in a calendar bucket, so brews land in
//!   [`Detail::unclocked_brews`] and the hourly record is stamped with uptime
//!   (`TIME_VALID = 0`) — same code path, different stamp.
//!
//! # UTC in, local at read time
//!
//! The year heatmap is keyed by UTC hour so that stored history reinterprets
//! correctly if the DST rule ever changes; the local projection happens in the
//! renderer. Everything a *person* names — today, this week, a streak, the
//! typical week — is keyed by local date instead, because those windows have
//! no meaning in UTC. That split is the reason [`Detail`] carries two
//! epoch-tag arrays.
//!
//! # What this module does not do
//!
//! It never touches flash. [`History::on_publish`] and [`History::on_boundary`]
//! *return* the records that should be written; whether anyone writes them is
//! the caller's business.

mod anchors;
mod batch;
mod containers;
mod detail;
mod now;
mod replay;
mod summary;
#[cfg(test)]
mod testing;

use core::num::NonZeroU32;

use heapless::Vec;

use crate::brew::Interrupted;
use crate::care;
use crate::clock::Uptime;
use crate::event::{BrewEvent, BrewSource};
use crate::record::{
    BrewTiming, CARE_KINDS, Event, Flags, MAX_PRODUCTS, Prefix, ProductDelta, RecipeDetail, Stamp,
    TOTAL_CODE, care_code, is_care_code,
};
use crate::snapshot::{Accepted, Snapshot};
use crate::time::{self, HEATMAP_DAYS, SECS_PER_HOUR, local_day_number};

use anchors::BootAnchor;
use batch::{PendingAnchor, PendingBaseline, PendingHourly};
use now::{end_secs_at, stamp_at};
use replay::{Deferred, ReplayKey};

pub use anchors::Precision;
pub use batch::Batch;
pub use containers::{CounterSet, DeltaSet, Recent};
pub use detail::{CareState, DayWindow, Detail, HourWindow, Records, TickerEntry, WeekdayStat};
pub use now::Now;
pub use replay::ReplayedEvent;
pub use summary::Summary;

/// Hours in a heatmap row. A local day can be 23 or 25 hours long; the heatmap
/// is UTC-keyed precisely so that its rows are always 24.
pub const HOURS_PER_DAY: usize = 24;

/// Cells in the year heatmap.
pub const HEATMAP_CELLS: usize = HEATMAP_DAYS * HOURS_PER_DAY;

/// Bytes in the gap bitmap: one bit per heatmap cell.
pub const GAP_BITMAP_BYTES: usize = HEATMAP_CELLS.div_ceil(8);

/// Days in a week, and rows in the typical-week aggregate.
pub const DAYS_PER_WEEK: usize = 7;

/// How many weeks back [`Detail::weekday_profile`] looks.
///
/// Not the whole rolling year the daily totals cover. "A typical
/// Tuesday" is a claim about the kitchen's rhythm *now*, and a Tuesday from ten
/// months ago is not evidence for it. Eight weeks is long enough that every
/// weekday has several samples behind it and short enough that a changed
/// routine — a team that moved, an office that grew — works its way out of the
/// average within a couple of months rather than being outvoted by history.
pub const TYPICAL_WEEKS: usize = 8;

/// Complete local days behind [`Detail::weekday_profile`].
pub const TYPICAL_WINDOW_DAYS: usize = TYPICAL_WEEKS * DAYS_PER_WEEK;

/// Recent hourly windows kept for live per-product queries. 26 rather than 24
/// so "the last full day" is always covered even when the newest window is
/// still filling and the oldest is about to roll off.
pub const RECENT_HOURS: usize = 26;

/// Recent daily baselines kept for live per-product queries.
pub const RECENT_DAYS: usize = 8;

/// Product slots the *recent-window* aggregates carry.
///
/// Fewer than [`MAX_PRODUCTS`]: records on flash are
/// sized for all 63 blocks because they outlive the firmware, but these windows
/// are RAM garnish and 63 slots in 34 windows would cost ~2.8 KiB more than the
/// budget. The observed machine sets ~20. Overflow is *counted*
/// ([`CounterSet::dropped`]), never silent.
pub const WINDOW_PRODUCTS: usize = 32;

/// Entries in the "last few coffees" ticker.
pub const TICKER_LEN: usize = 8;

/// Live-observed brews [`History`] can hold waiting for the counter read that
/// will confirm them.
///
/// One entry per brew between two statistics refreshes. The background cadence
/// is 300 s and a brew-completion alert pulls a refresh forward by 10 s, so the
/// realistic depth is one or two; sixteen covers a refresh that keeps failing
/// through a whole morning rush.
///
/// Overflow is *counted* ([`Detail::unreconciled_dropped`]) and degrades in the
/// honest direction: a dropped entry cannot be subtracted from its counter
/// delta, so the brew is credited a second time as a synthetic event — visible,
/// flagged approximate, and never a brew that vanishes.
pub const UNRECONCILED: usize = 16;

/// Event records one publish may produce, care events included. A publish
/// covers one refresh interval; more than this many distinct products *and*
/// maintenance counters moving in it means something other than people making
/// coffee.
pub const MAX_EVENTS_PER_PUBLISH: usize = 8;

/// Boots whose [`Flags::ANCHOR`] record replay can hold at once.
///
/// An anchor is only useful to records from its own boot, and only records
/// written *before* that boot's first sync are undatable at all — so this only
/// has to cover the recent boots that spent time without a clock. Eight is
/// several days of the pathological case (boot, write, never sync, reboot).
pub const MAX_REPLAY_ANCHORS: usize = 8;

/// Undatable records replay holds while it waits for their boot's anchor.
///
/// The anchor lives in the baseline ring and the records it dates mostly live
/// in the other two, so some buffering is unavoidable whatever order the rings
/// are read in. Bounded because a device that never syncs would otherwise ask
/// for a week of records in RAM; what does not fit is counted as unclocked
/// rather than dropped silently. Thirty-two of them is a day and a bit of
/// hourly records from a boot that spent the whole time without a network, at
/// ~512 bytes.
pub const MAX_PENDING_REPLAY: usize = 32;

/// How long before the newest baseline a live event can have been recorded and
/// still be missing from that baseline's counters.
///
/// A baseline carries the last counter reading, not one of its own, so a brew
/// watched since that reading is on flash as an event with an older stamp and a
/// higher total. An hour covers refreshes that keep failing for a while, and
/// keeps events of a machine with higher totals out after a swap.
const BASELINE_READ_LAG_MINUTES: i64 = 60;

/// Records replay remembers for duplicate suppression.
///
/// A window rather than a set: a full one would need a key per stored record
/// (~17,000 of them). What actually produces duplicates is local — a re-read of
/// the same page, or a half-erased page handing back items the iteration has
/// just walked past — so a window of the last few dozen keys catches them at a
/// fixed ~380 bytes. Anything beyond it is a *stale* record rather than a
/// duplicate, and stale records are bucketed by their own (old) timestamp,
/// where the heatmap's epoch tags roll them off.
pub const REPLAY_MEMO: usize = 32;

/// How long before a counter read a watched brew may have completed and still be
/// missing from it: the statistics handshake (about 10 s) plus the machine's own
/// delay in committing the counter, for which the firmware waits 10 s.
const COUNTER_COMMIT_SECS: u32 = 30;

/// Seconds between two [`Flags::BOOT`] baseline records.
///
/// OTA development reboots the device dozens of times a day, and a full
/// baseline record is the most expensive thing this design
/// writes. The limit holds *across* reboots because the newest BOOT record seen
/// during replay is what it is measured from.
pub const BOOT_RECORD_INTERVAL_SECS: i64 = 3600;

/// How far back one counter reading is taken to vouch for.
///
/// The background refresh cadence is 300 s, so three missed refreshes is the
/// point at which an interval stops being "the normal sampling jitter" and
/// starts being an outage: the delta is still credited (the counters are
/// absolute, so it cannot be wrong), but every cell it spans is marked as a gap
/// so nothing renders it as a precise hour.
pub const MAX_OBSERVATION_GAP_SECS: i64 = 900;

/// How far the wall clock may step backwards between two readings before
/// the interval between them stops being observed time.
///
/// SNTP corrects by a second or two routinely, and hatching an hour every time
/// it does would make the gap bitmap meaningless. A larger backward step is a
/// different thing entirely: the firmware's sync floor only refuses a sync that
/// predates the newest record *on flash*, so a step of up to an hour reaches
/// this module, and the readings on its two sides were dated by two clocks that
/// disagree. The signed difference is then negative, which is smaller than
/// [`MAX_OBSERVATION_GAP_SECS`] — so believing it would report *continuous
/// coverage* across the very discontinuity it is evidence of.
pub const MAX_CLOCK_BACKSTEP_SECS: i64 = 2;

/// How far before a delta's timestamp its bucket is looked up.
///
/// The unit of the whole design is an interval, never an instant: a reading
/// at `T` describes `(previous reading, T]`, and an hourly record stamped at the
/// tick `T` describes the hour that just ended, `[T − 1 h, T)`. Reading that
/// interval's end as exclusive is what makes the two agree — see
/// [`credit_instant`], which is the only place either path is allowed to turn a
/// timestamp into a bucket.
///
/// One second, because record stamps have minute resolution: any positive value
/// below a minute picks the same bucket.
pub const CREDIT_EPSILON_SECS: i64 = 1;

/// Which maintenance kinds this build turns into ticker events, in
/// `jura_protocol::stats::MAINTENANCE_KINDS` order.
///
/// Not every care counter that moves: the two rinses are machine-initiated and
/// move constantly — the EF562M capture shows 2718 `coffee_rinse`es against
/// 5638 brews — so emitting them would evict real coffees from an eight-entry
/// "last few coffees" ticker several times a day. What is left is exactly the
/// maintenance a *person* performs.
///
/// This is an emission policy, not a format decision: all six codes stay
/// reserved and decodable (see [`crate::record::CARE_CODE_BASE`]), so flipping
/// an entry here is a one-line change that no stored record has to survive.
pub const CARE_KIND_IS_EVENT: [bool; CARE_KINDS] = [
    true,  // cleaning
    true,  // filter_change
    true,  // descaling
    false, // cappuccino_rinse — automatic
    false, // coffee_rinse — automatic, moves with roughly every other brew
    true,  // cappuccino_clean
];

/// Index of `cleaning` in `jura_protocol::stats::MAINTENANCE_KINDS`.
pub const CLEANING_KIND: usize = 0;

/// Index of `descaling` in `jura_protocol::stats::MAINTENANCE_KINDS`.
pub const DESCALING_KIND: usize = 2;

/// The maintenance kinds a watched programme end can date, one
/// [`History::care_done`] slot each, in slot order.
const WATCHED_CARE: [usize; 2] = [CLEANING_KIND, DESCALING_KIND];

/// How long a watched programme end stays eligible to date its counter's
/// movement.
///
/// Every end pulls a maintenance read in within seconds and the fallback
/// re-reads the counters every ~20 minutes, so a completion normally resolves
/// long before this; the bound only matters when those reads keep failing.
pub const CARE_DONE_MAX_AGE_SECS: u64 = 3600;

/// The instant that stands for a delta interval ending at `stamp`.
///
/// The one rule both the live path and replay bucket by, so they cannot drift
/// apart: a publish at `s ∈ (T − 1 h, T]` and the hourly record stamped `T`
/// that carries it both resolve into the hour `[T − 1 h, T)`, so replaying the
/// very records aggregation emitted rebuilds the same heatmap.
///
/// The exclusivity is only observable when a timestamp lands exactly on a bucket
/// edge, and there it is the honest answer: a tick at midnight closes the day
/// that just ended, it does not open the next one with an hour of coffee.
pub const fn credit_instant(stamp: i64) -> i64 {
    stamp - CREDIT_EPSILON_SECS
}

/// Brews above which a single bucket is refused as implausible.
///
/// A machine that brews continuously manages roughly one cup a minute, so 120
/// in one hour is already twice anything real. This is the plausibility
/// ceiling: the guard that catches a machine swapped *back* in, whose returning
/// lifetime counter would otherwise dump years of coffee into one afternoon.
pub const MAX_PLAUSIBLE_BUCKET_BREWS: u32 = 120;

/// Movement above which a single counter's delta is refused as implausible.
///
/// [`MAX_PLAUSIBLE_BUCKET_BREWS`] is the ceiling on a whole bucket; this is the
/// same ceiling read per counter, and it is what makes "refused, not clamped" a
/// rule about the per-product and maintenance halves too. Without it a single
/// misparsed counter — a jump the snapshot's sanity window lets through because
/// it is under [`crate::snapshot::MAX_COUNTER_JUMP`], or one it waves through
/// after [`crate::snapshot::MAX_CONSECUTIVE_REJECTS`] — reaches the record
/// format, is *clamped* to 255 by [`DeltaSet::add`] and by the event encoding,
/// and shows up as 255 cups of one product in the ticker and in the window
/// breakdown, next to a machine total that says one.
///
/// The same number as the bucket ceiling rather than a second tunable: no
/// single product can plausibly outrun the whole machine, and no maintenance
/// counter comes close to either.
pub const MAX_PLAUSIBLE_COUNTER_DELTA: u32 = MAX_PLAUSIBLE_BUCKET_BREWS;

/// What the hour bucket has accumulated since the last hourly record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Bucket {
    /// Whether anything was published into it. An hourly record is written
    /// only when there is fresh data, so a
    /// quiet-but-connected hour writes a real zero-delta record and an hour
    /// with the bridge down writes nothing at all.
    fresh: bool,
    /// Whether the interval it covers is wider than one hour or contains a gap.
    approx: bool,
    /// Start of the interval, when the clock was set.
    start_unix: Option<i64>,
    /// Brews in the interval, live and reconciled together.
    brews: u32,
    /// Millilitres from the interval's *measured* brews (see
    /// [`HourWindow::volume_ml`]).
    volume_ml: u32,
    /// Which products moved.
    deltas: DeltaSet<WINDOW_PRODUCTS>,
}

impl Bucket {
    const EMPTY: Self = Self {
        fresh: false,
        approx: false,
        start_unix: None,
        brews: 0,
        volume_ml: 0,
        deltas: DeltaSet::new(),
    };

    fn reset(&mut self, start_unix: Option<i64>) {
        *self = Self {
            start_unix,
            ..Self::EMPTY
        };
    }
}

/// The brew-history state machine.
///
/// One instance per device. The firmware's `history` task owns it behind an
/// async mutex and calls five methods: [`History::on_brew`] when a brew was
/// watched from start to finish, [`History::on_care_done`] for a care programme
/// watched to its end, [`History::on_publish`] when the BLE loop published
/// counters, [`History::on_boundary`] on every UTC hour tick, and
/// [`History::summary`] to republish the small view.
///
/// # Live first, counters to reconcile
///
/// A brew is credited by whichever of the two paths sees it first, and never by
/// both. [`History::on_brew`] credits a watched brew at its real instant and
/// remembers it in [`History::unreconciled`]; the next
/// [`History::on_publish`] subtracts those remembered brews from the counter
/// delta and credits only the *remainder* as synthetic events. The counters stay
/// the ground truth for the count — they are absolute, so nothing can be lost —
/// while the live path supplies the precision and the quantities they cannot.
///
/// Not `Copy`, for [`Detail`]'s reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
    /// Truncated persistent boot counter, stamped into every record.
    boot_id: u16,
    /// The aggregate.
    detail: Detail,
    /// The machine's total counter at the last folded-in publish, or as the
    /// records on flash left it until this boot folds a reading of its own;
    /// `None` while neither has said.
    live_total: Option<u32>,
    /// Per-product counters at the last folded-in publish — the event-diff
    /// baseline, restored from flash or seeded from the snapshot and *never*
    /// from zero.
    live_counters: CounterSet<MAX_PRODUCTS>,
    /// Whether [`History::live_counters`] can be differenced against: restored
    /// from flash, or read this boot.
    seeded: bool,
    /// Unix minute of the baseline record [`History::live_counters`] was
    /// restored from.
    restored_minute: Option<NonZeroU32>,
    /// That record's machine total.
    restored_total: u32,
    /// Maintenance counters at the last folded-in publish, or as the newest
    /// baseline on flash left them until this boot folds a reading of its own.
    live_care: Option<[u16; CARE_KINDS]>,
    /// Whether [`History::live_care`] is a reading this boot folded in, rather
    /// than one restored from flash.
    care_read: bool,
    /// Whether a widened interval lies between [`History::live_care`]'s read
    /// and the latest publish.
    care_widened: bool,
    /// Unix minute of the baseline record [`History::live_care`] was restored
    /// from, when it was dated.
    restored_care_minute: Option<u32>,
    /// Whole seconds of uptime at which [`History::live_care`] was read, when
    /// the snapshot said.
    live_care_at: Option<u32>,
    /// Watched programme ends waiting for the maintenance counter that will
    /// report them, one slot per [`WATCHED_CARE`] entry.
    care_done: [Option<CareDone>; WATCHED_CARE.len()],
    /// The machine's serial: the one [`History::live_counters`] were read from,
    /// once there are any.
    machine_serial: Option<u16>,
    /// When the last publish landed, in each clock.
    last_publish_unix: Option<i64>,
    last_publish_uptime: Option<Uptime>,
    /// Start of the current run of continuous coverage. A cell is only cleared
    /// of its gap bit once coverage reaches back to the cell's own start —
    /// otherwise a session that began at 09:07 would claim to have watched
    /// 09:00.
    covered_from: Option<i64>,
    /// The bucket the next hourly record will describe.
    bucket: Bucket,
    /// Brews credited live that no counter read has confirmed yet.
    ///
    /// Emptied by [`History::on_publish`], which subtracts them from the counter
    /// deltas so the same brew is not credited twice. Entries newer than the
    /// counter-read instant survive the publish: the read cannot have seen them.
    unreconciled: Recent<Unreconciled, UNRECONCILED>,
    /// Set by a discontinuity or an implausible bucket, cleared at local
    /// midnight; surfaces as [`Summary::epoch_uncertain`].
    epoch_uncertain: bool,
    /// Publishes folded in since boot.
    generation: u32,
    /// Records replay has already folded in, for duplicate suppression (see
    /// [`REPLAY_MEMO`]).
    replayed: Recent<ReplayKey, REPLAY_MEMO>,
    /// `(boot_id, uptime) -> unix` mappings collected from the anchor records,
    /// which is what dates the records written before a boot's first sync.
    anchors: [Option<BootAnchor>; MAX_REPLAY_ANCHORS],
    /// Round-robin insertion point in [`History::anchors`].
    next_anchor: u8,
    /// Undatable records waiting for their boot's anchor to turn up.
    pending: Vec<Deferred, MAX_PENDING_REPLAY>,
    /// Newest wall-clock instant any replayed record was stamped with — a hard
    /// monotonic lower bound on "now", available before the network is.
    newest_record_unix: Option<i64>,
    /// When the newest [`Flags::BOOT`] baseline was written, from replay and
    /// then from this boot's own. What the once-an-hour rate limit is measured
    /// from, which is why it has to survive the reboot in the ring.
    last_boot_unix: Option<i64>,
}

/// One live-credited brew, waiting for the counter read that will account for
/// it.
///
/// Whole seconds of uptime rather than a full [`Uptime`], which halves the
/// entry: [`UNRECONCILED`] of these sit in `.bss` for the life of the device,
/// and the comparison they exist for — "was this brew inside the blob the
/// machine just handed over?" — is already only accurate to the several seconds
/// the statistics handshake takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Unreconciled {
    /// Whole seconds of uptime at which the brew completed.
    at_secs: u32,
    /// The product brewed, in the statistics code space.
    code: u8,
}

impl Unreconciled {
    /// The value the ring is initialised with; never read, since nothing past
    /// `len` is.
    const EMPTY: Self = Self {
        at_secs: 0,
        code: 0,
    };
}

/// A care programme watched to its end, waiting for the counter read that
/// will report it. Whole seconds in both clocks, for [`Unreconciled`]'s reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CareDone {
    /// Whole seconds of uptime at which the programme ended.
    at_secs: u32,
    /// Unix seconds of the same instant, or `None` when the clock was not set.
    at_unix: Option<NonZeroU32>,
}

impl CareDone {
    /// The instant in both clocks, as a [`Movement`] carries it.
    fn instant(self) -> (Option<i64>, Uptime) {
        (
            self.at_unix.map(|unix| i64::from(unix.get())),
            Uptime::from_secs(u64::from(self.at_secs)),
        )
    }
}

/// One movement on its way to the ticker and to the event ring.
///
/// A struct rather than eight arguments to [`History::push_movement`], which is
/// the single place a movement becomes something a person sees: its two callers
/// disagree about every field, and a positional call would let a brew's instant
/// and a descale's swap places without the compiler noticing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Movement {
    /// Product or care code.
    code: u8,
    /// Operations, saturating into the record format's `u8` at the seam.
    delta: u32,
    /// Whether the instant is fuzzy — see [`History::push_event`].
    approx: bool,
    /// When it happened, if the clock was set.
    at_unix: Option<i64>,
    /// When it happened, in uptime.
    uptime: Uptime,
    /// The record stamp for the same instant.
    stamp: Stamp,
    /// The machine's total counter as of then.
    total: u32,
    /// Millilitres, for a movement that was measured.
    volume_ml: Option<u16>,
    /// Ground coffee in half-bean units, summed across the brew's shots
    /// ([`total_strength`]), likewise.
    strength: Option<u8>,
    /// Completion second and duration, for a brew watched happening. In the
    /// clock `stamp` is in.
    timing: Option<BrewTiming>,
    /// The recipe the machine reported, likewise.
    recipe: RecipeDetail,
    /// Whether a watched brew was already pouring when it was first seen.
    partial: bool,
}

impl History {
    /// A history that knows nothing.
    ///
    /// `const` because the firmware const-initialises this into `.bss`
    /// rather than building ~18 KiB on a task's stack. Set the boot id with
    /// [`History::set_boot_id`] once it is known.
    pub const fn new() -> Self {
        Self {
            boot_id: 0,
            detail: Detail::new(),
            live_total: None,
            live_counters: CounterSet::new(),
            seeded: false,
            restored_minute: None,
            restored_total: 0,
            live_care: None,
            care_read: false,
            care_widened: false,
            restored_care_minute: None,
            live_care_at: None,
            care_done: [None; WATCHED_CARE.len()],
            machine_serial: None,
            last_publish_unix: None,
            last_publish_uptime: None,
            covered_from: None,
            bucket: Bucket::EMPTY,
            unreconciled: Recent::new(Unreconciled::EMPTY),
            epoch_uncertain: false,
            generation: 0,
            replayed: Recent::new(ReplayKey::EMPTY),
            anchors: [None; MAX_REPLAY_ANCHORS],
            next_anchor: 0,
            pending: Vec::new(),
            newest_record_unix: None,
            last_boot_unix: None,
        }
    }

    /// Stamps every record this history produces with the persistent boot
    /// counter, so unsynced records can be tied to their anchor later.
    pub fn set_boot_id(&mut self, boot_id: u16) {
        self.boot_id = boot_id;
    }

    /// The big aggregate, for the display and the dashboard.
    pub fn detail(&self) -> &Detail {
        &self.detail
    }

    /// Publishes folded in since boot.
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// Folds one brew in at the instant it happened.
    ///
    /// This is the primary counting path: a brew [`crate::brew::Tracker`]
    /// watched from its first grind to the terminal payload is a measurement
    /// — its instant is good to about a second, and it carries the volume and
    /// strength no counter delta can — so it is credited here and now, rather
    /// than waiting for a refresh to notice a number moved.
    ///
    /// What that costs is a bookkeeping obligation, and [`History::unreconciled`]
    /// is it: the counters will report this brew too, minutes later, and
    /// [`History::on_publish`] has to subtract it there. Everything in this
    /// method therefore has an inverse in that one.
    ///
    /// Expects a [`BrewSource::Live`] event; a synthetic one is credited
    /// (as an approximation) but not queued for reconciliation,
    /// because it *is* the reconciliation.
    ///
    /// Returns the records that should be written. Nothing here writes them.
    pub fn on_brew(&mut self, now: Now, event: &BrewEvent) -> Batch {
        let mut batch = Batch::new();
        let brews = u32::from(event.count);
        // A care code here would render as a descale that nobody performed, and
        // block 0 is the machine total rather than a product.
        if brews == 0 || event.code == TOTAL_CODE || is_care_code(event.code) {
            return batch;
        }

        // The brew's own instant, not the moment the caller got round to saying
        // so: the tracker publishes a completion on the poll that saw it, and
        // the seam between that and this call is a task wake-up.
        let lag = i64::try_from(now.uptime.saturating_secs_since(event.at)).unwrap_or(0);
        let at_unix = now.unix.map(|unix| unix.saturating_sub(lag));

        let live = event.source == BrewSource::Live;
        if live {
            self.detail.brews_live = self.detail.brews_live.saturating_add(brews);
            self.remember_unreconciled(event.code, event.at);
        } else {
            self.detail.brews_synthetic = self.detail.brews_synthetic.saturating_add(brews);
        }

        match at_unix {
            Some(unix) => self.credit(self.bucket_instant(unix), brews),
            // Real, but undatable: counted where it cannot lie about when —
            // the same treatment the counter path gives an unclocked delta.
            None => {
                self.detail.unclocked_brews = self.detail.unclocked_brews.saturating_add(brews);
            }
        }

        // The bucket is the union of both paths, so the hourly record that
        // closes this hour carries the brew whichever way it was learned.
        self.bucket.brews = self.bucket.brews.saturating_add(brews);
        self.bucket.deltas.add(event.code, brews);
        self.bucket.fresh = true;
        if self.bucket.start_unix.is_none() {
            self.bucket.start_unix = at_unix.or(now.unix);
        }
        if let Some(volume) = event.volume_ml {
            let volume = u32::from(volume);
            self.bucket.volume_ml = self.bucket.volume_ml.saturating_add(volume);
            self.detail.volume_ml_total = self.detail.volume_ml_total.saturating_add(volume);
        }

        self.push_movement(
            &mut batch,
            Movement {
                code: event.code,
                delta: brews,
                // A watched brew is the one thing in this module whose instant
                // is not an interval: exact unless it stands for several.
                approx: !live || brews > 1,
                at_unix,
                uptime: event.at,
                stamp: stamp_at(at_unix, event.at),
                // The last counter reading plus the brews credited since it,
                // an estimate. `live_total` alone would stamp every brew of a
                // busy five minutes with the same total, and a replay's
                // duplicate suppression keys on `(time, total, code)`: two cups
                // of one product in one minute would come back as one. Zero is
                // an unknown total: nothing on flash and no reading yet.
                total: self.live_total.map_or(0, |total| {
                    total.saturating_add(self.unreconciled.len() as u32)
                }),
                volume_ml: event.volume_ml,
                // One figure for the whole brew: see [`crate::brew::total_strength`].
                strength: crate::brew::total_strength(event.strength, event.strength2),
                // A synthetic event's instant is the counter read, not the brew.
                timing: live
                    .then(|| BrewTiming::new(end_secs_at(at_unix, event.at), event.duration_secs)),
                recipe: event.recipe,
                partial: event.partial,
            },
        );

        batch
    }

    /// Queues a live brew for the counter read that will account for it.
    fn remember_unreconciled(&mut self, code: u8, at: Uptime) {
        if self.unreconciled.len() == UNRECONCILED {
            // The oldest entry is about to be evicted, so its counter delta will
            // arrive with nothing to subtract and be credited a second time as
            // a synthetic catch-up. Over-reporting the count, visibly, rather
            // than dropping the brew — and never double-subtracting, which
            // would lose one.
            self.detail.unreconciled_dropped = self.detail.unreconciled_dropped.saturating_add(1);
        }
        self.unreconciled.push(Unreconciled {
            at_secs: u32::try_from(at.as_secs()).unwrap_or(u32::MAX),
            code,
        });
    }

    /// Empties the reconciliation ring of everything the counter read at
    /// `read_at` can speak for, tallied per product, and returns the tally with
    /// its total.
    ///
    /// Entries stamped *after* the read stay in the ring: the blob was assembled
    /// before those brews happened, so subtracting them here would lose a brew
    /// the next read is going to report. The boundary is the read instant rather
    /// than "now" for the mirror-image reason — the statistics handshake takes
    /// about ten seconds, and a brew that completed inside it is both in the blob
    /// and already credited live.
    ///
    /// An entry within [`COUNTER_COMMIT_SECS`] before the read may or may not be
    /// in it. Given the snapshot being differenced, such an entry also stays when
    /// its product's counter did not move far enough to account for it.
    fn mature_unreconciled(
        &mut self,
        read_at: Option<Uptime>,
        differenced: Option<&Snapshot>,
    ) -> (DeltaSet<WINDOW_PRODUCTS>, u32) {
        // No read instant at all means nothing has ever been published, so there
        // is no later reading for an entry to be held back for.
        let cutoff = match read_at {
            Some(at) => u32::try_from(at.as_secs()).unwrap_or(u32::MAX),
            None => u32::MAX,
        };
        let mut matured = DeltaSet::new();
        let mut total = 0u32;
        let mut kept: Vec<Unreconciled, UNRECONCILED> = Vec::new();
        for entry in self.unreconciled.iter() {
            let settled = entry.at_secs.saturating_add(COUNTER_COMMIT_SECS) <= cutoff;
            if settled
                || (entry.at_secs <= cutoff
                    && u32::from(matured.get(entry.code))
                        < self.counter_movement(differenced, entry.code))
            {
                matured.add(entry.code, 1);
                total = total.saturating_add(1);
            } else {
                // Cannot fail: every retained entry came out of a ring of the
                // same capacity.
                let _ = kept.push(*entry);
            }
        }
        self.unreconciled.clear();
        for entry in kept {
            self.unreconciled.push(entry);
        }
        (matured, total)
    }

    /// How far `snapshot` moves `code`'s counter past the baseline. Unbounded
    /// when nothing is differenced or the product has no baseline yet: the read
    /// is then taken whole.
    fn counter_movement(&self, snapshot: Option<&Snapshot>, code: u8) -> u32 {
        let (Some(snapshot), Some(previous)) = (snapshot, self.live_counters.get(code)) else {
            return u32::MAX;
        };
        let reported = snapshot.counters.iter().find(|&&(c, _)| c == code);
        reported.map_or(0, |&(_, count)| count.saturating_sub(previous))
    }

    /// Remembers that a care programme of `kind` was watched ending at `at`.
    ///
    /// Writes no record and credits nothing: the maintenance counter still
    /// decides whether an operation happened. What this supplies is the
    /// instant, which [`History::on_publish`] uses when that kind's counter
    /// next moves by exactly one. [`care::Kind::Unknown`] names no counter
    /// and is ignored; a second end of the same kind replaces the first.
    ///
    /// The completion is forgotten, without effect, when any of these comes
    /// first:
    ///
    /// * A discontinuity or the first publish of a session, neither of which
    ///   turns a maintenance movement into an event.
    /// * A maintenance read taken at or after `at` in which the counter did not
    ///   move. The counter ticks during the closing rinse, before the end phase,
    ///   so such a read has already been folded with the movement or will never
    ///   see one.
    /// * [`CARE_DONE_MAX_AGE_SECS`] passing.
    pub fn on_care_done(&mut self, now: Now, kind: care::Kind, at: Uptime) {
        let index = match kind {
            care::Kind::Cleaning => CLEANING_KIND,
            care::Kind::Descaling => DESCALING_KIND,
            care::Kind::Unknown => return,
        };
        let Some(slot) = WATCHED_CARE.iter().position(|&k| k == index) else {
            return;
        };
        let lag = i64::try_from(now.uptime.saturating_secs_since(at)).unwrap_or(0);
        let at_unix = now
            .unix
            .map(|unix| unix.saturating_sub(lag))
            .and_then(|unix| u32::try_from(unix).ok())
            .and_then(NonZeroU32::new);
        self.care_done[slot] = Some(CareDone {
            at_secs: u32::try_from(at.as_secs()).unwrap_or(u32::MAX),
            at_unix,
        });
    }

    /// Folds a published snapshot into the aggregates, reconciling it against
    /// the brews already credited live.
    ///
    /// `outcome` comes from `Snapshot::publish`'s verdict (see
    /// [`crate::snapshot::Verdict::outcome`]): [`Accepted::Normal`] means the
    /// counters are comparable with the previous ones,
    /// [`Accepted::Discontinuity`] means the machine was swapped or reset and
    /// nothing may be differenced across the break.
    ///
    /// # Reconciliation
    ///
    /// The counters are the ground truth for the *count* — they are absolute, so
    /// no brew can be lost — but not the only witness. Each product's delta is
    /// first offset by the brews [`History::on_brew`] already credited and the
    /// counter read can vouch for (see [`History::mature_unreconciled`]); only
    /// the remainder is credited, as synthetic events flagged approximate at the
    /// publish instant.
    ///
    /// The remainder can also come out negative, and that is a real signal
    /// rather than an arithmetic accident: a brew this device watched whose
    /// counter never moved. It is clamped at zero — nothing is ever
    /// double-credited or un-credited — and counted in
    /// [`Detail::live_excess`].
    ///
    /// # A brew the link cut
    ///
    /// `interrupted` is the brew whose end a lost link hid. When a product's
    /// remainder is exactly one brew of that product, the event takes its volume,
    /// strength and start, and an estimated end; it stays flagged approximate. An
    /// approximate event with a volume is therefore a brew seen to start but not
    /// to finish. The slot is emptied once the brew is used, too old, or on a
    /// machine that is gone.
    ///
    /// Returns the records that should be written. Nothing here writes them.
    pub fn on_publish(
        &mut self,
        now: Now,
        snapshot: &Snapshot,
        outcome: Accepted,
        interrupted: &mut Option<Interrupted>,
    ) -> Batch {
        let mut batch = Batch::new();
        self.generation = self.generation.saturating_add(1);
        // Nothing published this boot, so whatever `seeded` stands for came off
        // flash.
        let restored = self.seeded && self.last_publish_uptime.is_none();
        let outcome = if restored {
            self.check_restored(snapshot, outcome)
        } else {
            outcome
        };
        let restored = restored && self.seeded;
        // Computed before anything is folded in, because it reads the *previous*
        // reading's timestamps — and needed by both halves of the diff, the care
        // counters included.
        let widened = if restored {
            now.unix
                .and_then(|unix| self.restored_coverage(unix))
                .is_none()
        } else {
            self.observation_gap(now)
        };
        // Care movements follow the same rules the product ones do — nothing
        // differenced across a discontinuity, no events from the first publish
        // of a session — so `outcome` goes in and [`History::fold_care`] draws
        // both lines in one place.
        self.fold_care(now, snapshot, widened, outcome, &mut batch);

        let _ = interrupted
            .take_if(|brew| outcome == Accepted::Discontinuity || brew.expired(now.uptime));

        if outcome == Accepted::Discontinuity {
            // Re-baseline silently. No events: differencing across the break
            // would produce ~20 ticker entries with underflowed deltas.
            //
            // The queued brews this reading covers go with them, and for the
            // same reason: the new baseline is an absolute reading that already
            // includes them, so there is no delta left for them to be
            // subtracted from. Keeping them would make the next publish
            // subtract them from an unrelated interval and lose a brew.
            let _ = self.mature_unreconciled(snapshot.last_success, None);
            self.detail.epoch_breaks = self.detail.epoch_breaks.saturating_add(1);
            self.epoch_uncertain = true;
            if let Some(unix) = now.unix {
                self.detail.mark_gap_at(unix);
                self.covered_from = Some(unix);
            }
            batch.baseline = Some(self.baseline_record(now, snapshot, Flags::EPOCH_BREAK));
            // Whatever the open bucket holds was measured on the machine that
            // just went away, and its record will carry the new machine's
            // total: real data, but not something to present precisely. There
            // *was* fresh data, though, so the hour still gets its record.
            self.bucket.fresh = true;
            self.bucket.approx = true;
            self.rebaseline(now, snapshot);
            return batch;
        }

        if !self.seeded {
            // With nothing restored to difference against, the first reading
            // of a session only establishes where the counters are.
            //
            // Anything live-credited before it — a brew watched before the
            // statistics handshake finished — is already inside the absolute
            // counters being seeded here, so it is dropped from the queue
            // rather than carried into the first real delta.
            let _ = self.mature_unreconciled(snapshot.last_success, None);
            self.cover_first(now);
            self.rebaseline(now, snapshot);
            self.bucket.reset(now.unix);
            self.bucket.fresh = true;
            return batch;
        }

        let brews = self.brews_since_baseline(snapshot);

        if brews > MAX_PLAUSIBLE_BUCKET_BREWS {
            // "Epoch reset, no reliable count" — honesty over fabrication.
            // Nothing is credited here, and the rebaseline below leaves the
            // queued live brews with no delta to be subtracted from, so they go
            // too. They keep the credit they were given: they were observed, and
            // this refusal is about a counter reading nobody believes.
            let _ = self.mature_unreconciled(snapshot.last_success, None);
            self.detail.implausible_buckets = self.detail.implausible_buckets.saturating_add(1);
            self.epoch_uncertain = true;
            if let Some(unix) = now.unix {
                // The refused *interval* is what is unknown, so it is hatched
                // where its delta would have been credited.
                self.detail.mark_gap_at(self.bucket_instant(unix));
                self.covered_from = Some(unix);
            }
            self.rebaseline(now, snapshot);
            self.bucket.fresh = true;
            self.bucket.approx = true;
            return batch;
        }

        // Coverage first, while `last_publish_unix` still points at the
        // previous reading.
        if restored {
            self.cover_first(now);
        } else {
            self.cover(now, widened);
        }

        // Everything the counter read can account for, taken out of the
        // reconciliation queue in one pass. The per-product loop draws down this
        // tally; what is left when it finishes is a brew no counter reported.
        let (mut matured, matured_total) =
            self.mature_unreconciled(snapshot.last_success, Some(snapshot));

        // The instant of the brew `interrupted` accounted for, when dated.
        let mut recovered = None;

        // The per-product half. Products with no baseline yet are seeded, not
        // differenced.
        for &(code, count) in snapshot.counters.iter() {
            // A machine that reports a counter in the reserved range is
            // reporting garbage, and it must not reach the ticker: an entry with
            // a care code there would read as a descale that never happened.
            // The bucket drops it too — no record could carry it (the codec
            // refuses reserved codes outside the event ring).
            if code == TOTAL_CODE || is_care_code(code) {
                continue;
            }
            // Drawn down before the baseline check, so that a product's
            // first-ever brew does not read as an excess: there is no delta to
            // difference it against, and the seeding below covers it.
            let live = u32::from(matured.take(code));
            let Some(previous) = self.live_counters.get(code) else {
                continue;
            };
            let delta = count.saturating_sub(previous);
            if delta == 0 && live == 0 {
                continue;
            }
            if delta > MAX_PLAUSIBLE_COUNTER_DELTA {
                // "Refused, not clamped", per counter. Refused *alone*: the
                // machine total is a separate reading and has already passed
                // its own ceiling above, so the hour keeps its honest brew
                // count and only loses the breakdown of the counter that
                // misbehaved. The window says so — its per-product half is
                // now incomplete, which is exactly what `approx` means.
                //
                // The live entries drawn down above are dropped without being
                // counted as an excess: it is the counter that is not believed
                // here, and the brews it refuses to confirm were measured.
                self.detail.implausible_deltas = self.detail.implausible_deltas.saturating_add(1);
                self.bucket.approx = true;
                continue;
            }
            if live > delta {
                // The machine counted fewer of this product than were watched
                // being made. The brews stay credited exactly once, because they
                // were observed, and the disagreement gets a number of its own.
                self.detail.live_excess = self.detail.live_excess.saturating_add(live - delta);
            }
            let synthetic = delta.saturating_sub(live);
            if synthetic == 0 {
                continue;
            }
            self.bucket.deltas.add(code, synthetic);
            if synthetic == 1
                && let Some(brew) = interrupted.take_if(|brew| brew.code == code)
            {
                recovered = self.push_interrupted(now, snapshot, &mut batch, &brew);
                continue;
            }
            // Always approximate: this is a brew that happened somewhere inside
            // the interval this reading closes, and nobody watched it.
            self.push_event(now, snapshot, &mut batch, code, synthetic, true);
        }

        // Live entries left over belong to products the blob reported no
        // movement for at all — the same disagreement as above, one level up.
        for (_, live) in matured.iter() {
            self.detail.live_excess = self.detail.live_excess.saturating_add(u32::from(live));
        }

        // The machine's total is the ground truth for the count, so the offset
        // is taken here rather than summed out of the per-product half: block 0
        // and the product blocks are separate readings, and only block 0 is
        // authoritative about how many brews there were.
        let synthetic = brews.saturating_sub(matured_total);
        self.detail.brews_synthetic = self.detail.brews_synthetic.saturating_add(synthetic);

        let dated = u32::from(recovered.is_some()).min(synthetic);
        if let Some(unix) = recovered {
            self.credit(self.bucket_instant(unix), dated);
        }
        let synthetic_now = synthetic - dated;
        if synthetic_now > 0 {
            match now.unix {
                Some(unix) => self.credit(self.bucket_instant(unix), synthetic_now),
                // Real, but undatable: counted where it cannot lie about when.
                None => {
                    self.detail.unclocked_brews =
                        self.detail.unclocked_brews.saturating_add(synthetic_now);
                }
            }
        }

        self.bucket.brews = self.bucket.brews.saturating_add(synthetic);
        self.bucket.fresh = true;
        self.bucket.approx |= widened;
        if self.bucket.start_unix.is_none() {
            self.bucket.start_unix = now.unix;
        }

        self.rebaseline(now, snapshot);
        batch
    }

    /// Folds an hour tick in, and the daily boundary when the tick is local
    /// midnight.
    ///
    /// Called on every UTC hour mark once the clock is set, and every 3600 s of
    /// uptime before that — the same code path, a different stamp.
    ///
    /// A midnight tick produces two records (the hour's delta and the day's
    /// baseline), so this returns the same [`Batch`] [`History::on_publish`]
    /// does.
    pub fn on_boundary(&mut self, now: Now, snapshot: &Snapshot) -> Batch {
        let mut batch = Batch::new();

        // Only fresh data produces an hourly record. That is what
        // keeps "nobody brewed for 8 h" (zero-delta records) distinguishable
        // from "the bridge was down for 8 h" (no records) from the ring alone.
        if self.bucket.fresh {
            let mut deltas: Vec<ProductDelta, MAX_PRODUCTS> = Vec::new();
            for (code, delta) in self.bucket.deltas.iter() {
                if code == 0 || is_care_code(code) {
                    continue;
                }
                let _ = deltas.push(ProductDelta::new(code, delta));
            }
            let mut prefix = Prefix::new(
                now.stamp(),
                self.boot_id,
                snapshot.total.or(self.live_total).unwrap_or(0),
            );
            if self.bucket.approx {
                prefix.flags = prefix.flags.with(Flags::APPROX);
            }
            batch.hourly = Some(PendingHourly { prefix, deltas });

            self.detail.recent_hours.push(HourWindow {
                start_unix: self.bucket.start_unix,
                total: snapshot.total.or(self.live_total).unwrap_or(0),
                brews: u16::try_from(self.bucket.brews).unwrap_or(u16::MAX),
                approx: self.bucket.approx,
                volume_ml: self.bucket.volume_ml,
                deltas: self.bucket.deltas,
            });
        }
        self.bucket.reset(now.unix);

        let Some(unix) = now.unix else {
            return batch;
        };

        // The daily boundary, classified from a tick that was *scheduled* in
        // UTC — never the other way round. A late tick still counts, which is why the test is
        // "local hour-of-day is 0" rather than "exactly 00:00:00".
        if time::is_local_midnight(unix) {
            batch.baseline = Some(self.baseline_record(now, snapshot, Flags::NONE));
            let mut counters = CounterSet::<WINDOW_PRODUCTS>::new();
            for &(code, count) in snapshot.counters.iter() {
                counters.set(code, count);
            }
            self.detail.recent_days.push(DayWindow {
                local_day: local_day_number(unix),
                total: snapshot.total.or(self.live_total).unwrap_or(0),
                counters,
            });
            // The day that just started has had no brews *and we watched it
            // start*, so its slot is a measured zero rather than "no data".
            let _ = self.detail.touch_daily_slot(local_day_number(unix));
            // Whatever made the counts unreliable belonged to the day that just
            // ended; the new one starts clean.
            self.epoch_uncertain = false;
        }

        batch
    }

    /// The records to write once this boot first learns what time it is.
    ///
    /// Two of them, and this is the only place either is produced:
    ///
    /// 1. The [`Flags::ANCHOR`] record, mapping this boot's
    ///    `(boot_id, uptime_minutes)` stamps onto wall-clock time — which is
    ///    what lets the next replay date every record written before this
    ///    moment.
    /// 2. A [`Flags::BOOT`] baseline, rate-limited to one per
    ///    [`BOOT_RECORD_INTERVAL_SECS`] across reboots: the limit is
    ///    measured from the newest BOOT record replay found in the ring, so a
    ///    development session that reboots twenty times in an hour writes one.
    ///
    /// `reset_reason` is the chip's own code (record section `0x05`); it comes
    /// from the firmware because the type is a chip-specific one.
    ///
    /// Call once per boot, on the first sync. Returns an empty batch if the
    /// clock is still unset, since neither record means anything without one.
    pub fn on_clock_sync(
        &mut self,
        now: Now,
        snapshot: &Snapshot,
        reset_reason: Option<u8>,
    ) -> Batch {
        let mut batch = Batch::new();
        let Some(unix) = now.unix else {
            return batch;
        };
        let Some(minute) = u32::try_from(unix / 60).ok().filter(|_| unix >= 0) else {
            return batch;
        };

        let total = snapshot.total.or(self.live_total).unwrap_or(0);
        let uptime_minutes = now.uptime.as_minutes_u32();
        let mut prefix = Prefix::new(Stamp::Uptime(uptime_minutes), self.boot_id, total);
        prefix.flags = prefix.flags.with(Flags::ANCHOR);
        batch.anchor = Some(PendingAnchor {
            prefix,
            unix_minute: minute,
        });
        // Remembered here too, so that a record this boot wrote before the sync
        // and a replay in the *same* session would date the same way.
        self.register_anchor(self.boot_id, uptime_minutes, minute);

        if self
            .last_boot_unix
            .is_none_or(|last| unix.saturating_sub(last) >= BOOT_RECORD_INTERVAL_SECS)
        {
            let mut record = self.baseline_record(now, snapshot, Flags::BOOT);
            record.reset_reason = reset_reason;
            batch.baseline = Some(record);
            self.last_boot_unix = Some(unix);
        }

        batch
    }

    /// The record to write when this boot is about to end intentionally — an
    /// OTA update, a commanded restart.
    ///
    /// One tiny baseline-ring record, stamped now and carrying nothing but the
    /// prefix (the anchor record's shape: a record that exists for its
    /// timestamp). Its whole job is to be there on the next boot: replay raises
    /// [`History::newest_record_unix`] to this instant, and the first publish
    /// after the reboot then finds the hole small enough to treat coverage as
    /// continuous instead of hatching the hour — see
    /// [`History::restored_coverage`], which is the half of this that does the
    /// actual work. Without a record at the reboot instant there is nothing for
    /// that check to measure against: the newest record on flash is usually the
    /// last hour tick, up to an hour old, and every reboot loses its hour.
    ///
    /// Prefix-only for two reasons. It is written on *every* graceful reboot,
    /// which is dozens of times a day during OTA development — the exact traffic
    /// [`BOOT_RECORD_INTERVAL_SECS`] rate-limits full baselines against — so it
    /// has to be a handful of bytes rather than the half-kilobyte a counter list
    /// costs. And a counter section would push a [`DayWindow`] into the recent-day
    /// ring on replay, evicting real daily baselines with a mid-day duplicate.
    /// Nothing else on flash needs restating: whatever the counters were, a
    /// baseline or an hourly record already said so.
    ///
    /// Not a [`Flags::BOOT`] record: it is not a boot, and it
    /// must not spend that record's once-an-hour budget.
    ///
    /// Mutates nothing, so calling it twice (a shutdown path that runs then gets
    /// cancelled, then runs again) is exactly as safe as calling it once — the
    /// two records are identical, and replay's duplicate window keys on
    /// `(stamp, total, boot_id, ring, code)` and folds the second one away.
    ///
    /// Empty batch when the clock was never set: an uptime-stamped record cannot
    /// raise the wall-clock bound the next seed compares against (only an
    /// [`Flags::ANCHOR`] from the same boot could date it, and that boot is
    /// ending), and a boot that never knew the time had no calendar coverage to
    /// preserve either. The same rule [`History::on_clock_sync`] returns early
    /// on.
    pub fn on_shutdown(&self, now: Now, snapshot: &Snapshot) -> Batch {
        let mut batch = Batch::new();
        let stamp = now.stamp();
        if !stamp.is_unix() {
            return batch;
        }
        batch.baseline = Some(PendingBaseline {
            prefix: Prefix::new(
                stamp,
                self.boot_id,
                snapshot.total.or(self.live_total).unwrap_or(0),
            ),
            counters: Vec::new(),
            care: None,
            machine_serial: None,
            reset_reason: None,
        });
        batch
    }

    /// Whether the interval since the last publish is one this reading can
    /// vouch for.
    ///
    /// Two ways it cannot, and they are the same answer: the interval is wider
    /// than [`MAX_OBSERVATION_GAP_SECS`] (an outage), or the clock moved
    /// *backwards* by more than [`MAX_CLOCK_BACKSTEP_SECS`] (a resync, which
    /// means the two readings are stamped by two clocks that disagree). A
    /// backward step makes the signed difference negative — smaller than the
    /// outage threshold, not larger — so testing only the upper bound would
    /// report the most broken interval this module ever sees as the most
    /// trustworthy one.
    fn observation_gap(&self, now: Now) -> bool {
        match (self.last_publish_unix, now.unix) {
            (Some(previous), Some(unix)) => {
                let step = unix.saturating_sub(previous);
                !(-MAX_CLOCK_BACKSTEP_SECS..=MAX_OBSERVATION_GAP_SECS).contains(&step)
            }
            _ => match (self.last_publish_uptime, now.uptime) {
                (Some(previous), uptime) => {
                    uptime.as_secs().saturating_sub(previous.as_secs()) as i64
                        > MAX_OBSERVATION_GAP_SECS
                }
                _ => true,
            },
        }
    }

    /// Where the first publish of a boot may take its coverage run to have
    /// started, when the records on flash reach close enough to speak for the
    /// hole in front of it. `None` means there is nothing to be continuous
    /// against, and that publish hatches its own hour.
    ///
    /// # Why a reboot is not an outage
    ///
    /// RAM starts empty, so no boot remembers the reading before its first. A
    /// first publish that hatched its hour unconditionally would hatch an hour
    /// for every ~40 s OTA restart, and the display would hedge ("~23 cups",
    /// "15 h observed") on holes the model calls continuous everywhere else:
    /// [`MAX_OBSERVATION_GAP_SECS`] is exactly the statement that one reading
    /// vouches for the quarter hour before it, and this applies the same
    /// tolerance across a reboot.
    ///
    /// The bound is [`History::newest_record_unix`] — the newest instant any
    /// replayed record was stamped with, which is the only thing this boot knows
    /// about the last one. The tolerance is [`History::observation_gap`]'s window
    /// verbatim, backstep included, so a clock that came back disagreeing is
    /// treated here exactly as it is between two publishes.
    ///
    /// The run is taken back to the start of the hour that record was written
    /// in, not merely to the record's own instant, because [`History::cover`]
    /// only clears a cell once the run reaches the
    /// cell's start, so a run beginning mid-hour would leave the reboot's hour
    /// hatched for the rest of the day and change nothing. The claim it makes is
    /// the one the pre-reboot session was making when it wrote that record — a
    /// session publishing every 300 s had covered that hour — and its blast
    /// radius is a single hour, the one the reboot happened in. It can overstate
    /// that hour only when the previous session *itself* began inside it and then
    /// rebooted; the alternative understates every reboot hour.
    fn restored_coverage(&self, unix: i64) -> Option<i64> {
        let newest = self.newest_record_unix?;
        let step = unix.saturating_sub(newest);
        (-MAX_CLOCK_BACKSTEP_SECS..=MAX_OBSERVATION_GAP_SECS)
            .contains(&step)
            .then(|| newest - time::mod_floor(newest, SECS_PER_HOUR))
    }

    /// [`History::cover`] for the first reading of a boot, whose only witness
    /// for the time before it is flash.
    fn cover_first(&mut self, now: Now) {
        let Some(unix) = now.unix else {
            return;
        };
        match self.restored_coverage(unix) {
            Some(from) => {
                self.covered_from = Some(from);
                // This publish may *clear* the cell it lands in — the restored
                // run reaches its start — but it never sets a gap bit: what
                // replay put in the bitmap is evidence from flash, and a first
                // reading observed nothing that could contradict it.
                let at = credit_instant(unix);
                if from <= at - time::mod_floor(at, SECS_PER_HOUR) {
                    self.detail.mark_observed_at(at);
                }
            }
            None => {
                self.detail.mark_gap_at(unix);
                self.covered_from = Some(unix);
            }
        }
    }

    /// Records what this reading did and did not observe.
    ///
    /// The cell a reading speaks for is the one its *interval* ended in — the
    /// same [`credit_instant`] rule its brews follow, so a reading and the
    /// delta it carries can never end up hatching one hour and counting in
    /// another.
    fn cover(&mut self, now: Now, widened: bool) {
        let Some(unix) = now.unix else {
            return;
        };
        let at = self.bucket_instant(unix);
        match (self.last_publish_unix, widened) {
            // Continuous coverage. The cell is only *fully* observed if the run
            // reaches back to its start; until then its elapsed part contains
            // time nobody watched, and it stays hatched.
            (Some(_), false) => {
                let slot = time::heatmap_slot(at);
                self.detail.touch_heat_row(slot);
                let hour = time::utc(at).hour as usize;
                let cell_start = at - time::mod_floor(at, SECS_PER_HOUR);
                let whole = self.covered_from.is_some_and(|from| from <= cell_start);
                self.detail.set_gap(slot.index as usize, hour, !whole);
            }
            // An outage, or a clock that stepped backwards: the delta is still
            // right (the counters are absolute), but nobody knows when inside
            // the span it happened, so every cell it touches — including this
            // one and the one the last reading was in — is marked unknown, and
            // a fresh coverage run starts here.
            //
            // Ordered, because the span can point either way. A backward step
            // is not an interval anybody watched *in reverse*: it is two
            // readings dated by two disagreeing clocks, and everything between
            // them was credited by whichever of the two was wrong. The raw
            // credit instant is used as the lower end rather than `at`, which
            // [`History::bucket_instant`] has clamped forward to the open
            // bucket's start — that clamp is there to keep a *delta* where its
            // record will be, and applying it here would leave the hours the
            // step reached back into looking observed.
            (Some(previous), true) => {
                let (from, to) = if previous <= at {
                    (previous, at)
                } else {
                    (credit_instant(unix), previous)
                };
                self.detail.mark_gap_range(from, to);
                self.covered_from = Some(unix);
            }
            // First reading after a clock arrival: nothing before it is known.
            (None, _) => {
                self.detail.mark_gap_at(unix);
                self.covered_from = Some(unix);
            }
        }
    }

    /// Brews since the live baseline, from the machine total where it exists
    /// and from the per-product sum where it does not.
    fn brews_since_baseline(&self, snapshot: &Snapshot) -> u32 {
        if let (Some(previous), Some(total)) = (self.live_total, snapshot.total) {
            return total.saturating_sub(previous);
        }
        snapshot
            .counters
            .iter()
            .filter_map(|&(code, count)| {
                self.live_counters
                    .get(code)
                    .map(|previous| count.saturating_sub(previous))
            })
            .fold(0u32, |a, b| a.saturating_add(b))
    }

    /// The bucket instant for a delta observed at `unix`.
    ///
    /// [`credit_instant`], clamped to the start of the interval the open bucket
    /// describes. The clamp only ever binds for a publish landing exactly on an
    /// hour tick that was processed first: those brews are already in the *next*
    /// bucket, whose record will be stamped an hour later, so crediting them to
    /// the hour that just ended would put them one hour away from where a replay
    /// of that record finds them. A one-second race inside a 300 s sampling
    /// cadence, resolved in favour of the two paths agreeing — which is the
    /// property the round-trip test locks.
    fn bucket_instant(&self, unix: i64) -> i64 {
        match self.bucket.start_unix {
            Some(start) => credit_instant(unix).max(start),
            None => credit_instant(unix),
        }
    }

    /// Appends one ticker entry and its event record, from a counter movement
    /// dated at the publish instant.
    ///
    /// `approx` is the caller's, because the two callers mean different things
    /// by it. A brew reconciled out of a counter is fuzzy always: since a
    /// watched brew is dated to the second, a brew located only to "somewhere
    /// in the last refresh interval" must not render as though it were. A care
    /// movement reaches this only when no watched end could date it (see
    /// [`History::fold_care`]), and is fuzzy when it caught up more than one
    /// operation or the interval was widened.
    fn push_event(
        &mut self,
        now: Now,
        snapshot: &Snapshot,
        batch: &mut Batch,
        code: u8,
        delta: u32,
        approx: bool,
    ) {
        self.push_movement(
            batch,
            Movement {
                code,
                delta,
                approx,
                at_unix: now.unix,
                uptime: now.uptime,
                stamp: now.stamp(),
                total: snapshot.total.or(self.live_total).unwrap_or(0),
                volume_ml: None,
                strength: None,
                timing: None,
                recipe: RecipeDetail::NONE,
                partial: false,
            },
        );
    }

    /// Appends the event of an interrupted brew that a counter says finished,
    /// and returns its estimated completion in unix time.
    ///
    /// The timing section carries the start, as the estimated completion minus
    /// the duration; a brew joined after its start has none to carry.
    fn push_interrupted(
        &mut self,
        now: Now,
        snapshot: &Snapshot,
        batch: &mut Batch,
        brew: &Interrupted,
    ) -> Option<i64> {
        let end = brew.estimated_end(snapshot.last_success.unwrap_or(now.uptime));
        let lag = i64::try_from(now.uptime.saturating_secs_since(end)).unwrap_or(0);
        let at_unix = now.unix.map(|unix| unix.saturating_sub(lag));
        if let Some(volume) = brew.volume_ml.map(u32::from) {
            self.bucket.volume_ml = self.bucket.volume_ml.saturating_add(volume);
            self.detail.volume_ml_total = self.detail.volume_ml_total.saturating_add(volume);
        }
        let duration = u16::try_from(end.saturating_secs_since(brew.started)).ok();
        self.push_movement(
            batch,
            Movement {
                code: brew.code,
                delta: 1,
                approx: true,
                at_unix,
                uptime: end,
                stamp: stamp_at(at_unix, end),
                total: snapshot.total.or(self.live_total).unwrap_or(0),
                volume_ml: brew.volume_ml,
                strength: brew.total_strength(),
                timing: (!brew.partial)
                    .then(|| BrewTiming::new(end_secs_at(at_unix, end), duration)),
                recipe: brew.recipe,
                partial: brew.partial,
            },
        );
        at_unix
    }

    /// Appends one ticker entry and its event record.
    ///
    /// The single place a movement becomes something a person sees, so that a
    /// watched brew, a catch-up and a descale cannot drift apart in how they are
    /// flagged or in what a reboot recovers of them.
    fn push_movement(&mut self, batch: &mut Batch, movement: Movement) {
        let delta = u8::try_from(movement.delta).unwrap_or(u8::MAX);
        self.detail.ticker.push_ordered(
            TickerEntry {
                at_unix: movement.at_unix,
                uptime: movement.uptime,
                code: movement.code,
                delta,
                approx: movement.approx,
                volume_ml: movement.volume_ml,
                strength_half_beans: TickerEntry::code_of(movement.strength),
            },
            TickerEntry::dated_before,
        );
        let mut event = Event::new(
            movement.stamp,
            self.boot_id,
            movement.total,
            ProductDelta::new(movement.code, delta),
        )
        .with_brew_detail(movement.volume_ml, movement.strength)
        .with_recipe(movement.recipe);
        if let Some(timing) = movement.timing {
            event = event.with_timing(timing);
        }
        if movement.approx {
            event = event.approx();
        }
        if movement.partial {
            event = event.partial();
        }
        // Past [`MAX_EVENTS_PER_PUBLISH`] there is no room in the batch, and
        // the record is lost — the ticker entry above is not, so the movement
        // is still shown, it just will not survive a reboot. Counted rather
        // than silent, like every other overflow here ([`CounterSet::dropped`],
        // [`DeltaSet::dropped`], [`History::push_deferred`]).
        if batch.events.push(event).is_err() {
            self.detail.dropped_events = self.detail.dropped_events.saturating_add(1);
        }
    }

    /// Credits `brews` to the bucket containing `at`.
    ///
    /// `at` is always a [`credit_instant`], never a raw timestamp: the caller
    /// has already resolved the interval its delta covers into the bucket that
    /// interval ended in. Both callers — the live publish path and replay —
    /// arrive here through that one rule, which is what keeps a live heatmap and
    /// a replayed one the same heatmap.
    fn credit(&mut self, at: i64, brews: u32) {
        if brews == 0 {
            return;
        }
        let slot = time::heatmap_slot(at);
        // A row that already holds a later year is not this record's to write.
        if !self.detail.touch_heat_row(slot) {
            return;
        }
        let hour = time::utc(at).hour as usize;
        let cell = &mut self.detail.heatmap[slot.index as usize][hour];
        *cell = cell.saturating_add(u8::try_from(brews).unwrap_or(u8::MAX));

        let local = time::local(at);
        let local_day = local_day_number(at);
        let Some(index) = self.detail.touch_daily_slot(local_day) else {
            return;
        };
        let day_total =
            self.detail.daily[index].saturating_add(u16::try_from(brews).unwrap_or(u16::MAX));
        self.detail.daily[index] = day_total;

        let weekday = usize::from(local.weekday() - 1);
        let typical = &mut self.detail.typical[weekday][local.hour as usize];
        *typical = typical.saturating_add(u16::try_from(brews).unwrap_or(u16::MAX));

        // Records and streaks, both in local days.
        match self.detail.records.last_active_day {
            Some(last) if last == local_day => {}
            Some(last) if last + 1 == local_day => {
                self.detail.records.streak = self.detail.records.streak.saturating_add(1);
                self.detail.records.last_active_day = Some(local_day);
            }
            _ => {
                self.detail.records.streak = 1;
                self.detail.records.last_active_day = Some(local_day);
            }
        }
        self.detail.records.longest_streak = self
            .detail
            .records
            .longest_streak
            .max(self.detail.records.streak);
    }

    /// Diffs the maintenance counters, remembers where each kind last moved, and
    /// turns the movements a person made into ticker events.
    ///
    /// Two rules, and they are not the same rule:
    ///
    /// * Across a [`Accepted::Discontinuity`] nothing is *comparable* — the new
    ///   numbers belong to another machine — so the counters are stored and
    ///   nothing is concluded from the difference.
    /// * Events come only from differencing two maintenance readings this boot
    ///   took. The first reading of a boot is compared
    ///   with the counters restored from the newest baseline on flash, and that
    ///   baseline can predate care events also on flash. So no event is emitted
    ///   there. The state does follow the counter, since a descale performed
    ///   while the bridge was down is real and "cups since the last descale"
    ///   would otherwise measure from the wrong place for months. A kind whose
    ///   replayed care event is no older than that baseline keeps the event's
    ///   instant and total, because the event already accounts for the step.
    ///
    /// A movement of exactly one with a watched end of its kind
    /// ([`History::on_care_done`]) later than the previous maintenance read is
    /// that programme: it is dated at the watched end and is exact whatever the
    /// interval. Any other movement is dated at the publish and is fuzzy when it
    /// caught up more than one operation or when any publish interval since the
    /// previous maintenance read was widened.
    fn fold_care(
        &mut self,
        now: Now,
        snapshot: &Snapshot,
        widened: bool,
        outcome: Accepted,
        batch: &mut Batch,
    ) {
        let comparable = outcome == Accepted::Normal;
        let events = comparable && self.seeded && self.care_read;
        if !events {
            self.care_done = [None; WATCHED_CARE.len()];
        }
        let stale = self.care_widened || widened;
        let now_secs = now.uptime.as_secs();
        for slot in &mut self.care_done {
            if slot.is_some_and(|done| {
                now_secs.saturating_sub(u64::from(done.at_secs)) > CARE_DONE_MAX_AGE_SECS
            }) {
                *slot = None;
            }
        }

        let Some(care) = snapshot.care else {
            self.care_widened = stale;
            return;
        };
        let previous = self.live_care;
        let previous_at = self.live_care_at;
        let first = !self.care_read;
        let read_at = snapshot
            .care_at
            .map(|at| u32::try_from(at.as_secs()).unwrap_or(u32::MAX));
        // A publish can carry a maintenance read an earlier publish already
        // folded, and the widened intervals since that read still apply to it.
        let fresh = read_at.is_none() || read_at != previous_at || first;
        self.care_widened = stale && !fresh;
        // Written before the loop: `push_event` reads the live total, and a care
        // event's absolute total is what "cups since the last descale" is
        // measured from after the next reboot.
        self.live_care = Some(care);
        self.live_care_at = read_at;
        self.care_read = true;

        for (i, &count) in care.iter().enumerate() {
            self.detail.care[i].count = count;
            let slot = WATCHED_CARE.iter().position(|&k| k == i);
            let watched = slot.and_then(|s| self.care_done[s].take());
            let delta = match previous.map(|p| p[i]).filter(|_| comparable) {
                // Saturating, so a counter that went *backwards* is not a
                // maintenance operation either — it is a number from somewhere
                // else.
                Some(previous) => u32::from(count.saturating_sub(previous)),
                None => 0,
            };
            if delta == 0 {
                if let (Some(s), Some(done)) = (slot, watched)
                    && read_at.is_none_or(|read| read < done.at_secs)
                {
                    self.care_done[s] = Some(done);
                }
                continue;
            }
            if delta > MAX_PLAUSIBLE_COUNTER_DELTA {
                // The same refusal the products get, and for a stronger
                // reason: nothing here is a countdown that may be reset by a
                // number nobody believes. A descale that never happened would
                // move "cups since the last descale" to zero and hold it
                // wrong for months, which is longer than any other lie this
                // module can tell. The absolute count still follows the
                // machine (set above) — it is the *conclusion* that is
                // withheld.
                self.detail.implausible_deltas = self.detail.implausible_deltas.saturating_add(1);
                continue;
            }
            let watched = watched.filter(|done| {
                delta == 1 && previous_at.is_none_or(|previous| done.at_secs > previous)
            });
            let state = &mut self.detail.care[i];
            let replayed = self
                .restored_care_minute
                .zip(state.at_unix)
                .is_some_and(|(minute, at)| at >= i64::from(minute) * 60);
            if first && replayed {
                continue;
            }
            state.moved = true;
            state.total_then = snapshot.total.unwrap_or(state.total_then);
            state.at_unix = match watched {
                Some(done) => done.instant().0,
                None => now.unix,
            };

            if !events || !CARE_KIND_IS_EVENT[i] {
                // The countdown still moves; only the ticker line is withheld.
                continue;
            }
            // Unwrap-free: `i` indexes an array of exactly CARE_KINDS entries.
            let Some(code) = care_code(i) else {
                continue;
            };
            match watched {
                Some(done) => {
                    let (at_unix, uptime) = done.instant();
                    self.push_movement(
                        batch,
                        Movement {
                            code,
                            delta,
                            approx: false,
                            at_unix,
                            uptime,
                            stamp: stamp_at(at_unix, uptime),
                            total: snapshot.total.or(self.live_total).unwrap_or(0),
                            volume_ml: None,
                            strength: None,
                            timing: None,
                            recipe: RecipeDetail::NONE,
                            partial: false,
                        },
                    );
                }
                None => self.push_event(now, snapshot, batch, code, delta, stale || delta > 1),
            }
        }
    }

    /// Replaces the live baselines with the snapshot's counters.
    fn rebaseline(&mut self, now: Now, snapshot: &Snapshot) {
        self.live_total = snapshot.total.or(self.live_total);
        self.live_counters.replace_from(&snapshot.counters);
        self.seeded = true;
        self.last_publish_unix = now.unix;
        self.last_publish_uptime = Some(now.uptime);
        if let Some(machine) = snapshot.machine {
            self.machine_serial = Some(machine.serial);
        }
    }
}

impl Default for History {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CARE_DONE_MAX_AGE_SECS, CARE_KIND_IS_EVENT, CLEANING_KIND, DESCALING_KIND, History,
        MAX_CLOCK_BACKSTEP_SECS, MAX_EVENTS_PER_PUBLISH, MAX_OBSERVATION_GAP_SECS, TICKER_LEN,
        UNRECONCILED, WATCHED_CARE,
    };
    use crate::brew::Brew;
    use crate::care;
    use crate::clock::Uptime;
    use crate::event::{BrewEvent, BrewSource};
    use crate::history::testing::{
        Bridge, COFFEE, DOPPIO, ESPRESSO, HOTWATER, RISTRETTO, START_TOTAL, care_events,
        care_lines, replay_care_baseline, replay_into, round_trip, utc_at,
    };
    use crate::history::{Batch, Detail, Now, Precision, Summary, TickerEntry};
    use crate::record::{
        Baseline, Event, Flags, ProductDelta, RecipeDetail, Record, RecordView, Ring,
        STRENGTH_UNKNOWN, Stamp, VERSION, care_code, care_kind, is_care_code,
    };
    use crate::snapshot::{Accepted, Snapshot};
    use crate::time::{SECS_PER_DAY, SECS_PER_HOUR, is_local_midnight, local_day_number};

    /// The RAM aggregates are budgeted at ~18 KiB. This is the tripwire for that
    /// budget creeping: a wider window or a fatter entry has to be a decision,
    /// not an accident.
    #[test]
    fn the_aggregate_stays_inside_its_budget() {
        let detail = core::mem::size_of::<Detail>();
        let history = core::mem::size_of::<History>();
        let summary = core::mem::size_of::<Summary>();

        // `TickerEntry`'s volume and strength and `HourWindow`'s volume sit in
        // padding those types already had; see the entry's own ceiling below.
        assert_eq!(detail, 16_808, "Detail is no longer 16 808 B");

        // [`TICKER_LEN`] of these are inside that `Detail`, so a byte here is
        // eight there: `Option<i64>` (16) + `Uptime` (8) fill two words and leave an
        // eight-byte tail, in which `Option<u16>` (4) + `code` + `delta` +
        // `approx` + `strength_half_beans` (4) fit exactly. That last byte was
        // the only one left, which is why the strength is a sentinel `u8`
        // instead of an `Option<u8>` (see [`TickerEntry::strength_half_beans`]);
        // anything wider than the tail rounds the entry to 40 bytes.
        assert_eq!(
            core::mem::size_of::<TickerEntry>(),
            32,
            "TickerEntry grew past its tail; eight of these live in Detail"
        );
        // ~900 B above the aggregate itself is replay scaffolding — the
        // duplicate-suppression window, the boot anchors and the deferred
        // records — all of it fixed-size and all of it dead once
        // `finish_replay` has run. Kept in the same struct rather than handed
        // in per call because the firmware has exactly one of these, in `.bss`.
        // The reconciliation ring is why [`Unreconciled`] stores whole seconds
        // rather than an `Uptime`: sixteen of the wider entry would put this
        // over the budget below on its own, and the comparison it exists for is
        // only accurate to the several seconds a statistics handshake takes.
        assert_eq!(history, 18_432, "History is no longer 18 432 B");
        assert!(history <= 18 * 1024, "History is over its 18 KiB budget");

        // The Summary crosses a critical section on every republish and is
        // cloned out of one on every scrape, so it is the size that actually
        // costs interrupt latency. `volume_today_ml` costs a full eight bytes
        // here (no four-byte hole left), against the 1.4 KiB per-day array the
        // same figure would cost in `Detail`.
        assert_eq!(summary, 136);
        assert!(summary <= 200, "Summary is over its 200 B budget");

        // The batch is returned by value from every step, so it lands on the
        // history task's stack.
        assert!(core::mem::size_of::<Batch>() <= 1024);

        // The const initialiser has to be all-zero, or the linker puts these
        // ~18 KiB in `.data`: 18 KiB of flash image and a memcpy before `main`,
        // for a value that means "nothing is known yet". Measured on the
        // firmware: `b` (bss) with this, `d` (data) without.
        let fresh = Detail::new();
        assert!(fresh.observed.iter().all(|&b| b == 0));
        assert!(fresh.heat_epoch.iter().all(|&e| e == 0));
        assert!(fresh.daily_epoch.iter().all(|&e| e == 0));
        assert!(fresh.heatmap.iter().flatten().all(|&c| c == 0));
    }

    /// Monday 2026-02-02, CET (UTC+1): eight coffees between 08:00 and 17:00
    /// local, seen through the 300 s background cadence.
    #[test]
    fn an_office_day() {
        // Local midnight is 23:00 UTC the day before; start the bridge there so
        // the whole local day is covered.
        let midnight = utc_at(2026, 2, 1, 23, 0);
        assert!(is_local_midnight(midnight));
        let mut bridge = Bridge::new(midnight);
        bridge.refresh(); // seeds the baseline, credits nothing

        // (local hour, local minute, product)
        let script = [
            (8u8, 17u8, ESPRESSO),
            (8, 22, COFFEE),
            (9, 7, ESPRESSO),
            (10, 33, RISTRETTO),
            (12, 47, COFFEE),
            (13, 2, ESPRESSO),
            (15, 23, ESPRESSO),
            (16, 12, COFFEE),
        ];
        for (hour, minute, code) in script {
            // Local = UTC+1 in February.
            let brewed_at = utc_at(2026, 2, 2, hour - 1, minute);
            bridge.poll_until(brewed_at);
            bridge.machine.brew(code);
        }
        // Through to a minute before the end of the local day.
        bridge.poll_until(midnight + SECS_PER_DAY - 60);

        let summary = bridge.summary();
        assert_eq!(summary.today, Some(8));
        assert_eq!(summary.this_week, Some(8), "Monday: the week is one day");
        assert!(summary.connected);
        assert!(summary.time_synced);
        assert_eq!(summary.current_streak, 1);
        assert!(!summary.epoch_uncertain);

        // The heatmap is UTC-keyed: 08:17 and 08:22 local are both 07:xx UTC.
        assert_eq!(bridge.cell(utc_at(2026, 2, 2, 7, 0)), Some(2));
        assert_eq!(bridge.cell(utc_at(2026, 2, 2, 8, 0)), Some(1));
        assert_eq!(bridge.cell(utc_at(2026, 2, 2, 9, 0)), Some(1));
        assert_eq!(bridge.cell(utc_at(2026, 2, 2, 11, 0)), Some(1));
        assert_eq!(bridge.cell(utc_at(2026, 2, 2, 12, 0)), Some(1));
        assert_eq!(bridge.cell(utc_at(2026, 2, 2, 14, 0)), Some(1));
        assert_eq!(bridge.cell(utc_at(2026, 2, 2, 15, 0)), Some(1));
        // A quiet hour is a real, measured zero — not a gap.
        assert_eq!(bridge.cell(utc_at(2026, 2, 2, 10, 0)), Some(0));
        assert!(!bridge.gap(utc_at(2026, 2, 2, 10, 0)));

        // The session started exactly on the hour and never missed a refresh,
        // so every hour of the day is a measurement rather than a guess.
        assert!(!bridge.gap(midnight));
        assert_eq!(summary.gap_hours_today, 0);
        assert_eq!(summary.observed_hours_today, 24);

        // The typical week has the day in it, keyed by *local* weekday/hour.
        {
            let detail = bridge.history.detail();
            assert_eq!(detail.typical(0, 8), 2, "Monday 08:00 local");
            assert_eq!(detail.typical(0, 13), 1);
            assert_eq!(detail.peak_hour(), Some((8, 2)));
            assert_eq!(detail.weeks_seen(), 1);
        }

        // Every hour with fresh data produced exactly one hourly record; the
        // daily baseline waits for the *next* local midnight.
        assert_eq!(bridge.hourly.len(), 23);
        assert!(bridge.baselines.is_empty());
        bridge.poll_until(midnight + SECS_PER_DAY + 60);
        assert_eq!(bridge.hourly.len(), 24);
        assert_eq!(bridge.baselines.len(), 1);
        assert_eq!(
            bridge.summary().today,
            Some(0),
            "a day whose start was watched is a measured zero"
        );
        assert!(bridge.baselines[0].flags.contains(Flags::TIME_VALID));
        assert!(!bridge.baselines[0].flags.contains(Flags::EPOCH_BREAK));
        assert_eq!(bridge.baselines[0].total, START_TOTAL + 8);
        assert_eq!(bridge.baselines[0].version, VERSION);
        assert_eq!(bridge.baselines[0].boot_id, 0x0123);

        // ... and eight single-cup events, every one of them approximate: this
        // day was reconstructed from counter deltas alone (nothing called
        // `on_brew`), so each cup is located only to the refresh interval that
        // caught it. That is what tells this history apart from one watched
        // happening, and no display may present the two the same way.
        assert_eq!(bridge.events.len(), 8);
        assert!(
            bridge
                .events
                .iter()
                .all(|e| e.entry.delta == 1 && e.prefix.flags.contains(Flags::APPROX))
        );
        assert!(
            bridge
                .events
                .iter()
                .all(|e| e.volume_ml.is_none() && e.strength.is_none()),
            "a counter delta measures nothing"
        );
        assert_eq!(
            bridge
                .events
                .iter()
                .filter(|e| e.entry.code == ESPRESSO)
                .count(),
            4
        );

        // The ticker holds the last eight, oldest first.
        let ticker: std::vec::Vec<_> = bridge.history.detail().ticker().copied().collect();
        assert_eq!(ticker.len(), TICKER_LEN);
        assert_eq!(ticker.last().unwrap().code, COFFEE);
        assert!(ticker.iter().all(|t| t.approx && t.delta == 1));
        assert_eq!(summary.brews_live, 0, "nothing was watched happening");
        assert_eq!(summary.brews_synthetic, 8);
        assert_eq!(summary.volume_ml_total, 0);
        assert_eq!(summary.live_excess, 0);
        assert!(ticker.windows(2).all(|w| w[0].at_unix <= w[1].at_unix));
    }

    /// The first publish of a session establishes the baseline and nothing
    /// else. Differencing a lifetime counter against zero would fabricate five
    /// thousand coffees in one hour, and the plausibility ceiling would then
    /// have to clean up after it.
    #[test]
    fn the_first_publish_seeds_rather_than_counts() {
        // Seven minutes past the hour: the hour is only partly seen, which is
        // exactly the case a cleared gap bit would lie about.
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 9, 7));
        bridge.refresh();

        let summary = bridge.summary();
        assert_eq!(summary.today, None, "absent, not zero");
        assert_eq!(bridge.cell(utc_at(2026, 2, 2, 9, 0)), Some(0));
        assert!(
            bridge.gap(utc_at(2026, 2, 2, 9, 0)),
            "the hour is only partly seen"
        );
        assert!(bridge.events.is_empty());
        assert_eq!(bridge.history.detail().implausible_buckets(), 0);
        assert_eq!(bridge.history.generation(), 1);

        // The second refresh is the first that can count anything.
        bridge.machine.brew(ESPRESSO);
        bridge.advance(300);
        bridge.refresh();
        assert_eq!(bridge.summary().today, Some(1));
        assert_eq!(bridge.events.len(), 1);
        // ... and the hour stays hatched, because its first seven minutes
        // still were not watched.
        assert!(bridge.gap(utc_at(2026, 2, 2, 9, 0)));
        assert!(!bridge.gap(utc_at(2026, 2, 2, 10, 0)) || bridge.summary().today == Some(1));
    }

    /// The primary path, and the invariant the whole arrangement stands on: a
    /// brew that was watched happening is credited once, at its own instant, and
    /// the counter delta that reports the same brew a few minutes later adds
    /// nothing.
    #[test]
    fn a_watched_brew_is_counted_once_and_not_again_by_its_counter() {
        let midnight = utc_at(2026, 2, 1, 23, 0);
        let mut bridge = Bridge::new(midnight);
        bridge.refresh(); // seeds

        bridge.advance(300);
        bridge.live_brew(ESPRESSO);
        let brewed_at = bridge.now;

        // Credited on the spot, dated to the second, with its volume.
        let summary = bridge.summary();
        assert_eq!(summary.today, Some(1));
        assert_eq!((summary.brews_live, summary.brews_synthetic), (1, 0));
        assert_eq!(summary.volume_ml_total, 115);
        assert_eq!(bridge.cell(midnight), Some(1));
        assert_eq!(bridge.events.len(), 1);
        let entry = *bridge.history.detail().ticker().last().unwrap();
        assert_eq!(
            (entry.code, entry.delta, entry.approx, entry.volume_ml),
            (ESPRESSO, 1, false, Some(115)),
            "a watched brew is a measurement, not a hedge"
        );
        assert_eq!(entry.at_unix, Some(brewed_at));

        // The refresh that follows finds the counter one higher, and that one is
        // this cup. Nothing may be credited for it a second time.
        bridge.advance(300);
        bridge.refresh();
        let summary = bridge.summary();
        assert_eq!(summary.today, Some(1), "the delta is the same cup");
        assert_eq!((summary.brews_live, summary.brews_synthetic), (1, 0));
        assert_eq!(summary.live_excess, 0);
        assert_eq!(bridge.events.len(), 1, "no second event record");
        assert_eq!(bridge.history.detail().ticker().count(), 1);
        assert_eq!(bridge.cell(midnight), Some(1));

        // The event record carries what was measured, and survives the codec.
        let event = *bridge.events.last().unwrap();
        assert_eq!(event.volume_ml, Some(115));
        assert_eq!(event.strength, Some(8));
        assert!(!event.prefix.flags.contains(Flags::APPROX));
        let mut buf = [0u8; crate::record::MAX_LEN];
        let used = Record::Event(event).encode(&mut buf).unwrap();
        let view = RecordView::decode(&buf[..used]).unwrap();
        assert_eq!(view.brew_volume_ml(), Some(115));
    }

    /// A brew nobody watched is still counted, because the counters are
    /// absolute — but it is counted as what it is: an event at the publish
    /// instant, flagged approximate, with no quantities behind it.
    #[test]
    fn a_brew_nobody_watched_becomes_a_synthetic_event() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        bridge.refresh();

        bridge.advance(300);
        bridge.machine.brew(ESPRESSO); // the bridge was not looking
        bridge.advance(300);
        bridge.refresh();

        let summary = bridge.summary();
        assert_eq!(summary.today, Some(1));
        assert_eq!((summary.brews_live, summary.brews_synthetic), (0, 1));
        assert_eq!(summary.volume_ml_total, 0, "nothing measured it");
        assert_eq!(summary.live_excess, 0);

        let entry = *bridge.history.detail().ticker().last().unwrap();
        assert_eq!(
            (entry.code, entry.delta, entry.approx, entry.volume_ml),
            (ESPRESSO, 1, true, None)
        );
        assert_eq!(
            entry.at_unix,
            Some(bridge.now),
            "credited where it was found out about, not where it happened"
        );
        assert_eq!(bridge.events.len(), 1);
        let event = *bridge.events.last().unwrap();
        assert!(event.prefix.flags.contains(Flags::APPROX));
        assert_eq!((event.volume_ml, event.strength), (None, None));
    }

    /// One cup watched, two cups counted: exactly one synthetic event, whichever
    /// product the missed one was.
    #[test]
    fn a_counter_delta_beyond_what_was_watched_leaves_exactly_one_synthetic() {
        // A different product: the deltas are told apart per counter.
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        bridge.refresh();
        bridge.advance(300);
        bridge.live_brew(ESPRESSO);
        bridge.machine.brew(COFFEE);
        bridge.advance(300);
        bridge.refresh();

        let summary = bridge.summary();
        assert_eq!(summary.today, Some(2));
        assert_eq!((summary.brews_live, summary.brews_synthetic), (1, 1));
        assert_eq!(bridge.events.len(), 2);
        assert_eq!(bridge.events[1].entry, ProductDelta::new(COFFEE, 1));
        assert!(bridge.events[1].prefix.flags.contains(Flags::APPROX));

        // The same product, which is the case a per-product tally is needed
        // for: the counter says two espressos and one of them was watched.
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        bridge.refresh();
        bridge.advance(300);
        bridge.live_brew(ESPRESSO);
        bridge.machine.brew(ESPRESSO);
        bridge.advance(300);
        bridge.refresh();

        let summary = bridge.summary();
        assert_eq!(summary.today, Some(2));
        assert_eq!((summary.brews_live, summary.brews_synthetic), (1, 1));
        assert_eq!(summary.live_excess, 0);
        assert_eq!(bridge.events.len(), 2);
        assert_eq!(bridge.events[1].entry, ProductDelta::new(ESPRESSO, 1));
    }

    /// A brew that completes *after* the counters were read is not in that blob,
    /// so it must not be subtracted from that blob's delta — it has to roll into
    /// the next window instead. Subtracting it early would drop the queue entry
    /// and let the next delta credit the same cup a second time.
    #[test]
    fn a_brew_completing_after_the_counter_read_waits_for_the_next_round() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        bridge.refresh();

        // The statistics handshake starts: the blob is read here, with nothing
        // new in it.
        bridge.advance(300);
        let blob = bridge.machine.blob();
        let read_at = bridge.now;

        // The button is pressed while the handshake is still running.
        bridge.advance(2);
        bridge.live_brew(ESPRESSO);

        // The read lands six seconds later. It cannot possibly contain the cup.
        bridge.advance(6);
        bridge.publish_read_at(blob, read_at);

        let summary = bridge.summary();
        assert_eq!(summary.today, Some(1), "the live credit, and only it");
        assert_eq!((summary.brews_live, summary.brews_synthetic), (1, 0));
        assert_eq!(
            summary.live_excess, 0,
            "a brew the read predates is not a counter that disagrees"
        );
        assert_eq!(bridge.events.len(), 1);

        // The next read does contain it, and now the subtraction happens.
        bridge.advance(300);
        bridge.refresh();
        let summary = bridge.summary();
        assert_eq!(summary.today, Some(1), "still one cup, not two");
        assert_eq!((summary.brews_live, summary.brews_synthetic), (1, 0));
        assert_eq!(summary.live_excess, 0);
        assert_eq!(bridge.events.len(), 1);
    }

    /// The link drops mid-pour and the counter rises by one: one event, with the
    /// volume, strength and start that were seen.
    #[test]
    fn an_interrupted_brew_fills_the_event_its_counter_reveals() {
        let start = utc_at(2026, 2, 2, 8, 0);
        let mut bridge = Bridge::new(start);
        bridge.refresh();
        bridge.advance(300);
        let started = bridge.now;
        bridge.interrupted_brew(COFFEE);
        // The first read of the next session comes before the counter moved.
        bridge.advance(30);
        bridge.refresh();
        assert!(bridge.events.is_empty() && bridge.interrupted.is_some());

        bridge.machine.brew(COFFEE);
        bridge.advance(300);
        bridge.refresh();
        assert_eq!(bridge.interrupted, None);
        assert_eq!(bridge.events.len(), 1);
        let event = bridge.events[0];
        assert_eq!(event.entry, ProductDelta::new(COFFEE, 1));
        assert!(event.prefix.flags.contains(Flags::APPROX));
        assert_eq!((event.volume_ml, event.strength), (Some(115), Some(8)));
        assert_eq!(event.recipe, RecipeDetail::new(0x08, 115));
        let timing = event.timing.expect("the start is known");
        assert_eq!(
            i64::from(event.prefix.time) * 60 + i64::from(timing.start_offset_secs().unwrap()),
            started
        );
        assert_eq!(timing.duration_secs(), Some(35));

        let summary = bridge.summary();
        assert_eq!((summary.brews_live, summary.brews_synthetic), (0, 1));
        assert_eq!((summary.today, summary.volume_ml_total), (Some(1), 115));

        // Nothing is left to count.
        bridge.advance(300);
        bridge.refresh();
        assert_eq!(bridge.events.len(), 1);
    }

    /// Joined while pouring and then cut: neither end is known, so the event has
    /// no timing and says it is partial.
    #[test]
    fn an_interrupted_brew_joined_midway_has_no_start_to_give() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        bridge.refresh();
        bridge.advance(300);
        bridge.interrupted_brew_first_seen(0x3c, COFFEE);
        bridge.machine.brew(COFFEE);
        bridge.advance(60);
        bridge.refresh();
        let event = bridge.events[0];
        assert!(
            event
                .prefix
                .flags
                .contains(Flags::PARTIAL.with(Flags::APPROX))
        );
        assert_eq!((event.volume_ml, event.timing), (Some(115), None));
    }

    /// The brew survived the drop and was watched to its end: the counter that
    /// reports it finds it credited already.
    #[test]
    fn a_resumed_brew_is_counted_once() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        bridge.refresh();
        bridge.advance(300);
        bridge.interrupted_brew(COFFEE);
        // Even with the slot still held, a watched brew accounts for the delta.
        bridge.advance(30);
        bridge.live_brew(COFFEE);
        bridge.advance(60);
        bridge.refresh();
        assert_eq!(bridge.events.len(), 1);
        assert!(!bridge.events[0].prefix.flags.contains(Flags::APPROX));
        let summary = bridge.summary();
        assert_eq!((summary.brews_live, summary.brews_synthetic), (1, 0));
    }

    /// Another product, several unexplained brews, or a brew too old: the event
    /// says only what the counter does.
    #[test]
    fn an_interrupted_brew_fills_nothing_it_does_not_explain() {
        for (brewed, wait) in [
            (&[ESPRESSO][..], 60),
            (&[COFFEE, COFFEE][..], 60),
            (&[COFFEE][..], 700),
        ] {
            let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
            bridge.refresh();
            bridge.advance(300);
            bridge.interrupted_brew(COFFEE);
            for &code in brewed {
                bridge.machine.brew(code);
            }
            bridge.advance(wait);
            bridge.refresh();
            assert_eq!(bridge.events.len(), 1);
            let event = bridge.events[0];
            assert_eq!((event.volume_ml, event.timing), (None, None));
            assert_eq!(bridge.summary().today, Some(brewed.len() as _));
        }
    }

    /// An interrupted brew found after local midnight, dated before the baseline
    /// record that lacks it: the heatmap agrees with what a reboot replays, and
    /// the reboot does not count the brew again.
    #[test]
    fn an_interrupted_brew_found_after_midnight_survives_a_reboot_once() {
        let midnight = utc_at(2026, 2, 1, 23, 0);
        let mut bridge = Bridge::new(midnight - 3600);
        bridge.refresh();
        bridge.poll_until(midnight - 60);
        bridge.interrupted_brew(COFFEE);
        bridge.machine.brew(COFFEE);
        bridge.advance(120);
        assert_eq!(bridge.baselines.len(), 1);
        bridge.refresh();
        let entry = *bridge.history.detail().ticker().last().unwrap();
        assert_eq!(entry.at_unix, Some(midnight - 60 + 35));

        let mut early = bridge.reboot(bridge.now + 60);
        early.refresh();
        assert!(early.events.is_empty(), "the event is on flash already");
        assert_eq!(early.summary().brews_synthetic, 0);

        bridge.poll_until(midnight + 3600);
        let next = bridge.reboot(bridge.now + 60);
        for hour in [midnight - 3600, midnight] {
            assert_eq!(next.cell(hour), bridge.cell(hour));
        }
    }

    /// A brew that completed seconds before the read landed, and that the machine
    /// had not committed yet: it waits for the next read, and does not hide
    /// another product's unwatched brew from this one.
    #[test]
    fn a_brew_the_read_just_missed_is_not_counted_twice() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        bridge.refresh();
        bridge.advance(300);
        bridge.machine.brew(COFFEE);
        let blob = bridge.machine.blob();
        bridge.live_brew(ESPRESSO);
        bridge.advance(6);
        bridge.publish_read_at(blob, bridge.now);
        let summary = bridge.summary();
        assert_eq!((summary.brews_live, summary.brews_synthetic), (1, 1));
        assert_eq!((summary.today, summary.live_excess), (Some(2), 0));

        bridge.advance(300);
        bridge.refresh();
        let summary = bridge.summary();
        assert_eq!((summary.brews_live, summary.brews_synthetic), (1, 1));
        assert_eq!((summary.today, summary.live_excess), (Some(2), 0));
        assert_eq!(bridge.events.len(), 2);
    }

    /// The machine's counter does not move for a brew this device watched from
    /// grind to terminal payload. Nothing goes negative and nothing is
    /// un-credited — the brew was observed — but the disagreement is counted,
    /// because it is the signal that the live path is crediting something the
    /// machine does not consider a brew.
    #[test]
    fn a_counter_that_never_moved_counts_a_live_excess() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        bridge.refresh();

        bridge.advance(300);
        bridge.observe_brew(ESPRESSO, Some(115));
        assert_eq!(bridge.summary().today, Some(1));

        bridge.advance(300);
        bridge.refresh();

        let summary = bridge.summary();
        assert_eq!(summary.live_excess, 1);
        assert_eq!(summary.today, Some(1), "neither doubled nor withdrawn");
        assert_eq!((summary.brews_live, summary.brews_synthetic), (1, 0));
        assert_eq!(bridge.events.len(), 1);
        assert!(
            !summary.epoch_uncertain,
            "a disagreement is not a broken epoch"
        );

        // The baselines are intact: the very next real brew is one cup.
        bridge.advance(300);
        bridge.live_brew(COFFEE);
        bridge.advance(300);
        bridge.refresh();
        let summary = bridge.summary();
        assert_eq!(summary.today, Some(2));
        assert_eq!(summary.live_excess, 1, "not one per refresh from now on");
        assert_eq!((summary.brews_live, summary.brews_synthetic), (2, 0));
    }

    /// The two moments a baseline is (re-)seeded from absolute counters, both of
    /// which already include whatever was queued: the queue is dropped, and
    /// nothing is synthesised out of the re-seeding.
    #[test]
    fn seeding_and_a_discontinuity_clear_the_queue_without_synthesising() {
        // Seeding: a brew watched while the first statistics handshake was still
        // running is inside the counters the seed records.
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        bridge.live_brew(ESPRESSO);
        bridge.refresh();

        let summary = bridge.summary();
        assert_eq!(summary.today, Some(1));
        assert_eq!((summary.brews_live, summary.brews_synthetic), (1, 0));
        assert_eq!(bridge.events.len(), 1, "the live event, and no seed events");

        // ... and the publish after it has nothing left to reconcile either way.
        bridge.advance(300);
        bridge.refresh();
        let summary = bridge.summary();
        assert_eq!(summary.today, Some(1));
        assert_eq!(summary.brews_synthetic, 0);
        assert_eq!(summary.live_excess, 0);

        // A machine swap: the loaner's counters are not comparable with
        // anything, so a queued brew has no delta left to be subtracted from.
        bridge.advance(300);
        bridge.live_brew(COFFEE);
        assert_eq!(bridge.summary().today, Some(2));

        bridge.machine.total = 12;
        bridge.machine.counters = std::vec![(RISTRETTO, 4), (ESPRESSO, 8), (COFFEE, 0)];
        for _ in 0..4 {
            bridge.advance(300);
            bridge.refresh();
        }
        assert_eq!(bridge.rejected, 3, "three rejects, then the escape hatch");
        let summary = bridge.summary();
        assert_eq!(summary.today, Some(2), "the swap credits nothing");
        assert_eq!(summary.brews_synthetic, 0);
        assert_eq!(summary.live_excess, 0);
        assert_eq!(bridge.events.len(), 2);

        // The new machine counts from its own baseline, and reconciliation
        // works again immediately.
        bridge.advance(300);
        bridge.live_brew(ESPRESSO);
        bridge.advance(300);
        bridge.refresh();
        let summary = bridge.summary();
        assert_eq!((summary.brews_live, summary.brews_synthetic), (3, 0));
        assert_eq!(summary.live_excess, 0);
    }

    /// A morning rush with the refresh wedged: more brews are watched than the
    /// reconciliation queue can hold. What is evicted cannot be subtracted, so
    /// the counter reports it again and it is credited a second time — visibly,
    /// as an approximate synthetic event, and counted. Over-reporting a count
    /// this way is the honest failure: the alternative is subtracting an entry
    /// twice, which loses a brew.
    #[test]
    fn a_full_reconciliation_queue_over_reports_rather_than_losing_a_brew() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        bridge.refresh();

        let overflow = 2;
        for _ in 0..UNRECONCILED + overflow {
            bridge.advance(10);
            bridge.live_brew(ESPRESSO);
        }
        let watched = (UNRECONCILED + overflow) as u16;
        assert_eq!(bridge.summary().today, Some(watched));
        assert_eq!(
            bridge.history.detail().unreconciled_dropped(),
            overflow as u32
        );

        bridge.advance(300);
        bridge.refresh();

        let summary = bridge.summary();
        assert_eq!(summary.brews_live, u32::from(watched));
        assert_eq!(
            summary.brews_synthetic, overflow as u32,
            "the evicted entries come back as catch-ups"
        );
        assert_eq!(summary.today, Some(watched + overflow as u16));
        assert_eq!(summary.live_excess, 0, "nothing was subtracted twice");
        assert_eq!(
            bridge.history.detail().unreconciled_dropped(),
            overflow as u32,
            "the eviction is counted once, at the eviction"
        );
    }

    /// Volume is surfaced everywhere the brew count is, and stays a *lower*
    /// bound: only the watched brews measured one.
    #[test]
    fn measured_volume_reaches_the_window_the_summary_and_the_ticker() {
        let midnight = utc_at(2026, 2, 1, 23, 0);
        let mut bridge = Bridge::new(midnight);
        bridge.refresh();

        bridge.advance(300);
        bridge.live_brew_of(COFFEE, Some(115));
        bridge.advance(300);
        bridge.live_brew_of(ESPRESSO, Some(45));
        // A brew whose payload never gave a volume: absent, not zero.
        bridge.advance(300);
        bridge.live_brew_of(RISTRETTO, None);
        // ... and one nobody watched, which adds a cup and no millilitres.
        bridge.machine.brew(COFFEE);
        bridge.advance(300);
        bridge.refresh();

        let summary = bridge.summary();
        assert_eq!(summary.today, Some(4));
        assert_eq!(summary.volume_ml_total, 160);
        let volumes: std::vec::Vec<_> = bridge
            .history
            .detail()
            .ticker()
            .map(|entry| entry.volume_ml)
            .collect();
        assert_eq!(volumes, std::vec![Some(115), Some(45), None, None]);

        // The hour's window carries the same lower bound; the hourly *record*
        // does not, so this is the one thing here a reboot loses.
        bridge.advance(utc_at(2026, 2, 2, 0, 0) - bridge.now);
        let window = *bridge.history.detail().recent_hours().last().unwrap();
        assert_eq!((window.brews, window.volume_ml), (4, 160));
        assert_eq!(
            window.deltas.iter().collect::<std::vec::Vec<_>>(),
            std::vec![(COFFEE, 2), (ESPRESSO, 1), (RISTRETTO, 1)],
            "the hour's breakdown is the union of both paths"
        );
    }

    /// Strength travels with the volume, as one figure per line: a doppio's two
    /// shots are summed, an unmeasured brew has none, and nothing the ticker
    /// hands out can be the sentinel.
    #[test]
    fn measured_strength_reaches_the_ticker_summed_across_shots() {
        let midnight = utc_at(2026, 2, 1, 23, 0);
        let mut bridge = Bridge::new(midnight);
        bridge.refresh();

        // One shot at 4 beans, then a doppio at 4 beans a shot: 8 half-beans and
        // 16, i.e. the ground coffee rather than the setting on the dial.
        bridge.advance(300);
        bridge.machine.brew(ESPRESSO);
        bridge.observe_shots(ESPRESSO, Some(45), Some(8), None);
        bridge.advance(300);
        bridge.machine.brew(DOPPIO);
        bridge.observe_shots(DOPPIO, Some(90), Some(8), Some(8));
        // Hot water: a volume, and no beans in it at all.
        bridge.advance(300);
        bridge.machine.brew(HOTWATER);
        bridge.observe_shots(HOTWATER, Some(200), None, None);
        // ... and a brew nobody watched, which measured neither.
        bridge.machine.brew(COFFEE);
        bridge.advance(300);
        bridge.refresh();

        let strengths: std::vec::Vec<_> = bridge
            .history
            .detail()
            .ticker()
            .map(|entry| entry.strength())
            .collect();
        assert_eq!(
            strengths,
            std::vec![Some(8), Some(16), None, None],
            "one figure per line: shots summed, unmeasured absent"
        );
        assert!(
            bridge
                .history
                .detail()
                .ticker()
                .all(|entry| entry.strength() != Some(STRENGTH_UNKNOWN)),
            "the sentinel never escapes the accessor"
        );

        // The flash record carries the same total, so a replay of this line is
        // this line.
        let strengths: std::vec::Vec<_> = bridge.events.iter().map(|e| e.strength).collect();
        assert_eq!(strengths, std::vec![Some(8), Some(16), None, None]);
    }

    /// A doppio at the top of the machine's scale still sums to a number, and a
    /// nonsense pair cannot make a measurement read as "unknown".
    ///
    /// Unreachable from a real payload, since the parser rejects implausible
    /// strength bytes (`jura_protocol::progress`). The clamp lives here because
    /// the ticker slot and the flash record beside it must hold the *same*
    /// number, and 0xFF in either would be an absence.
    #[test]
    fn a_saturating_strength_total_stays_a_measurement() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 1, 23, 0));
        bridge.refresh();
        bridge.advance(300);
        bridge.machine.brew(DOPPIO);
        bridge.observe_shots(DOPPIO, Some(90), Some(200), Some(200));

        let entry = *bridge.history.detail().ticker().last().unwrap();
        assert_eq!(entry.strength(), Some(STRENGTH_UNKNOWN - 1));
        assert_eq!(entry.strength_half_beans, STRENGTH_UNKNOWN - 1);
        // The record does not disagree with the line: a 255 saturates on both
        // paths rather than replaying as "nothing measured this".
        let event = bridge.events.last().expect("the brew wrote a record");
        assert_eq!(event.strength, entry.strength());
    }

    /// Before the first sync a watched brew is counted and not dated, exactly as
    /// a counter delta is — the same code path, a different stamp — and its
    /// counter still reconciles against it.
    #[test]
    fn an_unclocked_watched_brew_is_counted_but_not_dated() {
        let mut bridge = Bridge::unsynced();
        bridge.refresh();
        bridge.advance(300);
        bridge.live_brew(ESPRESSO);

        let summary = bridge.summary();
        assert_eq!(summary.today, None, "there is no 'today' without a clock");
        assert_eq!(summary.brews_live, 1);
        assert_eq!(bridge.history.detail().unclocked_brews(), 1);
        let entry = *bridge.history.detail().ticker().last().unwrap();
        assert_eq!(entry.at_unix, None);
        assert!(!bridge.events.last().unwrap().prefix.time_valid());

        bridge.advance(300);
        bridge.refresh();
        assert_eq!(
            bridge.history.detail().unclocked_brews(),
            1,
            "the counter delta is the same cup"
        );
        assert_eq!(bridge.summary().brews_synthetic, 0);
    }

    /// A watched brew's event record carries the second it completed and how
    /// long it ran, in the clock its prefix is stamped with; a brew the counters
    /// revealed carries neither, because its instant is the counter read.
    #[test]
    fn a_watched_brew_records_its_completion_second_and_duration() {
        let start = utc_at(2026, 2, 2, 6, 0) + 17;
        let mut bridge = Bridge::new(start);
        bridge.refresh();
        bridge.advance(300 + 25);
        bridge.live_brew(COFFEE);

        let event = *bridge.events.last().unwrap();
        let completed = start + 325;
        assert_eq!(event.prefix.stamp(), Stamp::Unix((completed / 60) as u32));
        let timing = event.timing.expect("a watched brew is timed");
        assert_eq!(i64::from(timing.end_second()), completed % 60);
        assert_eq!(timing.duration_secs(), Some(30));

        // Through the codec and a replay into a history that knows nothing.
        let mut buf = [0u8; 512];
        let view = round_trip(&mut buf, |b| event.encode(b).unwrap());
        let replayed = History::new()
            .replayed_event(Ring::Events, view)
            .expect("an events-ring record with an entry");
        assert_eq!(replayed.completed_unix, Some(completed));
        assert_eq!(replayed.started_unix(), Some(completed - 30));
        assert_eq!(replayed.precision, Precision::Second);
        assert_eq!(replayed.volume_ml, Some(115));

        // The machine counts a cup nobody watched.
        bridge.machine.brew(ESPRESSO);
        bridge.advance(300);
        bridge.refresh();
        let synthetic = *bridge.events.last().unwrap();
        assert_eq!(synthetic.entry.code, ESPRESSO);
        assert_eq!(synthetic.timing, None);
    }

    /// What the machine reported about a watched brew reaches its record beside
    /// the measurements, and a counted catch-up carries none of it.
    #[test]
    fn a_watched_brew_writes_its_recipe_and_its_partial_flag() {
        let at = Now::synced(utc_at(2026, 2, 2, 6, 0), Uptime::from_secs(120));
        let mut watched = BrewEvent::synthetic(0x13, 1, at.uptime);
        watched.source = BrewSource::Live;
        watched.recipe = RecipeDetail::new(0x80, 100);
        watched.partial = true;

        let mut history = History::new();
        let event = history.on_brew(at, &watched).events[0];
        assert_eq!(event.recipe, watched.recipe);
        assert_eq!(event.strength, None);
        assert!(event.prefix.flags.contains(Flags::PARTIAL));

        let counted = BrewEvent::synthetic(0x13, 1, at.uptime);
        let event = history.on_brew(at, &counted).events[0];
        assert_eq!(event.recipe, RecipeDetail::NONE);
        assert!(!event.prefix.flags.contains(Flags::PARTIAL));
    }

    /// The completion second counts from the minute the stamp names, so a
    /// brew reported a few seconds late is timed from its own instant, and
    /// without a clock both are uptime.
    #[test]
    fn brew_timing_follows_the_stamp_across_lag_and_clocks() {
        let start = utc_at(2026, 2, 2, 6, 0);
        let brew = |at: Uptime| {
            BrewEvent::from_done(Brew::Done {
                since: Uptime::from_millis(at.as_millis() - 42_500),
                at,
                product: Some(COFFEE),
                volume_ml: None,
                strength: None,
                strength2: None,
            })
            .unwrap()
        };

        // Completed at uptime 118 s (06:01:58), reported at 06:02:05.
        let mut history = History::new();
        let batch = history.on_brew(
            Now::synced(start + 125, Uptime::from_secs(125)),
            &brew(Uptime::from_secs(118)),
        );
        let event = batch.events[0];
        assert_eq!(
            event.prefix.stamp(),
            Stamp::Unix(((start + 118) / 60) as u32)
        );
        let timing = event.timing.unwrap();
        assert_eq!(timing.end_second(), 58);
        assert_eq!(timing.duration_secs(), Some(42));

        let batch = History::new().on_brew(
            Now::unsynced(Uptime::from_secs(3725)),
            &brew(Uptime::from_secs(3719)),
        );
        let event = batch.events[0];
        assert_eq!(event.prefix.stamp(), Stamp::Uptime(61));
        assert_eq!(event.timing.unwrap().end_second(), 59);

        // A live event whose duration nobody saw keeps its completion second.
        let mut unknown = brew(Uptime::from_secs(118));
        unknown.duration_secs = None;
        let batch =
            History::new().on_brew(Now::synced(start + 118, Uptime::from_secs(118)), &unknown);
        let timing = batch.events[0].timing.unwrap();
        assert_eq!((timing.end_second(), timing.duration_secs()), (58, None));
    }

    /// The bridge goes away for three hours while four coffees are made. The
    /// count must survive (absolute counters), the *timing* must not be
    /// invented, and every hour the outage touched must be marked unknown.
    #[test]
    fn an_outage_widens_the_bucket_and_marks_the_gap() {
        let midnight = utc_at(2026, 2, 1, 23, 0);
        let mut bridge = Bridge::new(midnight);
        bridge.poll_until(utc_at(2026, 2, 2, 7, 30));

        // Bridge down 07:30 -> 10:30 UTC; four coffees happen meanwhile.
        for _ in 0..4 {
            bridge.machine.brew(ESPRESSO);
        }
        bridge.offline_until(utc_at(2026, 2, 2, 10, 30));
        bridge.refresh();

        // The delta lands whole, in the bucket of the *later* reading.
        assert_eq!(bridge.summary().today, Some(4));
        assert_eq!(bridge.cell(utc_at(2026, 2, 2, 10, 0)), Some(4));
        assert_eq!(bridge.cell(utc_at(2026, 2, 2, 8, 0)), Some(0));

        // Every hour the outage spanned is unknown, including both ends: the
        // 07:00 hour's tail and the 10:00 hour's head were not watched either.
        for hour in 7..=10 {
            assert!(
                bridge.gap(utc_at(2026, 2, 2, hour, 0)),
                "{hour}:00 should be a gap"
            );
        }
        assert!(!bridge.gap(utc_at(2026, 2, 2, 6, 0)));

        // Twelve hour marks have passed today. Four of them are the outage;
        // the fifth is the hour the session started five minutes into, whose
        // first five minutes nobody watched either.
        let summary = bridge.summary();
        assert_eq!(summary.gap_hours_today, 5);
        assert_eq!(summary.observed_hours_today, 7);

        // The events are catch-ups, so their timestamps are hedged.
        assert_eq!(bridge.events.len(), 1);
        assert_eq!(bridge.events[0].entry.delta, 4);
        assert!(bridge.events[0].prefix.flags.contains(Flags::APPROX));
        let last = *bridge.history.detail().ticker().last().unwrap();
        assert!(last.approx && last.delta == 4);

        // The hourly records for 08 and 09 were never written — there was no
        // fresh data in them — and the one that closes 10:00 is flagged wide.
        let hours_before = bridge.hourly.len();
        bridge.advance(utc_at(2026, 2, 2, 11, 0) - bridge.now);
        assert_eq!(bridge.hourly.len(), hours_before + 1);
        let (prefix, deltas) = bridge.hourly.last().unwrap();
        assert!(prefix.flags.contains(Flags::APPROX));
        assert_eq!(deltas, &std::vec![ProductDelta::new(ESPRESSO, 4)]);
        assert_eq!(
            bridge
                .hourly
                .iter()
                .filter(|(p, _)| p.flags.contains(Flags::APPROX))
                .count(),
            1
        );
    }

    /// From the ring alone, "nobody brewed for three hours" and "the bridge was
    /// down for three hours" must be different things.
    #[test]
    fn a_quiet_hour_and_a_missing_hour_are_different() {
        let midnight = utc_at(2026, 2, 1, 23, 0);

        // Quiet: connected the whole time, nothing brewed.
        let mut quiet = Bridge::new(midnight);
        quiet.poll_until(utc_at(2026, 2, 2, 4, 0));
        let quiet_hours = quiet.hourly.len();
        assert!(quiet_hours >= 4);
        assert!(
            quiet.hourly.iter().all(|(_, deltas)| deltas.is_empty()),
            "a quiet hour writes a real zero-delta record"
        );
        assert_eq!(quiet.cell(utc_at(2026, 2, 2, 2, 0)), Some(0));
        assert!(!quiet.gap(utc_at(2026, 2, 2, 2, 0)));

        // Down: no publishes at all in the same window.
        let mut down = Bridge::new(midnight);
        down.refresh();
        down.offline_until(utc_at(2026, 2, 2, 4, 0));
        assert_eq!(down.hourly.len(), 1, "only the hour the seed landed in");
        assert!(down.hourly[0].1.is_empty());
        assert!(down.gap(utc_at(2026, 2, 2, 2, 0)));
        assert_eq!(down.summary().today, None);
        assert!(down.summary().gap_hours_today >= 4);
    }

    /// A resync that moves the clock *backwards* is a discontinuity, not a
    /// negative interval. The signed difference between the two readings is
    /// below every threshold in the file, so the naive test reports the most
    /// broken interval this module sees as the most trustworthy one and clears
    /// a gap bit on the strength of it.
    #[test]
    fn a_backward_clock_step_inside_the_hour_is_not_observation() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 10, 0));
        bridge.refresh();
        bridge.poll_until(utc_at(2026, 2, 2, 10, 30));

        // Continuously watched from the top of the hour: a measured cell.
        assert!(!bridge.gap(utc_at(2026, 2, 2, 10, 30)));

        // SNTP corrects five minutes backwards — well inside the hour, and
        // inside what the firmware's sync floor (the newest record on flash)
        // lets through.
        bridge.step_clock_back(300);
        bridge.machine.brew(ESPRESSO);
        bridge.refresh();

        assert!(
            bridge.gap(utc_at(2026, 2, 2, 10, 25)),
            "the two readings were dated by two different clocks, so the hour \
             between them is not observed time"
        );
        let entry = *bridge.history.detail().ticker().last().unwrap();
        assert_eq!((entry.code, entry.delta), (ESPRESSO, 1));
        assert!(
            entry.approx,
            "the cup is certain; the moment it was made is not"
        );

        // The brew itself is never lost — the counters are absolute.
        assert_eq!(bridge.summary().today, Some(1));

        // The hour's record says so too, rather than reading as a precise hour.
        bridge.advance(utc_at(2026, 2, 2, 11, 0) - bridge.now);
        assert!(
            bridge
                .hourly
                .last()
                .unwrap()
                .0
                .flags
                .contains(Flags::APPROX),
            "the bucket spans the step, so its record is approximate"
        );

        // A one-second correction is not a discontinuity: SNTP makes those
        // routinely, and hatching an hour for each would empty the bitmap of
        // meaning. The cup's own entry is hedged either way — nobody watched it
        // — but the *hour* it landed in is still a measured one.
        let mut steady = Bridge::new(utc_at(2026, 2, 2, 10, 0));
        steady.refresh();
        steady.poll_until(utc_at(2026, 2, 2, 10, 30));
        steady.step_clock_back(1);
        steady.machine.brew(ESPRESSO);
        steady.refresh();
        assert!(!steady.gap(utc_at(2026, 2, 2, 10, 30)));
        assert_eq!(steady.summary().today, Some(1));
    }

    /// The same step, across an hour mark: every cell the step reaches back
    /// into is hatched, exactly as an outage of the same span would be. The two
    /// hours were credited by a clock now known to have been wrong, so neither
    /// may keep claiming it was measured.
    #[test]
    fn a_backward_clock_step_across_an_hour_hatches_the_span() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 9, 0));
        bridge.refresh();
        bridge.poll_until(utc_at(2026, 2, 2, 11, 10));
        assert!(!bridge.gap(utc_at(2026, 2, 2, 9, 30)));
        assert!(!bridge.gap(utc_at(2026, 2, 2, 10, 30)));
        assert!(!bridge.gap(utc_at(2026, 2, 2, 11, 5)));

        // Forty minutes back: from 11:10 to 10:30.
        bridge.step_clock_back(40 * 60);
        bridge.refresh();

        assert!(
            bridge.gap(utc_at(2026, 2, 2, 10, 30)),
            "the hour stepped into"
        );
        assert!(
            bridge.gap(utc_at(2026, 2, 2, 11, 5)),
            "the hour stepped out of"
        );
        assert!(
            !bridge.gap(utc_at(2026, 2, 2, 9, 30)),
            "only the span between the two readings is in doubt; the hours \
             before it were watched by one clock throughout"
        );

        // A fresh coverage run starts at the corrected clock, so the next full
        // hour is measured again.
        bridge.poll_until(utc_at(2026, 2, 2, 12, 30));
        assert!(!bridge.gap(utc_at(2026, 2, 2, 12, 15)));
    }

    /// Spring forward: the local day is 23 hours long and local 02:00 never
    /// happens, so nothing may be credited to it.
    #[test]
    fn the_23_hour_day() {
        let midnight = utc_at(2025, 3, 29, 23, 0); // 2025-03-30 00:00 CET
        assert!(is_local_midnight(midnight));
        let mut bridge = Bridge::new(midnight);
        bridge.poll_until(utc_at(2025, 3, 30, 8, 0));
        bridge.machine.brew(ESPRESSO); // 10:00 CEST
        bridge.poll_until(midnight + 23 * SECS_PER_HOUR - 60);

        let summary = bridge.summary();
        assert_eq!(summary.today, Some(1));
        // 23 hour marks between the two local midnights — the day is short,
        // not partly missing. Only the hour the session started inside is
        // hatched.
        assert_eq!(
            summary.observed_hours_today + summary.gap_hours_today,
            23,
            "a 23-hour day has 23 hours in it"
        );
        assert_eq!(summary.gap_hours_today, 1);
        assert_eq!(
            bridge.history.detail().typical(6, 2),
            0,
            "Sunday 02:00 local"
        );
        assert_eq!(bridge.history.detail().typical(6, 10), 1);

        // The next local midnight is exactly 23 h later, and the day rolls.
        assert!(is_local_midnight(midnight + 23 * SECS_PER_HOUR));
        assert_eq!(
            local_day_number(midnight + 23 * SECS_PER_HOUR),
            local_day_number(midnight) + 1
        );
        assert!(bridge.baselines.is_empty());
        bridge.poll_until(midnight + 23 * SECS_PER_HOUR + 60);
        assert_eq!(bridge.baselines.len(), 1, "one daily baseline, not two");
    }

    /// Fall back: the local day is 25 hours long and local 02:00 happens twice,
    /// so two UTC hours sum into one local cell.
    #[test]
    fn the_25_hour_day() {
        let midnight = utc_at(2025, 10, 25, 22, 0); // 2025-10-26 00:00 CEST
        assert!(is_local_midnight(midnight));
        let mut bridge = Bridge::new(midnight);

        // One coffee in each of the two local 02:00 hours (00:xx and 01:xx UTC).
        bridge.poll_until(utc_at(2025, 10, 26, 0, 30));
        bridge.machine.brew(ESPRESSO);
        bridge.poll_until(utc_at(2025, 10, 26, 1, 30));
        bridge.machine.brew(COFFEE);
        bridge.poll_until(midnight + 25 * SECS_PER_HOUR - 60);

        let summary = bridge.summary();
        assert_eq!(summary.today, Some(2));
        assert_eq!(
            summary.observed_hours_today + summary.gap_hours_today,
            25,
            "a 25-hour day has 25 hours in it"
        );
        assert_eq!(summary.gap_hours_today, 1);
        // Both land in the same *local* cell.
        assert_eq!(bridge.history.detail().typical(6, 2), 2);
        // ... while the UTC heatmap keeps them apart, which is why records
        // store UTC.
        assert_eq!(bridge.cell(utc_at(2025, 10, 26, 0, 0)), Some(1));
        assert_eq!(bridge.cell(utc_at(2025, 10, 26, 1, 0)), Some(1));

        assert!(is_local_midnight(midnight + 25 * SECS_PER_HOUR));
        assert!(bridge.baselines.is_empty());
        bridge.poll_until(midnight + 25 * SECS_PER_HOUR + 60);
        assert_eq!(bridge.baselines.len(), 1, "one daily baseline, not two");
    }

    /// The machine is swapped for a loaner. The sanity window turns the new
    /// counters down three times and then gives in — which is exactly the
    /// discontinuity signal. The history must re-baseline silently: one
    /// EPOCH_BREAK record, no ticker entries, no fabricated brews.
    #[test]
    fn a_machine_swap_rebaselines_without_garbage() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        bridge.poll_until(utc_at(2026, 2, 2, 9, 0));
        let events_before = bridge.events.len();

        // A loaner: much lower counters, a different serial — and its own
        // maintenance history, higher on three kinds than the machine that just
        // left. Differencing *those* across the break would put three descales
        // and a filter change in the ticker that nobody performed.
        bridge.machine.total = 12;
        bridge.machine.counters = std::vec![(RISTRETTO, 4), (ESPRESSO, 8), (COFFEE, 0)];
        bridge.machine.care = [80, 31, 40, 0, 2718, 0];

        for _ in 0..4 {
            bridge.advance(300);
            bridge.refresh();
        }
        assert_eq!(bridge.rejected, 3, "three rejects, then the escape hatch");
        assert_eq!(
            bridge.events.len(),
            events_before,
            "no events across a break"
        );
        assert!(
            bridge.summary().cups_since_care.iter().all(Option::is_none),
            "a counter that changed with the machine has not been seen to move"
        );
        assert_eq!(bridge.history.detail().epoch_breaks(), 1);

        let epoch_break = bridge
            .baselines
            .iter()
            .filter(|p| p.flags.contains(Flags::EPOCH_BREAK))
            .count();
        assert_eq!(epoch_break, 1);
        assert!(bridge.summary().epoch_uncertain);
        assert!(bridge.gap(utc_at(2026, 2, 2, 9, 0)));

        // The new machine's counters are now the baseline, so the next brew is
        // one coffee and not minus five thousand.
        bridge.machine.brew(ESPRESSO);
        bridge.advance(300);
        bridge.refresh();
        assert_eq!(bridge.events.len(), events_before + 1);
        assert_eq!(bridge.events.last().unwrap().entry.delta, 1);

        // The flag clears at the next local midnight: the unreliability
        // belonged to the day it happened in.
        bridge.poll_until(utc_at(2026, 2, 2, 23, 30));
        assert!(!bridge.summary().epoch_uncertain);
    }

    /// A jump that the sanity window lets through (under `MAX_COUNTER_JUMP`)
    /// but that no hour of coffee can explain: the machine came *back* from
    /// repair with its own lifetime counter. Clamping would attribute a year to
    /// one afternoon, so the bucket is refused instead.
    #[test]
    fn an_implausible_bucket_is_refused_not_clamped() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        bridge.poll_until(utc_at(2026, 2, 2, 9, 0));
        let before = bridge.summary().today;

        bridge.machine.total += 400;
        for slot in &mut bridge.machine.counters {
            if slot.0 == ESPRESSO {
                slot.1 += 400;
            }
        }
        bridge.advance(300);
        bridge.refresh();

        assert_eq!(bridge.rejected, 0, "the sanity window allows a 400 jump");
        assert_eq!(bridge.history.detail().implausible_buckets(), 1);
        assert_eq!(bridge.summary().today, before, "nothing was credited");
        assert!(bridge.summary().epoch_uncertain);
        assert!(bridge.gap(utc_at(2026, 2, 2, 9, 0)));
        assert!(bridge.events.is_empty());

        // ... and the baseline moved on, so ordinary counting resumes.
        bridge.machine.brew(ESPRESSO);
        bridge.advance(300);
        bridge.refresh();
        assert_eq!(bridge.summary().today, Some(before.unwrap_or(0) + 1));
    }

    /// The plausibility ceiling is not the total's alone. One per-product
    /// counter misparsing next to a sane total is the realistic corruption —
    /// the sanity window passes it, because 300 is under `MAX_COUNTER_JUMP` —
    /// and clamping it into the record format's `u8` would put 255 espressos in
    /// the ticker and in the hour's breakdown, next to a machine total that
    /// says one cup was made.
    #[test]
    fn an_implausible_product_delta_is_refused_not_clamped() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        bridge.poll_until(utc_at(2026, 2, 2, 9, 0));
        let before = bridge.summary().today.unwrap_or(0);
        let events_before = bridge.events.len();

        // One real cup, and a counter that says a year of them.
        bridge.machine.brew(COFFEE);
        for slot in &mut bridge.machine.counters {
            if slot.0 == ESPRESSO {
                slot.1 += 300;
            }
        }
        bridge.advance(300);
        bridge.refresh();

        assert_eq!(bridge.rejected, 0, "the sanity window allows a 300 jump");

        // The ticker and the event ring saw the cup, and only the cup.
        let entry = *bridge.history.detail().ticker().last().unwrap();
        assert_eq!(
            (entry.code, entry.delta),
            (COFFEE, 1),
            "255 espressos next to a total that says one cup is a fabrication"
        );
        assert_eq!(bridge.events.len(), events_before + 1);
        assert_eq!(
            bridge.events.last().unwrap().entry,
            ProductDelta::new(COFFEE, 1)
        );
        assert_eq!(bridge.history.detail().implausible_deltas(), 1);

        // Refused alone: the total is a separate reading and still plausible,
        // so the hour keeps its honest count.
        assert_eq!(bridge.summary().today, Some(before + 1));
        assert_eq!(bridge.history.detail().implausible_buckets(), 0);
        assert!(!bridge.summary().epoch_uncertain);

        // Nor does the hour's record carry it — and it says its breakdown is
        // incomplete rather than pretending to be exact.
        bridge.advance(utc_at(2026, 2, 2, 10, 0) - bridge.now);
        let (prefix, deltas) = bridge.hourly.last().unwrap();
        assert_eq!(deltas, &std::vec![ProductDelta::new(COFFEE, 1)]);
        assert!(prefix.flags.contains(Flags::APPROX));

        // The baseline still moved on, so the *next* cup of the refused product
        // is one cup and not three hundred and one.
        bridge.machine.brew(ESPRESSO);
        bridge.advance(300);
        bridge.refresh();
        assert_eq!(
            bridge.events.last().unwrap().entry,
            ProductDelta::new(ESPRESSO, 1)
        );
        assert_eq!(bridge.history.detail().implausible_deltas(), 1);
    }

    /// Same rule for the maintenance counters, and a longer-lived lie if it is
    /// not applied: a descale that never happened moves "cups since the last
    /// descale" to zero and holds it wrong until the next real one, months
    /// later.
    #[test]
    fn an_implausible_care_delta_is_refused_not_clamped() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        bridge.refresh();
        bridge.advance(300);
        bridge.refresh();
        assert_eq!(bridge.summary().cups_since_care[2], None);
        let ticker_before = bridge.history.detail().ticker().count();

        // The descaling counter jumps by two hundred.
        bridge.machine.care[2] += 200;
        bridge.advance(300);
        bridge.refresh();

        assert_eq!(
            bridge.history.detail().ticker().count(),
            ticker_before,
            "no ticker line for a descale nobody could have performed"
        );
        assert!(bridge.events.is_empty());
        assert_eq!(
            bridge.summary().cups_since_care[2],
            None,
            "the countdown still measures from nowhere, which is the truth"
        );
        assert_eq!(bridge.history.detail().implausible_deltas(), 1);

        // One real descale afterwards is believed, from the counter's new home.
        bridge.machine.care[2] += 1;
        bridge.advance(300);
        bridge.refresh();
        assert_eq!(bridge.summary().cups_since_care[2], Some(0));
        assert_eq!(bridge.history.detail().implausible_deltas(), 1);
    }

    /// A week of Wi-Fi downtime must not mean a blank display. Brews are
    /// counted, records are stamped with uptime (`TIME_VALID` clear), and
    /// nothing is put in a calendar bucket it cannot honestly claim.
    #[test]
    fn unsynced_counts_without_dating() {
        let mut bridge = Bridge::unsynced();
        bridge.refresh();
        for _ in 0..3 {
            bridge.advance(300);
            bridge.machine.brew(ESPRESSO);
            bridge.refresh();
        }
        bridge.advance(3 * SECS_PER_HOUR);

        let summary = bridge.summary();
        assert!(!summary.time_synced);
        assert_eq!(summary.now_unix, None);
        assert_eq!(summary.today, None, "there is no 'today' without a clock");
        assert_eq!(summary.this_week, None);
        assert_eq!(summary.gap_hours_today, 0);

        // The hourly records are real, and they are stamped with uptime.
        assert!(!bridge.hourly.is_empty());
        let (prefix, deltas) = &bridge.hourly[0];
        assert!(!prefix.time_valid());
        assert!(matches!(prefix.stamp(), Stamp::Uptime(_)));
        assert_eq!(deltas, &std::vec![ProductDelta::new(ESPRESSO, 3)]);
        assert_eq!(prefix.boot_id, 0x0123);
        // No daily baseline: local midnight is not a thing you can classify
        // without a clock.
        assert!(bridge.baselines.is_empty());

        // The events too — same code path, different stamp.
        assert_eq!(bridge.events.len(), 3);
        assert!(bridge.events.iter().all(|e| !e.prefix.time_valid()));

        // Nothing landed in the heatmap.
        assert!(
            bridge
                .history
                .detail()
                .recent_hours()
                .all(|w| w.start_unix.is_none())
        );
    }

    /// Every entry a counter delta produces is flagged approximate, so the
    /// ticker renders "~14:32" rather than a falsely precise time. A cup nobody
    /// watched is located to the interval that caught it and no better, whether
    /// that interval was one refresh or an outage — the count is certain either
    /// way, the moment is not.
    #[test]
    fn the_ticker_hedges_everything_it_did_not_watch() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        bridge.refresh();

        // One cup between two ordinary readings: 300 s of uncertainty.
        bridge.advance(300);
        bridge.machine.brew(ESPRESSO);
        bridge.refresh();

        // Two cups between two ordinary readings, which are also indistinguishable
        // from each other.
        bridge.advance(300);
        bridge.machine.brew(COFFEE);
        bridge.machine.brew(COFFEE);
        bridge.refresh();

        // One cup, seen after a wide interval: the count is still certain.
        bridge.advance(MAX_OBSERVATION_GAP_SECS + 60);
        bridge.machine.brew(RISTRETTO);
        bridge.refresh();

        let ticker: std::vec::Vec<_> = bridge.history.detail().ticker().copied().collect();
        assert_eq!(ticker.len(), 3);
        assert_eq!(
            (ticker[0].code, ticker[0].delta, ticker[0].approx),
            (ESPRESSO, 1, true)
        );
        assert_eq!(
            (ticker[1].code, ticker[1].delta, ticker[1].approx),
            (COFFEE, 2, true)
        );
        assert_eq!(
            (ticker[2].code, ticker[2].delta, ticker[2].approx),
            (RISTRETTO, 1, true)
        );
        assert!(ticker.iter().all(|t| t.volume_ml.is_none()));

        // The event records agree with the ticker, entry for entry.
        assert_eq!(bridge.events.len(), 3);
        for (event, entry) in bridge.events.iter().zip(&ticker) {
            assert_eq!(event.entry.code, entry.code);
            assert_eq!(event.entry.delta, entry.delta);
            assert_eq!(event.prefix.flags.contains(Flags::APPROX), entry.approx);
        }

        // The ring keeps the newest TICKER_LEN and drops the rest.
        for _ in 0..TICKER_LEN + 2 {
            bridge.advance(300);
            bridge.machine.brew(ESPRESSO);
            bridge.refresh();
        }
        let ticker: std::vec::Vec<_> = bridge.history.detail().ticker().copied().collect();
        assert_eq!(ticker.len(), TICKER_LEN);
        assert!(ticker.iter().all(|t| t.code == ESPRESSO));
    }

    /// More distinct products move between two readings than one batch can
    /// carry. The aggregates keep every cup; the *records* past the eighth
    /// cannot be written, and that loss is counted rather than silent — the
    /// same treatment every other overflow in this file gets.
    #[test]
    fn event_records_lost_to_a_full_batch_are_counted() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        // Products the machine already reports, so the second reading
        // differences them rather than seeding them.
        let extra: std::vec::Vec<u8> = (0x10..0x1A).collect();
        assert_eq!(extra.len(), MAX_EVENTS_PER_PUBLISH + 2);
        for &code in &extra {
            bridge.machine.counters.push((code, 10));
        }
        bridge.refresh();

        bridge.advance(300);
        for &code in &extra {
            bridge.machine.brew(code);
        }
        bridge.refresh();

        assert_eq!(bridge.events.len(), MAX_EVENTS_PER_PUBLISH);
        assert_eq!(
            bridge.history.detail().dropped_events(),
            2,
            "two movements had no room for a record"
        );

        // Nothing is lost from the aggregates: the hour has all ten cups, and
        // its record all ten breakdowns — it is only the per-movement replay
        // trail that was truncated.
        assert_eq!(bridge.summary().today, Some(10));
        bridge.advance(utc_at(2026, 2, 2, 9, 0) - bridge.now);
        let (_, deltas) = bridge.hourly.last().unwrap();
        assert_eq!(deltas.len(), extra.len());
    }

    /// "Cups since the last descale" is a difference of two absolute totals, so
    /// it needs the care counter to have been *seen to move* — and says nothing
    /// rather than zero until it has.
    #[test]
    fn care_countdowns_measure_from_where_the_counter_moved() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        bridge.refresh();
        assert_eq!(bridge.summary().cups_since_care[2], None);

        for _ in 0..3 {
            bridge.advance(300);
            bridge.machine.brew(ESPRESSO);
            bridge.refresh();
        }
        // Somebody descales.
        bridge.machine.care[2] += 1;
        bridge.advance(300);
        bridge.refresh();
        assert_eq!(bridge.summary().cups_since_care[2], Some(0));

        for _ in 0..5 {
            bridge.advance(300);
            bridge.machine.brew(COFFEE);
            bridge.refresh();
        }
        assert_eq!(bridge.summary().cups_since_care[2], Some(5));
        // The kinds that never moved still say nothing.
        assert_eq!(bridge.summary().cups_since_care[0], None);
    }

    /// Maintenance a *person* performed joins the ticker under its reserved
    /// code — and the automatic rinses do not, or they would evict the coffees
    /// from an eight-entry "last few coffees" ring several times a day.
    #[test]
    fn care_movements_become_ticker_events() {
        let descaling = care_code(2).unwrap();
        let rinse = care_code(4).unwrap();

        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        bridge.refresh(); // seeds; the first publish of a session emits nothing
        bridge.advance(300);
        bridge.machine.brew(ESPRESSO);
        bridge.refresh();
        assert_eq!(bridge.events.len(), 1);

        // Somebody descales.
        bridge.advance(300);
        bridge.machine.care[2] += 1;
        bridge.refresh();

        let entry = *bridge.history.detail().ticker().last().unwrap();
        assert_eq!(
            (entry.code, entry.delta, entry.approx),
            (descaling, 1, false)
        );
        assert_eq!(care_kind(entry.code), Some(2));
        assert_eq!(bridge.events.len(), 2);
        let event = *bridge.events.last().unwrap();
        assert_eq!(event.entry, ProductDelta::new(descaling, 1));
        assert!(!event.prefix.flags.contains(Flags::APPROX));
        assert_eq!(
            event.prefix.total,
            START_TOTAL + 1,
            "the absolute total is what the countdown is measured from"
        );

        // It encodes and decodes: the reserved range is legal in the event ring,
        // and only there.
        let mut buf = [0u8; crate::record::MAX_LEN];
        let used = Record::Event(event).encode(&mut buf).unwrap();
        let view = RecordView::decode(&buf[..used]).unwrap();
        assert_eq!(
            view.product_deltas().collect::<std::vec::Vec<_>>(),
            std::vec![ProductDelta::new(descaling, 1)]
        );
        // ... whereas the hourly record closing the same hour carries no trace
        // of it: care codes would collide with a product slot there.
        bridge.advance(utc_at(2026, 2, 2, 9, 0) - bridge.now);
        let (_, deltas) = bridge.hourly.last().unwrap();
        assert!(deltas.iter().all(|d| !is_care_code(d.code)));

        // The automatic rinse moves and produces nothing at all ...
        let events = bridge.events.len();
        let ticker: std::vec::Vec<_> = bridge.history.detail().ticker().copied().collect();
        bridge.advance(300);
        bridge.machine.care[4] += 1;
        bridge.refresh();
        assert_eq!(bridge.events.len(), events, "rinses stay out of the ring");
        assert_eq!(
            bridge
                .history
                .detail()
                .ticker()
                .copied()
                .collect::<std::vec::Vec<_>>(),
            ticker
        );
        assert!(!CARE_KIND_IS_EVENT[4] && care_code(4) == Some(rinse));
        // ... but the state still follows it, so the countdown stays right.
        assert_eq!(bridge.summary().cups_since_care[4], Some(0));
    }

    /// A care counter that moved more than once, or moved while nobody was
    /// watching, is a catch-up exactly like a product counter is: the count is
    /// certain, the time is not.
    #[test]
    fn care_events_hedge_catch_ups() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        bridge.refresh();
        bridge.advance(300);
        bridge.refresh();

        // Two cleaning cycles between two ordinary readings.
        bridge.advance(300);
        bridge.machine.care[0] += 2;
        bridge.refresh();
        let entry = *bridge.history.detail().ticker().last().unwrap();
        assert_eq!(
            (entry.code, entry.delta, entry.approx),
            (care_code(0).unwrap(), 2, true)
        );
        assert!(
            bridge
                .events
                .last()
                .unwrap()
                .prefix
                .flags
                .contains(Flags::APPROX)
        );

        // One filter change, but seen after a wide interval: the count is
        // certain, the timestamp is not.
        bridge.advance(MAX_OBSERVATION_GAP_SECS + 60);
        bridge.machine.care[1] += 1;
        bridge.refresh();
        let entry = *bridge.history.detail().ticker().last().unwrap();
        assert_eq!(
            (entry.code, entry.delta, entry.approx),
            (care_code(1).unwrap(), 1, true)
        );
        assert!(
            bridge
                .events
                .last()
                .unwrap()
                .prefix
                .flags
                .contains(Flags::APPROX)
        );
    }

    /// A care event replays into both halves of what it is for: the ticker line,
    /// and the "cups since the last descale" countdown — which is otherwise
    /// blank from every reboot until the counter happens to move again, possibly
    /// months later.
    #[test]
    fn care_events_replay_into_the_ticker_and_the_countdown() {
        let descaling = care_code(2).unwrap();
        let unix = utc_at(2026, 2, 2, 6, 0);
        let mut history = History::new();

        let mut buf = [0u8; 512];
        let view = round_trip(&mut buf, |b| {
            Event::new(
                Stamp::Unix((unix / 60) as u32),
                1,
                START_TOTAL,
                ProductDelta::new(descaling, 1),
            )
            .encode(b)
            .unwrap()
        });
        history.replay_record(Ring::Events, view);

        let entry = *history.detail().ticker().next().unwrap();
        assert_eq!(
            (entry.code, entry.delta, entry.at_unix),
            (descaling, 1, Some(unix))
        );
        assert!(history.detail().care()[2].moved);
        assert_eq!(history.detail().care()[2].at_unix, Some(unix));

        // "Cups since" is then a difference of two absolute totals, one of them
        // out of the replayed record's prefix.
        let mut snapshot = Snapshot::new();
        snapshot.total = Some(START_TOTAL + 40);
        let summary = history.summary(Now::synced(unix + SECS_PER_HOUR, Uptime::ZERO), &snapshot);
        assert_eq!(summary.cups_since_care[2], Some(40));
        assert_eq!(summary.cups_since_care[0], None, "absent, not zero");

        // Replay sees records in no order, so an *older* care event must not
        // overwrite what a newer one established.
        let older = unix - 7 * SECS_PER_DAY;
        let mut buf = [0u8; 512];
        let view = round_trip(&mut buf, |b| {
            Event::new(
                Stamp::Unix((older / 60) as u32),
                1,
                START_TOTAL - 300,
                ProductDelta::new(descaling, 1),
            )
            .encode(b)
            .unwrap()
        });
        history.replay_record(Ring::Events, view);
        assert_eq!(history.detail().care()[2].at_unix, Some(unix));
        assert_eq!(
            history
                .summary(Now::synced(unix + SECS_PER_HOUR, Uptime::ZERO), &snapshot)
                .cups_since_care[2],
            Some(40)
        );
        // ... and it is still a ticker line, since it did happen.
        assert_eq!(history.detail().ticker().count(), 2);
    }

    #[test]
    fn watched_care_kinds_match_the_protocol_table() {
        use jura_protocol::stats::MAINTENANCE_KINDS;
        assert_eq!(MAINTENANCE_KINDS[CLEANING_KIND], "cleaning");
        assert_eq!(MAINTENANCE_KINDS[DESCALING_KIND], "descaling");
        assert!(WATCHED_CARE.iter().all(|&kind| CARE_KIND_IS_EVENT[kind]));
    }

    /// 2026-12-07: a descale, then the clean it asked for, with no statistics
    /// publish in between. One publish carries both counter steps, and each is
    /// dated at the end the tracker watched rather than at the publish.
    #[test]
    fn watched_care_ends_date_their_counter_steps() {
        let mut bridge = Bridge::new(utc_at(2026, 12, 7, 9, 50));
        bridge.refresh();
        bridge.advance(utc_at(2026, 12, 7, 9, 59) + 18 - bridge.now);
        bridge.live_brew(COFFEE);
        bridge.advance(10);
        bridge.refresh();
        let before = bridge.events.len();

        // The descaling counter ticks in the rinse; the end follows it, and the
        // maintenance read it pulls in lands in the snapshot only.
        let descaled = utc_at(2026, 12, 7, 10, 52) + 58;
        bridge.advance(descaled - bridge.now);
        bridge.machine.care[DESCALING_KIND] += 1;
        bridge.care_done(care::Kind::Descaling);
        bridge.advance(10);
        bridge.read_care();

        let cleaned = utc_at(2026, 12, 7, 11, 4) + 48;
        bridge.advance(cleaned - bridge.now);
        bridge.machine.care[CLEANING_KIND] += 1;
        bridge.care_done(care::Kind::Cleaning);
        bridge.advance(10);
        bridge.read_care();

        bridge.advance(utc_at(2026, 12, 7, 11, 6) - bridge.now);
        bridge.publish_counters();

        assert_eq!(bridge.events.len(), before + 2);
        for (kind, at) in [(DESCALING_KIND, descaled), (CLEANING_KIND, cleaned)] {
            let events = care_events(&bridge, kind);
            assert_eq!(events.len(), 1);
            let prefix = events[0].prefix;
            assert!(prefix.time_valid());
            assert_eq!(i64::from(prefix.time), at / 60);
            assert!(!prefix.flags.contains(Flags::APPROX));
            assert_eq!(bridge.history.detail().care()[kind].at_unix, Some(at));
        }
        let lines = care_lines(&bridge);
        assert_eq!(
            lines
                .iter()
                .map(|e| (e.code, e.at_unix, e.approx))
                .collect::<std::vec::Vec<_>>(),
            std::vec![
                (care_code(DESCALING_KIND).unwrap(), Some(descaled), false),
                (care_code(CLEANING_KIND).unwrap(), Some(cleaned), false),
            ]
        );
    }

    /// Without a watched end, a single step in a widened interval is what it
    /// always was: certain in count, dated at the publish, flagged.
    #[test]
    fn an_unwatched_care_step_in_a_widened_interval_stays_approximate() {
        let mut bridge = Bridge::new(utc_at(2026, 12, 7, 9, 0));
        bridge.refresh();
        bridge.advance(MAX_OBSERVATION_GAP_SECS + 60);
        bridge.machine.care[DESCALING_KIND] += 1;
        bridge.refresh();

        let events = care_events(&bridge, DESCALING_KIND);
        assert_eq!(events.len(), 1);
        assert!(events[0].prefix.flags.contains(Flags::APPROX));
        assert_eq!(i64::from(events[0].prefix.time), bridge.now / 60);
        let line = care_lines(&bridge)[0];
        assert_eq!((line.at_unix, line.approx), (Some(bridge.now), true));
    }

    /// Two descales in one interval cannot both be the one that was watched,
    /// so the step stays a catch-up and the watched end is spent on it.
    #[test]
    fn a_watched_end_does_not_date_a_catch_up() {
        let mut bridge = Bridge::new(utc_at(2026, 12, 7, 9, 0));
        bridge.refresh();
        bridge.advance(300);
        bridge.machine.care[DESCALING_KIND] += 2;
        bridge.care_done(care::Kind::Descaling);
        bridge.advance(60);
        bridge.refresh();

        let line = care_lines(&bridge)[0];
        assert_eq!(
            (line.delta, line.at_unix, line.approx),
            (2, Some(bridge.now), true)
        );

        bridge.advance(300);
        bridge.machine.care[DESCALING_KIND] += 1;
        bridge.refresh();
        let line = *care_lines(&bridge).last().unwrap();
        assert_eq!(line.at_unix, Some(bridge.now), "the end was spent");
    }

    /// The counter ticks in the rinse, so a read can report the step before
    /// the end phase is seen. That publish dates it; the end that follows
    /// changes nothing and is not kept for the next descale.
    #[test]
    fn a_care_step_published_before_its_end_is_not_dated_twice() {
        let mut bridge = Bridge::new(utc_at(2026, 12, 7, 9, 0));
        bridge.refresh();
        bridge.advance(300);
        bridge.refresh();

        bridge.advance(200);
        bridge.machine.care[DESCALING_KIND] += 1;
        bridge.refresh();
        let published = bridge.now;
        let events = bridge.events.len();
        let lines = care_lines(&bridge);
        assert_eq!(lines.len(), 1);

        bridge.advance(40);
        bridge.care_done(care::Kind::Descaling);
        // A lifetime publish with no newer maintenance read decides nothing ...
        bridge.advance(20);
        bridge.publish_counters();
        // ... and one with a read after the end retires it.
        bridge.advance(20);
        bridge.refresh();
        assert_eq!(bridge.events.len(), events);
        assert_eq!(care_lines(&bridge), lines);
        assert_eq!(
            bridge.history.detail().care()[DESCALING_KIND].at_unix,
            Some(published)
        );

        bridge.advance(MAX_OBSERVATION_GAP_SECS + 60);
        bridge.machine.care[DESCALING_KIND] += 1;
        bridge.refresh();
        let line = *care_lines(&bridge).last().unwrap();
        assert_eq!((line.at_unix, line.approx), (Some(bridge.now), true));
    }

    /// A watched end does not survive a discontinuity: the counters after it
    /// belong to another machine.
    #[test]
    fn a_discontinuity_drops_a_watched_end() {
        let mut bridge = Bridge::new(utc_at(2026, 12, 7, 9, 0));
        bridge.refresh();
        bridge.advance(300);
        bridge.care_done(care::Kind::Descaling);
        bridge.advance(30);
        bridge.read_care();
        let at = bridge.at();
        let batch =
            bridge
                .history
                .on_publish(at, &bridge.snapshot, Accepted::Discontinuity, &mut None);
        bridge.record(batch);

        bridge.advance(MAX_OBSERVATION_GAP_SECS + 60);
        bridge.machine.care[DESCALING_KIND] += 1;
        bridge.refresh();
        let line = *care_lines(&bridge).last().unwrap();
        assert_eq!((line.at_unix, line.approx), (Some(bridge.now), true));
    }

    /// A watched end nothing has confirmed for longer than
    /// [`CARE_DONE_MAX_AGE_SECS`] dates nothing.
    #[test]
    fn a_watched_end_expires() {
        let mut bridge = Bridge::new(utc_at(2026, 12, 7, 9, 0));
        bridge.refresh();
        bridge.advance(300);
        bridge.care_done(care::Kind::Cleaning);
        bridge.advance(CARE_DONE_MAX_AGE_SECS as i64 + 60);
        bridge.machine.care[CLEANING_KIND] += 1;
        bridge.refresh();
        let line = *care_lines(&bridge).last().unwrap();
        assert_eq!((line.at_unix, line.approx), (Some(bridge.now), true));
    }

    /// An end whose programme nothing could name dates nothing.
    #[test]
    fn an_unknown_programme_end_dates_nothing() {
        let mut bridge = Bridge::new(utc_at(2026, 12, 7, 9, 0));
        bridge.refresh();
        bridge.advance(MAX_OBSERVATION_GAP_SECS + 60);
        bridge.machine.care[CLEANING_KIND] += 1;
        bridge.care_done(care::Kind::Unknown);
        bridge.advance(60);
        bridge.refresh();
        let line = *care_lines(&bridge).last().unwrap();
        assert_eq!((line.at_unix, line.approx), (Some(bridge.now), true));
    }

    /// Before the first sync a watched end is still exact, in uptime.
    #[test]
    fn an_unclocked_watched_end_is_stamped_by_uptime() {
        let mut bridge = Bridge::unsynced();
        bridge.refresh();
        bridge.advance(MAX_OBSERVATION_GAP_SECS + 60);
        bridge.machine.care[DESCALING_KIND] += 1;
        bridge.care_done(care::Kind::Descaling);
        let ended = bridge.at().uptime;
        bridge.advance(120);
        bridge.refresh();

        let events = care_events(&bridge, DESCALING_KIND);
        assert_eq!(events.len(), 1);
        let prefix = events[0].prefix;
        assert!(!prefix.time_valid());
        assert_eq!(prefix.time, Stamp::from_uptime(ended).raw());
        assert!(!prefix.flags.contains(Flags::APPROX));
        let line = care_lines(&bridge)[0];
        assert_eq!(
            (line.at_unix, line.uptime, line.approx),
            (None, ended, false)
        );
    }

    /// A brew made between a programme's end and the publish that dates it is
    /// written to the ring first. The ticker still reads in time order, live
    /// and after a replay of the same records.
    #[test]
    fn a_back_dated_care_event_keeps_the_ticker_in_time_order() {
        let mut bridge = Bridge::new(utc_at(2026, 12, 7, 9, 0));
        bridge.refresh();
        bridge.advance(300);
        bridge.refresh();

        bridge.advance(100);
        bridge.machine.care[DESCALING_KIND] += 1;
        bridge.care_done(care::Kind::Descaling);
        let descaled = bridge.now;
        bridge.advance(120);
        bridge.live_brew(COFFEE);
        bridge.advance(60);
        bridge.refresh();

        let codes = |history: &History| {
            history
                .detail()
                .ticker()
                .map(|e| e.code)
                .collect::<std::vec::Vec<_>>()
        };
        let descaling = care_code(DESCALING_KIND).unwrap();
        assert_eq!(codes(&bridge.history), std::vec![descaling, COFFEE]);
        assert_eq!(
            bridge
                .events
                .iter()
                .map(|e| e.entry.code)
                .collect::<std::vec::Vec<_>>(),
            std::vec![COFFEE, descaling],
            "ring order is write order"
        );
        assert_eq!(
            bridge.history.detail().ticker().next().unwrap().at_unix,
            Some(descaled)
        );

        let mut replayed = History::new();
        for event in &bridge.events {
            let mut buf = [0u8; 512];
            let view = round_trip(&mut buf, |b| event.encode(b).unwrap());
            replayed.replay_record(Ring::Events, view);
        }
        assert_eq!(codes(&replayed), codes(&bridge.history));
    }

    /// 2026-12-07: a descale and a clean were recorded at 11:06, after the
    /// newest baseline on flash, and the board rebooted at 11:35. The first
    /// maintenance read of the new boot differs from that baseline by the very
    /// steps the two events record, and must not record them again.
    #[test]
    fn a_reboot_does_not_record_replayed_care_steps_again() {
        let recorded = utc_at(2026, 12, 7, 11, 6);
        let mut bridge = Bridge::new(utc_at(2026, 12, 7, 11, 35) + 11);
        let before = bridge.machine.care;
        replay_care_baseline(&mut bridge.history, utc_at(2026, 12, 7, 10, 0), before);
        for kind in [DESCALING_KIND, CLEANING_KIND] {
            let event = Event::new(
                Stamp::Unix((recorded / 60) as u32),
                1,
                START_TOTAL + 3,
                ProductDelta::new(care_code(kind).unwrap(), 1),
            );
            replay_into(&mut bridge.history, Ring::Events, Record::Event(event));
            bridge.machine.care[kind] += 1;
        }
        let at = bridge.at();
        bridge.history.finish_replay(at, &bridge.snapshot);
        bridge.machine.total = START_TOTAL + 5;

        // The lifetime counters publish first; maintenance arrives ~15 s later
        // and reaches the history with the next lifetime publish.
        bridge.publish_counters();
        bridge.advance(15);
        bridge.read_care();
        bridge.advance(300);
        bridge.publish_counters();

        assert!(bridge.events.is_empty(), "{:?}", bridge.events);
        for kind in [DESCALING_KIND, CLEANING_KIND] {
            let state = bridge.history.detail().care()[kind];
            assert_eq!(state.count, before[kind] + 1);
            assert_eq!(
                (state.at_unix, state.total_then),
                (Some(recorded), START_TOTAL + 3)
            );
        }
        assert_eq!(bridge.summary().cups_since_care[DESCALING_KIND], Some(2));

        // A programme after this boot's first maintenance read is recorded.
        bridge.advance(600);
        bridge.machine.care[DESCALING_KIND] += 1;
        bridge.care_done(care::Kind::Descaling);
        let descaled = bridge.now;
        bridge.advance(10);
        bridge.read_care();
        bridge.advance(60);
        bridge.publish_counters();
        let events = care_events(&bridge, DESCALING_KIND);
        assert_eq!(events.len(), 1);
        assert_eq!(i64::from(events[0].prefix.time), descaled / 60);
        assert!(!events[0].prefix.flags.contains(Flags::APPROX));
    }

    /// A step nothing on flash records, seen by a boot's first maintenance read:
    /// the countdown moves to the reading, and no event claims an instant.
    #[test]
    fn a_care_step_before_the_boot_moves_the_countdown_silently() {
        let mut bridge = Bridge::new(utc_at(2026, 12, 7, 12, 0));
        let before = bridge.machine.care;
        replay_care_baseline(&mut bridge.history, utc_at(2026, 12, 7, 9, 0), before);
        bridge.machine.care[DESCALING_KIND] += 1;
        let at = bridge.at();
        bridge.history.finish_replay(at, &bridge.snapshot);

        bridge.publish_counters();
        bridge.advance(15);
        bridge.read_care();
        bridge.advance(300);
        bridge.publish_counters();

        assert!(bridge.events.is_empty());
        let state = bridge.history.detail().care()[DESCALING_KIND];
        assert!(state.moved);
        assert_eq!(state.at_unix, Some(bridge.now));
    }

    /// Replay sees records in no order, so the maintenance counters come from
    /// the newest baseline whichever is read last.
    #[test]
    fn replay_restores_the_newest_care_baseline() {
        let mut bridge = Bridge::new(utc_at(2026, 12, 7, 12, 0));
        let mut older = bridge.machine.care;
        older[DESCALING_KIND] -= 1;
        replay_care_baseline(
            &mut bridge.history,
            utc_at(2026, 12, 7, 11, 0),
            bridge.machine.care,
        );
        replay_care_baseline(&mut bridge.history, utc_at(2026, 12, 6, 0, 0), older);
        let at = bridge.at();
        bridge.history.finish_replay(at, &bridge.snapshot);
        assert_eq!(
            bridge.history.detail().care()[DESCALING_KIND].count,
            bridge.machine.care[DESCALING_KIND]
        );

        bridge.refresh();
        bridge.advance(300);
        bridge.refresh();
        assert!(!bridge.history.detail().care()[DESCALING_KIND].moved);
    }

    /// A link outage inside a boot: the maintenance read after it reports a
    /// step that happened somewhere in the outage, so its event is a catch-up,
    /// even though the lifetime publish that carries it closes a short interval.
    #[test]
    fn a_care_step_across_an_outage_is_approximate() {
        let mut bridge = Bridge::new(utc_at(2026, 12, 7, 9, 0));
        bridge.refresh();
        bridge.advance(300);
        bridge.refresh();

        bridge.advance(MAX_OBSERVATION_GAP_SECS * 2);
        bridge.machine.care[DESCALING_KIND] += 1;
        bridge.publish_counters();
        assert!(care_events(&bridge, DESCALING_KIND).is_empty());
        bridge.advance(15);
        bridge.read_care();
        bridge.advance(300);
        bridge.publish_counters();

        let events = care_events(&bridge, DESCALING_KIND);
        assert_eq!(events.len(), 1);
        assert!(events[0].prefix.flags.contains(Flags::APPROX));
        assert_eq!(i64::from(events[0].prefix.time), bridge.now / 60);
    }

    /// The first sync of a boot writes exactly two records: the anchor that
    /// dates everything written before it, and a BOOT baseline — the latter
    /// rate-limited to one an hour *across reboots*, which only works because
    /// replay found the previous one in the ring.
    #[test]
    fn the_first_sync_writes_an_anchor_and_a_rate_limited_boot_record() {
        let now = utc_at(2026, 2, 2, 9, 0);
        let mut bridge = Bridge::new(now);
        bridge.refresh();
        let at = Now::synced(now, Uptime::from_secs(180 * 60));

        let batch = bridge
            .history
            .on_clock_sync(at, &bridge.snapshot, Some(0x15));
        assert_eq!(batch.len(), 2);

        let mut records = batch.records();
        let (ring, anchor) = records.next().unwrap();
        assert_eq!(ring, Ring::Baseline);
        assert!(anchor.prefix().flags.contains(Flags::ANCHOR));
        assert!(
            !anchor.prefix().time_valid(),
            "the stamp is this boot's uptime"
        );
        assert_eq!(anchor.prefix().stamp(), Stamp::Uptime(180));

        let (_, boot) = records.next().unwrap();
        assert!(boot.prefix().flags.contains(Flags::BOOT));
        assert!(boot.prefix().time_valid());

        // Both encode, and the anchor round-trips into something that dates a
        // record from this boot.
        let mut buf = [0u8; crate::record::MAX_LEN];
        let used = anchor.encode(&mut buf).unwrap();
        let view = RecordView::decode(&buf[..used]).unwrap();
        assert_eq!(view.anchor_unix_minute(), Some((now / 60) as u32));
        let used = boot.encode(&mut buf).unwrap();
        assert_eq!(
            RecordView::decode(&buf[..used]).unwrap().reset_reason(),
            Some(0x15)
        );

        // A second sync in the same hour writes the anchor again but no boot
        // record: OTA development reboots dozens of times a day.
        let later = Now::synced(now + 1800, Uptime::from_secs(210 * 60));
        let batch = bridge.history.on_clock_sync(later, &bridge.snapshot, None);
        assert_eq!(batch.len(), 1);
        assert!(
            batch
                .records()
                .all(|(_, r)| r.prefix().flags.contains(Flags::ANCHOR))
        );

        // An hour on, it writes one again.
        let later = Now::synced(now + 3600, Uptime::from_secs(240 * 60));
        assert_eq!(
            bridge
                .history
                .on_clock_sync(later, &bridge.snapshot, None)
                .len(),
            2
        );
    }

    /// The rate limit is seeded from flash, not from this boot: a BOOT record
    /// replayed out of the ring is what stops the next reboot writing another.
    #[test]
    fn a_replayed_boot_record_holds_the_rate_limit_across_reboots() {
        let written_at = utc_at(2026, 2, 2, 8, 30);
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 9, 0));
        bridge.refresh();

        let mut buf = [0u8; 512];
        let view = round_trip(&mut buf, |b| {
            Baseline::new(Stamp::Unix((written_at / 60) as u32), 4, START_TOTAL, &[])
                .boot(0x01)
                .encode(b)
                .unwrap()
        });
        bridge.history.replay_record(Ring::Baseline, view);

        // 30 minutes after the replayed one: too soon for another.
        let at = Now::synced(utc_at(2026, 2, 2, 9, 0), Uptime::from_secs(60));
        let batch = bridge.history.on_clock_sync(at, &bridge.snapshot, Some(3));
        assert_eq!(
            batch.len(),
            1,
            "only the anchor, the boot record is rate-limited"
        );

        // The floor the clock gets is the newest record the rings held.
        assert_eq!(
            bridge.history.newest_record_unix_minute(),
            Some((written_at / 60) as u32)
        );
    }

    /// Every boot re-seeds, and a ~40 s reboot must not cost a whole hour of
    /// coverage (the dashboard would hedge "~23 cups", "15 h observed" for the
    /// rest of the day).
    ///
    /// End to end, in the order the firmware does it: a session that has been
    /// watching, a graceful shutdown record, a reboot that replays it, and then
    /// the seed and the publishes after it — none of which may hatch an hour
    /// somebody was watching either side of the reboot.
    #[test]
    fn a_graceful_reboot_keeps_the_hour_it_lands_in_observed() {
        let start = utc_at(2026, 3, 10, 9, 0);
        let reboot_at = utc_at(2026, 3, 10, 11, 20);
        let mut bridge = Bridge::new(start);
        bridge.refresh();
        bridge.machine.brew(ESPRESSO);
        bridge.poll_until(reboot_at);
        assert!(!bridge.gap(reboot_at), "the session was watching this hour");

        assert_eq!(bridge.shutdown().len(), 1, "one record on the way out");

        // Forty seconds of flash-and-restart, then the first counter read of the
        // new session a moment after that.
        let mut next = bridge.reboot(reboot_at + 40);
        let earlier = utc_at(2026, 3, 10, 10, 30);
        assert!(!next.gap(earlier), "replay restores the whole hours");
        next.advance(20);
        next.refresh();

        assert!(
            !next.gap(reboot_at),
            "a 60 s hole is inside the observation window, so the hour holds"
        );
        // And it keeps holding: the restored run reaches the hour's start, so
        // every publish after the seed confirms the cell rather than hatching it.
        next.poll_until(reboot_at + 900);
        assert!(!next.gap(reboot_at));
        assert!(!next.gap(earlier));
        assert!(!next.summary().epoch_uncertain);
    }

    /// The other side of the same rule: a hole wider than the observation window
    /// is an outage, whether or not a reboot is in the middle of it, and an
    /// outage hatches the hour it lands in.
    #[test]
    fn a_long_outage_across_a_reboot_still_hatches_its_hour() {
        let start = utc_at(2026, 3, 10, 9, 0);
        let down_at = utc_at(2026, 3, 10, 11, 20);
        let back_at = utc_at(2026, 3, 10, 12, 20);
        let mut bridge = Bridge::new(start);
        bridge.refresh();
        bridge.poll_until(down_at);
        bridge.shutdown();

        let mut next = bridge.reboot(back_at);
        next.refresh();
        assert!(
            next.gap(back_at),
            "nobody watched the first twenty minutes of this hour"
        );
        next.poll_until(back_at + 900);
        assert!(next.gap(back_at), "and the run cannot reach back into it");
        // The hour the device went down in is not claimed either.
        assert!(next.gap(down_at + 1800));
    }

    /// The window itself, which is the module's own observation tolerance
    /// rather than a new one.
    #[test]
    fn restored_coverage_holds_the_observation_window() {
        let newest = utc_at(2026, 3, 10, 11, 20);
        let hour_start = utc_at(2026, 3, 10, 11, 0);
        let mut history = History::new();
        let mut buf = [0u8; 512];
        let view = round_trip(&mut buf, |b| {
            Baseline::new(Stamp::Unix((newest / 60) as u32), 1, START_TOTAL, &[])
                .encode(b)
                .unwrap()
        });
        history.replay_record(Ring::Baseline, view);

        assert_eq!(
            history.restored_coverage(newest + MAX_OBSERVATION_GAP_SECS),
            Some(hour_start),
            "the boundary itself is continuous"
        );
        assert_eq!(
            history.restored_coverage(newest + MAX_OBSERVATION_GAP_SECS + 1),
            None,
            "a second past it is an outage"
        );
        // A clock that came back behind the newest record is two clocks
        // disagreeing, and past the routine SNTP correction it is not coverage.
        assert_eq!(
            history.restored_coverage(newest - MAX_CLOCK_BACKSTEP_SECS),
            Some(hour_start)
        );
        assert_eq!(
            history.restored_coverage(newest - MAX_CLOCK_BACKSTEP_SECS - 1),
            None
        );
        // A cold boot with an empty ring has nothing to be continuous against.
        assert_eq!(History::new().restored_coverage(newest), None);
    }

    /// The shutdown record is a timestamp and nothing else: it is written on
    /// every graceful reboot, which during OTA development is dozens of times a
    /// day, and a full baseline there would both cost half a kilobyte and shoulder
    /// a real daily window out of the recent-day ring.
    #[test]
    fn the_shutdown_record_is_a_timestamp_and_nothing_else() {
        let at = utc_at(2026, 3, 10, 11, 20);
        let mut bridge = Bridge::new(utc_at(2026, 3, 10, 9, 0));
        bridge.refresh();
        bridge.poll_until(at);

        let batch = bridge.history.on_shutdown(bridge.at(), &bridge.snapshot);
        assert_eq!(batch.len(), 1);
        let (ring, record) = batch.records().next().expect("one record");
        assert_eq!(ring, Ring::Baseline);

        let mut buf = [0u8; crate::record::MAX_LEN];
        let used = record.encode(&mut buf).expect("it encodes");
        let view = RecordView::decode(&buf[..used]).expect("and decodes");
        let prefix = *view.prefix();
        assert!(prefix.time_valid());
        assert_eq!(prefix.time, (at / 60) as u32);
        assert_eq!(prefix.total, bridge.machine.total);
        // Not a boot record: it must not spend that record's hourly budget.
        assert!(!prefix.flags.contains(Flags::BOOT));
        assert!(!prefix.flags.contains(Flags::ANCHOR));
        assert!(!view.has_absolute_counters());
        assert!(view.care().is_none());

        // Nothing was mutated, so a shutdown path that runs twice asks for the
        // same record twice rather than corrupting anything.
        assert_eq!(
            batch,
            bridge.history.on_shutdown(bridge.at(), &bridge.snapshot)
        );

        // On replay it does exactly one thing: raise the floor. In particular it
        // does not invent a daily window at a mid-day instant.
        let mut history = History::new();
        history.replay_record(Ring::Baseline, RecordView::decode(&buf[..used]).unwrap());
        assert_eq!(history.newest_record_unix_minute(), Some((at / 60) as u32));
        assert_eq!(history.detail().recent_days().count(), 0);
    }

    /// A boot that never learned the time: the shutdown record would be datable
    /// only by an anchor from the boot that is ending, so there is nothing worth
    /// writing — and everything downstream carries on counting without dating,
    /// which is the one thing that must not turn into a panic.
    #[test]
    fn an_unclocked_shutdown_writes_nothing() {
        let mut bridge = Bridge::unsynced();
        bridge.refresh();
        bridge.machine.brew(ESPRESSO);
        bridge.advance(300);
        bridge.refresh();
        assert!(bridge.shutdown().is_empty(), "no clock, no datable record");

        let mut next = bridge.reboot(0);
        next.synced = false;
        next.advance(300);
        next.refresh(); // the seed, which credits nothing
        next.machine.brew(ESPRESSO);
        next.advance(300);
        next.refresh();
        assert_eq!(next.history.newest_record_unix_minute(), None);
        assert_eq!(next.summary().today, None);
        // Counted, but in no bucket — the rule for everything before a sync.
        assert_eq!(next.history.detail().unclocked_brews(), 1);
    }
}
