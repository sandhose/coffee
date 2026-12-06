//! Wall-clock time: the SNTP client, the one clock anchor, and the RTC-backed
//! anchor that carries time across a soft reset.
//!
//! The chip has no battery-backed clock. What it has is
//! [`embassy_time::Instant`], which is monotonic and **restarts at zero on
//! every boot** — including the `software_reset()` in `main.rs`'s BLE-wedge
//! recovery path. Everything hour- and day-keyed in docs/archive/STATS.md therefore hangs
//! off a single `(unix, uptime)` pair: [`coffee_core::clock::ClockAnchor`],
//! learned from the network, and applied to a monotonic reading whenever
//! something needs to be dated.
//!
//! # What lives where
//!
//! The arithmetic — signed, floor-divided, refusing to fabricate a timestamp
//! it cannot justify — is [`ClockAnchor`]'s, in the host-tested core crate.
//! What lives here is everything that cannot: the statics, the critical
//! sections, the `Instant` → [`Uptime`] seam ([`uptime`], which
//! [`crate::metrics`] shares), the UDP socket, and the RTC peripheral.
//!
//! # One `Watch`, not a mutex plus a flag
//!
//! docs/archive/STATS.md's ownership table asks for "CS mutex + `Watch` for synced", and
//! [`CLOCK`] is exactly that in one object: an
//! [`embassy_sync::watch::Watch`] over a [`CriticalSectionRawMutex`] *is* a
//! critical-section-guarded cell, with waker registration on top. Storing the
//! anchor in it rather than beside it means "is it synced?" and "what is the
//! anchor?" cannot answer differently, and consumers that want to be told
//! about a clock *step* (not just the first sync) get that for free — every
//! accepted sync sends the new anchor.
//!
//! # Rejecting bad answers
//!
//! Three guards, in the order they are cheapest to check:
//!
//! 1. A plausibility window ([`EARLIEST_PLAUSIBLE_UNIX`] ..
//!    [`LATEST_PLAUSIBLE_UNIX`]) baked in at build time. This firmware did not
//!    exist in 2025, so an answer dated then is a wrong-era reconstruction or
//!    a server talking nonsense, not a surprise.
//! 2. A monotonic floor ([`set_floor`]) — the newest record already in flash
//!    is a hard lower bound on "now", and it is available before the network
//!    is. [`crate::history::replay`] sets it at boot, from the newest record it
//!    read back out of the rings, which is why that runs before [`init`].
//! 3. `sntpc`'s own validation, which happens before any of ours: it refuses a
//!    kiss-of-death packet (stratum 0), a server that admits its own clock is
//!    unsynchronized (leap indicator 3), a mode/version mismatch and a
//!    response whose originate timestamp is not the one we sent.
//!
//! Same defence-in-depth instinct as [`coffee_core::snapshot`]'s sanity
//! window, and for the same reason: a bad value that is *accepted* lands data
//! in real buckets, where it cannot be told apart from truth later.
//!
//! # Surviving a reset
//!
//! A watchdog reset or the BLE-wedge `software_reset()` must not cost the
//! device its clock — that would mean minutes of unclocked records after every
//! recovery. Two facts make that avoidable, both verified in esp-hal 1.2.3:
//!
//! - RTC-fast memory marked `persistent` is only zeroed on a genuine power-on
//!   reset (the same mechanism [`crate::metrics`]'s boot counter rides on).
//! - The LP timer's main counter, which [`Rtc::time_since_power_up`] reads,
//!   keeps running across every reset that is not a power-up: esp-hal's own
//!   doc comment says so ("any reset or sleep, other than a power-up reset,
//!   will not stop or reset the RTC timer"), and on the C6 the read is a
//!   register read out of the always-on LP domain — `Rtc::new` writes nothing.
//!
//! So [`resync`] stamps `(unix, rtc_counter)` into RTC-fast memory, and
//! [`init`] reads it back and re-dates it through the *current* RTC counter.
//! That is what closes the gap `Instant` leaves open: the monotonic clock
//! restarted, the RTC counter did not.
//!
//! The counter is stored in ticks, not seconds. [`Rtc::time_since_power_up`]
//! converts ticks with a slow clock period that esp-hal measures again at
//! every boot, so seconds stamped by one boot and read by another disagree by
//! the whole time since power-up times the calibration difference: 0.17% over
//! 20 days of power is 48 minutes. A difference of ticks, converted with the
//! current period, is only off by the elapsed time times that difference.
//!
//! Whether the counter really does survive on this board is docs/archive/STATS.md's
//! measurement 5, and this module is how it answers: a soft reset that finds a
//! valid anchor logs the elapsed RTC seconds, and a counter that *had* reset
//! shows up as an implausible or backwards elapsed time, logged as an error
//! rather than silently believed.
//!
//! A restored anchor counts as synced (docs/archive/STATS.md: "so only true power cycles
//! wait for SNTP at all"), but it is not pretended to be fresh: it keeps the
//! unix time of the SNTP answer it descends from, which is what
//! `jura_clock_last_sync_age_seconds` reports, and the seconds resolution of
//! the stored pair means it can be up to a second out either way. Both are
//! irrelevant to a design whose finest stamp is a minute and whose finest
//! bucket is an hour, and SNTP refines it within [`INITIAL_BACKOFF_SECS`] of
//! the network coming back anyway.

