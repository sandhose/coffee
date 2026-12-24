//! Where in a ring the backend is.
//!
//! A position is a set of record identities `I`: resume after the last ring
//! record matching any of them, or from the oldest record when none matches.
//! It starts as the backend's cursors, one per machine on record, and moves to
//! the identity of each record settled since. Nothing is compared by order, so
//! a `boot_id` that went backwards cannot hide a record.

use heapless::Vec;

/// Machines whose cursor is read at start.
pub const CURSOR_MACHINES: usize = 4;

/// The records to resume after.
pub type Marks<I> = Vec<I, CURSOR_MACHINES>;

/// The position in one ring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position<I> {
    /// `None` while the backend's cursors are still being read.
    marks: Option<Marks<I>>,
    cursors: Vec<(u16, Option<I>), CURSOR_MACHINES>,
}

impl<I: Clone> Default for Position<I> {
    fn default() -> Self {
        Self::new()
    }
}

impl<I: Clone> Position<I> {
    /// Not known yet.
    pub const fn new() -> Self {
        Self {
            marks: None,
            cursors: Vec::new(),
        }
    }

    /// The next machine whose cursor must be read, given the machines on
    /// record. Once every one is read the position is known and this returns
    /// `None` for good. With no machine on record there is nothing to read and
    /// the position stays unknown.
    pub fn cursor_needed(&mut self, machines: impl Iterator<Item = u16>) -> Option<u16> {
        if self.marks.is_some() {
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
            self.marks = Some(self.cursors.iter().filter_map(|(_, c)| c.clone()).collect());
            self.cursors.clear();
        }
        None
    }

    /// Records the backend's cursor for `machine`, `None` when it has none.
    pub fn cursor_read(&mut self, machine: u16, cursor: Option<I>) {
        if !self.cursors.iter().any(|(m, _)| *m == machine) {
            let _ = self.cursors.push((machine, cursor));
        }
    }

    /// The records to resume after, or `None` while the position is unknown.
    pub fn marks(&self) -> Option<&Marks<I>> {
        self.marks.as_ref()
    }

    /// Moves to just after the record `id`.
    pub fn step_past(&mut self, id: I) {
        let mut marks = Vec::new();
        let _ = marks.push(id);
        self.marks = Some(marks);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_machine_is_asked_once_before_the_position_is_known() {
        let mut position = Position::<u8>::new();
        assert_eq!(position.cursor_needed([].into_iter()), None);
        assert_eq!(position.marks(), None);

        assert_eq!(position.cursor_needed([1, 2].into_iter()), Some(1));
        position.cursor_read(1, Some(10));
        assert_eq!(position.cursor_needed([1, 2].into_iter()), Some(2));
        assert_eq!(position.marks(), None);
        position.cursor_read(2, None);
        assert_eq!(position.cursor_needed([1, 2].into_iter()), None);
        assert_eq!(position.marks().unwrap()[..], [10]);

        assert_eq!(position.cursor_needed([3].into_iter()), None);
        position.step_past(11);
        assert_eq!(position.marks().unwrap()[..], [11]);
    }
}
