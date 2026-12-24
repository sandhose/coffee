//! Alert and status transitions: live-only, queued in RAM until a `2xx` (or a
//! refusing `4xx`) settles them.
//!
//! Each transition gets the next per-boot `seq` when it happens, which is the
//! backend's id for it, so a retried batch resends the same values. The queue
//! is bounded; when full it drops the oldest transition and counts it.
//!
//! The backend's id for a signal is `(run, seq)`: `run` is drawn from the
//! hardware RNG once per boot, because the boot id is not unique.
//!
//! The alerts that move together to the same level take one slot of the queue,
//! whatever their number, and are still sent as one signal each: a boot reports
//! seven alert levels or more in the same second.
//!
//! A signal is stamped with the uptime it happened at and dated only when it
//! is sent, through the clock's mapping at that moment: by then the clock has
//! usually synced. While it has not, `at` is left out.
//!
//! Status signals carry [`PushedStatus`], not the board's detailed status:
//! [`StatusFilter`] turns the stream of published statuses into the
//! transitions worth a row. [`super::report`] puts the pieces together.

use heapless::Deque;

use crate::care::{Kind, Programme};
use crate::clock::Uptime;
use crate::status::SystemStatus;

/// What changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalKind {
    /// An alert bit (`jura_protocol::status::alert_ef562`) moved to `on`.
    Alert {
        /// Bit index, 0..=63.
        bit: u8,
        /// The bit's new level.
        on: bool,
    },
    /// The pushed status became this ([`PushedStatus::wire_name`]).
    Status(&'static str),
}

/// One queued transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signal {
    /// Per-boot sequence number.
    pub seq: u32,
    /// When it happened.
    pub at: Uptime,
    /// What happened.
    pub kind: SignalKind,
}

/// A signal as the request body carries it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignalItem {
    /// This boot's random run id.
    pub run: u32,
    /// Per-run sequence number.
    pub seq: u32,
    /// Board boot id, informational.
    pub boot: u16,
    /// Unix seconds of the transition, when the clock could date it.
    pub at: Option<i64>,
    /// What happened.
    pub kind: SignalKind,
}

impl Signal {
    /// The signal as sent: dated through `unix_at` (the clock's uptime-to-unix
    /// mapping, `None` while unsynced).
    pub fn item(&self, run: u32, boot: u16, unix_at: impl Fn(Uptime) -> Option<i64>) -> SignalItem {
        SignalItem {
            run,
            seq: self.seq,
            boot,
            at: unix_at(self.at),
            kind: self.kind,
        }
    }
}

/// Signals that arose at the same moment, with consecutive `seq`s.
#[derive(Debug, Clone, Copy)]
struct Entry {
    /// The first signal's.
    seq: u32,
    at: Uptime,
    what: What,
}

#[derive(Debug, Clone, Copy)]
enum What {
    /// One signal per set bit, lowest first.
    Alerts {
        bits: u64,
        on: bool,
    },
    Status(&'static str),
}

impl Entry {
    fn len(&self) -> u32 {
        match self.what {
            What::Alerts { bits, .. } => bits.count_ones(),
            What::Status(_) => 1,
        }
    }

    fn signals(self) -> impl Iterator<Item = Signal> {
        let Self { seq, at, what } = self;
        let (mut bits, on) = match what {
            What::Alerts { bits, on } => (bits, on),
            What::Status(_) => (1, true),
        };
        (0..self.len()).map(move |i| {
            let bit = bits.trailing_zeros() as u8;
            bits &= bits.wrapping_sub(1);
            Signal {
                seq: seq.wrapping_add(i),
                at,
                kind: match what {
                    What::Alerts { .. } => SignalKind::Alert { bit, on },
                    What::Status(name) => SignalKind::Status(name),
                },
            }
        })
    }

