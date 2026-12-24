//! Prometheus text rendering of a [`Snapshot`].
//!
//! # Exposed metrics
//!
//! ```text
//! jura_brews_total{code="0x02",product="espresso"}    counter
//! jura_machine_total_counter                          counter, machine block 0
//! jura_care_total{kind="descaling"}                   counter, maintenance ops
//! jura_care_wear_percent{kind="descaling"}            gauge, service interval used up
//! jura_alert{alert="fill_water"}                      gauge, 1 = alert active
//! jura_state{state="coffee_ready"}                    gauge, 1 = state active
//! jura_ble_last_success_age_seconds                  gauge, data freshness
//! jura_ble_rounds_total{result="ok"|"failed"}         counter, stats refreshes
//! jura_stats_refreshes_total{trigger="event"}         counter, refreshes started
//! jura_stats_rejected_total{reason="length"}          counter, discarded reads
//! jura_ble_connected                                  gauge, 1 = session up
//! jura_ble_disconnects_total                          counter, sessions ended
//! jura_machine_info{article=..,machine=..,serial=..,address=..}  gauge, always 1
//! jura_reset_info{reason=..}                          gauge, always 1
//! jura_boot_count                                     counter, survives sw/watchdog resets
//! jura_ota_state                                      gauge, otadata's verdict on the selected slot
//! jura_ota_slot                                       gauge, 0 = ota_0, 1 = ota_1
//! jura_heap_bytes{state="used"|"total"}               gauge, allocator usage
//! jura_flash_capacity_bytes                           gauge, flash size per the bootloader header
//! jura_history_health                                 gauge, 0 disabled / 1 ok / 2 faulted
//! jura_stats_pushes_total{ring="hourly"}              counter, records written to flash
//! jura_stats_push_errors_total{reason="storage"}      counter, records that never landed
//! jura_stats_items_replayed                           counter, records read back at boot
//! jura_stats_items_corrupt                            counter, items replay could not decode
//! jura_stats_replay_seconds                           gauge, what the boot replay cost
//! jura_time_synced                                    gauge, 1 = the wall clock has been set
//! jura_clock_last_sync_age_seconds                    gauge, only once ever synced
//! jura_ipv6_router_advertisements_total{lifetime="zero"|"nonzero"}  counter, RAs on the station
//! jura_ipv6_global_address                            gauge, 1 = a SLAAC global address
//! jura_ipv6_default_route                             gauge, 1 = an IPv6 default route
//! jura_wifi_info{ssid=..,bssid=..,channel=..,mac=..,ipv6_link_local=..}  gauge, always 1, only while associated
//! jura_wifi_rssi_dbm                                  gauge, signal strength, only while associated
//! jura_ipv4_info{address=..,prefix=..,gateway=..,dns=..}  gauge, always 1, only with a DHCP lease
//! jura_ipv6_info{address=..,prefix=..,gateway=..,dns=..}  gauge, always 1, only with a global address
//! jura_brews_today                                    gauge, current local day
//! jura_brews_this_week                                gauge, current ISO week
//! jura_brew_volume_ml_today                           gauge, measured millilitres today
//! jura_brew_streak_days{kind="current"|"longest"}     gauge, consecutive local days
//! jura_history_gap_hours_today                        gauge, hours today that overlap an outage
//! jura_history_epoch_uncertain                        gauge, 1 = recent counts are not trustworthy
//! jura_brew_events_total{source="live"|"synthetic"}    counter, brews by provenance
//! jura_brew_volume_ml_total                           counter, millilitres of measured brews
//! jura_brew_live_excess_total                         counter, live/counter disagreements
//! jura_cups_since_care{kind="descaling"}              gauge, cups since that counter last moved
//! jura_brewing                                        gauge, 1 = a brew is actively dispensing
//! jura_last_brew_duration_seconds                     gauge, only once a brew has completed
//! jura_brew_aborted_total                             counter, brews that never completed
//! jura_care_programme{kind=..,step=..}                gauge, only while one is running
//! ```
//!
//! # The derived history series
//!
//! The ten series from `jura_brews_today` to `jura_cups_since_care` come from
//! [`crate::history::Summary`], not from the machine: they are the device's own
//! windowing of the same counters Prometheus windows server-side, which makes
//! them a cross-check of the date math against a system that has no bugs of
//! ours in it. They follow the same honesty rules as everything else: a window
//! the device cannot vouch for is absent, never zero, and
//! `jura_history_gap_hours_today` is what says the counts next to it are lower
//! bounds. The year heatmap does not go here — 8784 cells against a
//! [`BODY_LEN`] body buffer, whose failure mode is silent truncation.
//!
//! The boot/allocator/storage/clock block is device diagnostics rather than
//! anything about the coffee machine, so unlike the machine-derived series
//! above they are present from the very first scrape — all but
//! `jura_clock_last_sync_age_seconds`, which has no honest value to report
//! before the clock has ever been set and is therefore absent until it has.
//! They do not come from the snapshot either — the firmware reads them off the
//! chip and passes them in as [`Diagnostics`], which is what makes the whole
//! exposition a pure function of its arguments.
//!
//! Machine identity lives only on `jura_machine_info` (the info-metric
//! pattern): slicing any series above by machine is a PromQL join, e.g.
//! `jura_brews_total * on(instance) group_left(machine, serial)
//! jura_machine_info`. The cost is that a physical machine swap (loaner
//! during repair) shows up as a counter reset on the existing series rather
//! than starting a new one — accepted for label hygiene, since the ESP only
//! ever talks to one machine at a time anyway.
//!
//! Everything that depends on having actually talked to the machine
//! (`jura_brews_total`, `jura_machine_total_counter`,
//! `jura_ble_last_success_age_seconds`, `jura_machine_info`) is omitted
//! entirely until the first successful refresh: an absent series is honest,
//! whereas a zero would look like a machine that has never brewed anything.
//! The link-state series (`jura_ble_connected`, `jura_ble_disconnects_total`,
//! `jura_ble_rounds_total`) describe the bridge rather than the machine, so
//! they are always present — a 0 there is a real observation.
//!
//! `jura_brewing` follows the same always-present rule, for the same reason
//! as `jura_time_synced`: idle is what "nothing observed yet" and "the
//! machine really is idle" both look like, so 0 is honest either way. It is
//! part of [`Diagnostics`] rather than the snapshot, since it comes from the
//! machine's progress characteristic rather than a stats refresh.
//! `jura_last_brew_duration_seconds` next to it follows
//! `jura_clock_last_sync_age_seconds`'s convention instead: there is no
//! honest duration to report before a brew has ever completed, so it is
//! absent until one has.
//!
//! # Stability
//!
//! The bytes below are a public interface: dashboards and alerting rules are
//! written against them. Changing a metric name, a label name or a label value
//! breaks queries silently, which is why the golden test in this module asserts
//! the whole body rather than a checksum of it.

use core::fmt::Write as _;
use core::net::{Ipv4Addr, Ipv6Addr};

use heapless::String;
use jura_protocol as jura;

use crate::care::{Kind, Step};
use crate::clock::Uptime;
use crate::history::Summary;
use crate::record::Ring;
use crate::snapshot::{Rejected, Snapshot, Trigger};

/// Bytes the firmware gives [`render`] to write a whole exposition into.
///
/// Defined here rather than in `firmware::http`, which owns the buffer, because
/// this crate is the one that can *test* the fit — `the_body_fits_the_firmware_buffer`
/// renders a full machine against it — and a budget asserted against a mirrored
/// copy only proves the mirror. The firmware's static reads this constant.
///
/// 16.5 KiB: the test's worst case (24 products, a care programme running, the
/// network info series with their longest label values, and the pusher's
/// `jura_push_*` series at their widest) renders 15,787 bytes, and the test
/// insists on 1 KiB to spare. A realistic three-product machine
/// renders ~12.4 KiB. The most the stats blob can describe, 63 products with
/// every alert bit set, renders 16,863 bytes before the pusher's 1,684 and so
/// does not fit. Running out produces a silently
/// incomplete exposition rather than an error, hence the margin.
pub const BODY_LEN: usize = 16_896;

/// Capacity of the sanitized product label buffer.
///
/// Named for what it bounds rather than `MAX_LABEL`, because [`crate::label`]
/// exports a constant of that name for a different budget entirely — 24 bytes
/// of badge text on a screen, against 40 bytes of Prometheus label value here.
/// Two different numbers under one name is a rename waiting to be a bug.
pub const MAX_PRODUCT_LABEL: usize = 40;

/// Label value used for product codes this firmware has no name for. Part of
/// the exposition's contract: it keeps `jura_brews_total`'s label set stable
/// when a name is added later.
pub const UNKNOWN_PRODUCT: &str = "unknown";

/// Why a record never reached its ring, as the `reason` label of
/// `jura_stats_push_errors_total`.
///
/// The firmware maps `sequential_storage`'s error enum (and its own encoder's)
/// onto these; this crate owns the label vocabulary because the exposition
/// format is its contract, and it does no flash I/O to produce it.
///
/// There is no repair counter because sequential-storage 8.0.2 does not make
/// one possible: its `run_with_auto_repair!` catches the internal `Corrupted`
/// error, re-erases the half-erased page and retries, so a *successful* repair
/// is indistinguishable from a plain success at the API boundary. What is
/// observable is the failure past that point —
/// [`PushFailure::Corrupted`] means the library repaired and still could not
/// proceed, which is the strictly worse event and the one worth alerting on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum PushFailure {
    /// The record could not be encoded at all (a bug in the caller, not in the
    /// flash): too many entries, a reserved product code, a buffer too small.
    Encode,
    /// The flash itself refused the operation — an `OutOfBounds` range check or
    /// a failed ROM call. This is the one that trips
    /// `jura_history_health` to 2 once it repeats.
    Storage,
    /// The ring had no room even after making room. Not expected: the rings are
    /// pushed with overwrite-oldest semantics.
    Full,
    /// Corruption that survived the library's own repair pass (see the type
    /// docs).
    Corrupted,
    /// The record does not fit one flash page and never will. A layout bug.
    TooBig,
    /// Anything else the storage layer can name but this endpoint does not
    /// break out.
    Other,
}

impl PushFailure {
    /// Every reason, in the order [`PushFailure::index`] numbers them — which
    /// is the index into [`Diagnostics::push_errors`]. Append only.
    pub const ALL: [Self; 6] = [
        Self::Encode,
        Self::Storage,
        Self::Full,
        Self::Corrupted,
        Self::TooBig,
        Self::Other,
    ];

    /// Prometheus `reason` label value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Encode => "encode",
            Self::Storage => "storage",
            Self::Full => "full",
            Self::Corrupted => "corrupted",
            Self::TooBig => "too_big",
            Self::Other => "other",
        }
    }

    /// Position in [`PushFailure::ALL`].
    pub const fn index(self) -> usize {
        match self {
            Self::Encode => 0,
            Self::Storage => 1,
            Self::Full => 2,
            Self::Corrupted => 3,
            Self::TooBig => 4,
            Self::Other => 5,
        }
    }
}

/// What the boot replay of the history rings cost and found.
///
/// Its own type because the three series stand or fall together: a build with
/// no usable rings never replays anything, and rendering a zero there would
/// claim an empty history rather than an absent one ("absent is not zero",
/// applied to the device's own diagnostics).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Replay {
    /// `jura_stats_items_replayed`: items that decoded into a record and were
    /// folded back into the aggregates.
    pub items: u32,
    /// `jura_stats_items_corrupt`: items whose bytes were not a record this
    /// decoder could read. Counted and skipped — a half-erased page can hand
    /// back anything that passes an older cycle's CRC.
    pub corrupt: u32,
    /// `jura_stats_replay_seconds`, in milliseconds: how long the whole replay
    /// took, from the first ring to the last. Milliseconds because the budget
    /// it is measured against is seconds — a whole-second gauge would read 0
    /// for everything that is fine and 1 for everything that is not.
    pub millis: u32,
}

/// The station interface's IPv6 state, for the `jura_ipv6_*` series.
///
/// All four are always rendered: zero advertisements and no address are real
/// observations on a network without IPv6 routers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Ipv6 {
    /// `jura_ipv6_router_advertisements_total{lifetime="zero"}`: router
    /// advertisements with router lifetime 0 received since boot (see
    /// [`crate::ra`]).
    pub ra_lifetime_zero: u32,
    /// `jura_ipv6_router_advertisements_total{lifetime="nonzero"}`.
    pub ra_lifetime_nonzero: u32,
    /// `jura_ipv6_global_address`: whether the stack has a global (SLAAC)
    /// IPv6 address.
    pub global_address: bool,
    /// `jura_ipv6_default_route`: whether the stack has an IPv6 default route.
    /// Without one, hosts on other subnets cannot reach the board over IPv6
    /// even when it has a global address.
    pub default_route: bool,
}