use core::cell::RefCell;
use core::net::{IpAddr, SocketAddr};

use coffee_core::clock::{ClockAnchor, Uptime};
use coffee_core::time::unix_from_civil;
use critical_section::Mutex;
use defmt::{error, info, warn};
use embassy_net::dns::DnsQueryType;
use embassy_net::udp::{PacketMetadata, UdpSocket};
use embassy_net::{IpAddress, Stack};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::watch::{Receiver, Watch};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use esp_hal::rtc_cntl::Rtc;
use portable_atomic::{AtomicU32, Ordering, compiler_fence};
use sntpc::{NtpContext, get_time};
use sntpc_net_embassy::UdpSocketWrapper;
use sntpc_time_embassy::EmbassyTimestampGenerator;
use static_cell::ConstStaticCell;

/// Tracked receiver slots on [`CLOCK`].
///
/// One each for the history and display tasks of docs/archive/STATS.md's later steps, and
/// one spare.
const CLOCK_SLOTS: usize = 3;

/// The clock: the current anchor, or nothing until the first accepted sync.
///
/// See the module docs for why the `Watch` *is* the storage rather than a flag
/// next to one.
static CLOCK: Watch<CriticalSectionRawMutex, ClockAnchor, CLOCK_SLOTS> = Watch::new();

/// Unix minute below which a sync is refused, or 0 for "no floor". See
/// [`set_floor`].
static FLOOR_MINUTE: AtomicU32 = AtomicU32::new(0);

/// Unix seconds at which the clock was last set *from the network*, or 0 if it
/// never has been. Survives a soft reset via [`ANCHOR_UNIX`], which is the
/// point: it is the age of the underlying SNTP answer, not the age of the
/// anchor object, that says whether the clock can still be trusted.
static LAST_SYNC_UNIX: AtomicU32 = AtomicU32::new(0);

/// The RTC peripheral, whose counter is the only clock on this chip that
/// survives a software reset (see the module docs).
///
/// A `Mutex<RefCell<..>>` like [`crate::metrics`]'s snapshot, for the same
/// reason: [`init`] runs in `main` and [`resync`] runs in the SNTP task, and
/// both do nothing but a couple of register reads under the lock.
static RTC: Mutex<RefCell<Option<Rtc<'static>>>> = Mutex::new(RefCell::new(None));

/// Unix seconds of the last accepted sync, in RTC-fast memory.
///
/// `u32` rather than `i64` because [`Persistable`](esp_hal::Persistable) is
/// implemented for `portable_atomic`'s 32-bit atomics and not for a 64-bit one
/// (this is a 32-bit chip), and because a u32 of unix seconds runs to 2106 —
/// past [`LATEST_PLAUSIBLE_UNIX`], so the window check already covers the
/// range.
#[esp_hal::ram(unstable(rtc_fast, persistent))]
static ANCHOR_UNIX: AtomicU32 = AtomicU32::new(0);