    /// Takes the first signal off; returns whether any is left.
    fn advance(&mut self) -> bool {
        self.seq = self.seq.wrapping_add(1);
        match &mut self.what {
            What::Alerts { bits, .. } => {
                *bits &= bits.wrapping_sub(1);
                *bits != 0
            }
            What::Status(_) => false,
        }
    }
}

/// The bounded FIFO of unsent signals. `N` counts slots, see the module docs.
#[derive(Debug)]
pub struct SignalQueue<const N: usize> {
    items: Deque<Entry, N>,
    next_seq: u32,
    dropped: u32,
}

impl<const N: usize> SignalQueue<N> {
    /// An empty queue whose first signal gets `seq` 0.
    pub const fn new() -> Self {
        Self {
            items: Deque::new(),
            next_seq: 0,
            dropped: 0,
        }
    }

    /// Queues a transition and returns its `seq`, dropping the oldest slot if
    /// the queue is full.
    pub fn push(&mut self, at: Uptime, kind: SignalKind) -> u32 {
        self.push_entry(
            at,
            match kind {
                SignalKind::Alert { bit, on } => What::Alerts { bits: 1 << bit, on },
                SignalKind::Status(name) => What::Status(name),
            },
        )
    }

    /// Queues the move of every alert in `bits` to `on`, as one slot. Returns
    /// whether there was any.
    pub fn push_alerts(&mut self, at: Uptime, bits: u64, on: bool) -> bool {
        if bits != 0 {
            self.push_entry(at, What::Alerts { bits, on });
        }
        bits != 0
    }

    fn push_entry(&mut self, at: Uptime, what: What) -> u32 {
        let seq = self.next_seq;
        let entry = Entry { seq, at, what };
        self.next_seq = seq.wrapping_add(entry.len());
        if self.items.is_full()
            && let Some(lost) = self.items.pop_front()
        {
            self.dropped = self.dropped.saturating_add(lost.len());
        }
        // Cannot fail: a slot was freed above if there was none.
        let _ = self.items.push_back(entry);
        seq
    }

    /// The queued signals, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = Signal> + '_ {
        self.items.iter().flat_map(|entry| entry.signals())
    }

    /// Removes every queued signal up to and including `seq`: they were sent
    /// and the backend settled them.
    pub fn settle_through(&mut self, seq: u32) {
        while let Some(front) = self.items.front_mut()
            && front.seq <= seq
        {
            if !front.advance() {
                self.items.pop_front();
            }
        }
    }

    /// Signals waiting to be sent.
    pub fn len(&self) -> usize {
        self.items.iter().map(|entry| entry.len() as usize).sum()
    }

    /// Slots in use.
    pub fn slots(&self) -> usize {
        self.items.len()
    }

    /// Whether nothing is waiting.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Signals dropped because the queue was full.
    pub fn dropped(&self) -> u32 {
        self.dropped
    }
}

impl<const N: usize> Default for SignalQueue<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// Alert bit 13, `coffee_ready`: the machine shows its ready screen.
pub const COFFEE_READY: u64 = 1 << 13;

/// Alert bit 17, `please_wait`: up for the last 5-8 s before the machine
/// switches off, and for a few seconds after a brew.
pub const PLEASE_WAIT: u64 = 1 << 17;

/// The alerts whose level is reported once per boot even when they are clear:
/// `insert_tray`, `fill_water`, `empty_grounds`, `insert_coffee_bin`,
/// `no_beans`, `decalc_alert` and `cleaning_alert`, the ones the dashboard keeps
/// open until it hears that they cleared.
pub const BASELINE_BITS: u64 = (1 << 0) | (1 << 1) | (1 << 2) | (1 << 4) | (1 << 10) | SERVICE_BITS;

/// `decalc_alert` and `cleaning_alert`, which the machine also drops while it
/// starts up or runs a programme.
const SERVICE_BITS: u64 = (1 << 33) | (1 << 34);

/// Turns successive alert masks into per-bit transitions.
///
/// The first mask of a boot reports every set bit as switched on and the clear
/// ones of [`BASELINE_BITS`] as switched off, so the backend learns what was
/// already active and what cleared while the board was down. Later masks report
/// only the bits that moved, so a poll that reads the same mask again reports
/// nothing. The clear level of `decalc_alert` and `cleaning_alert` waits for the
/// first mask with [`COFFEE_READY`].
///
/// [`COFFEE_READY`] itself is not reported: it moves twice per brew, and
/// [`SignalQueue`] is short.
///
/// A machine that is switching off clears alerts nobody has dealt with, so a
/// bit that is clear under [`PLEASE_WAIT`] is reported by the first mask without
/// it, if it is still clear then.
#[derive(Debug, Clone, Copy)]
pub struct AlertEdges {
    /// The bits to report once even if they are clear.
    owed: u64,
    /// The bits whose last reported level is on.
    reported: u64,
}

