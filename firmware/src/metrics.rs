//! Firmware side of the counter snapshot and its Prometheus rendering.
//!
//! The data model, the sanity window and the exposition format itself live in
//! [`coffee_core::snapshot`] and [`coffee_core::render`], where they are host-
//! testable. What stays here is everything that cannot leave the target: the
//! shared statics, the critical sections, the RTC-fast boot counter and the
//! chip-specific reset-reason mapping. The `Instant` → `Uptime` conversion at
//! the seam is [`crate::clock::uptime`], shared rather than duplicated: there
//! must be exactly one definition of what an uptime is.
//!
//! The BLE session ([`crate::ble`]) and the `sim` publisher write the data; the
//! HTTP server in [`crate::http`] only reads it. The two live on the same
//! executor but in different tasks, so the snapshot goes through a
//! [`critical_section::Mutex<RefCell<..>>`]: the BLE side calls [`publish`] /
//! [`record_round`], the HTTP side calls [`render`], and neither can observe a
//! half-updated snapshot.
//!
//! Critical sections are kept as short as possible: [`render`] clones the
//! snapshot out (a bit over half a kilobyte) and formats it with interrupts
//! enabled again, rather than formatting a few kilobytes of text with
//! interrupts masked. For the same reason [`publish`] parses its counters into
//! a [`Candidate`] *before* taking the lock.
//!
//! # The publish seam
//!
//! [`publish`] does three things:
//!
//! 1. It runs the sanity window.
//! 2. It classifies an accepted candidate as [`Accepted::Normal`] or
//!    [`Accepted::Discontinuity`]: the escape hatch firing is the machine-swap
//!    case, and a consumer that re-baselines needs to know.
//! 3. It bumps [`PUBLISHED`] itself, in its accepted branch, so no call site
//!    has to remember to signal.
//!
//! The watch carries `{generation, accepted}` rather than a bare notification,
//! so a consumer that wakes late can tell "the publish I was told about" from
//! "three newer ones landed while I was busy" — which is what makes folding a
//! publish into an aggregate idempotent by construction.
//!
//! See [`coffee_core::render`] for the list of exposed metrics and the rules
//! about which of them are always present.

use core::cell::RefCell;

use coffee_core::render::{BufWriter, Diagnostics, Ipv6, render_into};
use coffee_core::snapshot::Candidate;
use critical_section::Mutex;
use defmt::{info, warn};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::watch::{Receiver, Watch};
use embassy_time::Instant;
use esp_hal::rtc_cntl::{SocResetReason, reset_reason};
use esp_hal::system::Cpu;
use portable_atomic::{AtomicU32, Ordering};

use crate::clock::{self, uptime};
use crate::{ota, storage};

pub use coffee_core::snapshot::{Accepted, MAX_COUNTERS, MachineId, Rejected, Snapshot, Trigger};

static SNAPSHOT: Mutex<RefCell<Snapshot>> = Mutex::new(RefCell::new(Snapshot::new()));

/// Tracked receiver slots on [`PUBLISHED`]: one for the history task, one for
/// the display task, one spare.
const PUBLISHED_SLOTS: usize = 3;

/// Every accepted publish, in order.
///
/// A [`Watch`] rather than a `Signal` because the payload matters: see the
/// module docs on the generation counter.
static PUBLISHED: Watch<CriticalSectionRawMutex, Published, PUBLISHED_SLOTS> = Watch::new();

/// Accepted publishes since boot. Bumped inside [`publish`]'s accepted branch
/// and nowhere else, so it counts exactly the events [`PUBLISHED`] carries.
///
/// `Relaxed` throughout: there is one writer (the BLE loop, or the `sim`
/// publisher when no machine is in range), and readers only ever compare it
/// with a value that came out of the same watch.
static GENERATION: AtomicU32 = AtomicU32::new(0);

/// What [`PUBLISHED`] carries.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub struct Published {
    /// Accepted publishes since boot, this one included. Monotonic.
    pub generation: u32,
    /// Whether the new counters are comparable with the previous ones.
    pub accepted: Accepted,
}

