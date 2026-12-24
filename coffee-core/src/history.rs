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

use core::num::NonZeroU32;

use heapless::Vec;

use crate::brew::Interrupted;
use crate::care;
use crate::clock::Uptime;
use crate::event::{BrewEvent, BrewSource};
use crate::record::{
    Baseline, BrewTiming, CARE_KINDS, Event, Flags, HourlyDelta, MAX_PRODUCTS, Prefix,
    ProductCount, ProductDelta, RecipeDetail, Record, RecordView, Ring, STRENGTH_UNKNOWN, Stamp,
    TOTAL_CODE, care_code, care_kind, is_care_code,
};
use crate::snapshot::{Accepted, Snapshot};
use crate::time::{
    self, HEATMAP_DAYS, SECS_PER_HOUR, civil_from_days, day_of_year, days_from_civil,
    local_day_number, local_day_start,
};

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

// ---------------------------------------------------------------------------
// Small containers
// ---------------------------------------------------------------------------

/// A fixed-capacity ring of `T`, oldest entry dropped when it wraps.
///
/// Hand-rolled rather than `heapless::Deque` for one reason: [`History::new`]
/// must be `const`, so that the firmware can put a ~18 KiB aggregate straight
/// into `.bss` instead of building it on a task's stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recent<T: Copy, const N: usize> {
    items: [T; N],
    len: u8,
    next: u8,
}

impl<T: Copy, const N: usize> Recent<T, N> {
    /// An empty ring. `fill` is never observable; it only initialises the
    /// backing array.
    pub const fn new(fill: T) -> Self {
        Self {
            items: [fill; N],
            len: 0,
            next: 0,
        }
    }

    /// Appends, dropping the oldest entry once the ring is full.
    pub fn push(&mut self, item: T) {
        self.items[self.next as usize] = item;
        self.next = (self.next + 1) % N as u8;
        if (self.len as usize) < N {
            self.len += 1;
        }
    }

    /// Appends, then moves the new entry back past every entry `earlier` says
    /// it precedes. A full ring drops an entry that precedes its oldest one
    /// rather than evicting anything for it.
    pub fn push_ordered(&mut self, item: T, earlier: impl Fn(&T, &T) -> bool) {
        if self.len as usize == N
            && self
                .iter()
                .next()
                .is_some_and(|oldest| earlier(&item, oldest))
        {
            return;
        }
        self.push(item);
        let start = (self.next as usize + N - self.len as usize) % N;
        for i in (1..self.len as usize).rev() {
            let (here, before) = ((start + i) % N, (start + i - 1) % N);
            if !earlier(&self.items[here], &self.items[before]) {
                break;
            }
            self.items.swap(here, before);
        }
    }

    /// Entries held.
    pub fn len(&self) -> usize {
        self.len as usize
    }

    /// Whether nothing has been pushed yet.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Oldest first.
    pub fn iter(&self) -> impl Iterator<Item = &T> + '_ {
        let start = (self.next as usize + N - self.len as usize) % N;
        (0..self.len as usize).map(move |i| &self.items[(start + i) % N])
    }

    /// The most recently pushed entry.
    pub fn newest(&self) -> Option<&T> {
        if self.len == 0 {
            return None;
        }
        Some(&self.items[(self.next as usize + N - 1) % N])
    }

    /// Forgets everything. The backing array is left as it is — nothing can
    /// read past `len`.
    pub fn clear(&mut self) {
        self.len = 0;
        self.next = 0;
    }
}

/// Absolute per-product counters, packed into parallel arrays.
///
/// `[(u8, u32); N]` would cost 8 bytes an entry to alignment; this costs 5.
/// At 34 stored windows that is the difference between fitting the aggregate
/// budget and not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CounterSet<const N: usize> {
    counts: [u32; N],
    codes: [u8; N],
    len: u8,
    dropped: u8,
}

impl<const N: usize> CounterSet<N> {
    /// An empty set.
    pub const fn new() -> Self {
        Self {
            counts: [0; N],
            codes: [0; N],
            len: 0,
            dropped: 0,
        }
    }

    /// Entries held.
    pub fn len(&self) -> usize {
        self.len as usize
    }

    /// Whether nothing is stored.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Entries that did not fit in `N` slots. Never silent: a display that
    /// cares can say so.
    pub fn dropped(&self) -> u8 {
        self.dropped
    }

    /// The stored count for `code`, or `None` if this set has never seen it.
    ///
    /// A product with no baseline yet is `None` so that it is never differenced
    /// against zero.
    pub fn get(&self, code: u8) -> Option<u32> {
        self.iter().find(|&(c, _)| c == code).map(|(_, v)| v)
    }

    /// Inserts or replaces `code`'s count.
    pub fn set(&mut self, code: u8, count: u32) {
        for i in 0..self.len as usize {
            if self.codes[i] == code {
                self.counts[i] = count;
                return;
            }
        }
        if (self.len as usize) < N {
            self.codes[self.len as usize] = code;
            self.counts[self.len as usize] = count;
            self.len += 1;
        } else {
            self.dropped = self.dropped.saturating_add(1);
        }
    }

    /// Every `(code, count)`, in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (u8, u32)> + '_ {
        (0..self.len as usize).map(move |i| (self.codes[i], self.counts[i]))
    }

    /// Forgets everything, including the drop count.
    pub fn clear(&mut self) {
        self.len = 0;
        self.dropped = 0;
    }

    /// Replaces the contents with a snapshot's per-product counters.
    pub fn replace_from(&mut self, counters: &[(u8, u32)]) {
        self.clear();
        for &(code, count) in counters {
            self.set(code, count);
        }
    }
}

impl<const N: usize> Default for CounterSet<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// Per-product movement over an interval, packed like [`CounterSet`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeltaSet<const N: usize> {
    codes: [u8; N],
    deltas: [u8; N],
    len: u8,
    dropped: u8,
}

impl<const N: usize> DeltaSet<N> {
    /// An empty set.
    pub const fn new() -> Self {
        Self {
            codes: [0; N],
            deltas: [0; N],
            len: 0,
            dropped: 0,
        }
    }

    /// Entries held.
    pub fn len(&self) -> usize {
        self.len as usize
    }

    /// Whether nothing moved.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Entries that did not fit in `N` slots.
    pub fn dropped(&self) -> u8 {
        self.dropped
    }

    /// Adds `delta` to `code`, saturating at 255 (the record format's width).
    pub fn add(&mut self, code: u8, delta: u32) {
        let delta = u8::try_from(delta).unwrap_or(u8::MAX);
        for i in 0..self.len as usize {
            if self.codes[i] == code {
                self.deltas[i] = self.deltas[i].saturating_add(delta);
                return;
            }
        }
        if (self.len as usize) < N {
            self.codes[self.len as usize] = code;
            self.deltas[self.len as usize] = delta;
            self.len += 1;
        } else {
            self.dropped = self.dropped.saturating_add(1);
        }
    }

    /// Every `(code, delta)`, in first-seen order.
    pub fn iter(&self) -> impl Iterator<Item = (u8, u8)> + '_ {
        (0..self.len as usize).map(move |i| (self.codes[i], self.deltas[i]))
    }

    /// `code`'s delta, or 0 if it holds none.
    pub fn get(&self, code: u8) -> u8 {
        self.iter().find(|&(c, _)| c == code).map_or(0, |(_, d)| d)
    }

    /// Removes `code`'s delta and returns it, or 0 if it holds none.
    ///
    /// The slot stays, holding zero, so [`DeltaSet::iter`] still yields the code
    /// — which is what lets a caller drain a set entry by entry and then ask
    /// what is left over, without a second container to remember what it took.
    pub fn take(&mut self, code: u8) -> u8 {
        for i in 0..self.len as usize {
            if self.codes[i] == code {
                return core::mem::take(&mut self.deltas[i]);
            }
        }
        0
    }

    /// Forgets everything.
    pub fn clear(&mut self) {
        self.len = 0;
        self.dropped = 0;
    }
}

impl<const N: usize> Default for DeltaSet<N> {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Time context
// ---------------------------------------------------------------------------

/// What the device believes about "now" when it calls into [`History`].
///
/// Uptime is always available; unix time only once SNTP (or a restored RTC
/// anchor) has landed. Carrying both rather than one is what lets the same code
/// path serve the pre-sync case, whose records are kept, not dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Now {
    /// Monotonic uptime, always known.
    pub uptime: Uptime,
    /// Wall-clock seconds, or `None` before the clock has ever been set.
    pub unix: Option<i64>,
}

impl Now {
    /// A moment with a wall clock behind it.
    pub const fn synced(unix: i64, uptime: Uptime) -> Self {
        Self {
            uptime,
            unix: Some(unix),
        }
    }

    /// A moment before the first sync.
    pub const fn unsynced(uptime: Uptime) -> Self {
        Self { uptime, unix: None }
    }

    /// The record stamp for this moment: unix minutes when the clock is set,
    /// uptime minutes (`TIME_VALID` clear) when it is not.
    pub const fn stamp(self) -> Stamp {
        match self.unix {
            Some(unix) if unix >= 0 => Stamp::Unix((unix / 60) as u32),
            _ => Stamp::from_uptime(self.uptime),
        }
    }
}

// ---------------------------------------------------------------------------
// Aggregate pieces
// ---------------------------------------------------------------------------

/// One entry of the "last few coffees" ticker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct TickerEntry {
    /// When it was seen. `None` means the clock was not set yet, so the entry
    /// is real but undatable — renderers show it as "recent", not as a time.
    pub at_unix: Option<i64>,
    /// Uptime at which it was seen, always known.
    pub uptime: Uptime,
    /// Product code, or a care code (see [`crate::record::CARE_CODE_BASE`]).
    pub code: u8,
    /// Cups. Above 1 the entry is a catch-up, not a single brew.
    pub delta: u8,
    /// Whether the timestamp is fuzzy. True for a catch-up entry, and true for
    /// every brew this device did not watch happen — see
    /// [`History::on_publish`] on why a reconciled brew's instant is an
    /// approximation. Renderers show "~14:32",
    /// not "14:32".
    pub approx: bool,
    /// Millilitres the brew dispensed, or `None` when nothing measured it: a
    /// synthetic entry, a care entry, or one replayed out of a version 1 record.
    /// Never zero for a brew that happened.
    pub volume_ml: Option<u16>,
    /// Ground coffee the brew used, in half-bean units (value = beans × 2) and
    /// summed across the product's shots, or [`STRENGTH_UNKNOWN`] when
    /// nothing measured it. Read it through [`TickerEntry::strength`], which is
    /// the only thing that should ever see the sentinel.
    ///
    /// A bare `u8` with a sentinel rather than an `Option<u8>` because of where
    /// this lives: [`TICKER_LEN`] of these sit inside [`Detail`], and the type
    /// has exactly one spare byte left in the tail its `at_unix`/`uptime` pair
    /// leaves. An `Option<u8>` needs two, which would round the whole entry from
    /// 32 bytes to 40 and cost 64 bytes of a budget with less than that to
    /// spare (see `the_aggregate_stays_inside_its_budget`). `0xFF` is also what
    /// the machine itself sends for "not applicable" and what the flash record
    /// stores ([`STRENGTH_UNKNOWN`]), so no path has to invent a second
    /// spelling of "unknown".
    ///
    /// A *total* rather than shot 1's setting because the question a reader has
    /// of a ticker line is how much coffee went into it: a doppio at 4 beans a
    /// shot reads 8, which is what it ground. Whatever this holds, the flash
    /// record beside it holds the same number ([`crate::record::Event::strength`]
    /// is one byte), so a replayed ticker and a live one cannot disagree.
    pub strength_half_beans: u8,
}

impl TickerEntry {
    /// The value the ticker ring is initialised with; never read, since
    /// nothing past `len` is. All-zero bytes, so the firmware's `static`
    /// holding the history lands in `.bss`: a `.data` copy costs image flash.
    const EMPTY: Self = Self {
        at_unix: None,
        uptime: Uptime::ZERO,
        code: 0,
        delta: 0,
        approx: false,
        volume_ml: None,
        strength_half_beans: 0,
    };

    /// The ticker's order: whether `self` is dated before `other`. Undated
    /// entries are never reordered, since nothing places them.
    fn dated_before(&self, other: &Self) -> bool {
        matches!((self.at_unix, other.at_unix), (Some(a), Some(b)) if a < b)
    }

    /// Ground coffee in half-bean units, or `None` when nothing measured it.
    ///
    /// The accessor exists so that [`TickerEntry::strength_half_beans`]'s
    /// sentinel stops here: a renderer that reached for the field would print
    /// `0xFF` half-beans as 127.5 beans.
    pub const fn strength(&self) -> Option<u8> {
        match self.strength_half_beans {
            STRENGTH_UNKNOWN => None,
            half_beans => Some(half_beans),
        }
    }

    /// The sentinel form of an optional strength, saturated clear of it.
    ///
    /// `0xFE` rather than `0xFF` for a real 255: the sentinel is a value in the
    /// same space, so the one thing this must never do is turn a measurement
    /// into "unknown". Unreachable in practice — each shot is bounded by
    /// `MAX_PLAUSIBLE_STRENGTH_HALF_BEANS` (0x18), so a two-shot total is at
    /// most 48 (see [`crate::brew::total_strength`]) — so it is a clamp here
    /// rather than a check at every call site.
    const fn code_of(strength: Option<u8>) -> u8 {
        match strength {
            Some(half_beans) if half_beans != STRENGTH_UNKNOWN => half_beans,
            Some(_) => STRENGTH_UNKNOWN - 1,
            None => STRENGTH_UNKNOWN,
        }
    }
}

/// How far a [`ReplayedEvent`]'s instant can be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Precision {
    /// Wall-clock time to the second: a [`Flags::TIME_VALID`] record carrying a
    /// brew-timing section.
    Second,
    /// Good to the minute at best. Either the record carries no timing, so the
    /// instant is the start of its stamp's minute, or it was stamped with
    /// uptime and dated through an anchor, whose minute-truncated mapping
    /// leaves the second up to a minute off either way.
    Minute,
}

/// One events-ring record read back for a consumer outside the aggregates: the
/// instant dated through the anchors replay has seen, with the record's timing
/// and brew detail. See [`History::replayed_event`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ReplayedEvent {
    /// Product code, or a care code (see [`crate::record::CARE_CODE_BASE`]).
    pub code: u8,
    /// Operations the record stands for. Above 1 it is a catch-up.
    pub count: u8,
    /// The record's [`Flags::APPROX`]: the instant is an interval, not a brew.
    pub approx: bool,
    /// Unix seconds of the brew's completion (or of the counter read that
    /// revealed a synthetic event), or `None` for an uptime-stamped record whose
    /// boot has no anchor.
    pub completed_unix: Option<i64>,
    /// How far [`ReplayedEvent::completed_unix`] can be trusted.
    pub precision: Precision,
    /// Seconds from the brew's start to its completion, from the record's
    /// timing. `None` on version 1 and 2 records, synthetic and care events, and
    /// a live brew whose duration was not observed.
    pub duration_secs: Option<u16>,
    /// Millilitres dispensed, if measured.
    pub volume_ml: Option<u16>,
    /// Ground coffee in half-bean units summed across the shots, if measured.
    pub strength: Option<u8>,
}

impl ReplayedEvent {
    /// Unix seconds of the brew's start, when both its completion and its
    /// duration are known. Same [`ReplayedEvent::precision`] as the completion.
    pub fn started_unix(&self) -> Option<i64> {
        Some(self.completed_unix? - i64::from(self.duration_secs?))
    }
}

/// One hour of live per-product detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HourWindow {
    /// Start of the interval this window covers, or `None` if it was collected
    /// before the clock was set.
    pub start_unix: Option<i64>,
    /// The machine's total counter at the end of the interval.
    pub total: u32,
    /// Brews in the interval.
    pub brews: u16,
    /// Whether the interval was wider than one hour, or contained an outage.
    pub approx: bool,
    /// Millilitres dispensed by the brews in the interval that were watched
    /// happening. A *lower bound* on the hour's volume, and unavoidably so: a
    /// brew nobody watched has no volume to add, so this is short by whatever
    /// `brews` was reconciled out of the counters. RAM only — the hourly flash
    /// record does not carry it, so it does not survive a reboot.
    pub volume_ml: u32,
    /// Which products moved.
    pub deltas: DeltaSet<WINDOW_PRODUCTS>,
}

impl HourWindow {
    const EMPTY: Self = Self {
        start_unix: None,
        total: 0,
        brews: 0,
        approx: false,
        volume_ml: 0,
        deltas: DeltaSet::new(),
    };
}

/// One local day's absolute baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayWindow {
    /// The local day this baseline was taken at the start of, as a day count
    /// since 1970-01-01 (see [`crate::time::local_day_number`]).
    ///
    /// Not [`credit_instant`]-shifted: a baseline is an *anchor*, an absolute reading at one
    /// instant, where a delta is an interval. A window of days is a difference
    /// of two of these, so tagging each with the day it opens is what makes
    /// `day(d+1).total − day(d).total` read as "day `d`". Both the live path
    /// and replay tag it from the record's own stamp, so the two cannot drift.
    pub local_day: i64,
    /// The machine's total counter at that instant.
    pub total: u32,
    /// Absolute per-product counters at that instant.
    pub counters: CounterSet<WINDOW_PRODUCTS>,
}

impl DayWindow {
    const EMPTY: Self = Self {
        local_day: 0,
        total: 0,
        counters: CounterSet::new(),
    };
}

/// What is known about one maintenance kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CareState {
    /// The machine's counter for this kind, as last read.
    pub count: u16,
    /// Whether the counter has been seen to *move* since boot; the fields below
    /// mean nothing until it has.
    pub moved: bool,
    /// The machine's total counter when this kind last moved — the number
    /// "cups since the last descale" is measured from.
    pub total_then: u32,
    /// When it last moved, or `None` if the clock was not set then: the
    /// watched end of the programme when there was one (see
    /// [`History::on_care_done`]), otherwise the reading that revealed it.
    pub at_unix: Option<i64>,
}

impl CareState {
    const EMPTY: Self = Self {
        count: 0,
        moved: false,
        total_then: 0,
        at_unix: None,
    };
}

/// Personality-per-byte: the scalars a display puts in one line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Records {
    /// The most recent local day with at least one brew.
    pub last_active_day: Option<i64>,
    /// Consecutive local days ending at [`Records::last_active_day`]. Read
    /// through [`Summary::current_streak`], which knows what day it is and can
    /// therefore tell a live streak from a broken one.
    pub streak: u16,
    /// The longest run ever seen.
    pub longest_streak: u16,
}

/// One weekday's share of the typical week, as [`Detail::weekday_profile`]
/// measures it.
///
/// The pair rather than the quotient, because the quotient alone cannot say
/// whether it is worth believing: two brews averaged over one Sunday and two
/// averaged over eight are the same number and very different claims. A display
/// showing a "typical week" has to be able to say which it is holding, and a
/// display building one up over its first fortnight has to be able to say that
/// a column has *no* samples yet — which is what [`WeekdayStat::average`]
/// returning `None` is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct WeekdayStat {
    /// Complete local days of this weekday inside the window that there is data
    /// for. Zero means nothing at all is known about this weekday — which is
    /// not the same fact as "nobody brewed on it".
    pub days: u8,
    /// Brews across those days.
    pub total: u32,
}

impl WeekdayStat {
    /// Brews on an average such day, or `None` while [`WeekdayStat::days`] is
    /// zero.
    ///
    /// A renderer that drew an unsampled weekday as `0` would be claiming a
    /// measured quiet day where there is only an absence of measurement.
    #[must_use]
    pub const fn average(self) -> Option<u16> {
        if self.days == 0 {
            return None;
        }
        // Each day contributes at most `u16::MAX`, so the mean cannot exceed
        // one either; the clamp is belt and braces against a future wider
        // daily counter rather than a reachable case today.
        let mean = self.total / self.days as u32;
        Some(if mean > u16::MAX as u32 {
            u16::MAX
        } else {
            mean as u16
        })
    }
}

// ---------------------------------------------------------------------------
// Detail: the ~16.4 KiB aggregate
// ---------------------------------------------------------------------------

