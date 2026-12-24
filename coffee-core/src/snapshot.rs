//! The counter snapshot and the sanity window that guards it.
//!
//! This is what the BLE polling loop publishes into and what `/metrics` renders
//! out of (see [`crate::render`]). It holds no locks and no timers: the firmware
//! owns the `critical_section::Mutex<RefCell<Snapshot>>` and converts its
//! `embassy_time::Instant`s into [`Uptime`] at that boundary, so everything with
//! a decision in it — above all [`Snapshot::publish`]'s accept/reject — is
//! host-testable.

use heapless::Vec;
use jura_protocol as jura;

use crate::clock::Uptime;
use crate::record::CARE_KINDS;

/// How many per-product counters a snapshot can hold. Product codes are `u8`
/// and the observed EF562 blob has far fewer set slots than this.
pub const MAX_COUNTERS: usize = 64;

/// Largest plausible increase of a single product counter between two
/// refreshes. A minute of brewing cannot move a counter by hundreds, so a
/// bigger jump is a misparsed blob rather than a busy morning.
pub const MAX_COUNTER_JUMP: u32 = 500;

/// How many snapshots in a row [`Snapshot::publish`] may reject before it gives
/// up and takes the next one regardless. Without this, a genuine discontinuity —
/// the machine swapped for a loaner, or its counters reset — would wedge the
/// metrics on the old machine's values forever.
pub const MAX_CONSECUTIVE_REJECTS: u32 = 3;

/// Why a statistics read was thrown away instead of published.
///
/// Exposed as `jura_stats_rejected_total{reason=..}`: the dongle answers a new
/// query with the previous one's response often enough that the discard rate
/// is worth watching.
/// The discriminants index [`Snapshot::rejected`], so they are spelled out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Rejected {
    /// The decoded blob does not have the shape of the query that was sent —
    /// typically the other query's response arriving one command late.
    /// Labelled `length` on the wire although the check is on shape: the
    /// machine answers both queries with the same fixed-size buffer (see
    /// `jura::stats::classify`).
    Length = 0,
    /// The command characteristic never reported completion in time.
    Timeout = 1,
    /// The counters parsed, but moved in a way a coffee machine cannot.
    Sanity = 2,
}

impl Rejected {
    /// Every reason, in [`Snapshot::rejected`] order.
    pub const ALL: [Self; 3] = [Self::Length, Self::Timeout, Self::Sanity];

    /// Prometheus label value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Length => "length",
            Self::Timeout => "timeout",
            Self::Sanity => "sanity",
        }
    }
}

/// What put a statistics refresh on the session's schedule.
///
/// Exposed as `jura_stats_refreshes_total{trigger=..}`, counted when the
/// refresh *starts*: the point is to see the alert-driven refreshes firing
/// (and how much of the traffic they are), which
/// `jura_ble_rounds_total{result=..}` — an outcome, and one that also covers
/// attempts that never reached a session — cannot show.
/// The discriminants index [`Snapshot::refreshes`], so they are spelled out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Trigger {
    /// The first lifetime / maintenance query of a session, run as soon as the
    /// link is up.
    Initial = 0,
    /// The background cadence (`BACKGROUND_STATS_INTERVAL_MS`, or the
    /// maintenance fallback that rides on it).
    Interval = 1,
    /// An alert-bitfield edge said the counters just moved (see
    /// [`jura::status::BREW_EVENT_BITS`] / [`jura::status::CARE_EVENT_BITS`]).
    Event = 2,
}

impl Trigger {
    /// Every trigger, in [`Snapshot::refreshes`] order.
    pub const ALL: [Self; 3] = [Self::Initial, Self::Interval, Self::Event];

    /// Prometheus label value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Initial => "initial",
            Self::Interval => "interval",
            Self::Event => "event",
        }
    }
}

/// Machine identity, as reported by the advertisement's manufacturer data or
/// the About characteristic, plus the dongle's BLE address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MachineId {
    /// JURA article number (15154 = X6 / EF562 family).
    pub article: u16,
    /// Machine number.
    pub machine: u16,
    /// Serial number.
    pub serial: u16,
    /// The dongle's BLE (MAC) address, in the wire (little-endian) byte order
    /// as `firmware::ble` reads it off `BdAddr`. [`crate::render::render_into`]
    /// reverses it back to the conventional big-endian display order when
    /// formatting.
    pub addr: [u8; 6],
}

