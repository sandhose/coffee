//! Which machine an Events-ring record belongs to.
//!
//! Event records do not carry the machine serial; Baseline records do (section
//! `0x04`), and the history writes a baseline with the new serial ahead of the
//! first event of a swapped-in machine. The ledger keeps the baselines at which
//! the serial changed, in Baseline-ring order, and attributes an event by time:
//! the last change dated at or before the event's completion.
//!
//! Prefixes are not compared: `boot_id` is neither monotonic nor unique. An
//! event that cannot be dated, or a change that cannot, falls back as
//! [`Ledger::machine_for`] describes. With one machine on record (the usual
//! case) none of that matters and every event gets its serial.

use heapless::Vec;

use crate::record::{Prefix, RecordView, Ring};

/// Serial changes remembered. A swap is rare; the oldest change is forgotten
/// first.
pub const LEDGER_CHANGES: usize = 8;

/// A baseline at which the machine serial changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Change {
    prefix: Prefix,
    serial: u16,
}

/// The machine-serial changes seen in the Baseline ring.
#[derive(Debug, Clone, Default)]
pub struct Ledger {
    changes: Vec<Change, LEDGER_CHANGES>,
}

impl Ledger {
    /// Nothing seen yet.
    pub const fn new() -> Self {
        Self {
            changes: Vec::new(),
        }
    }

    /// Feeds one record read back from flash, in ring order.
    pub fn observe(&mut self, ring: Ring, view: RecordView<'_>) {
        if ring == Ring::Baseline {
            self.observe_baseline(view.prefix(), view.machine_serial());
        }
    }

    /// Feeds one baseline record, read back or just written.
    pub fn observe_baseline(&mut self, prefix: &Prefix, serial: Option<u16>) {
        let Some(serial) = serial else { return };
        if self.changes.last().is_some_and(|c| c.serial == serial) {
            return;
        }
        if self.changes.is_full() {
            self.changes.remove(0);
        }
        // Cannot fail: a slot was freed above if there was none.
        let _ = self.changes.push(Change {
            prefix: *prefix,
            serial,
        });
    }

    /// Every serial on record, oldest change first, each once.
    pub fn machines(&self) -> impl Iterator<Item = u16> + '_ {
        self.changes
            .iter()
            .enumerate()
            .filter(|(i, c)| !self.changes[..*i].iter().any(|d| d.serial == c.serial))
            .map(|(_, c)| c.serial)
    }

    /// The serial of the last change on record.
    pub fn newest(&self) -> Option<u16> {
        self.changes.last().map(|c| c.serial)
    }

    /// The serial of the machine an event completed at `event_unix` (unix
    /// seconds, `None` when undatable) belongs to. `date` dates a baseline
    /// prefix in unix seconds, through the history's anchors.
    ///
    /// - No change on record: `None`.
    /// - One serial on record: that one.
    /// - A dated event: the last change dated at or before it, or the oldest
    ///   change when the event predates them all.
    /// - An undated event: the newest serial.
    pub fn machine_for(
        &self,
        event_unix: Option<i64>,
        date: impl Fn(&Prefix) -> Option<i64>,
    ) -> Option<u16> {
        let first = self.changes.first()?;
        let newest = self.changes.last()?;
        if self.changes.iter().all(|c| c.serial == first.serial) {
            return Some(first.serial);
        }
        let Some(event) = event_unix else {
            return Some(newest.serial);
        };
        let mut serial = first.serial;
        for change in &self.changes {
            if date(&change.prefix).is_some_and(|at| at <= event) {
                serial = change.serial;
            }
        }
        Some(serial)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::{Baseline, Stamp};
    use std::vec::Vec as StdVec;

    fn prefix(minute: u32) -> Prefix {
        Prefix::new(Stamp::Unix(minute), 1, 0)
    }

    fn by_minute(p: &Prefix) -> Option<i64> {
        p.time_valid().then(|| i64::from(p.time) * 60)
    }

    #[test]
    fn an_empty_ledger_knows_no_machine() {
        assert_eq!(Ledger::new().machine_for(Some(0), by_minute), None);
    }

    #[test]
    fn one_serial_covers_every_event() {
        let mut ledger = Ledger::new();
        ledger.observe_baseline(&prefix(100), Some(4242));
        ledger.observe_baseline(&prefix(200), Some(4242));
        ledger.observe_baseline(&prefix(300), None);
        assert_eq!(ledger.machines().collect::<StdVec<_>>(), [4242]);
        assert_eq!(ledger.machine_for(Some(0), by_minute), Some(4242));
        assert_eq!(ledger.machine_for(None, by_minute), Some(4242));
    }

    #[test]
    fn a_swap_splits_events_by_time() {
        let mut ledger = Ledger::new();
        ledger.observe_baseline(&prefix(100), Some(1));
        ledger.observe_baseline(&prefix(200), Some(2));
        ledger.observe_baseline(&prefix(300), Some(1));
        assert_eq!(ledger.machines().collect::<StdVec<_>>(), [1, 2]);
        assert_eq!(ledger.machine_for(Some(50 * 60), by_minute), Some(1));
        assert_eq!(ledger.machine_for(Some(150 * 60), by_minute), Some(1));
        assert_eq!(ledger.machine_for(Some(200 * 60), by_minute), Some(2));
        assert_eq!(ledger.machine_for(Some(299 * 60), by_minute), Some(2));
        assert_eq!(ledger.machine_for(Some(301 * 60), by_minute), Some(1));
        assert_eq!(ledger.machine_for(None, by_minute), Some(1));
    }

    #[test]
    fn an_undatable_change_is_skipped_when_attributing_by_time() {
        let mut ledger = Ledger::new();
        ledger.observe_baseline(&prefix(100), Some(1));
        ledger.observe_baseline(&Prefix::new(Stamp::Uptime(3), 9, 0), Some(2));
        assert_eq!(ledger.machine_for(Some(500 * 60), by_minute), Some(1));
        assert_eq!(ledger.machine_for(None, by_minute), Some(2));
    }

    #[test]
    fn baselines_are_read_from_records() {
        let mut ledger = Ledger::new();
        let mut buf = [0u8; 64];
        let len = Baseline::new(Stamp::Unix(100), 1, 5, &[])
            .with_machine_serial(77)
            .encode(&mut buf)
            .unwrap();
        let view = RecordView::decode(&buf[..len]).unwrap();
        ledger.observe(Ring::Events, view);
        assert_eq!(ledger.machines().count(), 0);
        ledger.observe(Ring::Baseline, view);
        assert_eq!(ledger.machines().collect::<StdVec<_>>(), [77]);
    }
}
