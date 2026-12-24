//! The fake machine and the firmware seam every history test drives.

use crate::anchors::Precision;
use crate::brew::{Brew, Interrupted, Tracker};
use crate::care;
use crate::clock::Uptime;
use crate::event::BrewEvent;
use crate::history::{Batch, History, Now, Summary, TickerEntry};
use crate::record::{
    Baseline, BrewTiming, CARE_KINDS, Event, Flags, HourlyDelta, Prefix, ProductDelta, Record,
    RecordView, Ring, Stamp, care_code, is_care_code,
};
use crate::snapshot::{Candidate, MachineId, Snapshot};
use crate::time::{self, SECS_PER_HOUR, next_utc_hour_boundary, unix_from_civil};
use jura_protocol::progress::BrewProgress;

/// Product codes the fake machine sets, matching the EF562 capture.
pub(super) const RISTRETTO: u8 = 0x01;

pub(super) const ESPRESSO: u8 = 0x02;

pub(super) const COFFEE: u8 = 0x03;

/// Two shots, and therefore two strengths to sum.
pub(super) const DOPPIO: u8 = 0x30;

/// No beans in it at all.
pub(super) const HOTWATER: u8 = 0x0D;

/// The machine's total at the start of every scenario.
pub(super) const START_TOTAL: u32 = 5638;

/// A UTC instant, for readability in the scenarios below.
pub(super) const fn utc_at(year: i32, month: u8, day: u8, hour: u8, minute: u8) -> i64 {
    unix_from_civil(year, month, day, hour, minute, 0)
}

/// The machine's lifetime counters, as the BLE loop would read them.
#[derive(Clone)]
pub(super) struct Machine {
    pub(super) total: u32,
    pub(super) counters: std::vec::Vec<(u8, u32)>,
    pub(super) care: [u16; CARE_KINDS],
}

impl Machine {
    pub(super) fn new() -> Self {
        Self {
            total: START_TOTAL,
            counters: std::vec![(RISTRETTO, 4037), (ESPRESSO, 1082), (COFFEE, 519)],
            care: [71, 25, 29, 0, 2718, 0],
        }
    }

    pub(super) fn brew(&mut self, code: u8) {
        self.total += 1;
        for slot in &mut self.counters {
            if slot.0 == code {
                slot.1 += 1;
                return;
            }
        }
        self.counters.push((code, 1));
    }

    /// What `jura::stats::counters` would yield: block 0 then the products.
    pub(super) fn blob(&self) -> std::vec::Vec<(u8, u32)> {
        let mut pairs = std::vec![(0u8, self.total)];
        pairs.extend(self.counters.iter().copied());
        pairs
    }
}

/// The firmware's seam, in miniature: a snapshot, a history, and the rule
/// that only an *accepted* publish reaches the history.
pub(super) struct Bridge {
    pub(super) boot_unix: i64,
    pub(super) now: i64,
    pub(super) synced: bool,
    pub(super) machine: Machine,
    pub(super) snapshot: Snapshot,
    pub(super) history: History,
    /// Hourly records `on_boundary` asked for, newest last.
    pub(super) hourly: std::vec::Vec<(Prefix, std::vec::Vec<ProductDelta>)>,
    /// Baseline records `on_boundary` / `on_publish` asked for.
    pub(super) baselines: std::vec::Vec<Prefix>,
    /// Event records, newest last.
    pub(super) events: std::vec::Vec<Event>,
    /// Every record written so far, encoded, earlier boots' included.
    pub(super) flash: std::vec::Vec<(Ring, std::vec::Vec<u8>)>,
    /// The serial the machine reports.
    pub(super) serial: u16,
    /// Publishes the snapshot turned away.
    pub(super) rejected: u32,
    /// The brew a lost link cut.
    pub(super) interrupted: Option<Interrupted>,
}

impl Bridge {
    pub(super) fn new(start: i64) -> Self {
        let mut snapshot = Snapshot::new();
        snapshot.set_connected(true);
        let mut history = History::new();
        history.set_boot_id(0x0123);
        Self {
            boot_unix: start,
            now: start,
            synced: true,
            machine: Machine::new(),
            snapshot,
            history,
            hourly: std::vec::Vec::new(),
            baselines: std::vec::Vec::new(),
            events: std::vec::Vec::new(),
            flash: std::vec::Vec::new(),
            serial: 4242,
            rejected: 0,
            interrupted: None,
        }
    }

    /// The same bridge, but with no wall clock at all.
    pub(super) fn unsynced() -> Self {
        let mut bridge = Self::new(0);
        bridge.synced = false;
        bridge
    }

    pub(super) fn at(&self) -> Now {
        let uptime = Uptime::from_secs((self.now - self.boot_unix).max(0) as u64);
        if self.synced {
            Now::synced(self.now, uptime)
        } else {
            Now::unsynced(uptime)
        }
    }