/// The RTC counter at the moment [`ANCHOR_UNIX`] was taken, in units of
/// [`TICKS_PER_UNIT`] slow clock ticks (see [`rtc_units`]).
///
/// It wraps after about a year of continuous power at the C6's ~136 kHz slow
/// clock; [`restore`] takes the difference with wrapping arithmetic, so only
/// an anchor more than half that old is lost.
#[esp_hal::ram(unstable(rtc_fast, persistent))]
static ANCHOR_RTC_UNITS: AtomicU32 = AtomicU32::new(0);

/// Validity tag for the two statics above. `persistent` means "not zeroed on a
/// software reset", *not* "initialised": on the first boot after a flash the
/// region holds whatever was there before. Same pattern, and the same hazard,
/// as [`crate::metrics`]'s boot counter.
#[esp_hal::ram(unstable(rtc_fast, persistent))]
static ANCHOR_MAGIC: AtomicU32 = AtomicU32::new(0);

/// The value [`ANCHOR_MAGIC`] holds once the anchor pair is known good.
/// Distinct from the boot counter's and the ring identity's magic words so a
/// hexdump of RTC memory says which one it is looking at, and from 0xC0FFEE7C,
/// which marks an anchor whose counter was stored in seconds.
const ANCHOR_MAGIC_VALUE: u32 = 0xC0FF_EE7D;

/// Slow clock ticks per unit of [`ANCHOR_RTC_UNITS`]: 7.5 ms at ~136 kHz.
const TICKS_PER_UNIT: u64 = 1024;

/// `LP_AON_STORE1`: the slow clock period esp-hal measures during clock
/// initialisation and converts LP timer ticks with, in microseconds with 19
/// fractional bits (ESP-IDF's `RTC_SLOW_CLK_CAL_REG`).
const SLOW_CLOCK_PERIOD_REG: *const u32 = 0x600B_1004 as *const u32;

/// The fractional bits of the value in [`SLOW_CLOCK_PERIOD_REG`].
const PERIOD_FRACTION_BITS: u32 = 19;

/// Earliest wall-clock time this firmware will believe: 2026-01-01 UTC.
///
/// It was written in 2026, so any earlier answer is a wrong-era timestamp
/// reconstruction, an unsynchronized server, or garbage. Refusing is strictly
/// better than accepting: an anchor in the past dates every record into
/// buckets that already exist.
const EARLIEST_PLAUSIBLE_UNIX: i64 = unix_from_civil(2026, 1, 1, 0, 0, 0);

/// Latest wall-clock time this firmware will believe: 2100-01-01 UTC.
///
/// Comfortably before the 2106 wrap of the `u32` unix-minute stamp in the
/// record format (and of [`ANCHOR_UNIX`]), so an absurd future answer is
/// refused here rather than silently truncated in a record.
const LATEST_PLAUSIBLE_UNIX: i64 = unix_from_civil(2100, 1, 1, 0, 0, 0);

/// The NTP pool, resolved fresh on every attempt.
///
/// The pool deliberately answers with several rotating addresses; [`sync`]
/// tries them in turn, and the next attempt's query hands back a different
/// rotation. A hardcoded IP would avoid needing `embassy-net/dns` at all —
/// docs/archive/STATS.md considers and rejects that, since NTP servers come and go and a
/// dead constant is a clock that never sets itself again.
const NTP_POOL: &str = "pool.ntp.org";

/// The NTP port. Not configurable; there is no reason for it to be.
const NTP_PORT: u16 = 123;

/// How long one server gets to answer before the attempt moves to the next
/// address. Generous for a datagram exchange with an internet host, short
/// enough that walking four dead addresses is still under half a minute.
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);

/// How long between successful syncs.
///
/// Six hours, from two directions. Drift: the C6's timers run off a 40 MHz
/// crystal, so a few tens of ppm over office temperatures — call it 50 ppm,
/// which is ~1 s per 5.5 h. One second of error is already an order of
/// magnitude below what bounds a bucket's accuracy anyway (the 300 s counter
/// refresh cadence, see docs/archive/STATS.md's "The history task"). Politeness: RFC 4330
/// §10 asks clients not to poll a public server more than once per hour and to
/// spread load; four queries a day is a rounding error to the pool.
const RESYNC_INTERVAL: Duration = Duration::from_secs(6 * 3600);

