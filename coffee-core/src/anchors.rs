//! Boot anchors: dating the records a boot wrote before its first sync.
//!
//! A record written before the clock was set carries its boot's uptime. The
//! [`Flags::ANCHOR`] record that boot writes on its first sync maps uptime to
//! wall-clock time. [`BootAnchors`] holds those mappings and dates any record's
//! prefix, so that every reader of the rings gives a record the same date.
//!
//! [`Flags::ANCHOR`]: crate::record::Flags::ANCHOR

use crate::record::{BrewTiming, Prefix};

/// Boots whose [`Flags::ANCHOR`] record can be held at once.
///
/// An anchor is only useful to records from its own boot, and only records
/// written *before* that boot's first sync are undatable at all — so this only
/// has to cover the recent boots that spent time without a clock. Eight is
/// several days of the pathological case (boot, write, never sync, reboot).
///
/// [`Flags::ANCHOR`]: crate::record::Flags::ANCHOR
pub const MAX_REPLAY_ANCHORS: usize = 8;

/// How far a record's instant can be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Precision {
    /// Wall-clock time to the second: a [`Flags::TIME_VALID`] record carrying a
    /// brew-timing section.
    ///
    /// [`Flags::TIME_VALID`]: crate::record::Flags::TIME_VALID
    Second,
    /// Good to the minute at best. Either the record carries no timing, so the
    /// instant is the start of its stamp's minute, or it was stamped with
    /// uptime and dated through an anchor, whose minute-truncated mapping
    /// leaves the second up to a minute off either way.
    Minute,
}

/// One boot's `(uptime, unix)` mapping, as an anchor record carries it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BootAnchor {
    /// The boot whose stamps this dates.
    boot_id: u16,
    /// The anchor record's own uptime stamp, in minutes.
    uptime_minutes: u32,
    /// The unix minute that uptime was.
    unix_minute: u32,
}

/// The mappings of the last [`MAX_REPLAY_ANCHORS`] boots that had one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootAnchors {
    slots: [Option<BootAnchor>; MAX_REPLAY_ANCHORS],
    /// Round-robin insertion point in `slots`.
    next: u8,
}

impl BootAnchors {
    /// No boot known. All-zero, so that a `static` of it lands in `.bss`.
    pub const fn new() -> Self {
        Self {
            slots: [None; MAX_REPLAY_ANCHORS],
            next: 0,
        }
    }

    /// Learns one boot's `(uptime, unix)` mapping.
    pub fn register(&mut self, boot_id: u16, uptime_minutes: u32, unix_minute: u32) {
        let anchor = BootAnchor {
            boot_id,
            uptime_minutes,
            unix_minute,
        };
        // One anchor per boot, and the one with the highest uptime wins:
        // [`BootAnchors::dated`] refuses any stamp past its anchor's own uptime,
        // so a higher anchor dates strictly more of that boot's records. Replay
        // sees records in no order — a half-erased page can hand back the ring
        // from anywhere — so "whichever arrived last" would let an earlier
        // anchor undate every record written after it.
        let slot = self
            .slots
            .iter()
            .position(|a| a.is_some_and(|a| a.boot_id == boot_id))
            .unwrap_or(self.next as usize);
        let superseded = self.slots[slot]
            .is_none_or(|held| held.boot_id != boot_id || held.uptime_minutes <= uptime_minutes);
        if superseded {
            self.slots[slot] = Some(anchor);
        }
        if slot == self.next as usize {
            self.next = (self.next + 1) % MAX_REPLAY_ANCHORS as u8;
        }
    }

    /// Unix seconds of a record's completion and how far they can be trusted:
    /// the prefix's minute (through its boot's anchor when uptime-stamped) plus
    /// the timing's second. `None` for an uptime stamp whose boot has no anchor.
    pub fn date_record(
        &self,
        prefix: &Prefix,
        timing: Option<BrewTiming>,
    ) -> (Option<i64>, Precision) {
        let precision = match timing {
            Some(_) if prefix.time_valid() => Precision::Second,
            _ => Precision::Minute,
        };
        let completed = self
            .unix(prefix)
            .map(|unix| unix + timing.map_or(0, |t| i64::from(t.end_second())));
        (completed, precision)
    }

    /// Unix seconds of the minute a record is stamped with, if it can be dated.
    pub fn unix(&self, prefix: &Prefix) -> Option<i64> {
        if prefix.time_valid() {
            return Some(i64::from(prefix.time) * 60);
        }
        self.dated(prefix.boot_id, prefix.time)
    }

    /// Dates an uptime stamp through the anchor of its own boot.
    ///
    /// Refuses a stamp *later* than the anchor's own: everything a boot writes
    /// after its first sync carries wall-clock time, so an uptime stamp past
    /// the anchor is a truncated-`boot_id` collision between two boots rather
    /// than a record this anchor may speak for.
    pub fn dated(&self, boot_id: u16, uptime_minutes: u32) -> Option<i64> {
        let anchor = self.slots.iter().flatten().find(|a| a.boot_id == boot_id)?;
        if uptime_minutes > anchor.uptime_minutes {
            return None;
        }
        let minute = i64::from(anchor.unix_minute) - i64::from(anchor.uptime_minutes)
            + i64::from(uptime_minutes);
        (minute > 0).then_some(minute * 60)
    }
}

impl Default for BootAnchors {
    fn default() -> Self {
        Self::new()
    }
}