    pub(super) fn record(&mut self, batch: Batch) {
        for (ring, record) in batch.records() {
            let mut buf = [0u8; crate::record::MAX_LEN];
            let used = record.encode(&mut buf).expect("a written record encodes");
            self.flash.push((ring, buf[..used].to_vec()));
            match (ring, record) {
                (Ring::Hourly, Record::Hourly(h)) => {
                    self.hourly.push((h.prefix, h.deltas.to_vec()));
                }
                (Ring::Baseline, Record::Baseline(b)) => self.baselines.push(b.prefix),
                (Ring::Events, Record::Event(e)) => self.events.push(e),
                other => panic!("record in the wrong ring: {other:?}"),
            }
        }
    }

    pub(super) fn machine_id(&self) -> MachineId {
        MachineId {
            article: 15154,
            machine: 1,
            serial: self.serial,
            addr: [1, 2, 3, 4, 5, 6],
        }
    }

    /// One BLE refresh: the counters go through the real sanity window, and
    /// only an accepted verdict reaches the history — exactly the seam
    /// `machine::publish` implements.
    pub(super) fn refresh(&mut self) {
        let candidate = Candidate::from_counters(self.machine.blob().into_iter());
        let uptime = self.at().uptime;
        let machine = self.machine_id();
        let verdict = self.snapshot.publish(candidate, Some(machine), uptime);
        self.snapshot.record_care(self.machine.care, uptime);
        match verdict.outcome() {
            Some(outcome) => {
                let at = self.at();
                let batch =
                    self.history
                        .on_publish(at, &self.snapshot, outcome, &mut self.interrupted);
                self.record(batch);
            }
            None => self.rejected += 1,
        }
    }

    /// The same publish, but with the counters read at `read_at` and folded
    /// in at the current time.
    ///
    /// [`Bridge::refresh`] collapses the two instants, and the firmware does
    /// not: the statistics handshake takes about ten seconds, and the
    /// history task is woken when it finishes. A brew that completed in
    /// between is in neither the blob nor the reconciliation this read may
    /// draw on, which is the case with an off-by-one in it.
    pub(super) fn publish_read_at(&mut self, blob: std::vec::Vec<(u8, u32)>, read_at: i64) {
        let candidate = Candidate::from_counters(blob.into_iter());
        let uptime = Uptime::from_secs((read_at - self.boot_unix).max(0) as u64);
        let verdict = self.snapshot.publish(candidate, None, uptime);
        self.snapshot.record_care(self.machine.care, uptime);
        match verdict.outcome() {
            Some(outcome) => {
                let at = self.at();
                let batch =
                    self.history
                        .on_publish(at, &self.snapshot, outcome, &mut self.interrupted);
                self.record(batch);
            }
            None => self.rejected += 1,
        }
    }

    /// A maintenance read on its own: the firmware stores it in the
    /// snapshot and nothing reaches the history until the next lifetime
    /// publish.
    pub(super) fn read_care(&mut self) {
        let uptime = self.at().uptime;
        self.snapshot.record_care(self.machine.care, uptime);
    }

    /// A lifetime publish that carries whatever maintenance read the
    /// snapshot already holds.
    pub(super) fn publish_counters(&mut self) {
        let candidate = Candidate::from_counters(self.machine.blob().into_iter());
        let uptime = self.at().uptime;
        let verdict = self.snapshot.publish(candidate, None, uptime);
        match verdict.outcome() {
            Some(outcome) => {
                let at = self.at();
                let batch =
                    self.history
                        .on_publish(at, &self.snapshot, outcome, &mut self.interrupted);
                self.record(batch);
            }
            None => self.rejected += 1,
        }
    }

    /// The care tracker saw a programme of `kind` end now.
    pub(super) fn care_done(&mut self, kind: care::Kind) {
        let at = self.at();
        self.history.on_care_done(at, kind, at.uptime);
    }

    /// A brew the session watched happening: the machine counts it *and* the
    /// tracker's completion is folded in — the two seams the firmware has,
    /// in the order it has them.
    pub(super) fn live_brew(&mut self, code: u8) {
        self.live_brew_of(code, Some(115));
    }

    pub(super) fn live_brew_of(&mut self, code: u8, volume_ml: Option<u16>) {
        self.machine.brew(code);
        self.observe_brew(code, volume_ml);
    }

    /// Only the tracker sees it; the machine's counter does not move. The
    /// case [`Detail::live_excess`] exists for.
    pub(super) fn observe_brew(&mut self, code: u8, volume_ml: Option<u16>) {
        self.observe_shots(code, volume_ml, Some(8), None);
    }

