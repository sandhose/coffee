//! [`Batch`], the records one step asks the caller to write.

use heapless::Vec;

use super::now::Now;
use super::{History, MAX_EVENTS_PER_PUBLISH};
use crate::record::{
    Baseline, CARE_KINDS, Event, Flags, HourlyDelta, MAX_PRODUCTS, Prefix, ProductCount,
    ProductDelta, Record, Ring, is_care_code,
};
use crate::snapshot::Snapshot;

/// An hourly record waiting to be encoded, owning its delta list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PendingHourly {
    pub(super) prefix: Prefix,
    pub(super) deltas: Vec<ProductDelta, MAX_PRODUCTS>,
}

/// A baseline record waiting to be encoded, owning its counter list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PendingBaseline {
    pub(super) prefix: Prefix,
    pub(super) counters: Vec<ProductCount, MAX_PRODUCTS>,
    pub(super) care: Option<[u16; CARE_KINDS]>,
    pub(super) machine_serial: Option<u16>,
    /// Why the chip restarted, on [`Flags::BOOT`] records.
    pub(super) reset_reason: Option<u8>,
}

/// The anchor record waiting to be encoded.
///
/// Its own shape rather than a second [`PendingBaseline`] because it carries no
/// counters at all — sixteen bytes against half a kilobyte, and a [`Batch`] is
/// returned by value onto the history task's stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PendingAnchor {
    pub(super) prefix: Prefix,
    /// The unix minute the prefix's uptime stamp maps to.
    pub(super) unix_minute: u32,
}

/// The records one [`History`] step wants written.
///
/// Owned, because a state machine cannot hand back references into itself. The
/// borrowed [`Record`] values the firmware encodes are produced on demand by
/// [`Batch::records`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Batch {
    pub(super) hourly: Option<PendingHourly>,
    pub(super) anchor: Option<PendingAnchor>,
    pub(super) baseline: Option<PendingBaseline>,
    pub(super) events: Vec<Event, MAX_EVENTS_PER_PUBLISH>,
}

impl Batch {
    /// An empty batch.
    pub const fn new() -> Self {
        Self {
            hourly: None,
            anchor: None,
            baseline: None,
            events: Vec::new(),
        }
    }

    /// Records in the batch.
    pub fn len(&self) -> usize {
        usize::from(self.hourly.is_some())
            + usize::from(self.anchor.is_some())
            + usize::from(self.baseline.is_some())
            + self.events.len()
    }

