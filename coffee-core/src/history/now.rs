//! What the clocks say at one instant, and the record stamp for it.

use crate::clock::Uptime;
use crate::record::Stamp;

/// What the device believes about "now" when it calls into [`History`].
///
/// Uptime is always available; unix time only once SNTP (or a restored RTC
/// anchor) has landed. Carrying both rather than one is what lets the same code
/// path serve the pre-sync case, whose records are kept, not dropped.
///
/// [`History`]: super::History
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Now {
    /// Monotonic uptime, always known.
    pub uptime: Uptime,
    /// Wall-clock seconds, or `None` before the clock has ever been set.
    pub unix: Option<i64>,
}

impl Now {
    /// A moment with a wall clock behind it.
    pub const fn synced(unix: i64, uptime: Uptime) -> Self {
        Self {
            uptime,
            unix: Some(unix),
        }
    }

    /// A moment before the first sync.
    pub const fn unsynced(uptime: Uptime) -> Self {
        Self { uptime, unix: None }
    }

    /// The record stamp for this moment: unix minutes when the clock is set,
    /// uptime minutes (`TIME_VALID` clear) when it is not.
    pub const fn stamp(self) -> Stamp {
        match self.unix {
            Some(unix) if unix >= 0 => Stamp::Unix((unix / 60) as u32),
            _ => Stamp::from_uptime(self.uptime),
        }
    }
}

/// The record stamp for an instant known in both clocks.
///
/// [`Now::stamp`]'s rule, applied to an instant that is not "now": the events a
/// live brew produces are stamped from the brew, which may be a task wake-up
/// behind the call that reports it.
pub(super) const fn stamp_at(at_unix: Option<i64>, uptime: Uptime) -> Stamp {
    match at_unix {
        Some(unix) if unix >= 0 => Stamp::Unix((unix / 60) as u32),
        _ => Stamp::from_uptime(uptime),
    }
}

/// The instant [`stamp_at`] stamps, in whole seconds of the same clock: the
/// [`BrewTiming`] beside a stamp must count from the minute the stamp names.
///
/// [`BrewTiming`]: crate::record::BrewTiming
pub(super) const fn end_secs_at(at_unix: Option<i64>, uptime: Uptime) -> u64 {
    match at_unix {
        Some(unix) if unix >= 0 => unix as u64,
        _ => uptime.as_secs(),
    }
}

#[cfg(test)]
mod tests {
    use super::Now;
    use crate::clock::Uptime;
    use crate::history::testing::utc_at;
    use crate::record::Stamp;

    /// The record stamp follows the clock, not the caller: `TIME_VALID` is
    /// derived, and a `Now` without a clock produces uptime minutes.
    #[test]
    fn now_stamps_records_by_what_the_clock_knows() {
        let unix = utc_at(2026, 2, 2, 9, 30);
        let synced = Now::synced(unix, Uptime::from_secs(600));
        assert_eq!(synced.stamp(), Stamp::Unix((unix / 60) as u32));
        assert!(synced.stamp().is_unix());

        let unsynced = Now::unsynced(Uptime::from_secs(3660));
        assert_eq!(unsynced.stamp(), Stamp::Uptime(61));
        assert!(!unsynced.stamp().is_unix());
    }
}