/// First retry delay after a failed sync, doubling per consecutive failure up
/// to [`MAX_BACKOFF_SECS`] — the same fixed-cap exponential shape
/// `net::connection_task` uses for reconnects.
const INITIAL_BACKOFF_SECS: u64 = 15;

/// Ceiling on the retry delay. Fifteen minutes: long enough that a device left
/// on a network with no route to the internet costs nothing, short enough that
/// the clock is set within a quarter hour of connectivity coming back.
const MAX_BACKOFF_SECS: u64 = 15 * 60;

/// How often the stack is re-checked while waiting for the IPv4 configuration
/// the resolver list rides in on. Matches [`crate::mdns`]'s poll, and for the
/// same reason: `embassy-net` exposes no "config changed" await.
const CONFIG_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// The core crate's view of an embassy instant.
///
/// The one place `embassy_time` meets [`coffee_core`]: millisecond resolution,
/// which is what [`Uptime`] carries. Public because [`crate::metrics`] needs
/// the same conversion and there must not be two of them.
pub fn uptime(at: Instant) -> Uptime {
    Uptime::from_millis(at.as_millis())
}

/// Uptime right now.
pub fn now_uptime() -> Uptime {
    uptime(Instant::now())
}

/// Takes ownership of the RTC peripheral and restores the clock from RTC
/// memory if a valid anchor survived the reset.
///
/// Call once, early in `main` — before the radios, so the log line lands next
/// to the boot diagnostics, and before anything can ask for the time.
///
/// A restored clock counts as synced (see the module docs), so [`is_synced`]
/// reports true immediately after a watchdog or software reset and only a
/// true power cycle waits for the network.
pub fn init(rtc: Rtc<'static>) {
    let restored = restore(&rtc);
    critical_section::with(|cs| RTC.borrow_ref_mut(cs).replace(rtc));

    match restored {
        Some(anchor) => {
            CLOCK.sender().send(anchor);
        }
        None => info!("clock: no wall clock yet, waiting for SNTP"),
    }
}

/// Rebuilds the anchor from RTC-fast memory plus the still-running RTC
/// counter, or `None` if there is nothing trustworthy to rebuild it from.
fn restore(rtc: &Rtc<'static>) -> Option<ClockAnchor> {
    // `Acquire`, pairing with the `Release` store in [`stamp_rtc_anchor`]: the
    // two payload loads below must not be hoisted above this check, or a
    // half-written pair could be read as a valid one.
    if ANCHOR_MAGIC.load(Ordering::Acquire) != ANCHOR_MAGIC_VALUE {
        // A power-on reset (RTC memory zeroed), or the first boot after a
        // flash (it holds whatever the previous image left). Either way there
        // is no anchor, which is not an error.
        return None;
    }

    let synced_at = ANCHOR_UNIX.load(Ordering::Relaxed);
    let rtc_at_sync = ANCHOR_RTC_UNITS.load(Ordering::Relaxed);
    let Some(rtc_now) = rtc_units(rtc) else {
        error!("clock: the slow clock is not calibrated, the anchor is unusable");
        return None;
    };

    // The counter runs from the last *power-up*, so it can only have grown
    // since the anchor was stamped. A difference past half the wrapping range
    // means it has not: the counter was reset underneath us while RTC memory
    // survived, which is exactly the fact docs/archive/STATS.md's measurement 5
    // is after, so say so loudly instead of dating anything by it.
    let units = rtc_now.wrapping_sub(rtc_at_sync);
    if units > u32::MAX / 2 {
        error!(
            "clock: RTC counter went backwards ({=u32} -> {=u32} units), the anchor is unusable \
             (does this chip reset the LP timer on a software reset?)",
            rtc_at_sync, rtc_now
        );
        return None;
    }
    let elapsed_us = (u64::from(units) * TICKS_PER_UNIT * u64::from(slow_clock_period()))
        >> PERIOD_FRACTION_BITS;
    let elapsed = u32::try_from(elapsed_us / 1_000_000).unwrap_or(u32::MAX);

    let unix_now = i64::from(synced_at) + i64::from(elapsed);
    if !plausible(unix_now) {
        error!(
            "clock: restored anchor is implausible ({=i64} s, {=u32} s of RTC elapsed), ignoring",
            unix_now, elapsed
        );
        return None;
    }
    if below_floor(unix_now) {
        warn!(
            "clock: restored anchor ({=i64} s) predates the newest stored record, ignoring",
            unix_now
        );
        return None;
    }

    // The *sync's* time, not the restore's: what this metric is for is
    // noticing a device that has been running for a week on a clock it set
    // once, and re-stamping it here would hide precisely that.
    LAST_SYNC_UNIX.store(synced_at, Ordering::Relaxed);

    info!(
        "clock: restored from the RTC anchor, unix {=i64} ({=u32} s since the sync, RTC counter \
         survived the reset)",
        unix_now, elapsed
    );
    Some(ClockAnchor::new(unix_now, now_uptime()))
}

