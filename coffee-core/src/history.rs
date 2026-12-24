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
mod care;
mod containers;
mod coverage;
mod detail;
mod live;
mod now;
mod replay;
mod summary;
#[cfg(test)]
mod testing;

use core::num::NonZeroU32;

use heapless::Vec;

use crate::brew::Interrupted;
use crate::clock::Uptime;
use crate::record::{
    CARE_KINDS, Flags, MAX_PRODUCTS, Prefix, ProductDelta, Stamp, TOTAL_CODE, is_care_code,
};
use crate::snapshot::{Accepted, Snapshot};
use crate::time::{self, HEATMAP_DAYS, local_day_number};

use anchors::BootAnchor;
use batch::{PendingAnchor, PendingBaseline, PendingHourly};
use care::CareDone;
use live::Unreconciled;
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
    use super::{History, TICKER_LEN};
    use crate::clock::Uptime;
    use crate::history::testing::{
        Bridge, COFFEE, ESPRESSO, RISTRETTO, START_TOTAL, round_trip, utc_at,
    };
    use crate::history::{Batch, Detail, Now, Summary, TickerEntry};
    use crate::record::{Baseline, Flags, ProductDelta, RecordView, Ring, Stamp, VERSION};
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
