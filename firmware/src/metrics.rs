//! Shared counter snapshot and its Prometheus text rendering.
//!
//! The BLE polling loop in `src/bin/main.rs` owns the data; the HTTP server in
//! [`crate::http`] only reads it. The two live on the same executor but in
//! different tasks, so the snapshot goes through a
//! [`critical_section::Mutex<RefCell<..>>`]: the BLE side calls [`publish`] /
//! [`record_round`], the HTTP side calls [`render`], and neither can observe a
//! half-updated snapshot.
//!
//! Critical sections are kept as short as possible: [`render`] clones the
//! snapshot out (a bit over half a kilobyte) and formats it with interrupts
//! enabled again, rather than formatting a few kilobytes of text with
//! interrupts masked.
//!
//! # Exposed metrics
//!
//! ```text
//! jura_brews_total{code="0x02",product="espresso"}    counter
//! jura_machine_total_counter                          counter, machine block 0
//! jura_care_total{kind="descaling"}                   counter, maintenance ops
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
//! jura_heap_bytes{state="used"|"total"}               gauge, allocator usage
//! ```
//!
//! The last three are boot/allocator diagnostics rather than anything about
//! the coffee machine, so unlike the machine-derived series above they are
//! always present, from the very first scrape.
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

use core::cell::RefCell;
use core::fmt::Write as _;

use critical_section::Mutex;
use defmt::warn;
use embassy_time::Instant;
use esp_hal::rtc_cntl::{SocResetReason, reset_reason};
use esp_hal::system::Cpu;
use heapless::{String, Vec};
use jura_protocol as jura;
use portable_atomic::{AtomicU32, Ordering};

/// How many per-product counters a snapshot can hold. Product codes are `u8`
/// and the observed EF562 blob has far fewer set slots than this.
pub const MAX_COUNTERS: usize = 64;

/// Capacity of the sanitized product label buffer.
const MAX_LABEL: usize = 40;

/// Label value used for product codes this firmware has no name for.
const UNKNOWN_PRODUCT: &str = "unknown";

/// Largest plausible increase of a single product counter between two
/// refreshes. A minute of brewing cannot move a counter by hundreds, so a
/// bigger jump is a misparsed blob rather than a busy morning.
const MAX_COUNTER_JUMP: u32 = 500;

/// How many snapshots in a row [`publish`] may reject before it gives up and
/// takes the next one regardless. Without this, a genuine discontinuity — the
/// machine swapped for a loaner, or its counters reset — would wedge the
/// metrics on the old machine's values forever.
const MAX_CONSECUTIVE_REJECTS: u32 = 3;

/// Why a statistics read was thrown away instead of published.
///
/// Exposed as `jura_stats_rejected_total{reason=..}`: the dongle answers a new
/// query with the previous one's response often enough that the discard rate
/// is worth watching.
/// The discriminants index [`Snapshot::rejected`], so they are spelled out.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Rejected {
    /// The decoded blob does not have the shape of the query that was sent —
    /// typically the other query's response arriving one command late. Named
    /// `length` on the wire for continuity: the check used to be a length
    /// comparison, before the machine turned out to answer both queries with
    /// the same fixed-size buffer (see `jura::stats::classify`).
    Length = 0,
    /// The command characteristic never reported completion in time.
    Timeout = 1,
    /// The counters parsed, but moved in a way a coffee machine cannot.
    Sanity = 2,
}

impl Rejected {
    /// Every reason, in [`Snapshot::rejected`] order.
    const ALL: [Self; 3] = [Self::Length, Self::Timeout, Self::Sanity];

