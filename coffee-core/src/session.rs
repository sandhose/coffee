//! What a BLE session decides, without the link it decides it on.
//!
//! - [`RoundBackoff`]: how long to wait between two connection attempts;
//! - [`Heartbeat`]: when the write that keeps the link up is due;
//! - [`Schedule`]: when the status poll and each statistics refresh are due;
//! - [`AlertWatch`]: which alert masks to believe, and which bits rose;
//! - [`AnswerPoll`]: whether a completion marker belongs to the query just
//!   sent.
//!
//! The firmware's `ble` module makes every GATT call and every wait. It passes
//! `now` to each method, read at the point of the call: a handshake takes about
//! ten seconds, so an instant from before one is stale after it.

use jura_protocol::stats::Readiness;
use jura_protocol::status::{BREW_EVENT_BITS, CARE_EVENT_BITS};

use crate::clock::Uptime;
use crate::snapshot::Trigger;

/// Idle time before reconnecting after a session ended. BLE connection
/// establishment to the dongle fails transiently (HCI 0x3E) often enough that
/// reconnecting instantly would mostly produce failed attempts, and the dongle
/// wants a moment to notice it is alone again.
///
/// Also the first delay of the failure backoff: every round that produced no
/// counters doubles it, capped at [`ROUND_RETRY_MAX_MS`], and one that
/// publishes resets it.
///
/// A switched-off machine (the office one sleeps overnight) costs a 20 s scan
/// per round, and scans take coex airtime from Wi-Fi.
pub const ROUND_RETRY_INITIAL_MS: u64 = 10_000;
/// Cap on the backoff over consecutive failed rounds.
///
/// It bounds how long a machine that has just been switched on goes unnoticed.
/// At the cap, a machine that is off costs one 20 s scan every 50 s: scanning
/// 40% of the time, the receiver on about 3.4% of it at the firmware's scan
/// duty cycle.
pub const ROUND_RETRY_MAX_MS: u64 = 30_000;

/// The dongle drops an unattended connection ~20 s after it was established
/// and wants a heartbeat at least every ~10 s; stay well inside that.
pub const HEARTBEAT_INTERVAL_MS: u64 = 6_000;
/// How long after a heartbeat write that failed non-fatally before trying
/// again.
///
/// A failed write leaves the last heartbeat's instant untouched, so its
/// deadline stays in the past, and the session loop would spin on an error that
/// comes back instantly (an empty packet pool does). One second is short
/// against the dongle's ~10 s tolerance.
pub const HEARTBEAT_RETRY_MS: u64 = 1_000;

/// How often the machine status (the alert bitfield) is re-read inside a
/// session while nothing is being dispensed.
///
/// This is also the sample rate the live brew screen is built on: the brew
/// tracker runs off every read, and a slower poll would show a pour catching up
/// in jumps rather than sliding. 1 Hz is what the Jutta-Proto reference
/// implementation's heartbeat thread polls at, and ~12 min against this dongle
/// at 1 Hz produced no dropped or malformed read.
pub const STATUS_INTERVAL_MS: u64 = 1_000;
/// The same read, while the PROGRESS payload says a brew is running.
///
/// A pour is the only part of a session where the resolution of the sampling
/// matters: byte 5 counts dispensed volume in 5 ml quanta and the terminal
/// payload clears the recipe bytes in the same read that ends the brew, so at
/// 1 Hz the last quantum of a step can be live for less than one poll period
/// and never be seen (a 2 Espressi recorded 10 ml a cup against a 15 ml recipe
/// that way). Twice the rate halves that window and updates the brew screen
/// twice as often.
///
/// No more than 2 Hz: only 1 Hz has been validated against this dongle, the
/// BlueFrog is an old BLE module whose connection establishment already fails
/// transiently at a 15 ms interval, each poll is two GATT round trips (STATUS
/// then PROGRESS), and this radio is shared with Wi-Fi under coex. The missed
/// quantum itself is covered by [`crate::brew::Tracker`] trusting the recipe
/// target at a completed step.
pub const BREW_STATUS_INTERVAL_MS: u64 = 500;
/// How long after connecting before status reads are trusted enough to
/// publish: the dongle serves a stale alert snapshot for the first seconds of
/// a session (all-zeros at t+0 s with three alerts physically active, truth at
/// t+7 s on the EF562M, see docs/archive/RESEARCH.md).
pub const STATUS_TRUST_AFTER_MS: u64 = 10_000;