/// Subscribes to accepted publishes. `None` once [`PUBLISHED_SLOTS`] receivers
/// exist.
pub fn published() -> Option<Receiver<'static, CriticalSectionRawMutex, Published, PUBLISHED_SLOTS>>
{
    PUBLISHED.receiver()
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
/// `jura_stats_rejected_total{reason="sanity"}`; see
/// [`coffee_core::snapshot::anomaly`] and
/// [`coffee_core::snapshot::MAX_CONSECUTIVE_REJECTS`].
///
/// `machine` only overwrites the stored identity when it is `Some`, so a round
/// that could not read it keeps whatever an earlier round learned.
///
/// This does not touch the round counters; call [`record_round`] for those.
///
/// Returns `None` if the candidate was turned away, otherwise how it relates to
/// the previous counters — and, in that case, signals [`PUBLISHED`] before
/// returning. See the module docs.
#[must_use = "a rejected snapshot must not be counted as a successful refresh"]
pub fn publish<I>(counters: I, machine: Option<MachineId>, at: Instant) -> Option<Accepted>
where
    I: Iterator<Item = (u8, u32)>,
{
    // Built outside the critical section: the iterator is the caller's parser
    // running over a 192-byte blob, which has no business holding interrupts.
    let candidate = Candidate::from_counters(counters);
    if candidate.dropped > 0 {
        warn!(
            "metrics: dropped {=u32} counters, snapshot holds at most {}",
            candidate.dropped, MAX_COUNTERS
        );
    }

    let verdict = critical_section::with(|cs| {
        SNAPSHOT
            .borrow_ref_mut(cs)
            .publish(candidate, machine, uptime(at))
    });

    if let Some(a) = verdict.anomaly {
        if verdict.accepted {
            warn!(
                "metrics: counter 0x{=u8:02x} {} ({=u32} -> {=u32}) for the {}th time, taking it \
                 (machine reset or swapped?)",
                a.code,
                a.what,
                a.prev,
                a.now,
                coffee_core::snapshot::MAX_CONSECUTIVE_REJECTS + 1
            );
        } else {
            warn!(
                "metrics: counter 0x{=u8:02x} {} ({=u32} -> {=u32}), keeping the previous \
                 snapshot",
                a.code, a.what, a.prev, a.now
            );
        }
    }

    let accepted = verdict.outcome()?;
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    PUBLISHED.sender().send(Published {
        generation,
        accepted,
    });
    Some(accepted)
}

/// Stores freshly read maintenance counters, read at `at`.
///
/// Separate from [`publish`] so a round whose maintenance query fails still
/// delivers its product counters (and vice versa keeps the last good care
/// values).
pub fn publish_care(values: [u16; 6], at: Instant) {
    critical_section::with(|cs| {
        SNAPSHOT.borrow_ref_mut(cs).record_care(values, uptime(at));
    });
}

/// Stores freshly read service-interval percentages, and logs them when they
/// moved.
pub fn publish_wear(wear: jura_protocol::stats::Wear) {
    let change = critical_section::with(|cs| SNAPSHOT.borrow_ref_mut(cs).record_wear(wear));
    if let Some(change) = change {
        info!(
            "[wear] {:?} -> {:?} at total {:?}",
            change.previous, change.wear, change.total
        );
    }
}

/// Counts one statistics read thrown away before it reached the snapshot.
pub fn record_rejected(reason: Rejected) {
    critical_section::with(|cs| SNAPSHOT.borrow_ref_mut(cs).record_rejected(reason));
}

/// Counts one statistics refresh as it starts, by what scheduled it.
///
/// Not an outcome: pair it with
/// `jura_ble_rounds_total{result=..}` (or `jura_stats_rejected_total`) to see
/// how the event-triggered refreshes fare against the background ones.
pub fn record_refresh(trigger: Trigger) {
    critical_section::with(|cs| SNAPSHOT.borrow_ref_mut(cs).record_refresh(trigger));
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
    critical_section::with(|cs| SNAPSHOT.borrow_ref_mut(cs).record_round(ok));
}

/// Records whether the BLE session to the dongle is currently established.
///
/// Going from connected to disconnected also counts one ended session, so
/// `jura_ble_disconnects_total` measures link stability on its own: a session
/// that held for an hour and then dropped counts one disconnect and no failed
/// refresh.
pub fn set_connected(connected: bool) {
    critical_section::with(|cs| SNAPSHOT.borrow_ref_mut(cs).set_connected(connected));
}

/// Returns a copy of the current snapshot.
pub fn snapshot() -> Snapshot {
    critical_section::with(|cs| SNAPSHOT.borrow_ref(cs).clone())
}

/// The persistent boot counter's current value, for the `boot_id` field of the
/// history's records.
pub fn boot_count() -> u32 {
    BOOT_COUNT.load(Ordering::Relaxed)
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
/// genuine power-on reset; a reflash followed by a `core_usb_uart` reset has
/// left a ten-digit count there. esp-hal's docs call for pairing `persistent`
/// data with a validity check, which is what this is.
#[esp_hal::ram(unstable(rtc_fast, persistent))]
static BOOT_COUNT_MAGIC: AtomicU32 = AtomicU32::new(0);

/// The value [`BOOT_COUNT_MAGIC`] holds once [`BOOT_COUNT`] is known good.
const BOOT_MAGIC: u32 = 0xC0FF_EE32;

/// Increments and returns the persistent boot counter (see [`BOOT_COUNT`]).
/// Call exactly once, early in `main()`.
///
/// Restarts the count from 1 whenever the RTC-RAM contents cannot be trusted
/// (see [`BOOT_COUNT_MAGIC`]), losing the count across a reflash.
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
///
/// This is why [`Diagnostics::reset_reason`] is a plain string: the type is an
/// esp-hal one, so the mapping cannot live in the core crate.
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

/// Why the board came up, as the raw code the record format's `0x05` section
/// carries — or `None` if the chip reported a reason this esp-hal build does not
/// name.
///
/// The discriminants of [`SocResetReason`] *are* the numbering, and they are the
/// chip's own (`ChipPowerOn` = 0x01, `CoreMwdt0` = 0x07, `CoreUsbUart` = 0x15,
/// …, all inside a `u8`), which is what makes them worth storing rather than the
/// label next door: a record written today stays readable by a decoder built
/// against a different esp-hal, and it compares directly with anything else
/// that quotes ESP-IDF's `RESET_REASON`.
pub fn reset_reason_code() -> Option<u8> {
    reset_reason(Cpu::ProCpu).map(|reason| reason as u8)
}

/// Everything on `/metrics` that is read off the chip rather than out of the
/// snapshot, gathered so that the rendering itself stays pure.
fn diagnostics() -> Diagnostics {
    let heap = esp_alloc::HEAP.stats();
    Diagnostics {
        reset_reason: reset_reason(Cpu::ProCpu)
            .map(reset_reason_label)
            .unwrap_or("unknown"),
        boot_count: BOOT_COUNT.load(Ordering::Relaxed),
        ota_state: ota::state() as u8,
        ota_slot: storage::booted_slot().map(|slot| slot as u8),
        heap_used: heap.current_usage,
        heap_total: heap.size,
        flash_capacity_bytes: storage::capacity(),
        history_health: storage::health() as u8,
        ring_pushes: storage::pushes(),
        push_errors: storage::push_errors(),
        replay: storage::replay(),
        time_synced: clock::is_synced(),
        clock_last_sync_age_seconds: clock::last_sync_age_secs(),
        ipv6: ipv6(),
        net: crate::net::net_info(),
        wifi_rssi_dbm: crate::net::rssi_dbm(),
        now: clock::now_uptime(),
        brewing: crate::brew::snapshot().active(),
        last_brew_seconds: crate::brew::last_duration_secs(),
        brew_aborts: crate::brew::aborted(),
        care: match crate::care::snapshot() {
            coffee_core::care::Programme::Running { kind, step, .. } => Some((kind, step)),
            _ => None,
        },
    }
}

/// The `jura_ipv6_*` series' values, from [`crate::net`].
fn ipv6() -> Ipv6 {
    let (ra_lifetime_zero, ra_lifetime_nonzero) = crate::net::router_advertisements();
    let state = crate::net::ipv6_state();
    Ipv6 {
        ra_lifetime_zero,
        ra_lifetime_nonzero,
        global_address: state.global_address,
        default_route: state.default_route,
    }
}

/// Renders the current snapshot as Prometheus text format v0.0.4 into `buf`,
/// returning how many bytes were written.
///
/// The body is truncated (with a warning) if `buf` is too small; see
/// [`crate::http`] for the buffer this is called with.
pub fn render(buf: &mut [u8]) -> usize {
    let snapshot = snapshot();
    let diagnostics = diagnostics();
    // Cloned out of its own critical section: ~200 bytes, rather than the
    // ~18 KiB aggregate it is derived from.
    let summary = crate::history::summary();

    let mut out = BufWriter::new(buf);
    render_into(&mut out, &snapshot, summary.as_ref(), &diagnostics);
    crate::push::render_metrics(&mut out);
    #[cfg(feature = "crypto-selftest")]
    crate::push::tls::hw::report::render(&mut out);

    if out.overflowed() {
        warn!(
            "metrics: response truncated at {} bytes, grow the body buffer",
            out.len()
        );
    }
    out.finish()
}
