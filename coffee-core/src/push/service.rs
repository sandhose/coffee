//! Steadies the descale and clean requests before their edges are queued.
//!
//! The machine drops both bits while it starts up, shuts down or runs a
//! programme, and raises them again when it is done. Only a mask with
//! `coffee_ready` set says whether a service is still wanted.

/// `coffee_ready`: the machine shows its ready screen.
const READY: u64 = 1 << 13;

/// `decalc_alert` and `cleaning_alert`.
const SERVICE: u64 = 1 << 33 | 1 << 34;

/// Keeps a service bit set until a ready mask has it clear.
///
/// A real clear is therefore reported when the machine is next ready after the
/// programme that satisfied it.
#[derive(Debug, Clone, Copy, Default)]
pub struct ServiceHold {
    held: u64,
}

impl ServiceHold {
    /// Nothing held.
    pub const fn new() -> Self {
        Self { held: 0 }
    }

    /// Feeds one trusted mask; returns it with the held service bits set.
    pub fn observe(&mut self, mask: u64) -> u64 {
        if mask & READY != 0 {
            self.held = 0;
        }
        self.held |= mask & SERVICE;
        mask | self.held
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESCALE: u64 = 1 << 33;
    const CLEAN: u64 = 1 << 34;
    const PLEASE_WAIT: u64 = 1 << 17;
    const FILL_WATER: u64 = 1 << 1;

    #[test]
    fn a_request_survives_a_wake() {
        let mut hold = ServiceHold::new();
        assert_eq!(hold.observe(PLEASE_WAIT | DESCALE), PLEASE_WAIT | DESCALE);
        assert_eq!(hold.observe(0), DESCALE);
        assert_eq!(hold.observe(READY | DESCALE), READY | DESCALE);
    }

    #[test]
    fn a_ready_mask_without_the_bit_clears_it() {
        let mut hold = ServiceHold::new();
        hold.observe(DESCALE | CLEAN);
        assert_eq!(hold.observe(READY | CLEAN), READY | CLEAN);
        assert_eq!(hold.observe(0), CLEAN);
        assert_eq!(hold.observe(READY), READY);
        assert_eq!(hold.observe(0), 0);
    }

    #[test]
    fn other_bits_pass_through() {
        let mut hold = ServiceHold::new();
        assert_eq!(hold.observe(FILL_WATER), FILL_WATER);
        assert_eq!(hold.observe(0), 0);
    }
}
