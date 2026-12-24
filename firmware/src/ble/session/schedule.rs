//! [`Schedule`]: when each statistics refresh is next due, and the backoff for
//! one that failed.

use embassy_time::{Duration, Instant};

use crate::metrics::Trigger;

/// How often the lifetime (per-product) counters are re-read when nothing
/// happens at the machine. Each handshake occupies the link for ~10 s and the
/// counters only move when somebody brews — which the alert bitfield
/// announces within seconds (see [`EVENT_REFRESH_DELAY`]) — so the background
/// cadence only has to bound how stale a brew that produced no alert edge can
/// get. Both metrics are served from their last snapshot in between.
///
/// [`EVENT_REFRESH_DELAY`]: super::poll::EVENT_REFRESH_DELAY
const BACKGROUND_STATS_INTERVAL: Duration = Duration::from_secs(300);
/// First retry delay for a refresh that timed out or was discarded, doubled
/// per consecutive failure of the same query and capped at
/// [`BACKGROUND_STATS_INTERVAL`] (30/60/120/240/300 s — see
/// [`Schedule::retry`]).
///
/// Sized to cover the dongle's ~20 s cleanup of a session that died without
/// disconnecting: reboot the chip mid-session and the next session's first
/// refresh regularly times out against a dongle still tearing the old one
/// down. Without a retry that costs a whole background interval — five
/// minutes with no `jura_brews_total` at all — for a problem that clears
/// itself in twenty seconds.
const STATS_RETRY_INITIAL: Duration = Duration::from_secs(30);
/// Gap enforced between two refreshes that fall due together: lifetime runs
/// first and maintenance is pushed out by this much. Measured from the start
/// of the first handshake, which itself takes ~10 s, so the link gets a few
/// seconds of quiet in between — back-to-back queries are exactly what the
/// sticky-0x0E pipeline hazard feeds on (see 5e).
const STATS_STAGGER: Duration = Duration::from_secs(15);
/// Background lifetime refreshes after which the maintenance counters are
/// re-read even though no care event was seen (~20 min at
/// [`BACKGROUND_STATS_INTERVAL`]). Rinses and cleaning cycles normally
/// announce themselves in the alert bitfield; this is the safety net for the
/// ones that do not, and the reason maintenance needs no cadence of its own.
const MAINTENANCE_FALLBACK_EVERY: u32 = 4;

/// Pulls a scheduled refresh in to `at`, keeping the earliest deadline
/// (`None` = nothing scheduled yet).
///
/// This is the coalescing rule for the event triggers: a second brew while a
/// refresh is already pending must not push that refresh further out, or a
/// steady stream of products would starve the counters indefinitely.
pub(super) fn pull_in(slot: &mut Option<Instant>, at: Instant) {
    *slot = Some(slot.map_or(at, |current| current.min(at)));
}

/// When each of the session's cadences is next due, and what to blame it on.
///
/// Session-local by construction: a fresh link starts every deadline in the
/// past (so the session opens with one refresh of each) and every backoff at
/// [`STATS_RETRY_INITIAL`].
pub(super) struct Schedule {
    pub(super) next_status: Instant,
    /// The lifetime query is the primary refresh, so its deadline always
    /// exists; maintenance is only scheduled when something asks for it
    /// (`None` = nothing pending).
    pub(super) next_lifetime: Instant,
    pub(super) next_care: Option<Instant>,
    /// The service-interval percentages ride on the maintenance counters: one
    /// read after each successful maintenance refresh, never retried.
    pub(super) next_wear: Option<Instant>,
    pub(super) lifetime_trigger: Trigger,
    pub(super) care_trigger: Trigger,
    /// Background lifetime refreshes since the last maintenance one; see
    /// [`MAINTENANCE_FALLBACK_EVERY`].
    lifetime_since_care: u32,
    /// Consecutive failed refreshes per query, driving the retry backoff (see
    /// [`Schedule::retry`]).
    pub(super) lifetime_failures: u32,
    pub(super) care_failures: u32,
}

impl Schedule {
    pub(super) fn new() -> Self {
        Self {
            next_status: Instant::now(),
            next_lifetime: Instant::now(),
            next_care: Some(Instant::now()),
            next_wear: None,
            lifetime_trigger: Trigger::Initial,
            care_trigger: Trigger::Initial,
            lifetime_since_care: 0,
            lifetime_failures: 0,
            care_failures: 0,
        }
    }