    /// The same, with both shots' strengths — what a doppio reports.
    pub(super) fn observe_shots(
        &mut self,
        code: u8,
        volume_ml: Option<u16>,
        strength: Option<u8>,
        strength2: Option<u8>,
    ) {
        let at = self.at();
        let event = BrewEvent::from_done(Brew::Done {
            since: Uptime::from_millis(at.uptime.as_millis().saturating_sub(30_000)),
            at: at.uptime,
            product: Some(code),
            volume_ml,
            strength,
            strength2,
        })
        .expect("a completion with a product is an event");
        let batch = self.history.on_brew(at, &event);
        self.record(batch);
    }

    /// A brew of `code` starts and the link drops 10 s into it.
    pub(super) fn interrupted_brew(&mut self, code: u8) {
        self.interrupted_brew_first_seen(0x39, code);
    }

    /// The same, first seen in `phase`.
    pub(super) fn interrupted_brew_first_seen(&mut self, phase: u8, code: u8) {
        let mut bytes = [0u8; 20];
        (bytes[1], bytes[2], bytes[3]) = (phase, code, 0x08);
        bytes[6] = 0x17;
        let payload = BrewProgress::parse(&bytes).expect("a payload");
        let mut tracker = Tracker::new();
        tracker.observe(0, Some(&payload), self.at().uptime);
        self.advance(10);
        tracker.link_lost();
        self.interrupted = tracker.interrupted();
    }

    /// Moves time forward by `secs`, firing an hour tick on every boundary
    /// crossed — UTC hour marks when synced, uptime hours when not.
    pub(super) fn advance(&mut self, secs: i64) {
        let target = self.now + secs;
        loop {
            let next = if self.synced {
                next_utc_hour_boundary(self.now)
            } else {
                // Pre-sync the grid is uptime, not the calendar.
                let uptime = self.now - self.boot_unix;
                self.now + (SECS_PER_HOUR - uptime.rem_euclid(SECS_PER_HOUR))
            };
            if next > target {
                break;
            }
            self.now = next;
            let at = self.at();
            let batch = self.history.on_boundary(at, &self.snapshot);
            self.record(batch);
        }
        self.now = target;
    }

    /// The background cadence: a refresh every 300 s until `until`.
    pub(super) fn poll_until(&mut self, until: i64) {
        while self.now < until {
            let step = (until - self.now).min(300);
            self.advance(step);
            self.refresh();
        }
    }

    /// Time passes with the bridge down: hour ticks still fire, nothing is
    /// published.
    pub(super) fn offline_until(&mut self, until: i64) {
        self.advance(until - self.now);
    }

    /// An SNTP resync that moves the wall clock `secs` backwards.
    ///
    /// Uptime is monotonic and does not move with it: the same instant, a
    /// different opinion about what time it is. No hour tick fires,
    /// because the boundaries the
    /// firmware scheduled were the old clock's.
    pub(super) fn step_clock_back(&mut self, secs: i64) {
        self.boot_unix -= secs;
        self.now -= secs;
    }

    /// A reboot at `at`: a brand-new device that replays what this one wrote,
    /// in the order the firmware's boot does it — every record off flash,
    /// then `finish_replay`, then whatever the BLE loop manages to read.
    ///
    /// The snapshot starts empty. That is the real boot order —
    /// flash replay finishes long before the machine is connected to — and it
    /// is what makes the first publish of the new session a *seed*.
    pub(super) fn reboot(&self, at: i64) -> Self {
        let mut next = Self::new(at);
        next.machine = self.machine.clone();
        next.serial = self.serial;
        next.flash = self.flash.clone();
        next.history
            .set_boot_id(self.history.boot_id.wrapping_add(1));
        for ring in [Ring::Baseline, Ring::Hourly, Ring::Events] {
            for (_, bytes) in self.flash.iter().filter(|(r, _)| *r == ring) {
                let view = RecordView::decode(bytes).expect("a written record decodes");
                next.history.replay_record(ring, view);
            }
        }
        let now = next.at();
        next.history.finish_replay(now, &next.snapshot);
        next
    }

    /// The graceful-shutdown seam, as `ota` will call it: the record goes to
    /// flash before the chip restarts.
    pub(super) fn shutdown(&mut self) -> Batch {
        let batch = self.history.on_shutdown(self.at(), &self.snapshot);
        self.record(batch.clone());
        batch
    }

    pub(super) fn summary(&self) -> Summary {
        self.history.summary(self.at(), &self.snapshot)
    }

    pub(super) fn cell(&self, unix: i64) -> Option<u8> {
        let slot = time::heatmap_slot(unix);
        self.history.detail().heatmap_cell(
            slot.index as usize,
            time::utc(unix).hour as usize,
            self.now,
        )
    }

    pub(super) fn gap(&self, unix: i64) -> bool {
        let slot = time::heatmap_slot(unix);
        self.history
            .detail()
            .is_gap(slot.index as usize, time::utc(unix).hour as usize)
    }
}

