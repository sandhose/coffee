//! Rebuilding the state from the records on flash.

use core::num::NonZeroU32;

use super::containers::CounterSet;
use super::detail::{DayWindow, TickerEntry};
use super::now::Now;
use super::{
    BASELINE_READ_LAG_MINUTES, History, MAX_PLAUSIBLE_BUCKET_BREWS, WINDOW_PRODUCTS, credit_instant,
};
use crate::anchors::Precision;
use crate::clock::Uptime;
use crate::record::{
    BrewTiming, Flags, Prefix, RecordView, Ring, STRENGTH_UNKNOWN, TOTAL_CODE, care_kind,
    is_care_code,
};
use crate::snapshot::{Accepted, Snapshot};
use crate::time::{self, local_day_number};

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

/// A record replay could not date yet, reduced to what the aggregates need.
///
/// Not the record itself: a baseline's counter list is up to 63 entries,
/// and holding [`MAX_PENDING_REPLAY`] of those would cost more RAM than the
/// whole aggregate. What survives here is what a *dated* record would have
/// contributed — brews for the buckets, one entry for the ticker.
///
/// [`MAX_PENDING_REPLAY`]: super::MAX_PENDING_REPLAY
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Deferred {
    /// The boot whose anchor would date it.
    pub(super) boot_id: u16,
    /// The prefix's stamp: minutes of uptime, since `TIME_VALID` was clear.
    pub(super) uptime_minutes: u32,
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

/// What makes a replayed record the same record as another one.
///
/// `total` is in the key because it is absolute: two records from the same boot
/// stamped in the same minute with the same lifetime counter cannot describe
/// two different things, unless they are events for different codes. One
/// publish writes an event per product and care kind that moved, all with the
/// same stamp and total, so an event's code is in the key too, as it is in the
/// backend's event id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ReplayKey {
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
    pub(super) const EMPTY: Self = Self {
        time: 0,
        total: 0,
        boot_id: 0,
        ring: 0,
        code: 0,
    };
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

impl History {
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
    ///
    /// [`REPLAY_MEMO`]: super::REPLAY_MEMO
    /// [`MAX_PENDING_REPLAY`]: super::MAX_PENDING_REPLAY
    /// [`Detail::unclocked_brews`]: super::Detail::unclocked_brews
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

        let unix = self.anchors.unix(&prefix);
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
    ///
    /// [`Detail::unclocked_brews`]: super::Detail::unclocked_brews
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
    pub(super) fn apply_deferred(&mut self, entry: Deferred, unix: i64) {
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
    pub(super) fn check_restored(&mut self, snapshot: &Snapshot, outcome: Accepted) -> Accepted {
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
    pub(super) fn note_newest(&mut self, unix: i64) {
        self.newest_record_unix = Some(self.newest_record_unix.map_or(unix, |n| n.max(unix)));
    }

    /// Whether this record has already been folded in, and remembers it if not.
    ///
    /// A sliding window of the last [`REPLAY_MEMO`] records rather than a set of
    /// all of them: see that constant for why a window is the right shape, and
    /// what it does not catch.
    ///
    /// [`REPLAY_MEMO`]: super::REPLAY_MEMO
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

#[cfg(test)]
mod tests {
    use super::ReplayedEvent;
    use crate::clock::Uptime;
    use crate::history::testing::{
        Bridge, COFFEE, DOPPIO, ESPRESSO, RISTRETTO, START_TOTAL, replay_into, round_trip,
        unsynced_hourly, utc_at,
    };
    use crate::history::{
        BOOT_RECORD_INTERVAL_SECS, DAYS_PER_WEEK, Detail, HOURS_PER_DAY, History,
        MAX_PENDING_REPLAY, MAX_PLAUSIBLE_BUCKET_BREWS, Now, Precision, TICKER_LEN,
    };
    use crate::record::{
        Baseline, BrewTiming, Event, Flags, HourlyDelta, Prefix, ProductCount, ProductDelta,
        Record, RecordView, Ring, Stamp, VERSION, care_code,
    };
    use crate::snapshot::{Candidate, Snapshot};
    use crate::time::{self, SECS_PER_DAY, SECS_PER_HOUR, is_local_midnight, local_day_number};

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