/// The slow clock period this boot's [`Rtc::time_since_power_up`] converts
/// ticks with; see [`SLOW_CLOCK_PERIOD_REG`].
fn slow_clock_period() -> u32 {
    // SAFETY: an aligned read of an always-on LP register, with no side effects.
    unsafe { SLOW_CLOCK_PERIOD_REG.read_volatile() }
}

/// The RTC counter since the last power-up, in [`TICKS_PER_UNIT`] ticks and
/// wrapping, or `None` if the slow clock has no calibration.
///
/// esp-hal only exposes the counter as a duration, so the ticks are recovered
/// by dividing by the same period it multiplied by.
fn rtc_units(rtc: &Rtc<'static>) -> Option<u32> {
    let period = u64::from(slow_clock_period());
    if period == 0 {
        return None;
    }
    let us = rtc.time_since_power_up().as_micros();
    let ticks = (u128::from(us) << PERIOD_FRACTION_BITS) / u128::from(period);
    Some((ticks / u128::from(TICKS_PER_UNIT)) as u32)
}

/// Applies a wall-clock reading taken at `at`, returning whether it was
/// accepted.
///
/// This is the only way the clock is ever set. It applies the plausibility
/// window and the [`set_floor`] lower bound, replaces the anchor on success,
/// stamps RTC memory so the value survives a soft reset, and logs the step it
/// made — a step of more than a second or two after the first sync is worth
/// noticing, because everything dated in between was dated by the old anchor.
pub fn resync(unix: i64, at: Uptime) -> bool {
    if !plausible(unix) {
        warn!(
            "clock: refusing an implausible sync ({=i64} s, outside {=i64}..{=i64})",
            unix, EARLIEST_PLAUSIBLE_UNIX, LATEST_PLAUSIBLE_UNIX
        );
        return false;
    }
    if below_floor(unix) {
        warn!(
            "clock: refusing a sync ({=i64} s) that predates the newest stored record",
            unix
        );
        return false;
    }

    // Only ever read and written by the SNTP task and `init`, which cannot
    // overlap, so this is not a read-modify-write race — just the previous
    // anchor, for the log line.
    let step = CLOCK
        .try_get()
        .and_then(|previous| previous.unix_at(at))
        .map(|previously| unix - previously);

    CLOCK.sender().send(ClockAnchor::new(unix, at));
    // Lossless: `plausible` has already bounded `unix` to before 2100, which
    // is comfortably inside a u32 of seconds (that runs to 2106).
    LAST_SYNC_UNIX.store(unix as u32, Ordering::Relaxed);
    stamp_rtc_anchor(unix as u32);

    match step {
        Some(step) => info!("clock: resynced to unix {=i64} (step {=i64} s)", unix, step),
        None => info!("clock: synced to unix {=i64} (first sync)", unix),
    }
    true
}