    /// Prometheus label value.
    fn as_str(self) -> &'static str {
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
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Trigger {
    /// The first lifetime / maintenance query of a session, run as soon as the
    /// link is up.
    Initial = 0,
    /// The background cadence (`BACKGROUND_STATS_INTERVAL`, or the
    /// maintenance fallback that rides on it).
    Interval = 1,
    /// An alert-bitfield edge said the counters just moved (see
    /// [`jura::status::BREW_EVENT_BITS`] / [`jura::status::CARE_EVENT_BITS`]).
    Event = 2,
}

impl Trigger {
    /// Every trigger, in [`Snapshot::refreshes`] order.
    const ALL: [Self; 3] = [Self::Initial, Self::Interval, Self::Event];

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
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MachineId {
    /// JURA article number (15154 = X6 / EF562 family).
    pub article: u16,
    /// Machine number.
    pub machine: u16,
    /// Serial number.
    pub serial: u16,
    /// The dongle's BLE (MAC) address, in the wire (little-endian) byte order
    /// as `main.rs` reads it off `BdAddr`. [`render_into`] reverses it back
    /// to the conventional big-endian display order when formatting.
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

/// Everything `/metrics` can report about the machine and the BLE link.
#[derive(Clone)]
pub struct Snapshot {
    /// The machine's own total counter (statistics block 0).
    pub total: Option<u32>,
    /// Per-product lifetime counters as `(product code, count)`, block 0
    /// excluded. Ordered by product code, as the machine reports them.
    pub counters: Vec<(u8, u32), MAX_COUNTERS>,
    /// Maintenance counters in [`jura::stats::MAINTENANCE_KINDS`] order;
    /// `None` until the first successful maintenance read.
    pub care: Option<[u16; 6]>,
    /// Machine alert bitfield (bit `i` = alert `i` of
    /// [`jura::status::alert_ef562`]); `None` until the first successful status
    /// read.
    pub alerts: Option<u64>,
    /// Machine identity, once an advertisement or About read provided it.
    pub machine: Option<MachineId>,
    /// When the counters were last refreshed; `None` until the first success.
    pub last_success: Option<Instant>,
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
    /// Consecutive [`publish`] calls turned away by the sanity window; reset
    /// on any accepted snapshot. See [`MAX_CONSECUTIVE_REJECTS`].
    sanity_rejects: u32,
}

impl Snapshot {
    /// An empty snapshot: nothing polled yet, no session, no rounds counted.
    const fn new() -> Self {
        Self {
            total: None,
            counters: Vec::new(),
            care: None,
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
}

impl Default for Snapshot {
    fn default() -> Self {
        Self::new()
    }
}

static SNAPSHOT: Mutex<RefCell<Snapshot>> = Mutex::new(RefCell::new(Snapshot::new()));

/// A counter movement no coffee machine can produce, i.e. evidence that the
/// blob behind a candidate snapshot was not what it claimed to be.
struct Anomaly {
    /// What is wrong, as a log fragment ("went backwards", ...).
    what: &'static str,
    /// Product code it was seen on (0 = the machine's total block).
    code: u8,
    prev: u32,
    now: u32,
}

/// Checks a candidate snapshot against what is already published.
///
/// Defence in depth behind the length validation in
/// [`jura_protocol::stats`]: a blob of the right *shape* that still decodes to
/// the wrong thing (a future firmware revision reordering blocks, a partial
/// read that happens to land on a block boundary) shows up here, because
/// lifetime counters only ever climb, and slowly.
fn anomaly(snapshot: &Snapshot, total: Option<u32>, fresh: &[(u8, u32)]) -> Option<Anomaly> {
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

/// Replaces the stored counters with a freshly read set and marks the data as
/// current, unless the new set fails the sanity window; returns whether it was
/// accepted.
///
/// `counters` is expected to be [`jura_protocol::stats::counters`]'s output:
/// block 0 is the machine's total, blocks 1.. are per-product counters. Any
/// counter beyond [`MAX_COUNTERS`] is dropped (with a warning) rather than
/// growing the snapshot.
///
/// A rejected snapshot leaves every published value untouched and counts one
/// `jura_stats_rejected_total{reason="sanity"}`; see [`anomaly`] and
/// [`MAX_CONSECUTIVE_REJECTS`].
///
/// `machine` only overwrites the stored identity when it is `Some`, so a round
/// that could not read it keeps whatever an earlier round learned.
///
/// This does not touch the round counters; call [`record_round`] for those.
#[must_use = "a rejected snapshot must not be counted as a successful refresh"]
pub fn publish<I>(counters: I, machine: Option<MachineId>, at: Instant) -> bool
where
    I: Iterator<Item = (u8, u32)>,
{
    // Built outside the critical section: the iterator is the caller's parser
    // running over a 192-byte blob, which has no business holding interrupts.
    let mut total = None;
    let mut fresh: Vec<(u8, u32), MAX_COUNTERS> = Vec::new();
    let mut dropped = 0u32;
    for (code, count) in counters {
        if code == 0 {
            total = Some(count);
        } else if fresh.push((code, count)).is_err() {
            dropped += 1;
        }
    }
    if dropped > 0 {
        warn!(
            "metrics: dropped {=u32} counters, snapshot holds at most {}",
            dropped, MAX_COUNTERS
        );
    }

    let (anomaly, accepted) = critical_section::with(|cs| {
        let mut snapshot = SNAPSHOT.borrow_ref_mut(cs);
        let anomaly = anomaly(&snapshot, total, &fresh);

        // The escape hatch: once the window has turned down this many
        // snapshots in a row, believe the machine rather than the window.
        if anomaly.is_some() && snapshot.sanity_rejects < MAX_CONSECUTIVE_REJECTS {
            snapshot.sanity_rejects += 1;
            let slot = Rejected::Sanity as usize;
            snapshot.rejected[slot] = snapshot.rejected[slot].saturating_add(1);
            return (anomaly, false);
        }

        snapshot.sanity_rejects = 0;
        snapshot.total = total;
        snapshot.counters = fresh;
        if machine.is_some() {
            snapshot.machine = machine;
        }
        snapshot.last_success = Some(at);
        (anomaly, true)
    });

    if let Some(a) = anomaly {
        if accepted {
            warn!(
                "metrics: counter 0x{=u8:02x} {} ({=u32} -> {=u32}) for the {}th time, taking it \
                 (machine reset or swapped?)",
                a.code,
                a.what,
                a.prev,
                a.now,
                MAX_CONSECUTIVE_REJECTS + 1
            );
        } else {
            warn!(
                "metrics: counter 0x{=u8:02x} {} ({=u32} -> {=u32}), keeping the previous \
                 snapshot",
                a.code, a.what, a.prev, a.now
            );
        }
    }
    accepted
}

/// Stores freshly read maintenance counters.
///
/// Separate from [`publish`] so a round whose maintenance query fails still
/// delivers its product counters (and vice versa keeps the last good care
/// values).
pub fn publish_care(values: [u16; 6]) {
    critical_section::with(|cs| {
        SNAPSHOT.borrow_ref_mut(cs).care = Some(values);
    });
}

/// Counts one statistics read thrown away before it reached the snapshot.
pub fn record_rejected(reason: Rejected) {
    critical_section::with(|cs| {
        let mut snapshot = SNAPSHOT.borrow_ref_mut(cs);
        let slot = reason as usize;
        snapshot.rejected[slot] = snapshot.rejected[slot].saturating_add(1);
    });
}

/// Counts one statistics refresh as it starts, by what scheduled it.
///
/// Deliberately not an outcome: pair it with
/// `jura_ble_rounds_total{result=..}` (or `jura_stats_rejected_total`) to see
/// how the event-triggered refreshes fare against the background ones.
pub fn record_refresh(trigger: Trigger) {
    critical_section::with(|cs| {
        let mut snapshot = SNAPSHOT.borrow_ref_mut(cs);
        let slot = trigger as usize;
        snapshot.refreshes[slot] = snapshot.refreshes[slot].saturating_add(1);
    });
}

/// Stores a freshly read alert bitmask (see
/// [`jura_protocol::status::alert_mask`]).
///
/// Separate from [`publish`] / [`publish_care`] for the same reason: the status
/// read is its own GATT round trip, so a failure there must not blank the
/// counters, and a stats failure must not blank the alerts.
pub fn publish_alerts(mask: u64) {
    critical_section::with(|cs| {
        SNAPSHOT.borrow_ref_mut(cs).alerts = Some(mask);
    });
}

/// Counts one statistics refresh as succeeded or failed.
///
/// The BLE session is long-lived and refreshes the counters periodically, so
/// this is called once per completed refresh — plus once with `false` whenever
/// an attempt produced no refresh at all (no dongle found, connect or GATT
/// setup failure, or a session that died before its first refresh).
pub fn record_round(ok: bool) {
    critical_section::with(|cs| {
        let mut snapshot = SNAPSHOT.borrow_ref_mut(cs);
        if ok {
            snapshot.rounds_ok = snapshot.rounds_ok.saturating_add(1);
        } else {
            snapshot.rounds_failed = snapshot.rounds_failed.saturating_add(1);
        }
    });
}

/// Records whether the BLE session to the dongle is currently established.
///
/// Going from connected to disconnected also counts one ended session, so
/// `jura_ble_disconnects_total` measures link stability on its own: a session
/// that held for an hour and then dropped counts one disconnect and no failed
/// refresh.
pub fn set_connected(connected: bool) {
    critical_section::with(|cs| {
        let mut snapshot = SNAPSHOT.borrow_ref_mut(cs);
        if snapshot.connected && !connected {
            snapshot.disconnects = snapshot.disconnects.saturating_add(1);
        }
        snapshot.connected = connected;
    });
}

/// Returns a copy of the current snapshot.
pub fn snapshot() -> Snapshot {
    critical_section::with(|cs| SNAPSHOT.borrow_ref(cs).clone())
}

/// How many times this board has come up. Lives in RTC-fast memory with the
/// `persistent` attribute, which — unlike the rest of RAM — is only zeroed on
/// a genuine power-on reset, not on a software or watchdog reset (see
/// `esp_hal::ram`'s docs). `Ordering::Relaxed` throughout: this is a plain
/// counter with a single writer (whoever calls [`record_boot`], exactly once,
/// very early in `main()`), not a synchronization point for anything else.
///
/// `esp_hal::Persistable` (required by `#[esp_hal::ram(unstable(persistent))]`)
/// is implemented for `portable_atomic`'s atomics, not `core::sync::atomic`'s
/// — hence the `portable_atomic` import instead of the usual `core` one.
///
/// Only meaningful when [`BOOT_COUNT_MAGIC`] holds [`BOOT_MAGIC`]; see
/// [`record_boot`].
#[esp_hal::ram(unstable(rtc_fast, persistent))]
static BOOT_COUNT: AtomicU32 = AtomicU32::new(0);

/// Validity tag for [`BOOT_COUNT`]. `persistent` means "not zeroed on a
/// software reset" — it does *not* mean "initialised": on the very first boot
/// after a flash, the region holds whatever the previous firmware (or the
/// bootloader) left there, and the zero-initialisation only happens on a
/// genuine power-on reset. Observed on 2026-08-06: `jura_boot_count
/// 1557600267` on a `core_usb_uart` reset. esp-hal's own docs call for pairing
/// `persistent` data with a validity check, which is what this is.
#[esp_hal::ram(unstable(rtc_fast, persistent))]
static BOOT_COUNT_MAGIC: AtomicU32 = AtomicU32::new(0);

/// The value [`BOOT_COUNT_MAGIC`] holds once [`BOOT_COUNT`] is known good.
const BOOT_MAGIC: u32 = 0xC0FF_EE32;

/// Increments and returns the persistent boot counter (see [`BOOT_COUNT`]).
/// Call exactly once, early in `main()`.
///
/// Restarts the count from 1 whenever the RTC-RAM contents cannot be trusted
/// (see [`BOOT_COUNT_MAGIC`]) — a lost count across a reflash is the honest
/// answer, and much better than a nine-digit one.
pub fn record_boot() -> u32 {
    if BOOT_COUNT_MAGIC.load(Ordering::Relaxed) != BOOT_MAGIC {
        BOOT_COUNT.store(0, Ordering::Relaxed);
        BOOT_COUNT_MAGIC.store(BOOT_MAGIC, Ordering::Relaxed);
    }
    BOOT_COUNT.fetch_add(1, Ordering::Relaxed) + 1
}

/// Label for `jura_reset_info{reason=..}`. `SocResetReason`'s variants are
/// chip-specific (this match covers exactly the esp32c6 set); a label rather
/// than `{:?}` because Prometheus label values want `snake_case`, not
/// `PascalCase`.
fn reset_reason_label(reason: SocResetReason) -> &'static str {
    use SocResetReason::*;
    match reason {
        ChipPowerOn => "chip_power_on",
        CoreSw => "core_sw",
        CoreDeepSleep => "core_deep_sleep",
        CoreSDIO => "core_sdio",
        CoreMwdt0 => "core_mwdt0",
        CoreMwdt1 => "core_mwdt1",
        CoreRtcWdt => "core_rtc_wdt",
        Cpu0Mwdt0 => "cpu0_mwdt0",
        Cpu0Sw => "cpu0_sw",
        Cpu0RtcWdt => "cpu0_rtc_wdt",
        SysBrownOut => "sys_brown_out",
        SysRtcWdt => "sys_rtc_wdt",
        Cpu0Mwdt1 => "cpu0_mwdt1",
        SysSuperWdt => "sys_super_wdt",
        CoreEfuseCrc => "core_efuse_crc",
        CoreUsbUart => "core_usb_uart",
        CoreUsbJtag => "core_usb_jtag",
        Cpu0JtagCpu => "cpu0_jtag_cpu",
    }
}

/// Renders the current snapshot as Prometheus text format v0.0.4 into `buf`,
/// returning how many bytes were written.
///
/// The body is truncated (with a warning) if `buf` is too small; see
/// [`crate::http`] for the buffer this is called with.
pub fn render(buf: &mut [u8]) -> usize {
    let snapshot = snapshot();
    let mut out = BufWriter::new(buf);
    render_into(&mut out, &snapshot);

    if out.overflowed {
        warn!(
            "metrics: response truncated at {} bytes, grow the body buffer",
            out.len
        );
    }
    out.finish()
}

/// Formats `snapshot` into `out`. Write errors are the buffer running out of
/// room, which [`BufWriter`] already latches, so they are ignored here.
fn render_into(out: &mut BufWriter<'_>, snapshot: &Snapshot) {
    // Boot/allocator diagnostics: unlike everything below, these do not
    // depend on ever having talked to the coffee machine, so they render
    // unconditionally from the very first scrape.
    let reason_label = reset_reason(Cpu::ProCpu)
        .map(reset_reason_label)
        .unwrap_or("unknown");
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
    let _ = writeln!(
        out,
        "jura_boot_count {}",
        BOOT_COUNT.load(Ordering::Relaxed)
    );

    let heap = esp_alloc::HEAP.stats();
    let _ = out.write_str(
        "# HELP jura_heap_bytes Heap usage across all allocator regions.\n\
         # TYPE jura_heap_bytes gauge\n",
    );
    let _ = writeln!(
        out,
        "jura_heap_bytes{{state=\"used\"}} {}",
        heap.current_usage
    );
    let _ = writeln!(out, "jura_heap_bytes{{state=\"total\"}} {}", heap.size);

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
            last_success.elapsed().as_secs()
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

/// Product name for `code`, lowercased and snake_cased for use as a label
/// value: runs of non-alphanumeric ASCII collapse into a single `_`, and
/// leading/trailing separators are dropped. `"Hotwater Portion (Green tea)"`
/// becomes `"hotwater_portion_green_tea"`.
///
/// Codes with no known name render as [`UNKNOWN_PRODUCT`], so a label is always
/// present and the series stays stable if a name is added later.
fn product_label(code: u8) -> String<MAX_LABEL> {
    let mut label = String::new();

    let Some(name) = jura::stats::product_name_ef562(code) else {
        // Cannot overflow: UNKNOWN_PRODUCT is far shorter than MAX_LABEL.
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
struct BufWriter<'a> {
    buf: &'a mut [u8],
    /// Bytes written so far.
    len: usize,
    /// Set once a write did not fit.
    overflowed: bool,
}

impl<'a> BufWriter<'a> {
    fn new(buf: &'a mut [u8]) -> Self {
        Self {
            buf,
            len: 0,
            overflowed: false,
        }
    }

    /// Number of bytes to serve.
    ///
    /// A truncated body is cut back to the last complete line: `write!` emits a
    /// line in several fragments, so stopping wherever capacity ran out would
    /// leave a partial sample that no Prometheus parser accepts. Dropping the
    /// tail keeps the body a valid (if incomplete) exposition.
    fn finish(self) -> usize {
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
