//! Boot anchors: dating the records a boot wrote before its first sync.

use super::{History, MAX_REPLAY_ANCHORS};
use crate::record::{BrewTiming, Prefix};

/// How far a [`ReplayedEvent`]'s instant can be trusted.
///
/// [`ReplayedEvent`]: super::ReplayedEvent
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
pub(super) struct BootAnchor {
    /// The boot whose stamps this dates.
    boot_id: u16,
    /// The anchor record's own uptime stamp, in minutes.
    uptime_minutes: u32,
    /// The unix minute that uptime was.
    unix_minute: u32,
}

impl History {
    /// Unix seconds of a record's completion and how far they can be trusted,
    /// as [`History::replayed_event`] dates an events-ring record: the prefix's
    /// minute (through its boot's anchor when uptime-stamped) plus the timing's
    /// second. `None` for an uptime stamp whose boot has no anchor.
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
            .replay_unix(prefix)
            .map(|unix| unix + timing.map_or(0, |t| i64::from(t.end_second())));
        (completed, precision)
    }

    /// Learns one boot's `(uptime, unix)` mapping and dates everything that was
    /// waiting for it.
    pub(super) fn register_anchor(&mut self, boot_id: u16, uptime_minutes: u32, unix_minute: u32) {
        let anchor = BootAnchor {
            boot_id,
            uptime_minutes,
            unix_minute,
        };
        // One anchor per boot, and the one with the highest uptime wins:
        // [`History::dated`] refuses any stamp past its anchor's own uptime, so
        // a higher anchor dates strictly more of that boot's records. Replay
        // sees records in no order — a half-erased page can hand back the ring
        // from anywhere — so "whichever arrived last" would let an earlier
        // anchor undate every record written after it.
        let slot = self
            .anchors
            .iter()
            .position(|a| a.is_some_and(|a| a.boot_id == boot_id))
            .unwrap_or(self.next_anchor as usize);
        let superseded = self.anchors[slot]
            .is_none_or(|held| held.boot_id != boot_id || held.uptime_minutes <= uptime_minutes);
        if superseded {
            self.anchors[slot] = Some(anchor);
        }
        if slot == self.next_anchor as usize {
            self.next_anchor = (self.next_anchor + 1) % MAX_REPLAY_ANCHORS as u8;
        }

        for entry in core::mem::take(&mut self.pending) {
            match self.dated(entry.boot_id, entry.uptime_minutes) {
                Some(unix) => {
                    self.note_newest(unix);
                    self.apply_deferred(entry, unix);
                }
                // Still waiting; the push cannot fail, the vector was full at
                // most and every retained entry came out of it.
                None => {
                    let _ = self.pending.push(entry);
                }
            }
        }
    }

    /// The wall-clock instant a replayed record describes, if it has one.
    pub(super) fn replay_unix(&self, prefix: &Prefix) -> Option<i64> {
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
    fn dated(&self, boot_id: u16, uptime_minutes: u32) -> Option<i64> {
        let anchor = self
            .anchors
            .iter()
            .flatten()
            .find(|a| a.boot_id == boot_id)?;
        if uptime_minutes > anchor.uptime_minutes {
            return None;
        }
        let minute = i64::from(anchor.unix_minute) - i64::from(anchor.uptime_minutes)
            + i64::from(uptime_minutes);
        (minute > 0).then_some(minute * 60)
    }
}

#[cfg(test)]
mod tests {
    use crate::clock::Uptime;
    use crate::history::testing::{START_TOTAL, round_trip, unsynced_hourly, utc_at};
    use crate::history::{History, Now};
    use crate::record::{Baseline, Ring};
    use crate::snapshot::Snapshot;
    use crate::time::{self, local_day_number};