impl MachineId {
    /// Builds a [`MachineId`] from a decoded [`jura::MachineInfo`] and the
    /// dongle's BLE address.
    ///
    /// A plain constructor rather than `From<jura::MachineInfo>`: the address
    /// is not part of `MachineInfo`, so there is no lossless conversion from
    /// the info alone.
    pub fn new(info: jura::MachineInfo, addr: [u8; 6]) -> Self {
        Self {
            article: info.article_number,
            machine: info.machine_number,
            serial: info.serial_number,
            addr,
        }
    }
}

/// A freshly parsed counter set, before the sanity window has had a say.
///
/// Built by [`Candidate::from_counters`] outside the firmware's critical
/// section: the iterator is the caller's parser running over a 192-byte blob,
/// which has no business holding interrupts.
#[derive(Debug, Clone, Default)]
pub struct Candidate {
    /// The machine's own total counter (block 0), if the blob carried it.
    pub total: Option<u32>,
    /// Per-product counters, block 0 excluded, in the order the machine
    /// reported them.
    pub counters: Vec<(u8, u32), MAX_COUNTERS>,
    /// Counters that did not fit in [`MAX_COUNTERS`] and were dropped. The
    /// firmware warns about these; nothing downstream depends on the number.
    pub dropped: u32,
}

impl Candidate {
    /// Splits [`jura_protocol::stats::counters`]'s output into the machine
    /// total (block 0) and the per-product counters (blocks 1..).
    ///
    /// Any counter beyond [`MAX_COUNTERS`] is dropped rather than growing the
    /// snapshot; the count lands in [`Candidate::dropped`].
    pub fn from_counters<I>(counters: I) -> Self
    where
        I: Iterator<Item = (u8, u32)>,
    {
        let mut candidate = Self::default();
        for (code, count) in counters {
            if code == 0 {
                candidate.total = Some(count);
            } else if candidate.counters.push((code, count)).is_err() {
                candidate.dropped += 1;
            }
        }
        candidate
    }
}

/// Everything `/metrics` can report about the machine and the BLE link.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// The machine's own total counter (statistics block 0).
    pub total: Option<u32>,
    /// Per-product lifetime counters as `(product code, count)`, block 0
    /// excluded. Ordered by product code, as the machine reports them.
    pub counters: Vec<(u8, u32), MAX_COUNTERS>,
    /// Maintenance counters in [`jura::stats::MAINTENANCE_KINDS`] order;
    /// `None` until the first successful maintenance read.
    pub care: Option<[u16; CARE_KINDS]>,
    /// When [`Snapshot::care`] was read. Maintenance is a separate query from
    /// the lifetime counters, so this is not [`Snapshot::last_success`].
    pub care_at: Option<Uptime>,
    /// Service-interval percentages; `None` until the first successful read.
    pub wear: Option<jura::stats::Wear>,
    /// Machine alert bitfield (bit `i` = alert `i` of
    /// [`jura::status::alert_ef562`]); `None` until the first successful status
    /// read.
    pub alerts: Option<u64>,
    /// Machine identity, once an advertisement or About read provided it.
    pub machine: Option<MachineId>,
    /// When the counters were last refreshed; `None` until the first success.
    pub last_success: Option<Uptime>,
    /// Statistics refreshes that completed.
    pub rounds_ok: u32,
    /// Statistics refreshes that never happened or failed (no dongle, connect
    /// error, session died before its first refresh, ...).
    pub rounds_failed: u32,
    /// Whether the BLE session to the dongle is currently established.
    pub connected: bool,
    /// BLE sessions that ended since boot (link drop, GATT error, ...).
    pub disconnects: u32,
    /// Statistics reads discarded, indexed as
    /// `[Length, Timeout, Sanity]` (see [`Rejected`]).
    pub rejected: [u32; 3],
    /// Statistics refreshes started, indexed as
    /// `[Initial, Interval, Event]` (see [`Trigger`]).
    pub refreshes: [u32; 3],
    /// Consecutive [`Snapshot::publish`] calls turned away by the sanity
    /// window; reset on any accepted snapshot. See
    /// [`MAX_CONSECUTIVE_REJECTS`].
    sanity_rejects: u32,
}

