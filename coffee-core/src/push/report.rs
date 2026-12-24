//! What the board has to say about the machine, as signals: the alert masks,
//! the published statuses and the ends of sessions go in, and the queue of
//! transitions to send comes out.
//!
//! # Off or away
//!
//! The dongle is powered by the machine, so a machine that switches off and a
//! link that drops both end the session. [`Reporter::session_ended`] tells them
//! apart from the last trusted mask, and the answer stands until a later
//! session has seen a trusted mask and ended in turn: the scans and failed
//! connections in between say nothing new.

use jura_protocol::status::mask_has_blocking;

use super::service::ServiceHold;
use super::signal::{
    AlertEdges, COFFEE_READY, PLEASE_WAIT, PushedStatus, SignalKind, SignalQueue, StatusFilter,
};
use crate::brew::Brew;
use crate::care::Programme;
use crate::clock::Uptime;
use crate::status::SystemStatus;

/// Turns what the BLE task observes into queued signals. `N` is the length of
/// the queue.
#[derive(Debug)]
pub struct Reporter<const N: usize> {
    queue: SignalQueue<N>,
    hold: ServiceHold,
    edges: AlertEdges,
    filter: StatusFilter,
    /// The last trusted mask of the session that is up.
    mask: Option<u64>,
    /// Whether the last session ended with the machine switching off.
    machine_off: bool,
}

impl<const N: usize> Reporter<N> {
    /// Nothing observed yet.
    pub const fn new() -> Self {
        Self {
            queue: SignalQueue::new(),
            hold: ServiceHold::new(),
            edges: AlertEdges::new(),
            filter: StatusFilter::new(),
            mask: None,
            machine_off: false,
        }
    }

    /// Feeds one trusted alert mask. Returns whether it queued anything.
    pub fn alerts(&mut self, now: Uptime, mask: u64) -> bool {
        self.mask = Some(mask);
        let (rose, cleared) = self.edges.moved(self.hold.observe(mask));
        let rose = self.queue.push_alerts(now, rose, true);
        self.queue.push_alerts(now, cleared, false) || rose
    }

    /// Feeds one published status, with the care tracker's state at that
    /// moment. Returns whether it queued anything.
    pub fn status(&mut self, now: Uptime, status: SystemStatus, programme: Programme) -> bool {
        let pushed = PushedStatus::of(status, programme, self.machine_off);
        let Some((at, pushed)) = self.filter.observe(now, pushed) else {
            return false;
        };
        self.queue.push(at, SignalKind::Status(pushed.wire_name()));
        true
    }

    /// Feeds the end of a session, with the brew and care trackers' states as
    /// the session left them. Returns whether the machine is taken to be off.
    pub fn session_ended(&mut self, brew: Brew, programme: Programme) -> bool {
        if let Some(mask) = self.mask.take() {
            self.machine_off = switched_off(mask, brew, programme);
        }
        self.machine_off
    }

    /// The signals waiting to be sent.
    pub fn queue(&self) -> &SignalQueue<N> {
        &self.queue
    }

    /// Removes every queued signal up to and including `seq`
    /// ([`SignalQueue::settle_through`]).
    pub fn settle_through(&mut self, seq: u32) {
        self.queue.settle_through(seq);
    }
}