    /// Whether nothing needs writing.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every record, paired with the ring it belongs in.
    ///
    /// Order is hourly, then the baseline ring's records (the anchor first, so
    /// that a ring which loses its tail keeps the record that dates the rest),
    /// then events — the order a replay would rather see them in, though nothing
    /// depends on it: every record carries its own absolute total, so no reader
    /// trusts a sequence.
    pub fn records(&self) -> impl Iterator<Item = (Ring, Record<'_>)> + '_ {
        self.hourly
            .iter()
            .map(|h| {
                (
                    Ring::Hourly,
                    Record::Hourly(HourlyDelta {
                        prefix: h.prefix,
                        deltas: &h.deltas,
                    }),
                )
            })
            .chain(self.anchor.iter().map(|a| {
                (
                    Ring::Baseline,
                    Record::Baseline(Baseline {
                        prefix: a.prefix,
                        counters: &[],
                        care: None,
                        machine_serial: None,
                        reset_reason: None,
                        anchor_unix_minute: Some(a.unix_minute),
                    }),
                )
            }))
            .chain(self.baseline.iter().map(|b| {
                (
                    Ring::Baseline,
                    Record::Baseline(Baseline {
                        prefix: b.prefix,
                        counters: &b.counters,
                        care: b.care,
                        machine_serial: b.machine_serial,
                        reset_reason: b.reset_reason,
                        anchor_unix_minute: None,
                    }),
                )
            }))
            .chain(
                self.events
                    .iter()
                    .map(|e| (Ring::Events, Record::Event(*e))),
            )
    }

    /// The event records only — the ticker's half of the batch.
    pub fn events(&self) -> &[Event] {
        &self.events
    }
}

impl History {
    /// A full baseline record from the current snapshot.
    pub(super) fn baseline_record(
        &self,
        now: Now,
        snapshot: &Snapshot,
        extra: Flags,
    ) -> PendingBaseline {
        let mut counters: Vec<ProductCount, MAX_PRODUCTS> = Vec::new();
        for &(code, count) in snapshot.counters.iter() {
            if code == 0 || is_care_code(code) {
                continue;
            }
            let _ = counters.push(ProductCount::new(code, count));
        }
        let mut prefix = Prefix::new(
            now.stamp(),
            self.boot_id,
            snapshot.total.or(self.live_total).unwrap_or(0),
        );
        prefix.flags = prefix.flags.with(extra);
        PendingBaseline {
            prefix,
            counters,
            care: snapshot.care,
            machine_serial: snapshot.machine.map(|m| m.serial).or(self.machine_serial),
            reset_reason: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::brew::Brew;
    use crate::event::BrewEvent;
    use crate::history::testing::{Bridge, COFFEE, ESPRESSO, utc_at};
    use crate::record::is_care_code;
    use crate::snapshot::Candidate;

    /// The batch is what the firmware encodes, so every record in it must
    /// survive the codec — including the reserved-code rules, which an
    /// unfiltered counter list would trip.
    #[test]
    fn every_record_a_batch_produces_encodes() {
        let midnight = utc_at(2026, 2, 1, 23, 0);
        let mut bridge = Bridge::new(midnight);
        // A blob with a care-range code in it: garbage the machine should never
        // send, which must not be able to make a record unencodable.
        bridge.machine.counters.push((0x81, 3));
        bridge.poll_until(utc_at(2026, 2, 2, 0, 30));
        bridge.machine.brew(ESPRESSO);

        let at = bridge.at();
        let outcome = {
            let candidate = Candidate::from_counters(bridge.machine.blob().into_iter());
            let uptime = at.uptime;
            bridge
                .snapshot
                .publish(candidate, None, uptime)
                .outcome()
                .unwrap()
        };
        let publish = bridge
            .history
            .on_publish(at, &bridge.snapshot, outcome, &mut None);
        let boundary = bridge.history.on_boundary(at, &bridge.snapshot);
        // The live path's records go through the same codec, brew detail and
        // all — and a care-range code there must be refused before it is
        // written rather than at the flash.
        let brew = bridge.history.on_brew(
            at,
            &BrewEvent::from_done(Brew::Done {
                since: at.uptime,
                at: at.uptime,
                product: Some(COFFEE),
                volume_ml: Some(115),
                strength: Some(8),
                strength2: Some(8),
            })
            .unwrap(),
        );
        let care = BrewEvent::synthetic(0x81, 1, at.uptime);
        assert!(bridge.history.on_brew(at, &care).is_empty());

        // The graceful-shutdown record goes through the same codec, and it is the
        // one record built by hand rather than by `baseline_record`.
        let shutdown = bridge.history.on_shutdown(at, &bridge.snapshot);

        assert!(
            !publish.is_empty() && !boundary.is_empty() && !brew.is_empty() && !shutdown.is_empty()
        );
        let mut buf = [0u8; crate::record::MAX_LEN];
        for batch in [&publish, &boundary, &brew, &shutdown] {
            assert_eq!(batch.len(), batch.records().count());
            for (ring, record) in batch.records() {
                assert_eq!(ring, record.ring());
                record.encode(&mut buf).expect("a batch record must encode");
            }
        }
        assert_eq!(publish.events().len(), 1);
        // The garbage counter reaches nothing a person sees either: an entry
        // under 0x81 would render as a filter change that never happened.
        assert!(
            bridge
                .history
                .detail()
                .ticker()
                .all(|entry| !is_care_code(entry.code))
        );
    }
}