/// DNS servers an [`IpInfo`] carries: embassy-net keeps at most three per
/// family.
pub const MAX_DNS: usize = 3;

/// One address family's negotiated configuration, for `jura_ipv4_info` and
/// `jura_ipv6_info`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpInfo<A> {
    /// `address`: the station's own address.
    pub address: A,
    /// `prefix`: the on-link prefix length.
    pub prefix_len: u8,
    /// `gateway`: the default router, rendered as an empty label value when
    /// there is none.
    pub gateway: Option<A>,
    /// `dns`: the resolvers, comma-separated in the order given; `None`
    /// entries are skipped.
    pub dns: [Option<A>; MAX_DNS],
}

/// The DHCPv4 lease's configuration.
pub type Ipv4Info = IpInfo<Ipv4Addr>;
/// The SLAAC configuration: the global address and the advertised router.
pub type Ipv6Info = IpInfo<Ipv6Addr>;

/// Longest SSID 802.11 allows, in bytes.
pub const MAX_SSID: usize = 32;

/// The Wi-Fi association, for `jura_wifi_info`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WifiInfo {
    ssid: [u8; MAX_SSID],
    ssid_len: u8,
    /// `bssid`: the access point's MAC.
    pub bssid: [u8; 6],
    /// `channel`: the primary channel of the association.
    pub channel: u8,
    /// `mac`: the station's own MAC.
    pub mac: [u8; 6],
    /// `ipv6_link_local`: the station's link-local address, rendered as an
    /// empty label value when there is none.
    pub link_local: Option<Ipv6Addr>,
}

impl WifiInfo {
    /// An association record. `ssid` is raw bytes, not necessarily UTF-8, and
    /// is cut at [`MAX_SSID`].
    pub fn new(
        ssid: &[u8],
        bssid: [u8; 6],
        channel: u8,
        mac: [u8; 6],
        link_local: Option<Ipv6Addr>,
    ) -> Self {
        let len = ssid.len().min(MAX_SSID);
        let mut bytes = [0; MAX_SSID];
        bytes[..len].copy_from_slice(&ssid[..len]);
        Self {
            ssid: bytes,
            ssid_len: len as u8,
            bssid,
            channel,
            mac,
            link_local,
        }
    }

    /// The SSID's bytes.
    pub fn ssid(&self) -> &[u8] {
        &self.ssid[..usize::from(self.ssid_len)]
    }
}

/// The station interface's negotiated configuration: the `jura_*_info`
/// series. Each part is `None`, and its series absent, while there is nothing
/// to report: no association, no lease, no global IPv6 address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NetInfo {
    /// `jura_wifi_info`.
    pub wifi: Option<WifiInfo>,
    /// `jura_ipv4_info`.
    pub ipv4: Option<Ipv4Info>,
    /// `jura_ipv6_info`.
    pub ipv6: Option<Ipv6Info>,
}

/// A label value escaped for the exposition format: `\`, `"` and newline
/// become `\\`, `\"` and `\n`, and bytes that are not UTF-8 become U+FFFD.
struct LabelValue<'a>(&'a [u8]);

impl core::fmt::Display for LabelValue<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        for chunk in self.0.utf8_chunks() {
            let mut rest = chunk.valid();
            while let Some(at) = rest.find(['\\', '"', '\n']) {
                f.write_str(&rest[..at])?;
                f.write_str(match rest.as_bytes()[at] {
                    b'\\' => "\\\\",
                    b'"' => "\\\"",
                    _ => "\\n",
                })?;
                rest = &rest[at + 1..];
            }
            f.write_str(rest)?;
            if !chunk.invalid().is_empty() {
                f.write_str("\u{fffd}")?;
            }
        }
        Ok(())
    }
}

/// A MAC address in the colon-separated lower-case form.
struct Mac([u8; 6]);

impl core::fmt::Display for Mac {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        for (i, byte) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(":")?;
            }
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// An optional address, empty when `None`.
struct OrEmpty<'a, A>(&'a Option<A>);

impl<A: core::fmt::Display> core::fmt::Display for OrEmpty<'_, A> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.0 {
            Some(address) => address.fmt(f),
            None => Ok(()),
        }
    }
}

/// A resolver list, comma-separated.
struct DnsList<'a, A>(&'a [Option<A>; MAX_DNS]);

impl<A: core::fmt::Display> core::fmt::Display for DnsList<'_, A> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        for (i, address) in self.0.iter().flatten().enumerate() {
            if i > 0 {
                f.write_str(",")?;
            }
            address.fmt(f)?;
        }
        Ok(())
    }
}

/// Writes one `jura_ipv4_info` or `jura_ipv6_info` sample line.
fn write_ip_info<A: core::fmt::Display>(
    out: &mut BufWriter<'_>,
    name: &str,
    info: &IpInfo<A>,
) -> core::fmt::Result {
    writeln!(
        out,
        "{name}{{address=\"{}\",prefix=\"{}\",gateway=\"{}\",dns=\"{}\"}} 1",
        info.address,
        info.prefix_len,
        OrEmpty(&info.gateway),
        DnsList(&info.dns)
    )
}

/// Everything on `/metrics` that does not come from the [`Snapshot`].
///
/// The reset reason, the persistent boot count, the allocator's stats, the
/// flash/history diagnostics and the current time. Passing them in is what
/// makes [`render_into`] a pure function of its arguments, and therefore
/// golden-testable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Diagnostics {
    /// `jura_reset_info{reason=..}`: why the board most recently came up, as a
    /// `snake_case` label value.
    ///
    /// A plain string because the reason type (`esp_hal`'s `SocResetReason`) is
    /// chip-specific and lives in the firmware, together with the mapping.
    pub reset_reason: &'static str,
    /// `jura_boot_count`: times this board has come up since the last full
    /// power cycle.
    pub boot_count: u32,
    /// `jura_ota_state`: what otadata says about the slot it *selects*, as the
    /// firmware's `ota::State` discriminant.
    ///
    /// 0–4 are ESP-IDF's own `esp_ota_img_states_t` numbering (`new`,
    /// `pending_verify`, `valid`, `invalid`, `aborted`); 5–7 are this
    /// firmware's names for "otadata does not say": `undefined` (a slot is
    /// selected but carries no state), `no_selection` (nothing is selected —
    /// the normal state after a USB flash) and `unreadable`.
    ///
    /// The selected slot is usually the running one, and then this reads as
    /// "what the device thinks of itself". It is *not* the running one exactly
    /// when the selected image was rejected, which is the interesting case:
    /// state 3 next to a [`Diagnostics::ota_slot`] of 0 means "ota_1 was turned
    /// down, ota_0 is carrying the board". So the value worth alerting on is a
    /// 3 that stays 3 — a trial boot marks itself invalid and only its
    /// self-test clears it, so a board sitting there either could not prove
    /// itself or was reverted on purpose.
    pub ota_state: u8,
    /// `jura_ota_slot`: which app slot this image is running from, 0 or 1, or
    /// `None` when the device could not tell (no OTA partitions, or a mapped
    /// address matching no app partition).
    ///
    /// `None` renders as an absent series rather than a sentinel value: "no
    /// slot" is not slot 0.
    pub ota_slot: Option<u8>,
    /// `jura_heap_bytes{state="used"}`.
    pub heap_used: usize,
    /// `jura_heap_bytes{state="total"}`.
    pub heap_total: usize,
    /// `jura_flash_capacity_bytes`: the SPI flash size as recorded in the
    /// flashed bootloader header.
    pub flash_capacity_bytes: usize,
    /// `jura_history_health`: the on-flash history's usability, as the
    /// discriminant of the firmware's `storage::Health` (0 disabled, 1 ok,
    /// 2 faulted).
    pub history_health: u8,
    /// `jura_stats_pushes_total{ring=..}`: records written to each ring since
    /// boot, indexed by [`Ring::index`].
    ///
    /// Always rendered, even on a build without the history feature, where it
    /// is a flat row of zeroes — which is a real observation ("this firmware
    /// stores nothing"), not a missing one.
    pub ring_pushes: [u32; Ring::ALL.len()],
    /// `jura_stats_push_errors_total{reason=..}`: records that never reached a
    /// ring, indexed by [`PushFailure::index`].
    pub push_errors: [u32; PushFailure::ALL.len()],
    /// The boot replay's outcome, or `None` when no replay ran — this build has
    /// no `history` feature, or [`Diagnostics::history_health`] never left 0.
    /// See [`Replay`] for why the three series are absent together.
    pub replay: Option<Replay>,
    /// `jura_time_synced`: whether the firmware has a wall clock at all, i.e.
    /// whether SNTP has landed (or a still-valid RTC anchor survived a soft
    /// reset). Everything hour- and day-keyed waits on this, so a board stuck at
    /// 0 explains a blank heatmap on its own.
    pub time_synced: bool,
    /// `jura_clock_last_sync_age_seconds`: seconds since the wall clock was
    /// last set *from the network*, or `None` when it never has been.
    ///
    /// `None` renders as an absent series rather than a zero, for the usual
    /// reason: a zero here would read as "just synced". This is not simply
    /// the age of the current anchor — an anchor restored from RTC
    /// memory after a soft reset keeps the age of the SNTP answer it descends
    /// from, which is the number worth alerting on.
    pub clock_last_sync_age_seconds: Option<u64>,
    /// The `jura_ipv6_*` series.
    pub ipv6: Ipv6,
    /// `jura_wifi_info`, `jura_ipv4_info` and `jura_ipv6_info`.
    pub net: NetInfo,
    /// `jura_wifi_rssi_dbm`: the station link's signal strength in dBm, or
    /// `None`, and the series absent, while the link is down.
    pub wifi_rssi_dbm: Option<i32>,
    /// Now, for `jura_ble_last_success_age_seconds`. Uptime rather than
    /// wall-clock time: the age is a difference of two monotonic readings, and
    /// stays right across an SNTP step.
    pub now: Uptime,
    /// `jura_brewing`: whether a brew is actively dispensing right now, per
    /// the machine's progress characteristic (the same signal the brewing
    /// screen renders from). Always present — 0 is a real observation, not a
    /// missing one.
    pub brewing: bool,
    /// `jura_last_brew_duration_seconds`: how long the most recently
    /// completed brew took, in whole seconds, or `None` if no brew has
    /// completed since boot.
    ///
    /// `None` renders as an absent series rather than a zero, the same
    /// convention as [`Diagnostics::clock_last_sync_age_seconds`]: a 0 here
    /// would read as "just finished a 0-second brew".
    pub last_brew_seconds: Option<u32>,
    /// `jura_brew_aborted_total`: brews watched starting that then ended
    /// without ever completing — cancelled by hand, or dropped by the machine.
    ///
    /// Always rendered, `jura_brewing`'s convention rather than the one above
    /// it: zero aborts is a real observation, and it is the number that tells a
    /// flat `jura_brews_total` that was nobody making coffee from one that was
    /// somebody cancelling three.
    ///
    /// It does not count a brew in flight when the BLE link dropped. That one
    /// may well have finished perfectly while nobody was watching, and the
    /// machine's own counters will say so a refresh later
    /// (`jura_brew_events_total{source="synthetic"}`), so counting it here
    /// would invent a failure out of a reconnect.
    pub brew_aborts: u32,
    /// `jura_care_programme`: the care programme the machine is running right
    /// now and which step it is in, or `None` when it is running none.
    ///
    /// Labelled and therefore *absent* rather than zero while nothing runs,
    /// which is `jura_state`'s convention rather than `jura_brewing`'s: the
    /// labels only exist for a programme that exists, and a `kind="unknown"`
    /// row on an idle machine would be a reading of nothing.
    pub care: Option<(Kind, Step)>,
}

