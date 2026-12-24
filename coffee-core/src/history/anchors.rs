//! Dating what replay reads, through [`BootAnchors`].

use super::History;
use crate::anchors::{BootAnchors, Precision};
use crate::record::{BrewTiming, Prefix};

impl History {
    /// The boot anchors known so far: all a reader of the rings needs to date
    /// a record the way this history does.
    pub fn anchors(&self) -> &BootAnchors {
        &self.anchors
    }

    /// Dates a record ([`BootAnchors::date_record`]).
    pub fn date_record(
        &self,
        prefix: &Prefix,
        timing: Option<BrewTiming>,
    ) -> (Option<i64>, Precision) {
        self.anchors.date_record(prefix, timing)
    }

    /// Learns one boot's `(uptime, unix)` mapping and dates everything that was
    /// waiting for it.
    pub(super) fn register_anchor(&mut self, boot_id: u16, uptime_minutes: u32, unix_minute: u32) {
        self.anchors.register(boot_id, uptime_minutes, unix_minute);

        for entry in core::mem::take(&mut self.pending) {
            match self.anchors.dated(entry.boot_id, entry.uptime_minutes) {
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
}

#[cfg(test)]
mod tests {
    use crate::clock::Uptime;
    use crate::history::testing::{START_TOTAL, round_trip, unsynced_hourly, utc_at};
    use crate::history::{History, Now};
    use crate::record::{Baseline, Prefix, Ring, Stamp};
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

    /// The pusher dates records through a copy of the anchors, so the copy must
    /// know a boot as soon as its first sync is folded in.
    #[test]
    fn the_first_sync_makes_this_boots_records_datable() {
        let synced_at = utc_at(2026, 2, 2, 9, 0);
        let written = Prefix::new(Stamp::Uptime(60), 7, START_TOTAL);
        let mut history = History::new();
        history.set_boot_id(7);
        assert_eq!(history.anchors().unix(&written), None);

        let now = Now::synced(synced_at, Uptime::from_secs(180 * 60));
        history.on_clock_sync(now, &Snapshot::new(), None);
        let copy = *history.anchors();
        assert_eq!(copy.unix(&written), Some(utc_at(2026, 2, 2, 7, 0)));
        assert_eq!(
            copy.date_record(&written, None),
            history.date_record(&written, None)
        );
    }

    /// Two anchors from one boot, in the order a rotated ring hands them back.
    ///
    /// [`BootAnchors::dated`](crate::anchors::BootAnchors::dated) refuses any stamp past its anchor's own uptime, so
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