/// Everything a display or dashboard can ask about, built incrementally.
///
/// Lives behind an async mutex in the firmware: far too big to clone out of a
/// critical section, so `render` gets the small [`Summary`] instead and only
/// the display task ever looks in here.
///
/// Not `Copy`: at ~16.4 KiB an implicit copy is a stack overflow,
/// and there is exactly one of these on the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detail {
    /// Brews per UTC hour, saturating at 255, keyed by day-of-year.
    heatmap: [[u8; HOURS_PER_DAY]; HEATMAP_DAYS],
    /// One bit per heatmap cell; set = the interval behind the cell was fully
    /// observed, so its count is a measurement rather than a lower bound.
    ///
    /// Stored the positive way round, even though every reader wants the
    /// negation ([`Detail::is_gap`]): it makes the zero value of the whole
    /// aggregate mean "nothing is known", which is both the honest default and
    /// what puts these ~16.4 KiB in `.bss` rather than `.data` — no flash image,
    /// no boot-time memcpy.
    observed: [u8; GAP_BITMAP_BYTES],
    /// UTC year each heatmap row was last written for, so January does not
    /// render last year's December as live data.
    heat_epoch: [u16; HEATMAP_DAYS],
    /// Brews per local day, keyed by local day-of-year.
    daily: [u16; HEATMAP_DAYS],
    /// Local year each [`Detail::daily`] slot was last written for.
    daily_epoch: [u16; HEATMAP_DAYS],
    /// Local weekday (0 = Monday) × local hour, summed over every week seen.
    typical: [[u16; HOURS_PER_DAY]; DAYS_PER_WEEK],
    /// The last [`RECENT_HOURS`] hourly windows.
    recent_hours: Recent<HourWindow, RECENT_HOURS>,
    /// The last [`RECENT_DAYS`] daily baselines.
    recent_days: Recent<DayWindow, RECENT_DAYS>,
    /// The last [`TICKER_LEN`] brews.
    ticker: Recent<TickerEntry, TICKER_LEN>,
    /// Maintenance state, in [`jura_protocol::stats::MAINTENANCE_KINDS`] order.
    care: [CareState; CARE_KINDS],
    /// Streaks and records.
    records: Records,
    /// Brews counted before the clock was ever set: real, but not datable, so
    /// they are in no bucket. Rendered as "unclocked recent data".
    unclocked_brews: u32,
    /// Buckets refused for exceeding [`MAX_PLAUSIBLE_BUCKET_BREWS`].
    implausible_buckets: u32,
    /// Single counter movements refused for exceeding
    /// [`MAX_PLAUSIBLE_COUNTER_DELTA`], products and maintenance together.
    implausible_deltas: u32,
    /// Event records that did not fit in one publish's batch
    /// ([`MAX_EVENTS_PER_PUBLISH`]). The ticker entry was still made; what was
    /// lost is the record that would have survived a reboot.
    dropped_events: u32,
    /// Counter discontinuities seen (machine swapped or reset).
    epoch_breaks: u32,
    /// Brews watched happening, i.e. [`History::on_brew`] calls folded in.
    brews_live: u32,
    /// Brews reconciled out of a counter delta that no live observation
    /// accounted for. `live + synthetic` is what the buckets hold.
    brews_synthetic: u32,
    /// Millilitres across every brew that was measured. Saturating, and a lower
    /// bound for the same reason [`HourWindow::volume_ml`] is.
    volume_ml_total: u32,
    /// Live-observed brews the machine's own counter never accounted for.
    ///
    /// The tripwire for the whole live-first arrangement: a brew this device
    /// watched from grind to terminal payload, whose product counter then did
    /// not move. An aborted brew the machine counts anyway shows up as a
    /// *synthetic* event, not here; this is the opposite mistake, and it means
    /// the live path is crediting something the machine does not consider a
    /// brew. Nothing is uncounted or double-counted when it happens — the brew
    /// stays credited exactly once, because it was observed.
    live_excess: u32,
    /// Live brews evicted from the reconciliation ring before their counter read
    /// arrived (see [`UNRECONCILED`]).
    unreconciled_dropped: u32,
}

impl Detail {
    /// An aggregate that knows nothing. `const` so the firmware can put it in
    /// `.bss` rather than build 16.4 KiB on a stack.
    pub const fn new() -> Self {
        Self {
            heatmap: [[0; HOURS_PER_DAY]; HEATMAP_DAYS],
            // Every cell starts unknown: nothing has been observed, and the
            // opposite default would claim a year of measured zeroes.
            observed: [0; GAP_BITMAP_BYTES],
            heat_epoch: [0; HEATMAP_DAYS],
            daily: [0; HEATMAP_DAYS],
            daily_epoch: [0; HEATMAP_DAYS],
            typical: [[0; HOURS_PER_DAY]; DAYS_PER_WEEK],
            recent_hours: Recent::new(HourWindow::EMPTY),
            recent_days: Recent::new(DayWindow::EMPTY),
            ticker: Recent::new(TickerEntry::EMPTY),
            care: [CareState::EMPTY; CARE_KINDS],
            records: Records {
                last_active_day: None,
                streak: 0,
                longest_streak: 0,
            },
            unclocked_brews: 0,
            implausible_buckets: 0,
            implausible_deltas: 0,
            dropped_events: 0,
            epoch_breaks: 0,
            brews_live: 0,
            brews_synthetic: 0,
            volume_ml_total: 0,
            live_excess: 0,
            unreconciled_dropped: 0,
        }
    }

    // -- heatmap ------------------------------------------------------------

    /// Brews in a UTC heatmap cell, or `None` if the row belongs to an epoch
    /// the rolling year has already passed (absent, not zero).
    pub fn heatmap_cell(&self, day_index: usize, hour: usize, now_unix: i64) -> Option<u8> {
        if day_index >= HEATMAP_DAYS || hour >= HOURS_PER_DAY {
            return None;
        }
        let slot = time::DaySlot {
            index: day_index as u16,
            epoch: self.heat_epoch[day_index],
        };
        if !time::slot_is_live(slot, time::heatmap_slot(now_unix)) {
            return None;
        }
        Some(self.heatmap[day_index][hour])
    }

    /// Whether a heatmap cell's interval contains unobserved time.
    ///
    /// A `true` here is what a renderer must hatch rather than draw: a gap is
    /// not a quiet hour.
    pub fn is_gap(&self, day_index: usize, hour: usize) -> bool {
        if day_index >= HEATMAP_DAYS || hour >= HOURS_PER_DAY {
            return true;
        }
        let bit = day_index * HOURS_PER_DAY + hour;
        self.observed[bit / 8] & (1 << (bit % 8)) == 0
    }

    /// Brews on a local day, or `None` if that day is outside the rolling year
    /// (absent, not zero).
    pub fn daily(&self, local_day: i64) -> Option<u16> {
        let (index, epoch) = daily_slot(local_day);
        (self.daily_epoch[index] == epoch).then(|| self.daily[index])
    }

    /// The typical-week aggregate: brews summed over every week seen, by local
    /// weekday (0 = Monday) and local hour.
    pub fn typical(&self, weekday: usize, hour: usize) -> u16 {
        if weekday >= DAYS_PER_WEEK || hour >= HOURS_PER_DAY {
            return 0;
        }
        self.typical[weekday][hour]
    }

    /// Distinct ISO weeks the rolling-year daily totals hold data for — how
    /// much evidence is behind [`Detail::typical`].
    ///
    /// Derived from [`Detail::daily`] rather than tallied as the weeks go by, so
    /// that it survives a reboot. A tally can only be incremented where a week
    /// is observed to turn over, which is a local midnight tick; replay sees no
    /// midnights, only records arriving in no order, and no flash record
    /// carries a week count. The daily totals *are* rebuilt by replay, so
    /// counting weeks off them costs no state and cannot drift from what the
    /// heatmap and the weekday profile were built out of.
    ///
    /// The window ends at the newest day with data rather than at "today": this
    /// type has no clock, and the daily slots the rolling year has already
    /// reused are exactly the ones older than a year behind that day.
    ///
    /// A week whose every watched day was quiet still counts live and does not
    /// after a replay, because an all-zero day leaves no hourly delta to credit
    /// — the same asymmetry [`Detail::daily`] itself has, not one this adds.
    pub fn weeks_seen(&self) -> u16 {
        let Some(newest) = self.newest_daily_day() else {
            return 0;
        };
        let mut weeks = 0u16;
        let mut last = None;
        // Days descend one at a time, so a week is left behind for good once it
        // changes: counting the changes counts the distinct weeks, with no set
        // to hold and no order to assume.
        for back in 0..HEATMAP_DAYS as i64 {
            let day = newest - back;
            if self.daily(day).is_none() {
                continue;
            }
            let (year, month, day_of_month) = civil_from_days(day);
            let week = time::iso_week(year, month, day_of_month);
            if last != Some(week) {
                last = Some(week);
                weeks = weeks.saturating_add(1);
            }
        }
        weeks
    }

    /// The most recent local day the daily totals hold, or `None` while they
    /// hold nothing.
    fn newest_daily_day(&self) -> Option<i64> {
        let mut newest: Option<i64> = None;
        for (index, &epoch) in self.daily_epoch.iter().enumerate() {
            // Year 0 is the never-written slot — no real local date lands in it,
            // which is what lets the all-zero `Detail::new` stay in `.bss`.
            if epoch == 0 {
                continue;
            }
            let day = days_from_civil(i32::from(epoch), 1, 1) + index as i64;
            // A slot index is `day_of_year - 1`, so index 365 of a common year
            // names a date that does not exist; the round trip rejects it rather
            // than reading it as the next January.
            if daily_slot(day) != (index, epoch) {
                continue;
            }
            newest = Some(newest.map_or(day, |seen| seen.max(day)));
        }
        newest
    }

    /// The typical week: one [`WeekdayStat`] per local weekday, Monday first,
    /// over the [`TYPICAL_WINDOW_DAYS`] complete local days ending *yesterday*.
    ///
    /// Built from [`Detail::daily`] rather than from [`Detail::typical`] because
    /// of the divisor. `typical` is a running sum
    /// over [`Detail::weeks_seen`] weeks, so dividing it by that count spreads
    /// this week's Monday over a Friday that has not happened yet, understating
    /// every weekday still ahead of today — worst on a Monday morning, when six
    /// sevenths of the chart is a week short. Walking the daily totals instead
    /// means each column is divided by the number of days that actually fed it.
    ///
    /// Today is excluded. It is a partial day: averaging a
    /// Friday morning into "a typical Friday" would drag that column down all
    /// morning and let it climb back all afternoon, so the chart would move
    /// while nothing about the kitchen changed. Today has the display's whole
    /// TODAY column to itself; this is what it is read against.
    ///
    /// Days with no data are skipped rather than counted as zero, so a weekday
    /// the board has never watched comes back with `days == 0` and no average at
    /// all. A day the board *did* watch and on which nobody brewed is
    /// [`Detail::daily`] `== Some(0)` — the midnight boundary writes that
    /// measured zero — so quiet days do pull an average down, as they should.
    pub fn weekday_profile(&self, now_unix: i64) -> [WeekdayStat; DAYS_PER_WEEK] {
        let mut out = [WeekdayStat::default(); DAYS_PER_WEEK];
        let today = local_day_number(now_unix);
        for back in 1..=TYPICAL_WINDOW_DAYS as i64 {
            let day = today - back;
            let Some(count) = self.daily(day) else {
                continue;
            };
            let (year, month, day_of_month) = civil_from_days(day);
            // `time::weekday` is 1 = Monday; the array is 0 = Monday, which is
            // the order `time::WEEKDAY_INITIALS` and every caller use.
            let weekday = usize::from(time::weekday(year, month, day_of_month) - 1);
            let slot = &mut out[weekday.min(DAYS_PER_WEEK - 1)];
            slot.days = slot.days.saturating_add(1);
            slot.total = slot.total.saturating_add(u32::from(count));
        }
        out
    }

    /// The local hour with the most brews across the typical week, and how
    /// many. `None` while nothing has been recorded.
    pub fn peak_hour(&self) -> Option<(u8, u16)> {
        let mut best: Option<(u8, u16)> = None;
        for hour in 0..HOURS_PER_DAY {
            let sum: u16 = self
                .typical
                .iter()
                .map(|day| day[hour])
                .fold(0u16, |a, b| a.saturating_add(b));
            if sum > 0 && best.is_none_or(|(_, b)| sum > b) {
                best = Some((hour as u8, sum));
            }
        }
        best
    }

    /// The last few brews, oldest first.
    pub fn ticker(&self) -> impl Iterator<Item = &TickerEntry> + '_ {
        self.ticker.iter()
    }

    /// The recent hourly windows, oldest first.
    pub fn recent_hours(&self) -> impl Iterator<Item = &HourWindow> + '_ {
        self.recent_hours.iter()
    }

    /// The recent daily baselines, oldest first.
    pub fn recent_days(&self) -> impl Iterator<Item = &DayWindow> + '_ {
        self.recent_days.iter()
    }

    /// Maintenance state, in wire order.
    pub fn care(&self) -> &[CareState; CARE_KINDS] {
        &self.care
    }

    /// Brews counted while the clock was unset, and therefore in no bucket.
    pub fn unclocked_brews(&self) -> u32 {
        self.unclocked_brews
    }

    /// Buckets refused as implausible (see [`MAX_PLAUSIBLE_BUCKET_BREWS`]).
    pub fn implausible_buckets(&self) -> u32 {
        self.implausible_buckets
    }

    /// Single counter movements refused as implausible (see
    /// [`MAX_PLAUSIBLE_COUNTER_DELTA`]): a product or maintenance counter that
    /// moved further in one interval than anything real could.
    pub fn implausible_deltas(&self) -> u32 {
        self.implausible_deltas
    }

    /// Event records lost to a full batch (see [`MAX_EVENTS_PER_PUBLISH`]).
    ///
    /// Never silent, like every other overflow here: the movement is in the
    /// ticker and in the bucket either way, but no record carries it across a
    /// reboot.
    pub fn dropped_events(&self) -> u32 {
        self.dropped_events
    }

    /// Counter discontinuities seen.
    pub fn epoch_breaks(&self) -> u32 {
        self.epoch_breaks
    }

    /// Brews watched happening on the PROGRESS characteristic.
    pub fn brews_live(&self) -> u32 {
        self.brews_live
    }

    /// Brews reconciled out of the machine's counters afterwards. Together with
    /// [`Detail::brews_live`] this is every brew in the buckets, split by how it
    /// came to be known.
    pub fn brews_synthetic(&self) -> u32 {
        self.brews_synthetic
    }

    /// Millilitres across every brew that was measured — a lower bound on the
    /// volume actually dispensed, since the reconciled brews measured nothing.
    pub fn volume_ml_total(&self) -> u32 {
        self.volume_ml_total
    }

    /// Live-observed brews the machine's counters never accounted for (see the
    /// field docs — this is the one to watch when the live path is suspect).
    pub fn live_excess(&self) -> u32 {
        self.live_excess
    }

    /// Live brews evicted from the reconciliation ring before their counter read
    /// arrived, each of which is one brew credited twice: once live and once as
    /// a synthetic catch-up (see [`UNRECONCILED`]).
    pub fn unreconciled_dropped(&self) -> u32 {
        self.unreconciled_dropped
    }

    // -- mutation -----------------------------------------------------------

    /// Rolls a heatmap row over to a new epoch: the year has come round, so the
    /// old day's counts are gone and its hours are unknown again.
    ///
    /// Returns whether the row now belongs to `slot`'s epoch, i.e. whether the
    /// caller may write to it. Rows only ever roll forward: a row already
    /// written for a later year is left alone, so a stale record — a CRC-valid
    /// item a half-erased page kept from the ring's previous cycle, or a clock
    /// that stepped backwards — cannot wipe a live day and put year-old counts
    /// in its place.
    fn touch_heat_row(&mut self, slot: time::DaySlot) -> bool {
        let index = slot.index as usize;
        if self.heat_epoch[index] == slot.epoch {
            return true;
        }
        if self.heat_epoch[index] > slot.epoch {
            return false;
        }
        self.heat_epoch[index] = slot.epoch;
        self.heatmap[index] = [0; HOURS_PER_DAY];
        for hour in 0..HOURS_PER_DAY {
            self.set_gap(index, hour, true);
        }
        true
    }

    /// The daily-totals slot for a local day, rolled over if the year has come
    /// round — or `None` if the slot already holds a later year's total (see
    /// [`Detail::touch_heat_row`] for why that is refused rather than
    /// overwritten).
    fn touch_daily_slot(&mut self, local_day: i64) -> Option<usize> {
        let (index, epoch) = daily_slot(local_day);
        if self.daily_epoch[index] > epoch {
            return None;
        }
        if self.daily_epoch[index] != epoch {
            self.daily_epoch[index] = epoch;
            self.daily[index] = 0;
        }
        Some(index)
    }

    fn set_gap(&mut self, day_index: usize, hour: usize, gap: bool) {
        let bit = day_index * HOURS_PER_DAY + hour;
        let (byte, mask) = (bit / 8, 1u8 << (bit % 8));
        if gap {
            self.observed[byte] &= !mask;
        } else {
            self.observed[byte] |= mask;
        }
    }

    /// Marks the cell containing `unix` as unobserved.
    fn mark_gap_at(&mut self, unix: i64) {
        let slot = time::heatmap_slot(unix);
        if !self.touch_heat_row(slot) {
            return;
        }
        let hour = time::utc(unix).hour as usize;
        self.set_gap(slot.index as usize, hour, true);
    }

    /// Marks the cell containing `unix` as observed.
    ///
    /// The mirror of [`Detail::mark_gap_at`], and used in exactly one place that
    /// one is not: a seeding publish whose coverage run was *restored* from the
    /// records on flash (see [`History::restored_coverage`]). Everywhere else a
    /// cell is cleared it is [`History::cover`]'s job, from a reading this
    /// session took.
    fn mark_observed_at(&mut self, unix: i64) {
        let slot = time::heatmap_slot(unix);
        if !self.touch_heat_row(slot) {
            return;
        }
        let hour = time::utc(unix).hour as usize;
        self.set_gap(slot.index as usize, hour, false);
    }

    /// Marks every UTC hour cell from `from` to `to` inclusive as unobserved.
    fn mark_gap_range(&mut self, from: i64, to: i64) {
        let mut hour = from - time::mod_floor(from, SECS_PER_HOUR);
        let last = to - time::mod_floor(to, SECS_PER_HOUR);
        // A gap longer than the whole ring erases the ring, no more.
        let mut budget = HEATMAP_CELLS;
        while hour <= last && budget > 0 {
            self.mark_gap_at(hour);
            hour += SECS_PER_HOUR;
            budget -= 1;
        }
    }
}

impl Default for Detail {
    fn default() -> Self {
        Self::new()
    }
}

/// `(index, epoch)` of a local day in the rolling-year daily totals.
fn daily_slot(local_day: i64) -> (usize, u16) {
    let (year, month, day) = civil_from_days(local_day);
    ((day_of_year(year, month, day) - 1) as usize, year as u16)
}

// ---------------------------------------------------------------------------
// Summary: the ~200-byte cross-critical-section product
// ---------------------------------------------------------------------------

/// The small, `Copy` view of the history, sized to be cloned out of a critical
/// section.
///
/// `metrics::render` is a plain `fn` called from the HTTP handler, so whatever
/// it reads has to come out from behind a `critical_section::Mutex`, which
/// rules out the 16.4 KiB [`Detail`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Summary {
    /// Brews so far in the current local day, or `None` when the clock is not
    /// set (there is no "today" without one).
    pub today: Option<u16>,
    /// Brews so far in the current ISO week (Monday-based, local).
    pub this_week: Option<u16>,
    /// Whether the BLE session to the dongle is up. Straight from the snapshot:
    /// "no machine in range" is a normal screen, not an error one.
    pub connected: bool,
    /// When the counters were last refreshed. The renderer turns this into an
    /// age against its own `now`, so the value does not go stale in here.
    pub last_success: Option<Uptime>,
    /// Whether the device knows what time it is.
    pub time_synced: bool,
    /// Wall-clock seconds this summary was built at.
    pub now_unix: Option<i64>,
    /// Consecutive local days with at least one brew, ending today or
    /// yesterday. Zero once the run is broken.
    pub current_streak: u16,
    /// The longest run ever seen.
    pub longest_streak: u16,
    /// The local hour of the typical week's peak, and its total.
    pub peak_hour: Option<(u8, u16)>,
    /// Hours of the current local day whose interval was fully observed.
    pub observed_hours_today: u8,
    /// Hours of the current local day that overlap an outage. A display must
    /// not present [`Summary::today`] as exact while this is non-zero.
    pub gap_hours_today: u8,
    /// Whether something happened that makes the recent counts unreliable — a
    /// counter discontinuity, or a bucket refused as implausible. Cleared at
    /// the next local midnight.
    pub epoch_uncertain: bool,
    /// Cups brewed since each maintenance kind last moved, or `None` where it
    /// has not been seen to move.
    pub cups_since_care: [Option<u32>; CARE_KINDS],
    /// Publishes folded in since boot. Lets a consumer tell "the publish I was
    /// told about" from "three newer ones landed".
    pub generation: u32,
    /// Brews watched happening since boot ([`Detail::brews_live`]).
    pub brews_live: u32,
    /// Brews reconciled out of the counters since boot
    /// ([`Detail::brews_synthetic`]). The ratio against `brews_live` is how much
    /// of the history is a measurement rather than an inference.
    pub brews_synthetic: u32,
    /// Millilitres across every brew that was measured
    /// ([`Detail::volume_ml_total`]) — a lower bound.
    pub volume_ml_total: u32,
    /// Live-observed brews the machine's counters never accounted for
    /// ([`Detail::live_excess`]).
    pub live_excess: u32,
    /// Millilitres measured on the current local day, or `None` when there is no
    /// clock to say which day that is (the condition [`Summary::today`] is
    /// absent for).
    ///
    /// Summed on demand out of [`Detail::recent_hours`] plus the hour in
    /// progress rather than kept in a per-day array: 366 days of `u32` is 1.4
    /// KiB the aggregate's budget does not have, and the 26-window ring covers
    /// any local day. Hours the device never observed are not in the ring, and
    /// a reconciled brew measured nothing, so the figure is a lower bound on
    /// what the machine poured today. `Some(0)` is therefore
    /// "nothing measured today", which is a different claim from `None`.
    pub volume_today_ml: Option<u32>,
}