    /// Takes the refresh that is about to run off the schedule and returns
    /// what triggered it (5c).
    pub(super) fn take(&mut self, lifetime: bool, now: Instant) -> Trigger {
        if let Some(at) = self.next_wear {
            self.next_wear = Some(at.max(now + STATS_STAGGER));
        }
        if lifetime {
            // Whatever maintenance was waiting for, it waits a
            // stagger longer — including a care event that landed
            // while this refresh was already due.
            if let Some(at) = self.next_care {
                self.next_care = Some(at.max(now + STATS_STAGGER));
            }
            let trigger = self.lifetime_trigger;
            self.next_lifetime = now + BACKGROUND_STATS_INTERVAL;
            self.lifetime_trigger = Trigger::Interval;
            // Only the background refreshes drive the fallback:
            // counting the event-triggered ones would re-read the
            // maintenance counters every four coffees.
            if trigger == Trigger::Interval {
                self.lifetime_since_care += 1;
            }
            if self.lifetime_since_care >= MAINTENANCE_FALLBACK_EVERY {
                pull_in(&mut self.next_care, now + STATS_STAGGER);
            }
            trigger
        } else {
            // Same stagger the other way round: an overdue
            // lifetime deadline (a brew during this handshake, or
            // one that simply came due meanwhile) must not fire
            // the moment the maintenance query returns.
            self.next_lifetime = self.next_lifetime.max(now + STATS_STAGGER);
            let trigger = self.care_trigger;
            self.next_care = None;
            self.care_trigger = Trigger::Interval;
            self.lifetime_since_care = 0;
            trigger
        }
    }

    /// Schedules the wear read that follows a maintenance refresh.
    pub(super) fn wear_after_care(&mut self) {
        self.next_wear = Some(Instant::now() + STATS_STAGGER);
    }

    /// Takes the wear read that is about to run off the schedule, keeping the
    /// other two queries a stagger away from it.
    pub(super) fn take_wear(&mut self, now: Instant) {
        self.next_wear = None;
        self.next_lifetime = self.next_lifetime.max(now + STATS_STAGGER);
        if let Some(at) = self.next_care {
            self.next_care = Some(at.max(now + STATS_STAGGER));
        }
    }

    /// Puts a refresh that failed back on the schedule, on an exponential
    /// backoff, and returns the delay it picked (for the log line).
    ///
    /// 5c reschedules before the handshake, so a refresh that times out (5e)
    /// or is discarded (5f) would otherwise sit at a full
    /// [`BACKGROUND_STATS_INTERVAL`] — five minutes without counters after a
    /// boot whose first refresh lost the race with the dongle's stale-session
    /// cleanup. So the failing query's own deadline is pulled back in to
    /// [`STATS_RETRY_INITIAL`] doubled per consecutive failure, capped at the
    /// background cadence (past which the retry would be the slower of the
    /// two). The counter is reset when that query next publishes.
    ///
    /// Only ever pulls in, never pushes out (see [`pull_in`]): an event edge
    /// that lands during the failed handshake keeps its earlier deadline. The
    /// other query is left alone, so 5c's stagger — which is enforced when a
    /// refresh runs, not when it is scheduled — still keeps the two apart.
    ///
    /// The retry inherits whatever trigger is pending rather than the failed
    /// attempt's, because `record_refresh` counts attempts as they start and
    /// the failed one was already counted under its own trigger.
    pub(super) fn retry(&mut self, lifetime: bool) -> Duration {
        let failures = if lifetime {
            &mut self.lifetime_failures
        } else {
            &mut self.care_failures
        };
        let delay = Duration::from_secs(
            STATS_RETRY_INITIAL
                .as_secs()
                .saturating_mul(1u64.checked_shl(*failures).unwrap_or(u64::MAX))
                .min(BACKGROUND_STATS_INTERVAL.as_secs()),
        );
        *failures = failures.saturating_add(1);

        let at = Instant::now() + delay;
        if lifetime {
            self.next_lifetime = self.next_lifetime.min(at);
        } else {
            pull_in(&mut self.next_care, at);
        }
        delay
    }
}
