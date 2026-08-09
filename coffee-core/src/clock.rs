//! Monotonic uptime, and its mapping to wall-clock time.
//!
//! The firmware only has a monotonic timer (`embassy_time::Instant`, reset to
//! zero on every boot including the software-reset path in the BLE-wedge
//! recovery). Wall-clock time arrives later, from SNTP, as one
//! `(unix_at_sync, uptime_at_sync)` pair — so every timestamp in the system is
//! really "this uptime, dated through that anchor".
//!
//! [`Uptime`] exists so this crate can do that arithmetic without depending on
//! embassy: the firmware converts at the boundary
//! (`Uptime::from_millis(instant.as_millis())`).

use crate::time::{SECS_PER_MINUTE, div_floor};

/// Milliseconds since boot, monotonic.
///
/// A plain newtype rather than `embassy_time::Instant` so this crate stays
/// embassy-free (docs/archive/STATS.md, "The coffee-core crate").
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Uptime(pub u64);

impl Uptime {
    /// Zero — the instant of boot.
    pub const ZERO: Self = Self(0);

    /// From milliseconds since boot.
    pub const fn from_millis(millis: u64) -> Self {
        Self(millis)
    }

    /// From seconds since boot.
    pub const fn from_secs(secs: u64) -> Self {
        Self(secs.saturating_mul(1000))
    }

    /// Milliseconds since boot.
    pub const fn as_millis(self) -> u64 {
        self.0
    }

    /// Whole seconds since boot.
    pub const fn as_secs(self) -> u64 {
        self.0 / 1000
    }

    /// Whole minutes since boot.
    pub const fn as_minutes(self) -> u64 {
        self.0 / 60_000
    }

    /// Whole minutes since boot, as the `u32` a record prefix carries when
    /// `TIME_VALID` is clear (see [`crate::record`]).
    ///
    /// Saturates: 2^32 minutes is ~8000 years of uptime, so this is a
    /// formality, but a wrapped stamp would date a record to the wrong hour
    /// rather than to no hour at all.
    pub const fn as_minutes_u32(self) -> u32 {
        let minutes = self.as_minutes();
        if minutes > u32::MAX as u64 {
            u32::MAX
        } else {
            minutes as u32
        }
    }

    /// Whole seconds between an earlier uptime and this one, saturating to
    /// zero rather than wrapping if `earlier` is actually later — a renderer
    /// comparing its own "now" against a stamp is trusted to have captured
    /// them in order, but this is the same defensive shape as
    /// [`crate::brew`]'s `secs_between` for the case where it has not.
    #[must_use]
    pub const fn saturating_secs_since(self, earlier: Self) -> u64 {
        self.0.saturating_sub(earlier.0) / 1000
    }
}

/// A single `(unix, uptime)` pair: everything the firmware keeps of the clock.
///
/// One anchor is enough because the offset between the two clocks is constant
/// between syncs; a re-sync replaces the anchor rather than accumulating drift
/// corrections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ClockAnchor {
    /// Unix seconds at the moment of the sync.
    pub unix_at_sync: i64,
    /// Uptime at the moment of the sync.
    pub uptime_at_sync: Uptime,
}

impl ClockAnchor {
    /// Pair a wall-clock reading with the uptime it was taken at.
    pub const fn new(unix_at_sync: i64, uptime_at_sync: Uptime) -> Self {
        Self {
            unix_at_sync,
            uptime_at_sync,
        }
    }

    /// Unix seconds at an arbitrary uptime, `None` if that lands before 1970.
    ///
    /// **The signed case is the normal case, not an edge case**: BLE typically
    /// connects (and stamps a `last_success`) before Wi-Fi and SNTP come up, so
    /// callers routinely date an uptime that *precedes* the anchor. Hence i64
    /// arithmetic and floor division throughout — unsigned subtraction here
    /// would wrap into a timestamp ~584 million years in the future, and
    /// truncating division would round a negative delta the wrong way.
    ///
    /// `None` means "not datable", which the caller must render as unknown
    /// rather than as some clamped instant: a fabricated timestamp lands data
    /// in a real bucket, which is worse than admitting the gap.
    pub const fn unix_at(&self, uptime: Uptime) -> Option<i64> {
        let (now, sync) = (uptime.as_millis(), self.uptime_at_sync.as_millis());
        // Uptimes this large cannot be real; the cast below would go negative.
        if now > i64::MAX as u64 || sync > i64::MAX as u64 {
            return None;
        }
        let delta_secs = div_floor(now as i64 - sync as i64, 1000);
        match self.unix_at_sync.checked_add(delta_secs) {
            Some(unix) if unix >= 0 => Some(unix),
            _ => None,
        }
    }