impl Summary {
    /// The summary of a history that has seen nothing.
    pub const fn new() -> Self {
        Self {
            today: None,
            this_week: None,
            connected: false,
            last_success: None,
            time_synced: false,
            now_unix: None,
            current_streak: 0,
            longest_streak: 0,
            peak_hour: None,
            observed_hours_today: 0,
            gap_hours_today: 0,
            epoch_uncertain: false,
            cups_since_care: [None; CARE_KINDS],
            generation: 0,
            brews_live: 0,
            brews_synthetic: 0,
            volume_ml_total: 0,
            live_excess: 0,
            volume_today_ml: None,
        }
    }
}

impl Default for Summary {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Batch: records to write
// ---------------------------------------------------------------------------

/// An hourly record waiting to be encoded, owning its delta list.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingHourly {
    prefix: Prefix,
    deltas: Vec<ProductDelta, MAX_PRODUCTS>,
}

/// A baseline record waiting to be encoded, owning its counter list.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingBaseline {
    prefix: Prefix,
    counters: Vec<ProductCount, MAX_PRODUCTS>,
    care: Option<[u16; CARE_KINDS]>,
    machine_serial: Option<u16>,
    /// Why the chip restarted, on [`Flags::BOOT`] records.
    reset_reason: Option<u8>,
}

/// The anchor record waiting to be encoded.
///
/// Its own shape rather than a second [`PendingBaseline`] because it carries no
/// counters at all — sixteen bytes against half a kilobyte, and a [`Batch`] is
/// returned by value onto the history task's stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingAnchor {
    prefix: Prefix,
    /// The unix minute the prefix's uptime stamp maps to.
    unix_minute: u32,
}

/// The records one [`History`] step wants written.
///
/// Owned, because a state machine cannot hand back references into itself. The
/// borrowed [`Record`] values the firmware encodes are produced on demand by
/// [`Batch::records`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Batch {
    hourly: Option<PendingHourly>,
    anchor: Option<PendingAnchor>,
    baseline: Option<PendingBaseline>,
    events: Vec<Event, MAX_EVENTS_PER_PUBLISH>,
}

impl Batch {
    /// An empty batch.
    pub const fn new() -> Self {
        Self {
            hourly: None,
            anchor: None,
            baseline: None,
            events: Vec::new(),
        }
    }

    /// Records in the batch.
    pub fn len(&self) -> usize {
        usize::from(self.hourly.is_some())
            + usize::from(self.anchor.is_some())
            + usize::from(self.baseline.is_some())
            + self.events.len()
    }

    /// Whether nothing needs writing.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every record, paired with the ring it belongs in.
    ///
    /// Order is hourly, then the baseline ring's records (the anchor first, so
    /// that a ring which loses its tail keeps the record that dates the rest),
    /// then events — the order a replay would rather see them in, though nothing
    /// depends on it: every record carries its own absolute total, so no reader
    /// trusts a sequence.
    pub fn records(&self) -> impl Iterator<Item = (Ring, Record<'_>)> + '_ {
        self.hourly
            .iter()
            .map(|h| {
                (
                    Ring::Hourly,
                    Record::Hourly(HourlyDelta {
                        prefix: h.prefix,
                        deltas: &h.deltas,
                    }),
                )
            })
            .chain(self.anchor.iter().map(|a| {
                (
                    Ring::Baseline,
                    Record::Baseline(Baseline {
                        prefix: a.prefix,
                        counters: &[],
                        care: None,
                        machine_serial: None,
                        reset_reason: None,
                        anchor_unix_minute: Some(a.unix_minute),
                    }),
                )
            }))
            .chain(self.baseline.iter().map(|b| {
                (
                    Ring::Baseline,
                    Record::Baseline(Baseline {
                        prefix: b.prefix,
                        counters: &b.counters,
                        care: b.care,
                        machine_serial: b.machine_serial,
                        reset_reason: b.reset_reason,
                        anchor_unix_minute: None,
                    }),
                )
            }))
            .chain(
                self.events
                    .iter()
                    .map(|e| (Ring::Events, Record::Event(*e))),
            )
    }

    /// The event records only — the ticker's half of the batch.
    pub fn events(&self) -> &[Event] {
        &self.events
    }
}

// ---------------------------------------------------------------------------
// The state machine
// ---------------------------------------------------------------------------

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

/// One boot's `(uptime, unix)` mapping, as an anchor record carries it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BootAnchor {
    /// The boot whose stamps this dates.
    boot_id: u16,
    /// The anchor record's own uptime stamp, in minutes.
    uptime_minutes: u32,
    /// The unix minute that uptime was.
    unix_minute: u32,
}

/// A record replay could not date yet, reduced to what the aggregates need.
///
/// Not the record itself: a baseline's counter list is up to 63 entries,
/// and holding [`MAX_PENDING_REPLAY`] of those would cost more RAM than the
/// whole aggregate. What survives here is what a *dated* record would have
/// contributed — brews for the buckets, one entry for the ticker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Deferred {
    /// The boot whose anchor would date it.
    boot_id: u16,
    /// The prefix's stamp: minutes of uptime, since `TIME_VALID` was clear.
    uptime_minutes: u32,
    /// Which ring it came from. Hourly records carry brews, events carry one
    /// ticker entry; baselines are never deferred (see [`History::defer`]).
    ring: Ring,
    /// Hourly: brews in the record. Events: the entry's delta.
    count: u16,
    /// Events: the product code.
    code: u8,
    /// Whether the record's interval was fuzzy.
    approx: bool,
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

/// What makes a replayed record the same record as another one.
///
/// `total` is in the key because it is absolute: two records from the same boot
/// stamped in the same minute with the same lifetime counter cannot describe
/// two different things, unless they are events for different codes. One
/// publish writes an event per product and care kind that moved, all with the
/// same stamp and total, so an event's code is in the key too, as it is in the
/// backend's event id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ReplayKey {
    /// The prefix's `time` field, whatever it means.
    time: u32,
    /// The prefix's absolute total.
    total: u32,
    /// The prefix's boot id — what tells two boots' uptime stamps apart.
    boot_id: u16,
    /// [`Ring::index`], since hourly and event records are byte-identical.
    ring: u8,
    /// An event record's code; 0 for the other rings.
    code: u8,
}

impl ReplayKey {
    /// The value the memo ring is initialised with; never read, since nothing
    /// past `len` is. All-zero for the reason given on [`TickerEntry::EMPTY`].
    const EMPTY: Self = Self {
        time: 0,
        total: 0,
        boot_id: 0,
        ring: 0,
        code: 0,
    };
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

    // -- brews --------------------------------------------------------------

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

    // -- care ---------------------------------------------------------------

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

    // -- publish ------------------------------------------------------------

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

    // -- replay -------------------------------------------------------------

    /// Folds a decoded record back into the aggregates.
    ///
    /// The ring is a parameter because hourly and event records are
    /// byte-identical: what tells them apart is where they were
    /// stored, not what they contain.
    ///
    /// Replay must tolerate out-of-order, duplicate and stale records: a
    /// half-erased page can hand back CRC-valid items from a previous ring
    /// cycle, and a corrupted page-state map can rotate the iteration start. So
    /// nothing here treats the input as a sequence — every record is bucketed
    /// strictly by its own timestamp, and a record already folded in is skipped
    /// (see [`REPLAY_MEMO`]).
    ///
    /// # Records written before their boot's first sync
    ///
    /// Those carry `(boot_id, uptime_minutes)` instead of wall-clock time
    /// (`TIME_VALID` clear). They are not dropped: an [`Flags::ANCHOR`] record
    /// from the same boot maps that pair onto unix time, and a record that
    /// arrives before its anchor is held ([`MAX_PENDING_REPLAY`]) until one
    /// does. What is still undated when [`History::finish_replay`] runs is
    /// counted as [`Detail::unclocked_brews`] — real, but in no bucket.
    ///
    /// # Ring order
    ///
    /// The baseline ring has to be replayed before the event ring: an event is
    /// added to the restored product counters only if its baseline is already
    /// known. Everything else here works in any order.
    pub fn replay_record(&mut self, ring: Ring, view: RecordView<'_>) {
        let prefix = *view.prefix();

        // An anchor record is not history, it is the key that dates history:
        // its prefix stamp is an uptime and its section says what unix minute
        // that uptime was.
        if prefix.flags.contains(Flags::ANCHOR)
            && !prefix.time_valid()
            && let Some(minute) = view.anchor_unix_minute()
        {
            self.register_anchor(prefix.boot_id, prefix.time, minute);
            return;
        }

        if self.replay_duplicate(ring, &prefix, view) {
            return;
        }

        let unix = self.replay_unix(&prefix);
        if ring == Ring::Events {
            self.advance_restored(&prefix, unix, view);
        }
        if !self.seeded {
            self.live_total = self.live_total.max(Some(prefix.total));
        }

        let Some(unix) = unix else {
            return self.defer(ring, &prefix, view);
        };
        self.note_newest(unix);
        self.apply_replayed(ring, unix, &prefix, view);
    }

    /// Settles what replay left open, and seeds the live baselines from the
    /// current snapshot when no baseline on flash did.
    ///
    /// Also settles the undatable records: whatever is still waiting for an
    /// anchor belongs to a boot that never got one (power lost before the first
    /// sync), so its brews are counted as [`Detail::unclocked_brews`] and its
    /// ticker entries keep an unknown time rather than a fabricated one.
    ///
    /// The live baseline is never seeded from zero: a zero baseline turns the
    /// first publish after boot into one fabricated event per product, each the
    /// size of the machine's lifetime.
    pub fn finish_replay(&mut self, now: Now, snapshot: &Snapshot) {
        for entry in core::mem::take(&mut self.pending) {
            match entry.ring {
                Ring::Hourly => {
                    self.detail.unclocked_brews = self
                        .detail
                        .unclocked_brews
                        .saturating_add(u32::from(entry.count));
                }
                Ring::Events => self.detail.ticker.push(entry.ticker(None)),
                Ring::Baseline => {}
            }
        }

        // A reading taken before restored counters were ready still arrives
        // through `on_publish`, which has the difference to credit.
        if !self.seeded && snapshot.last_success.is_some() {
            self.rebaseline(now, snapshot);
        }
        self.bucket.reset(now.unix);
    }

    /// Newest wall-clock minute any replayed record was stamped with.
    ///
    /// The rings are a hard monotonic lower bound on "now" and — unlike the
    /// network — they are available at boot, so this is what the firmware feeds
    /// its clock as a floor below which a sync answer is refused.
    pub fn newest_record_unix_minute(&self) -> Option<u32> {
        let unix = self.newest_record_unix?;
        u32::try_from(unix / 60).ok()
    }

    /// An events-ring record as a consumer outside the aggregates reads it,
    /// dated through the anchors replay has registered so far.
    ///
    /// Call it after [`History::replay_record`] has seen the whole ring, so
    /// every anchor on flash is known; it mutates nothing and suppresses no
    /// duplicates. `None` for another ring's record or one with no entry.
    pub fn replayed_event(&self, ring: Ring, view: RecordView<'_>) -> Option<ReplayedEvent> {
        if ring != Ring::Events {
            return None;
        }
        let prefix = view.prefix();
        let entry = view.product_deltas().next()?;
        let timing = view.brew_timing();
        let (completed_unix, precision) = self.date_record(prefix, timing);
        Some(ReplayedEvent {
            code: entry.code,
            count: entry.delta,
            approx: prefix.flags.contains(Flags::APPROX),
            completed_unix,
            precision,
            duration_secs: timing.and_then(BrewTiming::duration_secs),
            volume_ml: view.brew_volume_ml(),
            strength: view.brew_strength(),
        })
    }