/// Writes the accepted sync into RTC-fast memory, paired with the RTC
/// counter's current value.
///
/// Order matters: the magic word is cleared first and re-armed last, so a
/// reset landing anywhere in the middle leaves the pair marked invalid rather
/// than half-updated. Torn writes are the whole reason `persistent` data needs
/// a validity tag.
///
/// The orderings are what make that sequence *exist in the emitted code*. There
/// is no second thread here — the racing "observer" is the reset itself, and
/// [`restore`] on the way back up — so `Relaxed` throughout would let the
/// compiler sink the invalidating store past the payload stores, or drop it
/// outright as dead (it is overwritten a few instructions later, with nothing
/// in between that a single-threaded compiler must respect). So: a `Release`
/// fence pins the clear *above* the payload, and the `Release` store of the
/// magic pins the payload *above* the re-arm. [`restore`]'s matching `Acquire`
/// load is the other half.
fn stamp_rtc_anchor(unix: u32) {
    ANCHOR_MAGIC.store(0, Ordering::Relaxed);
    compiler_fence(Ordering::Release);

    let rtc_now = critical_section::with(|cs| RTC.borrow_ref(cs).as_ref().and_then(rtc_units));
    let Some(rtc_now) = rtc_now else {
        // `init` was never called, or the slow clock has no calibration.
        // Nothing is broken — the clock is set, it just will not survive the
        // next reset. The pair stays marked invalid, which is the honest
        // state: `unix` was never paired with a counter reading.
        warn!("clock: no RTC counter reading, this sync will not survive a reset");
        return;
    };

    ANCHOR_UNIX.store(unix, Ordering::Relaxed);
    ANCHOR_RTC_UNITS.store(rtc_now, Ordering::Relaxed);
    ANCHOR_MAGIC.store(ANCHOR_MAGIC_VALUE, Ordering::Release);
}

/// Raises the lower bound below which a sync is refused, as a unix minute.
///
/// The newest record already in flash is a hard monotonic lower bound on
/// "now", and — unlike the network — it is available at boot. [`crate::history`]'s
/// boot replay calls this with the newest stamp it read back.
///
/// Monotonic on purpose: a later, lower floor cannot lower the bar.
///
/// A floor outside the plausibility window is **refused**, and that check is
/// not decorative: the floor comes from flash, a corrupt-but-CRC-valid record
/// dated in 2087 would otherwise make every SNTP answer for the rest of the
/// device's life "predate the newest stored record" — and a reboot would replay
/// the same record and do it again. Refusing costs one boot's monotonicity
/// check; accepting costs the clock permanently.
pub fn set_floor(unix_minute: u32) {
    if !plausible(i64::from(unix_minute) * 60) {
        warn!(
            "clock: refusing an implausible sync floor (unix minute {=u32}); is there a corrupt \
             record in the rings?",
            unix_minute
        );
        return;
    }
    let previous = FLOOR_MINUTE.fetch_max(unix_minute, Ordering::Relaxed);
    if unix_minute > previous {
        info!("clock: sync floor raised to unix minute {=u32}", unix_minute);
    }
}

/// Whether `unix` falls inside the build-time plausibility window.
fn plausible(unix: i64) -> bool {
    (EARLIEST_PLAUSIBLE_UNIX..LATEST_PLAUSIBLE_UNIX).contains(&unix)
}

/// Whether `unix` lands before the floor set by [`set_floor`].
fn below_floor(unix: i64) -> bool {
    let floor = FLOOR_MINUTE.load(Ordering::Relaxed);
    floor != 0 && unix < i64::from(floor) * 60
}

/// The current anchor, or `None` before the first sync.
pub fn anchor() -> Option<ClockAnchor> {
    CLOCK.try_get()
}

/// Whether the device knows what time it is. Exported as `jura_time_synced`.
pub fn is_synced() -> bool {
    CLOCK.try_get().is_some()
}

/// Unix seconds right now, or `None` before the first sync.
///
/// `None` means "undatable", which callers must render as unknown rather than
/// clamp — see [`ClockAnchor::unix_at`].
pub fn now_unix() -> Option<i64> {
    CLOCK.try_get()?.unix_at(now_uptime())
}