/// Formats `snapshot` into `out`. Write errors are the buffer running out of
/// room, which [`BufWriter`] already latches, so they are ignored here.
///
/// `history` is the brew-history summary, or `None` on a build without the
/// `history` feature (or before the history task has published its first one).
/// A separate parameter rather than a [`Diagnostics`] field because it is not a
/// diagnostic: it is data about the coffee, and it comes from a different
/// static behind a different lock.
pub fn render_into(
    out: &mut BufWriter<'_>,
    snapshot: &Snapshot,
    history: Option<&Summary>,
    diagnostics: &Diagnostics,
) {
    // Boot/allocator diagnostics: unlike everything below, these do not
    // depend on ever having talked to the coffee machine, so they render
    // unconditionally from the very first scrape.
    let reason_label = diagnostics.reset_reason;
    let _ = out.write_str(
        "# HELP jura_reset_info The reason the board most recently came up; always 1.\n\
         # TYPE jura_reset_info gauge\n",
    );
    let _ = writeln!(out, "jura_reset_info{{reason=\"{reason_label}\"}} 1");

    let _ = out.write_str(
        "# HELP jura_boot_count Times this board has come up since it was last fully \
         power-cycled (persists across software/watchdog resets).\n\
         # TYPE jura_boot_count counter\n",
    );
    let _ = writeln!(out, "jura_boot_count {}", diagnostics.boot_count);

    // Which firmware is running and whether the device believes in it. Always
    // present (the state has a value for "there is no OTA here"), because a
    // board that has just rolled back is precisely the one whose `/metrics`
    // needs to say so without being asked.
    let _ = out.write_str(
        "# HELP jura_ota_state OTA image state of the slot otadata selects (jura_ota_slot is the \
         one actually running): 0 = new, 1 = pending_verify, 2 = valid, 3 = invalid (a trial boot \
         in progress, one that never confirmed, or a deliberate revert), 4 = aborted, 5 = \
         undefined, 6 = no_selection (nothing selected, e.g. after a USB flash), 7 = \
         unreadable.\n\
         # TYPE jura_ota_state gauge\n",
    );
    let _ = writeln!(out, "jura_ota_state {}", diagnostics.ota_state);

    if let Some(slot) = diagnostics.ota_slot {
        let _ = out.write_str(
            "# HELP jura_ota_slot Which OTA app partition this image is running from: 0 = ota_0, \
             1 = ota_1.\n\
             # TYPE jura_ota_slot gauge\n",
        );
        let _ = writeln!(out, "jura_ota_slot {slot}");
    }

    let _ = out.write_str(
        "# HELP jura_heap_bytes Heap usage across all allocator regions.\n\
         # TYPE jura_heap_bytes gauge\n",
    );
    let _ = writeln!(
        out,
        "jura_heap_bytes{{state=\"used\"}} {}",
        diagnostics.heap_used
    );
    let _ = writeln!(
        out,
        "jura_heap_bytes{{state=\"total\"}} {}",
        diagnostics.heap_total
    );

    // Storage diagnostics, same reasoning: they describe the device, not the
    // machine, so they render from the first scrape on.
    //
    // The capacity gauge exists because `esp_storage` takes the flash size
    // from the *flashed bootloader header* rather than the chip, and
    // bounds-checks every flash access against it: a 4 MB value on this 8 MB
    // module silently puts the whole `stats` partition out of bounds. Alert on
    // it being anything other than 8388608 (see `firmware::storage::init`).
    let _ = out.write_str(
        "# HELP jura_flash_capacity_bytes SPI flash size as recorded in the flashed bootloader \
         header; every flash access is bounds-checked against it.\n\
         # TYPE jura_flash_capacity_bytes gauge\n",
    );
    let _ = writeln!(
        out,
        "jura_flash_capacity_bytes {}",
        diagnostics.flash_capacity_bytes
    );

    let _ = out.write_str(
        "# HELP jura_history_health Whether the on-flash brew history is usable: 0 = disabled (no \
         usable stats partition), 1 = ok, 2 = faulted (consecutive flash errors).\n\
         # TYPE jura_history_health gauge\n",
    );
    let _ = writeln!(out, "jura_history_health {}", diagnostics.history_health);

    // The write side of the rings. Always present, like the round counters
    // below: a flat zero row is the useful observation that nothing is being
    // stored, and it is the difference between "the history task is idle" and
    // "the history task has been failing all day".
    let _ = out.write_str(
        "# HELP jura_stats_pushes_total Records written to the on-flash history rings since boot, \
         by ring.\n\
         # TYPE jura_stats_pushes_total counter\n",
    );
    for (ring, count) in Ring::ALL.iter().zip(diagnostics.ring_pushes) {
        let _ = writeln!(
            out,
            "jura_stats_pushes_total{{ring=\"{}\"}} {count}",
            ring.as_str()
        );
    }

    // `reason="corrupted"` is as close to a repair counter as the storage layer
    // can get: sequential-storage repairs a half-erased page silently and only
    // reports the corruption it could *not* fix (see `PushFailure`).
    let _ = out.write_str(
        "# HELP jura_stats_push_errors_total Records that failed to reach a history ring, by \
         reason; reason=\"corrupted\" is corruption that survived the storage layer's own repair \
         pass.\n\
         # TYPE jura_stats_push_errors_total counter\n",
    );
    for (reason, count) in PushFailure::ALL.iter().zip(diagnostics.push_errors) {
        let _ = writeln!(
            out,
            "jura_stats_push_errors_total{{reason=\"{}\"}} {count}",
            reason.as_str()
        );
    }

    // The read side of the rings, from the one time anything reads them: the
    // replay at boot. `items` against `pushes` is the round trip — records
    // written last session against records read back this one — and `corrupt`
    // is the only visible trace of the failure model's half-erased page, since
    // sequential-storage repairs those silently (see `PushFailure`).
    if let Some(replay) = diagnostics.replay {
        let _ = out.write_str(
            "# HELP jura_stats_items_replayed Records read back out of the history rings at boot \
             and folded into the aggregates.\n\
             # TYPE jura_stats_items_replayed counter\n",
        );
        let _ = writeln!(out, "jura_stats_items_replayed {}", replay.items);

        let _ = out.write_str(
            "# HELP jura_stats_items_corrupt Stored items the boot replay could not decode into a \
             record, and skipped.\n\
             # TYPE jura_stats_items_corrupt counter\n",
        );
        let _ = writeln!(out, "jura_stats_items_corrupt {}", replay.corrupt);

        // Written out by hand rather than through a float: this crate is
        // `no_std` on a chip with no FPU, and three fixed decimals is exactly
        // the resolution the stored value has.
        let _ = out.write_str(
            "# HELP jura_stats_replay_seconds Seconds the boot replay of the history rings took.\n\
             # TYPE jura_stats_replay_seconds gauge\n",
        );
        let _ = writeln!(
            out,
            "jura_stats_replay_seconds {}.{:03}",
            replay.millis / 1000,
            replay.millis % 1000
        );
    }

    // Clock diagnostics. `jura_time_synced` is always present — a 0 is a real
    // observation ("no wall clock yet"), and it is the first thing to look at
    // when the hour-keyed history stops moving. The age below it is not, since
    // there is no honest number to print before the first sync.
    let _ = out.write_str(
        "# HELP jura_time_synced Whether the wall clock has been set, from SNTP or from an RTC \
         anchor that survived a soft reset; 1 = the device knows the time.\n\
         # TYPE jura_time_synced gauge\n",
    );
    let _ = writeln!(
        out,
        "jura_time_synced {}",
        u8::from(diagnostics.time_synced)
    );

    if let Some(age) = diagnostics.clock_last_sync_age_seconds {
        let _ = out.write_str(
            "# HELP jura_clock_last_sync_age_seconds Seconds since the wall clock was last set \
             from the network.\n\
             # TYPE jura_clock_last_sync_age_seconds gauge\n",
        );
        let _ = writeln!(out, "jura_clock_last_sync_age_seconds {age}");
    }

    let ipv6 = &diagnostics.ipv6;
    let _ = out.write_str(
        "# HELP jura_ipv6_router_advertisements_total IPv6 router advertisements received on the \
         Wi-Fi station since boot, by router lifetime; lifetime=\"zero\" withdraws the router as \
         default gateway.\n\
         # TYPE jura_ipv6_router_advertisements_total counter\n",
    );
    let _ = writeln!(
        out,
        "jura_ipv6_router_advertisements_total{{lifetime=\"zero\"}} {}",
        ipv6.ra_lifetime_zero
    );
    let _ = writeln!(
        out,
        "jura_ipv6_router_advertisements_total{{lifetime=\"nonzero\"}} {}",
        ipv6.ra_lifetime_nonzero
    );

    let _ = out.write_str(
        "# HELP jura_ipv6_global_address Whether the Wi-Fi station has a global IPv6 address.\n\
         # TYPE jura_ipv6_global_address gauge\n",
    );
    let _ = writeln!(
        out,
        "jura_ipv6_global_address {}",
        u8::from(ipv6.global_address)
    );

    let _ = out.write_str(
        "# HELP jura_ipv6_default_route Whether the Wi-Fi station has an IPv6 default route; 0 \
         next to a global address means hosts on other subnets cannot reach it over IPv6 (a \
         stack bug unless a lifetime=\"zero\" advertisement withdrew it).\n\
         # TYPE jura_ipv6_default_route gauge\n",
    );
    let _ = writeln!(
        out,
        "jura_ipv6_default_route {}",
        u8::from(ipv6.default_route)
    );

    // Info series: absent while there is nothing to describe, so a scrape
    // never shows the addresses of a link that has gone.
    let net = &diagnostics.net;
    if let Some(wifi) = &net.wifi {
        let _ = out.write_str(
            "# HELP jura_wifi_info The Wi-Fi station's association: SSID, access point BSSID, \
             channel, the station's MAC and its IPv6 link-local address; always 1, absent while \
             the link is down.\n\
             # TYPE jura_wifi_info gauge\n",
        );
        let _ = writeln!(
            out,
            "jura_wifi_info{{ssid=\"{}\",bssid=\"{}\",channel=\"{}\",mac=\"{}\",\
             ipv6_link_local=\"{}\"}} 1",
            LabelValue(wifi.ssid()),
            Mac(wifi.bssid),
            wifi.channel,
            Mac(wifi.mac),
            OrEmpty(&wifi.link_local)
        );
    }
    if let Some(dbm) = diagnostics.wifi_rssi_dbm {
        let _ = out.write_str(
            "# HELP jura_wifi_rssi_dbm Signal strength of the Wi-Fi station link in dBm, sampled every 5 s; absent while the link is down.\n\
             # TYPE jura_wifi_rssi_dbm gauge\n",
        );
        let _ = writeln!(out, "jura_wifi_rssi_dbm {dbm}");
    }
    if let Some(info) = &net.ipv4 {
        let _ = out.write_str(
            "# HELP jura_ipv4_info The Wi-Fi station's DHCPv4 lease: address, prefix length, \
             gateway and DNS servers (comma-separated); always 1, absent without a lease.\n\
             # TYPE jura_ipv4_info gauge\n",
        );
        let _ = write_ip_info(out, "jura_ipv4_info", info);
    }
    if let Some(info) = &net.ipv6 {
        let _ = out.write_str(
            "# HELP jura_ipv6_info The Wi-Fi station's SLAAC configuration: global address, \
             prefix length, default router and DNS servers (comma-separated); always 1, absent \
             without a global address.\n\
             # TYPE jura_ipv6_info gauge\n",
        );
        let _ = write_ip_info(out, "jura_ipv6_info", info);
    }

    // Live brew state, from the machine's progress characteristic (the same
    // signal the brewing screen renders from) rather than from the snapshot,
    // so it renders whether or not a stats refresh has ever succeeded. Always
    // present, like `jura_time_synced` above it: idle is a real observation.
    let _ = out.write_str(
        "# HELP jura_brewing Whether a brew is actively dispensing right now, from the machine's \
         progress characteristic (see the brewing screen).\n\
         # TYPE jura_brewing gauge\n",
    );
    let _ = writeln!(out, "jura_brewing {}", u8::from(diagnostics.brewing));

    // Absent until a brew has completed since boot, same convention as
    // `jura_clock_last_sync_age_seconds` above: a 0 here would read as "just
    // finished a 0-second brew".
    if let Some(secs) = diagnostics.last_brew_seconds {
        let _ = out.write_str(
            "# HELP jura_last_brew_duration_seconds How long the most recently completed brew \
             took.\n\
             # TYPE jura_last_brew_duration_seconds gauge\n",
        );
        let _ = writeln!(out, "jura_last_brew_duration_seconds {secs}");
    }

    // Absent while nothing runs — see [`Diagnostics::care`] for why this one
    // does not follow `jura_brewing`'s always-present rule.
    if let Some((kind, step)) = diagnostics.care {
        let _ = out.write_str(
            "# HELP jura_care_programme The care programme the machine is running right now \
             (descale or clean) and the step it is in; always 1.\n\
             # TYPE jura_care_programme gauge\n",
        );
        let _ = writeln!(
            out,
            "jura_care_programme{{kind=\"{}\",step=\"{}\"}} 1",
            kind.label(),
            step.label()
        );
    }

    // Always present, unlike the duration above it: a board that has watched no
    // brew fail has observed something, and the series only means anything as a
    // rate anyway. See [`Diagnostics::brew_aborts`] for what a lost link does
    // here (nothing).
    let _ = out.write_str(
        "# HELP jura_brew_aborted_total Brews watched starting that then ended without ever \
         completing, since boot; a brew in flight when the link dropped is not counted, since it \
         may have finished unobserved.\n\
         # TYPE jura_brew_aborted_total counter\n",
    );
    let _ = writeln!(out, "jura_brew_aborted_total {}", diagnostics.brew_aborts);

    // The device's own windowing of the counters. Cheap: a handful
    // of scalars out of a ~200-byte `Summary`, no heatmap (see the module
    // docs). Each window is absent rather than zero when the device cannot
    // vouch for it — before the clock is set there is no "today" to report,
    // and a 0 would read as a day nobody made coffee.
    if let Some(history) = history {
        if let Some(today) = history.today {
            let _ = out.write_str(
                "# HELP jura_brews_today Brews so far in the current local day, as counted on the \
                 device.\n\
                 # TYPE jura_brews_today gauge\n",
            );
            let _ = writeln!(out, "jura_brews_today {today}");
        }

        if let Some(week) = history.this_week {
            let _ = out.write_str(
                "# HELP jura_brews_this_week Brews so far in the current ISO week (local, \
                 Monday-based).\n\
                 # TYPE jura_brews_this_week gauge\n",
            );
            let _ = writeln!(out, "jura_brews_this_week {week}");
        }

        // Today's millilitres, absent for the same reason the two windows above
        // are: without a clock there is no local day to total. A 0 *is* reported
        // once there is one — it means the day's brews measured nothing, which
        // is a fact, where the absence means the device cannot say.
        if let Some(volume) = history.volume_today_ml {
            let _ = out.write_str(
                "# HELP jura_brew_volume_ml_today Millilitres dispensed by the brews measured so \
                 far in the current local day; a lower bound, for \
                 jura_brew_volume_ml_total's reason.\n\
                 # TYPE jura_brew_volume_ml_today gauge\n",
            );
            let _ = writeln!(out, "jura_brew_volume_ml_today {volume}");
        }

        let _ = out.write_str(
            "# HELP jura_brew_streak_days Consecutive local days with at least one brew: the run \
             ending today, and the longest ever seen.\n\
             # TYPE jura_brew_streak_days gauge\n",
        );
        let _ = writeln!(
            out,
            "jura_brew_streak_days{{kind=\"current\"}} {}",
            history.current_streak
        );
        let _ = writeln!(
            out,
            "jura_brew_streak_days{{kind=\"longest\"}} {}",
            history.longest_streak
        );

        // The honesty gauge for the two windows above: while it is non-zero
        // they are lower bounds, because some of today was not observed. A
        // gap is not a quiet hour.
        let _ = out.write_str(
            "# HELP jura_history_gap_hours_today Hours of the current local day that overlap an \
             outage; the brew windows above are lower bounds while this is non-zero.\n\
             # TYPE jura_history_gap_hours_today gauge\n",
        );
        let _ = writeln!(
            out,
            "jura_history_gap_hours_today {}",
            history.gap_hours_today
        );

        let _ = out.write_str(
            "# HELP jura_history_epoch_uncertain Whether the counters discontinued today (machine \
             swapped or reset) or a bucket was refused as implausible; 1 = the recent windows are \
             not trustworthy.\n\
             # TYPE jura_history_epoch_uncertain gauge\n",
        );
        let _ = writeln!(
            out,
            "jura_history_epoch_uncertain {}",
            u8::from(history.epoch_uncertain)
        );

        // How the brews above came to be known, which is the honesty gauge for
        // everything derived from them: `live` was watched happening on the
        // progress characteristic, second-accurate and with a volume;
        // `synthetic` was reconciled out of a counter delta afterwards and is
        // located only to the refresh interval that caught it. A `synthetic`
        // rate that climbs while `live` stands still is a bridge that is
        // counting coffee but no longer watching it.
        let _ = out.write_str(
            "# HELP jura_brew_events_total Brews counted since boot by how they were learned: \
             source=\"live\" watched happening on the machine's progress characteristic, \
             source=\"synthetic\" reconciled out of a counter delta afterwards.\n\
             # TYPE jura_brew_events_total counter\n",
        );
        let _ = writeln!(
            out,
            "jura_brew_events_total{{source=\"live\"}} {}",
            history.brews_live
        );
        let _ = writeln!(
            out,
            "jura_brew_events_total{{source=\"synthetic\"}} {}",
            history.brews_synthetic
        );

        // A lower bound by construction, and labelled as one: only the live
        // brews measured a volume, so this is short by whatever the synthetic
        // half poured.
        let _ = out.write_str(
            "# HELP jura_brew_volume_ml_total Millilitres dispensed by the brews that were \
             measured; a lower bound, since the brews reconciled out of the counters \
             (jura_brew_events_total{source=\"synthetic\"}) measured nothing.\n\
             # TYPE jura_brew_volume_ml_total counter\n",
        );
        let _ = writeln!(out, "jura_brew_volume_ml_total {}", history.volume_ml_total);

        // The disagreement counter: a brew watched from grind to terminal
        // payload whose product counter then did not move. Nothing is lost or
        // doubled when it happens, but a machine that does not count what it
        // brews (or a tracker that sees brews the machine does not) shows up
        // here and nowhere else.
        let _ = out.write_str(
            "# HELP jura_brew_live_excess_total Brews watched happening that the machine's own \
             counters never accounted for; non-zero means the live observation and the counters \
             disagree.\n\
             # TYPE jura_brew_live_excess_total counter\n",
        );
        let _ = writeln!(out, "jura_brew_live_excess_total {}", history.live_excess);

        // Absent per kind until that counter has been *seen* to move: the
        // difference is measured from a machine total, and there is none
        // before the first movement.
        if history.cups_since_care.iter().any(Option::is_some) {
            let _ = out.write_str(
                "# HELP jura_cups_since_care Cups brewed since each maintenance counter last \
                 moved.\n\
                 # TYPE jura_cups_since_care gauge\n",
            );
            for (kind, cups) in jura::stats::MAINTENANCE_KINDS
                .iter()
                .zip(history.cups_since_care)
            {
                if let Some(cups) = cups {
                    let _ = writeln!(out, "jura_cups_since_care{{kind=\"{kind}\"}} {cups}");
                }
            }
        }
    }

    // Machine identity is rendered only on jura_machine_info, not on every
    // series below (see the module doc's rationale) — that's the info-metric
    // pattern, and it keeps these series' label sets stable across a machine
    // swap.

    // Anything derived from an actual read stays absent until there has been
    // one; a fabricated zero would be indistinguishable from a real reading.
    if let Some(last_success) = snapshot.last_success {
        let _ = out.write_str(
            "# HELP jura_brews_total Lifetime brew counter per product, as reported by the machine.\n\
             # TYPE jura_brews_total counter\n",
        );
        for &(code, count) in snapshot.counters.iter() {
            let _ = writeln!(
                out,
                "jura_brews_total{{code=\"0x{code:02x}\",product=\"{}\"}} {count}",
                product_label(code).as_str()
            );
        }

        if let Some(total) = snapshot.total {
            let _ = out.write_str(
                "# HELP jura_machine_total_counter Lifetime total counter reported by the machine \
                 (statistics block 0).\n\
                 # TYPE jura_machine_total_counter counter\n",
            );
            let _ = writeln!(out, "jura_machine_total_counter {total}");
        }

        let _ = out.write_str(
            "# HELP jura_ble_last_success_age_seconds Seconds since the last successful BLE \
             counter refresh.\n\
             # TYPE jura_ble_last_success_age_seconds gauge\n",
        );
        let _ = writeln!(
            out,
            "jura_ble_last_success_age_seconds {}",
            age_seconds(diagnostics.now, last_success)
        );
    }

    if let Some(care) = snapshot.care {
        let _ = out.write_str(
            "# HELP jura_care_total Maintenance operations counter, as reported by the machine.\n\
             # TYPE jura_care_total counter\n",
        );
        for (kind, count) in jura::stats::MAINTENANCE_KINDS.iter().zip(care) {
            let _ = writeln!(out, "jura_care_total{{kind=\"{kind}\"}} {count}");
        }
    }

    if let Some(wear) = snapshot.wear {
        let _ = out.write_str(
            "# HELP jura_care_wear_percent Service interval used up, 100 = due.\n\
             # TYPE jura_care_wear_percent gauge\n",
        );
        // Labels as in `MAINTENANCE_KINDS`, so the two series join on `kind`.
        for (kind, percent) in [
            ("cleaning", wear.cleaning),
            ("filter_change", wear.filter_change),
            ("descaling", wear.descaling),
        ] {
            if let Some(percent) = percent {
                let _ = writeln!(out, "jura_care_wear_percent{{kind=\"{kind}\"}} {percent}");
            }
        }
    }

    if let Some(alerts) = snapshot.alerts {
        // The status bitfield splits into two families by the machine XML's
        // alert type: `jura_alert` for things a human should fix (block =
        // machine refuses to brew, info = advisory) and `jura_state` for
        // transient machine activity (heating up, ready screen, rinsing, ...).
        // Every *named* bit is rendered on every scrape, whether set or not: a
        // series that only exists while active has no 0 to transition from,
        // which breaks both alerting rules and graphs. Bits the EF562 table
        // does not name are rendered (as alerts) only while set, so nothing
        // the machine reports is silently dropped.
        let _ = out.write_str(
            "# HELP jura_alert Machine alert reported by the machine; 1 = active.\n\
             # TYPE jura_alert gauge\n",
        );
        for bit in 0..u64::BITS as u8 {
            let active = alerts & (1 << bit) != 0;
            match jura::status::alert_ef562(bit) {
                Some((name, kind)) if kind != jura::status::AlertKind::State => {
                    let _ = writeln!(out, "jura_alert{{alert=\"{name}\"}} {}", u8::from(active));
                }
                None if active => {
                    let _ = writeln!(out, "jura_alert{{alert=\"bit_{bit:02}\"}} 1");
                }
                _ => {}
            }
        }

        let _ = out.write_str(
            "# HELP jura_state Transient machine state reported by the machine; 1 = active.\n\
             # TYPE jura_state gauge\n",
        );
        for bit in 0..u64::BITS as u8 {
            if let Some((name, jura::status::AlertKind::State)) = jura::status::alert_ef562(bit) {
                let _ = writeln!(
                    out,
                    "jura_state{{state=\"{name}\"}} {}",
                    u8::from(alerts & (1 << bit) != 0)
                );
            }
        }
    }

    let _ = out.write_str(
        "# HELP jura_ble_rounds_total BLE statistics refreshes by outcome since boot.\n\
         # TYPE jura_ble_rounds_total counter\n",
    );
    let _ = writeln!(
        out,
        "jura_ble_rounds_total{{result=\"ok\"}} {}",
        snapshot.rounds_ok
    );
    let _ = writeln!(
        out,
        "jura_ble_rounds_total{{result=\"failed\"}} {}",
        snapshot.rounds_failed
    );

    // Also always present: with the refresh cadence driven by the alert
    // bitfield, `trigger="event"` standing still while people keep brewing is
    // the signature of a trigger that stopped firing.
    let _ = out.write_str(
        "# HELP jura_stats_refreshes_total Statistics refreshes started, by what scheduled them.\n\
         # TYPE jura_stats_refreshes_total counter\n",
    );
    for (trigger, count) in Trigger::ALL.iter().zip(snapshot.refreshes) {
        let _ = writeln!(
            out,
            "jura_stats_refreshes_total{{trigger=\"{}\"}} {count}",
            trigger.as_str()
        );
    }

    // Always present, like the round counters: a flat 0 here is the useful
    // observation that the dongle is answering the right query, and a rising
    // `length` series is the signature of the stale-response hazard.
    let _ = out.write_str(
        "# HELP jura_stats_rejected_total Statistics reads discarded before publishing, by \
         reason.\n\
         # TYPE jura_stats_rejected_total counter\n",
    );
    for (reason, count) in Rejected::ALL.iter().zip(snapshot.rejected) {
        let _ = writeln!(
            out,
            "jura_stats_rejected_total{{reason=\"{}\"}} {count}",
            reason.as_str()
        );
    }

    // Link state, not machine data: rendered from boot on, so a scrape can
    // always tell "the bridge is not connected" apart from "no data yet".
    let _ = out.write_str(
        "# HELP jura_ble_connected Whether the BLE session to the machine's dongle is currently \
         established.\n\
         # TYPE jura_ble_connected gauge\n",
    );
    let _ = writeln!(out, "jura_ble_connected {}", u8::from(snapshot.connected));

    let _ = out.write_str(
        "# HELP jura_ble_disconnects_total BLE sessions that ended since boot.\n\
         # TYPE jura_ble_disconnects_total counter\n",
    );
    let _ = writeln!(out, "jura_ble_disconnects_total {}", snapshot.disconnects);

    if let Some(machine) = snapshot.machine {
        // BLE addresses go over the air little-endian, which is the byte
        // order `MachineId::addr` is stored in (see its doc comment); reverse
        // it here to match the conventional big-endian colon-separated form
        // that BLE scanners (nRF Connect, jura.py/bleak) display.
        let mut address: String<17> = String::new();
        for (i, byte) in machine.addr.iter().rev().enumerate() {
            if i > 0 {
                let _ = address.push(':');
            }
            let _ = write!(address, "{byte:02x}");
        }

        let _ = out.write_str(
            "# HELP jura_machine_info Machine identity reported by the dongle; always 1.\n\
             # TYPE jura_machine_info gauge\n",
        );
        let _ = writeln!(
            out,
            "jura_machine_info{{article=\"{}\",machine=\"{}\",serial=\"{}\",address=\"{}\"}} 1",
            machine.article,
            machine.machine,
            machine.serial,
            address.as_str()
        );
    }
}

