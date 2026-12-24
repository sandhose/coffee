//! The small fixed-size containers the aggregates are built from.

/// A fixed-capacity ring of `T`, oldest entry dropped when it wraps.
///
/// Hand-rolled rather than `heapless::Deque` for one reason: [`History::new`]
/// must be `const`, so that the firmware can put a ~18 KiB aggregate straight
/// into `.bss` instead of building it on a task's stack.
///
/// [`History::new`]: super::History::new
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recent<T: Copy, const N: usize> {
    items: [T; N],
    len: u8,
    next: u8,
}

impl<T: Copy, const N: usize> Recent<T, N> {
    /// An empty ring. `fill` is never observable; it only initialises the
    /// backing array.
    pub const fn new(fill: T) -> Self {
        Self {
            items: [fill; N],
            len: 0,
            next: 0,
        }
    }

    /// Appends, dropping the oldest entry once the ring is full.
    pub fn push(&mut self, item: T) {
        self.items[self.next as usize] = item;
        self.next = (self.next + 1) % N as u8;
        if (self.len as usize) < N {
            self.len += 1;
        }
    }

    /// Appends, then moves the new entry back past every entry `earlier` says
    /// it precedes. A full ring drops an entry that precedes its oldest one
    /// rather than evicting anything for it.
    pub fn push_ordered(&mut self, item: T, earlier: impl Fn(&T, &T) -> bool) {
        if self.len as usize == N
            && self
                .iter()
                .next()
                .is_some_and(|oldest| earlier(&item, oldest))
        {
            return;
        }
        self.push(item);
        let start = (self.next as usize + N - self.len as usize) % N;
        for i in (1..self.len as usize).rev() {
            let (here, before) = ((start + i) % N, (start + i - 1) % N);
            if !earlier(&self.items[here], &self.items[before]) {
                break;
            }
            self.items.swap(here, before);
        }
    }

    /// Entries held.
    pub fn len(&self) -> usize {
        self.len as usize
    }

    /// Whether nothing has been pushed yet.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Oldest first.
    pub fn iter(&self) -> impl Iterator<Item = &T> + '_ {
        let start = (self.next as usize + N - self.len as usize) % N;
        (0..self.len as usize).map(move |i| &self.items[(start + i) % N])
    }

    /// The most recently pushed entry.
    pub fn newest(&self) -> Option<&T> {
        if self.len == 0 {
            return None;
        }
        Some(&self.items[(self.next as usize + N - 1) % N])
    }

    /// Forgets everything. The backing array is left as it is — nothing can
    /// read past `len`.
    pub fn clear(&mut self) {
        self.len = 0;
        self.next = 0;
    }
}

/// Absolute per-product counters, packed into parallel arrays.
///
/// `[(u8, u32); N]` would cost 8 bytes an entry to alignment; this costs 5.
/// At 34 stored windows that is the difference between fitting the aggregate
/// budget and not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CounterSet<const N: usize> {
    counts: [u32; N],
    codes: [u8; N],
    len: u8,
    dropped: u8,
}

impl<const N: usize> CounterSet<N> {
    /// An empty set.
    pub const fn new() -> Self {
        Self {
            counts: [0; N],
            codes: [0; N],
            len: 0,
            dropped: 0,
        }
    }

    /// Entries held.
    pub fn len(&self) -> usize {
        self.len as usize
    }

    /// Whether nothing is stored.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Entries that did not fit in `N` slots. Never silent: a display that
    /// cares can say so.
    pub fn dropped(&self) -> u8 {
        self.dropped
    }

    /// The stored count for `code`, or `None` if this set has never seen it.
    ///
    /// A product with no baseline yet is `None` so that it is never differenced
    /// against zero.
    pub fn get(&self, code: u8) -> Option<u32> {
        self.iter().find(|&(c, _)| c == code).map(|(_, v)| v)
    }

    /// Inserts or replaces `code`'s count.
    pub fn set(&mut self, code: u8, count: u32) {
        for i in 0..self.len as usize {
            if self.codes[i] == code {
                self.counts[i] = count;
                return;
            }
        }
        if (self.len as usize) < N {
            self.codes[self.len as usize] = code;
            self.counts[self.len as usize] = count;
            self.len += 1;
        } else {
            self.dropped = self.dropped.saturating_add(1);
        }
    }

    /// Every `(code, count)`, in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (u8, u32)> + '_ {
        (0..self.len as usize).map(move |i| (self.codes[i], self.counts[i]))
    }

    /// Forgets everything, including the drop count.
    pub fn clear(&mut self) {
        self.len = 0;
        self.dropped = 0;
    }

    /// Replaces the contents with a snapshot's per-product counters.
    pub fn replace_from(&mut self, counters: &[(u8, u32)]) {
        self.clear();
        for &(code, count) in counters {
            self.set(code, count);
        }
    }
}