impl<const N: usize> Default for Reporter<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether a session whose last trusted mask was `mask` ended because the
/// machine switched off.
///
/// [`PLEASE_WAIT`] announces nearly every switch-off. The ready screen also
/// goes away without it, but a blocking alert, a brew and a care programme hide
/// that screen too. `Done` counts as a brew or a programme: `coffee_ready`
/// returns up to 8 s after a brew ends.
fn switched_off(mask: u64, brew: Brew, programme: Programme) -> bool {
    let idle = brew == Brew::Idle && programme == Programme::Idle;
    mask & PLEASE_WAIT != 0 || (mask & COFFEE_READY == 0 && !mask_has_blocking(mask) && idle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brew::Tracker;
    use crate::care::{Kind, Step};
    use crate::status::session_status;
    use SystemStatus::*;
    use std::vec::Vec;

    const FILL_WATER: u64 = 1 << 1;
    const EMPTY_GROUNDS: u64 = 1 << 2;
    const DECALC: u64 = 1 << 33;

    /// The seconds after connecting during which masks are not trusted.
    const SETTLE: u64 = 10;

    /// A board, driven the way the BLE task drives it.
    struct Board {
        reporter: Reporter<64>,
        now: u64,
    }

    impl Board {
        fn new() -> Self {
            let mut board = Self {
                reporter: Reporter::new(),
                now: 0,
            };
            board.publish(Booting);
            board
        }

        /// A board two minutes into a session with an idle machine that shows
        /// `mask`, its first signals sent.
        fn in_contact(mask: u64) -> Self {
            let mut board = Self::new();
            board.connect();
            board.poll(mask, 120);
            board.reporter.settle_through(u32::MAX);
            board
        }

        fn publish(&mut self, status: SystemStatus) {
            let now = Uptime::from_secs(self.now);
            self.reporter.status(now, status, Programme::Idle);
        }

        fn connect(&mut self) {
            self.publish(Scanning);
            self.now += 3;
            self.publish(Connecting);
            self.now += 2;
            self.publish(Connected);
            self.now += SETTLE;
        }

        /// `secs` polls that read `mask`, a second apart.
        fn poll(&mut self, mask: u64, secs: u64) {
            for _ in 0..secs {
                self.now += 1;
                self.reporter.alerts(Uptime::from_secs(self.now), mask);
                self.publish(session_status(mask_has_blocking(mask), false));
            }
        }

        /// The session ends, then scans find nothing for `secs`. Returns when
        /// it ended.
        fn lose(&mut self, secs: u64) -> u64 {
            let lost = self.now;
            self.reporter.session_ended(Brew::Idle, Programme::Idle);
            self.absent(secs);
            lost
        }

        fn absent(&mut self, secs: u64) {
            let until = self.now + secs;
            while self.now < until {
                self.publish(Scanning);
                self.now += 20;
                self.publish(NoDongle);
                self.now += 10;
            }
        }

        /// The queued statuses, oldest first.
        fn statuses(&self) -> Vec<(u64, &'static str)> {
            let queued = self.reporter.queue().iter();
            queued
                .filter_map(|s| match s.kind {
                    SignalKind::Status(name) => Some((s.at.as_secs(), name)),
                    SignalKind::Alert { .. } => None,
                })
                .collect()
        }

        /// The queued transitions of alert `bit`, oldest first.
        fn alerts(&self, bit: u8) -> Vec<(u64, bool)> {
            let queued = self.reporter.queue().iter();
            queued
                .filter_map(|s| match s.kind {
                    SignalKind::Alert { bit: b, on } if b == bit => Some((s.at.as_secs(), on)),
                    _ => None,
                })
                .collect()
        }
    }

    #[test]
    fn a_boot_leaves_most_of_the_queue_free() {
        // No machine for two minutes, then one that wakes up blocked, with a
        // service due, and no network all along.
        let mut board = Board::new();
        board.absent(120);
        board.connect();
        board.poll(PLEASE_WAIT | FILL_WATER | EMPTY_GROUNDS, 5);
        board.poll(FILL_WATER | EMPTY_GROUNDS, 90);
        board.poll(COFFEE_READY | DECALC, 90);
        let queue = board.reporter.queue();
        assert_eq!((queue.len(), queue.slots()), (16, 9));
    }

    #[test]
    fn an_announced_switch_off_is_one_machine_off_until_the_next_contact() {
        let mut board = Board::in_contact(COFFEE_READY);
        board.poll(PLEASE_WAIT, 7);
        let off = board.lose(8 * 3600);
        assert_eq!(board.statuses(), [(off, "machine_off")]);

        let on = board.now + 5;
        board.connect();
        board.poll(COFFEE_READY, 120);
        assert_eq!(board.statuses(), [(off, "machine_off"), (on, "connected")]);
    }

    /// 2026-12-21 15:51: an hour idle, then `coffee_ready` gone for 45 s, and
    /// no `please_wait`.
    #[test]
    fn an_unannounced_switch_off() {
        let mut board = Board::in_contact(COFFEE_READY | DECALC);
        board.poll(COFFEE_READY | DECALC, 3600);
        board.poll(DECALC, 45);
        let off = board.lose(3600);
        assert_eq!(board.statuses(), [(off, "machine_off")]);
    }

    /// 2026-12-07 15:59 and 2026-12-22 14:54.
    #[test]
    fn a_dropout_of_a_ready_machine() {
        let mut board = Board::in_contact(COFFEE_READY);
        let lost = board.lose(300);
        assert_eq!(board.statuses(), [(lost, "away")]);
    }

    /// 2026-12-07 10:38: `coffee_ready` is clear because the tank is empty.
    #[test]
    fn a_dropout_with_an_empty_tank() {
        let mut board = Board::in_contact(FILL_WATER);
        let lost = board.lose(300);
        assert_eq!(board.statuses(), [(lost, "away")]);
    }

    /// 2026-12-06 20:55 and 2026-12-07 10:22: the board had just started and
    /// had read no trusted mask.
    #[test]
    fn a_machine_that_was_never_heard() {
        let mut board = Board::new();
        board.absent(300);
        board.connect();
        board.lose(300);
        assert_eq!(board.statuses(), [(0, "booting"), (0, "away")]);
    }

    #[test]
    fn a_brew_or_a_programme_explains_a_missing_ready_screen() {
        let since = Uptime::ZERO;
        let running = Programme::Running {
            since,
            kind: Kind::Unknown,
            step: Step::Solution,
        };
        let done = Programme::Done {
            since,
            at: since,
            kind: Kind::Cleaning,
        };
        let mut tracker = Tracker::new();
        for mask in [COFFEE_READY, 0, 0] {
            tracker.observe(mask, None, since);
        }
        let brewing = tracker.state();
        assert!(brewing.active());

        for (brew, programme) in [
            (brewing, Programme::Idle),
            (Brew::Idle, running),
            (Brew::Idle, done),
        ] {
            assert!(!switched_off(0, brew, programme));
            assert!(switched_off(PLEASE_WAIT, brew, programme));
        }
        assert!(switched_off(0, Brew::Idle, Programme::Idle));
    }

    /// The signals of a start that nothing drains: `booting`, `away`, the seven
    /// baseline alerts, any other alert that is up, and `connected`.
    fn undrained_start(mask: u64) -> Reporter<12> {
        let mut reporter = Reporter::new();
        let at = Uptime::from_secs;
        reporter.status(at(0), Booting, Programme::Idle);
        for t in (2..100).step_by(10) {
            reporter.status(at(t), Scanning, Programme::Idle);
        }
        for t in 100..200 {
            if t >= 110 {
                reporter.alerts(at(t), mask);
            }
            reporter.status(at(t), Connected, Programme::Idle);
        }
        reporter
    }

    #[test]
    fn a_start_takes_five_slots_whatever_the_alerts() {
        let ready = COFFEE_READY | FILL_WATER;
        for (mask, signals) in [
            (ready, 10),
            (ready | (1 << 12) | (1 << 36) | (1 << 37), 13),
            (!PLEASE_WAIT, 65),
        ] {
            let reporter = undrained_start(mask);
            let queue = reporter.queue();
            assert_eq!((queue.len(), queue.dropped()), (signals, 0));
            assert!(queue.slots() <= 5, "{} slots", queue.slots());
        }
    }

    #[test]
    fn the_ready_screen_is_not_reported() {
        let mut board = Board::in_contact(COFFEE_READY);
        for _ in 0..10 {
            board.poll(0, 40);
            board.poll(COFFEE_READY, 40);
        }
        assert!(board.reporter.queue().is_empty());
        assert!(!board.reporter.alerts(Uptime::from_secs(board.now), 0));
    }

    #[test]
    fn a_connection_too_short_for_a_mask_leaves_the_machine_off() {
        let mut board = Board::in_contact(COFFEE_READY);
        board.poll(PLEASE_WAIT, 6);
        let off = board.lose(120);
        board.connect();
        board.lose(3600);
        assert_eq!(board.statuses(), [(off, "machine_off")]);
    }

    #[test]
    fn a_dropout_after_a_switch_off_is_away_again() {
        let mut board = Board::in_contact(COFFEE_READY);
        board.poll(PLEASE_WAIT, 6);
        board.lose(600);
        board.connect();
        board.poll(COFFEE_READY, 120);
        let lost = board.lose(600);
        assert_eq!(board.statuses().last(), Some(&(lost, "away")));
    }

    #[test]
    fn a_drawer_alert_cleared_by_the_shutdown_has_no_fall() {
        let mut board = Board::in_contact(EMPTY_GROUNDS);
        board.poll(PLEASE_WAIT, 7);
        board.lose(3600);
        board.connect();
        board.poll(EMPTY_GROUNDS, 60);
        assert_eq!(board.alerts(2), []);
    }

    #[test]
    fn contact_is_never_dated_after_its_first_alert() {
        let mut board = Board::new();
        board.absent(600);
        board.connect();
        for _ in 0..6 {
            board.poll(EMPTY_GROUNDS, 40);
            board.poll(COFFEE_READY, 40);
        }
        let contact = board.statuses()[2];
        assert_eq!(contact.1, "connected");
        assert!(contact.0 <= board.alerts(2)[0].0);
    }
}