/// Whole seconds between two monotonic readings, floored.
///
/// Saturating rather than signed: `last_success` is stamped by the same clock
/// `now` is read from, so `now` being the older of the two is a bug elsewhere,
/// and a 0 in the freshness gauge is the least misleading way to render it.
fn age_seconds(now: Uptime, last_success: Uptime) -> u64 {
    now.as_millis().saturating_sub(last_success.as_millis()) / 1000
}

/// Product name for `code`, lowercased and snake_cased for use as a label
/// value: runs of non-alphanumeric ASCII collapse into a single `_`, and
/// leading/trailing separators are dropped. `"Hotwater Portion (Green tea)"`
/// becomes `"hotwater_portion_green_tea"`.
///
/// Codes with no known name render as [`UNKNOWN_PRODUCT`], so a label is always
/// present and the series stays stable if a name is added later.
pub fn product_label(code: u8) -> String<MAX_PRODUCT_LABEL> {
    let mut label = String::new();

    let Some(name) = jura::stats::product_name_ef562(code) else {
        // Cannot overflow: UNKNOWN_PRODUCT is far shorter than MAX_PRODUCT_LABEL.
        let _ = label.push_str(UNKNOWN_PRODUCT);
        return label;
    };

    for c in name.chars() {
        let c = if c.is_ascii_alphanumeric() {
            c.to_ascii_lowercase()
        } else {
            '_'
        };
        // Collapse separator runs and skip a leading one.
        if c == '_' && (label.is_empty() || label.ends_with('_')) {
            continue;
        }
        if label.push(c).is_err() {
            break;
        }
    }
    while label.ends_with('_') {
        label.pop();
    }

    label
}