/// Seconds since the clock was last set from the network, or `None` if it
/// never has been. Exported as `jura_clock_last_sync_age_seconds`.
///
/// Survives a soft reset with its original meaning intact: a clock restored
/// from RTC memory reports the age of the SNTP answer it descends from, not
/// zero.
pub fn last_sync_age_secs() -> Option<u64> {
    let synced_at = LAST_SYNC_UNIX.load(Ordering::Relaxed);
    if synced_at == 0 {
        return None;
    }
    let now = now_unix()?;
    Some(now.saturating_sub(i64::from(synced_at)).max(0) as u64)
}

/// Subscribes to the clock: yields the anchor on the first sync and again on
/// every later one, so a consumer can notice a step rather than only the
/// arrival. `None` once [`CLOCK_SLOTS`] receivers exist.
pub fn receiver() -> Option<Receiver<'static, CriticalSectionRawMutex, ClockAnchor, CLOCK_SLOTS>> {
    CLOCK.receiver()
}

/// Buffers for the SNTP client's UDP socket.
///
/// A `ConstStaticCell` rather than locals, like [`crate::mdns`]:
/// const-initialized into `.bss`, and out of the task's future.
struct SocketBuffers {
    rx_meta: [PacketMetadata; PACKET_METADATA],
    rx: [u8; PACKET_LEN],
    tx_meta: [PacketMetadata; PACKET_METADATA],
    tx: [u8; PACKET_LEN],
}

/// Queue capacity per direction, in bytes.
///
/// An NTP header is 48 bytes and that is all `sntpc` will parse (its receive
/// buffer is exactly one header, so a padded response is rejected as truncated
/// by the layer above, not silently accepted here). 128 simply means a padded
/// datagram gets far enough to be rejected explicitly instead of being dropped
/// by smoltcp for want of room.
const PACKET_LEN: usize = 128;

/// Datagrams the socket can hold per direction. The exchange is strictly one
/// request and one response, handled to completion before the next.
const PACKET_METADATA: usize = 2;

impl SocketBuffers {
    const fn new() -> Self {
        Self {
            rx_meta: [PacketMetadata::EMPTY; PACKET_METADATA],
            rx: [0; PACKET_LEN],
            tx_meta: [PacketMetadata::EMPTY; PACKET_METADATA],
            tx: [0; PACKET_LEN],
        }
    }
}

/// Keeps the wall clock set: resolves [`NTP_POOL`], queries it, and re-syncs
/// every [`RESYNC_INTERVAL`] thereafter.
///
/// Its own task, like [`crate::mdns`]'s responder, so nothing else ever waits
/// on the network to find out what time it is — and so a network that never
/// comes up costs one sleeping task and nothing else. Spawn it once the
/// `embassy-net` stack exists; it does its own waiting for an address.
#[embassy_executor::task]
pub async fn sync(stack: Stack<'static>) {
    static BUFFERS: ConstStaticCell<SocketBuffers> = ConstStaticCell::new(SocketBuffers::new());
    let buffers = BUFFERS.take();

    let mut backoff_secs = INITIAL_BACKOFF_SECS;

    loop {
        wait_for_resolver(&stack).await;

        if sync_once(&stack, buffers).await {
            backoff_secs = INITIAL_BACKOFF_SECS;
            Timer::after(RESYNC_INTERVAL).await;
        } else {
            warn!("clock: sync attempt failed, retrying in {=u64} s", backoff_secs);
            Timer::after(Duration::from_secs(backoff_secs)).await;
            backoff_secs = (backoff_secs * 2).min(MAX_BACKOFF_SECS);
        }
    }
}

/// Waits until the stack has an IPv4 configuration, i.e. until DHCP has handed
/// over the resolver list [`Stack::dns_query`] needs.
///
/// Keyed on IPv4 for the same reason [`crate::net::wait_for_ip`] is: SLAAC
/// normally wins the race to `wait_config_up` but contributes no resolvers
/// here, so treating "config up" as "ready to resolve" would spend a backoff
/// step on a query that could not have worked.
async fn wait_for_resolver(stack: &Stack<'static>) {
    loop {
        stack.wait_config_up().await;
        if stack.config_v4().is_some() {
            return;
        }
        Timer::after(CONFIG_POLL_INTERVAL).await;
    }
}