    /// Unix seconds of a record's completion and how far they can be trusted,
    /// as [`History::replayed_event`] dates an events-ring record: the prefix's
    /// minute (through its boot's anchor when uptime-stamped) plus the timing's
    /// second. `None` for an uptime stamp whose boot has no anchor.
    pub fn date_record(
        &self,
        prefix: &Prefix,
        timing: Option<BrewTiming>,
    ) -> (Option<i64>, Precision) {
        let precision = match timing {
            Some(_) if prefix.time_valid() => Precision::Second,
            _ => Precision::Minute,
        };
        let completed = self
            .replay_unix(prefix)
            .map(|unix| unix + timing.map_or(0, |t| i64::from(t.end_second())));
        (completed, precision)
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

    // -- replay internals ---------------------------------------------------

    /// Learns one boot's `(uptime, unix)` mapping and dates everything that was
    /// waiting for it.
    fn register_anchor(&mut self, boot_id: u16, uptime_minutes: u32, unix_minute: u32) {
        let anchor = BootAnchor {
            boot_id,
            uptime_minutes,
            unix_minute,
        };
        // One anchor per boot, and the one with the highest uptime wins:
        // [`History::dated`] refuses any stamp past its anchor's own uptime, so
        // a higher anchor dates strictly more of that boot's records. Replay
        // sees records in no order — a half-erased page can hand back the ring
        // from anywhere — so "whichever arrived last" would let an earlier
        // anchor undate every record written after it.
        let slot = self
            .anchors
            .iter()
            .position(|a| a.is_some_and(|a| a.boot_id == boot_id))
            .unwrap_or(self.next_anchor as usize);
        let superseded = self.anchors[slot]
            .is_none_or(|held| held.boot_id != boot_id || held.uptime_minutes <= uptime_minutes);
        if superseded {
            self.anchors[slot] = Some(anchor);
        }
        if slot == self.next_anchor as usize {
            self.next_anchor = (self.next_anchor + 1) % MAX_REPLAY_ANCHORS as u8;
        }

        for entry in core::mem::take(&mut self.pending) {
            match self.dated(entry.boot_id, entry.uptime_minutes) {
                Some(unix) => {
                    self.note_newest(unix);
                    self.apply_deferred(entry, unix);
                }
                // Still waiting; the push cannot fail, the vector was full at
                // most and every retained entry came out of it.
                None => {
                    let _ = self.pending.push(entry);
                }
            }
        }
    }

    /// The wall-clock instant a replayed record describes, if it has one.
    fn replay_unix(&self, prefix: &Prefix) -> Option<i64> {
        if prefix.time_valid() {
            return Some(i64::from(prefix.time) * 60);
        }
        self.dated(prefix.boot_id, prefix.time)
    }

    /// Dates an uptime stamp through the anchor of its own boot.
    ///
    /// Refuses a stamp *later* than the anchor's own: everything a boot writes
    /// after its first sync carries wall-clock time, so an uptime stamp past
    /// the anchor is a truncated-`boot_id` collision between two boots rather
    /// than a record this anchor may speak for.
    fn dated(&self, boot_id: u16, uptime_minutes: u32) -> Option<i64> {
        let anchor = self
            .anchors
            .iter()
            .flatten()
            .find(|a| a.boot_id == boot_id)?;
        if uptime_minutes > anchor.uptime_minutes {
            return None;
        }
        let minute = i64::from(anchor.unix_minute) - i64::from(anchor.uptime_minutes)
            + i64::from(uptime_minutes);
        (minute > 0).then_some(minute * 60)
    }

    /// Holds a record that has no anchor yet, reduced to what a dated one would
    /// have contributed.
    fn defer(&mut self, ring: Ring, prefix: &Prefix, view: RecordView<'_>) {
        match ring {
            Ring::Hourly => {
                let brews: u32 = view.product_deltas().map(|d| u32::from(d.delta)).sum();
                self.push_deferred(Deferred {
                    boot_id: prefix.boot_id,
                    uptime_minutes: prefix.time,
                    ring,
                    count: u16::try_from(brews).unwrap_or(u16::MAX),
                    code: 0,
                    approx: prefix.flags.contains(Flags::APPROX),
                });
            }
            Ring::Events => {
                for delta in view.product_deltas() {
                    self.push_deferred(Deferred {
                        boot_id: prefix.boot_id,
                        uptime_minutes: prefix.time,
                        ring,
                        count: u16::from(delta.delta),
                        code: delta.code,
                        approx: prefix.flags.contains(Flags::APPROX),
                    });
                }
            }
            // A baseline is far too big to hold, and its dated half (the daily
            // window, the epoch break's gap) is the half that needs a clock.
            // The rest of it does not, so it is kept rather than lost.
            Ring::Baseline => self.restore_machine_state(view, None),
        }
    }

    /// Queues a deferred record, counting what does not fit rather than
    /// dropping it silently.
    fn push_deferred(&mut self, entry: Deferred) {
        if self.pending.push(entry).is_ok() {
            return;
        }
        if entry.ring == Ring::Hourly {
            self.detail.unclocked_brews = self
                .detail
                .unclocked_brews
                .saturating_add(u32::from(entry.count));
        }
    }

    /// Folds a record in that only became datable when its anchor turned up.
    fn apply_deferred(&mut self, entry: Deferred, unix: i64) {
        match entry.ring {
            Ring::Hourly => self.credit_hour(unix, u32::from(entry.count), entry.approx),
            Ring::Events => self
                .detail
                .ticker
                .push_ordered(entry.ticker(Some(unix)), TickerEntry::dated_before),
            Ring::Baseline => {}
        }
    }

    /// Folds a dated record into the aggregates.
    fn apply_replayed(&mut self, ring: Ring, unix: i64, prefix: &Prefix, view: RecordView<'_>) {
        match ring {
            Ring::Hourly => {
                let brews: u32 = view.product_deltas().map(|d| u32::from(d.delta)).sum();
                self.credit_hour(unix, brews, prefix.flags.contains(Flags::APPROX));
            }
            Ring::Baseline => {
                if prefix.flags.contains(Flags::EPOCH_BREAK) {
                    self.detail.epoch_breaks = self.detail.epoch_breaks.saturating_add(1);
                    self.detail.mark_gap_at(unix);
                }
                // What the once-an-hour rate limit on the next boot record is
                // measured from, which is how the limit survives a reboot.
                if prefix.flags.contains(Flags::BOOT) {
                    self.last_boot_unix = Some(self.last_boot_unix.map_or(unix, |l| l.max(unix)));
                }
                self.restore_machine_state(view, Some(unix));
                self.restore_counters(prefix, unix, view);
                let mut counters = CounterSet::<WINDOW_PRODUCTS>::new();
                for c in view.absolute_counters() {
                    counters.set(c.code, c.count);
                }
                if !counters.is_empty() {
                    self.detail.recent_days.push(DayWindow {
                        local_day: local_day_number(unix),
                        total: prefix.total,
                        counters,
                    });
                }
            }
            Ring::Events => {
                for delta in view.product_deltas() {
                    self.detail.ticker.push_ordered(
                        TickerEntry {
                            at_unix: Some(unix),
                            uptime: Uptime::ZERO,
                            code: delta.code,
                            delta: delta.delta,
                            approx: prefix.flags.contains(Flags::APPROX),
                            // Absent on every version 1 record and on every event
                            // nothing measured, which is the same answer.
                            volume_ml: view.brew_volume_ml(),
                            // The record stores the same across-shots total the live
                            // path put in the ticker, so a replayed line reads
                            // exactly as the line it replaces did.
                            strength_half_beans: TickerEntry::code_of(view.brew_strength()),
                        },
                        TickerEntry::dated_before,
                    );
                    // A care event dates the maintenance it records, and its
                    // prefix carries the absolute total at that instant — which
                    // is exactly what "cups since the last descale" is a
                    // difference of, and the only way that number survives a
                    // reboot. Newest wins: replay sees records in no order.
                    if let Some(kind) = care_kind(delta.code) {
                        let state = &mut self.detail.care[kind];
                        if state.at_unix.is_none_or(|seen| unix >= seen) {
                            state.moved = true;
                            state.total_then = prefix.total;
                            state.at_unix = Some(unix);
                        }
                    }
                }
            }
        }
    }

    /// The parts of a baseline record that need no clock: the machine's
    /// identity and its maintenance counters.
    ///
    /// The maintenance counters come from the newest dated baseline, since
    /// replay sees records in no order; an undated one (`unix` is `None`) only
    /// fills them while no baseline has.
    ///
    /// The serial belongs to the restored product counters once there are any
    /// (see [`History::restore_counters`]).
    fn restore_machine_state(&mut self, view: RecordView<'_>, unix: Option<i64>) {
        if self.restored_minute.is_none()
            && let Some(serial) = view.machine_serial()
        {
            self.machine_serial = Some(serial);
        }
        let Some(care) = view.care() else {
            return;
        };
        let minute = unix.and_then(|unix| u32::try_from(unix / 60).ok());
        let newer = match (minute, self.restored_care_minute) {
            (Some(minute), Some(held)) => minute >= held,
            (Some(_), None) => true,
            (None, _) => self.live_care.is_none(),
        };
        if !newer {
            return;
        }
        for (state, count) in self.detail.care.iter_mut().zip(care) {
            state.count = count;
        }
        self.live_care = Some(care);
        self.restored_care_minute = minute.or(self.restored_care_minute);
    }

    /// Takes the product counters, their total and their machine from a dated
    /// baseline, if it carries any and no newer one was seen.
    ///
    /// Shutdown and most boot baselines carry no counters.
    fn restore_counters(&mut self, prefix: &Prefix, unix: i64, view: RecordView<'_>) {
        let Some(minute) = u32::try_from(unix / 60).ok().and_then(NonZeroU32::new) else {
            return;
        };
        if self.restored_minute.is_some_and(|held| held > minute)
            || view.absolute_counters().next().is_none()
        {
            return;
        }
        self.live_counters.clear();
        for counter in view.absolute_counters() {
            self.live_counters.set(counter.code, counter.count);
        }
        self.live_total = Some(prefix.total);
        self.restored_total = prefix.total;
        self.restored_minute = Some(minute);
        self.machine_serial = view.machine_serial();
        self.seeded = true;
    }

    /// Adds an event to the restored product counters, if the baseline they
    /// came from does not include it.
    ///
    /// An event stamped after the baseline is not in it. One stamped earlier,
    /// in the same minute or not at all is missing from it when its total is
    /// higher, within the bounds of [`BASELINE_READ_LAG_MINUTES`] and
    /// [`MAX_PLAUSIBLE_BUCKET_BREWS`].
    fn advance_restored(&mut self, prefix: &Prefix, unix: Option<i64>, view: RecordView<'_>) {
        let Some(baseline) = self.restored_minute.map(|minute| i64::from(minute.get())) else {
            return;
        };
        let minute = unix.map(|unix| unix / 60);
        let later = minute.is_some_and(|minute| minute > baseline);
        let recent = minute.is_none_or(|minute| minute + BASELINE_READ_LAG_MINUTES >= baseline);
        let ahead = prefix
            .total
            .checked_sub(self.restored_total)
            .is_some_and(|ahead| (1..=MAX_PLAUSIBLE_BUCKET_BREWS).contains(&ahead));
        if !(later || (recent && ahead)) {
            return;
        }
        for delta in view.product_deltas() {
            if delta.code == TOTAL_CODE || is_care_code(delta.code) {
                continue;
            }
            let brews = u32::from(delta.delta);
            let count = self.live_counters.get(delta.code).unwrap_or(0);
            self.live_counters
                .set(delta.code, count.saturating_add(brews));
            self.live_total = self.live_total.map(|total| total.saturating_add(brews));
        }
    }

    /// Decides what the first reading of a boot may be differenced against.
    ///
    /// Counters restored from another machine make the reading a
    /// discontinuity. Counters that cannot be compared — a machine that did not
    /// identify itself, a counter below its restored value, or products that do
    /// not move by what block 0 moved — are given up, and the reading seeds.
    ///
    /// Otherwise every product the reading has and flash does not starts from
    /// zero: block 0 vouches for the difference.
    fn check_restored(&mut self, snapshot: &Snapshot, outcome: Accepted) -> Accepted {
        match (snapshot.machine, self.machine_serial) {
            (Some(machine), Some(serial)) if machine.serial != serial => {
                return Accepted::Discontinuity;
            }
            (Some(_), Some(_)) if self.restored_comparable(snapshot) => {
                for &(code, _) in snapshot.counters.iter() {
                    if self.live_counters.get(code).is_none() {
                        self.live_counters.set(code, 0);
                    }
                }
            }
            _ => self.seeded = false,
        }
        outcome
    }

    /// Whether the products moved from the restored counters to the snapshot's
    /// by exactly what block 0 did.
    fn restored_comparable(&self, snapshot: &Snapshot) -> bool {
        let (Some(previous), Some(total)) = (self.live_total, snapshot.total) else {
            return false;
        };
        let reported = |code| snapshot.counters.iter().any(|&(c, _)| c == code);
        if !self.live_counters.iter().all(|(code, _)| reported(code)) {
            return false;
        }
        let moved = snapshot
            .counters
            .iter()
            .filter(|&&(code, _)| code != TOTAL_CODE && !is_care_code(code))
            .try_fold(0u32, |sum, &(code, count)| {
                let delta = count.checked_sub(self.live_counters.get(code).unwrap_or(0))?;
                sum.checked_add(delta)
            });
        moved.is_some() && moved == total.checked_sub(previous)
    }

    /// Credits one hourly record's brews to the hour it covers.
    ///
    /// A record stamped at the tick `T` describes the hour that just ended, not
    /// the one starting at `T` — the live path put those brews in `[T − 1 h, T)`
    /// as they arrived, so replay has to find them there too (see
    /// [`credit_instant`]).
    ///
    /// An hourly record vouches for the hour it covers: it was written because
    /// there was fresh data in it, so the cell stops being a gap unless the
    /// record itself is flagged `APPROX`.
    fn credit_hour(&mut self, stamp: i64, brews: u32, approx: bool) {
        let at = credit_instant(stamp);
        if brews > MAX_PLAUSIBLE_BUCKET_BREWS {
            // "Epoch reset, no reliable count" — the same refusal the live path
            // makes, for the same reason.
            self.detail.implausible_buckets = self.detail.implausible_buckets.saturating_add(1);
            self.detail.mark_gap_at(at);
            return;
        }
        let slot = time::heatmap_slot(at);
        if !self.detail.touch_heat_row(slot) {
            return;
        }
        let hour = time::utc(at).hour as usize;
        self.detail.set_gap(slot.index as usize, hour, approx);
        self.credit(at, brews);
    }

    /// Raises the monotonic lower bound on "now" that replay hands the clock.
    fn note_newest(&mut self, unix: i64) {
        self.newest_record_unix = Some(self.newest_record_unix.map_or(unix, |n| n.max(unix)));
    }

    // -- read ---------------------------------------------------------------

    /// Builds the small cross-critical-section view.
    ///
    /// `snapshot` is only read for the link state and the machine total: "no
    /// machine in range" is a first-class mode, so the summary always carries
    /// enough to render it.
    pub fn summary(&self, now: Now, snapshot: &Snapshot) -> Summary {
        let mut summary = Summary {
            connected: snapshot.connected,
            last_success: snapshot.last_success,
            time_synced: now.unix.is_some(),
            now_unix: now.unix,
            longest_streak: self.detail.records.longest_streak,
            peak_hour: self.detail.peak_hour(),
            epoch_uncertain: self.epoch_uncertain,
            generation: self.generation,
            brews_live: self.detail.brews_live,
            brews_synthetic: self.detail.brews_synthetic,
            volume_ml_total: self.detail.volume_ml_total,
            live_excess: self.detail.live_excess,
            ..Summary::new()
        };

        let total = snapshot.total.or(self.live_total);
        for (slot, state) in summary.cups_since_care.iter_mut().zip(&self.detail.care) {
            *slot = match (state.moved, total) {
                (true, Some(total)) => Some(total.saturating_sub(state.total_then)),
                _ => None,
            };
        }

        let Some(unix) = now.unix else {
            return summary;
        };

        let today = local_day_number(unix);
        summary.today = self.detail.daily(today);
        summary.volume_today_ml = Some(self.volume_on(today));

        // ISO weeks are Monday-based, so the window is "this many days back".
        let (year, month, day) = civil_from_days(today);
        let weekday = i64::from(time::weekday(year, month, day)); // 1 = Monday
        let mut week = 0u16;
        let mut any = false;
        for day in (today - weekday + 1)..=today {
            if let Some(count) = self.detail.daily(day) {
                week = week.saturating_add(count);
                any = true;
            }
        }
        summary.this_week = any.then_some(week);

        // A streak is only alive if it reaches today or yesterday; otherwise it
        // was broken by days nothing was ever written for.
        summary.current_streak = match self.detail.records.last_active_day {
            Some(last) if last >= today - 1 => self.detail.records.streak,
            _ => 0,
        };

        // Honesty about the day being reported: walk the local day's real UTC
        // hour marks, which is 23, 24 or 25 of them depending on DST.
        let start = local_day_start(unix);
        let mut t = start;
        while t <= unix && t - start < 26 * SECS_PER_HOUR {
            let slot = time::heatmap_slot(t);
            let hour = time::utc(t).hour as usize;
            if self.detail.is_gap(slot.index as usize, hour) {
                summary.gap_hours_today = summary.gap_hours_today.saturating_add(1);
            } else {
                summary.observed_hours_today = summary.observed_hours_today.saturating_add(1);
            }
            t += SECS_PER_HOUR;
        }

        summary
    }

    /// Millilitres measured on local day `day`, out of the hour windows that
    /// opened in it plus the hour still in progress.
    ///
    /// Stateless — see [`Summary::volume_today_ml`] for why there is no
    /// per-day array to read this out of. Windows are classified by the local day
    /// their *start* falls in, matching what [`HourWindow::start_unix`] means; an
    /// undated window (collected before the clock was set) counts towards no day
    /// at all, exactly as its brews count towards no calendar bucket.
    fn volume_on(&self, day: i64) -> u32 {
        let mut total: u32 = 0;
        for window in self.detail.recent_hours.iter() {
            if window
                .start_unix
                .is_some_and(|start| local_day_number(start) == day)
            {
                total = total.saturating_add(window.volume_ml);
            }
        }
        // The bucket is the hour no window has been cut for yet, so leaving it
        // out would make the figure lag by up to an hour — on the one hour a
        // reader standing at the machine cares most about.
        if self
            .bucket
            .start_unix
            .is_some_and(|start| local_day_number(start) == day)
        {
            total = total.saturating_add(self.bucket.volume_ml);
        }
        total
    }

    // -- internals ----------------------------------------------------------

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

    /// A full baseline record from the current snapshot.
    fn baseline_record(&self, now: Now, snapshot: &Snapshot, extra: Flags) -> PendingBaseline {
        let mut counters: Vec<ProductCount, MAX_PRODUCTS> = Vec::new();
        for &(code, count) in snapshot.counters.iter() {
            if code == 0 || is_care_code(code) {
                continue;
            }
            let _ = counters.push(ProductCount::new(code, count));
        }
        let mut prefix = Prefix::new(
            now.stamp(),
            self.boot_id,
            snapshot.total.or(self.live_total).unwrap_or(0),
        );
        prefix.flags = prefix.flags.with(extra);
        PendingBaseline {
            prefix,
            counters,
            care: snapshot.care,
            machine_serial: snapshot.machine.map(|m| m.serial).or(self.machine_serial),
            reset_reason: None,
        }
    }

    /// Whether this record has already been folded in, and remembers it if not.
    ///
    /// A sliding window of the last [`REPLAY_MEMO`] records rather than a set of
    /// all of them: see that constant for why a window is the right shape, and
    /// what it does not catch.
    fn replay_duplicate(&mut self, ring: Ring, prefix: &Prefix, view: RecordView<'_>) -> bool {
        let code = match ring {
            Ring::Events => view.product_deltas().next().map_or(0, |delta| delta.code),
            Ring::Hourly | Ring::Baseline => 0,
        };
        let key = ReplayKey {
            time: prefix.time,
            total: prefix.total,
            boot_id: prefix.boot_id,
            ring: ring.index() as u8,
            code,
        };
        if self.replayed.iter().any(|&seen| seen == key) {
            return true;
        }
        self.replayed.push(key);
        false
    }
}

impl Deferred {
    /// The ticker entry this record stands for, dated or not.
    fn ticker(&self, at_unix: Option<i64>) -> TickerEntry {
        TickerEntry {
            at_unix,
            // The stamp is all that survived the record, and it is minutes of
            // *that* boot's uptime — not comparable with this boot's clock, so
            // it is not pretended to be.
            uptime: Uptime::ZERO,
            code: self.code,
            delta: u8::try_from(self.count).unwrap_or(u8::MAX),
            approx: self.approx,
            // Not carried across the wait for an anchor: [`MAX_PENDING_REPLAY`]
            // of these are held in `.bss`, and a volume or a strength on an
            // entry that has no time at all buys less than the bytes cost.
            volume_ml: None,
            strength_half_beans: STRENGTH_UNKNOWN,
        }
    }
}

/// The record stamp for an instant known in both clocks.
///
/// [`Now::stamp`]'s rule, applied to an instant that is not "now": the events a
/// live brew produces are stamped from the brew, which may be a task wake-up
/// behind the call that reports it.
const fn stamp_at(at_unix: Option<i64>, uptime: Uptime) -> Stamp {
    match at_unix {
        Some(unix) if unix >= 0 => Stamp::Unix((unix / 60) as u32),
        _ => Stamp::from_uptime(uptime),
    }
}

/// The instant [`stamp_at`] stamps, in whole seconds of the same clock: the
/// [`BrewTiming`] beside a stamp must count from the minute the stamp names.
const fn end_secs_at(at_unix: Option<i64>, uptime: Uptime) -> u64 {
    match at_unix {
        Some(unix) if unix >= 0 => unix as u64,
        _ => uptime.as_secs(),
    }
}

impl Default for History {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brew::Brew;
    use crate::brew::Tracker;
    use crate::record::{RecordView, VERSION};
    use crate::snapshot::{Candidate, MachineId};
    use crate::time::{SECS_PER_DAY, is_local_midnight, next_utc_hour_boundary, unix_from_civil};
    use jura_protocol::progress::BrewProgress;

    /// Product codes the fake machine sets, matching the EF562 capture.
    const RISTRETTO: u8 = 0x01;
    const ESPRESSO: u8 = 0x02;
    const COFFEE: u8 = 0x03;
    /// Two shots, and therefore two strengths to sum.
    const DOPPIO: u8 = 0x30;
    /// No beans in it at all.
    const HOTWATER: u8 = 0x0D;

    /// The machine's total at the start of every scenario.
    const START_TOTAL: u32 = 5638;

    /// A UTC instant, for readability in the scenarios below.
    const fn utc_at(year: i32, month: u8, day: u8, hour: u8, minute: u8) -> i64 {
        unix_from_civil(year, month, day, hour, minute, 0)
    }

    /// The machine's lifetime counters, as the BLE loop would read them.
    #[derive(Clone)]
    struct Machine {
        total: u32,
        counters: std::vec::Vec<(u8, u32)>,
        care: [u16; CARE_KINDS],
    }

    impl Machine {
        fn new() -> Self {
            Self {
                total: START_TOTAL,
                counters: std::vec![(RISTRETTO, 4037), (ESPRESSO, 1082), (COFFEE, 519)],
                care: [71, 25, 29, 0, 2718, 0],
            }
        }

        fn brew(&mut self, code: u8) {
            self.total += 1;
            for slot in &mut self.counters {
                if slot.0 == code {
                    slot.1 += 1;
                    return;
                }
            }
            self.counters.push((code, 1));
        }

        /// What `jura::stats::counters` would yield: block 0 then the products.
        fn blob(&self) -> std::vec::Vec<(u8, u32)> {
            let mut pairs = std::vec![(0u8, self.total)];
            pairs.extend(self.counters.iter().copied());
            pairs
        }
    }

    /// The firmware's seam, in miniature: a snapshot, a history, and the rule
    /// that only an *accepted* publish reaches the history.
    struct Bridge {
        boot_unix: i64,
        now: i64,
        synced: bool,
        machine: Machine,
        snapshot: Snapshot,
        history: History,
        /// Hourly records `on_boundary` asked for, newest last.
        hourly: std::vec::Vec<(Prefix, std::vec::Vec<ProductDelta>)>,
        /// Baseline records `on_boundary` / `on_publish` asked for.
        baselines: std::vec::Vec<Prefix>,
        /// Event records, newest last.
        events: std::vec::Vec<Event>,
        /// Every record written so far, encoded, earlier boots' included.
        flash: std::vec::Vec<(Ring, std::vec::Vec<u8>)>,
        /// The serial the machine reports.
        serial: u16,
        /// Publishes the snapshot turned away.
        rejected: u32,
        /// The brew a lost link cut.
        interrupted: Option<Interrupted>,
    }

    impl Bridge {
        fn new(start: i64) -> Self {
            let mut snapshot = Snapshot::new();
            snapshot.set_connected(true);
            let mut history = History::new();
            history.set_boot_id(0x0123);
            Self {
                boot_unix: start,
                now: start,
                synced: true,
                machine: Machine::new(),
                snapshot,
                history,
                hourly: std::vec::Vec::new(),
                baselines: std::vec::Vec::new(),
                events: std::vec::Vec::new(),
                flash: std::vec::Vec::new(),
                serial: 4242,
                rejected: 0,
                interrupted: None,
            }
        }

        /// The same bridge, but with no wall clock at all.
        fn unsynced() -> Self {
            let mut bridge = Self::new(0);
            bridge.synced = false;
            bridge
        }

        fn at(&self) -> Now {
            let uptime = Uptime::from_secs((self.now - self.boot_unix).max(0) as u64);
            if self.synced {
                Now::synced(self.now, uptime)
            } else {
                Now::unsynced(uptime)
            }
        }

        fn record(&mut self, batch: Batch) {
            for (ring, record) in batch.records() {
                let mut buf = [0u8; crate::record::MAX_LEN];
                let used = record.encode(&mut buf).expect("a written record encodes");
                self.flash.push((ring, buf[..used].to_vec()));
                match (ring, record) {
                    (Ring::Hourly, Record::Hourly(h)) => {
                        self.hourly.push((h.prefix, h.deltas.to_vec()));
                    }
                    (Ring::Baseline, Record::Baseline(b)) => self.baselines.push(b.prefix),
                    (Ring::Events, Record::Event(e)) => self.events.push(e),
                    other => panic!("record in the wrong ring: {other:?}"),
                }
            }
        }

        fn machine_id(&self) -> MachineId {
            MachineId {
                article: 15154,
                machine: 1,
                serial: self.serial,
                addr: [1, 2, 3, 4, 5, 6],
            }
        }

        /// One BLE refresh: the counters go through the real sanity window, and
        /// only an accepted verdict reaches the history — exactly the seam
        /// `metrics::publish` implements.
        fn refresh(&mut self) {
            let candidate = Candidate::from_counters(self.machine.blob().into_iter());
            let uptime = self.at().uptime;
            let machine = self.machine_id();
            let verdict = self.snapshot.publish(candidate, Some(machine), uptime);
            self.snapshot.record_care(self.machine.care, uptime);
            match verdict.outcome() {
                Some(outcome) => {
                    let at = self.at();
                    let batch =
                        self.history
                            .on_publish(at, &self.snapshot, outcome, &mut self.interrupted);
                    self.record(batch);
                }
                None => self.rejected += 1,
            }
        }