    /// Unix *minute* at an arbitrary uptime — the record prefix's time field
    /// when `TIME_VALID` is set. `None` if not datable or past 2106.
    pub const fn unix_minute_at(&self, uptime: Uptime) -> Option<u32> {
        match self.unix_at(uptime) {
            Some(unix) => {
                let minute = div_floor(unix, SECS_PER_MINUTE);
                if minute > u32::MAX as i64 {
                    None
                } else {
                    Some(minute as u32)
                }
            }
            None => None,
        }
    }

    /// The uptime at which a given unix instant occurred (or will), `None` if
    /// that is before this boot.
    ///
    /// Used to turn a stored unix deadline back into something the monotonic
    /// timer can wait on.
    pub const fn uptime_at(&self, unix: i64) -> Option<Uptime> {
        let sync = self.uptime_at_sync.as_millis();
        if sync > i64::MAX as u64 {
            return None;
        }
        // Every step is checked: `unix` can be attacker-grade garbage (a bad
        // SNTP answer, a corrupt record's stamp) and this runs on a target
        // where a release-mode wrap would be silent.
        match unix.checked_sub(self.unix_at_sync) {
            Some(delta_secs) => match delta_secs.checked_mul(1000) {
                Some(delta_ms) => match (sync as i64).checked_add(delta_ms) {
                    Some(millis) if millis >= 0 => Some(Uptime::from_millis(millis as u64)),
                    _ => None,
                },
                None => None,
            },
            None => None,
        }
    }

