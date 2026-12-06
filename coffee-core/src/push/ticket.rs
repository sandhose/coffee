//! The TLS session-ticket store's rule: one ticket, for one server, used once.
//!
//! The pusher talks to a single backend, and a TLS 1.3 ticket should not be
//! offered twice. Each stored ticket also carries the server's certificate
//! chain (a few KiB of heap), so the store keeps at most one: a newer ticket
//! replaces the older, and taking a ticket empties the slot. The firmware's
//! rustls session store wraps this.

/// At most one value, keyed by the server it belongs to.
#[derive(Debug)]
pub struct TicketSlot<K, V> {
    slot: Option<(K, V)>,
}

impl<K, V> Default for TicketSlot<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K, V> TicketSlot<K, V> {
    /// An empty slot.
    pub const fn new() -> Self {
        Self { slot: None }
    }

    /// Stores `value` for `server`, dropping whatever was held.
    pub fn insert(&mut self, server: K, value: V) {
        self.slot = Some((server, value));
    }

    /// Takes the value held for `server`, leaving the slot empty. A value for
    /// another server stays.
    pub fn take<Q>(&mut self, server: &Q) -> Option<V>
    where
        K: PartialEq<Q>,
        Q: ?Sized,
    {
        match &self.slot {
            Some((key, _)) if key == server => self.slot.take().map(|(_, value)| value),
            _ => None,
        }
    }

    /// Whether a value is held.
    pub fn is_full(&self) -> bool {
        self.slot.is_some()
    }

    /// Drops the held value, if any.
    pub fn clear(&mut self) {
        self.slot = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_is_taken_once() {
        let mut slot = TicketSlot::new();
        slot.insert("a.example", 1);
        assert!(slot.is_full());
        assert_eq!(slot.take(&"a.example"), Some(1));
        assert_eq!(slot.take(&"a.example"), None);
        assert!(!slot.is_full());
    }

    #[test]
    fn a_newer_ticket_replaces_the_older() {
        let mut slot = TicketSlot::new();
        slot.insert("a.example", 1);
        slot.insert("a.example", 2);
        assert_eq!(slot.take(&"a.example"), Some(2));
        assert_eq!(slot.take(&"a.example"), None);
    }

    #[test]
    fn another_server_does_not_get_or_drop_the_ticket() {
        let mut slot = TicketSlot::new();
        slot.insert("a.example", 1);
        assert_eq!(slot.take(&"b.example"), None);
        assert!(slot.is_full());
        slot.insert("b.example", 3);
        assert_eq!(slot.take(&"a.example"), None);
        assert_eq!(slot.take(&"b.example"), Some(3));
    }

    #[test]
    fn clear_empties_the_slot() {
        let mut slot = TicketSlot::new();
        slot.insert("a.example", 1);
        slot.clear();
        assert_eq!(slot.take(&"a.example"), None);
    }
}
