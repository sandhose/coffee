//! Delivery of the Baseline ring: the machine's lifetime counters, one record
//! per `POST /v1/snapshots`.
//!
//! It runs beside [`super::delivery`], with a position and a backoff of its
//! own, and only ever has work once the events are drained. Nothing here asks
//! the pusher to sleep: a failure or a pause puts off the next snapshot, never
//! the next brew.
//!
//! # Pace
//!
//! The first run over a ring that has never been sent finds a year of
//! baselines. They go out [`BURST`] at a time, [`PAUSE_SECS`] apart: 300 take
//! about six hours. After that the ring gains one or two a day.
//!
//! # Outcomes
//!
//! | answer | position | next |
//! |---|---|---|
//! | `2xx` | past the record | at once within a burst |
//! | `400`, `413`, other `4xx` | past the record, unless in [`Doubt`] | at once within a burst, or after [`REFUSED_SECS`] |
//! | `401`, `403`, `404`, `405`, `415`, `3xx` | unchanged | after [`REFUSED_SECS`] |
//! | anything else | unchanged | after a backoff |

use heapless::Vec;

use super::MIN_UNIX_MINUTE;
use super::delivery::{Backoff, Doubt, REFUSED_SECS, Result};
use super::position::{Marks, Position};
use crate::clock::Uptime;
use crate::record::{
    CARE_KINDS, Flags, MAX_PRODUCTS, Prefix, ProductCount, RecordView, Stamp, TOTAL_CODE,
    is_care_code,
};

/// Snapshots sent back to back before a pause.
pub const BURST: u8 = 4;

/// Seconds between bursts.
pub const PAUSE_SECS: u32 = 300;

/// The longest body [`super::json::render_snapshot`] can produce.
pub const WORST_SNAPSHOT_BODY: usize = 1186;

/// The fields the backend identifies a snapshot by, besides its machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SnapshotId {
    /// Prefix `boot_id`.
    pub boot: u16,
    /// 1 when the prefix has `TIME_VALID`, else 0.
    pub clock: u8,
    /// Prefix `time`.
    pub t: u32,
    /// Prefix `total`.
    pub total: u32,
}

impl SnapshotId {
    /// The identity of the record with this prefix.
    pub const fn of(prefix: &Prefix) -> Self {
        Self {
            boot: prefix.boot_id,
            clock: prefix.flags.bits() & Flags::TIME_VALID.bits(),
            t: prefix.time,
            total: prefix.total,
        }
    }
}

/// One Baseline-ring record as the backend receives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotItem {
    /// The record's prefix.
    pub prefix: Prefix,
    /// Lifetime counters; empty when the item holds no record.
    pub counters: Vec<ProductCount, MAX_PRODUCTS>,
    /// Maintenance counters, if the record carries them.
    pub care: Option<[u16; CARE_KINDS]>,
    /// The record's machine serial, if it carries one.
    pub serial: Option<u16>,
}

impl Default for SnapshotItem {
    fn default() -> Self {
        Self::new()
    }
}

impl SnapshotItem {
    /// No record.
    pub const fn new() -> Self {
        Self {
            prefix: Prefix::new(Stamp::Uptime(0), 0, 0),
            counters: Vec::new(),
            care: None,
            serial: None,
        }
    }

    /// Whether it holds no record.
    pub fn is_empty(&self) -> bool {
        self.counters.is_empty()
    }

    /// The backend id of this snapshot.
    pub const fn id(&self) -> SnapshotId {
        SnapshotId::of(&self.prefix)
    }

    /// Takes the record, or stays empty when it is not a snapshot the backend
    /// would accept: no counters, or a `TIME_VALID` stamp before 2024.
    pub fn fill(&mut self, view: RecordView<'_>) {
        self.counters.clear();
        let prefix = view.prefix();
        if prefix.time_valid() && prefix.time < MIN_UNIX_MINUTE {
            return;
        }
        for counter in view.absolute_counters() {
            if counter.code != TOTAL_CODE
                && !is_care_code(counter.code)
                && !self.counters.iter().any(|c| c.code == counter.code)
            {
                let _ = self.counters.push(counter);
            }
        }
        self.prefix = *prefix;
        self.care = view.care();
        self.serial = view.machine_serial();
    }
}

