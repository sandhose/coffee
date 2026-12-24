//! Delivery of the history to the coffee-log backend (`backend/README.md` is
//! the contract).
//!
//! Everything here is pure: no sockets, no flash, no clock. The firmware's
//! `push` task reads the rings, owns the connection and the timers, and
//! asks this module what to send and what an answer means.
//!
//! - [`endpoint`]: the provisioned URL, split into scheme, host, port and path
//!   prefix.
//! - [`json`]: the request body, rendered into a fixed buffer, and the two tiny
//!   response bodies, parsed.
//! - [`heartbeat`]: when a quiet board reports that it is alive, and what it
//!   says about itself.
//! - [`http`]: the HTTP/1.1 request head and an incremental response parser.
//! - [`ledger`]: which machine an event record belongs to, learned from the
//!   serials the Baseline ring carries.
//! - [`service`]: holds the service requests through the machine's transitions.
//! - [`signal`]: the RAM queue of alert and status transitions.
//! - [`report`]: which transitions go into that queue.
//! - [`delivery`]: the state machine that walks the Events ring in order,
//!   builds batches, and steps past what the backend acked or refused.
//! - [`snapshots`]: the same for the Baseline ring, one record at a time.
//! - [`position`]: where in a ring the backend is, shared by the two.
//! - [`metrics`]: the `jura_push_*` series.
//! - [`arena`]: how one drain divides the buffer it borrows from `/metrics`.
//! - [`ticket`]: the one-ticket rule of the TLS session store.
//! - [`tls`]: the TLS connector's figures.
//!
//! # Ordering and dedupe
//!
//! Every event is sent from the Events ring, never from the live brew bus. The
//! history task writes a record and then nudges the pusher, which reads forward
//! from its position. Two properties follow:
//!
//! - The `boot`, `flags`, `t`, `total` and `code` the backend keys an event on
//!   are the stored record's bytes, so a live push and a later replay of the same
//!   record are one id.
//! - A live event can never overtake an older unsent record: both are in the
//!   ring, in write order, and the pusher sends the ring in order.
//!
//! Positions are record identities, never comparisons: the record `boot_id` is
//! neither monotonic nor unique (the boot counter restarts after a power loss),
//! so nothing here orders two records by their prefix.

pub mod arena;
pub mod delivery;
pub mod endpoint;
pub mod heartbeat;
pub mod http;
pub mod json;
pub mod ledger;
pub mod metrics;
pub mod position;
pub mod report;
pub mod service;
pub mod signal;
pub mod snapshots;
pub mod ticket;
pub mod tls;

use crate::history::{History, Precision};
use crate::record::{BrewTiming, Flags, Prefix, RecipeDetail, RecordView, VERSION};

/// 2024-01-01T00:00Z in unix minutes: the backend refuses a `TIME_VALID` stamp
/// below this.
pub const MIN_UNIX_MINUTE: u32 = 28_401_120;

/// The fields the backend identifies an event by. The board's position in the
/// ring and the backend's cursor are both one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Identity {
    /// Prefix `boot_id`.
    pub boot: u16,
    /// 1 when the prefix has `TIME_VALID`, else 0.
    pub clock: u8,
    /// Prefix `time`.
    pub t: u32,
    /// Prefix `total`.
    pub total: u32,
    /// Entry code.
    pub code: u8,
}

/// One Events-ring record as the backend receives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventItem {
    /// Prefix `boot_id`.
    pub boot: u16,
    /// Prefix flags, verbatim.
    pub flags: u8,
    /// Prefix `time`.
    pub t: u32,
    /// Prefix `total`.
    pub total: u32,
    /// Entry code.
    pub code: u8,
    /// Entry delta.
    pub n: u8,
    /// Brew volume, if the record carries one.
    pub ml: Option<u16>,
    /// Brew strength, if the record carries one.
    pub strength: Option<u8>,
    /// The record's timing section.
    pub timing: Option<BrewTiming>,
    /// The record's recipe section.
    pub recipe: RecipeDetail,
    /// Unix seconds of completion and whether they are exact to the second, as
    /// [`EventItem::date`] found them. `None` until dated, and for a record
    /// nothing can date.
    pub at: Option<(i64, bool)>,
}