/// How long after a brew/care alert edge the matching refresh is run. The
/// machine shows "enjoy your product" (and the ready screen returns) a moment
/// before it commits the counter, so querying immediately would read the
/// pre-brew value, and then keep it until the next background refresh.
pub const EVENT_REFRESH_DELAY_MS: u64 = 10_000;
/// How often the lifetime (per-product) counters are re-read when nothing
/// happens at the machine. Each handshake occupies the link for ~10 s and the
/// counters only move when somebody brews, which the alert bitfield announces
/// within seconds (see [`EVENT_REFRESH_DELAY_MS`]), so the background cadence
/// only has to bound how stale a brew that produced no alert edge can get.
pub const BACKGROUND_STATS_INTERVAL_MS: u64 = 300_000;
/// First retry delay for a refresh that timed out or was discarded, doubled
/// per consecutive failure of the same query and capped at
/// [`BACKGROUND_STATS_INTERVAL_MS`] (30/60/120/240/300 s, see
/// [`Schedule::failed`]).
///
/// Sized to cover the dongle's ~20 s cleanup of a session that died without
/// disconnecting: reboot the chip mid-session and the next session's first
/// refresh regularly times out against a dongle still tearing the old one
/// down.
pub const STATS_RETRY_INITIAL_MS: u64 = 30_000;
/// Gap enforced between two queries that fall due together. Measured from the
/// start of the first handshake, which itself takes ~10 s, so the link gets a
/// few seconds of quiet in between: back-to-back queries are what makes a
/// completion marker ambiguous (see [`AnswerPoll`]).
pub const STATS_STAGGER_MS: u64 = 15_000;
/// Background lifetime refreshes after which the maintenance counters are
/// re-read even though no care event was seen (~20 min at
/// [`BACKGROUND_STATS_INTERVAL_MS`]). Rinses and cleaning cycles normally
/// announce themselves in the alert bitfield; this is the safety net for the
/// ones that do not, and the reason maintenance needs no cadence of its own.
pub const MAINTENANCE_FALLBACK_EVERY: u32 = 4;

/// Read-backs during which a marker for this query's mode may still belong to
/// the previous query of the same mode (see [`AnswerPoll`]).
pub const ANSWER_ACK_ATTEMPTS: usize = 6;
/// Read-backs one query may cost in all: the ones of [`ANSWER_ACK_ATTEMPTS`],
/// then those spent waiting for this command's own marker.
pub const ANSWER_ATTEMPTS: usize = ANSWER_ACK_ATTEMPTS + 20;

const fn after(at: Uptime, ms: u64) -> Uptime {
    Uptime::from_millis(at.as_millis().saturating_add(ms))
}

/// The delay between two rounds of scan, connect and session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoundBackoff {
    delay_ms: u64,
}

impl RoundBackoff {
    /// No failure yet.
    pub const fn new() -> Self {
        Self {
            delay_ms: ROUND_RETRY_INITIAL_MS,
        }
    }

    /// The delay, in milliseconds, before the round after the one that just
    /// ended. `published` says whether that one published any counters.
    pub fn after_round(&mut self, published: bool) -> u64 {
        if published {
            self.delay_ms = ROUND_RETRY_INITIAL_MS;
            return self.delay_ms;
        }
        let delay = self.delay_ms;
        self.delay_ms = delay.saturating_mul(2).min(ROUND_RETRY_MAX_MS);
        delay
    }
}

impl Default for RoundBackoff {
    fn default() -> Self {
        Self::new()
    }
}

/// When the next heartbeat write is due.
///
/// Only a heartbeat write resets it, so the dongle sees one every
/// [`HEARTBEAT_INTERVAL_MS`] no matter what else the session was busy with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heartbeat {
    last: Uptime,
    /// Set by a write that failed non-fatally; see [`HEARTBEAT_RETRY_MS`].
    retry: Option<Uptime>,
}

impl Heartbeat {
    /// Counts from `last`, the session's first write.
    pub const fn new(last: Uptime) -> Self {
        Self { last, retry: None }
    }

    /// When the next write is allowed to happen.
    pub fn due_at(&self) -> Uptime {
        let due = after(self.last, HEARTBEAT_INTERVAL_MS);
        self.retry.map_or(due, |at| due.max(at))
    }

    /// A write went out.
    pub fn sent(&mut self, now: Uptime) {
        *self = Self::new(now);
    }

    /// A write failed and the session goes on.
    pub fn failed(&mut self, now: Uptime) {
        self.retry = Some(after(now, HEARTBEAT_RETRY_MS));
    }
}

/// The two counter queries. Both retry on a backoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Counters {
    /// The lifetime per-product counters.
    Lifetime,
    /// The maintenance counters.
    Maintenance,
}

/// What [`Schedule::take_due`] says to read now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Due {
    /// Refresh these counters, on account of the trigger.
    Counters(Counters, Trigger),
    /// Read the service-interval percentages. They ride on the maintenance
    /// counters: one read after each successful maintenance refresh, never
    /// retried. The machine may refuse them while a care programme runs.
    Wear,
}