/// One pass over the Baseline ring, oldest record first, leaving the first
/// snapshot past the position in a caller-owned [`SnapshotItem`].
#[derive(Debug)]
pub struct SnapshotScan<'a> {
    marks: Marks<SnapshotId>,
    item: &'a mut SnapshotItem,
}

impl SnapshotScan<'_> {
    /// Feeds the next record.
    pub fn offer(&mut self, view: RecordView<'_>) {
        // A shutdown record can share its prefix with a snapshot.
        if !view.has_absolute_counters() {
            return;
        }
        if self.marks.contains(&SnapshotId::of(view.prefix())) {
            self.item.counters.clear();
        } else if self.item.is_empty() {
            self.item.fill(view);
        }
    }
}

/// The delivery state machine. See the module docs.
#[derive(Debug, Default)]
pub struct SnapshotDelivery {
    position: Position<SnapshotId>,
    backoff: Backoff,
    doubt: Doubt,
    /// No request before this instant.
    not_before: Option<Uptime>,
    /// Requests settled since the last pause.
    burst: u8,
    /// The ring holds nothing past the position, until [`Self::wake`].
    drained: bool,
}

impl SnapshotDelivery {
    /// A board that has not asked the backend anything yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Tells the delivery that a baseline was written.
    pub fn wake(&mut self) {
        self.drained = false;
    }

    /// Tells the delivery that nothing can be sent until [`Self::wake`].
    pub fn set_drained(&mut self) {
        self.drained = true;
        self.burst = 0;
    }

    /// Seconds until the next request may go, 0 for now, or `None` when there
    /// is nothing to send.
    pub fn wait_secs(&self, now: Uptime) -> Option<u32> {
        if self.drained {
            return None;
        }
        let millis = self
            .not_before
            .map_or(0, |at| at.as_millis().saturating_sub(now.as_millis()));
        Some(u32::try_from(millis.div_ceil(1000)).unwrap_or(u32::MAX))
    }

    /// The next machine whose cursor must be read before the ring can be
    /// scanned; see [`Position::cursor_needed`].
    pub fn cursor_needed(&mut self, machines: impl Iterator<Item = u16>) -> Option<u16> {
        self.position.cursor_needed(machines)
    }

    /// Records the answer to `GET /v1/snapshots/cursor?machine=<machine>`.
    pub fn cursor_read(
        &mut self,
        machine: u16,
        answer: core::result::Result<Option<SnapshotId>, Result>,
        now: Uptime,
        random: u32,
    ) {
        match answer {
            Ok(cursor) => {
                self.backoff.reset();
                self.position.cursor_read(machine, cursor);
            }
            Err(result) => self.put_off(result, now, random),
        }
    }

    /// Starts a pass over the Baseline ring that leaves the next snapshot in
    /// `item`, or `None` while the position is unknown.
    pub fn scan<'a>(&self, item: &'a mut SnapshotItem) -> Option<SnapshotScan<'a>> {
        item.counters.clear();
        let marks = self.position.marks()?.clone();
        Some(SnapshotScan { marks, item })
    }

    /// Records how the request for the snapshot `id` ended.
    pub fn settle(&mut self, id: SnapshotId, result: Result, now: Uptime, random: u32) {
        match result {
            Result::Ok => self.doubt.accepted(),
            Result::Dropped if self.doubt.refused() => {}
            Result::Dropped => return self.put_off(Result::Refused, now, random),
            _ => return self.put_off(result, now, random),
        }
        self.backoff.reset();
        self.position.step_past(id);
        self.burst += 1;
        if self.burst >= BURST {
            self.burst = 0;
            self.not_before = Some(after(now, PAUSE_SECS));
        }
    }

    /// Waits before trying again after a failure.
    pub fn put_off(&mut self, result: Result, now: Uptime, random: u32) {
        let secs = match result {
            Result::Refused => REFUSED_SECS,
            _ => self.backoff.fail(random),
        };
        self.not_before = Some(after(now, secs));
    }
}