impl Default for AlertEdges {
    fn default() -> Self {
        Self::new()
    }
}

impl AlertEdges {
    /// No mask seen yet.
    pub const fn new() -> Self {
        Self {
            owed: BASELINE_BITS,
            reported: 0,
        }
    }

    /// [`AlertEdges::moved`], as one `(bit, level)` per transition, the bits
    /// that rose before those that cleared.
    pub fn observe(&mut self, mask: u64) -> impl Iterator<Item = (u8, bool)> {
        let (rose, cleared) = self.moved(mask);
        let bits = |set: u64| (0..64u8).filter(move |bit| set & (1 << bit) != 0);
        bits(rose)
            .map(|bit| (bit, true))
            .chain(bits(cleared).map(|bit| (bit, false)))
    }

    /// Feeds one trusted mask; returns the bits to report as risen and those to
    /// report as cleared.
    pub fn moved(&mut self, mask: u64) -> (u64, u64) {
        let settled = if mask & COFFEE_READY != 0 {
            u64::MAX
        } else {
            !SERVICE_BITS
        };
        let mask = mask & !COFFEE_READY;
        let rose = mask & !self.reported;
        let cleared = if mask & PLEASE_WAIT != 0 {
            0
        } else {
            let cleared = (self.reported | (self.owed & settled)) & !mask;
            self.owed &= !settled;
            cleared
        };
        self.reported = (self.reported | rose) & !cleared;
        (rose, cleared)
    }
}

/// The status vocabulary the backend stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushedStatus {
    /// The board started; sent once per boot.
    Booting,
    /// No session with the machine: scanning, no dongle found, connecting, or
    /// waiting between attempts.
    Away,
    /// No session with the machine, because it switched off.
    MachineOff,
    /// A session with the machine is up.
    Connected,
    /// A session is up and the machine reports a blocking alert.
    MachineAlert,
    /// A session is up and the machine is running a descale.
    Descaling,
    /// A session is up and the machine is running a clean.
    Cleaning,
    /// A session is up and the machine is running a care programme whose kind
    /// is not known yet; it may later turn out to be a descale.
    Care,
}

impl PushedStatus {
    /// What the backend is told about `status` while the care tracker reads
    /// `programme`, or `None` when it is not told anything. `machine_off` says
    /// whether the last session ended because the machine switched off
    /// ([`super::report::Reporter::session_ended`]).
    ///
    /// The backend's log answers "was the machine reachable, was it blocked,
    /// and was it running a care programme", so the BLE task's scan/connect
    /// cycle is one `Away` or one `MachineOff`, and a stale refresh is still
    /// `Connected`. A running programme outranks both session statuses, because
    /// its own prompts raise blocking alerts; [`Programme::Done`] does not count
    /// as running. `WifiDown` is a board fact the backend cannot hear live and
    /// that the BLE task's next status overwrites. `BleDown` is followed by a
    /// reset within seconds, which the next boot's `Booting` records.
    pub const fn of(status: SystemStatus, programme: Programme, machine_off: bool) -> Option<Self> {
        match (status, programme) {
            (SystemStatus::Booting, _) => Some(Self::Booting),
            (SystemStatus::WifiDown | SystemStatus::BleDown, _) => None,
            (SystemStatus::Scanning | SystemStatus::NoDongle | SystemStatus::Connecting, _) => {
                Some(if machine_off {
                    Self::MachineOff
                } else {
                    Self::Away
                })
            }
            (
                SystemStatus::Connected | SystemStatus::Degraded | SystemStatus::MachineAlert,
                Programme::Running { kind, .. },
            ) => Some(Self::programme(kind)),
            (SystemStatus::Connected | SystemStatus::Degraded, _) => Some(Self::Connected),
            (SystemStatus::MachineAlert, _) => Some(Self::MachineAlert),
        }
    }