/// A [`core::fmt::Write`] sink over a byte buffer that stops at capacity
/// instead of panicking, latching the fact that it did.
pub struct BufWriter<'a> {
    buf: &'a mut [u8],
    /// Bytes written so far.
    len: usize,
    /// Set once a write did not fit.
    overflowed: bool,
}

impl<'a> BufWriter<'a> {
    /// Wraps a buffer, to be written from its start.
    pub fn new(buf: &'a mut [u8]) -> Self {
        Self {
            buf,
            len: 0,
            overflowed: false,
        }
    }

    /// Bytes written so far, truncated tail included.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether nothing has been written yet.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether a write did not fit, i.e. whether [`BufWriter::finish`] will
    /// drop a tail. The caller is expected to log this: a truncated exposition
    /// is a buffer that needs growing, not a transient error.
    pub fn overflowed(&self) -> bool {
        self.overflowed
    }

    /// Number of bytes to serve.
    ///
    /// A truncated body is cut back to the last complete line: `write!` emits a
    /// line in several fragments, so stopping wherever capacity ran out would
    /// leave a partial sample that no Prometheus parser accepts. Dropping the
    /// tail keeps the body a valid (if incomplete) exposition.
    pub fn finish(self) -> usize {
        if !self.overflowed {
            return self.len;
        }
        self.buf[..self.len]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1)
    }
}

