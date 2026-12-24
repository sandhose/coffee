//! [`Summary`], the small view that crosses critical sections.

use super::History;
use super::now::Now;
use crate::clock::Uptime;
use crate::record::CARE_KINDS;
use crate::snapshot::Snapshot;
use crate::time::{self, SECS_PER_HOUR, civil_from_days, local_day_number, local_day_start};

/// The small, `Copy` view of the history, sized to be cloned out of a critical
/// section.
///
/// `firmware::exposition::render` is a plain `fn` called from the HTTP handler, so whatever
/// it reads has to come out from behind a `critical_section::Mutex`, which
/// rules out the 16.4 KiB [`Detail`].
///
/// [`Detail`]: super::Detail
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
    ///
    /// [`Detail::brews_live`]: super::Detail::brews_live
    pub brews_live: u32,
    /// Brews reconciled out of the counters since boot
    /// ([`Detail::brews_synthetic`]). The ratio against `brews_live` is how much
    /// of the history is a measurement rather than an inference.
    ///
    /// [`Detail::brews_synthetic`]: super::Detail::brews_synthetic
    pub brews_synthetic: u32,
    /// Millilitres across every brew that was measured
    /// ([`Detail::volume_ml_total`]) — a lower bound.
    ///
    /// [`Detail::volume_ml_total`]: super::Detail::volume_ml_total
    pub volume_ml_total: u32,
    /// Live-observed brews the machine's counters never accounted for
    /// ([`Detail::live_excess`]).
    ///
    /// [`Detail::live_excess`]: super::Detail::live_excess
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
    ///
    /// [`Detail::recent_hours`]: super::Detail::recent_hours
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

impl History {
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
    ///
    /// [`HourWindow::start_unix`]: super::HourWindow::start_unix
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
}

#[cfg(test)]
mod tests {
    use crate::history::testing::{Bridge, COFFEE, ESPRESSO, RISTRETTO, utc_at};
    use crate::time::{SECS_PER_DAY, SECS_PER_HOUR, is_local_midnight, local_day_number};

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
}
