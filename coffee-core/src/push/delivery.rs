//! The delivery state machine: where in the Events ring the backend is, what
//! to send next, and what an answer means.
//!
//! # Position
//!
//! A position is a set of record identities: resume after the last ring record
//! matching any of them, or from the oldest record when none matches (the ring
//! wrapped past it, or the backend is empty). At start the set is the
//! backend's cursors, one per machine on record (`GET /v1/cursor`); after every
//! settled batch it is the identity of that batch's last event. Nothing is
//! compared by order, so a `boot_id` that went backwards cannot hide a record.
//!
//! # One pass, two phases
//!
//! [`Scan`] is fed every Events-ring record, oldest first, while the firmware
//! holds the ring lock; it keeps the first [`BATCH_EVENTS`] records past the
//! position and counts the rest. [`Delivery::prepare`] then runs without the
//! ring lock: the candidates are dated and attributed to a machine, and the
//! batch is cut at the first machine change.
//!
//! # Outcomes
//!
//! | answer | position | signals | next |
//! |---|---|---|---|
//! | `2xx` | past the batch | settled | send again at once |
//! | `400`, `413`, other `4xx` | past the batch, counted as dropped | settled, counted | send again at once |
//! | `401`, `403`, `404`, `405`, `415`, `3xx` | unchanged | kept | wait [`REFUSED_SECS`] |
//! | `408`, `429`, `5xx`, network, unreadable answer | unchanged | kept | exponential backoff |
//!
//! The middle row is not the README's "drop on 4xx": those statuses say the
//! board is misconfigured (token, URL), not that the batch is bad, and dropping
//! on them would discard the whole ring one batch at a time.

use heapless::Vec;

use super::json::Ack;
use super::signal::SignalItem;
use super::tls::TlsStats;
use super::{EventItem, Identity};
use crate::clock::Uptime;
use crate::record::RecordView;

/// Events per request. With [`BATCH_SIGNALS`] the worst-case body is
/// [`WORST_BODY`] bytes. Bounded by the request region of the borrowed buffer
/// ([`super::arena::REQUEST_LEN`]), well under the backend's 256 events and
/// 64 KiB; each batch costs one pass over the Events ring.
pub const BATCH_EVENTS: usize = 25;

/// Signals per request.
pub const BATCH_SIGNALS: usize = 4;

/// Machines whose cursor is read at start.
pub const CURSOR_MACHINES: usize = 4;

/// The longest body [`super::json::render_batch`] can produce for one batch;
/// [`super::arena`] sizes the request region from it.
pub const WORST_BODY: usize = 4859;

/// First retry delay.
pub const BACKOFF_BASE_SECS: u32 = 5;

/// Longest retry delay.
pub const BACKOFF_CAP_SECS: u32 = 600;

/// Delay after a status that says the board is misconfigured.
pub const REFUSED_SECS: u32 = 1800;

/// What the pusher is doing, for `jura_push_state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum State {
    /// No endpoint or token provisioned.
    Disabled,
    /// The provisioned URL does not parse.
    BadEndpoint,
    /// The URL's scheme needs a connector this build lacks.
    NoConnector,
    /// No network.
    Offline,
    /// Everything sent.
    Idle,
    /// A request is under way.
    Sending,
    /// Waiting to retry after a failure.
    Backoff,
    /// The backend refused the board's credentials or URL.
    Refused,
    /// Events are waiting but no machine serial is known for them.
    NoMachine,
    /// Waiting for the wall clock, without which no certificate validates.
    NoClock,
    /// Waiting for the hardware RNG's entropy source.
    NoEntropy,
    /// Too little free heap to start a TLS handshake.
    LowMemory,
}

impl State {
    /// Every state, in label order.
    pub const ALL: [Self; 12] = [
        Self::Disabled,
        Self::BadEndpoint,
        Self::NoConnector,
        Self::Offline,
        Self::Idle,
        Self::Sending,
        Self::Backoff,
        Self::Refused,
        Self::NoMachine,
        Self::NoClock,
        Self::NoEntropy,
        Self::LowMemory,
    ];

    /// The `state` label value.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::BadEndpoint => "bad_endpoint",
            Self::NoConnector => "no_connector",
            Self::Offline => "offline",
            Self::Idle => "idle",
            Self::Sending => "sending",
            Self::Backoff => "backoff",
            Self::Refused => "refused",
            Self::NoMachine => "no_machine",
            Self::NoClock => "no_clock",
            Self::NoEntropy => "no_entropy",
            Self::LowMemory => "low_memory",
        }
    }
}

/// How one request ended, for `jura_push_requests_total`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Result {
    /// `2xx`.
    Ok,
    /// A `4xx` that refuses the batch; it was stepped past.
    Dropped,
    /// A status that refuses the board's configuration.
    Refused,
    /// `5xx`, `408` or `429`.
    ServerError,
    /// DNS, connect, timeout or a broken connection.
    NetworkError,
    /// An answer that is not readable HTTP, or a `2xx` body that is not the
    /// expected JSON.
    ProtocolError,
}

impl Result {
    /// Every result, in label order.
    pub const ALL: [Self; 6] = [
        Self::Ok,
        Self::Dropped,
        Self::Refused,
        Self::ServerError,
        Self::NetworkError,
        Self::ProtocolError,
    ];