impl Snapshot {
    /// An empty snapshot: nothing polled yet, no session, no rounds counted.
    ///
    /// `const` because the firmware holds one in a `static`.
    pub const fn new() -> Self {
        Self {
            total: None,
            counters: Vec::new(),
            care: None,
            care_at: None,
            wear: None,
            alerts: None,
            machine: None,
            last_success: None,
            rounds_ok: 0,
            rounds_failed: 0,
            connected: false,
            disconnects: 0,
            rejected: [0; 3],
            refreshes: [0; 3],
            sanity_rejects: 0,
        }
    }

    /// Replaces the stored counters with a freshly read set and marks the data
    /// as current, unless the new set fails the sanity window.
    ///
    /// A rejected candidate leaves every published value untouched and counts
    /// one `jura_stats_rejected_total{reason="sanity"}`; see [`anomaly`] and
    /// [`MAX_CONSECUTIVE_REJECTS`].
    ///
    /// `machine` only overwrites the stored identity when it is `Some`, so a
    /// round that could not read it keeps whatever an earlier round learned.
    ///
    /// This does not touch the round counters; call [`Snapshot::record_round`]
    /// for those.
    #[must_use = "a rejected snapshot must not be counted as a successful refresh"]
    pub fn publish(
        &mut self,
        candidate: Candidate,
        machine: Option<MachineId>,
        at: Uptime,
    ) -> Verdict {
        let anomaly = anomaly(self, candidate.total, &candidate.counters);

        // The escape hatch: once the window has turned down this many
        // snapshots in a row, believe the machine rather than the window.
        if anomaly.is_some() && self.sanity_rejects < MAX_CONSECUTIVE_REJECTS {
            self.sanity_rejects += 1;
            self.record_rejected(Rejected::Sanity);
            return Verdict {
                accepted: false,
                anomaly,
            };
        }

        self.sanity_rejects = 0;
        self.total = candidate.total;
        self.counters = candidate.counters;
        if machine.is_some() {
            self.machine = machine;
        }
        self.last_success = Some(at);
        Verdict {
            accepted: true,
            anomaly,
        }
    }

    /// Stores freshly read maintenance counters and when they were read.
    pub fn record_care(&mut self, values: [u16; CARE_KINDS], at: Uptime) {
        self.care = Some(values);
        self.care_at = Some(at);
    }

    /// Stores freshly read service-interval percentages, and returns the change
    /// if they moved. The first reading after boot counts as one.
    pub fn record_wear(&mut self, wear: jura::stats::Wear) -> Option<WearChange> {
        let previous = self.wear.replace(wear);
        (previous != Some(wear)).then_some(WearChange {
            previous,
            wear,
            total: self.total,
        })
    }

    /// Counts one statistics read thrown away before it reached the counters.
    pub fn record_rejected(&mut self, reason: Rejected) {
        let slot = reason as usize;
        self.rejected[slot] = self.rejected[slot].saturating_add(1);
    }

    /// Counts one statistics refresh as it starts, by what scheduled it.
    pub fn record_refresh(&mut self, trigger: Trigger) {
        let slot = trigger as usize;
        self.refreshes[slot] = self.refreshes[slot].saturating_add(1);
    }

    /// Counts one statistics refresh as succeeded or failed.
    pub fn record_round(&mut self, ok: bool) {
        if ok {
            self.rounds_ok = self.rounds_ok.saturating_add(1);
        } else {
            self.rounds_failed = self.rounds_failed.saturating_add(1);
        }
    }

    /// Records whether the BLE session to the dongle is currently established.
    ///
    /// Going from connected to disconnected also counts one ended session, so
    /// `jura_ble_disconnects_total` measures link stability on its own: a
    /// session that held for an hour and then dropped counts one disconnect
    /// and no failed refresh.
    pub fn set_connected(&mut self, connected: bool) {
        if self.connected && !connected {
            self.disconnects = self.disconnects.saturating_add(1);
        }
        self.connected = connected;
    }
}

impl Default for Snapshot {
    fn default() -> Self {
        Self::new()
    }
}

/// A movement of the machine's service-interval percentages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct WearChange {
    /// The reading before, `None` for the first one since boot.
    pub previous: Option<jura::stats::Wear>,
    /// The new reading.
    pub wear: jura::stats::Wear,
    /// The machine's total counter as last published, which can trail the
    /// percentages by one lifetime refresh.
    pub total: Option<u32>,
}

