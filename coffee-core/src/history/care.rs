//! Maintenance: dating counter steps at watched programme ends, and folding
//! them in.

use core::num::NonZeroU32;

use super::batch::Batch;
use super::live::Movement;
use super::now::{Now, stamp_at};
use super::{
    CARE_DONE_MAX_AGE_SECS, CARE_KIND_IS_EVENT, CLEANING_KIND, DESCALING_KIND, History,
    MAX_PLAUSIBLE_COUNTER_DELTA, WATCHED_CARE,
};
use crate::care;
use crate::clock::Uptime;
use crate::record::{RecipeDetail, care_code};
use crate::snapshot::{Accepted, Snapshot};

/// A care programme watched to its end, waiting for the counter read that
/// will report it. Whole seconds in both clocks, for [`Unreconciled`]'s reason.
///
/// [`Unreconciled`]: super::live::Unreconciled
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CareDone {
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

impl History {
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
    pub(super) fn fold_care(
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
}

#[cfg(test)]
mod tests {
    use crate::care;
    use crate::clock::Uptime;
    use crate::history::testing::{
        Bridge, COFFEE, ESPRESSO, START_TOTAL, care_events, care_lines, replay_care_baseline,
        replay_into, round_trip, utc_at,
    };
    use crate::history::{
        CARE_DONE_MAX_AGE_SECS, CARE_KIND_IS_EVENT, CLEANING_KIND, DESCALING_KIND, History,
        MAX_OBSERVATION_GAP_SECS, Now, WATCHED_CARE,
    };
    use crate::record::{
        Event, Flags, ProductDelta, Record, RecordView, Ring, Stamp, care_code, care_kind,
        is_care_code,
    };
    use crate::snapshot::{Accepted, Snapshot};
    use crate::time::{SECS_PER_DAY, SECS_PER_HOUR};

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
}