    /// The `result` label value.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Dropped => "dropped",
            Self::Refused => "refused",
            Self::ServerError => "server_error",
            Self::NetworkError => "network_error",
            Self::ProtocolError => "protocol_error",
        }
    }

    /// Index into [`Stats::requests`].
    pub const fn index(self) -> usize {
        self as usize
    }

    /// What an HTTP status means for the batch that drew it.
    pub const fn of_status(status: u16) -> Self {
        match status {
            200..=299 => Self::Ok,
            401 | 403 | 404 | 405 | 415 | 300..=399 => Self::Refused,
            408 | 429 => Self::ServerError,
            400..=499 => Self::Dropped,
            _ => Self::ServerError,
        }
    }
}

/// Counters and gauges for `/metrics`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    /// Current state.
    pub state: State,
    /// Events and signals newly stored by the backend.
    pub inserted: u32,
    /// Events and signals the backend already had.
    pub duplicates: u32,
    /// Events and signals in batches a `4xx` refused.
    pub dropped: u32,
    /// Requests by [`Result::index`].
    pub requests: [u32; Result::ALL.len()],
    /// Events-ring records past the position at the last scan.
    pub backlog: u32,
    /// When the backend last answered `2xx`.
    pub last_success: Option<Uptime>,
    /// Signals lost to a full queue.
    pub signals_dropped: u32,
    /// The TLS connector's figures, for an `https://` endpoint.
    pub tls: Option<TlsStats>,
}

impl Stats {
    /// All zero, in `state`.
    pub const fn new(state: State) -> Self {
        Self {
            state,
            inserted: 0,
            duplicates: 0,
            dropped: 0,
            requests: [0; Result::ALL.len()],
            backlog: 0,
            last_success: None,
            signals_dropped: 0,
            tls: None,
        }
    }
}

/// Exponential backoff with jitter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Backoff {
    failures: u32,
}

impl Backoff {
    /// Counts one failure and returns the delay before the next attempt:
    /// uniformly between half and all of `BASE × 2^(failures−1)`, capped at
    /// [`BACKOFF_CAP_SECS`]. `random` is any 32 random bits.
    pub fn fail(&mut self, random: u32) -> u32 {
        self.failures = self.failures.saturating_add(1);
        let shift = (self.failures - 1).min(16);
        let full = BACKOFF_BASE_SECS
            .saturating_mul(1 << shift)
            .min(BACKOFF_CAP_SECS);
        full / 2 + random % (full - full / 2 + 1)
    }

    /// Forgets the failures.
    pub fn reset(&mut self) {
        self.failures = 0;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Position {
    /// The backend's cursors are still being read.
    Unknown,
    /// Resume after the last record matching one of these.
    After(Vec<Identity, CURSOR_MACHINES>),
}

/// One request's content.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Batch {
    /// The `machine` field: the events' machine, or for a signals-only batch
    /// the machine in range, if known.
    pub machine: Option<u16>,
    /// Events, in ring order.
    pub events: Vec<EventItem, BATCH_EVENTS>,
    /// Signals, oldest first.
    pub signals: Vec<SignalItem, BATCH_SIGNALS>,
}

impl Batch {
    /// Whether there is nothing to send.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty() && self.signals.is_empty()
    }
}

/// What the caller does after [`Delivery::settle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settled {
    /// Remove queued signals up to and including this `seq`.
    pub signals_through: Option<u32>,
    /// Seconds to wait before the next request; 0 means go on at once.
    pub wait_secs: u32,
}

/// The candidates one pass over the Events ring found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScanOutcome {
    /// The first records past the position, in ring order.
    pub candidates: Vec<EventItem, BATCH_EVENTS>,
    /// All records past the position, candidates included.
    pub pending: u32,
    /// Whether a record matching the position was found; when not, the
    /// candidates start at the oldest record.
    pub matched: bool,
}

/// One pass over the Events ring, oldest record first, filling a
/// caller-owned [`ScanOutcome`].
#[derive(Debug)]
pub struct Scan<'a> {
    marks: Vec<Identity, CURSOR_MACHINES>,
    outcome: &'a mut ScanOutcome,
}

impl Scan<'_> {
    /// Feeds the next record.
    pub fn offer(&mut self, view: RecordView<'_>) {
        let Some(item) = EventItem::from_view(view) else {
            return;
        };
        self.offer_item(item);
    }

    /// Feeds the next record, already converted.
    pub fn offer_item(&mut self, item: EventItem) {
        let outcome = &mut *self.outcome;
        if self.marks.contains(&item.identity()) {
            outcome.candidates.clear();
            outcome.pending = 0;
            outcome.matched = true;
            return;
        }
        outcome.pending = outcome.pending.saturating_add(1);
        let _ = outcome.candidates.push(item);
    }
}

/// The delivery state machine. See the module docs.
#[derive(Debug)]
pub struct Delivery {
    position: Position,
    cursors: Vec<(u16, Option<Identity>), CURSOR_MACHINES>,
    backoff: Backoff,
    stats: Stats,
}

impl Default for Delivery {
    fn default() -> Self {
        Self::new()
    }
}

impl Delivery {
    /// A board that has not asked the backend anything yet.
    pub const fn new() -> Self {
        Self {
            position: Position::Unknown,
            cursors: Vec::new(),
            backoff: Backoff { failures: 0 },
            stats: Stats::new(State::Idle),
        }
    }