/// When each of the session's reads is next due, and what to blame it on.
///
/// - status every [`STATUS_INTERVAL_MS`], or [`BREW_STATUS_INTERVAL_MS`] while
///   a brew is running;
/// - the lifetime counters right away, then every
///   [`BACKGROUND_STATS_INTERVAL_MS`], pulled in to [`EVENT_REFRESH_DELAY_MS`]
///   by a brew event, which is what keeps `jura_brews_total` fresh;
/// - the maintenance counters once at session start, then only on a care event
///   or every [`MAINTENANCE_FALLBACK_EVERY`] background lifetime refreshes.
///   They move a handful of times a week;
/// - the service-interval percentages after each maintenance refresh that
///   published.
///
/// An event or a retry only ever pulls a deadline in: a second brew while a
/// refresh is already pending must not push that refresh further out, or a
/// steady stream of products would starve the counters indefinitely.
///
/// Session-local by construction: a fresh link starts with one refresh of each
/// counter query due and every backoff at [`STATS_RETRY_INITIAL_MS`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedule {
    next_status: Uptime,
    status_interval_ms: u64,
    /// The lifetime query is the primary refresh, so its deadline always
    /// exists; the other two are only scheduled when something asks for them.
    next_lifetime: Uptime,
    next_care: Option<Uptime>,
    next_wear: Option<Uptime>,
    lifetime_trigger: Trigger,
    care_trigger: Trigger,
    /// Background lifetime refreshes since the last maintenance one; see
    /// [`MAINTENANCE_FALLBACK_EVERY`].
    lifetime_since_care: u32,
    /// Consecutive failed refreshes per query, driving [`Schedule::failed`].
    lifetime_failures: u32,
    care_failures: u32,
}

impl Schedule {
    /// A session that opened at `now`, with everything but the wear read due.
    ///
    /// The status cadence starts slow: nothing was observed yet, which is not a
    /// pour.
    pub const fn new(now: Uptime) -> Self {
        Self {
            next_status: now,
            status_interval_ms: STATUS_INTERVAL_MS,
            next_lifetime: now,
            next_care: Some(now),
            next_wear: None,
            lifetime_trigger: Trigger::Initial,
            care_trigger: Trigger::Initial,
            lifetime_since_care: 0,
            lifetime_failures: 0,
            care_failures: 0,
        }
    }

    /// The nearest deadline. In the past when a handshake overran one.
    pub fn wake_at(&self) -> Uptime {
        [self.next_care, self.next_wear]
            .into_iter()
            .flatten()
            .fold(self.next_status.min(self.next_lifetime), Uptime::min)
    }

    /// Whether to read the status now. A `true` puts the next poll one interval
    /// out, so a read that then fails cannot come straight back.
    pub fn take_status(&mut self, now: Uptime) -> bool {
        if now < self.next_status {
            return false;
        }
        self.next_status = after(now, self.status_interval_ms);
        true
    }

    /// Sets the status cadence and the next poll's deadline, after a poll that
    /// ended at `now`.
    ///
    /// `brewing` is the payload's own word ([`BrewProgress::active`]) rather
    /// than the tracker's published state. The tracker also reports a brew it
    /// started from the alert bits alone, whose start is confirmed by counting
    /// polls ([`START_CONFIRM_POLLS`]), and the demo's scripted one, which has
    /// its own 1 Hz feeder. Neither wants its clock rescaled.
    ///
    /// Dated from after the reads rather than from the deadline they were due
    /// at, so a fast cadence can never compound their latency into a poll that
    /// is always overdue: what this promises is that much quiet between polls,
    /// not that many polls a second.
    ///
    /// [`BrewProgress::active`]: jura_protocol::progress::BrewProgress::active
    /// [`START_CONFIRM_POLLS`]: crate::brew::START_CONFIRM_POLLS
    pub fn pace_status(&mut self, brewing: bool, now: Uptime) {
        self.status_interval_ms = if brewing {
            BREW_STATUS_INTERVAL_MS
        } else {
            STATUS_INTERVAL_MS
        };
        self.next_status = after(now, self.status_interval_ms);
    }

    /// The machine finished dispensing: brings the lifetime refresh forward to
    /// [`EVENT_REFRESH_DELAY_MS`] from now, unless it is due sooner.
    pub fn brew_event(&mut self, now: Uptime) {
        let at = after(now, EVENT_REFRESH_DELAY_MS);
        if at < self.next_lifetime {
            self.next_lifetime = at;
            self.lifetime_trigger = Trigger::Event;
        }
    }

    /// A care routine ran: the same for the maintenance refresh.
    pub fn care_event(&mut self, now: Uptime) {
        let at = after(now, EVENT_REFRESH_DELAY_MS);
        if self.next_care.is_none_or(|current| at < current) {
            self.next_care = Some(at);
            self.care_trigger = Trigger::Event;
        }
    }

    /// Takes the read to run now off the schedule, if one is due.
    ///
    /// One per call: lifetime before maintenance before wear. The others are
    /// pushed at least [`STATS_STAGGER_MS`] away from it. A counter query's own
    /// next deadline is set here, before its handshake, so it only comes back
    /// early through [`Schedule::failed`] or an event.
    pub fn take_due(&mut self, now: Uptime) -> Option<Due> {
        let due = |at: Option<Uptime>| at.is_some_and(|at| now >= at);
        if now >= self.next_lifetime {
            Some(self.take_lifetime(now))
        } else if due(self.next_care) {
            Some(self.take_care(now))
        } else if due(self.next_wear) {
            self.next_wear = None;
            self.push_out_lifetime(now);
            Self::push_out(&mut self.next_care, now);
            Some(Due::Wear)
        } else {
            None
        }
    }