    /// The status for a running programme of this kind.
    pub const fn programme(kind: Kind) -> Self {
        match kind {
            Kind::Descaling => Self::Descaling,
            Kind::Cleaning => Self::Cleaning,
            Kind::Unknown => Self::Care,
        }
    }

    /// Whether a session with the machine is up.
    pub const fn in_contact(self) -> bool {
        match self {
            Self::Booting | Self::Away | Self::MachineOff => false,
            Self::Connected
            | Self::MachineAlert
            | Self::Descaling
            | Self::Cleaning
            | Self::Care => true,
        }
    }

    /// The name the backend stores (`[a-z][a-z0-9_]{0,31}`).
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Booting => "booting",
            Self::Away => "away",
            Self::MachineOff => "machine_off",
            Self::Connected => "connected",
            Self::MachineAlert => "machine_alert",
            Self::Descaling => "descaling",
            Self::Cleaning => "cleaning",
            Self::Care => "care",
        }
    }
}

/// How long a pushed status must hold before it is sent. Covers one
/// reconnect after a session drops: the BLE task's 10 s retry, a scan of up to
/// 20 s, a 15 s connect timeout and a 10 s GATT setup timeout.
pub const STATUS_DEBOUNCE_MS: u64 = 60_000;

/// Reduces published statuses to the transitions to send.
///
/// The first status of a boot is sent at once. After that a status different
/// from the last one sent becomes pending, and is sent once it has held for
/// [`STATUS_DEBOUNCE_MS`], stamped with the moment it began; going back to the
/// last sent status before then cancels it. Maturity is checked when the next
/// status is observed, so the caller must keep observing: the firmware's BLE
/// task republishes its status every round and every session poll.
///
/// Coming into contact ([`PushedStatus::in_contact`]) holds as one state: a
/// change from one contact status to another does not restart its debounce. The
/// status the contact began with is sent, and then the change if it holds.
#[derive(Debug, Clone, Copy, Default)]
pub struct StatusFilter {
    sent: Option<PushedStatus>,
    pending: Option<(PushedStatus, Uptime)>,
    /// What the pending contact has changed to since it began.
    next: Option<(PushedStatus, Uptime)>,
}

impl StatusFilter {
    /// Nothing observed yet.
    pub const fn new() -> Self {
        Self {
            sent: None,
            pending: None,
            next: None,
        }
    }

