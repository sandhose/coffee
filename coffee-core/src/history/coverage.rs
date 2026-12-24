//! Which hours were observed, and which bucket an instant belongs to.

use super::now::Now;
use super::{History, MAX_CLOCK_BACKSTEP_SECS, MAX_OBSERVATION_GAP_SECS, credit_instant};
use crate::time::{self, SECS_PER_HOUR};

impl History {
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
    pub(super) fn observation_gap(&self, now: Now) -> bool {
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
    pub(super) fn restored_coverage(&self, unix: i64) -> Option<i64> {
        let newest = self.newest_record_unix?;
        let step = unix.saturating_sub(newest);
        (-MAX_CLOCK_BACKSTEP_SECS..=MAX_OBSERVATION_GAP_SECS)
            .contains(&step)
            .then(|| newest - time::mod_floor(newest, SECS_PER_HOUR))
    }

    /// [`History::cover`] for the first reading of a boot, whose only witness
    /// for the time before it is flash.
    pub(super) fn cover_first(&mut self, now: Now) {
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
    pub(super) fn cover(&mut self, now: Now, widened: bool) {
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
    pub(super) fn bucket_instant(&self, unix: i64) -> i64 {
        match self.bucket.start_unix {
            Some(start) => credit_instant(unix).max(start),
            None => credit_instant(unix),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::history::testing::{Bridge, ESPRESSO, START_TOTAL, round_trip, utc_at};
    use crate::history::{History, MAX_CLOCK_BACKSTEP_SECS, MAX_OBSERVATION_GAP_SECS};
    use crate::record::{Baseline, Flags, ProductDelta, Ring, Stamp};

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
}