        /// The same publish, but with the counters read at `read_at` and folded
        /// in at the current time.
        ///
        /// [`Bridge::refresh`] collapses the two instants, and the firmware does
        /// not: the statistics handshake takes about ten seconds, and the
        /// history task is woken when it finishes. A brew that completed in
        /// between is in neither the blob nor the reconciliation this read may
        /// draw on, which is the case with an off-by-one in it.
        fn publish_read_at(&mut self, blob: std::vec::Vec<(u8, u32)>, read_at: i64) {
            let candidate = Candidate::from_counters(blob.into_iter());
            let uptime = Uptime::from_secs((read_at - self.boot_unix).max(0) as u64);
            let verdict = self.snapshot.publish(candidate, None, uptime);
            self.snapshot.record_care(self.machine.care, uptime);
            match verdict.outcome() {
                Some(outcome) => {
                    let at = self.at();
                    let batch =
                        self.history
                            .on_publish(at, &self.snapshot, outcome, &mut self.interrupted);
                    self.record(batch);
                }
                None => self.rejected += 1,
            }
        }

        /// A maintenance read on its own: the firmware stores it in the
        /// snapshot and nothing reaches the history until the next lifetime
        /// publish.
        fn read_care(&mut self) {
            let uptime = self.at().uptime;
            self.snapshot.record_care(self.machine.care, uptime);
        }

        /// A lifetime publish that carries whatever maintenance read the
        /// snapshot already holds.
        fn publish_counters(&mut self) {
            let candidate = Candidate::from_counters(self.machine.blob().into_iter());
            let uptime = self.at().uptime;
            let verdict = self.snapshot.publish(candidate, None, uptime);
            match verdict.outcome() {
                Some(outcome) => {
                    let at = self.at();
                    let batch =
                        self.history
                            .on_publish(at, &self.snapshot, outcome, &mut self.interrupted);
                    self.record(batch);
                }
                None => self.rejected += 1,
            }
        }

        /// The care tracker saw a programme of `kind` end now.
        fn care_done(&mut self, kind: care::Kind) {
            let at = self.at();
            self.history.on_care_done(at, kind, at.uptime);
        }

        /// A brew the session watched happening: the machine counts it *and* the
        /// tracker's completion is folded in — the two seams the firmware has,
        /// in the order it has them.
        fn live_brew(&mut self, code: u8) {
            self.live_brew_of(code, Some(115));
        }

        fn live_brew_of(&mut self, code: u8, volume_ml: Option<u16>) {
            self.machine.brew(code);
            self.observe_brew(code, volume_ml);
        }

        /// Only the tracker sees it; the machine's counter does not move. The
        /// case [`Detail::live_excess`] exists for.
        fn observe_brew(&mut self, code: u8, volume_ml: Option<u16>) {
            self.observe_shots(code, volume_ml, Some(8), None);
        }

        /// The same, with both shots' strengths — what a doppio reports.
        fn observe_shots(
            &mut self,
            code: u8,
            volume_ml: Option<u16>,
            strength: Option<u8>,
            strength2: Option<u8>,
        ) {
            let at = self.at();
            let event = BrewEvent::from_done(Brew::Done {
                since: Uptime::from_millis(at.uptime.as_millis().saturating_sub(30_000)),
                at: at.uptime,
                product: Some(code),
                volume_ml,
                strength,
                strength2,
            })
            .expect("a completion with a product is an event");
            let batch = self.history.on_brew(at, &event);
            self.record(batch);
        }

        /// A brew of `code` starts and the link drops 10 s into it.
        fn interrupted_brew(&mut self, code: u8) {
            self.interrupted_brew_first_seen(0x39, code);
        }

        /// The same, first seen in `phase`.
        fn interrupted_brew_first_seen(&mut self, phase: u8, code: u8) {
            let mut bytes = [0u8; 20];
            (bytes[1], bytes[2], bytes[3]) = (phase, code, 0x08);
            bytes[6] = 0x17;
            let payload = BrewProgress::parse(&bytes).expect("a payload");
            let mut tracker = Tracker::new();
            tracker.observe(0, Some(&payload), self.at().uptime);
            self.advance(10);
            tracker.link_lost();
            self.interrupted = tracker.interrupted();
        }

        /// Moves time forward by `secs`, firing an hour tick on every boundary
        /// crossed — UTC hour marks when synced, uptime hours when not.
        fn advance(&mut self, secs: i64) {
            let target = self.now + secs;
            loop {
                let next = if self.synced {
                    next_utc_hour_boundary(self.now)
                } else {
                    // Pre-sync the grid is uptime, not the calendar.
                    let uptime = self.now - self.boot_unix;
                    self.now + (SECS_PER_HOUR - uptime.rem_euclid(SECS_PER_HOUR))
                };
                if next > target {
                    break;
                }
                self.now = next;
                let at = self.at();
                let batch = self.history.on_boundary(at, &self.snapshot);
                self.record(batch);
            }
            self.now = target;
        }

        /// The background cadence: a refresh every 300 s until `until`.
        fn poll_until(&mut self, until: i64) {
            while self.now < until {
                let step = (until - self.now).min(300);
                self.advance(step);
                self.refresh();
            }
        }

        /// Time passes with the bridge down: hour ticks still fire, nothing is
        /// published.
        fn offline_until(&mut self, until: i64) {
            self.advance(until - self.now);
        }

        /// An SNTP resync that moves the wall clock `secs` backwards.
        ///
        /// Uptime is monotonic and does not move with it: the same instant, a
        /// different opinion about what time it is. No hour tick fires,
        /// because the boundaries the
        /// firmware scheduled were the old clock's.
        fn step_clock_back(&mut self, secs: i64) {
            self.boot_unix -= secs;
            self.now -= secs;
        }

        /// A reboot at `at`: a brand-new device that replays what this one wrote,
        /// in the order the firmware's boot does it — every record off flash,
        /// then `finish_replay`, then whatever the BLE loop manages to read.
        ///
        /// The snapshot starts empty. That is the real boot order —
        /// flash replay finishes long before the machine is connected to — and it
        /// is what makes the first publish of the new session a *seed*.
        fn reboot(&self, at: i64) -> Self {
            let mut next = Self::new(at);
            next.machine = self.machine.clone();
            next.serial = self.serial;
            next.flash = self.flash.clone();
            next.history
                .set_boot_id(self.history.boot_id.wrapping_add(1));
            for ring in [Ring::Baseline, Ring::Hourly, Ring::Events] {
                for (_, bytes) in self.flash.iter().filter(|(r, _)| *r == ring) {
                    let view = RecordView::decode(bytes).expect("a written record decodes");
                    next.history.replay_record(ring, view);
                }
            }
            let now = next.at();
            next.history.finish_replay(now, &next.snapshot);
            next
        }

        /// The graceful-shutdown seam, as `ota` will call it: the record goes to
        /// flash before the chip restarts.
        fn shutdown(&mut self) -> Batch {
            let batch = self.history.on_shutdown(self.at(), &self.snapshot);
            self.record(batch.clone());
            batch
        }

        fn summary(&self) -> Summary {
            self.history.summary(self.at(), &self.snapshot)
        }

        fn cell(&self, unix: i64) -> Option<u8> {
            let slot = time::heatmap_slot(unix);
            self.history.detail().heatmap_cell(
                slot.index as usize,
                time::utc(unix).hour as usize,
                self.now,
            )
        }

        fn gap(&self, unix: i64) -> bool {
            let slot = time::heatmap_slot(unix);
            self.history
                .detail()
                .is_gap(slot.index as usize, time::utc(unix).hour as usize)
        }
    }

    // -----------------------------------------------------------------------
    // Budget
    // -----------------------------------------------------------------------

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

    // -----------------------------------------------------------------------
    // A scripted office day
    // -----------------------------------------------------------------------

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

    // -----------------------------------------------------------------------
    // Live brews and reconciliation
    // -----------------------------------------------------------------------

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

    /// Today's millilitres are summed out of the hour windows and the hour in
    /// progress, never out of a stored per-day figure — so a boundary crossing
    /// must not move the number, and yesterday's coffee must not be in it.
    #[test]
    fn volume_today_sums_the_local_days_windows_and_the_bucket() {
        // 23:00 UTC is 00:00 local: the day under test starts here.
        let midnight = utc_at(2026, 2, 1, 23, 0);
        let mut bridge = Bridge::new(midnight);
        bridge.refresh();
        assert_eq!(bridge.summary().volume_today_ml, Some(0), "nothing yet");

        bridge.advance(300);
        bridge.live_brew_of(ESPRESSO, Some(45));
        assert_eq!(
            bridge.summary().volume_today_ml,
            Some(45),
            "the hour in progress counts, or the figure would lag an hour"
        );

        // Crossing into the next hour cuts a window; the day's total is the same
        // number read a different way.
        bridge.advance(utc_at(2026, 2, 2, 0, 0) - bridge.now);
        bridge.refresh();
        assert_eq!(bridge.summary().volume_today_ml, Some(45));

        bridge.advance(300);
        bridge.live_brew_of(COFFEE, Some(115));
        // A watched brew nothing measured adds a cup and no millilitres.
        bridge.advance(300);
        bridge.live_brew_of(RISTRETTO, None);
        bridge.advance(300);
        bridge.refresh();
        let summary = bridge.summary();
        assert_eq!(summary.today, Some(3));
        assert_eq!(summary.volume_today_ml, Some(160));

        // Into the next local day: the windows behind it are yesterday's and
        // drop out, while the lifetime counter does not.
        bridge.poll_until(utc_at(2026, 2, 2, 23, 30));
        let summary = bridge.summary();
        assert_eq!(summary.volume_today_ml, Some(0), "a new day, nothing in it");
        assert_eq!(summary.volume_ml_total, 160);
    }