    fn take_lifetime(&mut self, now: Uptime) -> Due {
        Self::push_out(&mut self.next_wear, now);
        Self::push_out(&mut self.next_care, now);
        self.next_lifetime = after(now, BACKGROUND_STATS_INTERVAL_MS);
        let trigger = core::mem::replace(&mut self.lifetime_trigger, Trigger::Interval);
        // Counting the event-triggered refreshes too would re-read the
        // maintenance counters every four coffees.
        if trigger == Trigger::Interval {
            self.lifetime_since_care += 1;
        }
        if self.lifetime_since_care >= MAINTENANCE_FALLBACK_EVERY {
            Self::pull_in(&mut self.next_care, after(now, STATS_STAGGER_MS));
        }
        Due::Counters(Counters::Lifetime, trigger)
    }

    fn take_care(&mut self, now: Uptime) -> Due {
        Self::push_out(&mut self.next_wear, now);
        self.push_out_lifetime(now);
        self.next_care = None;
        self.lifetime_since_care = 0;
        let trigger = core::mem::replace(&mut self.care_trigger, Trigger::Interval);
        Due::Counters(Counters::Maintenance, trigger)
    }

    /// A refresh published at `now`. The next failure of that query starts over
    /// at [`STATS_RETRY_INITIAL_MS`], and a maintenance refresh is followed by
    /// a wear read.
    pub fn succeeded(&mut self, counters: Counters, now: Uptime) {
        match counters {
            Counters::Lifetime => self.lifetime_failures = 0,
            Counters::Maintenance => {
                self.care_failures = 0;
                self.next_wear = Some(after(now, STATS_STAGGER_MS));
            }
        }
    }

    /// Puts a refresh that failed at `now` back on the schedule, on an
    /// exponential backoff, and returns the delay in milliseconds.
    ///
    /// The cap is the background cadence, past which the retry would be the
    /// slower of the two. An event that landed during the failed handshake
    /// keeps its earlier deadline. The other query is left alone: the stagger
    /// is enforced when a refresh runs, not when it is scheduled.
    ///
    /// The retry inherits whatever trigger is pending rather than the failed
    /// attempt's: refreshes are counted as they start, so that one was already
    /// counted under its own trigger.
    pub fn failed(&mut self, counters: Counters, now: Uptime) -> u64 {
        let failures = match counters {
            Counters::Lifetime => &mut self.lifetime_failures,
            Counters::Maintenance => &mut self.care_failures,
        };
        let delay = STATS_RETRY_INITIAL_MS
            .saturating_mul(1u64.checked_shl(*failures).unwrap_or(u64::MAX))
            .min(BACKGROUND_STATS_INTERVAL_MS);
        *failures = failures.saturating_add(1);

        let at = after(now, delay);
        match counters {
            Counters::Lifetime => self.next_lifetime = self.next_lifetime.min(at),
            Counters::Maintenance => Self::pull_in(&mut self.next_care, at),
        }
        delay
    }

    /// Keeps the earlier of a pending deadline and `at`.
    fn pull_in(slot: &mut Option<Uptime>, at: Uptime) {
        *slot = Some(slot.map_or(at, |current| current.min(at)));
    }

    /// Keeps a pending read a stagger away from the one starting at `now`.
    fn push_out(slot: &mut Option<Uptime>, now: Uptime) {
        *slot = slot.map(|at| at.max(after(now, STATS_STAGGER_MS)));
    }

    /// [`Schedule::push_out`] for the lifetime deadline, which always exists.
    fn push_out_lifetime(&mut self, now: Uptime) {
        self.next_lifetime = self.next_lifetime.max(after(now, STATS_STAGGER_MS));
    }
}

/// An alert mask read after the trust window, and what rose in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trusted {
    /// The bits set now that the last trusted mask had clear.
    pub rising: u64,
}

impl Trusted {
    /// The risen bits that ask for [`Schedule::brew_event`].
    pub const fn brew(self) -> u64 {
        self.rising & BREW_EVENT_BITS
    }

    /// The risen bits that ask for [`Schedule::care_event`].
    pub const fn care(self) -> u64 {
        self.rising & CARE_EVENT_BITS
    }
}

/// Which alert masks of a session to believe.
///
/// Edges are computed against the last trusted mask, never against the opening
/// snapshot the dongle serves stale: the real alerts appear in it all at once,
/// and half of them would look like brew events. The first trusted read
/// therefore only sets the baseline. No refresh is lost, the session opens with
/// one anyway.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlertWatch {
    opened: Uptime,
    last: Option<u64>,
}

impl AlertWatch {
    /// A session that opened at `now`.
    pub const fn new(now: Uptime) -> Self {
        Self {
            opened: now,
            last: None,
        }
    }

    /// Milliseconds since the session opened.
    pub const fn age_ms(&self, now: Uptime) -> u64 {
        now.as_millis().saturating_sub(self.opened.as_millis())
    }

    /// Feeds one mask. `None` while the dongle's answers are still settling
    /// ([`STATUS_TRUST_AFTER_MS`]): the mask must not be published then.
    pub fn observe(&mut self, mask: u64, now: Uptime) -> Option<Trusted> {
        if self.age_ms(now) < STATUS_TRUST_AFTER_MS {
            return None;
        }
        let rising = self.last.map_or(0, |last| mask & !last);
        self.last = Some(mask);
        Some(Trusted { rising })
    }
}