impl EventItem {
    /// The record as an event, or `None` when the backend would refuse it: no
    /// entry, a zero code or delta, or a `TIME_VALID` stamp before 2024.
    pub fn from_view(view: RecordView<'_>) -> Option<Self> {
        let prefix = view.prefix();
        let entry = view.product_deltas().next()?;
        if entry.code == 0 || entry.delta == 0 {
            return None;
        }
        if prefix.time_valid() && prefix.time < MIN_UNIX_MINUTE {
            return None;
        }
        Some(Self {
            boot: prefix.boot_id,
            flags: prefix.flags.bits(),
            t: prefix.time,
            total: prefix.total,
            code: entry.code,
            n: entry.delta,
            ml: view.brew_volume_ml(),
            strength: view.brew_strength(),
            timing: view.brew_timing(),
            recipe: view.brew_recipe(),
            at: None,
        })
    }

    /// The backend id of this event.
    pub const fn identity(&self) -> Identity {
        Identity {
            boot: self.boot,
            clock: self.flags & Flags::TIME_VALID.bits(),
            t: self.t,
            total: self.total,
            code: self.code,
        }
    }

    /// The record's prefix, as far as dating needs it.
    pub const fn prefix(&self) -> Prefix {
        Prefix {
            version: VERSION,
            flags: Flags(self.flags),
            boot_id: self.boot,
            time: self.t,
            total: self.total,
        }
    }