impl core::fmt::Write for BufWriter<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let bytes = s.as_bytes();
        // All-or-nothing, so the buffer never ends mid-UTF-8-sequence.
        if bytes.len() > self.buf.len() - self.len {
            self.overflowed = true;
            return Err(core::fmt::Error);
        }
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::{Candidate, MachineId};

    /// The diagnostics half of the golden body.
    fn diagnostics() -> Diagnostics {
        Diagnostics {
            reset_reason: "core_usb_uart",
            boot_count: 7,
            // A board that was last updated over the air and confirmed it:
            // `valid`, running from the second slot.
            ota_state: 2,
            ota_slot: Some(1),
            heap_used: 32_768,
            heap_total: 131_072,
            flash_capacity_bytes: 8_388_608,
            history_health: 1,
            ring_pushes: [26, 2, 9],
            push_errors: [0, 1, 0, 0, 0, 0],
            replay: Some(Replay {
                items: 4218,
                corrupt: 2,
                millis: 1_407,
            }),
            time_synced: true,
            clock_last_sync_age_seconds: Some(1800),
            ipv6: Ipv6 {
                ra_lifetime_zero: 1,
                ra_lifetime_nonzero: 14,
                global_address: true,
                default_route: false,
            },
            // The global address without a default route that `ipv6` above
            // describes.
            net: NetInfo {
                wifi: Some(WifiInfo::new(
                    b"coffee net",
                    [0x02, 0x11, 0x22, 0x33, 0x44, 0x55],
                    6,
                    [0x40, 0x4c, 0xca, 0x01, 0x02, 0x03],
                    Some(Ipv6Addr::new(
                        0xfe80, 0, 0, 0, 0x424c, 0xcaff, 0xfe01, 0x0203,
                    )),
                )),
                ipv4: Some(IpInfo {
                    address: Ipv4Addr::new(192, 168, 1, 42),
                    prefix_len: 24,
                    gateway: Some(Ipv4Addr::new(192, 168, 1, 1)),
                    dns: [
                        Some(Ipv4Addr::new(192, 168, 1, 1)),
                        Some(Ipv4Addr::new(9, 9, 9, 9)),
                        None,
                    ],
                }),
                ipv6: Some(IpInfo {
                    address: Ipv6Addr::new(0x2001, 0xdb8, 0, 1, 0x424c, 0xcaff, 0xfe01, 0x0203),
                    prefix_len: 64,
                    gateway: None,
                    dns: [None; MAX_DNS],
                }),
            },
            wifi_rssi_dbm: Some(-61),
            now: Uptime::from_secs(3600),
            brewing: true,
            last_brew_seconds: Some(23),
            brew_aborts: 2,
            care: None,
        }
    }

    /// A snapshot with every optional field set, published 42 s before
    /// [`diagnostics`]'s `now`.
    fn full() -> Snapshot {
        let mut snapshot = Snapshot::new();
        let counters = [(0u8, 1234u32), (0x01, 12), (0x02, 400), (0x2c, 3)];
        assert!(
            snapshot
                .publish(
                    Candidate::from_counters(counters.iter().copied()),
                    Some(MachineId {
                        article: 15154,
                        machine: 3,
                        serial: 4242,
                        addr: [0x66, 0x55, 0x44, 0x33, 0x22, 0x11],
                    }),
                    Uptime::from_secs(3558),
                )
                .accepted
        );
        snapshot.care = Some([1, 2, 3, 4, 5, 6]);
        // bit 1 fill_water (block), bit 13 coffee_ready (state), bit 63 unnamed.
        snapshot.alerts = Some((1 << 1) | (1 << 13) | (1 << 63));
        snapshot.rounds_ok = 11;
        snapshot.rounds_failed = 2;
        snapshot.connected = true;
        snapshot.disconnects = 1;
        snapshot.rejected = [3, 1, 0];
        snapshot.refreshes = [1, 8, 5];
        snapshot
    }

    /// Every service due, the widest the percentages render.
    const DUE: jura::stats::Wear = jura::stats::Wear {
        cleaning: Some(100),
        filter_change: Some(100),
        descaling: Some(100),
    };

    #[test]
    fn wear_series_need_a_reading_and_an_interval() {
        let mut snapshot = full();
        assert!(!render(&snapshot, &diagnostics()).contains("jura_care_wear_percent"));

        snapshot.wear = Some(jura::stats::Wear {
            cleaning: Some(0),
            filter_change: None,
            descaling: Some(40),
        });
        let body = render(&snapshot, &diagnostics());
        assert!(body.contains(
            "# TYPE jura_care_wear_percent gauge\n\
             jura_care_wear_percent{kind=\"cleaning\"} 0\n\
             jura_care_wear_percent{kind=\"descaling\"} 40\n#"
        ));
    }

    /// A history summary with every window populated.
    fn history() -> Summary {
        Summary {
            today: Some(6),
            this_week: Some(31),
            current_streak: 4,
            longest_streak: 12,
            gap_hours_today: 2,
            epoch_uncertain: false,
            // "cleaning" and "descaling" have been seen to move; the rest have
            // not, and must not render a fabricated 0.
            cups_since_care: [Some(140), None, Some(1204), None, None, None],
            // Mostly watched happening, a handful caught up out of the counters,
            // and one brew the machine declined to count.
            brews_live: 214,
            brews_synthetic: 17,
            volume_ml_total: 21_450,
            live_excess: 1,
            // Today's share of that lifetime figure, out of the hour windows.
            volume_today_ml: Some(640),
            ..Summary::new()
        }
    }

    /// Renders into a buffer big enough that nothing is truncated.
    fn render(snapshot: &Snapshot, diagnostics: &Diagnostics) -> std::string::String {
        render_with(snapshot, Some(&history()), diagnostics)
    }

    fn render_with(
        snapshot: &Snapshot,
        summary: Option<&Summary>,
        diagnostics: &Diagnostics,
    ) -> std::string::String {
        // Larger than [`BODY_LEN`], so a body that outgrows it is measured
        // rather than truncated.
        let mut buf = std::vec![0u8; 2 * BODY_LEN];
        let mut out = BufWriter::new(&mut buf);
        render_into(&mut out, snapshot, summary, diagnostics);
        assert!(!out.overflowed(), "grow the test buffer");
        let len = out.finish();
        core::str::from_utf8(&buf[..len]).unwrap().into()
    }

    /// [`full`] plus the service wear, so that every snapshot series renders.
    fn full_with_wear() -> Snapshot {
        let mut snapshot = full();
        snapshot.wear = Some(DUE);
        snapshot
    }

    /// [`diagnostics`] with a care programme running, so that every optional
    /// series renders.
    fn full_diagnostics() -> Diagnostics {
        Diagnostics {
            care: Some((Kind::Descaling, Step::TrayAndWater)),
            ..diagnostics()
        }
    }

    /// Every optional diagnostic absent and every count zero.
    fn empty_diagnostics() -> Diagnostics {
        Diagnostics {
            reset_reason: "chip_power_on",
            boot_count: 1,
            ota_state: 6,
            ota_slot: None,
            heap_used: 0,
            heap_total: 0,
            flash_capacity_bytes: 0,
            history_health: 0,
            ring_pushes: [0; Ring::ALL.len()],
            push_errors: [0; PushFailure::ALL.len()],
            replay: None,
            time_synced: false,
            clock_last_sync_age_seconds: None,
            ipv6: Ipv6::default(),
            net: NetInfo::default(),
            wifi_rssi_dbm: None,
            now: Uptime::ZERO,
            brewing: false,
            last_brew_seconds: None,
            brew_aborts: 0,
            care: None,
        }
    }

    /// The whole exposition, byte for byte.
    ///
    /// Prometheus scrapes this device and dashboards are written against these
    /// names; the golden body is the tripwire for changing one by accident. If
    /// this test fails and the change is deliberate, the dashboards need
    /// updating too.
    #[test]
    fn golden_body() {
        let body = render(&full_with_wear(), &full_diagnostics());
        assert_eq!(body, GOLDEN_FULL);
    }

    /// The whole exposition of a board that has observed nothing.
    #[test]
    fn golden_body_empty() {
        let body = render_with(&Snapshot::new(), None, &empty_diagnostics());
        assert_eq!(body, GOLDEN_EMPTY);
    }

    /// The alert bitfield's three cases, all visible in one body: a named
    /// non-state bit (set), a named state bit (on `jura_state`, not
    /// `jura_alert`), a named bit that is *clear* (still rendered, as 0), and an
    /// unnamed bit that is set (rendered under a `bit_NN` label).
    #[test]
    fn alert_families() {
        let body = render(&full(), &diagnostics());

        assert!(body.contains("jura_alert{alert=\"fill_water\"} 1\n"));
        assert!(body.contains("jura_alert{alert=\"insert_tray\"} 0\n"));
        assert!(body.contains("jura_alert{alert=\"bit_63\"} 1\n"));
        assert!(body.contains("jura_state{state=\"coffee_ready\"} 1\n"));
        // A state bit never appears as an alert, and vice versa.
        assert!(!body.contains("jura_alert{alert=\"coffee_ready\"}"));
        assert!(!body.contains("jura_state{state=\"fill_water\"}"));
        // Unnamed bits that are clear are not rendered at all.
        assert!(!body.contains("bit_62"));
    }

    /// A fresh boot: the diagnostics render, everything that needs a successful
    /// read does not. Not one machine-derived series may show a fabricated
    /// zero.
    #[test]
    fn empty_snapshot_omits_machine_series() {
        let body = render_with(&Snapshot::new(), None, &diagnostics());

        for absent in [
            "jura_brews_total",
            "jura_machine_total_counter",
            "jura_ble_last_success_age_seconds",
            "jura_care_total",
            "jura_alert",
            "jura_state",
            "jura_machine_info",
            // No history yet: the whole derived block is absent, not zero.
            "jura_brews_today",
            "jura_brews_this_week",
            "jura_brew_streak_days",
            "jura_cups_since_care",
        ] {
            assert!(!body.contains(absent), "{absent} must be absent");
        }
        for present in [
            "jura_reset_info{reason=\"core_usb_uart\"} 1\n",
            "jura_boot_count 7\n",
            "jura_ota_state 2\n",
            "jura_ota_slot 1\n",
            "jura_heap_bytes{state=\"used\"} 32768\n",
            "jura_flash_capacity_bytes 8388608\n",
            "jura_history_health 1\n",
            "jura_time_synced 1\n",
            "jura_ipv6_router_advertisements_total{lifetime=\"zero\"} 1\n",
            "jura_ipv6_default_route 0\n",
            "jura_brewing 1\n",
            "jura_last_brew_duration_seconds 23\n",
            "jura_brew_aborted_total 2\n",
            "jura_ble_rounds_total{result=\"ok\"} 0\n",
            "jura_ble_connected 0\n",
            "jura_ble_disconnects_total 0\n",
            "jura_stats_rejected_total{reason=\"sanity\"} 0\n",
        ] {
            assert!(body.contains(present), "{present} must be present");
        }
    }

    /// A build with no usable rings never replays anything, so the three replay
    /// series are absent rather than a row of zeroes claiming an empty history.
    /// The sub-second gauge is written by hand, so its formatting is asserted
    /// at both ends of the range.
    #[test]
    fn replay_series_are_absent_without_a_replay() {
        let mut without = diagnostics();
        without.replay = None;
        let body = render(&full(), &without);
        for absent in [
            "jura_stats_items_replayed",
            "jura_stats_items_corrupt",
            "jura_stats_replay_seconds",
        ] {
            assert!(!body.contains(absent), "{absent} must be absent");
        }

        for (millis, expected) in [
            (0u32, "jura_stats_replay_seconds 0.000\n"),
            (7, "jura_stats_replay_seconds 0.007\n"),
            (940, "jura_stats_replay_seconds 0.940\n"),
            (12_050, "jura_stats_replay_seconds 12.050\n"),
        ] {
            let mut timed = diagnostics();
            timed.replay = Some(Replay {
                millis,
                ..Replay::default()
            });
            let body = render(&full(), &timed);
            assert!(
                body.contains(expected),
                "{millis} ms rendered wrong:\n{body}"
            );
        }
    }

    /// The OTA state is always present — it has a value for "this device has
    /// no OTA" — but the slot is absent when the device could not tell which
    /// one it booted, because a 0 there would name `ota_0` specifically.
    #[test]
    fn ota_series_without_slots() {
        let mut without = diagnostics();
        without.ota_state = 7;
        without.ota_slot = None;

        let body = render(&full(), &without);
        assert!(body.contains("jura_ota_state 7\n"));
        // Not a bare `contains("jura_ota_slot")`: the state's own HELP line
        // names it, which is exactly the cross-reference a reader wants there.
        assert!(!body.contains("# TYPE jura_ota_slot"));
        assert!(!body.contains("\njura_ota_slot "));
    }

    /// Before the first sync there is a `jura_time_synced 0` to alert on, and
    /// no age series at all — a 0 there would read as "just synced", which is
    /// the exact opposite of the truth.
    #[test]
    fn clock_series_before_the_first_sync() {
        let mut diagnostics = diagnostics();
        diagnostics.time_synced = false;
        diagnostics.clock_last_sync_age_seconds = None;

        let body = render(&full(), &diagnostics);
        assert!(body.contains("jura_time_synced 0\n"));
        assert!(!body.contains("jura_clock_last_sync_age_seconds"));
    }

    /// `jura_brewing` is always present, 0 included, and so is the abort
    /// counter next to it — no aborts is a real observation. The duration
    /// between them follows the clock-sync convention instead and is absent
    /// until a brew has actually completed, since a 0 would read as a real
    /// (instant) brew.
    #[test]
    fn brew_series_before_any_brew_has_completed() {
        let mut diagnostics = diagnostics();
        diagnostics.brewing = false;
        diagnostics.last_brew_seconds = None;
        diagnostics.brew_aborts = 0;

        let body = render(&full(), &diagnostics);
        assert!(body.contains("jura_brewing 0\n"));
        assert!(body.contains("jura_brew_aborted_total 0\n"));
        assert!(!body.contains("jura_last_brew_duration_seconds"));
    }

    /// `jura_care_programme` names the programme and the step while one runs,
    /// and is absent entirely while none does — the machine is idle far more
    /// often than it is descaling, and a labelled row for "no programme" would
    /// need labels for something that is not happening.
    #[test]
    fn the_care_programme_gauge_is_labelled_and_absent_when_idle() {
        let body = render(&full(), &diagnostics());
        assert!(!body.contains("jura_care_programme"));

        let mut diagnostics = diagnostics();
        diagnostics.care = Some((Kind::Descaling, Step::TrayAndWater));
        let body = render(&full(), &diagnostics);
        assert!(body.contains("# TYPE jura_care_programme gauge\n"));
        assert!(body.contains(
            "jura_care_programme{kind=\"descaling\",step=\"empty the tray, refill the tank\"} 1\n"
        ));
    }

    /// The freshness gauge floors, never rounds up, and never goes backwards
    /// even if the caller hands over an older `now` than the stamp.
    #[test]
    fn freshness_gauge_floors() {
        assert_eq!(age_seconds(Uptime::from_millis(1999), Uptime::ZERO), 1);
        assert_eq!(age_seconds(Uptime::from_millis(2000), Uptime::ZERO), 2);
        assert_eq!(
            age_seconds(Uptime::from_millis(2400), Uptime::from_millis(1500)),
            0
        );
        assert_eq!(age_seconds(Uptime::ZERO, Uptime::from_secs(5)), 0);

        let mut diagnostics = diagnostics();
        diagnostics.now = Uptime::from_millis(3_558_000 + 90_500);
        let body = render(&full(), &diagnostics);
        assert!(body.contains("jura_ble_last_success_age_seconds 90\n"));
    }

    #[test]
    fn labels_are_snake_case() {
        assert_eq!(product_label(0x02).as_str(), "espresso");
        // Spaces, parentheses and other punctuation collapse into single
        // underscores, and no label ends on one.
        assert_eq!(product_label(0x2d).as_str(), "hotwater_portion_green_tea");
        assert_eq!(product_label(0x11).as_str(), "2_ristretti");
        for code in 0..=u8::MAX {
            let label = product_label(code);
            assert!(!label.is_empty(), "code 0x{code:02x} has no label");
            assert!(!label.starts_with('_') && !label.ends_with('_'));
            assert!(!label.contains("__"));
            assert!(
                label
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
                "code 0x{code:02x} renders as {label}"
            );
        }
    }

    #[test]
    fn unknown_codes_still_get_a_label() {
        // 0x00 is the machine total, never a product; 0xff is simply unnamed.
        assert_eq!(product_label(0x00).as_str(), UNKNOWN_PRODUCT);
        assert_eq!(product_label(0xff).as_str(), UNKNOWN_PRODUCT);
        assert!(
            (0..=u8::MAX)
                .filter(|&c| jura::stats::product_name_ef562(c).is_none())
                .all(|c| product_label(c).as_str() == UNKNOWN_PRODUCT)
        );
    }

    /// A truncated body must still parse, which means it must end on a newline
    /// and lose the incomplete line rather than half of it.
    ///
    /// Truncation is not a prefix. Writes are all-or-nothing, so
    /// once one fragment has been turned away a later, shorter one can still
    /// fit — the body loses whole lines out of the middle rather than only off
    /// the end. Every line it does contain is a real line, which is all a
    /// Prometheus parser needs, and the warning the firmware logs is what says
    /// to grow the buffer.
    #[test]
    fn truncation_cuts_back_to_a_whole_line() {
        let whole = render(&full(), &diagnostics());

        for size in [1, 64, 200, 1000, whole.len() - 1] {
            let mut buf = std::vec![0u8; size];
            let mut out = BufWriter::new(&mut buf);
            render_into(&mut out, &full(), Some(&history()), &diagnostics());
            assert!(out.overflowed(), "{size} bytes should not have been enough");
            let len = out.finish();
            let body = core::str::from_utf8(&buf[..len]).unwrap();
            assert!(body.is_empty() || body.ends_with('\n'));
            for line in body.lines() {
                assert!(
                    whole.lines().any(|l| l == line),
                    "{size} bytes produced a line that is not in the full body: {line}"
                );
            }
        }

        // Exactly enough is not a truncation.
        let mut buf = std::vec![0u8; whole.len()];
        let mut out = BufWriter::new(&mut buf);
        render_into(&mut out, &full(), Some(&history()), &diagnostics());
        assert!(!out.overflowed());
        assert_eq!(out.finish(), whole.len());
    }

    /// The body has to fit [`BODY_LEN`], and the failure mode of not fitting is
    /// a *silently* truncated exposition. The history block's cost is measured
    /// here too; the numbers this prints are what `BODY_LEN`'s comment quotes.
    #[test]
    fn the_body_fits_the_firmware_buffer() {
        let with = render(&full(), &diagnostics());
        let without = render_with(&full(), None, &diagnostics());

        assert!(
            with.len() < BODY_LEN,
            "the exposition no longer fits the body buffer: {} bytes",
            with.len()
        );
        // Most of that is HELP text, which is worth its bytes on an endpoint
        // nobody has a schema for; the samples themselves are ~330 B.
        assert!(
            with.len() - without.len() < 2432,
            "the history block costs {} bytes",
            with.len() - without.len()
        );
        std::println!(
            "exposition: {} bytes, {} of them history",
            with.len(),
            with.len() - without.len()
        );

        // The fixture only sets three products; the EF562 sets ~20, so this
        // measures 24.
        let counters: std::vec::Vec<(u8, u32)> = core::iter::once((0u8, 20_000u32))
            .chain((1..=24u8).map(|code| (code, 1000 + u32::from(code))))
            .collect();
        let mut busy = Snapshot::new();
        assert!(
            busy.publish(
                Candidate::from_counters(counters.into_iter()),
                full().machine,
                Uptime::from_secs(3558)
            )
            .accepted
        );
        busy.care = Some([1, 2, 3, 4, 5, 6]);
        busy.wear = Some(DUE);
        busy.alerts = Some((1 << 1) | (1 << 13) | (1 << 63));
        let body = render(&busy, &worst_case_diagnostics());
        // The firmware appends the pusher's series to the same buffer.
        let mut push = [0u8; 2048];
        let mut out = BufWriter::new(&mut push);
        crate::push::metrics::render(
            &mut out,
            &crate::push::metrics::worst_case(),
            Uptime::from_secs(u64::from(u32::MAX)),
        );
        assert!(!out.overflowed());
        let push = out.finish();
        std::println!(
            "worst case, 24 products: {} bytes, {push} of them the pusher's",
            body.len() + push
        );
        let body_len = body.len() + push;
        assert!(
            body_len + 1024 <= BODY_LEN,
            "the worst case no longer fits the body buffer with 1 KiB to spare: {body_len} bytes"
        );

        // Everything the stats blob can describe: printed for `BODY_LEN`'s
        // comment, not asserted, since no machine is known to report all of it.
        let counters: std::vec::Vec<(u8, u32)> = core::iter::once((0u8, 20_000u32))
            .chain((1..=63u8).map(|code| (code, 1_000_000 + u32::from(code))))
            .collect();
        let mut most = Snapshot::new();
        assert!(
            most.publish(
                Candidate::from_counters(counters.into_iter()),
                full().machine,
                Uptime::from_secs(3558)
            )
            .accepted
        );
        most.care = Some([u16::MAX; 6]);
        most.wear = Some(DUE);
        most.alerts = Some(u64::MAX);
        let body = render(&most, &worst_case_diagnostics());
        std::println!("63 products, every alert bit: {} bytes", body.len());
    }

    /// [`diagnostics`] with every optional series present and every
    /// variable-width label at its longest: the longest care programme labels,
    /// a 32-byte SSID of bytes that are not UTF-8 (each renders as the 3-byte
    /// U+FFFD, more than the 2 an escaped `"` takes), and IPv6 addresses that
    /// do not compress.
    fn worst_case_diagnostics() -> Diagnostics {
        let long_v6 = Ipv6Addr::new(
            0x2a01, 0xe0a1, 0xabcd, 0xef01, 0x2345, 0x6789, 0xabcd, 0xef01,
        );
        let long_v4 = Ipv4Addr::new(255, 255, 255, 255);
        Diagnostics {
            care: Some((Kind::Unknown, Step::TrayAndWater)),
            net: NetInfo {
                wifi: Some(WifiInfo::new(
                    &[0xff; MAX_SSID],
                    [0xff; 6],
                    165,
                    [0xff; 6],
                    Some(Ipv6Addr::new(
                        0xfe80, 0, 0, 0, 0xffff, 0xffff, 0xffff, 0xffff,
                    )),
                )),
                ipv4: Some(IpInfo {
                    address: long_v4,
                    prefix_len: 32,
                    gateway: Some(long_v4),
                    dns: [Some(long_v4); MAX_DNS],
                }),
                ipv6: Some(IpInfo {
                    address: long_v6,
                    prefix_len: 128,
                    gateway: Some(long_v6),
                    dns: [Some(long_v6); MAX_DNS],
                }),
            },
            // A weak link's three digits and sign.
            wifi_rssi_dbm: Some(-100),
            ..diagnostics()
        }
    }

    /// The SSID is whatever the access point's owner typed, so it is escaped
    /// as the exposition format requires, and bytes that are not UTF-8 cannot
    /// break the body.
    #[test]
    fn the_ssid_is_escaped() {
        let mut diagnostics = diagnostics();
        diagnostics.net.wifi = Some(WifiInfo::new(
            b"a\"b\\c\nd\xffe",
            [0x02, 0x11, 0x22, 0x33, 0x44, 0x55],
            1,
            [0x40, 0x4c, 0xca, 0x01, 0x02, 0x03],
            None,
        ));
        let body = render(&full(), &diagnostics);
        assert!(
            body.contains(
                "jura_wifi_info{ssid=\"a\\\"b\\\\c\\nd\u{fffd}e\",bssid=\"02:11:22:33:44:55\",\
                 channel=\"1\",mac=\"40:4c:ca:01:02:03\",ipv6_link_local=\"\"} 1\n"
            ),
            "{body}"
        );
    }

    /// The SSID is cut at 32 bytes, the most 802.11 allows.
    #[test]
    fn the_ssid_is_bounded() {
        let wifi = WifiInfo::new(&[b'x'; 40], [0; 6], 1, [0; 6], None);
        assert_eq!(wifi.ssid(), &[b'x'; MAX_SSID]);
    }

    /// No association, no lease and no global address leave their info series
    /// out entirely, while the IPv6 gauges stay.
    #[test]
    fn info_series_are_absent_without_a_configuration() {
        let mut diagnostics = diagnostics();
        diagnostics.net = NetInfo::default();
        diagnostics.wifi_rssi_dbm = None;
        let body = render(&full(), &diagnostics);
        for absent in [
            "jura_wifi_info",
            "jura_wifi_rssi_dbm",
            "jura_ipv4_info",
            "jura_ipv6_info",
        ] {
            assert!(!body.contains(absent), "{absent} must be absent");
        }
        assert!(body.contains("jura_ipv6_global_address 1\n"));
    }

    /// A lease without a gateway or resolvers keeps every label, empty.
    #[test]
    fn missing_ip_facts_render_as_empty_labels() {
        let mut diagnostics = diagnostics();
        diagnostics.net.ipv4 = Some(IpInfo {
            address: Ipv4Addr::new(10, 0, 0, 7),
            prefix_len: 8,
            gateway: None,
            dns: [None, Some(Ipv4Addr::new(10, 0, 0, 1)), None],
        });
        let body = render(&full(), &diagnostics);
        assert!(body.contains(
            "jura_ipv4_info{address=\"10.0.0.7\",prefix=\"8\",gateway=\"\",dns=\"10.0.0.1\"} 1\n"
        ));
    }

    /// The windows the device cannot vouch for are absent, exactly like the
    /// machine series: before the clock is set there is no "today", and a 0
    /// would read as a day nobody made coffee.
    #[test]
    fn unknown_history_windows_are_absent() {
        let summary = Summary {
            today: None,
            this_week: None,
            volume_today_ml: None,
            gap_hours_today: 7,
            epoch_uncertain: true,
            cups_since_care: [None; 6],
            ..history()
        };
        let body = render_with(&full(), Some(&summary), &diagnostics());

        assert!(!body.contains("jura_brews_today"));
        assert!(!body.contains("jura_brews_this_week"));
        assert!(!body.contains("jura_brew_volume_ml_today"));
        assert!(!body.contains("jura_cups_since_care"));
        // ... while the honesty gauges are always there: a 0 in either is a
        // real observation, and their whole job is to be alertable.
        assert!(body.contains("jura_history_gap_hours_today 7\n"));
        assert!(body.contains("jura_history_epoch_uncertain 1\n"));
        assert!(body.contains("jura_brew_streak_days{kind=\"current\"} 4\n"));
    }

    #[test]
    fn buf_writer_reports_its_length() {
        let mut buf = [0u8; 8];
        let mut out = BufWriter::new(&mut buf);
        assert!(out.is_empty());
        assert_eq!(out.write_str("abc"), Ok(()));
        assert_eq!(out.len(), 3);
        assert!(!out.is_empty());
        // All-or-nothing: the 6-byte write does not fit in the 5 left, and
        // nothing of it lands.
        assert!(out.write_str("abcdef").is_err());
        assert_eq!(out.len(), 3);
        assert!(out.overflowed());
        // No newline was ever written, so there is no whole line to serve.
        assert_eq!(out.finish(), 0);
    }

    const GOLDEN_FULL: &str = r##"# HELP jura_reset_info The reason the board most recently came up; always 1.