    /// Feeds one published status, `None` for one the backend is not told
    /// about. Returns the transition to queue, with the uptime it began at.
    pub fn observe(
        &mut self,
        now: Uptime,
        status: Option<PushedStatus>,
    ) -> Option<(Uptime, PushedStatus)> {
        let matured = match self.pending {
            Some((pending, since))
                if now.as_millis().saturating_sub(since.as_millis()) >= STATUS_DEBOUNCE_MS =>
            {
                self.pending = self.next.take();
                self.sent = Some(pending);
                Some((since, pending))
            }
            _ => None,
        };
        let Some(status) = status else {
            return matured;
        };
        let Some(sent) = self.sent else {
            self.sent = Some(status);
            return Some((now, status));
        };
        match self.pending {
            Some((began, _)) if !sent.in_contact() && began.in_contact() && status.in_contact() => {
                if status == began {
                    self.next = None;
                } else if self.next.map(|(n, _)| n) != Some(status) {
                    self.next = Some((status, now));
                }
            }
            _ => {
                self.next = None;
                if status == sent {
                    self.pending = None;
                } else if self.pending.map(|(p, _)| p) != Some(status) {
                    self.pending = Some((status, now));
                }
            }
        }
        matured
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alerts_that_move_together_share_a_slot_and_settle_one_by_one() {
        let mut queue = SignalQueue::<2>::new();
        assert!(!queue.push_alerts(Uptime::ZERO, 0, true));
        assert!(queue.push_alerts(Uptime::from_secs(1), 1 | 1 << 2 | 1 << 63, false));
        assert_eq!(
            queue.push(Uptime::from_secs(2), SignalKind::Status("away")),
            3
        );
        let alert = |bit| SignalKind::Alert { bit, on: false };
        let all: Vec<_> = queue.iter().map(|s| (s.seq, s.kind)).collect();
        assert_eq!(
            all,
            [
                (0, alert(0)),
                (1, alert(2)),
                (2, alert(63)),
                (3, SignalKind::Status("away"))
            ]
        );
        assert_eq!(queue.len(), 4);

        // A batch may end in the middle of a slot.
        queue.settle_through(1);
        let left: Vec<_> = queue.iter().map(|s| (s.seq, s.kind)).collect();
        assert_eq!(left, all[2..]);
        queue.settle_through(1);
        assert_eq!(queue.len(), 2);

        // A lost slot counts every signal left in it.
        queue.push_alerts(Uptime::from_secs(3), 1 | 2, true);
        assert_eq!(queue.dropped(), 1);
        queue.push(Uptime::from_secs(4), SignalKind::Status("connected"));
        assert_eq!(queue.dropped(), 2);
        assert_eq!(queue.iter().map(|s| s.seq).collect::<Vec<_>>(), [4, 5, 6]);
        queue.settle_through(u32::MAX);
        assert!(queue.is_empty());
    }
    use crate::care::Step;
    use crate::status::SystemStatus::*;
    use std::vec::Vec;

    /// Feeds `(second, status)` pairs, with no care programme, through a
    /// filter that has already sent `start` (nothing when `None`); returns
    /// `(second it began, wire name)` for each transition queued.
    fn filtered(
        start: Option<SystemStatus>,
        statuses: impl IntoIterator<Item = (u64, SystemStatus)>,
    ) -> Vec<(u64, &'static str)> {
        filtered_care(
            start,
            statuses
                .into_iter()
                .map(|(secs, status)| (secs, status, Programme::Idle)),
        )
    }

    /// [`filtered`] with the care tracker's state alongside each status.
    fn filtered_care(
        start: Option<SystemStatus>,
        statuses: impl IntoIterator<Item = (u64, SystemStatus, Programme)>,
    ) -> Vec<(u64, &'static str)> {
        let mut filter = StatusFilter::new();
        if let Some(start) = start {
            let first = filter.observe(
                Uptime::ZERO,
                PushedStatus::of(start, Programme::Idle, false),
            );
            assert!(first.is_some());
        }
        statuses
            .into_iter()
            .filter_map(|(secs, status, programme)| {
                filter.observe(
                    Uptime::from_secs(secs),
                    PushedStatus::of(status, programme, false),
                )
            })
            .map(|(at, pushed)| (at.as_secs(), pushed.wire_name()))
            .collect()
    }

    fn running(kind: Kind) -> Programme {
        Programme::Running {
            since: Uptime::ZERO,
            kind,
            step: Step::Solution,
        }
    }

    fn done(kind: Kind) -> Programme {
        Programme::Done {
            since: Uptime::ZERO,
            at: Uptime::ZERO,
            kind,
        }
    }

    /// A live session's status poll during a programme, once a second: the
    /// programme's prompts raise a blocking alert for 20 s of every 60.
    fn programme_polls(
        programme: Programme,
        from: u64,
        secs: u64,
    ) -> impl Iterator<Item = (u64, SystemStatus, Programme)> {
        (from..from + secs).map(move |t| {
            let status = if t % 60 < 20 { MachineAlert } else { Connected };
            (t, status, programme)
        })
    }

    /// [`polls`] with no programme running.
    fn idle_polls(
        status: SystemStatus,
        from: u64,
        secs: u64,
    ) -> impl Iterator<Item = (u64, SystemStatus, Programme)> {
        polls(status, from, secs).map(|(t, s)| (t, s, Programme::Idle))
    }

    /// The BLE task with the machine switched off: a 20 s scan, `no_dongle`,
    /// a 10 s wait, and again, from `from` for `secs` seconds.
    fn machine_off(from: u64, secs: u64) -> impl Iterator<Item = (u64, SystemStatus)> {
        (from..from + secs)
            .step_by(30)
            .flat_map(|t| [(t, Scanning), (t + 20, NoDongle)])
    }

    /// A live session's status poll, once a second.
    fn polls(
        status: SystemStatus,
        from: u64,
        secs: u64,
    ) -> impl Iterator<Item = (u64, SystemStatus)> {
        (from..from + secs).map(move |t| (t, status))
    }

    #[test]
    fn booting_is_sent_at_once_and_the_scan_cycle_once() {
        let statuses = core::iter::once((0, Booting)).chain(machine_off(2, 3600));
        assert_eq!(filtered(None, statuses), [(0, "booting"), (2, "away")]);
    }

    #[test]
    fn a_machine_switched_off_is_one_away() {
        let statuses = polls(Connected, 1, 100)
            .chain([(101, Scanning)])
            .chain(machine_off(102, 8 * 3600));
        assert_eq!(filtered(Some(Connected), statuses), [(101, "away")]);
    }

    #[test]
    fn a_reconnect_after_an_absence_is_one_connected() {
        let statuses = machine_off(0, 600)
            .chain([(600, Scanning), (603, Connecting), (605, Connected)])
            .chain(polls(Connected, 606, 600));
        assert_eq!(filtered(Some(Scanning), statuses), [(605, "connected")]);
    }

    #[test]
    fn a_reconnect_shorter_than_the_debounce_is_nothing() {
        // The session drops, the BLE task waits 10 s, finds the dongle in 3 s
        // and is back up 2 s later.
        let statuses = polls(Connected, 1, 100)
            .chain([
                (101, Scanning),
                (111, Scanning),
                (114, Connecting),
                (116, Connected),
            ])
            .chain(polls(Connected, 117, 600));
        assert_eq!(filtered(Some(Connected), statuses), []);
    }

    #[test]
    fn a_pending_status_goes_out_when_the_next_one_arrives() {
        // A long wait between rounds: nothing is observed between 100 and 200,
        // and the away that began at 100 still goes out, before the connected.
        let statuses = [(100, Scanning), (200, Connecting), (202, Connected)]
            .into_iter()
            .chain(polls(Connected, 203, 120));
        assert_eq!(
            filtered(Some(Connected), statuses),
            [(100, "away"), (202, "connected")]
        );
    }

    #[test]
    fn stale_refreshes_and_wifi_drops_are_not_pushed() {
        let statuses = polls(Connected, 1, 100)
            .chain(polls(Degraded, 101, 300))
            .chain([(401, WifiDown)])
            .chain(polls(Connected, 402, 300))
            .chain([(702, BleDown)]);
        assert_eq!(filtered(Some(Connected), statuses), []);
    }

    #[test]
    fn a_blocking_alert_that_holds_is_sent_and_its_end_too() {
        let statuses = polls(MachineAlert, 10, 300).chain(polls(Connected, 310, 300));
        assert_eq!(
            filtered(Some(Connected), statuses),
            [(10, "machine_alert"), (310, "connected")]
        );
    }

    #[test]
    fn a_new_candidate_restarts_the_debounce() {
        // The programme at 0 is replaced as the candidate by an alert at 50,
        // which has held only 30 s when the next status arrives at 80.
        let statuses = [
            (0, Connected, running(Kind::Unknown)),
            (50, MachineAlert, Programme::Idle),
            (80, MachineAlert, Programme::Idle),
        ];
        assert_eq!(filtered_care(Some(Connected), statuses), []);
    }

    #[test]
    fn contact_is_dated_at_its_start_whatever_the_alerts_do() {
        // A blocking alert that comes and goes every 20 s.
        let flapping = (100..400).map(|t| {
            let alert = t >= 110 && t / 20 % 2 == 0;
            (t, if alert { MachineAlert } else { Connected })
        });
        assert_eq!(filtered(Some(Scanning), flapping), [(100, "connected")]);
    }

    #[test]
    fn an_alert_soon_after_contact_follows_it() {
        let statuses = polls(Connected, 100, 11).chain(polls(MachineAlert, 111, 300));
        assert_eq!(
            filtered(Some(Scanning), statuses),
            [(100, "connected"), (111, "machine_alert")]
        );
    }

    #[test]
    fn a_contact_shorter_than_the_debounce_is_nothing() {
        let statuses = polls(Connected, 100, 11)
            .chain(polls(MachineAlert, 111, 30))
            .chain(machine_off(141, 600));
        assert_eq!(filtered(Some(Scanning), statuses), []);
    }

    #[test]
    fn a_programme_outranks_its_blocking_prompts() {
        let statuses = idle_polls(Connected, 1, 100)
            .chain(programme_polls(running(Kind::Descaling), 101, 1800))
            .chain((1901..1961).map(|t| (t, Connected, done(Kind::Descaling))))
            .chain(idle_polls(Connected, 1961, 300));
        assert_eq!(
            filtered_care(Some(Connected), statuses),
            [(101, "descaling"), (1901, "connected")]
        );
    }

    #[test]
    fn an_unknown_programme_that_turns_out_a_descale() {
        let statuses = idle_polls(Connected, 1, 100)
            .chain(programme_polls(running(Kind::Unknown), 101, 720))
            .chain(programme_polls(running(Kind::Descaling), 821, 1200));
        assert_eq!(
            filtered_care(Some(Connected), statuses),
            [(101, "care"), (821, "descaling")]
        );
    }

    #[test]
    fn a_descale_then_its_follow_on_clean_then_connected() {
        // The 2026-10-13 shape: the descale ends, the clean's prompt stands for
        // 24 s, the clean runs, and its Done lingers a minute.
        let statuses = programme_polls(running(Kind::Descaling), 10, 2340)
            .chain((2350..2374).map(|t| (t, MachineAlert, done(Kind::Descaling))))
            .chain(programme_polls(running(Kind::Cleaning), 2374, 626))
            .chain((3000..3060).map(|t| (t, Connected, done(Kind::Cleaning))))
            .chain(idle_polls(Connected, 3060, 300));
        assert_eq!(
            filtered_care(Some(Connected), statuses),
            [(10, "descaling"), (2374, "cleaning"), (3000, "connected")]
        );
    }

    #[test]
    fn a_session_lost_mid_programme() {
        // The tracker is reset with the session, so the programme reads Idle
        // until the next session picks it up again, with its kind unknown.
        let long_drop = programme_polls(running(Kind::Descaling), 10, 600)
            .chain(machine_off(610, 600).map(|(t, s)| (t, s, Programme::Idle)))
            .chain([
                (1210, Connecting, Programme::Idle),
                (1212, Connected, Programme::Idle),
            ])
            .chain(programme_polls(running(Kind::Unknown), 1230, 600));
        assert_eq!(
            filtered_care(Some(Connected), long_drop),
            [
                (10, "descaling"),
                (610, "away"),
                (1212, "connected"),
                (1230, "care")
            ]
        );

        let short_drop = programme_polls(running(Kind::Descaling), 10, 600)
            .chain([
                (610, Scanning, Programme::Idle),
                (640, Connecting, Programme::Idle),
                (642, Connected, Programme::Idle),
            ])
            .chain(programme_polls(running(Kind::Unknown), 655, 600));
        assert_eq!(
            filtered_care(Some(Connected), short_drop),
            [(10, "descaling"), (655, "care")]
        );
    }

    #[test]
    fn pushed_names_fit_the_backend() {
        for status in [
            PushedStatus::Booting,
            PushedStatus::Away,
            PushedStatus::MachineOff,
            PushedStatus::Connected,
            PushedStatus::MachineAlert,
            PushedStatus::Descaling,
            PushedStatus::Cleaning,
            PushedStatus::Care,
        ] {
            let name = status.wire_name();
            assert!((1..=32).contains(&name.len()));
            assert!(name.as_bytes()[0].is_ascii_lowercase());
            assert!(
                name.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            );
        }
    }

    #[test]
    fn a_full_queue_drops_its_oldest_and_counts_it() {
        let mut q = SignalQueue::<3>::new();
        for i in 0..5 {
            assert_eq!(
                q.push(Uptime::from_secs(i), SignalKind::Status("booting")),
                i as u32
            );
        }
        assert_eq!(q.dropped(), 2);
        assert_eq!(q.iter().map(|s| s.seq).collect::<Vec<_>>(), [2, 3, 4]);
        q.settle_through(3);
        assert_eq!(q.iter().map(|s| s.seq).collect::<Vec<_>>(), [4]);
        // A transition queued while a batch was in flight survives its ack.
        q.push(Uptime::from_secs(9), SignalKind::Status("connected"));
        q.settle_through(4);
        assert_eq!(q.iter().map(|s| s.seq).collect::<Vec<_>>(), [5]);
    }

    #[test]
    fn signals_are_dated_at_send_time_when_the_clock_allows() {
        let s = Signal {
            seq: 4,
            at: Uptime::from_secs(185),
            kind: SignalKind::Alert { bit: 1, on: true },
        };
        let unsynced = s.item(7, 17, |_| None);
        assert_eq!(unsynced.at, None);
        let synced = s.item(7, 17, |up| Some(1_796_551_000 + up.as_secs() as i64));
        assert_eq!(synced.at, Some(1_796_551_185));
        assert_eq!((synced.run, synced.seq, synced.boot), (7, 4, 17));
    }

    #[test]
    fn alert_edges_report_changes_only() {
        let mut edges = AlertEdges::new();
        assert_eq!(
            edges
                .observe(COFFEE_READY | (1 << 1) | (1 << 33))
                .collect::<Vec<_>>(),
            [
                (1, true),
                (33, true),
                (0, false),
                (2, false),
                (4, false),
                (10, false),
                (34, false)
            ]
        );
        assert_eq!(edges.observe((1 << 1) | (1 << 33)).count(), 0);
        assert_eq!(
            edges.observe((1 << 33) | (1 << 63)).collect::<Vec<_>>(),
            [(63, true), (1, false)]
        );
    }

    #[test]
    fn an_alert_cleared_by_the_shutdown_is_not_reported() {
        let mut edges = AlertEdges::new();
        let _ = edges.observe(1 << 2);
        assert_eq!(edges.observe(PLEASE_WAIT).collect::<Vec<_>>(), [(17, true)]);
        assert_eq!(edges.observe(PLEASE_WAIT).count(), 0);
        // Back up at the next start: it never went away.
        assert_eq!(edges.observe(1 << 2).collect::<Vec<_>>(), [(17, false)]);
    }

    #[test]
    fn service_requests_are_reported_clear_by_a_ready_machine_only() {
        let mut edges = AlertEdges::new();
        let first: Vec<_> = edges.observe(0).map(|(bit, _)| bit).collect();
        assert_eq!(first, [0, 1, 2, 4, 10]);
        // The clean was asked for all along; the descale was not.
        assert_eq!(
            edges.observe(COFFEE_READY | (1 << 34)).collect::<Vec<_>>(),
            [(34, true), (33, false)]
        );
        assert_eq!(edges.observe(COFFEE_READY | (1 << 34)).count(), 0);
    }

    #[test]
    fn a_boot_during_the_wait_reports_the_clear_levels_after_it() {
        let mut edges = AlertEdges::new();
        assert_eq!(edges.observe(PLEASE_WAIT).collect::<Vec<_>>(), [(17, true)]);
        let after: Vec<_> = edges.observe(COFFEE_READY | (1 << 2)).collect();
        assert_eq!(after[0], (2, true));
        assert_eq!(
            after[1..].iter().fold(0, |bits, (bit, on)| {
                assert!(!on);
                bits | 1 << bit
            }),
            (BASELINE_BITS & !(1 << 2)) | PLEASE_WAIT
        );
        assert_eq!(edges.observe(1 << 2).count(), 0);
    }

    #[test]
    fn a_clear_held_back_is_reported_once_the_wait_ends() {
        let mut edges = AlertEdges::new();
        let _ = edges.observe(1 << 1);
        let _ = edges.observe(PLEASE_WAIT);
        assert_eq!(
            edges.observe(0).collect::<Vec<_>>(),
            [(1, false), (17, false)]
        );
    }

    #[test]
    fn an_alert_that_rises_during_the_wait_is_reported_at_once() {
        // The drawer fills up: please_wait after the brew, then empty_grounds.
        let mut edges = AlertEdges::new();
        let _ = edges.observe(0);
        let _ = edges.observe(PLEASE_WAIT);
        assert_eq!(
            edges.observe(PLEASE_WAIT | (1 << 2)).collect::<Vec<_>>(),
            [(2, true)]
        );
        assert_eq!(edges.observe(1 << 2).collect::<Vec<_>>(), [(17, false)]);
    }
}