    /// Re-anchor to a fresh sync.
    ///
    /// Named for what the SNTP task does with it: a step is expected to be
    /// small, but nothing here requires that — the sanity check that a sync
    /// must not land before the newest record already in flash lives in the
    /// firmware, where the rings are.
    pub const fn resync(&mut self, unix_at_sync: i64, uptime_at_sync: Uptime) {
        self.unix_at_sync = unix_at_sync;
        self.uptime_at_sync = uptime_at_sync;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::unix_from_civil;

    /// 2026-08-08 09:00:00 UTC, synced 90 s after boot.
    fn anchor() -> ClockAnchor {
        ClockAnchor::new(unix_from_civil(2026, 8, 8, 9, 0, 0), Uptime::from_secs(90))
    }

    #[test]
    fn dates_uptimes_after_the_sync() {
        let a = anchor();
        assert_eq!(a.unix_at(Uptime::from_secs(90)), Some(a.unix_at_sync));
        assert_eq!(a.unix_at(Uptime::from_secs(150)), Some(a.unix_at_sync + 60));
        assert_eq!(
            a.unix_at(Uptime::from_secs(90 + 86_400)),
            Some(a.unix_at_sync + 86_400)
        );
    }

    /// The case docs/archive/STATS.md calls out: BLE connected before SNTP, so the data
    /// being dated is *older* than the anchor.
    #[test]
    fn dates_uptimes_before_the_sync() {
        let a = anchor();
        assert_eq!(a.unix_at(Uptime::from_secs(30)), Some(a.unix_at_sync - 60));
        assert_eq!(a.unix_at(Uptime::ZERO), Some(a.unix_at_sync - 90));
        // Sub-second deltas floor toward the past on both sides of the anchor,
        // so a stamp is never dated later than it happened.
        assert_eq!(a.unix_at(Uptime::from_millis(90_500)), Some(a.unix_at_sync));
        assert_eq!(
            a.unix_at(Uptime::from_millis(89_500)),
            Some(a.unix_at_sync - 1)
        );
        assert_eq!(
            a.unix_at(Uptime::from_millis(89_999)),
            Some(a.unix_at_sync - 1)
        );
    }

    /// An anchor near the epoch plus an uptime older than it must not wrap into
    /// the year 584 million; it must simply be undatable.
    #[test]
    fn rejects_pre_epoch_and_absurd_results() {
        let a = ClockAnchor::new(60, Uptime::from_secs(300));
        assert_eq!(a.unix_at(Uptime::from_secs(300)), Some(60));
        assert_eq!(a.unix_at(Uptime::from_secs(241)), Some(1));
        assert_eq!(a.unix_at(Uptime::from_secs(240)), Some(0));
        assert_eq!(a.unix_at(Uptime::from_secs(239)), None);
        assert_eq!(a.unix_at(Uptime::ZERO), None);

        // A garbage uptime (u64 that does not fit i64 ms) is refused, not cast.
        let huge = Uptime(u64::MAX);
        assert_eq!(anchor().unix_at(huge), None);
        assert_eq!(ClockAnchor::new(0, huge).unix_at(Uptime::ZERO), None);
        assert_eq!(ClockAnchor::new(i64::MAX, Uptime::ZERO).unix_at(huge), None);
    }

    #[test]
    fn unix_minute_matches_the_record_stamp() {
        let a = anchor();
        assert_eq!(
            a.unix_minute_at(Uptime::from_secs(90)),
            Some((a.unix_at_sync / 60) as u32)
        );
        // Seconds are floored away, never rounded up into the next minute.
        assert_eq!(
            a.unix_minute_at(Uptime::from_secs(90 + 59)),
            a.unix_minute_at(Uptime::from_secs(90))
        );
        assert_eq!(
            a.unix_minute_at(Uptime::from_secs(90 + 60)),
            Some((a.unix_at_sync / 60) as u32 + 1)
        );
        // Past 2106 the u32 minute field would wrap; refuse instead.
        let far = ClockAnchor::new(u32::MAX as i64 * 60 + 60, Uptime::ZERO);
        assert_eq!(far.unix_minute_at(Uptime::ZERO), None);
    }

    #[test]
    fn uptime_at_is_the_inverse() {
        let a = anchor();
        for secs in [0u64, 30, 90, 150, 100_000] {
            let up = Uptime::from_secs(secs);
            let unix = a.unix_at(up).unwrap();
            assert_eq!(a.uptime_at(unix), Some(up));
        }
        // Instants before this boot have no uptime.
        assert_eq!(a.uptime_at(a.unix_at_sync - 91), None);
        assert_eq!(a.uptime_at(a.unix_at_sync - 90), Some(Uptime::ZERO));
        assert_eq!(a.uptime_at(i64::MIN), None);
    }

    #[test]
    fn uptime_units() {
        let up = Uptime::from_millis(3_723_456);
        assert_eq!(up.as_millis(), 3_723_456);
        assert_eq!(up.as_secs(), 3723);
        assert_eq!(up.as_minutes(), 62);
        assert_eq!(up.as_minutes_u32(), 62);
        assert_eq!(Uptime(u64::MAX).as_minutes_u32(), u32::MAX);
        assert_eq!(Uptime::ZERO, Uptime::default());
    }

    #[test]
    fn saturating_secs_since_floors_and_never_wraps() {
        let earlier = Uptime::from_secs(10);
        let later = Uptime::from_millis(15_999);
        assert_eq!(later.saturating_secs_since(earlier), 5);
        // Sub-second remainder is floored away, not rounded up.
        assert_eq!(Uptime::from_secs(10).saturating_secs_since(earlier), 0);
        // A caller that hands over an "earlier" that is actually later gets 0
        // instead of wrapping into a huge duration.
        assert_eq!(earlier.saturating_secs_since(later), 0);
    }

    #[test]
    fn resync_replaces_the_anchor() {
        let mut a = anchor();
        let unix = a.unix_at_sync + 3;
        a.resync(unix, Uptime::from_secs(3600));
        assert_eq!(a.unix_at(Uptime::from_secs(3600)), Some(unix));
    }
}