    /// The counters, with the current state.
    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    /// Sets the state reported on `/metrics`.
    pub fn set_state(&mut self, state: State) {
        self.stats.state = state;
    }

    /// The next machine whose cursor must be read before the ring can be
    /// scanned, given the machines on record. Once every one is read the
    /// position is known and this returns `None` for good.
    ///
    /// With no machine on record there is nothing to read and no position:
    /// events wait (see [`Delivery::scan`]) and signals still go.
    pub fn cursor_needed(&mut self, machines: impl Iterator<Item = u16>) -> Option<u16> {
        if self.position != Position::Unknown {
            return None;
        }
        let mut any = false;
        for machine in machines.take(CURSOR_MACHINES) {
            any = true;
            if !self.cursors.iter().any(|(m, _)| *m == machine) {
                return Some(machine);
            }
        }
        if any {
            let marks = self.cursors.iter().filter_map(|(_, c)| *c).collect();
            self.position = Position::After(marks);
            self.cursors.clear();
        }
        None
    }

    /// Records the answer to `GET /v1/cursor?machine=<machine>`: `Ok` with the
    /// backend's cursor (`None` for `{}`), or the failed request's result.
    /// Returns the seconds to wait before the next request.
    pub fn cursor_read(
        &mut self,
        machine: u16,
        answer: core::result::Result<Option<Identity>, Result>,
        now: Uptime,
        random: u32,
    ) -> u32 {
        match answer {
            Ok(cursor) => {
                self.count(Result::Ok, now);
                if !self.cursors.iter().any(|(m, _)| *m == machine) {
                    let _ = self.cursors.push((machine, cursor));
                }
                0
            }
            Err(result) => self.fail(result, random),
        }
    }

    /// Records how a heartbeat ended. Returns the seconds to wait before the
    /// next request.
    ///
    /// The cursor in its answer is not used: the position already is at or
    /// past it.
    pub fn heartbeat_settled(&mut self, result: Result, now: Uptime, random: u32) -> u32 {
        if result == Result::Ok {
            self.count(result, now);
            0
        } else {
            self.fail(result, random)
        }
    }