/// What [`Snapshot::publish`] did with a candidate, and why.
///
/// The anomaly comes back out because the firmware is where logging lives: the
/// wording of the warning differs between the two cases (kept the previous
/// snapshot / took this one anyway), and both need the offending counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "a rejected snapshot must not be counted as a successful refresh"]
pub struct Verdict {
    /// Whether the candidate replaced the published counters.
    pub accepted: bool,
    /// The movement the sanity window objected to, if it objected at all. Set
    /// on an accepted candidate too — that is the escape hatch firing.
    pub anomaly: Option<Anomaly>,
}

impl Verdict {
    /// What an accepted candidate means to a consumer downstream of the
    /// snapshot, or `None` if it was turned away.
    ///
    /// The two accepted cases are told apart by the anomaly rather than by a
    /// second flag, because they cannot be anything else: [`Snapshot::publish`]
    /// only ever takes an anomalous candidate through the
    /// [`MAX_CONSECUTIVE_REJECTS`] escape hatch, and that hatch *is* the
    /// machine-swap case. See [`Accepted`].
    pub const fn outcome(self) -> Option<Accepted> {
        match (self.accepted, self.anomaly.is_some()) {
            (false, _) => None,
            (true, false) => Some(Accepted::Normal),
            (true, true) => Some(Accepted::Discontinuity),
        }
    }
}

/// How a published snapshot relates to the one before it.
///
/// The seam between `publish` and the history task: aggregation needs to know
/// not just *that* the counters moved but whether the movement is a difference
/// at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Accepted {
    /// The counters are comparable with the previous ones: the difference is
    /// real brews.
    Normal,
    /// The counters discontinued — the machine was swapped, or reset. Totals
    /// before and after are not comparable, so a consumer re-baselines
    /// silently and emits no per-product events: differencing across the
    /// break would fabricate ~20 ticker entries with underflowed deltas.
    Discontinuity,
}

/// A counter movement no coffee machine can produce, i.e. evidence that the
/// blob behind a candidate snapshot was not what it claimed to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Anomaly {
    /// What is wrong, as a log fragment ("went backwards", ...).
    pub what: &'static str,
    /// Product code it was seen on (0 = the machine's total block).
    pub code: u8,
    /// The published value.
    pub prev: u32,
    /// The value the candidate carries (0 for a counter that disappeared).
    pub now: u32,
}