/// What one read-back of the command characteristic means for the query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerStep {
    /// Nothing new: read back again.
    Wait,
    /// The dongle has taken this query up; its answer is still to come.
    TakenUp,
    /// The poll is over. The answer is there to read if the read-back was
    /// [`Readiness::Complete`].
    Answered,
}

/// The two-phase readiness poll that follows a statistics query.
///
/// The read-back carries a marker and the mode of the query it belongs to, and
/// keeps both until the dongle picks the next command up. A marker with the
/// right mode can therefore still be the previous query's. For the first
/// [`ANSWER_ACK_ATTEMPTS`] reads one only counts once a read-back without it
/// has been seen; after that it is accepted. Missing the transition is
/// possible: the dongle may finish before the first read, as it regularly does
/// for the maintenance query. That is why the caller still checks the shape of
/// the data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AnswerPoll {
    acked: bool,
}

impl AnswerPoll {
    /// Whether the dongle was seen working on this query.
    pub const fn acked(&self) -> bool {
        self.acked
    }

    /// Feeds one read-back. `attempt` counts from zero and includes the reads
    /// that failed, which are not fed: they are evidence of nothing.
    pub fn observe(&mut self, attempt: usize, readiness: Readiness) -> AnswerStep {
        if readiness == Readiness::Pending {
            if core::mem::replace(&mut self.acked, true) {
                AnswerStep::Wait
            } else {
                AnswerStep::TakenUp
            }
        } else if self.acked || attempt >= ANSWER_ACK_ATTEMPTS {
            AnswerStep::Answered
        } else {
            AnswerStep::Wait
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brew::{Brew, Tracker};
    use jura_protocol::progress::BrewProgress;

    const COFFEE_READY: u64 = 1 << 13;
    const ENJOY_PRODUCT: u64 = 1 << 31;
    const COFFEE_RINSING: u64 = 1 << 18;
    const FILL_WATER: u64 = 1 << 1;

    const LIFETIME: Counters = Counters::Lifetime;
    const MAINTENANCE: Counters = Counters::Maintenance;

    fn at(secs: u64) -> Uptime {
        Uptime::from_secs(secs)
    }

    fn ms(millis: u64) -> Uptime {
        Uptime::from_millis(millis)
    }

    /// The read `take_due` hands out, with nothing due a moment before `now`.
    fn take_exactly_at(sched: &mut Schedule, now: Uptime) -> Due {
        let before = ms(now.as_millis() - 1);
        assert_eq!(sched.take_due(before), None, "due before {now:?}");
        sched.take_due(now).expect("due")
    }

    /// A schedule past its two opening refreshes, both published, and the wear
    /// read they bring: lifetime at 1000 s, maintenance at 1015 s, wear at
    /// 1040 s. Nothing but status is due before the next lifetime at 1300 s.
    fn settled() -> Schedule {
        let mut sched = Schedule::new(at(1000));
        assert_eq!(
            sched.take_due(at(1000)),
            Some(Due::Counters(LIFETIME, Trigger::Initial))
        );
        sched.succeeded(LIFETIME, at(1010));
        assert_eq!(
            take_exactly_at(&mut sched, at(1015)),
            Due::Counters(MAINTENANCE, Trigger::Initial)
        );
        sched.succeeded(MAINTENANCE, at(1025));
        assert_eq!(take_exactly_at(&mut sched, at(1040)), Due::Wear);
        sched
    }

    #[test]
    fn failed_rounds_wait_10_20_then_30_seconds() {
        let mut backoff = RoundBackoff::new();
        let delays: Vec<_> = (0..5).map(|_| backoff.after_round(false)).collect();
        assert_eq!(delays, [10_000, 20_000, 30_000, 30_000, 30_000]);
    }

    #[test]
    fn a_round_that_published_resets_the_backoff() {
        let mut backoff = RoundBackoff::new();
        for _ in 0..4 {
            backoff.after_round(false);
        }
        assert_eq!(backoff.after_round(true), 10_000);
        assert_eq!(backoff.after_round(true), 10_000);
        assert_eq!(backoff.after_round(false), 10_000);
        assert_eq!(backoff.after_round(false), 20_000);
    }

    #[test]
    fn heartbeats_are_six_seconds_apart() {
        let mut heartbeat = Heartbeat::new(at(100));
        assert_eq!(heartbeat.due_at(), at(106));
        heartbeat.sent(ms(108_250));
        assert_eq!(heartbeat.due_at(), ms(114_250));
    }

    #[test]
    fn a_failed_heartbeat_is_retried_after_a_second() {
        let mut heartbeat = Heartbeat::new(at(100));
        heartbeat.failed(at(106));
        assert_eq!(heartbeat.due_at(), at(107));
        heartbeat.failed(at(107));
        assert_eq!(heartbeat.due_at(), at(108));
        heartbeat.sent(at(108));
        assert_eq!(heartbeat.due_at(), at(114));
    }

    /// The retry delay cannot make a heartbeat due earlier than its interval.
    #[test]
    fn a_retry_never_pulls_a_heartbeat_in() {
        let mut heartbeat = Heartbeat::new(at(100));
        heartbeat.failed(at(101));
        assert_eq!(heartbeat.due_at(), at(106));
    }

    #[test]
    fn a_session_opens_with_one_refresh_of_each_counter_query() {
        let sched = Schedule::new(at(1000));
        assert_eq!(sched.wake_at(), at(1000));
        let sched = settled();
        assert_eq!(sched.next_lifetime, at(1300));
        assert_eq!(sched.next_care, None);
        assert_eq!(sched.next_wear, None);
    }

    #[test]
    fn the_wake_is_the_nearest_deadline() {
        let mut sched = settled();
        assert!(sched.take_status(at(1041)));
        assert_eq!(sched.wake_at(), at(1042));
        sched.pace_status(false, at(2000));
        assert_eq!(sched.wake_at(), at(1300), "lifetime");
        sched.care_event(at(1100));
        assert_eq!(sched.wake_at(), at(1110), "maintenance");
        sched.succeeded(MAINTENANCE, at(1050));
        assert_eq!(sched.wake_at(), at(1065), "wear");
    }

    #[test]
    fn status_is_polled_every_second() {
        let mut sched = Schedule::new(at(1000));
        assert!(sched.take_status(at(1000)));
        assert!(!sched.take_status(ms(1_000_999)));
        assert!(sched.take_status(ms(1_001_000)));
    }

    /// The interval counts from the end of the reads.
    #[test]
    fn a_running_brew_is_polled_twice_a_second() {
        let mut sched = Schedule::new(at(1000));
        assert!(sched.take_status(at(1000)));
        sched.pace_status(true, ms(1_000_120));
        assert!(!sched.take_status(ms(1_000_619)));
        assert!(sched.take_status(ms(1_000_620)));
        // A poll that failed before it could pace the next one keeps the rate.
        assert!(sched.take_status(ms(1_001_120)));
        sched.pace_status(false, ms(1_001_200));
        assert!(!sched.take_status(ms(1_002_199)));
        assert!(sched.take_status(ms(1_002_200)));
    }

    #[test]
    fn a_brew_event_brings_the_lifetime_refresh_forward() {
        let mut sched = settled();
        sched.brew_event(at(1100));
        assert_eq!(
            take_exactly_at(&mut sched, at(1110)),
            Due::Counters(LIFETIME, Trigger::Event)
        );
        assert_eq!(
            take_exactly_at(&mut sched, at(1410)),
            Due::Counters(LIFETIME, Trigger::Interval)
        );
    }

    #[test]
    fn a_care_event_brings_the_maintenance_refresh_forward() {
        let mut sched = settled();
        sched.care_event(at(1100));
        assert_eq!(
            take_exactly_at(&mut sched, at(1110)),
            Due::Counters(MAINTENANCE, Trigger::Event)
        );
        assert_eq!(sched.next_care, None);
        assert_eq!(sched.care_trigger, Trigger::Interval);
    }

    #[test]
    fn an_event_never_delays_an_earlier_deadline() {
        let mut sched = settled();
        for secs in [1100, 1104, 1108] {
            sched.brew_event(at(secs));
            sched.care_event(at(secs));
        }
        assert_eq!(sched.next_lifetime, at(1110));
        assert_eq!(sched.next_care, Some(at(1110)));
    }

    /// A background refresh that was about to run anyway keeps its trigger, and
    /// so does one due at the same instant as the event's.
    #[test]
    fn an_event_right_before_a_deadline_changes_nothing() {
        for secs in [1290, 1295] {
            let mut sched = settled();
            sched.brew_event(at(secs));
            assert_eq!(
                take_exactly_at(&mut sched, at(1300)),
                Due::Counters(LIFETIME, Trigger::Interval)
            );
        }
        let mut sched = Schedule::new(at(1000));
        sched.care_event(at(1000));
        assert_eq!(sched.next_care, Some(at(1000)));
        assert_eq!(sched.care_trigger, Trigger::Initial);
    }

    #[test]
    fn lifetime_runs_first_and_maintenance_a_stagger_later() {
        let mut sched = settled();
        sched.brew_event(at(1100));
        sched.care_event(at(1100));
        assert_eq!(
            sched.take_due(at(1112)),
            Some(Due::Counters(LIFETIME, Trigger::Event))
        );
        assert_eq!(
            take_exactly_at(&mut sched, at(1127)),
            Due::Counters(MAINTENANCE, Trigger::Event)
        );
    }

    /// The other way round: a brew during a maintenance handshake.
    #[test]
    fn a_maintenance_refresh_keeps_lifetime_a_stagger_away() {
        let mut sched = settled();
        sched.care_event(at(1100));
        sched.brew_event(at(1101));
        assert_eq!(
            sched.take_due(at(1110)),
            Some(Due::Counters(MAINTENANCE, Trigger::Event))
        );
        assert_eq!(
            take_exactly_at(&mut sched, at(1125)),
            Due::Counters(LIFETIME, Trigger::Event)
        );
    }

    #[test]
    fn every_fourth_background_refresh_brings_a_maintenance_one() {
        let mut sched = settled();
        for secs in [1300, 1600, 1900] {
            assert_eq!(
                take_exactly_at(&mut sched, at(secs)),
                Due::Counters(LIFETIME, Trigger::Interval)
            );
            assert_eq!(sched.next_care, None);
        }
        assert_eq!(
            take_exactly_at(&mut sched, at(2200)),
            Due::Counters(LIFETIME, Trigger::Interval)
        );
        assert_eq!(
            take_exactly_at(&mut sched, at(2215)),
            Due::Counters(MAINTENANCE, Trigger::Interval)
        );
        assert_eq!(sched.lifetime_since_care, 0);
    }

    #[test]
    fn event_refreshes_do_not_count_towards_the_maintenance_fallback() {
        let mut sched = settled();
        for coffee in 0..10 {
            let now = 1100 + coffee * 60;
            sched.brew_event(at(now));
            assert_eq!(
                sched.take_due(at(now + 10)),
                Some(Due::Counters(LIFETIME, Trigger::Event))
            );
        }
        assert_eq!(sched.next_care, None);
    }

    #[test]
    fn a_failed_refresh_backs_off_to_the_background_cadence() {
        for counters in [LIFETIME, MAINTENANCE] {
            let mut sched = settled();
            let delays: Vec<_> = (0..6).map(|_| sched.failed(counters, at(1050))).collect();
            assert_eq!(
                delays,
                [30_000, 60_000, 120_000, 240_000, 300_000, 300_000],
                "{counters:?}"
            );
            // Far past the width of the shift.
            for _ in 0..100 {
                assert_eq!(sched.failed(counters, at(1050)), 300_000);
            }
        }
    }

    #[test]
    fn a_failed_refresh_is_retried_under_the_pending_trigger() {
        let mut sched = Schedule::new(at(1000));
        sched.take_due(at(1000));
        assert_eq!(sched.failed(LIFETIME, at(1020)), 30_000);
        assert_eq!(
            sched.take_due(at(1020)),
            Some(Due::Counters(MAINTENANCE, Trigger::Initial))
        );
        assert_eq!(sched.failed(MAINTENANCE, at(1030)), 30_000);
        assert_eq!(
            take_exactly_at(&mut sched, at(1050)),
            Due::Counters(LIFETIME, Trigger::Interval)
        );
        // Pushed out by the lifetime retry, which ran at 1050 s.
        assert_eq!(
            take_exactly_at(&mut sched, at(1065)),
            Due::Counters(MAINTENANCE, Trigger::Interval)
        );
    }

    /// An event during the failed handshake keeps its earlier deadline and its
    /// trigger.
    #[test]
    fn a_retry_never_delays_an_event() {
        let mut sched = settled();
        sched.brew_event(at(1100));
        sched.care_event(at(1100));
        sched.failed(LIFETIME, at(1105));
        sched.failed(MAINTENANCE, at(1105));
        assert_eq!(sched.next_lifetime, at(1110));
        assert_eq!(sched.lifetime_trigger, Trigger::Event);
        assert_eq!(sched.next_care, Some(at(1110)));
        assert_eq!(sched.care_trigger, Trigger::Event);
    }

    #[test]
    fn a_published_refresh_resets_only_its_own_backoff() {
        let mut sched = settled();
        for _ in 0..3 {
            sched.failed(LIFETIME, at(1050));
            sched.failed(MAINTENANCE, at(1050));
        }
        sched.succeeded(LIFETIME, at(1060));
        assert_eq!(sched.failed(LIFETIME, at(1070)), 30_000);
        assert_eq!(sched.failed(MAINTENANCE, at(1070)), 240_000);
        sched.succeeded(MAINTENANCE, at(1080));
        assert_eq!(sched.failed(MAINTENANCE, at(1090)), 30_000);
        assert_eq!(sched.failed(LIFETIME, at(1090)), 60_000);
    }

    #[test]
    fn each_published_maintenance_refresh_brings_one_wear_read() {
        let mut sched = settled();
        // Dated from the end of the maintenance handshake.
        sched.care_event(at(1100));
        sched.take_due(at(1110));
        sched.succeeded(MAINTENANCE, at(1121));
        assert_eq!(take_exactly_at(&mut sched, at(1136)), Due::Wear);
        assert_eq!(sched.next_wear, None);

        sched.care_event(at(1200));
        sched.take_due(at(1210));
        sched.failed(MAINTENANCE, at(1221));
        assert_eq!(sched.next_wear, None, "nothing was read");
    }

    #[test]
    fn the_wear_read_waits_for_both_counter_queries() {
        let mut sched = settled();
        sched.succeeded(MAINTENANCE, at(1100));
        sched.brew_event(at(1104));
        sched.care_event(at(1104));
        assert_eq!(
            sched.take_due(at(1116)),
            Some(Due::Counters(LIFETIME, Trigger::Event))
        );
        // Both were pushed to the same instant; maintenance goes first and
        // pushes the wear read once more.
        assert_eq!(
            take_exactly_at(&mut sched, at(1131)),
            Due::Counters(MAINTENANCE, Trigger::Event)
        );
        assert_eq!(take_exactly_at(&mut sched, at(1146)), Due::Wear);
    }

    #[test]
    fn the_wear_read_keeps_the_counter_queries_a_stagger_away() {
        let mut sched = settled();
        sched.succeeded(MAINTENANCE, at(1100));
        sched.brew_event(at(1106));
        sched.care_event(at(1106));
        assert_eq!(sched.take_due(at(1115)), Some(Due::Wear));
        assert_eq!(sched.next_lifetime, at(1130));
        assert_eq!(sched.next_care, Some(at(1130)));
        // What is already further out stays there.
        let mut sched = settled();
        sched.succeeded(MAINTENANCE, at(1100));
        sched.take_due(at(1115));
        assert_eq!(sched.next_lifetime, at(1300));
        assert_eq!(sched.next_care, None);
    }

    #[test]
    fn masks_are_trusted_ten_seconds_into_the_session() {
        let mut watch = AlertWatch::new(at(1000));
        assert_eq!(watch.observe(FILL_WATER, at(1000)), None);
        assert_eq!(watch.observe(FILL_WATER, ms(1_009_999)), None);
        assert_eq!(watch.age_ms(ms(1_009_999)), 9_999);
        assert!(watch.observe(FILL_WATER, ms(1_010_000)).is_some());
    }

    /// Neither the stale zeros of the opening reads nor the first trusted mask
    /// is an edge.
    #[test]
    fn the_first_trusted_mask_is_only_a_baseline() {
        let mut watch = AlertWatch::new(at(1000));
        assert_eq!(watch.observe(0, at(1001)), None);
        let up = COFFEE_READY | COFFEE_RINSING;
        assert_eq!(watch.observe(up, at(1010)), Some(Trusted { rising: 0 }));
        assert_eq!(watch.observe(up, at(1011)), Some(Trusted { rising: 0 }));
    }

    #[test]
    fn only_rising_event_bits_ask_for_a_refresh() {
        let mut watch = AlertWatch::new(at(1000));
        let mut next = {
            let mut secs = 1010;
            move |mask| {
                secs += 1;
                watch.observe(mask, at(secs)).expect("trusted")
            }
        };
        next(COFFEE_READY);
        assert_eq!(next(0).rising, 0, "a falling edge");
        let risen = next(ENJOY_PRODUCT | FILL_WATER);
        assert_eq!(risen.rising, ENJOY_PRODUCT | FILL_WATER);
        assert_eq!((risen.brew(), risen.care()), (ENJOY_PRODUCT, 0));
        let risen = next(ENJOY_PRODUCT | COFFEE_RINSING);
        assert_eq!((risen.brew(), risen.care()), (0, COFFEE_RINSING));
        let risen = next(COFFEE_READY | FILL_WATER);
        assert_eq!((risen.brew(), risen.care()), (COFFEE_READY, 0));
    }

    /// A session opened mid-pour: the mask is not believed, the running brew is,
    /// and it is polled at 2 Hz while the window is still open.
    #[test]
    fn a_brew_seen_in_the_trust_window_is_tracked_and_polled_fast() {
        let mut idle = [0u8; 20];
        idle[0] = 0x2a;
        idle[15] = 0x01;
        let mut pouring = [0u8; 20];
        pouring[..7].copy_from_slice(&[0x2a, 0x3c, 0x03, 0x08, 0x00, 0x05, 0x17]);
        pouring[16] = 30;

        let mut watch = AlertWatch::new(at(1000));
        let mut sched = Schedule::new(at(1000));
        let mut tracker = Tracker::new();
        let mut poll = |now, bytes: &[u8]| {
            assert!(sched.take_status(now));
            assert_eq!(watch.observe(COFFEE_READY, now), None);
            let progress = BrewProgress::parse(bytes).expect("a payload");
            let brew = tracker.observe_settling(&progress, now);
            sched.pace_status(progress.active(), now);
            (brew, sched.next_status)
        };

        assert_eq!(poll(at(1000), &idle), (None, at(1001)));
        let (brew, next) = poll(at(1001), &pouring);
        assert!(matches!(brew, Some(brew) if brew.active()));
        assert_eq!(next, ms(1_001_500));
        let (brew, next) = poll(next, &idle);
        assert!(brew.is_some_and(|brew| !matches!(brew, Brew::Done { .. })));
        assert_eq!(next, ms(1_002_500));
    }

    #[test]
    fn an_early_marker_counts_only_once_the_query_was_taken_up() {
        for marker in [Readiness::Complete, Readiness::Busy] {
            let mut poll = AnswerPoll::default();
            assert_eq!(poll.observe(0, marker), AnswerStep::Wait);
            assert_eq!(poll.observe(1, Readiness::Pending), AnswerStep::TakenUp);
            assert!(poll.acked());
            assert_eq!(poll.observe(2, Readiness::Pending), AnswerStep::Wait);
            assert_eq!(poll.observe(3, marker), AnswerStep::Answered);
        }
    }

    #[test]
    fn a_marker_that_never_moved_is_accepted_after_six_reads() {
        let mut poll = AnswerPoll::default();
        for attempt in 0..6 {
            assert_eq!(
                poll.observe(attempt, Readiness::Complete),
                AnswerStep::Wait,
                "{attempt}"
            );
        }
        assert_eq!(poll.observe(6, Readiness::Complete), AnswerStep::Answered);
        assert!(!poll.acked());
        assert_eq!(ANSWER_ATTEMPTS, 26);
    }
}