    /// Starts a pass over the Events ring that fills `outcome`, or `None`
    /// while the position is unknown. Clears `outcome` either way.
    pub fn scan<'a>(&self, outcome: &'a mut ScanOutcome) -> Option<Scan<'a>> {
        outcome.candidates.clear();
        outcome.pending = 0;
        outcome.matched = false;
        match &self.position {
            Position::Unknown => None,
            Position::After(marks) => Some(Scan {
                marks: marks.clone(),
                outcome,
            }),
        }
    }

    /// Builds the next request from a scan's candidates (already dated) and
    /// the queued signals.
    ///
    /// `machine_of` attributes an event to a machine serial; the batch takes
    /// the first candidate's machine and stops at the first event of another.
    /// Signals ride along when there are no events or the events belong to
    /// `live_machine`, so the backend stores them with the right machine.
    pub fn prepare(
        &mut self,
        scan: Option<&ScanOutcome>,
        machine_of: impl Fn(&EventItem) -> Option<u16>,
        signals: impl Iterator<Item = SignalItem>,
        live_machine: Option<u16>,
    ) -> Batch {
        let mut batch = Batch::default();
        self.prepare_into(&mut batch, scan, machine_of, signals, live_machine);
        batch
    }

    /// [`Delivery::prepare`], writing into `batch` in place.
    pub fn prepare_into(
        &mut self,
        batch: &mut Batch,
        scan: Option<&ScanOutcome>,
        machine_of: impl Fn(&EventItem) -> Option<u16>,
        signals: impl Iterator<Item = SignalItem>,
        live_machine: Option<u16>,
    ) {
        batch.machine = None;
        batch.events.clear();
        batch.signals.clear();
        if let Some(scan) = scan {
            self.stats.backlog = scan.pending;
            let mut blocked = false;
            for event in &scan.candidates {
                let Some(machine) = machine_of(event) else {
                    blocked = batch.events.is_empty();
                    break;
                };
                if batch.machine.is_some_and(|m| m != machine) {
                    break;
                }
                batch.machine = Some(machine);
                let _ = batch.events.push(*event);
            }
            if blocked {
                self.stats.state = State::NoMachine;
            }
        }
        if batch.events.is_empty() || batch.machine == live_machine {
            if batch.events.is_empty() {
                batch.machine = live_machine;
            }
            for signal in signals.take(BATCH_SIGNALS) {
                let _ = batch.signals.push(signal);
            }
        }
    }

    /// Records how a request for `batch` ended: `Ok` with the parsed `2xx`
    /// body, or the result of a failed one.
    pub fn settle(
        &mut self,
        batch: &Batch,
        answer: core::result::Result<Ack, Result>,
        now: Uptime,
        random: u32,
    ) -> Settled {
        let past = |delivery: &mut Self| {
            if let Some(last) = batch.events.last() {
                let mut marks = Vec::new();
                let _ = marks.push(last.identity());
                delivery.position = Position::After(marks);
            }
            Settled {
                signals_through: batch.signals.last().map(|s| s.seq),
                wait_secs: 0,
            }
        };
        match answer {
            Ok(ack) => {
                self.count(Result::Ok, now);
                self.stats.inserted = self.stats.inserted.saturating_add(ack.inserted);
                self.stats.duplicates = self.stats.duplicates.saturating_add(ack.duplicates);
                self.stats.backlog = self.stats.backlog.saturating_sub(batch.events.len() as u32);
                past(self)
            }
            Err(Result::Dropped) => {
                self.count(Result::Dropped, now);
                self.backoff.reset();
                let items = batch.events.len() + batch.signals.len();
                self.stats.dropped = self.stats.dropped.saturating_add(items as u32);
                self.stats.backlog = self.stats.backlog.saturating_sub(batch.events.len() as u32);
                past(self)
            }
            Err(result) => Settled {
                signals_through: None,
                wait_secs: self.fail(result, random),
            },
        }
    }

    fn count(&mut self, result: Result, now: Uptime) {
        let slot = &mut self.stats.requests[result.index()];
        *slot = slot.saturating_add(1);
        if result == Result::Ok {
            self.stats.last_success = Some(now);
            self.backoff.reset();
            if matches!(self.stats.state, State::Backoff | State::Refused) {
                self.stats.state = State::Sending;
            }
        }
    }

    fn fail(&mut self, result: Result, random: u32) -> u32 {
        let slot = &mut self.stats.requests[result.index()];
        *slot = slot.saturating_add(1);
        if result == Result::Refused {
            self.stats.state = State::Refused;
            REFUSED_SECS
        } else {
            self.stats.state = State::Backoff;
            self.backoff.fail(random)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::History;
    use crate::push::json::render_batch;
    use crate::push::ledger::Ledger;
    use crate::push::signal::{SignalKind, SignalQueue};
    use crate::record::{Baseline, BrewTiming, Event, ProductDelta, RecipeDetail, Ring, Stamp};
    use std::collections::BTreeSet;
    use std::vec::Vec as StdVec;

    /// An Events ring as encoded bytes, oldest first.
    #[derive(Default)]
    struct FlashRing(StdVec<StdVec<u8>>);

    impl FlashRing {
        fn push(&mut self, event: Event) {
            let mut buf = [0u8; 64];
            let len = event.encode(&mut buf).unwrap();
            self.0.push(buf[..len].to_vec());
        }

        /// Drops the oldest `n` records, as a recycled page would.
        fn wrap(&mut self, n: usize) {
            self.0.drain(..n);
        }

        fn scan(&self, delivery: &Delivery) -> Option<ScanOutcome> {
            let mut outcome = ScanOutcome::default();
            let mut scan = delivery.scan(&mut outcome)?;
            for bytes in &self.0 {
                scan.offer(RecordView::decode(bytes).unwrap());
            }
            Some(outcome)
        }
    }

    fn brew(minute: u32, total: u32) -> Event {
        Event::new(
            Stamp::Unix(29_942_520 + minute),
            17,
            total,
            ProductDelta::new(3, 1),
        )
        .with_timing(BrewTiming::new(u64::from(minute % 60), Some(30)))
    }

    /// The backend: stored identities per machine and the cursor rule.
    #[derive(Default)]
    struct Backend {
        stored: BTreeSet<(u16, u16, u8, u32, u32, u8)>,
        cursor: StdVec<(u16, Identity)>,
        signals: BTreeSet<(u16, u32)>,
    }

    impl Backend {
        fn cursor(&self, machine: u16) -> Option<Identity> {
            self.cursor
                .iter()
                .find(|(m, _)| *m == machine)
                .map(|(_, c)| *c)
        }

        fn ingest(&mut self, batch: &Batch) -> Ack {
            let mut ack = Ack::default();
            for e in &batch.events {
                let id = e.identity();
                let key = (
                    batch.machine.unwrap(),
                    id.boot,
                    id.clock,
                    id.t,
                    id.total,
                    id.code,
                );
                if self.stored.insert(key) {
                    ack.inserted += 1;
                } else {
                    ack.duplicates += 1;
                }
            }
            for s in &batch.signals {
                if self.signals.insert((s.boot, s.seq)) {
                    ack.inserted += 1;
                } else {
                    ack.duplicates += 1;
                }
            }
            if let (Some(machine), Some(last)) = (batch.machine, batch.events.last()) {
                self.cursor.retain(|(m, _)| *m != machine);
                self.cursor.push((machine, last.identity()));
            }
            ack
        }
    }

    const MACHINE: u16 = 4242;

    /// Reads every cursor the delivery asks for from `backend`.
    fn start(delivery: &mut Delivery, backend: &Backend, machines: &[u16]) {
        while let Some(m) = delivery.cursor_needed(machines.iter().copied()) {
            delivery.cursor_read(m, Ok(backend.cursor(m)), Uptime::from_secs(1), 0);
        }
    }

    /// Runs request after request until the ring and the queue are drained.
    /// Returns the event counts of the batches sent.
    fn drain(
        delivery: &mut Delivery,
        ring: &FlashRing,
        backend: &mut Backend,
        machine_of: &dyn Fn(&EventItem) -> Option<u16>,
    ) -> StdVec<usize> {
        let mut sizes = StdVec::new();
        loop {
            let scan = ring.scan(delivery);
            let batch = delivery.prepare(
                scan.as_ref(),
                machine_of,
                core::iter::empty(),
                Some(MACHINE),
            );
            if batch.is_empty() {
                return sizes;
            }
            sizes.push(batch.events.len());
            let ack = backend.ingest(&batch);
            let settled = delivery.settle(&batch, Ok(ack), Uptime::from_secs(2), 0);
            assert_eq!(settled.wait_secs, 0);
            assert!(sizes.len() < 100, "no progress");
        }
    }

    fn one_machine(_: &EventItem) -> Option<u16> {
        Some(MACHINE)
    }

    fn ring_of(n: u32) -> FlashRing {
        let mut ring = FlashRing::default();
        for i in 0..n {
            ring.push(brew(i, 1000 + i));
        }
        ring
    }

    #[test]
    fn a_fresh_backend_gets_the_whole_ring_in_batches() {
        let ring = ring_of(3 * BATCH_EVENTS as u32);
        let mut backend = Backend::default();
        let mut delivery = Delivery::new();
        assert!(delivery.scan(&mut ScanOutcome::default()).is_none());
        start(&mut delivery, &backend, &[MACHINE]);
        assert_eq!(
            drain(&mut delivery, &ring, &mut backend, &one_machine),
            [BATCH_EVENTS; 3]
        );
        assert_eq!(backend.stored.len(), 3 * BATCH_EVENTS);
        assert_eq!(delivery.stats().inserted, 3 * BATCH_EVENTS as u32);
        assert_eq!(delivery.stats().duplicates, 0);
        assert_eq!(delivery.stats().backlog, 0);
        assert_eq!(delivery.stats().requests[Result::Ok.index()], 4);
    }

    #[test]
    fn a_heartbeat_leaves_the_position_alone() {
        let mut ring = ring_of(5);
        let mut backend = Backend::default();
        let mut delivery = Delivery::new();
        start(&mut delivery, &backend, &[MACHINE]);
        drain(&mut delivery, &ring, &mut backend, &one_machine);
        ring.push(brew(5, 1005));

        let position = delivery.position.clone();
        assert_eq!(
            delivery.heartbeat_settled(Result::Ok, Uptime::from_secs(600), 0),
            0
        );
        assert_eq!(delivery.stats().last_success, Some(Uptime::from_secs(600)));
        assert!(delivery.heartbeat_settled(Result::ServerError, Uptime::from_secs(1200), 0) > 0);
        assert_eq!(delivery.stats().state, State::Backoff);
        assert_eq!(delivery.position, position);
        assert_eq!(delivery.cursor_needed([MACHINE].into_iter()), None);
        assert_eq!(ring.scan(&delivery).unwrap().pending, 1);
    }

    #[test]
    fn a_reboot_resumes_after_the_backend_cursor() {
        let mut ring = ring_of(30);
        let mut backend = Backend::default();
        let mut delivery = Delivery::new();
        start(&mut delivery, &backend, &[MACHINE]);
        drain(&mut delivery, &ring, &mut backend, &one_machine);

        for i in 30..35 {
            ring.push(brew(i, 1000 + i));
        }
        let mut rebooted = Delivery::new();
        start(&mut rebooted, &backend, &[MACHINE]);
        let scan = ring.scan(&rebooted).unwrap();
        assert!(scan.matched);
        assert_eq!(scan.pending, 5);
        assert_eq!(scan.candidates[0].total, 1030);
        drain(&mut rebooted, &ring, &mut backend, &one_machine);
        assert_eq!(rebooted.stats().duplicates, 0);
        assert_eq!(backend.stored.len(), 35);
    }

    #[test]
    fn a_cursor_the_ring_no_longer_holds_replays_from_the_oldest_record() {
        let mut ring = ring_of(20);
        let mut backend = Backend::default();
        let mut delivery = Delivery::new();
        start(&mut delivery, &backend, &[MACHINE]);
        drain(&mut delivery, &ring, &mut backend, &one_machine);

        // Twenty more brews and a ring that recycled everything sent so far.
        for i in 20..40 {
            ring.push(brew(i, 1000 + i));
        }
        ring.wrap(25);
        let mut rebooted = Delivery::new();
        start(&mut rebooted, &backend, &[MACHINE]);
        let scan = ring.scan(&rebooted).unwrap();
        assert!(!scan.matched);
        assert_eq!(scan.pending, 15);
        drain(&mut rebooted, &ring, &mut backend, &one_machine);
        // Records 20..25 were recycled before anything sent them.
        assert_eq!(backend.stored.len(), 35);
        assert_eq!(rebooted.stats().duplicates, 0);
    }

    #[test]
    fn records_sharing_the_cursor_identity_resume_after_the_last_of_them() {
        let mut ring = FlashRing::default();
        ring.push(brew(0, 1000));
        ring.push(brew(1, 1001));
        ring.push(brew(1, 1001));
        ring.push(brew(2, 1002));
        let mut backend = Backend::default();
        backend.cursor.push((
            MACHINE,
            EventItem::from_view(RecordView::decode(&ring.0[1]).unwrap())
                .unwrap()
                .identity(),
        ));
        let mut delivery = Delivery::new();
        start(&mut delivery, &backend, &[MACHINE]);
        let scan = ring.scan(&delivery).unwrap();
        assert_eq!(scan.pending, 1);
        assert_eq!(scan.candidates[0].total, 1002);
    }

    #[test]
    fn a_boot_id_that_went_backwards_does_not_hide_records() {
        // A power loss restarts the boot counter: the newer records carry a
        // lower boot id and an uptime stamp.
        let mut ring = FlashRing::default();
        ring.push(brew(0, 1000));
        let mut backend = Backend::default();
        let mut delivery = Delivery::new();
        start(&mut delivery, &backend, &[MACHINE]);
        drain(&mut delivery, &ring, &mut backend, &one_machine);
        ring.push(Event::new(
            Stamp::Uptime(2),
            1,
            1001,
            ProductDelta::new(3, 1),
        ));
        ring.push(Event::new(
            Stamp::Uptime(5),
            1,
            1002,
            ProductDelta::new(2, 1),
        ));
        let mut rebooted = Delivery::new();
        start(&mut rebooted, &backend, &[MACHINE]);
        assert_eq!(drain(&mut rebooted, &ring, &mut backend, &one_machine), [2]);
        assert_eq!(backend.stored.len(), 3);
    }

    #[test]
    fn a_reboot_between_send_and_ack_resends_as_duplicates() {
        let ring = ring_of(5);
        let mut backend = Backend::default();
        let mut delivery = Delivery::new();
        start(&mut delivery, &backend, &[MACHINE]);
        let scan = ring.scan(&delivery).unwrap();
        let batch = delivery.prepare(Some(&scan), one_machine, core::iter::empty(), Some(MACHINE));
        backend.ingest(&batch);
        // The board resets before reading the answer, and the backend's
        // cursor is the batch's last event.
        let mut rebooted = Delivery::new();
        start(&mut rebooted, &backend, &[MACHINE]);
        assert_eq!(ring.scan(&rebooted).unwrap().pending, 0);

        // Had the backend not committed it, the same batch goes again and
        // nothing is stored twice.
        let mut fresh = Backend::default();
        fresh.ingest(&batch);
        fresh.cursor.clear();
        let mut rebooted = Delivery::new();
        start(&mut rebooted, &fresh, &[MACHINE]);
        drain(&mut rebooted, &ring, &mut fresh, &one_machine);
        assert_eq!(rebooted.stats().duplicates, 5);
        assert_eq!(fresh.stored.len(), 5);
    }

    #[test]
    fn an_outage_backs_off_then_resends_the_same_batch() {
        let ring = ring_of(3);
        let mut backend = Backend::default();
        let mut delivery = Delivery::new();
        start(&mut delivery, &backend, &[MACHINE]);
        let scan = ring.scan(&delivery).unwrap();
        let batch = delivery.prepare(Some(&scan), one_machine, core::iter::empty(), Some(MACHINE));

        let mut waits = StdVec::new();
        for (i, result) in [
            Result::NetworkError,
            Result::ServerError,
            Result::NetworkError,
            Result::ProtocolError,
        ]
        .into_iter()
        .cycle()
        .take(12)
        .enumerate()
        {
            let settled =
                delivery.settle(&batch, Err(result), Uptime::from_secs(i as u64), u32::MAX);
            assert_eq!(settled.signals_through, None);
            waits.push(settled.wait_secs);
        }
        assert_eq!(delivery.stats().state, State::Backoff);
        for (wait, full) in waits
            .iter()
            .zip([5, 10, 20, 40, 80, 160, 320, 600, 600, 600])
        {
            assert!(*wait >= full / 2 && *wait <= full, "{wait} vs {full}");
        }

        // A new brew lands during the outage; it queues behind the batch.
        let mut ring = ring;
        ring.push(brew(50, 2000));
        let scan = ring.scan(&delivery).unwrap();
        let again = delivery.prepare(Some(&scan), one_machine, core::iter::empty(), Some(MACHINE));
        assert_eq!(again.events[..3], batch.events[..]);
        assert_eq!(again.events[3].total, 2000);
        let settled = delivery.settle(&again, Ok(backend.ingest(&again)), Uptime::from_secs(99), 0);
        assert_eq!(settled.wait_secs, 0);
        assert_eq!(delivery.stats().last_success, Some(Uptime::from_secs(99)));
        assert_eq!(ring.scan(&delivery).unwrap().pending, 0);

        // The backoff starts over after a success.
        assert_eq!(
            delivery
                .settle(&again, Err(Result::NetworkError), Uptime::ZERO, u32::MAX)
                .wait_secs,
            5
        );
    }

    #[test]
    fn jitter_stays_within_half_to_full_delay() {
        for random in [0, 1, 7, 12345, u32::MAX] {
            let mut b = Backoff::default();
            for full in [5, 10, 20, 40, 80, 160, 320, 600, 600] {
                let d = b.fail(random);
                assert!(d >= full / 2 && d <= full, "{d} vs {full}");
            }
        }
    }

    #[test]
    fn a_refused_batch_is_dropped_and_stepped_past() {
        let ring = ring_of(BATCH_EVENTS as u32 + 4);
        let mut delivery = Delivery::new();
        start(&mut delivery, &Backend::default(), &[MACHINE]);
        let scan = ring.scan(&delivery).unwrap();
        let mut queue = SignalQueue::<8>::new();
        queue.push(Uptime::from_secs(1), SignalKind::Status("connected"));
        let batch = delivery.prepare(
            Some(&scan),
            one_machine,
            queue.iter().map(|s| s.item(7, 17, |_| None)),
            Some(MACHINE),
        );
        assert_eq!((batch.events.len(), batch.signals.len()), (BATCH_EVENTS, 1));
        let settled = delivery.settle(&batch, Err(Result::of_status(400)), Uptime::ZERO, 0);
        assert_eq!(
            settled,
            Settled {
                signals_through: Some(0),
                wait_secs: 0
            }
        );
        assert_eq!(delivery.stats().dropped, BATCH_EVENTS as u32 + 1);
        let scan = ring.scan(&delivery).unwrap();
        assert_eq!(scan.pending, 4);
        assert_eq!(scan.candidates[0].total, 1000 + BATCH_EVENTS as u32);
    }

    #[test]
    fn a_wrong_token_does_not_discard_the_ring() {
        let ring = ring_of(3);
        let mut delivery = Delivery::new();
        start(&mut delivery, &Backend::default(), &[MACHINE]);
        let scan = ring.scan(&delivery).unwrap();
        let batch = delivery.prepare(Some(&scan), one_machine, core::iter::empty(), Some(MACHINE));
        for status in [401, 403, 404, 405, 415, 301] {
            let settled = delivery.settle(&batch, Err(Result::of_status(status)), Uptime::ZERO, 0);
            assert_eq!(settled.wait_secs, REFUSED_SECS);
            assert_eq!(delivery.stats().state, State::Refused);
        }
        assert_eq!(ring.scan(&delivery).unwrap().pending, 3);
        assert_eq!(delivery.stats().dropped, 0);
        for (status, result) in [
            (408, Result::ServerError),
            (429, Result::ServerError),
            (413, Result::Dropped),
            (503, Result::ServerError),
            (204, Result::Ok),
        ] {
            assert_eq!(Result::of_status(status), result);
        }
    }

    #[test]
    fn a_failed_cursor_read_is_retried() {
        let mut delivery = Delivery::new();
        assert_eq!(delivery.cursor_needed([MACHINE].into_iter()), Some(MACHINE));
        let wait = delivery.cursor_read(MACHINE, Err(Result::NetworkError), Uptime::ZERO, 0);
        assert!(wait > 0);
        assert_eq!(delivery.cursor_needed([MACHINE].into_iter()), Some(MACHINE));
        assert_eq!(delivery.cursor_read(MACHINE, Ok(None), Uptime::ZERO, 0), 0);
        assert_eq!(delivery.cursor_needed([MACHINE].into_iter()), None);
        assert!(delivery.scan(&mut ScanOutcome::default()).is_some());
    }

    #[test]
    fn without_a_machine_events_wait_and_signals_go() {
        let ring = ring_of(2);
        let mut delivery = Delivery::new();
        assert_eq!(delivery.cursor_needed(core::iter::empty()), None);
        assert!(delivery.scan(&mut ScanOutcome::default()).is_none());
        let mut queue = SignalQueue::<8>::new();
        queue.push(Uptime::from_secs(1), SignalKind::Alert { bit: 1, on: true });
        let batch = delivery.prepare(
            ring.scan(&delivery).as_ref(),
            one_machine,
            queue.iter().map(|s| s.item(7, 17, |_| None)),
            None,
        );
        assert!(batch.events.is_empty());
        assert_eq!(batch.machine, None);
        assert_eq!(batch.signals.len(), 1);

        // A position but no serial for the candidates.
        start(&mut delivery, &Backend::default(), &[MACHINE]);
        let batch = delivery.prepare(
            ring.scan(&delivery).as_ref(),
            |_| None,
            core::iter::empty(),
            None,
        );
        assert!(batch.is_empty());
        assert_eq!(delivery.stats().state, State::NoMachine);
    }

    #[test]
    fn a_machine_change_mid_ring_splits_batches_and_holds_signals() {
        // Machine 1 until minute 5, a loaner (2) from then on.
        let mut ledger = Ledger::new();
        ledger.observe_baseline(
            &Baseline::new(Stamp::Unix(29_942_520), 17, 0, &[]).prefix,
            Some(1),
        );
        ledger.observe_baseline(
            &Baseline::new(Stamp::Unix(29_942_525), 17, 0, &[]).prefix,
            Some(2),
        );
        let history = History::new();
        let machine_of = |e: &EventItem| {
            let mut e = *e;
            e.date(&history);
            ledger.machine_for(e.at.map(|(unix, _)| unix), |p| {
                history.date_record(p, None).0
            })
        };

        let ring = ring_of(8);
        let mut backend = Backend::default();
        let mut delivery = Delivery::new();
        start(&mut delivery, &backend, &[1, 2]);
        let mut queue = SignalQueue::<8>::new();
        queue.push(Uptime::from_secs(1), SignalKind::Status("connected"));

        let scan = ring.scan(&delivery).unwrap();
        let batch = delivery.prepare(
            Some(&scan),
            machine_of,
            queue.iter().map(|s| s.item(7, 17, |_| None)),
            Some(2),
        );
        assert_eq!(batch.machine, Some(1));
        assert_eq!(batch.events.len(), 5);
        assert!(
            batch.signals.is_empty(),
            "the signal waits for a batch of the machine in range"
        );
        delivery.settle(&batch, Ok(backend.ingest(&batch)), Uptime::ZERO, 0);

        let scan = ring.scan(&delivery).unwrap();
        let batch = delivery.prepare(
            Some(&scan),
            machine_of,
            queue.iter().map(|s| s.item(7, 17, |_| None)),
            Some(2),
        );
        assert_eq!(batch.machine, Some(2));
        assert_eq!(batch.events.len(), 3);
        assert_eq!(batch.signals.len(), 1);
        let settled = delivery.settle(&batch, Ok(backend.ingest(&batch)), Uptime::ZERO, 0);
        queue.settle_through(settled.signals_through.unwrap());
        assert!(queue.is_empty());

        // A reboot reads both cursors and resumes after the later one.
        let mut rebooted = Delivery::new();
        start(&mut rebooted, &backend, &[1, 2]);
        assert_eq!(ring.scan(&rebooted).unwrap().pending, 0);
    }

    #[test]
    fn uptime_stamped_records_are_dated_through_an_anchor_when_there_is_one() {
        let mut history = History::new();
        // Boot 9 synced at uptime minute 10 = unix minute 29_942_530.
        let mut buf = [0u8; 64];
        let len = Baseline::anchor(9, 10, 0, 29_942_530)
            .encode(&mut buf)
            .unwrap();
        history.replay_record(Ring::Baseline, RecordView::decode(&buf[..len]).unwrap());

        let mut ring = FlashRing::default();
        ring.push(
            Event::new(Stamp::Uptime(4), 9, 1000, ProductDelta::new(3, 1))
                .with_timing(BrewTiming::new(4 * 60 + 7, Some(25))),
        );
        ring.push(Event::new(
            Stamp::Uptime(4),
            8,
            1001,
            ProductDelta::new(3, 1),
        ));
        let mut delivery = Delivery::new();
        start(&mut delivery, &Backend::default(), &[MACHINE]);
        let mut scan = ring.scan(&delivery).unwrap();
        for e in scan.candidates.iter_mut() {
            e.date(&history);
        }
        assert_eq!(
            scan.candidates[0].at,
            Some(((29_942_530 - 10 + 4) * 60 + 7, false))
        );
        assert_eq!(scan.candidates[1].at, None);

        let batch = delivery.prepare(Some(&scan), one_machine, core::iter::empty(), Some(MACHINE));
        let mut body = [0u8; WORST_BODY];
        let len = render_batch(&mut body, batch.machine, &batch.events, &batch.signals).unwrap();
        let body = core::str::from_utf8(&body[..len]).unwrap();
        assert!(
            body.contains(
                r#""t":4,"total":1000,"code":3,"n":1,"dur":25,"at":1796551447,"exact":false}"#
            ),
            "{body}"
        );
        assert!(
            body.contains(r#""t":4,"total":1001,"code":3,"n":1}"#),
            "{body}"
        );
    }

    #[test]
    fn a_reused_outcome_and_batch_start_empty() {
        let ring = ring_of(BATCH_EVENTS as u32 + 3);
        let mut delivery = Delivery::new();
        start(&mut delivery, &Backend::default(), &[MACHINE]);

        let mut outcome = ScanOutcome::default();
        let mut batch = Batch::default();
        for _ in 0..2 {
            let mut scan = delivery.scan(&mut outcome).unwrap();
            for bytes in &ring.0 {
                scan.offer(RecordView::decode(bytes).unwrap());
            }
            assert_eq!(outcome.candidates.len(), BATCH_EVENTS);
            assert_eq!(outcome.pending, BATCH_EVENTS as u32 + 3);
            delivery.prepare_into(
                &mut batch,
                Some(&outcome),
                one_machine,
                core::iter::empty(),
                Some(MACHINE),
            );
            assert_eq!(batch.events.len(), BATCH_EVENTS);
        }

        delivery.settle(&batch, Ok(Ack::default()), Uptime::from_secs(3), 0);
        let mut scan = delivery.scan(&mut outcome).unwrap();
        for bytes in &ring.0 {
            scan.offer(RecordView::decode(bytes).unwrap());
        }
        assert_eq!((outcome.candidates.len(), outcome.pending), (3, 3));
        assert!(outcome.matched);
        delivery.prepare_into(
            &mut batch,
            Some(&outcome),
            one_machine,
            core::iter::empty(),
            Some(MACHINE),
        );
        assert_eq!(batch.events.len(), 3);
        assert_eq!(batch.events[0].total, 1000 + BATCH_EVENTS as u32);
    }

    #[test]
    fn every_state_has_a_distinct_label() {
        let labels: BTreeSet<&str> = State::ALL.iter().map(|s| s.label()).collect();
        assert_eq!(labels.len(), State::ALL.len());
        assert!(labels.contains("no_clock") && labels.contains("low_memory"));
    }

    #[test]
    fn the_worst_case_batch_fits_the_request_buffer() {
        let event = EventItem {
            boot: u16::MAX,
            flags: u8::MAX,
            t: u32::MAX,
            total: u32::MAX,
            code: u8::MAX,
            n: u8::MAX,
            ml: Some(65_534),
            strength: Some(254),
            timing: Some(BrewTiming::new(59, Some(65_534))),
            recipe: RecipeDetail::new(254, 65_534),
            at: Some((i64::from(u32::MAX) * 60 + 59, false)),
        };
        let signal = SignalItem {
            run: u32::MAX,
            seq: u32::MAX,
            boot: u16::MAX,
            at: Some(i64::from(u32::MAX) * 60 + 59),
            kind: SignalKind::Status("abcdefghijklmnopqrstuvwxyz012345"),
        };
        let events = [event; BATCH_EVENTS];
        let signals = [signal; BATCH_SIGNALS];
        let mut buf = [0u8; 8192];
        let len = render_batch(&mut buf, Some(u16::MAX), &events, &signals).unwrap();
        assert_eq!(len, WORST_BODY);
    }
}
