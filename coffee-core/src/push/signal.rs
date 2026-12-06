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
//! A signal is stamped with the uptime it happened at and dated only when it
//! is sent, through the clock's mapping at that moment: by then the clock has
//! usually synced. While it has not, `at` is left out.

use heapless::Deque;

use crate::clock::Uptime;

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
    /// The board's system status became this, spelled `[a-z][a-z0-9_]{0,31}`.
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

/// The bounded FIFO of unsent signals.
#[derive(Debug)]
pub struct SignalQueue<const N: usize> {
    items: Deque<Signal, N>,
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

    /// Queues a transition and returns its `seq`, dropping the oldest queued
    /// one if the queue is full.
    pub fn push(&mut self, at: Uptime, kind: SignalKind) -> u32 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        if self.items.is_full() {
            self.items.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        // Cannot fail: a slot was freed above if there was none.
        let _ = self.items.push_back(Signal { seq, at, kind });
        seq
    }

    /// The queued signals, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = &Signal> + '_ {
        self.items.iter()
    }

    /// Removes every queued signal up to and including `seq`: they were sent
    /// and the backend settled them.
    pub fn settle_through(&mut self, seq: u32) {
        while self.items.front().is_some_and(|s| s.seq <= seq) {
            self.items.pop_front();
        }
    }

    /// Signals waiting to be sent.
    pub fn len(&self) -> usize {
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

/// Turns successive alert masks into per-bit transitions.
///
/// The first mask of a boot reports every set bit as switched on, so the
/// backend learns what was already active; a bit that cleared while the board
/// was down is reported when it next changes. Later masks report only the bits
/// that moved, so a poll that reads the same mask again reports nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct AlertEdges {
    last: Option<u64>,
}

impl AlertEdges {
    /// No mask seen yet.
    pub const fn new() -> Self {
        Self { last: None }
    }

    /// Feeds one trusted mask; returns the bits that changed against the last
    /// one, and their new level.
    pub fn observe(&mut self, mask: u64) -> impl Iterator<Item = (u8, bool)> {
        let changed = match self.last {
            Some(last) => last ^ mask,
            None => mask,
        };
        self.last = Some(mask);
        (0..64u8).filter_map(move |bit| {
            (changed & (1 << bit) != 0).then_some((bit, mask & (1 << bit) != 0))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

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
            edges.observe((1 << 1) | (1 << 33)).collect::<Vec<_>>(),
            [(1, true), (33, true)]
        );
        assert_eq!(edges.observe((1 << 1) | (1 << 33)).count(), 0);
        assert_eq!(
            edges.observe((1 << 33) | (1 << 63)).collect::<Vec<_>>(),
            [(1, false), (63, true)]
        );
    }
}