/// Checks a candidate snapshot against what is already published.
///
/// Defence in depth behind the shape check in
/// [`jura_protocol::stats`]: a blob of the right *shape* that still decodes to
/// the wrong thing (a future firmware revision reordering blocks, a partial
/// read that happens to land on a block boundary) shows up here, because
/// lifetime counters only ever climb, and slowly.
pub fn anomaly(snapshot: &Snapshot, total: Option<u32>, fresh: &[(u8, u32)]) -> Option<Anomaly> {
    // Nothing to compare against yet: the first reading is the baseline.
    snapshot.last_success?;

    let moved = |code: u8, prev: u32, now: u32| {
        if now < prev {
            Some(Anomaly {
                what: "went backwards",
                code,
                prev,
                now,
            })
        } else if now - prev > MAX_COUNTER_JUMP {
            Some(Anomaly {
                what: "jumped",
                code,
                prev,
                now,
            })
        } else {
            None
        }
    };

    if let (Some(prev), Some(now)) = (snapshot.total, total)
        && let Some(anomaly) = moved(0, prev, now)
    {
        return Some(anomaly);
    }

    for &(code, prev) in snapshot.counters.iter() {
        // A product the machine reported before cannot stop existing: an
        // unset slot stays unset once it has been written.
        let Some(&(_, now)) = fresh.iter().find(|&&(c, _)| c == code) else {
            return Some(Anomaly {
                what: "disappeared",
                code,
                prev,
                now: 0,
            });
        };
        if let Some(anomaly) = moved(code, prev, now) {
            return Some(anomaly);
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A candidate from `(code, count)` pairs, block 0 included, exactly as the
    /// blob parser hands them over.
    fn candidate(pairs: &[(u8, u32)]) -> Candidate {
        Candidate::from_counters(pairs.iter().copied())
    }

    #[test]
    fn wear_is_reported_only_when_it_moves() {
        let wear = |cleaning| jura::stats::Wear {
            cleaning: Some(cleaning),
            filter_change: None,
            descaling: Some(10),
        };
        let mut snapshot = Snapshot::new();
        assert_eq!(
            snapshot.record_wear(wear(10)),
            Some(WearChange {
                previous: None,
                wear: wear(10),
                total: None,
            })
        );
        assert_eq!(snapshot.record_wear(wear(10)), None);

        let published = snapshot.publish(candidate(&[(0, 7), (1, 7)]), None, Uptime::ZERO);
        assert!(published.accepted);
        assert_eq!(
            snapshot.record_wear(wear(20)),
            Some(WearChange {
                previous: Some(wear(10)),
                wear: wear(20),
                total: Some(7),
            })
        );
        assert_eq!(snapshot.wear, Some(wear(20)));
    }

    /// A snapshot with one accepted reading in it: total 1000, two products.
    fn published() -> Snapshot {
        let mut snapshot = Snapshot::new();
        let verdict = snapshot.publish(
            candidate(&[(0, 1000), (0x02, 400), (0x03, 600)]),
            None,
            Uptime::from_secs(10),
        );
        assert!(verdict.accepted);
        assert_eq!(verdict.anomaly, None);
        snapshot
    }

    #[test]
    fn splits_the_total_off_the_product_counters() {
        let c = candidate(&[(0, 7), (0x02, 3), (0x04, 4)]);
        assert_eq!(c.total, Some(7));
        assert_eq!(c.counters.as_slice(), &[(0x02, 3), (0x04, 4)]);
        assert_eq!(c.dropped, 0);

        // A blob without block 0 leaves the total alone rather than faking one.
        let c = candidate(&[(0x02, 3)]);
        assert_eq!(c.total, None);
    }

    #[test]
    fn drops_counters_beyond_capacity() {
        let mut pairs = [(0u8, 0u32); MAX_COUNTERS + 4];
        for (i, slot) in pairs.iter_mut().enumerate() {
            *slot = (i as u8 + 1, i as u32);
        }
        let c = candidate(&pairs);
        assert_eq!(c.counters.len(), MAX_COUNTERS);
        assert_eq!(c.dropped, 4);
        assert_eq!(c.total, None);
    }

    /// The first reading has nothing to be compared against, so the window has
    /// to take it — however absurd it looks.
    #[test]
    fn takes_the_first_reading_unconditionally() {
        let mut snapshot = Snapshot::new();
        let verdict = snapshot.publish(
            candidate(&[(0, u32::MAX), (0x02, 999_999)]),
            None,
            Uptime::from_secs(1),
        );
        assert!(verdict.accepted);
        assert_eq!(verdict.anomaly, None);
        assert_eq!(snapshot.total, Some(u32::MAX));
        assert_eq!(snapshot.rejected[Rejected::Sanity as usize], 0);
        assert_eq!(snapshot.last_success, Some(Uptime::from_secs(1)));
    }

    #[test]
    fn accepts_a_plausible_morning() {
        let mut snapshot = published();
        let verdict = snapshot.publish(
            candidate(&[(0, 1004), (0x02, 402), (0x03, 602)]),
            None,
            Uptime::from_secs(310),
        );
        assert!(verdict.accepted);
        assert_eq!(verdict.anomaly, None);
        assert_eq!(snapshot.total, Some(1004));
        assert_eq!(snapshot.counters.as_slice(), &[(0x02, 402), (0x03, 602)]);
        assert_eq!(snapshot.last_success, Some(Uptime::from_secs(310)));
        assert_eq!(snapshot.rejected, [0; 3]);
    }

    /// Identical counters are a legal reading (a quiet five minutes), not a
    /// stale-response anomaly — the window only ever looks at *movement*.
    #[test]
    fn accepts_an_unchanged_reading() {
        let mut snapshot = published();
        let verdict = snapshot.publish(
            candidate(&[(0, 1000), (0x02, 400), (0x03, 600)]),
            None,
            Uptime::from_secs(310),
        );
        assert!(verdict.accepted);
        assert_eq!(verdict.anomaly, None);
    }

    #[test]
    fn rejects_an_absurd_jump() {
        let mut snapshot = published();
        let verdict = snapshot.publish(
            candidate(&[(0, 1000), (0x02, 400 + MAX_COUNTER_JUMP + 1), (0x03, 600)]),
            None,
            Uptime::from_secs(310),
        );
        assert!(!verdict.accepted);
        assert_eq!(
            verdict.anomaly,
            Some(Anomaly {
                what: "jumped",
                code: 0x02,
                prev: 400,
                now: 400 + MAX_COUNTER_JUMP + 1,
            })
        );
        // Nothing published moved, including the freshness stamp.
        assert_eq!(snapshot.total, Some(1000));
        assert_eq!(snapshot.counters.as_slice(), &[(0x02, 400), (0x03, 600)]);
        assert_eq!(snapshot.last_success, Some(Uptime::from_secs(10)));
        assert_eq!(snapshot.rejected[Rejected::Sanity as usize], 1);
    }

    /// Exactly [`MAX_COUNTER_JUMP`] is still a busy morning; one more is a
    /// misparse. The boundary is `> MAX_COUNTER_JUMP`, on the *difference*.
    #[test]
    fn the_jump_boundary_is_inclusive() {
        let mut snapshot = published();
        let verdict = snapshot.publish(
            candidate(&[(0, 1000), (0x02, 400 + MAX_COUNTER_JUMP), (0x03, 600)]),
            None,
            Uptime::from_secs(310),
        );
        assert!(verdict.accepted);
        assert_eq!(verdict.anomaly, None);

        let mut snapshot = published();
        assert!(
            !snapshot
                .publish(
                    candidate(&[(0, 1000), (0x02, 401 + MAX_COUNTER_JUMP), (0x03, 600)]),
                    None,
                    Uptime::from_secs(310),
                )
                .accepted
        );
    }

    /// A single step backwards is refused however small: lifetime counters only
    /// climb, so `-1` is as impossible as `-1000`.
    #[test]
    fn rejects_a_counter_going_backwards() {
        let mut snapshot = published();
        let verdict = snapshot.publish(
            candidate(&[(0, 1000), (0x02, 399), (0x03, 600)]),
            None,
            Uptime::from_secs(310),
        );
        assert!(!verdict.accepted);
        assert_eq!(
            verdict.anomaly,
            Some(Anomaly {
                what: "went backwards",
                code: 0x02,
                prev: 400,
                now: 399,
            })
        );
    }

    /// The machine total is checked first and reported as code 0, so a blob
    /// that is wrong everywhere names the total rather than a product.
    #[test]
    fn checks_the_machine_total_first() {
        let mut snapshot = published();
        let verdict = snapshot.publish(
            candidate(&[(0, 999), (0x02, 399), (0x03, 599)]),
            None,
            Uptime::from_secs(310),
        );
        assert!(!verdict.accepted);
        assert_eq!(
            verdict.anomaly,
            Some(Anomaly {
                what: "went backwards",
                code: 0,
                prev: 1000,
                now: 999,
            })
        );
    }

    /// A candidate that carries no block 0 skips the total check entirely
    /// rather than treating the missing value as a drop to zero.
    #[test]
    fn a_missing_total_is_not_an_anomaly() {
        let mut snapshot = published();
        let verdict = snapshot.publish(
            candidate(&[(0x02, 401), (0x03, 601)]),
            None,
            Uptime::from_secs(310),
        );
        assert!(verdict.accepted);
        assert_eq!(verdict.anomaly, None);
        // ... and the published total follows the candidate, i.e. back to None.
        assert_eq!(snapshot.total, None);
    }

    #[test]
    fn rejects_a_product_that_disappeared() {
        let mut snapshot = published();
        let verdict = snapshot.publish(
            candidate(&[(0, 1000), (0x02, 400)]),
            None,
            Uptime::from_secs(310),
        );
        assert!(!verdict.accepted);
        assert_eq!(
            verdict.anomaly,
            Some(Anomaly {
                what: "disappeared",
                code: 0x03,
                prev: 600,
                now: 0,
            })
        );
    }

    /// A product the machine had never reported before is not suspicious: the
    /// window only checks the codes it already knows.
    #[test]
    fn accepts_a_new_product_code() {
        let mut snapshot = published();
        let verdict = snapshot.publish(
            candidate(&[(0, 1001), (0x02, 400), (0x03, 600), (0x04, 900)]),
            None,
            Uptime::from_secs(310),
        );
        assert!(verdict.accepted);
        assert_eq!(verdict.anomaly, None);
    }

    /// The machine-swap escape hatch: three rejects, then the fourth candidate
    /// is taken however wrong it looks — otherwise the metrics would stay on a
    /// machine that is no longer there.
    #[test]
    fn takes_the_fourth_reject_in_a_row() {
        let mut snapshot = published();
        let fresh = &[(0u8, 1u32), (0x02, 0), (0x03, 0)];

        for round in 1..=MAX_CONSECUTIVE_REJECTS {
            let verdict = snapshot.publish(candidate(fresh), None, Uptime::from_secs(310));
            assert!(!verdict.accepted, "round {round} should be rejected");
            assert!(verdict.anomaly.is_some());
            assert_eq!(snapshot.rejected[Rejected::Sanity as usize], round);
            assert_eq!(snapshot.total, Some(1000));
        }

        let verdict = snapshot.publish(candidate(fresh), None, Uptime::from_secs(610));
        assert!(verdict.accepted);
        // The anomaly still comes back: that is what the firmware logs as
        // "machine reset or swapped?".
        assert!(verdict.anomaly.is_some());
        assert_eq!(snapshot.total, Some(1));
        assert_eq!(snapshot.counters.as_slice(), &[(0x02, 0), (0x03, 0)]);
        assert_eq!(snapshot.last_success, Some(Uptime::from_secs(610)));
        // The forced acceptance is not counted as a rejection.
        assert_eq!(snapshot.rejected[Rejected::Sanity as usize], 3);
    }

    /// A consumer downstream of the snapshot gets three answers, not two, and
    /// the third one is the escape hatch firing. Nothing else in this crate may produce a
    /// [`Accepted::Discontinuity`], because nothing else is a machine swap.
    #[test]
    fn the_verdict_tells_a_swap_from_an_ordinary_publish() {
        let mut snapshot = published();
        let ordinary = snapshot.publish(
            candidate(&[(0, 1001), (0x02, 401), (0x03, 600)]),
            None,
            Uptime::from_secs(310),
        );
        assert_eq!(ordinary.outcome(), Some(Accepted::Normal));

        // A loaner's counters: turned away until the streak runs out ...
        let loaner = &[(0u8, 12u32), (0x02, 4), (0x03, 8)];
        for _ in 0..MAX_CONSECUTIVE_REJECTS {
            let verdict = snapshot.publish(candidate(loaner), None, Uptime::from_secs(320));
            assert_eq!(
                verdict.outcome(),
                None,
                "a rejected publish is not an event"
            );
        }
        // ... and then taken, as the one outcome that means "do not difference
        // across this".
        let verdict = snapshot.publish(candidate(loaner), None, Uptime::from_secs(330));
        assert_eq!(verdict.outcome(), Some(Accepted::Discontinuity));

        // The publish after it is ordinary again: the escape hatch is an edge,
        // not a state.
        let verdict = snapshot.publish(
            candidate(&[(0, 13), (0x02, 5), (0x03, 8)]),
            None,
            Uptime::from_secs(340),
        );
        assert_eq!(verdict.outcome(), Some(Accepted::Normal));
    }

    /// One good reading in between resets the streak, so the escape hatch needs
    /// three *consecutive* rejects — occasional stale blobs never trip it.
    #[test]
    fn an_accepted_reading_resets_the_reject_streak() {
        let mut snapshot = published();
        let bad = &[(0u8, 1u32), (0x02, 0), (0x03, 0)];
        let good = &[(0u8, 1001u32), (0x02, 401), (0x03, 600)];

        for _ in 0..2 {
            assert!(
                !snapshot
                    .publish(candidate(bad), None, Uptime::from_secs(310))
                    .accepted
            );
        }
        assert!(
            snapshot
                .publish(candidate(good), None, Uptime::from_secs(320))
                .accepted
        );

        // Streak restarted: three more rejects are needed before a forced take.
        for _ in 0..MAX_CONSECUTIVE_REJECTS {
            assert!(
                !snapshot
                    .publish(candidate(bad), None, Uptime::from_secs(330))
                    .accepted
            );
        }
        assert!(
            snapshot
                .publish(candidate(bad), None, Uptime::from_secs(340))
                .accepted
        );
        assert_eq!(snapshot.rejected[Rejected::Sanity as usize], 5);
    }

    /// The window looks at counters, never at the clock: an `at` that goes
    /// backwards (a caller passing a stale instant, or a monotonic timer read
    /// on the wrong side of a rollover) is stored as given. The staleness
    /// gauge going negative-ish is a firmware bug to see, not something to
    /// paper over here.
    #[test]
    fn time_going_backwards_does_not_affect_the_verdict() {
        let mut snapshot = published();
        let verdict = snapshot.publish(
            candidate(&[(0, 1001), (0x02, 401), (0x03, 600)]),
            None,
            Uptime::ZERO,
        );
        assert!(verdict.accepted);
        assert_eq!(snapshot.last_success, Some(Uptime::ZERO));
    }

    #[test]
    fn machine_identity_is_sticky() {
        let id = MachineId {
            article: 15154,
            machine: 1,
            serial: 4242,
            addr: [1, 2, 3, 4, 5, 6],
        };
        let mut snapshot = Snapshot::new();
        assert!(
            snapshot
                .publish(candidate(&[(0, 1)]), Some(id), Uptime::ZERO)
                .accepted
        );
        assert_eq!(snapshot.machine, Some(id));

        // A round that could not read the identity keeps the stored one.
        assert!(
            snapshot
                .publish(candidate(&[(0, 2)]), None, Uptime::from_secs(1))
                .accepted
        );
        assert_eq!(snapshot.machine, Some(id));

        // A rejected candidate cannot smuggle an identity in either.
        let other = MachineId { serial: 1, ..id };
        assert!(
            !snapshot
                .publish(candidate(&[(0, 1)]), Some(other), Uptime::from_secs(2))
                .accepted
        );
        assert_eq!(snapshot.machine, Some(id));
    }

    #[test]
    fn counters_are_slotted_by_discriminant() {
        let mut snapshot = Snapshot::new();
        snapshot.record_rejected(Rejected::Timeout);
        snapshot.record_rejected(Rejected::Timeout);
        snapshot.record_rejected(Rejected::Length);
        assert_eq!(snapshot.rejected, [1, 2, 0]);

        snapshot.record_refresh(Trigger::Event);
        snapshot.record_refresh(Trigger::Initial);
        assert_eq!(snapshot.refreshes, [1, 0, 1]);

        // The label order must match the array order, or every series is
        // reported under the wrong reason.
        assert_eq!(
            Rejected::ALL.map(Rejected::as_str),
            ["length", "timeout", "sanity"]
        );
        assert_eq!(
            Trigger::ALL.map(Trigger::as_str),
            ["initial", "interval", "event"]
        );
    }

    #[test]
    fn rounds_and_disconnects_count() {
        let mut snapshot = Snapshot::new();
        snapshot.record_round(true);
        snapshot.record_round(false);
        snapshot.record_round(true);
        assert_eq!((snapshot.rounds_ok, snapshot.rounds_failed), (2, 1));

        // Only a connected -> disconnected edge counts, so a failed connect
        // attempt is not a dropped session.
        snapshot.set_connected(false);
        assert_eq!(snapshot.disconnects, 0);
        snapshot.set_connected(true);
        snapshot.set_connected(true);
        assert_eq!(snapshot.disconnects, 0);
        snapshot.set_connected(false);
        assert_eq!(snapshot.disconnects, 1);
        assert!(!snapshot.connected);
    }

    /// Saturation rather than a panic (or a wrap to zero): these counters are
    /// scraped, and a device that has been up for years must not reboot on an
    /// overflow.
    #[test]
    fn counters_saturate() {
        let mut snapshot = Snapshot::new();
        snapshot.rejected = [u32::MAX; 3];
        snapshot.refreshes = [u32::MAX; 3];
        snapshot.rounds_ok = u32::MAX;
        snapshot.rounds_failed = u32::MAX;
        snapshot.disconnects = u32::MAX;
        snapshot.connected = true;

        snapshot.record_rejected(Rejected::Sanity);
        snapshot.record_refresh(Trigger::Event);
        snapshot.record_round(true);
        snapshot.record_round(false);
        snapshot.set_connected(false);

        assert_eq!(snapshot.rejected, [u32::MAX; 3]);
        assert_eq!(snapshot.refreshes, [u32::MAX; 3]);
        assert_eq!(snapshot.rounds_ok, u32::MAX);
        assert_eq!(snapshot.rounds_failed, u32::MAX);
        assert_eq!(snapshot.disconnects, u32::MAX);
    }
}