fn after(now: Uptime, secs: u32) -> Uptime {
    Uptime::from_millis(now.as_millis() + u64::from(secs) * 1000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anchors::BootAnchors;
    use crate::push::json::{parse_snapshot_cursor, render_snapshot};
    use crate::record::{Baseline, MAX_LEN};
    use std::string::String;
    use std::vec::Vec as StdVec;

    const MACHINE: u16 = 100;
    const MIDNIGHT: u32 = 29_942_580;

    /// A Baseline ring as encoded bytes, oldest first.
    #[derive(Default)]
    struct FlashRing(StdVec<StdVec<u8>>);

    impl FlashRing {
        fn push(&mut self, baseline: Baseline<'_>) {
            let mut buf = [0u8; MAX_LEN];
            let len = baseline.encode(&mut buf).unwrap();
            self.0.push(buf[..len].to_vec());
        }

        /// `days` midnights with the records other than snapshots in between.
        fn of_days(days: u32) -> Self {
            let mut ring = Self::default();
            for day in 0..days {
                let total = 1000 + day * 30;
                let at = Stamp::Unix(MIDNIGHT + day * 1440);
                let counters = [ProductCount::new(2, 400 + day), ProductCount::new(3, 600)];
                ring.push(Baseline::anchor(
                    day as u16,
                    1,
                    total,
                    MIDNIGHT + day * 1440 - 3,
                ));
                ring.push(
                    Baseline::new(at, 17, total, &counters)
                        .with_care([1, 0, 2, 0, 3, 0])
                        .with_machine_serial(MACHINE),
                );
                // A shutdown in the same minute shares the whole prefix.
                ring.push(Baseline::new(at, 17, total, &[]));
            }
            ring
        }

        fn next(&self, delivery: &SnapshotDelivery) -> Option<SnapshotItem> {
            let mut item = SnapshotItem::new();
            let mut scan = delivery.scan(&mut item)?;
            for bytes in &self.0 {
                scan.offer(RecordView::decode(bytes).unwrap());
            }
            (!item.is_empty()).then_some(item)
        }
    }

    #[derive(Default)]
    struct Backend {
        rows: StdVec<SnapshotId>,
        cursor: Option<SnapshotId>,
        duplicates: usize,
    }

    impl Backend {
        fn ingest(&mut self, id: SnapshotId) -> Result {
            if self.rows.contains(&id) {
                self.duplicates += 1;
            } else {
                self.rows.push(id);
            }
            self.cursor = Some(id);
            Result::Ok
        }
    }

    fn start(delivery: &mut SnapshotDelivery, backend: &Backend) {
        while let Some(m) = delivery.cursor_needed([MACHINE].into_iter()) {
            delivery.cursor_read(m, Ok(backend.cursor), Uptime::ZERO, 0);
        }
    }

    /// Sends until the ring is drained, answering with `answer`; returns the
    /// uptime it ended at.
    fn drain(
        delivery: &mut SnapshotDelivery,
        ring: &FlashRing,
        mut now: Uptime,
        mut answer: impl FnMut(SnapshotId) -> Result,
    ) -> Uptime {
        for _ in 0..1000 {
            let Some(wait) = delivery.wait_secs(now) else {
                return now;
            };
            now = after(now, wait);
            match ring.next(delivery) {
                Some(item) => delivery.settle(item.id(), answer(item.id()), now, 0),
                None => delivery.set_drained(),
            }
        }
        panic!("no progress");
    }

    #[test]
    fn delivering_the_ring_twice_stores_it_once() {
        let ring = FlashRing::of_days(10);
        let mut backend = Backend::default();
        for _ in 0..2 {
            backend.cursor = None;
            let mut delivery = SnapshotDelivery::new();
            start(&mut delivery, &backend);
            drain(&mut delivery, &ring, Uptime::ZERO, |id| backend.ingest(id));
        }
        assert_eq!(backend.rows.len(), 10);
        assert_eq!(backend.duplicates, 10);
        assert!(backend.rows.is_sorted_by_key(|id| id.t));
    }

    #[test]
    fn a_reboot_resumes_after_the_backend_cursor() {
        let mut ring = FlashRing::of_days(5);
        let mut backend = Backend::default();
        let mut delivery = SnapshotDelivery::new();
        start(&mut delivery, &backend);
        drain(&mut delivery, &ring, Uptime::ZERO, |id| backend.ingest(id));

        ring.0.extend(FlashRing::of_days(7).0.split_off(5 * 3));
        let mut rebooted = SnapshotDelivery::new();
        start(&mut rebooted, &backend);
        drain(&mut rebooted, &ring, Uptime::ZERO, |id| backend.ingest(id));
        assert_eq!(backend.rows.len(), 7);
        assert_eq!(backend.duplicates, 0);
    }

    #[test]
    fn a_cursor_the_ring_no_longer_holds_replays_from_the_oldest_record() {
        let mut ring = FlashRing::of_days(6);
        let mut backend = Backend::default();
        backend.ingest(ring.next(&started()).unwrap().id());
        ring.0.drain(..2 * 3);
        let mut delivery = SnapshotDelivery::new();
        start(&mut delivery, &backend);
        drain(&mut delivery, &ring, Uptime::ZERO, |id| backend.ingest(id));
        assert_eq!(backend.rows.len(), 5);
    }

    fn started() -> SnapshotDelivery {
        let mut delivery = SnapshotDelivery::new();
        start(&mut delivery, &Backend::default());
        delivery
    }

    #[test]
    fn a_failure_resends_the_same_record_after_a_backoff() {
        let ring = FlashRing::of_days(3);
        let mut delivery = started();
        let first = ring.next(&delivery).unwrap().id();
        for (failure, least) in [
            (Result::NetworkError, 2),
            (Result::ServerError, 5),
            (Result::ProtocolError, 10),
            (Result::Refused, REFUSED_SECS),
        ] {
            delivery.settle(first, failure, Uptime::ZERO, 0);
            assert!(delivery.wait_secs(Uptime::ZERO).unwrap() >= least);
            assert_eq!(ring.next(&delivery).unwrap().id(), first);
        }
        let mut backend = Backend::default();
        drain(&mut delivery, &ring, Uptime::ZERO, |id| backend.ingest(id));
        assert_eq!(backend.rows.len(), 3);
        assert_eq!(backend.rows[0], first);
    }

    #[test]
    fn a_4xx_drops_only_that_record() {
        let ring = FlashRing::of_days(4);
        let mut backend = Backend::default();
        let bad = MIDNIGHT + 1440;
        drain(&mut started(), &ring, Uptime::ZERO, |id| {
            if id.t == bad {
                Result::of_status(400)
            } else {
                backend.ingest(id)
            }
        });
        let days: StdVec<u32> = backend
            .rows
            .iter()
            .map(|r| (r.t - MIDNIGHT) / 1440)
            .collect();
        assert_eq!(days, [0, 2, 3]);
    }

    #[test]
    fn a_backend_that_refuses_every_snapshot_does_not_empty_the_ring() {
        let ring = FlashRing::of_days(300);
        let mut delivery = started();
        let mut now = Uptime::ZERO;
        let mut requests = 0;
        while now.as_secs() < 86_400 {
            let id = ring.next(&delivery).unwrap().id();
            delivery.settle(id, Result::of_status(400), now, 0);
            requests += 1;
            now = after(now, delivery.wait_secs(now).unwrap());
        }
        assert!(requests <= 56, "{requests} requests in a day");
        let next = ring.next(&delivery).unwrap();
        let lost = (next.prefix.time - MIDNIGHT) / 1440;
        assert!(lost <= 6, "{lost} snapshots lost in a day");
    }

    #[test]
    fn the_first_run_goes_out_in_spaced_bursts() {
        let ring = FlashRing::of_days(300);
        let mut sent = 0;
        let end = drain(&mut started(), &ring, Uptime::ZERO, |_| {
            sent += 1;
            Result::Ok
        });
        assert_eq!(sent, 300);
        assert_eq!(
            end.as_secs(),
            300 / u64::from(BURST) * u64::from(PAUSE_SECS)
        );
    }

    #[test]
    fn a_drained_delivery_sleeps_until_a_baseline_is_written() {
        let mut ring = FlashRing::of_days(1);
        let mut delivery = started();
        let now = drain(&mut delivery, &ring, Uptime::ZERO, |_| Result::Ok);
        assert_eq!(delivery.wait_secs(now), None);
        ring.0.extend(FlashRing::of_days(2).0.split_off(3));
        delivery.wake();
        assert_eq!(delivery.wait_secs(now), Some(0));
        assert_eq!(ring.next(&delivery).unwrap().prefix.time, MIDNIGHT + 1440);
    }

    #[test]
    fn records_the_backend_would_refuse_are_stepped_over() {
        let mut ring = FlashRing::default();
        let counters = [ProductCount::new(3, 1)];
        ring.push(Baseline::new(Stamp::Unix(1000), 1, 5, &counters));
        ring.push(Baseline::new(Stamp::Uptime(7), 1, 6, &counters));
        let item = ring.next(&started()).unwrap();
        assert_eq!((item.prefix.total, item.id().clock), (6, 0));
    }

    fn render(item: &SnapshotItem, machine: u16, at: Option<i64>) -> String {
        let mut buf = [0u8; 2048];
        let len = render_snapshot(&mut buf, machine, item, at).unwrap();
        String::from_utf8(buf[..len].to_vec()).unwrap()
    }

    #[test]
    fn the_readme_example_renders_byte_for_byte() {
        let readme = include_str!("../../../backend/README.md");
        let start = readme.find("{\"machine\":4660,\"boot\"").unwrap();
        let end = start + readme[start..].find("```").unwrap();
        let example: String = readme[start..end].split_whitespace().collect();

        let mut ring = FlashRing::default();
        let counters = [ProductCount::new(2, 512), ProductCount::new(3, 4010)];
        ring.push(
            Baseline::new(Stamp::Unix(29_942_520), 17, 10_234, &counters)
                .with_care([12, 0, 7, 0, 3931, 0])
                .with_machine_serial(4660),
        );
        let item = ring.next(&started()).unwrap();
        let (at, _) = BootAnchors::new().date_record(&item.prefix, None);
        assert_eq!(render(&item, item.serial.unwrap(), at), example);

        let cursor = parse_snapshot_cursor(br#"{"boot":17,"clock":1,"t":29942520,"total":10234}"#);
        assert_eq!(cursor, Some(Some(item.id())));
        assert_eq!(parse_snapshot_cursor(b"{}"), Some(None));
        assert_eq!(parse_snapshot_cursor(br#"{"boot":17}"#), None);
    }

    #[test]
    fn the_worst_case_body_has_the_declared_length() {
        let mut item = SnapshotItem::new();
        for i in 0..MAX_PRODUCTS as u8 {
            item.counters
                .push(ProductCount::new(127 - i, u32::MAX))
                .unwrap();
        }
        item.prefix = Prefix {
            flags: Flags(u8::MAX),
            ..Prefix::new(Stamp::Unix(u32::MAX), u16::MAX, u32::MAX)
        };
        item.care = Some([u16::MAX; CARE_KINDS]);
        let body = render(&item, u16::MAX, Some(u32::MAX.into()));
        assert_eq!(body.len(), WORST_SNAPSHOT_BODY);
    }
}