    /// Records before the first sync are kept, not dropped: a week of Wi-Fi
    /// downtime must not mean a blank heatmap, so the records written without a
    /// clock are dated retroactively by the one anchor record.
    #[test]
    fn an_anchor_dates_the_records_written_before_the_first_sync() {
        // The sync landed 180 minutes into that boot, at 09:00 UTC — so uptime
        // minute 60 was 07:00 and 120 was 08:00, and those records describe the
        // hours that ended there (06:00 and 07:00 — see `credit_instant`).
        let synced_at = utc_at(2026, 2, 2, 9, 0);
        let boot = 7u16;
        let mut history = History::new();

        for (minute, brews) in [(60u32, 2u8), (120, 3)] {
            let mut buf = [0u8; 512];
            let view = unsynced_hourly(&mut buf, boot, minute, brews);
            history.replay_record(Ring::Hourly, view);
        }
        // Nothing is datable yet, and nothing has been thrown away either.
        assert_eq!(history.detail().daily(local_day_number(synced_at)), None);
        assert_eq!(history.detail().unclocked_brews(), 0);
        assert_eq!(history.newest_record_unix_minute(), None);

        // ... until the anchor turns up, which is a baseline-ring record.
        let mut buf = [0u8; 512];
        let view = round_trip(&mut buf, |b| {
            Baseline::anchor(boot, 180, START_TOTAL, (synced_at / 60) as u32)
                .encode(b)
                .unwrap()
        });
        history.replay_record(Ring::Baseline, view);

        for (hour, brews) in [(6usize, 2u8), (7, 3)] {
            let unix = utc_at(2026, 2, 2, hour as u8, 0);
            let slot = time::heatmap_slot(unix);
            assert_eq!(
                history
                    .detail()
                    .heatmap_cell(slot.index as usize, hour, synced_at),
                Some(brews),
                "the record covering {hour}:00 should have been dated by the anchor"
            );
            assert!(!history.detail().is_gap(slot.index as usize, hour));
        }
        assert_eq!(history.detail().daily(local_day_number(synced_at)), Some(5));
        assert_eq!(history.detail().unclocked_brews(), 0);
        assert_eq!(
            history.newest_record_unix_minute(),
            Some((utc_at(2026, 2, 2, 8, 0) / 60) as u32),
        );

        // A record that turns up *after* its anchor is dated on the spot.
        let mut buf = [0u8; 512];
        let view = unsynced_hourly(&mut buf, boot, 30, 1);
        history.replay_record(Ring::Hourly, view);
        assert_eq!(history.detail().daily(local_day_number(synced_at)), Some(6));

        // ... but one stamped *later* than the anchor is not: everything a boot
        // writes after its first sync carries wall-clock time, so this is a
        // truncated-boot_id collision, not a record this anchor speaks for.
        let mut buf = [0u8; 512];
        let view = unsynced_hourly(&mut buf, boot, 240, 9);
        history.replay_record(Ring::Hourly, view);
        history.finish_replay(Now::synced(synced_at, Uptime::ZERO), &Snapshot::new());
        assert_eq!(history.detail().daily(local_day_number(synced_at)), Some(6));
        assert_eq!(history.detail().unclocked_brews(), 9);
    }

    /// Two anchors from one boot, in the order a rotated ring hands them back.
    ///
    /// [`History::dated`] refuses any stamp past its anchor's own uptime, so
    /// the higher-uptime anchor dates strictly more of that boot's records and
    /// is the one that must be kept. "Whichever arrived last" would let the
    /// earlier anchor undate everything written after it — and replay sees
    /// records in no order at all.
    #[test]
    fn the_highest_uptime_anchor_wins_whatever_the_replay_order() {
        // That boot started at 06:00: uptime minute 60 is 07:00, 180 is 09:00.
        let boot = 5u16;
        let day = local_day_number(utc_at(2026, 2, 2, 8, 0));
        let mut history = History::new();

        // A record from late in the boot, before any anchor turns up.
        let mut buf = [0u8; 512];
        let view = unsynced_hourly(&mut buf, boot, 150, 3);
        history.replay_record(Ring::Hourly, view);

        // uptime 180 ↔ 09:00, which dates the waiting record (uptime 150 =
        // 08:30, covering the hour that ended there).
        let mut buf = [0u8; 512];
        let view = round_trip(&mut buf, |b| {
            Baseline::anchor(
                boot,
                180,
                START_TOTAL,
                (utc_at(2026, 2, 2, 9, 0) / 60) as u32,
            )
            .encode(b)
            .unwrap()
        });
        history.replay_record(Ring::Baseline, view);
        assert_eq!(history.detail().daily(day), Some(3));

        // An earlier anchor from the same boot, arriving afterwards. It agrees
        // with the first — same boot, same clock — it just speaks for less.
        let mut buf = [0u8; 512];
        let view = round_trip(&mut buf, |b| {
            Baseline::anchor(
                boot,
                60,
                START_TOTAL,
                (utc_at(2026, 2, 2, 7, 0) / 60) as u32,
            )
            .encode(b)
            .unwrap()
        });
        history.replay_record(Ring::Baseline, view);

        // So a record from uptime 170 (08:50) still dates.
        let mut buf = [0u8; 512];
        let view = unsynced_hourly(&mut buf, boot, 170, 2);
        history.replay_record(Ring::Hourly, view);
        history.finish_replay(
            Now::synced(utc_at(2026, 2, 2, 10, 0), Uptime::ZERO),
            &Snapshot::new(),
        );

        assert_eq!(
            history.detail().unclocked_brews(),
            0,
            "the later record is inside the surviving anchor's reach"
        );
        assert_eq!(history.detail().daily(day), Some(5));
    }
}
