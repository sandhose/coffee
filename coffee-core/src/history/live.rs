//! Crediting brews, watched or inferred, and reconciling the two against the
//! counters.

use heapless::Vec;

use super::batch::Batch;
use super::containers::DeltaSet;
use super::detail::TickerEntry;
use super::now::{Now, end_secs_at, stamp_at};
use super::{COUNTER_COMMIT_SECS, History, UNRECONCILED, WINDOW_PRODUCTS};
use crate::brew::Interrupted;
use crate::clock::Uptime;
use crate::event::{BrewEvent, BrewSource};
use crate::record::{
    BrewTiming, Event, ProductDelta, RecipeDetail, Stamp, TOTAL_CODE, is_care_code,
};
use crate::snapshot::Snapshot;
use crate::time::{self, local_day_number};

/// One live-credited brew, waiting for the counter read that will account for
/// it.
///
/// Whole seconds of uptime rather than a full [`Uptime`], which halves the
/// entry: [`UNRECONCILED`] of these sit in `.bss` for the life of the device,
/// and the comparison they exist for — "was this brew inside the blob the
/// machine just handed over?" — is already only accurate to the several seconds
/// the statistics handshake takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Unreconciled {
    /// Whole seconds of uptime at which the brew completed.
    at_secs: u32,
    /// The product brewed, in the statistics code space.
    code: u8,
}

impl Unreconciled {
    /// The value the ring is initialised with; never read, since nothing past
    /// `len` is.
    pub(super) const EMPTY: Self = Self {
        at_secs: 0,
        code: 0,
    };
}

/// One movement on its way to the ticker and to the event ring.
///
/// A struct rather than eight arguments to [`History::push_movement`], which is
/// the single place a movement becomes something a person sees: its two callers
/// disagree about every field, and a positional call would let a brew's instant
/// and a descale's swap places without the compiler noticing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Movement {
    /// Product or care code.
    pub(super) code: u8,
    /// Operations, saturating into the record format's `u8` at the seam.
    pub(super) delta: u32,
    /// Whether the instant is fuzzy — see [`History::push_event`].
    pub(super) approx: bool,
    /// When it happened, if the clock was set.
    pub(super) at_unix: Option<i64>,
    /// When it happened, in uptime.
    pub(super) uptime: Uptime,
    /// The record stamp for the same instant.
    pub(super) stamp: Stamp,
    /// The machine's total counter as of then.
    pub(super) total: u32,
    /// Millilitres, for a movement that was measured.
    pub(super) volume_ml: Option<u16>,
    /// Ground coffee in half-bean units, summed across the brew's shots
    /// ([`total_strength`]), likewise.
    pub(super) strength: Option<u8>,
    /// Completion second and duration, for a brew watched happening. In the
    /// clock `stamp` is in.
    pub(super) timing: Option<BrewTiming>,
    /// The recipe the machine reported, likewise.
    pub(super) recipe: RecipeDetail,
    /// Whether a watched brew was already pouring when it was first seen.
    pub(super) partial: bool,
}

impl History {
    /// Folds one brew in at the instant it happened.
    ///
    /// This is the primary counting path: a brew [`crate::brew::Tracker`]
    /// watched from its first grind to the terminal payload is a measurement
    /// — its instant is good to about a second, and it carries the volume and
    /// strength no counter delta can — so it is credited here and now, rather
    /// than waiting for a refresh to notice a number moved.
    ///
    /// What that costs is a bookkeeping obligation, and `History::unreconciled`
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
    pub(super) fn mature_unreconciled(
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

    /// Brews since the live baseline, from the machine total where it exists
    /// and from the per-product sum where it does not.
    pub(super) fn brews_since_baseline(&self, snapshot: &Snapshot) -> u32 {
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
    pub(super) fn push_event(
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
    pub(super) fn push_interrupted(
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
    pub(super) fn push_movement(&mut self, batch: &mut Batch, movement: Movement) {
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
    ///
    /// [`credit_instant`]: super::credit_instant
    pub(super) fn credit(&mut self, at: i64, brews: u32) {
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
}

#[cfg(test)]
mod tests {
    use crate::anchors::Precision;
    use crate::brew::Brew;
    use crate::clock::Uptime;
    use crate::event::{BrewEvent, BrewSource};
    use crate::history::testing::{
        Bridge, COFFEE, DOPPIO, ESPRESSO, HOTWATER, RISTRETTO, round_trip, utc_at,
    };
    use crate::history::{
        History, MAX_EVENTS_PER_PUBLISH, MAX_OBSERVATION_GAP_SECS, Now, TICKER_LEN, UNRECONCILED,
    };
    use crate::record::{
        Flags, ProductDelta, RecipeDetail, Record, RecordView, Ring, STRENGTH_UNKNOWN, Stamp,
    };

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
        assert_eq!(
            event.recipe,
            RecipeDetail::new(0x08, 115).with_second_byte(0)
        );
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
}