    /// Without a clock there is no day to total, exactly as there is no `today`
    /// to count — and the brews are still measured, in the lifetime figure.
    #[test]
    fn volume_today_is_absent_without_a_clock() {
        let mut bridge = Bridge::unsynced();
        bridge.refresh();
        bridge.advance(300);
        bridge.live_brew_of(ESPRESSO, Some(45));

        let summary = bridge.summary();
        assert_eq!(summary.today, None);
        assert_eq!(summary.volume_today_ml, None);
        assert_eq!(summary.volume_ml_total, 45);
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

    /// The version 2 event record's volume comes back out of the ring, and the
    /// version 1 records a device has months of still replay — as entries with
    /// no volume, which is the same answer as an event that measured none.
    #[test]
    fn event_records_replay_their_volume_and_version_one_still_replays() {
        let unix = utc_at(2026, 2, 2, 6, 0);
        let mut history = History::new();

        let mut buf = [0u8; 512];
        let view = round_trip(&mut buf, |b| {
            Event::new(
                Stamp::Unix((unix / 60) as u32),
                1,
                START_TOTAL,
                ProductDelta::new(COFFEE, 1),
            )
            .with_brew_detail(Some(115), Some(8))
            .encode(b)
            .unwrap()
        });
        history.replay_record(Ring::Events, view);

        let entry = *history.detail().ticker().next().unwrap();
        assert_eq!(
            (entry.code, entry.delta, entry.approx, entry.volume_ml),
            (COFFEE, 1, false, Some(115))
        );
        assert_eq!(entry.at_unix, Some(unix));

        // The same record as version 1 wrote it. Nothing but the version byte
        // moved, which is what makes this a byte-accurate stand-in for what is
        // on a device's flash right now.
        let mut buf = [0u8; 512];
        let used = Event::new(
            Stamp::Unix((unix / 60) as u32),
            1,
            START_TOTAL + 1,
            ProductDelta::new(ESPRESSO, 2),
        )
        .approx()
        .encode(&mut buf)
        .unwrap();
        buf[0] = 1;
        let view = RecordView::decode(&buf[..used]).unwrap();
        assert!(!view.is_known_version());
        history.replay_record(Ring::Events, view);

        let entries: std::vec::Vec<_> = history.detail().ticker().copied().collect();
        assert_eq!(entries.len(), 2);
        assert_eq!(
            (
                entries[1].code,
                entries[1].delta,
                entries[1].approx,
                entries[1].volume_ml
            ),
            (ESPRESSO, 2, true, None)
        );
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

    /// A ring as a device that has run every version holds it, replayed in
    /// an order that puts the anchor after the record it dates: each event
    /// comes back with as much timing as its record carried and no more.
    #[test]
    fn replay_of_a_mixed_ring_yields_each_events_timing() {
        let unix = utc_at(2026, 2, 2, 6, 0);
        let minute = (unix / 60) as u32;
        let mut bytes: std::vec::Vec<(Ring, std::vec::Vec<u8>)> = std::vec::Vec::new();
        let mut push = |ring: Ring, version: u8, record: Record<'_>| {
            let mut buf = [0u8; 512];
            let used = record.encode(&mut buf).unwrap();
            buf[0] = version;
            bytes.push((ring, buf[..used].to_vec()));
        };
        let event = |stamp: Stamp, boot: u16, total: u32, code: u8| {
            Event::new(stamp, boot, total, ProductDelta::new(code, 1))
        };
        let deltas = [ProductDelta::new(ESPRESSO, 1)];

        // 0: version 1 catch-up. 1: version 2 live brew.
        push(
            Ring::Events,
            1,
            Record::Event(event(Stamp::Unix(minute), 1, START_TOTAL, ESPRESSO).approx()),
        );
        push(
            Ring::Events,
            2,
            Record::Event(
                event(Stamp::Unix(minute + 1), 1, START_TOTAL + 1, COFFEE)
                    .with_brew_detail(Some(115), Some(8)),
            ),
        );
        // 2: an hourly record in another ring, which yields no event.
        push(
            Ring::Hourly,
            VERSION,
            Record::Hourly(HourlyDelta::new(
                Stamp::Unix(minute + 60),
                1,
                START_TOTAL + 1,
                &deltas,
            )),
        );
        // 3: version 3 live brew: done at 06:02:40 after 31 s.
        push(
            Ring::Events,
            VERSION,
            Record::Event(
                event(Stamp::Unix(minute + 2), 1, START_TOTAL + 2, COFFEE)
                    .with_brew_detail(Some(115), Some(8))
                    .with_timing(BrewTiming::new(unix as u64 + 160, Some(31))),
            ),
        );
        // 4: version 3 synthetic and 5: care event, neither timed.
        push(
            Ring::Events,
            VERSION,
            Record::Event(event(Stamp::Unix(minute + 3), 1, START_TOTAL + 3, ESPRESSO).approx()),
        );
        let descale = care_code(2).unwrap();
        push(
            Ring::Events,
            VERSION,
            Record::Event(event(Stamp::Unix(minute + 4), 1, START_TOTAL + 3, descale)),
        );
        // 6: before boot 9's first sync: done at uptime 30:15 after 45 s, and
        // 7: the anchor saying uptime minute 40 was 07:00.
        push(
            Ring::Events,
            VERSION,
            Record::Event(
                event(Stamp::Uptime(30), 9, START_TOTAL + 4, COFFEE)
                    .with_timing(BrewTiming::new(30 * 60 + 15, Some(45))),
            ),
        );
        let seven = utc_at(2026, 2, 2, 7, 0);
        push(
            Ring::Baseline,
            VERSION,
            Record::Baseline(Baseline::anchor(
                9,
                40,
                START_TOTAL + 4,
                (seven / 60) as u32,
            )),
        );
        // 8: a boot that never synced.
        push(
            Ring::Events,
            VERSION,
            Record::Event(
                event(Stamp::Uptime(5), 11, START_TOTAL + 5, COFFEE)
                    .with_timing(BrewTiming::new(5 * 60 + 1, None)),
            ),
        );

        let mut history = History::new();
        for (ring, record) in &bytes {
            history.replay_record(*ring, RecordView::decode(record).unwrap());
        }
        history.finish_replay(Now::synced(seven + 3600, Uptime::ZERO), &Snapshot::new());
        assert_eq!(history.detail().ticker().count(), 7.min(TICKER_LEN));

        let replayed: std::vec::Vec<Option<ReplayedEvent>> = bytes
            .iter()
            .map(|(ring, record)| {
                history.replayed_event(*ring, RecordView::decode(record).unwrap())
            })
            .collect();
        let timing = |i: usize| {
            let r = replayed[i].unwrap();
            (
                r.completed_unix,
                r.started_unix(),
                r.duration_secs,
                r.precision,
            )
        };

        assert_eq!(timing(0), (Some(unix), None, None, Precision::Minute));
        assert!(replayed[0].unwrap().approx);
        assert_eq!(timing(1), (Some(unix + 60), None, None, Precision::Minute));
        assert_eq!(replayed[1].unwrap().volume_ml, Some(115));
        assert_eq!(replayed[2], None);
        assert_eq!(
            timing(3),
            (
                Some(unix + 160),
                Some(unix + 129),
                Some(31),
                Precision::Second
            )
        );
        assert_eq!(replayed[3].unwrap().strength, Some(8));
        assert_eq!(timing(4), (Some(unix + 180), None, None, Precision::Minute));
        assert_eq!(timing(5), (Some(unix + 240), None, None, Precision::Minute));
        assert_eq!(replayed[5].unwrap().code, descale);
        // Uptime minute 30 is 06:50 through the anchor; the seconds and the
        // duration survive, the wall-clock second is only as good as the anchor.
        let dated = seven - 10 * 60 + 15;
        assert_eq!(
            timing(6),
            (Some(dated), Some(dated - 45), Some(45), Precision::Minute)
        );
        assert_eq!(replayed[7], None);
        assert_eq!(timing(8), (None, None, None, Precision::Minute));
    }

    // -----------------------------------------------------------------------
    // Gaps
    // -----------------------------------------------------------------------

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

    // -----------------------------------------------------------------------
    // Daylight saving
    // -----------------------------------------------------------------------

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

    // -----------------------------------------------------------------------
    // Epoch breaks and implausible movement
    // -----------------------------------------------------------------------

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

    // -----------------------------------------------------------------------
    // Streaks and weekly windows
    // -----------------------------------------------------------------------

    /// A streak is consecutive *local* days with at least one brew, and it is
    /// only alive while it reaches today or yesterday.
    #[test]
    fn streaks_count_local_days_and_die_when_broken() {
        // Thursday 2026-01-01 00:00 local = 2025-12-31 23:00 UTC.
        let midnight = utc_at(2025, 12, 31, 23, 0);
        assert!(is_local_midnight(midnight));
        let mut bridge = Bridge::new(midnight);

        // Three active days, one idle day, one active day.
        for (day, active) in [(0, true), (1, true), (2, true), (3, false), (4, true)] {
            let day_start = midnight + day * SECS_PER_DAY;
            bridge.poll_until(day_start + 9 * SECS_PER_HOUR);
            if active {
                bridge.machine.brew(ESPRESSO);
            }
            bridge.poll_until(day_start + SECS_PER_DAY);
        }

        let summary = bridge.summary();
        assert_eq!(summary.longest_streak, 3);
        assert_eq!(summary.current_streak, 1, "the idle day broke the run");
        assert_eq!(
            bridge
                .history
                .detail()
                .daily(local_day_number(midnight) + 3),
            Some(0)
        );
        assert_eq!(
            bridge
                .history
                .detail()
                .daily(local_day_number(midnight) - 1),
            None,
            "a day the ring never wrote is absent, not zero"
        );

        // Let two more idle days pass: the streak is not merely stale, it is
        // over, and `summary` is what knows that.
        bridge.poll_until(midnight + 7 * SECS_PER_DAY);
        assert_eq!(bridge.summary().current_streak, 0);
        assert_eq!(bridge.summary().longest_streak, 3);
    }

    /// The weekly window is the ISO week (Monday-based) of the *local* date, so
    /// it resets on Monday morning and not on Sunday's.
    #[test]
    fn the_weekly_window_is_the_iso_week() {
        // Saturday 2026-02-07 00:00 local.
        let saturday = utc_at(2026, 2, 6, 23, 0);
        assert!(is_local_midnight(saturday));
        let mut bridge = Bridge::new(saturday);

        for day in 0..3i64 {
            // Saturday, Sunday, Monday
            let day_start = saturday + day * SECS_PER_DAY;
            bridge.poll_until(day_start + 9 * SECS_PER_HOUR);
            bridge.machine.brew(ESPRESSO);
            bridge.machine.brew(COFFEE);
            bridge.poll_until(day_start + SECS_PER_DAY - 60);

            let summary = bridge.summary();
            assert_eq!(summary.today, Some(2));
            match day {
                // Saturday and Sunday belong to the same ISO week, so the
                // window grows across the calendar weekend.
                0 => assert_eq!(summary.this_week, Some(2)),
                1 => assert_eq!(summary.this_week, Some(4)),
                // Monday restarts it.
                _ => {
                    assert_eq!(summary.this_week, Some(2));
                }
            }
            bridge.poll_until(day_start + SECS_PER_DAY);
        }
        assert_eq!(bridge.history.detail().weeks_seen(), 2);
    }

    // -----------------------------------------------------------------------
    // The typical week
    // -----------------------------------------------------------------------

    /// A fortnight of a fixed routine, read back as a weekday profile: each
    /// column divided by the days that actually fed it, quiet days counted as
    /// the measured zeroes they are, and today left out of all of it.
    #[test]
    fn the_typical_week_averages_the_days_it_actually_has() {
        // Monday 2026-02-02 00:00 local = 2026-02-01 23:00 UTC.
        let midnight = utc_at(2026, 2, 1, 23, 0);
        assert!(is_local_midnight(midnight));
        let mut bridge = Bridge::new(midnight);
        bridge.refresh();

        // Hour zero: nothing is known about any weekday, and the profile says
        // so rather than reporting seven zeroes.
        let cold = bridge.history.detail().weekday_profile(bridge.now);
        assert!(cold.iter().all(|stat| stat.average().is_none()));

        // Two weeks of an office routine: two on Mondays, four on Tuesdays,
        // and nothing the rest of the week — watched, but quiet.
        for day in 0..14i64 {
            let day_start = midnight + day * SECS_PER_DAY;
            bridge.poll_until(day_start + 9 * SECS_PER_HOUR);
            for _ in 0..match day % 7 {
                0 => 2,
                1 => 4,
                _ => 0,
            } {
                bridge.machine.brew(ESPRESSO);
            }
            bridge.poll_until(day_start + SECS_PER_DAY);
        }

        // Monday of week three, 00:00 local: the fortnight behind is complete.
        let profile = bridge.history.detail().weekday_profile(bridge.now);
        assert_eq!(profile[0], WeekdayStat { days: 2, total: 4 });
        assert_eq!(profile[0].average(), Some(2));
        assert_eq!(profile[1], WeekdayStat { days: 2, total: 8 });
        assert_eq!(profile[1].average(), Some(4));
        for (weekday, stat) in profile.iter().enumerate().skip(2) {
            assert_eq!(stat.days, 2, "weekday {weekday} was watched");
            assert_eq!(
                stat.average(),
                Some(0),
                "a watched quiet day is a measured zero, not an absence"
            );
        }

        // Today's own slot exists — the midnight boundary just wrote its
        // measured zero — and is still not in the profile. That is what keeps
        // a partial Monday from halving the Monday column all morning.
        let today = local_day_number(bridge.now);
        assert_eq!(bridge.history.detail().daily(today), Some(0));
        assert_eq!(profile[0].days, 2, "today's Monday is not one of the two");
    }

    /// The window is exactly [`TYPICAL_WINDOW_DAYS`] *complete* days: today is
    /// outside it at the near end, and so is the day one past the far end.
    #[test]
    fn the_typical_week_window_is_eight_complete_weeks() {
        let mut detail = Detail::new();
        // Friday 2026-08-07, 12:00 local (CEST).
        let now = utc_at(2026, 8, 7, 10, 0);
        let today = local_day_number(now);

        // One brew on every day from today back past the far edge, so the only
        // thing that can bound the count is the window itself.
        for back in 0..=(TYPICAL_WINDOW_DAYS as i64 + 1) {
            let index = detail.touch_daily_slot(today - back).unwrap();
            detail.daily[index] = 1;
        }

        let profile = detail.weekday_profile(now);
        let days: usize = profile.iter().map(|stat| usize::from(stat.days)).sum();
        assert_eq!(days, TYPICAL_WINDOW_DAYS);
        // Eight weeks divide evenly, so every column holds the same count.
        assert!(
            profile
                .iter()
                .all(|stat| usize::from(stat.days) == TYPICAL_WEEKS)
        );
    }

    /// A weekday nobody has watched yet has no average at all. During the
    /// chart's first fortnight in a kitchen that means five unknown columns
    /// beside two real ones, not seven bars of which five are wrong.
    #[test]
    fn an_unwatched_weekday_has_no_average() {
        let mut detail = Detail::new();
        // Friday 2026-08-07, 12:00 local; yesterday is the Thursday.
        let now = utc_at(2026, 8, 7, 10, 0);
        let today = local_day_number(now);
        let index = detail.touch_daily_slot(today - 1).unwrap();
        detail.daily[index] = 3;

        let profile = detail.weekday_profile(now);
        assert_eq!(profile[3], WeekdayStat { days: 1, total: 3 });
        assert_eq!(profile[3].average(), Some(3));
        for weekday in [0, 1, 2, 4, 5, 6] {
            assert_eq!(
                profile[weekday].average(),
                None,
                "weekday {weekday} was never watched, which is not a zero"
            );
        }
    }

    // -----------------------------------------------------------------------
    // Before the clock is set
    // -----------------------------------------------------------------------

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

    // -----------------------------------------------------------------------
    // Ticker
    // -----------------------------------------------------------------------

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

    // -----------------------------------------------------------------------
    // Care
    // -----------------------------------------------------------------------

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

    /// The care events `bridge` wrote, by maintenance kind.
    fn care_events(bridge: &Bridge, kind: usize) -> std::vec::Vec<Event> {
        let code = care_code(kind).unwrap();
        bridge
            .events
            .iter()
            .filter(|e| e.entry.code == code)
            .copied()
            .collect()
    }

    /// The ticker's care lines, oldest first.
    fn care_lines(bridge: &Bridge) -> std::vec::Vec<TickerEntry> {
        bridge
            .history
            .detail()
            .ticker()
            .filter(|e| is_care_code(e.code))
            .copied()
            .collect()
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

    /// Replays one record into `history` through the codec.
    fn replay_into(history: &mut History, ring: Ring, record: Record<'_>) {
        let mut buf = [0u8; 512];
        let view = round_trip(&mut buf, |b| record.encode(b).unwrap());
        history.replay_record(ring, view);
    }

    /// A baseline record carrying only maintenance counters, stamped `unix`.
    fn replay_care_baseline(history: &mut History, unix: i64, care: [u16; CARE_KINDS]) {
        let baseline =
            Baseline::new(Stamp::Unix((unix / 60) as u32), 1, START_TOTAL, &[]).with_care(care);
        replay_into(history, Ring::Baseline, Record::Baseline(baseline));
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

    /// One publish writes an event per code that moved, all with one stamp and
    /// one total; replay keeps every one of them and still folds a re-read copy.
    #[test]
    fn replay_tells_events_of_one_publish_apart() {
        let unix = utc_at(2026, 12, 7, 11, 6);
        let mut history = History::new();
        for code in [ESPRESSO, COFFEE, ESPRESSO] {
            let event = Event::new(
                Stamp::Unix((unix / 60) as u32),
                1,
                START_TOTAL,
                ProductDelta::new(code, 1),
            );
            replay_into(&mut history, Ring::Events, Record::Event(event));
        }
        assert_eq!(
            history
                .detail()
                .ticker()
                .map(|e| e.code)
                .collect::<std::vec::Vec<_>>(),
            std::vec![ESPRESSO, COFFEE]
        );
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

    // -----------------------------------------------------------------------
    // Round trip: live aggregation against a replay of its own records
    // -----------------------------------------------------------------------

    /// Replays hourly records through the codec, exactly as they would come back
    /// off flash.
    fn replay_hourly(records: &[(Prefix, std::vec::Vec<ProductDelta>)]) -> History {
        let mut history = History::new();
        for (prefix, deltas) in records {
            let mut buf = [0u8; crate::record::MAX_LEN];
            let record = HourlyDelta {
                prefix: *prefix,
                deltas: deltas.as_slice(),
            };
            let used = record.encode(&mut buf).unwrap();
            history.replay_record(Ring::Hourly, RecordView::decode(&buf[..used]).unwrap());
        }
        history
    }

    /// Asserts two aggregates agree about every UTC hour cell in `[from, to)`,
    /// and returns how many brews that range holds — so a caller can prove the
    /// comparison was not two empty heatmaps agreeing with each other.
    fn assert_same_hours(live: &Detail, replayed: &Detail, from: i64, to: i64, now: i64) -> u32 {
        let mut counted = 0;
        let mut hour = from;
        while hour < to {
            let slot = time::heatmap_slot(hour);
            let (index, of_day) = (slot.index as usize, time::utc(hour).hour as usize);
            let cell = live.heatmap_cell(index, of_day, now);
            assert_eq!(
                cell,
                replayed.heatmap_cell(index, of_day, now),
                "{of_day}:00 UTC differs between the live and the replayed heatmap"
            );
            counted += u32::from(cell.unwrap_or(0));
            hour += SECS_PER_HOUR;
        }
        counted
    }

    /// Aggregating live and replaying the very records that aggregation emitted
    /// must produce the same heatmap and the same daily totals.
    ///
    /// Each half can look self-consistent on its own while the two disagree by
    /// an hour (a record is stamped at the tick `T` that closed it and describes
    /// `[T − 1 h, T)`, while the live path credits each publish as it arrives),
    /// and the disagreement is invisible until the device reboots and the
    /// heatmap shifts sideways.
    #[test]
    fn live_aggregation_and_a_replay_of_its_own_records_agree() {
        let midnight = utc_at(2026, 2, 1, 23, 0);
        let mut bridge = Bridge::new(midnight);
        // Seeded exactly on an hour mark, so the 300 s cadence puts publishes
        // exactly on hour marks too — the sharpest case for an exclusive
        // interval end, where a publish is one second from the other bucket.
        bridge.refresh();

        for (hour, minute, code) in [
            (7u8, 17u8, ESPRESSO),
            (7, 22, COFFEE),
            // Brewed exactly on the hour, and again at the very end of one: the
            // reading that catches them lands in the next hour, and both paths
            // have to agree on that answer rather than on the true one.
            (8, 0, ESPRESSO),
            (10, 59, RISTRETTO),
            (15, 30, COFFEE),
        ] {
            bridge.poll_until(utc_at(2026, 2, 2, hour, minute));
            bridge.machine.brew(code);
        }
        // Up to a clean hour mark, so every bucket the brews landed in has been
        // closed and written out.
        let end = utc_at(2026, 2, 2, 20, 0);
        bridge.poll_until(end);

        let replayed = replay_hourly(&bridge.hourly);
        let day = local_day_number(midnight);
        let counted = assert_same_hours(
            bridge.history.detail(),
            replayed.detail(),
            midnight,
            end,
            end,
        );
        assert_eq!(counted, 5, "otherwise this compares two empty heatmaps");
        assert_eq!(bridge.history.detail().daily(day), Some(5));
        assert_eq!(replayed.detail().daily(day), Some(5));

        // The local projections follow, since they are the same credit.
        for weekday in 0..DAYS_PER_WEEK {
            for hour in 0..HOURS_PER_DAY {
                assert_eq!(
                    bridge.history.detail().typical(weekday, hour),
                    replayed.detail().typical(weekday, hour),
                    "typical week differs at {weekday}/{hour}"
                );
            }
        }
        assert_eq!(
            bridge.history.detail().weeks_seen(),
            replayed.detail().weeks_seen(),
            "and so does the count of weeks behind it"
        );

        // An uninterrupted run also agrees about *coverage*: every hour had a
        // record, none of them approximate, and the live path watched all of
        // them end to end.
        let mut hour = midnight;
        while hour < end {
            let slot = time::heatmap_slot(hour);
            let (index, of_day) = (slot.index as usize, time::utc(hour).hour as usize);
            assert!(!bridge.history.detail().is_gap(index, of_day));
            assert!(!replayed.detail().is_gap(index, of_day));
            hour += SECS_PER_HOUR;
        }

        // Now the same question across an outage, where one record carries a
        // delta that spans hours nobody watched.
        bridge.poll_until(utc_at(2026, 2, 2, 20, 30));
        for _ in 0..3 {
            bridge.machine.brew(ESPRESSO);
        }
        bridge.offline_until(utc_at(2026, 2, 2, 21, 40));
        let end = utc_at(2026, 2, 2, 22, 0);
        bridge.poll_until(end);

        let replayed = replay_hourly(&bridge.hourly);
        let counted = assert_same_hours(
            bridge.history.detail(),
            replayed.detail(),
            midnight,
            end,
            end,
        );
        assert_eq!(counted, 8);
        assert_eq!(bridge.history.detail().daily(day), Some(8));
        assert_eq!(replayed.detail().daily(day), Some(8));
        // The catch-up landed in the hour the reading that caught it ended in,
        // on both sides — not in the hour its record was stamped in.
        assert_eq!(bridge.cell(utc_at(2026, 2, 2, 21, 0)), Some(3));

        // The gap bitmap is *not* compared here, and cannot be: the
        // record closing 20:00 was written at 21:00, before anyone could know
        // the link had gone at 20:30, and no later record can retroactively
        // hatch that hour. Replay is allowed to be more optimistic about
        // coverage than the live path — never to disagree about counts.
        assert!(bridge.gap(utc_at(2026, 2, 2, 20, 0)));
        assert!(!replayed.detail().is_gap(
            time::heatmap_slot(utc_at(2026, 2, 2, 20, 0)).index as usize,
            20
        ));
        // The hour the outage ended in is hedged on both sides, though: its
        // record carries APPROX, which is what that flag is for.
        assert!(bridge.gap(utc_at(2026, 2, 2, 21, 0)));
        assert!(replayed.detail().is_gap(
            time::heatmap_slot(utc_at(2026, 2, 2, 21, 0)).index as usize,
            21
        ));
    }

    /// [`Detail::weeks_seen`] has to come back after a reboot, and a reboot
    /// leaves nothing but the rings.
    ///
    /// A tally incremented once per local midnight cannot be reconstructed,
    /// because replay sees records and not midnights: however many weeks the
    /// rings held, the count would come back as one, and every consumer would
    /// read a fortnight of evidence as a day's worth.
    #[test]
    fn weeks_seen_survives_a_replay_of_the_records() {
        // Monday 2026-02-02 00:00 local, then a fortnight and a day of one
        // coffee each morning: three ISO weeks, the last of them one day long.
        let midnight = utc_at(2026, 2, 1, 23, 0);
        assert!(is_local_midnight(midnight));
        let mut bridge = Bridge::new(midnight);
        bridge.refresh();
        for day in 0..14i64 {
            let day_start = midnight + day * SECS_PER_DAY;
            bridge.poll_until(day_start + 9 * SECS_PER_HOUR);
            bridge.machine.brew(ESPRESSO);
            bridge.poll_until(day_start + SECS_PER_DAY);
        }
        bridge.poll_until(midnight + 14 * SECS_PER_DAY + 12 * SECS_PER_HOUR);
        bridge.machine.brew(ESPRESSO);
        bridge.poll_until(midnight + 14 * SECS_PER_DAY + 13 * SECS_PER_HOUR);
        assert_eq!(bridge.history.detail().weeks_seen(), 3);

        let replayed = replay_hourly(&bridge.hourly);
        assert_eq!(
            replayed.detail().weeks_seen(),
            3,
            "a reboot must not shrink the evidence behind the typical week"
        );
    }

    /// The same exclusive end, one boundary up: a record stamped at local
    /// midnight covers the day that ended there, and the cup it carries must
    /// stay on that day after a reboot.
    ///
    /// The day boundary is where getting this wrong is visible to a person: a
    /// late-evening cup would show up under "today" at 00:00 sharp, and jump
    /// back to "yesterday" at the next boot.
    #[test]
    fn a_record_stamped_at_local_midnight_covers_the_day_that_ended() {
        let midnight = utc_at(2026, 2, 1, 23, 0); // 2026-02-02 00:00 CET
        let next = midnight + SECS_PER_DAY;
        assert!(is_local_midnight(next));

        let mut bridge = Bridge::new(midnight);
        bridge.refresh();
        bridge.poll_until(next - 300);
        bridge.machine.brew(ESPRESSO); // 23:55 local
        bridge.advance(180);
        bridge.refresh(); // seen at 23:58 local, before the tick
        // ... and the tick that closes the day writes the record that carries
        // it, stamped at the boundary it did not reach into.
        bridge.advance(120);

        let (prefix, deltas) = bridge.hourly.last().unwrap();
        assert_eq!(prefix.stamp(), Stamp::Unix((next / 60) as u32));
        assert_eq!(deltas, &std::vec![ProductDelta::new(ESPRESSO, 1)]);
        assert_eq!(bridge.baselines.len(), 1, "the daily baseline, at the tick");

        let ended = local_day_number(midnight);
        assert_eq!(bridge.history.detail().daily(ended), Some(1));
        assert_eq!(
            bridge.history.detail().daily(ended + 1),
            Some(0),
            "the day that just started is a measured zero, not a cup"
        );
        assert_eq!(bridge.summary().today, Some(0));

        let replayed = replay_hourly(&bridge.hourly);
        assert_eq!(replayed.detail().daily(ended), Some(1));
        assert_eq!(
            replayed.detail().daily(ended + 1),
            None,
            "nothing was ever written for the new day, so it is absent"
        );
    }

    // -----------------------------------------------------------------------
    // Replay
    // -----------------------------------------------------------------------

    /// Encodes and re-decodes a record, as replay would see it off flash.
    fn round_trip<T>(buf: &mut [u8; 512], record: T) -> RecordView<'_>
    where
        T: FnOnce(&mut [u8; 512]) -> usize,
    {
        let used = record(buf);
        RecordView::decode(&buf[..used]).unwrap()
    }

    /// Replay rebuilds the aggregates from records alone — and must survive the
    /// order they come back in, since a half-erased page can rotate the
    /// iteration start and hand back stale duplicates.
    ///
    /// The records are stamped at the hour tick that closed them and describe
    /// the hour that just ended ([`credit_instant`]), so each lands one cell
    /// to the left of its stamp — where the live path had already put those
    /// brews as they arrived.
    #[test]
    fn replay_is_order_and_duplicate_tolerant() {
        // (stamp, brews, the hour the record covers)
        let hours = [
            (utc_at(2026, 2, 2, 7, 0), 2u8, utc_at(2026, 2, 2, 6, 0)),
            (utc_at(2026, 2, 2, 8, 0), 1, utc_at(2026, 2, 2, 7, 0)),
            (utc_at(2026, 2, 2, 9, 0), 3, utc_at(2026, 2, 2, 8, 0)),
        ];

        let mut forwards = History::new();
        let mut backwards = History::new();
        for (order, history) in [(0usize, &mut forwards), (1, &mut backwards)] {
            let mut hours = hours.to_vec();
            if order == 1 {
                hours.reverse();
            }
            for (unix, brews, _) in hours {
                let mut buf = [0u8; 512];
                let deltas = [ProductDelta::new(ESPRESSO, brews)];
                let view = round_trip(&mut buf, |b| {
                    HourlyDelta::new(Stamp::Unix((unix / 60) as u32), 1, START_TOTAL, &deltas)
                        .encode(b)
                        .unwrap()
                });
                // Twice each: adjacent duplicates are what a re-read produces.
                history.replay_record(Ring::Hourly, view);
                history.replay_record(Ring::Hourly, view);
            }
        }

        let now = utc_at(2026, 2, 2, 12, 0);
        for history in [&forwards, &backwards] {
            let detail = history.detail();
            for (stamp, brews, covers) in hours {
                let slot = time::heatmap_slot(covers);
                assert_eq!(
                    detail.heatmap_cell(slot.index as usize, time::utc(covers).hour as usize, now),
                    Some(brews),
                    "no double counting, whatever the order"
                );
                assert!(!detail.is_gap(slot.index as usize, time::utc(covers).hour as usize));
                // ... and nothing landed in the hour the record was *stamped*
                // in: that hour had not happened yet when it was written.
                let stamped = time::heatmap_slot(stamp);
                assert_ne!(
                    detail.heatmap_cell(
                        stamped.index as usize,
                        time::utc(stamp).hour as usize,
                        now
                    ),
                    Some(brews),
                    "the delta belongs to the hour that ended at the stamp"
                );
            }
            assert_eq!(detail.daily(local_day_number(now)), Some(6));
            // The hours no record covered are still unknown, not zero.
            assert!(detail.is_gap(
                time::heatmap_slot(utc_at(2026, 2, 2, 11, 0)).index as usize,
                11
            ));
        }
        assert_eq!(
            forwards.detail().daily(local_day_number(now)),
            backwards.detail().daily(local_day_number(now))
        );

        // An APPROX hourly record still counts, but keeps its hour hedged.
        let unix = utc_at(2026, 2, 3, 6, 0);
        let covers = utc_at(2026, 2, 3, 5, 0);
        let mut buf = [0u8; 512];
        let deltas = [ProductDelta::new(COFFEE, 4)];
        let view = round_trip(&mut buf, |b| {
            HourlyDelta::new(Stamp::Unix((unix / 60) as u32), 1, START_TOTAL, &deltas)
                .approx()
                .encode(b)
                .unwrap()
        });
        forwards.replay_record(Ring::Hourly, view);
        let slot = time::heatmap_slot(covers);
        assert_eq!(
            forwards.detail().heatmap_cell(slot.index as usize, 5, unix),
            Some(4)
        );
        assert!(forwards.detail().is_gap(slot.index as usize, 5));
    }

    /// A ring partly written by a wall clock running 48 minutes fast, followed
    /// by correctly stamped records whose stamps are earlier than the fast ones
    /// and a first replay at a "now" earlier than the newest stamp.
    ///
    /// Counts are keyed on each record's own stamp, so every replay order gives
    /// the same day and the same cells; a fast stamp only moves its brews to a
    /// later hour. What a stamp ahead of "now" does reach is what is keyed on the
    /// newest stamp: the clock floor and the reboot coverage bridge until real
    /// time passes it, and the BOOT rate limit for an hour after that.
    #[test]
    fn replay_tolerates_records_stamped_by_a_clock_running_ahead() {
        fn encoded(encode: impl FnOnce(&mut [u8]) -> usize) -> std::vec::Vec<u8> {
            let mut buf = [0u8; crate::record::MAX_LEN];
            let used = encode(&mut buf);
            buf[..used].to_vec()
        }
        let stamp = |unix: i64| Stamp::Unix((unix / 60) as u32);
        let hourly = |unix: i64, boot: u16, total: u32, code: u8, delta: u8| {
            let deltas = [ProductDelta::new(code, delta)];
            encoded(|b| {
                HourlyDelta::new(stamp(unix), boot, total, &deltas)
                    .encode(b)
                    .unwrap()
            })
        };
        let event = |unix: i64, boot: u16, total: u32, code: u8| {
            encoded(|b| {
                Event::new(stamp(unix), boot, total, ProductDelta::new(code, 1))
                    .encode(b)
                    .unwrap()
            })
        };
        let counters = [ProductCount::new(ESPRESSO, 1082)];
        let fast_boot_at = utc_at(2026, 12, 6, 14, 20);

        // Write order. Boot 1 ran on the fast clock (real time = stamp - 48 min),
        // boot 2 on SNTP time.
        let records = [
            (
                Ring::Hourly,
                hourly(utc_at(2026, 12, 6, 12, 0), 1, START_TOTAL, ESPRESSO, 1),
            ),
            (
                Ring::Events,
                event(utc_at(2026, 12, 6, 13, 50), 1, START_TOTAL + 2, COFFEE),
            ),
            (
                Ring::Hourly,
                hourly(utc_at(2026, 12, 6, 14, 0), 1, START_TOTAL + 2, COFFEE, 2),
            ),
            (
                Ring::Baseline,
                encoded(|b| {
                    Baseline::new(stamp(fast_boot_at), 1, START_TOTAL + 2, &counters)
                        .boot(1)
                        .encode(b)
                        .unwrap()
                }),
            ),
            (
                Ring::Events,
                event(utc_at(2026, 12, 6, 13, 40), 2, START_TOTAL + 3, ESPRESSO),
            ),
            (
                Ring::Hourly,
                hourly(utc_at(2026, 12, 6, 14, 0), 2, START_TOTAL + 3, ESPRESSO, 1),
            ),
            (
                Ring::Hourly,
                hourly(utc_at(2026, 12, 6, 15, 0), 2, START_TOTAL + 4, RISTRETTO, 1),
            ),
        ];
        let replay = |order: &[usize]| {
            let mut history = History::new();
            for &i in order {
                let (ring, bytes) = &records[i];
                history.replay_record(*ring, RecordView::decode(bytes).unwrap());
            }
            history
        };

        let forwards = replay(&[0, 1, 2, 3, 4, 5, 6]);
        let backwards = replay(&[6, 5, 4, 3, 2, 1, 0]);
        let rotated = replay(&[3, 4, 5, 6, 0, 1, 2]);

        let day_start = utc_at(2026, 12, 6, 0, 0);
        let day_end = utc_at(2026, 12, 7, 0, 0);
        let today = local_day_number(day_start + 12 * SECS_PER_HOUR);
        for other in [&backwards, &rotated] {
            let counted = assert_same_hours(
                forwards.detail(),
                other.detail(),
                day_start,
                day_end,
                day_end,
            );
            assert_eq!(counted, 5);
            assert_eq!(other.detail().daily(today), Some(5));
            assert_eq!(
                other.newest_record_unix_minute(),
                Some((utc_at(2026, 12, 6, 15, 0) / 60) as u32)
            );
        }
        let cell = |history: &History, hour: u8| {
            let at = utc_at(2026, 12, 6, hour, 0);
            history.detail().heatmap_cell(
                time::heatmap_slot(at).index as usize,
                usize::from(hour),
                day_end,
            )
        };
        assert_eq!(cell(&forwards, 11), Some(1));
        assert_eq!(
            cell(&forwards, 13),
            Some(3),
            "the fast 14:00 record and the real one both close 13:00"
        );
        assert_eq!(cell(&forwards, 14), Some(1));
        assert_eq!(forwards.detail().ticker().count(), 2);

        // The first boot after the fix, 35 minutes before real time reaches the
        // fast BOOT record, with the ring as it stood then.
        let now = utc_at(2026, 12, 6, 13, 45);
        let written_by_then = [0, 1, 2, 3, 4];
        let snapshot = Snapshot::new();
        let mut early = replay(&written_by_then);
        assert_eq!(
            early.newest_record_unix_minute(),
            Some((fast_boot_at / 60) as u32),
            "the clock floor is 35 minutes ahead of real time"
        );
        let summary = early.summary(Now::synced(now, Uptime::from_secs(60)), &snapshot);
        assert_eq!(
            summary.today,
            Some(3),
            "stamps ahead of now still count today"
        );
        let batch = early.on_clock_sync(Now::synced(now, Uptime::from_secs(60)), &snapshot, None);
        assert_eq!(batch.len(), 1, "the anchor, but no BOOT baseline yet");
        let mut later = replay(&[0, 1, 2, 3, 4, 5, 6]);
        let after = fast_boot_at + BOOT_RECORD_INTERVAL_SECS;
        let batch = later.on_clock_sync(Now::synced(after, Uptime::from_secs(60)), &snapshot, None);
        assert_eq!(
            batch.len(),
            2,
            "an hour past the fast stamp, BOOT baselines are written again"
        );

        // A seed behind the newest stamp has nothing to be continuous against.
        let mut bridge = Bridge::new(now);
        for &i in &written_by_then {
            let (ring, bytes) = &records[i];
            bridge
                .history
                .replay_record(*ring, RecordView::decode(bytes).unwrap());
        }
        let at = bridge.at();
        bridge.history.finish_replay(at, &bridge.snapshot);
        bridge.refresh();
        assert!(bridge.gap(now));
        bridge.machine.brew(COFFEE);
        bridge.poll_until(now + 300);
        assert_eq!(bridge.summary().today, Some(4));
    }

    /// Replay ignores what it cannot date and refuses what it cannot believe.
    #[test]
    fn replay_refuses_undatable_and_implausible_records() {
        let mut history = History::new();
        let now = utc_at(2026, 2, 2, 12, 0);

        // Stamped with uptime and no anchor yet: real, but in no bucket.
        let mut buf = [0u8; 512];
        let deltas = [ProductDelta::new(ESPRESSO, 3)];
        let view = round_trip(&mut buf, |b| {
            HourlyDelta::new(Stamp::Uptime(42), 1, START_TOTAL, &deltas)
                .encode(b)
                .unwrap()
        });
        history.replay_record(Ring::Hourly, view);
        assert_eq!(history.detail().daily(local_day_number(now)), None);

        // A record claiming half a thousand coffees in one hour.
        let unix = utc_at(2026, 2, 2, 9, 0);
        let mut buf = [0u8; 512];
        let deltas = [
            ProductDelta::new(ESPRESSO, 200),
            ProductDelta::new(COFFEE, 200),
        ];
        let view = round_trip(&mut buf, |b| {
            HourlyDelta::new(Stamp::Unix((unix / 60) as u32), 1, START_TOTAL, &deltas)
                .encode(b)
                .unwrap()
        });
        history.replay_record(Ring::Hourly, view);
        assert_eq!(history.detail().implausible_buckets(), 1);
        assert_eq!(history.detail().daily(local_day_number(now)), None);
        assert!(
            history
                .detail()
                .is_gap(time::heatmap_slot(unix).index as usize, 9)
        );
    }

    /// Baseline and event records restore the per-product windows, the care
    /// state and the ticker; an EPOCH_BREAK marks its hour unknown.
    #[test]
    fn replay_restores_baselines_events_and_care() {
        let mut history = History::new();
        let unix = utc_at(2026, 2, 2, 6, 0);
        let counters = [
            ProductCount::new(RISTRETTO, 4037),
            ProductCount::new(ESPRESSO, 1082),
        ];

        let mut buf = [0u8; 512];
        let view = round_trip(&mut buf, |b| {
            Baseline::new(Stamp::Unix((unix / 60) as u32), 1, START_TOTAL, &counters)
                .with_care([71, 25, 29, 0, 2718, 0])
                .with_machine_serial(4242)
                .encode(b)
                .unwrap()
        });
        history.replay_record(Ring::Baseline, view);

        let day = history.detail().recent_days().next().copied().unwrap();
        assert_eq!(day.total, START_TOTAL);
        assert_eq!(day.counters.get(ESPRESSO), Some(1082));
        assert_eq!(day.counters.get(COFFEE), None);
        assert_eq!(day.local_day, local_day_number(unix));
        assert_eq!(history.detail().care()[4].count, 2718);

        let mut buf = [0u8; 512];
        let view = round_trip(&mut buf, |b| {
            Event::new(
                Stamp::Unix((unix / 60) as u32),
                1,
                START_TOTAL,
                ProductDelta::new(ESPRESSO, 2),
            )
            .approx()
            .encode(b)
            .unwrap()
        });
        history.replay_record(Ring::Events, view);
        let entry = *history.detail().ticker().next().unwrap();
        assert_eq!((entry.code, entry.delta, entry.approx), (ESPRESSO, 2, true));
        assert_eq!(entry.at_unix, Some(unix));

        let mut buf = [0u8; 512];
        let view = round_trip(&mut buf, |b| {
            Baseline::new(Stamp::Unix((unix / 60) as u32), 1, 12, &[])
                .epoch_break()
                .encode(b)
                .unwrap()
        });
        history.replay_record(Ring::Baseline, view);
        assert_eq!(history.detail().epoch_breaks(), 1);
        assert!(
            history
                .detail()
                .is_gap(time::heatmap_slot(unix).index as usize, 6)
        );
    }

    /// After replay the live baseline comes from the current snapshot, never
    /// from zero — otherwise the first publish of the session is one giant
    /// fabricated event per product.
    #[test]
    fn finishing_replay_seeds_from_the_snapshot() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 8, 0));
        // Pretend the BLE loop got a reading in before the history task ran.
        let candidate = Candidate::from_counters(bridge.machine.blob().into_iter());
        assert!(
            bridge
                .snapshot
                .publish(candidate, None, Uptime::from_secs(1))
                .accepted
        );
        let at = bridge.at();
        bridge.history.finish_replay(at, &bridge.snapshot);

        bridge.machine.brew(ESPRESSO);
        bridge.advance(300);
        bridge.refresh();

        assert_eq!(bridge.events.len(), 1, "one event, not one per product");
        assert_eq!(bridge.events[0].entry.delta, 1);
        assert_eq!(bridge.summary().today, Some(1));
        assert_eq!(bridge.history.detail().implausible_buckets(), 0);
    }

    /// An hourly record stamped with uptime, as a boot with no clock writes it.
    fn unsynced_hourly(buf: &mut [u8; 512], boot: u16, minute: u32, brews: u8) -> RecordView<'_> {
        let deltas = [ProductDelta::new(ESPRESSO, brews)];
        round_trip(buf, |b| {
            HourlyDelta::new(Stamp::Uptime(minute), boot, START_TOTAL, &deltas)
                .encode(b)
                .unwrap()
        })
    }