/// One full attempt: resolve the pool, then try each address it returned until
/// one sets the clock. Returns whether the clock was set.
async fn sync_once(stack: &Stack<'static>, buffers: &mut SocketBuffers) -> bool {
    let addresses = match stack.dns_query(NTP_POOL, DnsQueryType::A).await {
        Ok(addresses) if addresses.is_empty() => {
            warn!("clock: {} resolved to no addresses", NTP_POOL);
            return false;
        }
        Ok(addresses) => addresses,
        Err(e) => {
            warn!("clock: cannot resolve {}: {}", NTP_POOL, e);
            return false;
        }
    };

    // Rotating over the answers is the point of resolving at all: the pool
    // hands back several addresses precisely so a client can move on from one
    // that is down, and the next attempt's query returns a different set.
    for address in addresses {
        if query(stack, buffers, address).await {
            return true;
        }
    }
    false
}

/// Queries one server and, if it answers something believable, sets the clock.
/// Returns whether it did.
async fn query(stack: &Stack<'static>, buffers: &mut SocketBuffers, address: IpAddress) -> bool {
    let mut socket = UdpSocket::new(
        *stack,
        &mut buffers.rx_meta,
        &mut buffers.rx,
        &mut buffers.tx_meta,
        &mut buffers.tx,
    );
    // Port 0 asks embassy-net for an ephemeral one, which is also what RFC
    // 4330 §4 wants a client to use.
    if let Err(e) = socket.bind(0) {
        warn!("clock: cannot bind a UDP socket: {}", e);
        return false;
    }

    let server = SocketAddr::new(IpAddr::from(address), NTP_PORT);
    let socket = UdpSocketWrapper::new(socket);
    // The generator is *monotonic*, not wall-clock: it hands sntpc uptime,
    // which is all the roundtrip/offset arithmetic needs (those are
    // differences). It is also the pivot sntpc reconstructs the NTP era
    // around, and an uptime pivot reads as "1970" — harmless, because the
    // era-0 candidate is the nearest valid one for every wire timestamp
    // between 1970 and the 2036 rollover, and for ~2 years past the rollover
    // the era-1 candidate is (era 0's would land before 1970 and is skipped).
    // Some time around 2038 this would need a generator backed by the anchor
    // above instead. Noted rather than solved: the crate ships this one, and a
    // second implementation of "what time is it" is exactly what this module
    // exists to avoid.
    let context = NtpContext::new(EmbassyTimestampGenerator::default());

    // The timeout is not optional: `recv_from` on a UDP socket waits forever,
    // so a server that silently drops the request would park this task for
    // good. Dropping the socket afterwards also releases its `SocketSet` slot
    // (see `net::SOCKET_COUNT`).
    let result = match with_timeout(QUERY_TIMEOUT, get_time(server, &socket, context)).await {
        Ok(Ok(result)) => result,
        Ok(Err(e)) => {
            // Includes everything sntpc validates for us: kiss-of-death,
            // a server whose own clock is unsynchronized, a mismatched
            // originate timestamp.
            warn!("clock: {} gave no usable answer: {}", address, e);
            return false;
        }
        Err(_) => {
            warn!("clock: {} did not answer within {} s", address, QUERY_TIMEOUT.as_secs());
            return false;
        }
    };

    // Dated at reception rather than at the server's transmit instant, so the
    // anchor is late by the inbound one-way delay — a few milliseconds on a
    // decent link, and `roundtrip` below is the measurement of it. Rounding
    // the seconds by the fractional part costs nothing and halves the residual
    // error of storing whole seconds.
    let at = now_uptime();
    let unix = result.sec() as i64 + i64::from(result.sec_fraction() >= 1 << 31);

    info!(
        "clock: {} answered stratum {=u8}, roundtrip {=u64} us, offset {=i64} us",
        address,
        result.stratum(),
        result.roundtrip(),
        result.offset()
    );

    resync(unix, at)
}