impl<const N: usize> Default for CounterSet<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// Per-product movement over an interval, packed like [`CounterSet`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeltaSet<const N: usize> {
    codes: [u8; N],
    deltas: [u8; N],
    len: u8,
    dropped: u8,
}

impl<const N: usize> DeltaSet<N> {
    /// An empty set.
    pub const fn new() -> Self {
        Self {
            codes: [0; N],
            deltas: [0; N],
            len: 0,
            dropped: 0,
        }
    }

    /// Entries held.
    pub fn len(&self) -> usize {
        self.len as usize
    }

    /// Whether nothing moved.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Entries that did not fit in `N` slots.
    pub fn dropped(&self) -> u8 {
        self.dropped
    }

    /// Adds `delta` to `code`, saturating at 255 (the record format's width).
    pub fn add(&mut self, code: u8, delta: u32) {
        let delta = u8::try_from(delta).unwrap_or(u8::MAX);
        for i in 0..self.len as usize {
            if self.codes[i] == code {
                self.deltas[i] = self.deltas[i].saturating_add(delta);
                return;
            }
        }
        if (self.len as usize) < N {
            self.codes[self.len as usize] = code;
            self.deltas[self.len as usize] = delta;
            self.len += 1;
        } else {
            self.dropped = self.dropped.saturating_add(1);
        }
    }

    /// Every `(code, delta)`, in first-seen order.
    pub fn iter(&self) -> impl Iterator<Item = (u8, u8)> + '_ {
        (0..self.len as usize).map(move |i| (self.codes[i], self.deltas[i]))
    }

    /// `code`'s delta, or 0 if it holds none.
    pub fn get(&self, code: u8) -> u8 {
        self.iter().find(|&(c, _)| c == code).map_or(0, |(_, d)| d)
    }

    /// Removes `code`'s delta and returns it, or 0 if it holds none.
    ///
    /// The slot stays, holding zero, so [`DeltaSet::iter`] still yields the code
    /// — which is what lets a caller drain a set entry by entry and then ask
    /// what is left over, without a second container to remember what it took.
    pub fn take(&mut self, code: u8) -> u8 {
        for i in 0..self.len as usize {
            if self.codes[i] == code {
                return core::mem::take(&mut self.deltas[i]);
            }
        }
        0
    }

    /// Forgets everything.
    pub fn clear(&mut self) {
        self.len = 0;
        self.dropped = 0;
    }
}

impl<const N: usize> Default for DeltaSet<N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{CounterSet, DeltaSet, Recent};

    #[test]
    fn packed_sets_hold_and_count_what_does_not_fit() {
        let mut counters = CounterSet::<2>::new();
        counters.set(1, 10);
        counters.set(2, 20);
        counters.set(1, 11);
        assert_eq!(counters.get(1), Some(11));
        assert_eq!(counters.len(), 2);
        counters.set(3, 30);
        assert_eq!(counters.get(3), None);
        assert_eq!(counters.dropped(), 1, "overflow is counted, never silent");

        let mut deltas = DeltaSet::<2>::new();
        deltas.add(1, 200);
        deltas.add(1, 200);
        assert_eq!(
            deltas.iter().collect::<std::vec::Vec<_>>(),
            std::vec![(1, 255)]
        );
        deltas.add(2, u32::from(u8::MAX) + 5);
        assert_eq!(
            deltas.iter().collect::<std::vec::Vec<_>>(),
            std::vec![(1, 255), (2, 255)]
        );
        deltas.add(3, 1);
        assert_eq!(deltas.dropped(), 1);
    }

    #[test]
    fn the_recent_ring_drops_the_oldest() {
        let mut ring = Recent::<u8, 3>::new(0);
        assert!(ring.is_empty() && ring.newest().is_none());
        for i in 1..=5u8 {
            ring.push(i);
        }
        assert_eq!(ring.len(), 3);
        assert_eq!(
            ring.iter().copied().collect::<std::vec::Vec<_>>(),
            std::vec![3, 4, 5]
        );
        assert_eq!(ring.newest(), Some(&5));
    }

    #[test]
    fn an_ordered_push_lands_in_place_across_the_wrap() {
        let earlier = |a: &u8, b: &u8| a < b;
        let mut ring = Recent::<u8, 3>::new(0);
        for i in [10, 20, 30, 40, 25] {
            ring.push_ordered(i, earlier);
        }
        assert_eq!(
            ring.iter().copied().collect::<std::vec::Vec<_>>(),
            std::vec![25, 30, 40]
        );
        // Older than everything a full ring holds: not kept.
        ring.push_ordered(5, earlier);
        assert_eq!(
            ring.iter().copied().collect::<std::vec::Vec<_>>(),
            std::vec![25, 30, 40]
        );
        assert_eq!(ring.newest(), Some(&40));
    }
}