    /// Records before the first sync are kept, not dropped: a week of Wi-Fi
    /// downtime must not mean a blank heatmap, so the records written without a
    /// clock are dated retroactively by the one anchor record.
    #[test]
    fn an_anchor_dates_the_records_written_before_the_first_sync() {
        // The sync landed 180 minutes into that boot, at 09:00 UTC — so uptime
        // minute 60 was 07:00 and 120 was 08:00, and those records describe the
        // hours that ended there (06:00 and 07:00 — see `credit_instant`).
        let synced_at = utc_at(2026, 2, 2, 9, 0);
        let boot = 7u16;
        let mut history = History::new();

        for (minute, brews) in [(60u32, 2u8), (120, 3)] {
            let mut buf = [0u8; 512];
            let view = unsynced_hourly(&mut buf, boot, minute, brews);
            history.replay_record(Ring::Hourly, view);
        }
        // Nothing is datable yet, and nothing has been thrown away either.
        assert_eq!(history.detail().daily(local_day_number(synced_at)), None);
        assert_eq!(history.detail().unclocked_brews(), 0);
        assert_eq!(history.newest_record_unix_minute(), None);

        // ... until the anchor turns up, which is a baseline-ring record.
        let mut buf = [0u8; 512];
        let view = round_trip(&mut buf, |b| {
            Baseline::anchor(boot, 180, START_TOTAL, (synced_at / 60) as u32)
                .encode(b)
                .unwrap()
        });
        history.replay_record(Ring::Baseline, view);

        for (hour, brews) in [(6usize, 2u8), (7, 3)] {
            let unix = utc_at(2026, 2, 2, hour as u8, 0);
            let slot = time::heatmap_slot(unix);
            assert_eq!(
                history
                    .detail()
                    .heatmap_cell(slot.index as usize, hour, synced_at),
                Some(brews),
                "the record covering {hour}:00 should have been dated by the anchor"
            );
            assert!(!history.detail().is_gap(slot.index as usize, hour));
        }
        assert_eq!(history.detail().daily(local_day_number(synced_at)), Some(5));
        assert_eq!(history.detail().unclocked_brews(), 0);
        assert_eq!(
            history.newest_record_unix_minute(),
            Some((utc_at(2026, 2, 2, 8, 0) / 60) as u32),
        );

        // A record that turns up *after* its anchor is dated on the spot.
        let mut buf = [0u8; 512];
        let view = unsynced_hourly(&mut buf, boot, 30, 1);
        history.replay_record(Ring::Hourly, view);
        assert_eq!(history.detail().daily(local_day_number(synced_at)), Some(6));

        // ... but one stamped *later* than the anchor is not: everything a boot
        // writes after its first sync carries wall-clock time, so this is a
        // truncated-boot_id collision, not a record this anchor speaks for.
        let mut buf = [0u8; 512];
        let view = unsynced_hourly(&mut buf, boot, 240, 9);
        history.replay_record(Ring::Hourly, view);
        history.finish_replay(Now::synced(synced_at, Uptime::ZERO), &Snapshot::new());
        assert_eq!(history.detail().daily(local_day_number(synced_at)), Some(6));
        assert_eq!(history.detail().unclocked_brews(), 9);
    }

    /// Two anchors from one boot, in the order a rotated ring hands them back.
    ///
    /// [`History::dated`] refuses any stamp past its anchor's own uptime, so
    /// the higher-uptime anchor dates strictly more of that boot's records and
    /// is the one that must be kept. "Whichever arrived last" would let the
    /// earlier anchor undate everything written after it — and replay sees
    /// records in no order at all.
    #[test]
    fn the_highest_uptime_anchor_wins_whatever_the_replay_order() {
        // That boot started at 06:00: uptime minute 60 is 07:00, 180 is 09:00.
        let boot = 5u16;
        let day = local_day_number(utc_at(2026, 2, 2, 8, 0));
        let mut history = History::new();

        // A record from late in the boot, before any anchor turns up.
        let mut buf = [0u8; 512];
        let view = unsynced_hourly(&mut buf, boot, 150, 3);
        history.replay_record(Ring::Hourly, view);

        // uptime 180 ↔ 09:00, which dates the waiting record (uptime 150 =
        // 08:30, covering the hour that ended there).
        let mut buf = [0u8; 512];
        let view = round_trip(&mut buf, |b| {
            Baseline::anchor(
                boot,
                180,
                START_TOTAL,
                (utc_at(2026, 2, 2, 9, 0) / 60) as u32,
            )
            .encode(b)
            .unwrap()
        });
        history.replay_record(Ring::Baseline, view);
        assert_eq!(history.detail().daily(day), Some(3));

        // An earlier anchor from the same boot, arriving afterwards. It agrees
        // with the first — same boot, same clock — it just speaks for less.
        let mut buf = [0u8; 512];
        let view = round_trip(&mut buf, |b| {
            Baseline::anchor(
                boot,
                60,
                START_TOTAL,
                (utc_at(2026, 2, 2, 7, 0) / 60) as u32,
            )
            .encode(b)
            .unwrap()
        });
        history.replay_record(Ring::Baseline, view);

        // So a record from uptime 170 (08:50) still dates.
        let mut buf = [0u8; 512];
        let view = unsynced_hourly(&mut buf, boot, 170, 2);
        history.replay_record(Ring::Hourly, view);
        history.finish_replay(
            Now::synced(utc_at(2026, 2, 2, 10, 0), Uptime::ZERO),
            &Snapshot::new(),
        );

        assert_eq!(
            history.detail().unclocked_brews(),
            0,
            "the later record is inside the surviving anchor's reach"
        );
        assert_eq!(history.detail().daily(day), Some(5));
    }

    /// A boot that lost power before it ever synced leaves records nothing can
    /// date. They are counted — "unclocked recent data" — and kept out of every
    /// time bucket, rather than dropped or dated by guesswork.
    #[test]
    fn records_from_a_boot_that_never_synced_are_counted_not_dated() {
        let mut history = History::new();
        let boot = 11u16;

        for (minute, brews) in [(60u32, 2u8), (120, 3)] {
            let mut buf = [0u8; 512];
            let view = unsynced_hourly(&mut buf, boot, minute, brews);
            history.replay_record(Ring::Hourly, view);
        }
        let mut buf = [0u8; 512];
        let view = round_trip(&mut buf, |b| {
            Event::new(
                Stamp::Uptime(90),
                boot,
                START_TOTAL,
                ProductDelta::new(COFFEE, 1),
            )
            .encode(b)
            .unwrap()
        });
        history.replay_record(Ring::Events, view);

        // Another boot's anchor must not be borrowed for this one's records.
        let mut buf = [0u8; 512];
        let view = round_trip(&mut buf, |b| {
            Baseline::anchor(boot + 1, 180, START_TOTAL, 29_000_000)
                .encode(b)
                .unwrap()
        });
        history.replay_record(Ring::Baseline, view);

        let now = utc_at(2026, 2, 2, 12, 0);
        history.finish_replay(Now::synced(now, Uptime::ZERO), &Snapshot::new());

        assert_eq!(history.detail().unclocked_brews(), 5);
        assert_eq!(history.detail().daily(local_day_number(now)), None);
        // The ticker still shows the brew, as a real entry with no time on it.
        let entry = *history.detail().ticker().next().unwrap();
        assert_eq!((entry.code, entry.delta, entry.at_unix), (COFFEE, 1, None));
    }

    /// The buffer that holds undatable records is bounded, so a device that ran
    /// for days without a network overflows it. What does not fit is *counted*,
    /// never silently dropped.
    #[test]
    fn undatable_records_past_the_buffer_are_still_counted() {
        let mut history = History::new();
        let boot = 3u16;
        let overflow = 8;
        for minute in 0..(MAX_PENDING_REPLAY + overflow) as u32 {
            let mut buf = [0u8; 512];
            let view = unsynced_hourly(&mut buf, boot, minute, 1);
            history.replay_record(Ring::Hourly, view);
        }
        // The overflow is counted immediately ...
        assert_eq!(history.detail().unclocked_brews(), overflow as u32);

        // ... and the rest is dated once the anchor arrives, so nothing is both
        // counted as unclocked and credited to an hour.
        let synced_at = utc_at(2026, 2, 2, 12, 0);
        let mut buf = [0u8; 512];
        let view = round_trip(&mut buf, |b| {
            Baseline::anchor(boot, 1000, START_TOTAL, (synced_at / 60) as u32)
                .encode(b)
                .unwrap()
        });
        history.replay_record(Ring::Baseline, view);
        history.finish_replay(Now::synced(synced_at, Uptime::ZERO), &Snapshot::new());
        assert_eq!(history.detail().unclocked_brews(), overflow as u32);
    }