/// The care events `bridge` wrote, by maintenance kind.
pub(super) fn care_events(bridge: &Bridge, kind: usize) -> std::vec::Vec<Event> {
    let code = care_code(kind).unwrap();
    bridge
        .events
        .iter()
        .filter(|e| e.entry.code == code)
        .copied()
        .collect()
}

/// The ticker's care lines, oldest first.
pub(super) fn care_lines(bridge: &Bridge) -> std::vec::Vec<TickerEntry> {
    bridge
        .history
        .detail()
        .ticker()
        .filter(|e| is_care_code(e.code))
        .copied()
        .collect()
}

/// Replays one record into `history` through the codec.
pub(super) fn replay_into(history: &mut History, ring: Ring, record: Record<'_>) {
    let mut buf = [0u8; 512];
    let view = round_trip(&mut buf, |b| record.encode(b).unwrap());
    history.replay_record(ring, view);
}

/// A baseline record carrying only maintenance counters, stamped `unix`.
pub(super) fn replay_care_baseline(history: &mut History, unix: i64, care: [u16; CARE_KINDS]) {
    let baseline =
        Baseline::new(Stamp::Unix((unix / 60) as u32), 1, START_TOTAL, &[]).with_care(care);
    replay_into(history, Ring::Baseline, Record::Baseline(baseline));
}

/// Encodes and re-decodes a record, as replay would see it off flash.
pub(super) fn round_trip<T>(buf: &mut [u8; 512], record: T) -> RecordView<'_>
where
    T: FnOnce(&mut [u8; 512]) -> usize,
{
    let used = record(buf);
    RecordView::decode(&buf[..used]).unwrap()
}

/// An hourly record stamped with uptime, as a boot with no clock writes it.
pub(super) fn unsynced_hourly(
    buf: &mut [u8; 512],
    boot: u16,
    minute: u32,
    brews: u8,
) -> RecordView<'_> {
    let deltas = [ProductDelta::new(ESPRESSO, brews)];
    round_trip(buf, |b| {
        HourlyDelta::new(Stamp::Uptime(minute), boot, START_TOTAL, &deltas)
            .encode(b)
            .unwrap()
    })
}

/// One events-ring record read back, dated through the anchors replay has seen,
/// with its timing and brew detail. See [`History::replayed_event`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ReplayedEvent {
    /// Product code, or a care code (see [`crate::record::CARE_CODE_BASE`]).
    pub(super) code: u8,
    /// Operations the record stands for. Above 1 it is a catch-up.
    pub(super) count: u8,
    /// The record's [`Flags::APPROX`]: the instant is an interval, not a brew.
    pub(super) approx: bool,
    /// Unix seconds of the brew's completion (or of the counter read that
    /// revealed a synthetic event), or `None` for an uptime-stamped record whose
    /// boot has no anchor.
    pub(super) completed_unix: Option<i64>,
    /// How far [`ReplayedEvent::completed_unix`] can be trusted.
    pub(super) precision: Precision,
    /// Seconds from the brew's start to its completion, from the record's
    /// timing. `None` on version 1 and 2 records, synthetic and care events, and
    /// a live brew whose duration was not observed.
    pub(super) duration_secs: Option<u16>,
    /// Millilitres dispensed, if measured.
    pub(super) volume_ml: Option<u16>,
    /// Ground coffee in half-bean units summed across the shots, if measured.
    pub(super) strength: Option<u8>,
}

impl ReplayedEvent {
    /// Unix seconds of the brew's start, when both its completion and its
    /// duration are known. Same [`ReplayedEvent::precision`] as the completion.
    pub(super) fn started_unix(&self) -> Option<i64> {
        Some(self.completed_unix? - i64::from(self.duration_secs?))
    }
}

impl History {
    /// Reads back one events-ring record.
    ///
    /// Call it after [`History::replay_record`] has seen the whole ring, so
    /// every anchor on flash is known; it mutates nothing and suppresses no
    /// duplicates. `None` for another ring's record or one with no entry.
    pub(super) fn replayed_event(&self, ring: Ring, view: RecordView<'_>) -> Option<ReplayedEvent> {
        if ring != Ring::Events {
            return None;
        }
        let prefix = view.prefix();
        let entry = view.product_deltas().next()?;
        let timing = view.brew_timing();
        let (completed_unix, precision) = self.date_record(prefix, timing);
        Some(ReplayedEvent {
            code: entry.code,
            count: entry.delta,
            approx: prefix.flags.contains(Flags::APPROX),
            completed_unix,
            precision,
            duration_secs: timing.and_then(BrewTiming::duration_secs),
            volume_ml: view.brew_volume_ml(),
            strength: view.brew_strength(),
        })
    }
}