    /// Fills [`EventItem::at`] the way [`History::replayed_event`] dates the
    /// record, with the anchors `history` knows.
    pub fn date(&mut self, history: &History) {
        let (unix, precision) = history.date_record(&self.prefix(), self.timing);
        self.at = unix.map(|unix| (unix, precision == Precision::Second));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::{Baseline, Event, ProductDelta, Ring, Stamp};
    use std::vec::Vec;

    fn item(event: &Event) -> Option<EventItem> {
        let mut buf = [0u8; 64];
        let len = event.encode(&mut buf).unwrap();
        EventItem::from_view(RecordView::decode(&buf[..len]).unwrap())
    }

    #[test]
    fn an_event_record_converts_with_its_detail_and_timing() {
        let event = Event::new(
            Stamp::Unix(29_942_520),
            812,
            10_234,
            ProductDelta::new(3, 1),
        )
        .with_brew_detail(Some(115), Some(16))
        .with_timing(BrewTiming::new(42, Some(31)))
        .with_recipe(RecipeDetail::new(0x80, 100))
        .partial();
        let mut item = item(&event).unwrap();
        assert_eq!(
            item.identity(),
            Identity {
                boot: 812,
                clock: 1,
                t: 29_942_520,
                total: 10_234,
                code: 3
            }
        );
        assert_eq!(item.flags, 0b10_0001);
        assert_eq!(item.n, 1);
        assert_eq!(item.ml, Some(115));
        assert_eq!(item.strength, Some(16));
        assert_eq!(item.timing.unwrap().duration_secs(), Some(31));
        assert_eq!(item.recipe, RecipeDetail::new(0x80, 100));

        item.date(&History::new());
        assert_eq!(item.at, Some((29_942_520 * 60 + 42, true)));
    }

    #[test]
    fn an_uptime_record_without_an_anchor_stays_undated() {
        let mut item = item(&Event::new(
            Stamp::Uptime(3),
            9,
            10,
            ProductDelta::new(2, 1),
        ))
        .unwrap();
        assert_eq!(item.identity().clock, 0);
        item.date(&History::new());
        assert_eq!(item.at, None);
    }

    #[test]
    fn records_the_backend_would_refuse_are_not_events() {
        assert_eq!(
            item(&Event::new(
                Stamp::Unix(1_000),
                1,
                1,
                ProductDelta::new(3, 1)
            )),
            None
        );
    }

    /// What replay knows after these `(boot, uptime minute, unix minute)`
    /// anchor records, in this order.
    fn anchored(anchors: &[(u16, u32, u32)]) -> History {
        let mut history = History::new();
        for &(boot, uptime, unix) in anchors {
            let mut buf = [0u8; 64];
            let len = Baseline::anchor(boot, uptime, 0, unix)
                .encode(&mut buf)
                .unwrap();
            history.replay_record(Ring::Baseline, RecordView::decode(&buf[..len]).unwrap());
        }
        history
    }

    /// The `at` of a brew of `boot` stamped `stamp`, ending at second 7 of its
    /// minute when `timed`. The prefix alone, which dates the baselines, must
    /// give the same minute.
    fn at(known: &History, boot: u16, stamp: Stamp, timed: bool) -> Option<(i64, bool)> {
        let mut event = Event::new(stamp, boot, 10, ProductDelta::new(2, 1));
        if timed {
            event = event.with_timing(BrewTiming::new(7, Some(31)));
        }
        let mut item = item(&event).unwrap();
        item.date(known);
        let second = if timed { 7 } else { 0 };
        assert_eq!(
            known.date_record(&item.prefix(), None).0,
            item.at.map(|(unix, _)| unix - second)
        );
        item.at
    }

    #[test]
    fn a_wall_clock_stamp_dates_itself_whatever_the_anchors() {
        // The anchor of its own boot contradicts the stamp and is not used.
        for known in [anchored(&[]), anchored(&[(9, 10, 30_000_000)])] {
            let stamp = Stamp::Unix(29_942_520);
            assert_eq!(at(&known, 9, stamp, true), Some((1_796_551_207, true)));
            assert_eq!(at(&known, 9, stamp, false), Some((1_796_551_200, false)));
        }
    }

    #[test]
    fn an_uptime_stamp_is_dated_by_its_own_boot_up_to_the_anchor() {
        let known = anchored(&[(9, 10, 29_942_530)]);
        let up = Stamp::Uptime;
        assert_eq!(at(&known, 9, up(4), true), Some((1_796_551_447, false)));
        assert_eq!(at(&known, 9, up(4), false), Some((1_796_551_440, false)));
        assert_eq!(at(&known, 9, up(0), false), Some((1_796_551_200, false)));
        assert_eq!(at(&known, 9, up(10), false), Some((1_796_551_800, false)));
        assert_eq!(at(&known, 9, up(11), false), None, "past the anchor");
        assert_eq!(at(&known, 8, up(4), true), None, "another boot");
    }

    #[test]
    fn an_uptime_stamp_is_undated_until_its_anchor_arrives() {
        let stamp = Stamp::Uptime(4);
        assert_eq!(at(&anchored(&[]), 9, stamp, true), None);
        assert_eq!(at(&anchored(&[(8, 50, 29_000_000)]), 9, stamp, true), None);
        assert_eq!(
            at(
                &anchored(&[(8, 50, 29_000_000), (9, 10, 29_942_530)]),
                9,
                stamp,
                true
            ),
            Some((1_796_551_447, false))
        );
    }

    #[test]
    fn a_stamp_mapped_to_the_epoch_or_before_is_undated() {
        let known = anchored(&[(9, 10, 5)]);
        assert_eq!(at(&known, 9, Stamp::Uptime(5), false), None);
        assert_eq!(at(&known, 9, Stamp::Uptime(6), false), Some((60, false)));
    }

    #[test]
    fn the_anchor_with_the_highest_uptime_dates_a_boot() {
        let (low, high) = ((9, 10, 29_942_530), (9, 20, 29_942_541));
        for known in [anchored(&[low, high]), anchored(&[high, low])] {
            assert_eq!(
                at(&known, 9, Stamp::Uptime(15), false),
                Some((29_942_536 * 60, false))
            );
        }
        // At equal uptime the later record stands.
        let known = anchored(&[(9, 10, 29_942_530), (9, 10, 29_942_531)]);
        assert_eq!(
            at(&known, 9, Stamp::Uptime(10), false),
            Some((29_942_531 * 60, false))
        );
    }

    #[test]
    fn a_ninth_boot_takes_the_place_of_the_oldest_anchor() {
        let anchor = |boot: u16| (boot, 10, 29_942_530 + u32::from(boot));
        let dated = |known: &History| -> Vec<u16> {
            (0..10)
                .filter(|&boot| at(known, boot, Stamp::Uptime(4), false).is_some())
                .collect()
        };

        let mut anchors: Vec<_> = (0..9).map(anchor).collect();
        assert_eq!(dated(&anchored(&anchors)), [1, 2, 3, 4, 5, 6, 7, 8]);

        // An anchor for the boot next in line moves the line on.
        anchors.insert(8, anchor(0));
        assert_eq!(dated(&anchored(&anchors)), [0, 2, 3, 4, 5, 6, 7, 8]);
    }
}
