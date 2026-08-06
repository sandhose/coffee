//! TIMG0 main watchdog (MWDT) wiring and per-task liveness tracking.
//!
//! `esp_hal::init()` disables every watchdog on the chip (RWDT, both TIMG
//! MWDTs), and `esp-backtrace`'s panic handler (with the `panic-handler`
//! feature, no halt feature) just logs and spins forever with interrupts
//! masked — a panic today bricks the board until someone power-cycles it.
//! Arming the TIMG0 MWDT turns that into "reboots within
//! [`MWDT_TIMEOUT`]" for a panic, *and* for any task that stops making
//! progress without panicking (a deadlock, an await that never resolves).
//!
//! Feeding blindly on a fixed cadence would only prove the feeder task
//! itself is alive, not that the tasks doing actual work are. So the
//! watchdog is fed from [`feeder`], which withholds the feed — letting the
//! MWDT actually fire — whenever any monitored task's heartbeat has gone
//! stale. Each monitored task calls its `stamp_*` function from a place it
//! naturally revisits on a bounded cadence:
//!
//! - [`stamp_net`]: `net::connection_task`, once per Wi-Fi (re)connect
//!   attempt and periodically while the link sits connected and idle (see
//!   `net.rs` for why that needs its own periodic tick).
//! - [`stamp_http`]: the metrics HTTP handler, once per request served.
//!   This makes "nobody has scraped `/metrics` in a while" indistinguishable
//!   from "the HTTP server is wedged" — an accepted trade-off (see the
//!   module docs in `http.rs`); [`HTTP_GRACE_SECS`] is generous specifically
//!   to keep a merely-quiet scrape target from rebooting the board.
//! - [`stamp_ble`]: the BLE app loop, at its main session wake point and
//!   inside the scan loop. [`BLE_GRACE_SECS`] is generous because a single
//!   scan attempt alone can legitimately run for close to
//!   `main::SCAN_TIMEOUT` (20 s) before the loop gets back around to a wake
//!   point.
//!
//! A heartbeat that has never been stamped (still `0`) is never considered
//! stale — that would otherwise starve the watchdog for the first
//! [`NET_GRACE_SECS`]/[`HTTP_GRACE_SECS`]/[`BLE_GRACE_SECS`] of every boot,
//! before the corresponding task has had a chance to run once.

use core::sync::atomic::{AtomicU32, Ordering};

use defmt::warn;
use embassy_time::{Duration, Instant, Timer};
use esp_hal::peripherals::TIMG0;
use esp_hal::time::Duration as HalDuration;
use esp_hal::timer::timg::{MwdtStage, Wdt};

/// MWDT stage-0 timeout. `Wdt::enable()` defaults the stage-0 action to
/// `ResetSystem`, so a boot that never gets around to feeding (or is starved
/// by a stale heartbeat) reboots within this long.
///
/// Comfortably longer than [`FEED_INTERVAL`] so a single missed feed (e.g. a
/// long critical section elsewhere) is not itself a reset, but short enough
/// that a genuine wedge recovers quickly.
pub const MWDT_TIMEOUT: HalDuration = HalDuration::from_secs(8);

/// How often [`feeder`] considers feeding the watchdog.
const FEED_INTERVAL: Duration = Duration::from_secs(2);

/// Liveness grace period for `net::connection_task`. Generous relative to
/// that task's own worst-case gap between stamps (a failed connect attempt
/// followed by the `MAX_BACKOFF_SECS` backoff, `net.rs`), so a slow AP or a
/// wrong password retrying in the background never trips the watchdog.
const NET_GRACE_SECS: u64 = 60;

/// Liveness grace period for the HTTP metrics handler. See the module docs:
/// this is really "time since last scrape", not "time since the server last
/// made progress", so it is kept well above any reasonable scrape interval.
const HTTP_GRACE_SECS: u64 = 90;

/// Liveness grace period for the BLE app loop. Must exceed the longest
/// legitimate gap between wake points: a full scan (`SCAN_TIMEOUT`, 20 s)
/// plus connect (`CONNECT_TIMEOUT`, 15 s) plus GATT setup
/// (`GATT_SETUP_TIMEOUT`, 10 s) plus assorted settle/poll waits comfortably
/// fits inside two minutes even on a bad attempt.
const BLE_GRACE_SECS: u64 = 120;

static NET_HEARTBEAT_SECS: AtomicU32 = AtomicU32::new(0);
static HTTP_HEARTBEAT_SECS: AtomicU32 = AtomicU32::new(0);
static BLE_HEARTBEAT_SECS: AtomicU32 = AtomicU32::new(0);

fn now_secs() -> u32 {
    // Wraps after ~136 years of uptime; `stale()` below only ever compares
    // recent stamps against the current time, both taken from the same
    // monotonic clock, so a wrap would have to coincide with a stamp to
    // matter at all.
    Instant::now().as_secs() as u32
}

/// Records that `net::connection_task` is making progress.
pub fn stamp_net() {
    NET_HEARTBEAT_SECS.store(now_secs(), Ordering::Relaxed);
}

/// Records that the HTTP metrics handler is making progress.
pub fn stamp_http() {
    HTTP_HEARTBEAT_SECS.store(now_secs(), Ordering::Relaxed);
}

/// Records that the BLE app loop is making progress.
pub fn stamp_ble() {
    BLE_HEARTBEAT_SECS.store(now_secs(), Ordering::Relaxed);
}

/// `true` if `ts` (a [`stamp_*`] timestamp) is more than `grace_secs` behind
/// `now`. A `ts` of `0` (never stamped) is never stale — see the module docs.
fn stale(ts: u32, now: u64, grace_secs: u64) -> bool {
    ts != 0 && now.saturating_sub(u64::from(ts)) > grace_secs
}

/// Configures and arms the TIMG0 MWDT.
///
/// Call once at boot, before spawning [`feeder`]. Stage 0 defaults to
/// `ResetSystem` on `enable()`.
pub fn arm(wdt: &mut Wdt<TIMG0<'static>>) {
    wdt.set_timeout(MwdtStage::Stage0, MWDT_TIMEOUT);
    wdt.enable();
}

/// Feeds the TIMG0 MWDT every [`FEED_INTERVAL`], unless a monitored task's
/// heartbeat looks stale — in which case the feed is withheld and the
/// watchdog is left to fire.
#[embassy_executor::task]
pub async fn feeder(mut wdt: Wdt<TIMG0<'static>>) {
    loop {
        Timer::after(FEED_INTERVAL).await;

        let now = Instant::now().as_secs();
        let net_stale = stale(NET_HEARTBEAT_SECS.load(Ordering::Relaxed), now, NET_GRACE_SECS);
        let http_stale = stale(
            HTTP_HEARTBEAT_SECS.load(Ordering::Relaxed),
            now,
            HTTP_GRACE_SECS,
        );
        let ble_stale = stale(BLE_HEARTBEAT_SECS.load(Ordering::Relaxed), now, BLE_GRACE_SECS);

        if net_stale || http_stale || ble_stale {
            warn!(
                "wdt: withholding feed (net stale={} http stale={} ble stale={})",
                net_stale, http_stale, ble_stale
            );
            continue;
        }

        wdt.feed();
    }
}