# TYPE jura_reset_info gauge
jura_reset_info{reason="core_usb_uart"} 1
# HELP jura_boot_count Times this board has come up since it was last fully power-cycled (persists across software/watchdog resets).
# TYPE jura_boot_count counter
jura_boot_count 7
# HELP jura_ota_state OTA image state of the slot otadata selects (jura_ota_slot is the one actually running): 0 = new, 1 = pending_verify, 2 = valid, 3 = invalid (a trial boot in progress, one that never confirmed, or a deliberate revert), 4 = aborted, 5 = undefined, 6 = no_selection (nothing selected, e.g. after a USB flash), 7 = unreadable.
# TYPE jura_ota_state gauge
jura_ota_state 2
# HELP jura_ota_slot Which OTA app partition this image is running from: 0 = ota_0, 1 = ota_1.
# TYPE jura_ota_slot gauge
jura_ota_slot 1
# HELP jura_heap_bytes Heap usage across all allocator regions.
# TYPE jura_heap_bytes gauge
jura_heap_bytes{state="used"} 32768
jura_heap_bytes{state="total"} 131072
# HELP jura_flash_capacity_bytes SPI flash size as recorded in the flashed bootloader header; every flash access is bounds-checked against it.
# TYPE jura_flash_capacity_bytes gauge
jura_flash_capacity_bytes 8388608
# HELP jura_history_health Whether the on-flash brew history is usable: 0 = disabled (no usable stats partition), 1 = ok, 2 = faulted (consecutive flash errors).
# TYPE jura_history_health gauge
jura_history_health 1
# HELP jura_stats_pushes_total Records written to the on-flash history rings since boot, by ring.
# TYPE jura_stats_pushes_total counter
jura_stats_pushes_total{ring="hourly"} 26
jura_stats_pushes_total{ring="baseline"} 2
jura_stats_pushes_total{ring="events"} 9
# HELP jura_stats_push_errors_total Records that failed to reach a history ring, by reason; reason="corrupted" is corruption that survived the storage layer's own repair pass.
# TYPE jura_stats_push_errors_total counter
jura_stats_push_errors_total{reason="encode"} 0
jura_stats_push_errors_total{reason="storage"} 1
jura_stats_push_errors_total{reason="full"} 0
jura_stats_push_errors_total{reason="corrupted"} 0
jura_stats_push_errors_total{reason="too_big"} 0
jura_stats_push_errors_total{reason="other"} 0
# HELP jura_stats_items_replayed Records read back out of the history rings at boot and folded into the aggregates.
# TYPE jura_stats_items_replayed counter
jura_stats_items_replayed 4218
# HELP jura_stats_items_corrupt Stored items the boot replay could not decode into a record, and skipped.
# TYPE jura_stats_items_corrupt counter
jura_stats_items_corrupt 2
# HELP jura_stats_replay_seconds Seconds the boot replay of the history rings took.
# TYPE jura_stats_replay_seconds gauge
jura_stats_replay_seconds 1.407
# HELP jura_time_synced Whether the wall clock has been set, from SNTP or from an RTC anchor that survived a soft reset; 1 = the device knows the time.
# TYPE jura_time_synced gauge
jura_time_synced 1
# HELP jura_clock_last_sync_age_seconds Seconds since the wall clock was last set from the network.
# TYPE jura_clock_last_sync_age_seconds gauge
jura_clock_last_sync_age_seconds 1800
# HELP jura_ipv6_router_advertisements_total IPv6 router advertisements received on the Wi-Fi station since boot, by router lifetime; lifetime="zero" withdraws the router as default gateway.
# TYPE jura_ipv6_router_advertisements_total counter
jura_ipv6_router_advertisements_total{lifetime="zero"} 1
jura_ipv6_router_advertisements_total{lifetime="nonzero"} 14
# HELP jura_ipv6_global_address Whether the Wi-Fi station has a global IPv6 address.
# TYPE jura_ipv6_global_address gauge
jura_ipv6_global_address 1
# HELP jura_ipv6_default_route Whether the Wi-Fi station has an IPv6 default route; 0 next to a global address means hosts on other subnets cannot reach it over IPv6 (a stack bug unless a lifetime="zero" advertisement withdrew it).
# TYPE jura_ipv6_default_route gauge
jura_ipv6_default_route 0
# HELP jura_wifi_info The Wi-Fi station's association: SSID, access point BSSID, channel, the station's MAC and its IPv6 link-local address; always 1, absent while the link is down.
# TYPE jura_wifi_info gauge
jura_wifi_info{ssid="coffee net",bssid="02:11:22:33:44:55",channel="6",mac="40:4c:ca:01:02:03",ipv6_link_local="fe80::424c:caff:fe01:203"} 1
# HELP jura_wifi_rssi_dbm Signal strength of the Wi-Fi station link in dBm, sampled every 5 s; absent while the link is down.
# TYPE jura_wifi_rssi_dbm gauge
jura_wifi_rssi_dbm -61
# HELP jura_ipv4_info The Wi-Fi station's DHCPv4 lease: address, prefix length, gateway and DNS servers (comma-separated); always 1, absent without a lease.
# TYPE jura_ipv4_info gauge
jura_ipv4_info{address="192.168.1.42",prefix="24",gateway="192.168.1.1",dns="192.168.1.1,9.9.9.9"} 1
# HELP jura_ipv6_info The Wi-Fi station's SLAAC configuration: global address, prefix length, default router and DNS servers (comma-separated); always 1, absent without a global address.
# TYPE jura_ipv6_info gauge
jura_ipv6_info{address="2001:db8:0:1:424c:caff:fe01:203",prefix="64",gateway="",dns=""} 1
# HELP jura_brewing Whether a brew is actively dispensing right now, from the machine's progress characteristic (see the brewing screen).
# TYPE jura_brewing gauge
jura_brewing 1
# HELP jura_last_brew_duration_seconds How long the most recently completed brew took.
# TYPE jura_last_brew_duration_seconds gauge
jura_last_brew_duration_seconds 23
# HELP jura_care_programme The care programme the machine is running right now (descale or clean) and the step it is in; always 1.
# TYPE jura_care_programme gauge
jura_care_programme{kind="descaling",step="empty the tray, refill the tank"} 1
# HELP jura_brew_aborted_total Brews watched starting that then ended without ever completing, since boot; a brew in flight when the link dropped is not counted, since it may have finished unobserved.
# TYPE jura_brew_aborted_total counter
jura_brew_aborted_total 2
# HELP jura_brews_today Brews so far in the current local day, as counted on the device.
# TYPE jura_brews_today gauge
jura_brews_today 6
# HELP jura_brews_this_week Brews so far in the current ISO week (local, Monday-based).
# TYPE jura_brews_this_week gauge
jura_brews_this_week 31
# HELP jura_brew_volume_ml_today Millilitres dispensed by the brews measured so far in the current local day; a lower bound, for jura_brew_volume_ml_total's reason.
# TYPE jura_brew_volume_ml_today gauge
jura_brew_volume_ml_today 640
# HELP jura_brew_streak_days Consecutive local days with at least one brew: the run ending today, and the longest ever seen.
# TYPE jura_brew_streak_days gauge
jura_brew_streak_days{kind="current"} 4
jura_brew_streak_days{kind="longest"} 12
# HELP jura_history_gap_hours_today Hours of the current local day that overlap an outage; the brew windows above are lower bounds while this is non-zero.
# TYPE jura_history_gap_hours_today gauge
jura_history_gap_hours_today 2
# HELP jura_history_epoch_uncertain Whether the counters discontinued today (machine swapped or reset) or a bucket was refused as implausible; 1 = the recent windows are not trustworthy.
# TYPE jura_history_epoch_uncertain gauge
jura_history_epoch_uncertain 0
# HELP jura_brew_events_total Brews counted since boot by how they were learned: source="live" watched happening on the machine's progress characteristic, source="synthetic" reconciled out of a counter delta afterwards.
# TYPE jura_brew_events_total counter
jura_brew_events_total{source="live"} 214
jura_brew_events_total{source="synthetic"} 17
# HELP jura_brew_volume_ml_total Millilitres dispensed by the brews that were measured; a lower bound, since the brews reconciled out of the counters (jura_brew_events_total{source="synthetic"}) measured nothing.
# TYPE jura_brew_volume_ml_total counter
jura_brew_volume_ml_total 21450
# HELP jura_brew_live_excess_total Brews watched happening that the machine's own counters never accounted for; non-zero means the live observation and the counters disagree.
# TYPE jura_brew_live_excess_total counter
jura_brew_live_excess_total 1
# HELP jura_cups_since_care Cups brewed since each maintenance counter last moved.
# TYPE jura_cups_since_care gauge
jura_cups_since_care{kind="cleaning"} 140
jura_cups_since_care{kind="descaling"} 1204
# HELP jura_brews_total Lifetime brew counter per product, as reported by the machine.
# TYPE jura_brews_total counter
jura_brews_total{code="0x01",product="ristretto"} 12
jura_brews_total{code="0x02",product="espresso"} 400
jura_brews_total{code="0x2c",product="unknown"} 3
# HELP jura_machine_total_counter Lifetime total counter reported by the machine (statistics block 0).
# TYPE jura_machine_total_counter counter
jura_machine_total_counter 1234
# HELP jura_ble_last_success_age_seconds Seconds since the last successful BLE counter refresh.
# TYPE jura_ble_last_success_age_seconds gauge
jura_ble_last_success_age_seconds 42
# HELP jura_care_total Maintenance operations counter, as reported by the machine.
# TYPE jura_care_total counter
jura_care_total{kind="cleaning"} 1
jura_care_total{kind="filter_change"} 2
jura_care_total{kind="descaling"} 3
jura_care_total{kind="cappuccino_rinse"} 4
jura_care_total{kind="coffee_rinse"} 5
jura_care_total{kind="cappuccino_clean"} 6
# HELP jura_care_wear_percent Service interval used up, 100 = due.
# TYPE jura_care_wear_percent gauge
jura_care_wear_percent{kind="cleaning"} 100
jura_care_wear_percent{kind="filter_change"} 100
jura_care_wear_percent{kind="descaling"} 100
# HELP jura_alert Machine alert reported by the machine; 1 = active.
# TYPE jura_alert gauge
jura_alert{alert="insert_tray"} 0
jura_alert{alert="fill_water"} 1
jura_alert{alert="empty_grounds"} 0
jura_alert{alert="empty_tray"} 0
jura_alert{alert="insert_coffee_bin"} 0
jura_alert{alert="outlet_missing"} 0
jura_alert{alert="rear_cover_missing"} 0
jura_alert{alert="fill_system"} 0
jura_alert{alert="no_beans"} 0
jura_alert{alert="no_milk_sensor"} 0
jura_alert{alert="error_milk_sensor"} 0
jura_alert{alert="no_signal_milk_sensor"} 0
jura_alert{alert="please_wait"} 0
jura_alert{alert="close_powder_cover"} 0
jura_alert{alert="fill_powder"} 0
jura_alert{alert="not_enough_powder"} 0
jura_alert{alert="periphery_alert"} 0
jura_alert{alert="powder_product"} 0
jura_alert{alert="program_mode"} 0
jura_alert{alert="error_status"} 0
jura_alert{alert="filter_alert"} 0
jura_alert{alert="decalc_alert"} 0
jura_alert{alert="cleaning_alert"} 0
jura_alert{alert="cappu_rinse_alert"} 0
jura_alert{alert="close_tap"} 0
jura_alert{alert="cappu_clean_alert"} 0
jura_alert{alert="switchoff_delay_active"} 0
jura_alert{alert="bit_63"} 1
# HELP jura_state Transient machine state reported by the machine; 1 = active.
# TYPE jura_state gauge
jura_state{state="milk_alert"} 0
jura_state{state="system_filling"} 0
jura_state{state="welcome"} 0
jura_state{state="heating_up"} 0
jura_state{state="coffee_ready"} 1
jura_state{state="coffee_rinsing"} 0
jura_state{state="ventilation_closed"} 0
jura_state{state="system_emptying"} 0
jura_state{state="remove_water_tank"} 0
jura_state{state="press_rinse"} 0
jura_state{state="goodbye"} 0
jura_state{state="enjoy_product"} 0
jura_state{state="energy_save"} 0
jura_state{state="active_rf_filter"} 0
jura_state{state="remote_screen"} 0
jura_state{state="locked_keys"} 0
jura_state{state="info_cappu_clean"} 0
jura_state{state="info_coffee_clean"} 0
jura_state{state="info_decalc"} 0
jura_state{state="info_filter_used_up"} 0
jura_state{state="steam_ready"} 0
# HELP jura_ble_rounds_total BLE statistics refreshes by outcome since boot.
# TYPE jura_ble_rounds_total counter
jura_ble_rounds_total{result="ok"} 11
jura_ble_rounds_total{result="failed"} 2
# HELP jura_stats_refreshes_total Statistics refreshes started, by what scheduled them.
# TYPE jura_stats_refreshes_total counter
jura_stats_refreshes_total{trigger="initial"} 1
jura_stats_refreshes_total{trigger="interval"} 8
jura_stats_refreshes_total{trigger="event"} 5
# HELP jura_stats_rejected_total Statistics reads discarded before publishing, by reason.
# TYPE jura_stats_rejected_total counter
jura_stats_rejected_total{reason="length"} 3
jura_stats_rejected_total{reason="timeout"} 1
jura_stats_rejected_total{reason="sanity"} 0
# HELP jura_ble_connected Whether the BLE session to the machine's dongle is currently established.
# TYPE jura_ble_connected gauge
jura_ble_connected 1
# HELP jura_ble_disconnects_total BLE sessions that ended since boot.
# TYPE jura_ble_disconnects_total counter
jura_ble_disconnects_total 1
# HELP jura_machine_info Machine identity reported by the dongle; always 1.
# TYPE jura_machine_info gauge
jura_machine_info{article="15154",machine="3",serial="4242",address="11:22:33:44:55:66"} 1
"##;

    const GOLDEN_EMPTY: &str = r##"# HELP jura_reset_info The reason the board most recently came up; always 1.