    /// The failure model's worst read: the page-state map was corrupted, so
    /// iteration starts in the middle of the ring, and the page at the seam
    /// still holds CRC-valid items from the *previous* cycle. Every record must
    /// land in its own bucket exactly once, and the year-old ones must not
    /// erase a live day on their way past.
    #[test]
    fn a_rotated_ring_with_stale_items_does_not_double_count() {
        let hours: std::vec::Vec<(i64, u8)> = (6..18u8)
            .map(|hour| (utc_at(2026, 2, 2, hour, 0), hour - 5))
            .collect();

        // Rotated: the ring hands back the second half first. The seam then
        // repeats a handful of items it has already produced (a re-read of a
        // partially erased page) and mixes in three from the previous cycle —
        // a year old, i.e. landing on exactly the rows the live records use.
        let mut order: std::vec::Vec<(i64, u8)> = hours[5..].to_vec();
        order.extend_from_slice(&hours[3..8]);
        order.extend(
            hours[6..9]
                .iter()
                .map(|&(unix, brews)| (unix - 365 * SECS_PER_DAY, brews.saturating_mul(3))),
        );
        order.extend_from_slice(&hours[..5]);

        let mut history = History::new();
        for (unix, brews) in order {
            let mut buf = [0u8; 512];
            let deltas = [ProductDelta::new(ESPRESSO, brews)];
            let view = round_trip(&mut buf, |b| {
                HourlyDelta::new(Stamp::Unix((unix / 60) as u32), 1, START_TOTAL, &deltas)
                    .encode(b)
                    .unwrap()
            });
            history.replay_record(Ring::Hourly, view);
        }

        let now = utc_at(2026, 2, 2, 20, 0);
        let detail = history.detail();
        for &(unix, brews) in &hours {
            // Each record covers the hour that ended at its stamp.
            let covers = unix - SECS_PER_HOUR;
            let slot = time::heatmap_slot(covers);
            let hour = time::utc(covers).hour as usize;
            assert_eq!(
                detail.heatmap_cell(slot.index as usize, hour, now),
                Some(brews),
                "{hour}:00 was counted more than once",
            );
        }
        let expected: u16 = hours.iter().map(|&(_, brews)| u16::from(brews)).sum();
        assert_eq!(detail.daily(local_day_number(now)), Some(expected));
        // The stale records landed on the same rows a year earlier, and the
        // rows refused to roll backwards — otherwise they would have wiped the
        // live day and put last year's coffee in its place.
        let stale = hours[6].0 - 365 * SECS_PER_DAY;
        assert_eq!(
            time::heatmap_slot(stale).index,
            time::heatmap_slot(hours[6].0).index
        );
        assert_eq!(detail.daily(local_day_number(stale)), None);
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

    // -----------------------------------------------------------------------
    // Small pieces
    // -----------------------------------------------------------------------

    #[test]
    fn packed_sets_hold_and_count_what_does_not_fit() {
        let mut counters = CounterSet::<2>::new();
        counters.set(1, 10);
        counters.set(2, 20);
        counters.set(1, 11);
        assert_eq!(counters.get(1), Some(11));
        assert_eq!(counters.len(), 2);
        counters.set(3, 30);
        assert_eq!(counters.get(3), None);
        assert_eq!(counters.dropped(), 1, "overflow is counted, never silent");

        let mut deltas = DeltaSet::<2>::new();
        deltas.add(1, 200);
        deltas.add(1, 200);
        assert_eq!(
            deltas.iter().collect::<std::vec::Vec<_>>(),
            std::vec![(1, 255)]
        );
        deltas.add(2, u32::from(u8::MAX) + 5);
        assert_eq!(
            deltas.iter().collect::<std::vec::Vec<_>>(),
            std::vec![(1, 255), (2, 255)]
        );
        deltas.add(3, 1);
        assert_eq!(deltas.dropped(), 1);
    }

    #[test]
    fn the_recent_ring_drops_the_oldest() {
        let mut ring = Recent::<u8, 3>::new(0);
        assert!(ring.is_empty() && ring.newest().is_none());
        for i in 1..=5u8 {
            ring.push(i);
        }
        assert_eq!(ring.len(), 3);
        assert_eq!(
            ring.iter().copied().collect::<std::vec::Vec<_>>(),
            std::vec![3, 4, 5]
        );
        assert_eq!(ring.newest(), Some(&5));
    }

    #[test]
    fn an_ordered_push_lands_in_place_across_the_wrap() {
        let earlier = |a: &u8, b: &u8| a < b;
        let mut ring = Recent::<u8, 3>::new(0);
        for i in [10, 20, 30, 40, 25] {
            ring.push_ordered(i, earlier);
        }
        assert_eq!(
            ring.iter().copied().collect::<std::vec::Vec<_>>(),
            std::vec![25, 30, 40]
        );
        // Older than everything a full ring holds: not kept.
        ring.push_ordered(5, earlier);
        assert_eq!(
            ring.iter().copied().collect::<std::vec::Vec<_>>(),
            std::vec![25, 30, 40]
        );
        assert_eq!(ring.newest(), Some(&40));
    }

    /// The record stamp follows the clock, not the caller: `TIME_VALID` is
    /// derived, and a `Now` without a clock produces uptime minutes.
    #[test]
    fn now_stamps_records_by_what_the_clock_knows() {
        let unix = utc_at(2026, 2, 2, 9, 30);
        let synced = Now::synced(unix, Uptime::from_secs(600));
        assert_eq!(synced.stamp(), Stamp::Unix((unix / 60) as u32));
        assert!(synced.stamp().is_unix());

        let unsynced = Now::unsynced(Uptime::from_secs(3660));
        assert_eq!(unsynced.stamp(), Stamp::Uptime(61));
        assert!(!unsynced.stamp().is_unix());
    }

    /// The batch is what the firmware encodes, so every record in it must
    /// survive the codec — including the reserved-code rules, which an
    /// unfiltered counter list would trip.
    #[test]
    fn every_record_a_batch_produces_encodes() {
        let midnight = utc_at(2026, 2, 1, 23, 0);
        let mut bridge = Bridge::new(midnight);
        // A blob with a care-range code in it: garbage the machine should never
        // send, which must not be able to make a record unencodable.
        bridge.machine.counters.push((0x81, 3));
        bridge.poll_until(utc_at(2026, 2, 2, 0, 30));
        bridge.machine.brew(ESPRESSO);

        let at = bridge.at();
        let outcome = {
            let candidate = Candidate::from_counters(bridge.machine.blob().into_iter());
            let uptime = at.uptime;
            bridge
                .snapshot
                .publish(candidate, None, uptime)
                .outcome()
                .unwrap()
        };
        let publish = bridge
            .history
            .on_publish(at, &bridge.snapshot, outcome, &mut None);
        let boundary = bridge.history.on_boundary(at, &bridge.snapshot);
        // The live path's records go through the same codec, brew detail and
        // all — and a care-range code there must be refused before it is
        // written rather than at the flash.
        let brew = bridge.history.on_brew(
            at,
            &BrewEvent::from_done(Brew::Done {
                since: at.uptime,
                at: at.uptime,
                product: Some(COFFEE),
                volume_ml: Some(115),
                strength: Some(8),
                strength2: Some(8),
            })
            .unwrap(),
        );
        let care = BrewEvent::synthetic(0x81, 1, at.uptime);
        assert!(bridge.history.on_brew(at, &care).is_empty());

        // The graceful-shutdown record goes through the same codec, and it is the
        // one record built by hand rather than by `baseline_record`.
        let shutdown = bridge.history.on_shutdown(at, &bridge.snapshot);

        assert!(
            !publish.is_empty() && !boundary.is_empty() && !brew.is_empty() && !shutdown.is_empty()
        );
        let mut buf = [0u8; crate::record::MAX_LEN];
        for batch in [&publish, &boundary, &brew, &shutdown] {
            assert_eq!(batch.len(), batch.records().count());
            for (ring, record) in batch.records() {
                assert_eq!(ring, record.ring());
                record.encode(&mut buf).expect("a batch record must encode");
            }
        }
        assert_eq!(publish.events().len(), 1);
        // The garbage counter reaches nothing a person sees either: an entry
        // under 0x81 would render as a filter change that never happened.
        assert!(
            bridge
                .history
                .detail()
                .ticker()
                .all(|entry| !is_care_code(entry.code))
        );
    }

    // -----------------------------------------------------------------------
    // Restoring the product counters at boot
    // -----------------------------------------------------------------------

    /// A Tuesday morning with Monday's midnight baseline on flash and one live
    /// and one unwatched brew recorded after it.
    fn after_a_midnight_baseline() -> Bridge {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 22, 0));
        bridge.refresh();
        bridge.poll_until(utc_at(2026, 2, 3, 8, 0));
        bridge.live_brew(ESPRESSO);
        bridge.machine.brew(COFFEE);
        bridge.poll_until(utc_at(2026, 2, 3, 9, 0));
        assert_eq!(bridge.events.len(), 2);
        bridge
    }

    /// `(code, count, total)` of every event this boot wrote.
    fn written(bridge: &Bridge) -> std::vec::Vec<(u8, u8, u32)> {
        bridge
            .events
            .iter()
            .map(|e| (e.entry.code, e.entry.delta, e.prefix.total))
            .collect()
    }

    #[test]
    fn brews_made_while_the_board_was_down_are_credited_at_the_first_reading() {
        let mut bridge = after_a_midnight_baseline();
        bridge.shutdown();
        for _ in 0..10 {
            bridge.machine.brew(ESPRESSO);
        }
        for _ in 0..5 {
            bridge.machine.brew(COFFEE);
        }
        // A product the machine had never made, so absent from the baseline.
        bridge.machine.brew(DOPPIO);

        let mut next = bridge.reboot(utc_at(2026, 2, 3, 13, 0));
        next.refresh();
        let total = START_TOTAL + 18;
        assert_eq!(
            written(&next),
            [
                (ESPRESSO, 10, total),
                (COFFEE, 5, total),
                (DOPPIO, 1, total)
            ]
        );
        assert!(
            next.events
                .iter()
                .all(|e| e.prefix.flags.contains(Flags::APPROX))
        );
        let summary = next.summary();
        assert_eq!((summary.brews_live, summary.brews_synthetic), (0, 16));
        assert_eq!(summary.today, Some(18));
        assert!(!summary.epoch_uncertain);
        assert!(next.gap(next.now), "nobody watched the outage");

        // The credited events are on flash now, so the next boot owes nothing.
        let mut third = next.reboot(utc_at(2026, 2, 3, 13, 30));
        third.refresh();
        assert_eq!(written(&third), []);
        third.machine.brew(DOPPIO);
        third.advance(300);
        third.refresh();
        assert_eq!(written(&third), [(DOPPIO, 1, total + 1)]);
    }

    #[test]
    fn a_live_brew_before_the_first_reading_counts_once() {
        let bridge = after_a_midnight_baseline();
        let mut next = bridge.reboot(utc_at(2026, 2, 3, 9, 5));
        next.machine.brew(COFFEE);
        next.advance(40);
        next.live_brew(ESPRESSO);
        next.advance(10);
        next.refresh();
        assert_eq!(
            written(&next),
            [(ESPRESSO, 1, START_TOTAL + 3), (COFFEE, 1, START_TOTAL + 4)]
        );
        let summary = next.summary();
        assert_eq!((summary.brews_live, summary.brews_synthetic), (1, 1));
        assert_eq!(summary.live_excess, 0);

        next.advance(300);
        next.refresh();
        assert_eq!(next.events.len(), 2);

        // Both brews are in the hour's record, the live one included.
        next.advance(SECS_PER_HOUR);
        let (_, deltas) = &next.hourly[0];
        assert_eq!(deltas.iter().map(|d| u32::from(d.delta)).sum::<u32>(), 2);
    }

    /// A brew that ends between the counter read and the publish is not in the
    /// first reading, whether that reading is differenced or seeds.
    #[test]
    fn a_live_brew_after_the_first_read_waits_for_the_second() {
        let with_baseline = after_a_midnight_baseline();
        let mut without_baseline = with_baseline.reboot(with_baseline.now);
        without_baseline
            .flash
            .retain(|(ring, _)| *ring != Ring::Baseline);

        for source in [with_baseline.reboot(with_baseline.now), without_baseline] {
            let mut next = source.reboot(utc_at(2026, 2, 3, 9, 5));
            next.snapshot.machine = Some(next.machine_id());
            next.advance(30);
            let (blob, read_at) = (next.machine.blob(), next.now);
            next.advance(5);
            next.live_brew(ESPRESSO);
            next.advance(5);
            next.publish_read_at(blob, read_at);
            next.advance(300);
            next.refresh();
            assert_eq!(written(&next), [(ESPRESSO, 1, START_TOTAL + 3)]);
            let summary = next.summary();
            assert_eq!((summary.brews_live, summary.brews_synthetic), (1, 0));
            assert_eq!(summary.live_excess, 0);
        }
    }

    #[test]
    fn a_duplicate_event_is_restored_once() {
        let mut bridge = after_a_midnight_baseline();
        let twice = bridge.flash.clone();
        bridge.flash.extend(twice);
        bridge.machine.brew(COFFEE);
        let mut next = bridge.reboot(utc_at(2026, 2, 3, 10, 0));
        next.refresh();
        assert_eq!(written(&next), [(COFFEE, 1, START_TOTAL + 3)]);
    }

    /// A boot that never got the time writes events nothing can date. Their
    /// totals still place them after the baseline.
    #[test]
    fn an_undated_event_is_not_credited_again() {
        let bridge = after_a_midnight_baseline();
        let mut offline = bridge.reboot(utc_at(2026, 2, 3, 10, 0));
        offline.synced = false;
        offline.advance(60);
        offline.live_brew(ESPRESSO);
        offline.advance(10);
        offline.refresh();
        offline.advance(300);
        offline.machine.brew(COFFEE);
        offline.refresh();
        assert_eq!(
            written(&offline),
            [(ESPRESSO, 1, START_TOTAL + 3), (COFFEE, 1, START_TOTAL + 4)]
        );
        assert!(offline.events.iter().all(|e| !e.prefix.time_valid()));

        let mut next = offline.reboot(utc_at(2026, 2, 3, 11, 0));
        next.refresh();
        assert_eq!(written(&next), []);
        assert_eq!(next.summary().brews_synthetic, 0);
    }

    /// The baseline repeats the last counter read, so a brew watched after that
    /// read is missing from it although it is stamped earlier.
    #[test]
    fn a_live_brew_the_midnight_baseline_missed_is_restored_from_its_event() {
        let mut bridge = Bridge::new(utc_at(2026, 2, 2, 22, 0));
        bridge.refresh();
        // Local midnight is 23:00 UTC.
        bridge.poll_until(utc_at(2026, 2, 2, 22, 57));
        bridge.live_brew(ESPRESSO);
        bridge.advance(200);
        assert_eq!(bridge.baselines.len(), 1);

        let mut next = bridge.reboot(utc_at(2026, 2, 2, 23, 5));
        next.refresh();
        assert_eq!(written(&next), []);
    }

    #[test]
    fn a_machine_swapped_while_the_board_was_down_credits_nothing() {
        let bridge = after_a_midnight_baseline();
        let mut loaner = bridge.reboot(utc_at(2026, 2, 3, 10, 0));
        loaner.serial = 5;
        // Consistent movement on every counter: only the serial tells.
        for _ in 0..7 {
            loaner.machine.brew(COFFEE);
        }
        loaner.refresh();
        assert_eq!(written(&loaner), []);
        assert_eq!(loaner.summary().brews_synthetic, 0);
        assert!(loaner.baselines[0].flags.contains(Flags::EPOCH_BREAK));

        // The loaner's own baseline is what its next boot restores.
        loaner.machine.brew(ESPRESSO);
        let mut next = loaner.reboot(utc_at(2026, 2, 3, 11, 0));
        next.refresh();
        assert_eq!(written(&next), [(ESPRESSO, 1, START_TOTAL + 10)]);

        // The first machine comes back: another break, not another seven brews.
        let mut back = next.reboot(utc_at(2026, 2, 3, 12, 0));
        back.serial = bridge.serial;
        back.refresh();
        assert_eq!(written(&back), []);
    }

    #[test]
    fn without_a_counter_baseline_the_first_reading_seeds() {
        let mut bridge = after_a_midnight_baseline();
        bridge.shutdown();
        bridge.flash.retain(|(ring, bytes)| {
            let view = RecordView::decode(bytes).unwrap();
            *ring != Ring::Baseline || view.absolute_counters().next().is_none()
        });
        bridge.machine.brew(COFFEE);
        let mut next = bridge.reboot(utc_at(2026, 2, 3, 10, 0));
        next.live_brew(ESPRESSO);
        next.refresh();
        assert_eq!(
            written(&next),
            [(ESPRESSO, 1, START_TOTAL + 3)],
            "the total continues from the newest record on flash"
        );
        assert_eq!(next.summary().brews_synthetic, 0);

        // An empty flash leaves the total unknown.
        let mut fresh = Bridge::new(utc_at(2026, 2, 3, 10, 0));
        fresh.live_brew(ESPRESSO);
        fresh.refresh();
        assert_eq!(written(&fresh), [(ESPRESSO, 1, 0)]);
        fresh.live_brew(ESPRESSO);
        assert_eq!(written(&fresh)[1], (ESPRESSO, 1, START_TOTAL + 2));
    }

    #[test]
    fn restored_counters_that_cannot_be_compared_seed() {
        let bridge = after_a_midnight_baseline();
        let first_reading = |change: &dyn Fn(&mut Bridge)| {
            let mut next = bridge.reboot(utc_at(2026, 2, 3, 10, 0));
            change(&mut next);
            next.refresh();
            assert_eq!(written(&next), []);
            assert_eq!(next.summary().brews_synthetic, 0);
            assert_eq!(next.summary().today, Some(2));
            // Counting resumes from the reading that seeded.
            next.machine.brew(ESPRESSO);
            next.advance(300);
            next.refresh();
            assert_eq!(written(&next), [(ESPRESSO, 1, next.machine.total)]);
            next
        };

        // Block 0 moved by more than the products did.
        first_reading(&|b| {
            b.machine.brew(COFFEE);
            b.machine.total += 4;
        });
        // A counter below its restored value.
        first_reading(&|b| {
            b.machine.total -= 1;
            b.machine.counters[0].1 -= 1;
        });
        // A product that is gone.
        first_reading(&|b| {
            b.machine.brew(COFFEE);
            b.machine.counters.remove(0);
        });
        // More brews than one interval may credit.
        let refused = first_reading(&|b| {
            for _ in 0..=MAX_PLAUSIBLE_BUCKET_BREWS {
                b.machine.brew(COFFEE);
            }
        });
        assert_eq!(refused.history.detail().implausible_buckets(), 1);
    }

    #[test]
    fn an_unidentified_machine_seeds() {
        let bridge = after_a_midnight_baseline();
        let mut next = bridge.reboot(utc_at(2026, 2, 3, 10, 0));
        next.machine.brew(COFFEE);
        next.publish_counters();
        assert_eq!(written(&next), []);
        assert_eq!(next.summary().brews_synthetic, 0);
    }

    /// The BLE loop can publish before the history task has finished replay.
    #[test]
    fn a_reading_published_before_replay_finished_is_still_differenced() {
        let mut bridge = after_a_midnight_baseline();
        bridge.machine.brew(COFFEE);
        let mut next = bridge.reboot(utc_at(2026, 2, 3, 10, 0));
        let candidate = Candidate::from_counters(next.machine.blob().into_iter());
        let machine = next.machine_id();
        let verdict = next
            .snapshot
            .publish(candidate, Some(machine), Uptime::from_secs(1));
        let at = next.at();
        next.history.finish_replay(at, &next.snapshot);
        let batch =
            next.history
                .on_publish(at, &next.snapshot, verdict.outcome().unwrap(), &mut None);
        next.record(batch);
        assert_eq!(written(&next), [(COFFEE, 1, START_TOTAL + 3)]);
    }

    /// An update takes seconds, and the shutdown record covers them.
    #[test]
    fn a_brew_during_a_short_restart_is_credited_without_a_gap() {
        let mut bridge = after_a_midnight_baseline();
        bridge.advance(600);
        bridge.refresh();
        bridge.shutdown();
        bridge.machine.brew(COFFEE);
        let mut next = bridge.reboot(utc_at(2026, 2, 3, 9, 11));
        next.refresh();
        assert_eq!(written(&next), [(COFFEE, 1, START_TOTAL + 3)]);
        assert!(!next.gap(next.now));
        next.advance(SECS_PER_HOUR);
        assert!(!next.hourly[0].0.flags.contains(Flags::APPROX));
    }
}
