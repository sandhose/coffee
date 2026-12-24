//! [`Detail`], the large aggregate, and the entries it is made of.

use super::containers::{CounterSet, DeltaSet, Recent};
use super::{
    DAYS_PER_WEEK, GAP_BITMAP_BYTES, HEATMAP_CELLS, HOURS_PER_DAY, RECENT_DAYS, RECENT_HOURS,
    TICKER_LEN, TYPICAL_WINDOW_DAYS, WINDOW_PRODUCTS,
};
use crate::clock::Uptime;
use crate::record::{CARE_KINDS, STRENGTH_UNKNOWN};
use crate::time::{
    self, HEATMAP_DAYS, SECS_PER_HOUR, civil_from_days, day_of_year, days_from_civil,
    local_day_number,
};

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
    ///
    /// [`History::on_publish`]: super::History::on_publish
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
    pub(super) fn dated_before(&self, other: &Self) -> bool {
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
    pub(super) const fn code_of(strength: Option<u8>) -> u8 {
        match strength {
            Some(half_beans) if half_beans != STRENGTH_UNKNOWN => half_beans,
            Some(_) => STRENGTH_UNKNOWN - 1,
            None => STRENGTH_UNKNOWN,
        }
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
    ///
    /// [`credit_instant`]: super::credit_instant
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
    ///
    /// [`History::on_care_done`]: super::History::on_care_done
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
    ///
    /// [`Summary::current_streak`]: super::Summary::current_streak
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

/// Everything a display or dashboard can ask about, built incrementally.
///
/// Lives behind an async mutex in the firmware: far too big to clone out of a
/// critical section, so `render` gets the small [`Summary`] instead and only
/// the display task ever looks in here.
///
/// Not `Copy`: at ~16.4 KiB an implicit copy is a stack overflow,
/// and there is exactly one of these on the device.
///
/// [`Summary`]: super::Summary
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detail {
    /// Brews per UTC hour, saturating at 255, keyed by day-of-year.
    pub(super) heatmap: [[u8; HOURS_PER_DAY]; HEATMAP_DAYS],
    /// One bit per heatmap cell; set = the interval behind the cell was fully
    /// observed, so its count is a measurement rather than a lower bound.
    ///
    /// Stored the positive way round, even though every reader wants the
    /// negation ([`Detail::is_gap`]): it makes the zero value of the whole
    /// aggregate mean "nothing is known", which is both the honest default and
    /// what puts these ~16.4 KiB in `.bss` rather than `.data` — no flash image,
    /// no boot-time memcpy.
    pub(super) observed: [u8; GAP_BITMAP_BYTES],
    /// UTC year each heatmap row was last written for, so January does not
    /// render last year's December as live data.
    pub(super) heat_epoch: [u16; HEATMAP_DAYS],
    /// Brews per local day, keyed by local day-of-year.
    pub(super) daily: [u16; HEATMAP_DAYS],
    /// Local year each [`Detail::daily`] slot was last written for.
    pub(super) daily_epoch: [u16; HEATMAP_DAYS],
    /// Local weekday (0 = Monday) × local hour, summed over every week seen.
    pub(super) typical: [[u16; HOURS_PER_DAY]; DAYS_PER_WEEK],
    /// The last [`RECENT_HOURS`] hourly windows.
    pub(super) recent_hours: Recent<HourWindow, RECENT_HOURS>,
    /// The last [`RECENT_DAYS`] daily baselines.
    pub(super) recent_days: Recent<DayWindow, RECENT_DAYS>,
    /// The last [`TICKER_LEN`] brews.
    pub(super) ticker: Recent<TickerEntry, TICKER_LEN>,
    /// Maintenance state, in [`jura_protocol::stats::MAINTENANCE_KINDS`] order.
    pub(super) care: [CareState; CARE_KINDS],
    /// Streaks and records.
    pub(super) records: Records,
    /// Brews counted before the clock was ever set: real, but not datable, so
    /// they are in no bucket. Rendered as "unclocked recent data".
    pub(super) unclocked_brews: u32,
    /// Buckets refused for exceeding [`MAX_PLAUSIBLE_BUCKET_BREWS`].
    ///
    /// [`MAX_PLAUSIBLE_BUCKET_BREWS`]: super::MAX_PLAUSIBLE_BUCKET_BREWS
    pub(super) implausible_buckets: u32,
    /// Single counter movements refused for exceeding
    /// [`MAX_PLAUSIBLE_COUNTER_DELTA`], products and maintenance together.
    ///
    /// [`MAX_PLAUSIBLE_COUNTER_DELTA`]: super::MAX_PLAUSIBLE_COUNTER_DELTA
    pub(super) implausible_deltas: u32,
    /// Event records that did not fit in one publish's batch
    /// ([`MAX_EVENTS_PER_PUBLISH`]). The ticker entry was still made; what was
    /// lost is the record that would have survived a reboot.
    ///
    /// [`MAX_EVENTS_PER_PUBLISH`]: super::MAX_EVENTS_PER_PUBLISH
    pub(super) dropped_events: u32,
    /// Counter discontinuities seen (machine swapped or reset).
    pub(super) epoch_breaks: u32,
    /// Brews watched happening, i.e. [`History::on_brew`] calls folded in.
    ///
    /// [`History::on_brew`]: super::History::on_brew
    pub(super) brews_live: u32,
    /// Brews reconciled out of a counter delta that no live observation
    /// accounted for. `live + synthetic` is what the buckets hold.
    pub(super) brews_synthetic: u32,
    /// Millilitres across every brew that was measured. Saturating, and a lower
    /// bound for the same reason [`HourWindow::volume_ml`] is.
    pub(super) volume_ml_total: u32,
    /// Live-observed brews the machine's own counter never accounted for.
    ///
    /// The tripwire for the whole live-first arrangement: a brew this device
    /// watched from grind to terminal payload, whose product counter then did
    /// not move. An aborted brew the machine counts anyway shows up as a
    /// *synthetic* event, not here; this is the opposite mistake, and it means
    /// the live path is crediting something the machine does not consider a
    /// brew. Nothing is uncounted or double-counted when it happens — the brew
    /// stays credited exactly once, because it was observed.
    pub(super) live_excess: u32,
    /// Live brews evicted from the reconciliation ring before their counter read
    /// arrived (see [`UNRECONCILED`]).
    ///
    /// [`UNRECONCILED`]: super::UNRECONCILED
    pub(super) unreconciled_dropped: u32,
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
    ///
    /// [`MAX_PLAUSIBLE_BUCKET_BREWS`]: super::MAX_PLAUSIBLE_BUCKET_BREWS
    pub fn implausible_buckets(&self) -> u32 {
        self.implausible_buckets
    }

    /// Single counter movements refused as implausible (see
    /// [`MAX_PLAUSIBLE_COUNTER_DELTA`]): a product or maintenance counter that
    /// moved further in one interval than anything real could.
    ///
    /// [`MAX_PLAUSIBLE_COUNTER_DELTA`]: super::MAX_PLAUSIBLE_COUNTER_DELTA
    pub fn implausible_deltas(&self) -> u32 {
        self.implausible_deltas
    }

    /// Event records lost to a full batch (see [`MAX_EVENTS_PER_PUBLISH`]).
    ///
    /// Never silent, like every other overflow here: the movement is in the
    /// ticker and in the bucket either way, but no record carries it across a
    /// reboot.
    ///
    /// [`MAX_EVENTS_PER_PUBLISH`]: super::MAX_EVENTS_PER_PUBLISH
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
    ///
    /// [`UNRECONCILED`]: super::UNRECONCILED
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
    pub(super) fn touch_heat_row(&mut self, slot: time::DaySlot) -> bool {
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
    pub(super) fn touch_daily_slot(&mut self, local_day: i64) -> Option<usize> {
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

    pub(super) fn set_gap(&mut self, day_index: usize, hour: usize, gap: bool) {
        let bit = day_index * HOURS_PER_DAY + hour;
        let (byte, mask) = (bit / 8, 1u8 << (bit % 8));
        if gap {
            self.observed[byte] &= !mask;
        } else {
            self.observed[byte] |= mask;
        }
    }

    /// Marks the cell containing `unix` as unobserved.
    pub(super) fn mark_gap_at(&mut self, unix: i64) {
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
    ///
    /// [`History::restored_coverage`]: super::History::restored_coverage
    /// [`History::cover`]: super::History::cover
    pub(super) fn mark_observed_at(&mut self, unix: i64) {
        let slot = time::heatmap_slot(unix);
        if !self.touch_heat_row(slot) {
            return;
        }
        let hour = time::utc(unix).hour as usize;
        self.set_gap(slot.index as usize, hour, false);
    }

    /// Marks every UTC hour cell from `from` to `to` inclusive as unobserved.
    pub(super) fn mark_gap_range(&mut self, from: i64, to: i64) {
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

#[cfg(test)]
mod tests {
    use super::{Detail, WeekdayStat};
    use crate::history::testing::{Bridge, ESPRESSO, utc_at};
    use crate::history::{TYPICAL_WEEKS, TYPICAL_WINDOW_DAYS};
    use crate::time::{SECS_PER_DAY, SECS_PER_HOUR, is_local_midnight, local_day_number};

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
}