# TYPE jura_reset_info gauge
jura_reset_info{reason="chip_power_on"} 1
# HELP jura_boot_count Times this board has come up since it was last fully power-cycled (persists across software/watchdog resets).
# TYPE jura_boot_count counter
jura_boot_count 1
# HELP jura_ota_state OTA image state of the slot otadata selects (jura_ota_slot is the one actually running): 0 = new, 1 = pending_verify, 2 = valid, 3 = invalid (a trial boot in progress, one that never confirmed, or a deliberate revert), 4 = aborted, 5 = undefined, 6 = no_selection (nothing selected, e.g. after a USB flash), 7 = unreadable.
# TYPE jura_ota_state gauge
jura_ota_state 6
# HELP jura_heap_bytes Heap usage across all allocator regions.
# TYPE jura_heap_bytes gauge
jura_heap_bytes{state="used"} 0
jura_heap_bytes{state="total"} 0
# HELP jura_flash_capacity_bytes SPI flash size as recorded in the flashed bootloader header; every flash access is bounds-checked against it.
# TYPE jura_flash_capacity_bytes gauge
jura_flash_capacity_bytes 0
# HELP jura_history_health Whether the on-flash brew history is usable: 0 = disabled (no usable stats partition), 1 = ok, 2 = faulted (consecutive flash errors).
# TYPE jura_history_health gauge
jura_history_health 0
# HELP jura_stats_pushes_total Records written to the on-flash history rings since boot, by ring.
# TYPE jura_stats_pushes_total counter
jura_stats_pushes_total{ring="hourly"} 0
jura_stats_pushes_total{ring="baseline"} 0
jura_stats_pushes_total{ring="events"} 0
# HELP jura_stats_push_errors_total Records that failed to reach a history ring, by reason; reason="corrupted" is corruption that survived the storage layer's own repair pass.
# TYPE jura_stats_push_errors_total counter
jura_stats_push_errors_total{reason="encode"} 0
jura_stats_push_errors_total{reason="storage"} 0
jura_stats_push_errors_total{reason="full"} 0
jura_stats_push_errors_total{reason="corrupted"} 0
jura_stats_push_errors_total{reason="too_big"} 0
jura_stats_push_errors_total{reason="other"} 0
# HELP jura_time_synced Whether the wall clock has been set, from SNTP or from an RTC anchor that survived a soft reset; 1 = the device knows the time.
# TYPE jura_time_synced gauge
jura_time_synced 0
# HELP jura_ipv6_router_advertisements_total IPv6 router advertisements received on the Wi-Fi station since boot, by router lifetime; lifetime="zero" withdraws the router as default gateway.
# TYPE jura_ipv6_router_advertisements_total counter
jura_ipv6_router_advertisements_total{lifetime="zero"} 0
jura_ipv6_router_advertisements_total{lifetime="nonzero"} 0
# HELP jura_ipv6_global_address Whether the Wi-Fi station has a global IPv6 address.
# TYPE jura_ipv6_global_address gauge
jura_ipv6_global_address 0
# HELP jura_ipv6_default_route Whether the Wi-Fi station has an IPv6 default route; 0 next to a global address means hosts on other subnets cannot reach it over IPv6 (a stack bug unless a lifetime="zero" advertisement withdrew it).
# TYPE jura_ipv6_default_route gauge
jura_ipv6_default_route 0
# HELP jura_brewing Whether a brew is actively dispensing right now, from the machine's progress characteristic (see the brewing screen).
# TYPE jura_brewing gauge
jura_brewing 0
# HELP jura_brew_aborted_total Brews watched starting that then ended without ever completing, since boot; a brew in flight when the link dropped is not counted, since it may have finished unobserved.
# TYPE jura_brew_aborted_total counter
jura_brew_aborted_total 0
# HELP jura_ble_rounds_total BLE statistics refreshes by outcome since boot.
# TYPE jura_ble_rounds_total counter
jura_ble_rounds_total{result="ok"} 0
jura_ble_rounds_total{result="failed"} 0
# HELP jura_stats_refreshes_total Statistics refreshes started, by what scheduled them.
# TYPE jura_stats_refreshes_total counter
jura_stats_refreshes_total{trigger="initial"} 0
jura_stats_refreshes_total{trigger="interval"} 0
jura_stats_refreshes_total{trigger="event"} 0
# HELP jura_stats_rejected_total Statistics reads discarded before publishing, by reason.
# TYPE jura_stats_rejected_total counter
jura_stats_rejected_total{reason="length"} 0
jura_stats_rejected_total{reason="timeout"} 0
jura_stats_rejected_total{reason="sanity"} 0
# HELP jura_ble_connected Whether the BLE session to the machine's dongle is currently established.
# TYPE jura_ble_connected gauge
jura_ble_connected 0
# HELP jura_ble_disconnects_total BLE sessions that ended since boot.
# TYPE jura_ble_disconnects_total counter
jura_ble_disconnects_total 0
"##;
}
