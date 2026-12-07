//! TIMG0 main watchdog (MWDT) wiring and per-task liveness tracking.
//!
//! `esp_hal::init()` disables every watchdog on the chip (the RWDT, the super
//! watchdog and both TIMG MWDTs), and `esp-backtrace`'s panic handler (with the `panic-handler`
//! feature, no halt feature) just logs and spins forever with interrupts
//! masked, so without a watchdog a panic hangs the board until it is
//! power-cycled. The armed TIMG0 MWDT reboots it within [`MWDT_TIMEOUT`] after
//! a panic, and after any task stops making progress without panicking (a
//! deadlock, an await that never resolves).
//!
//! Feeding blindly on a fixed cadence would only prove the feeder task
//! itself is alive, not that the tasks doing actual work are. So the
//! watchdog is fed from [`feeder`], which withholds the feed, letting the
//! MWDT fire, whenever any monitored task's heartbeat has gone
//! stale. Each monitored task calls its `stamp_*` function from a place it
//! naturally revisits on a bounded cadence:
//!
//! - [`stamp_net`]: `net::connection_task`, once per Wi-Fi (re)connect
//!   attempt and periodically while the link sits connected and idle (see
//!   `net.rs` for why that needs its own periodic tick).
//! - [`stamp_http`]: the HTTP server's acceptor, once per completed `accept()`,
//!   including the ones that time out with no client, so the signal is "the
//!   server is up and accepting" rather than "somebody scraped recently". A
//!   per-request stamp would reboot the board whenever Prometheus stopped
//!   scraping for [`HTTP_GRACE_SECS`], and during an OTA trial boot that reboot
//!   rolls back a good image. `http::ACCEPT_HEARTBEAT` (15 s) is the cadence on
//!   a board nobody talks to.
//! - [`stamp_provisioning`]: the setup server's acceptor, on the same terms as
//!   [`stamp_http`]. A separate heartbeat because the two servers are on
//!   different stacks and either can wedge without the other; a shared one
//!   would let a live metrics endpoint vouch for a dead setup form. On boots
//!   that never provision it is never stamped, and so never stale (see below).
//!
//!   The DHCP server and the captive-portal DNS responder beside it are not
//!   monitored: both sit in a `recv` that an idle board never leaves, so the
//!   only heartbeat they could offer would be a timer, which proves nothing
//!   the acceptor's does not.
//! - [`stamp_ble`]: the BLE app loop, at its main session wake point and
//!   inside the scan loop. [`BLE_GRACE_SECS`] is generous because a single
//!   scan attempt alone can legitimately run for close to
//!   `ble::app`'s `SCAN_TIMEOUT` (20 s) before the loop gets back around to a
//!   wake point.
//!
//! A heartbeat that has never been stamped (still `0`) is never considered
//! stale; otherwise the watchdog would starve during the first grace period of
//! every boot, before the corresponding task has run once.
//!
//! # Why the timer lives in a `static`
//!
//! The [`Wdt`] is handed to [`arm`] and kept behind a critical-section mutex
//! rather than owned by [`feeder`]'s future, so that [`feed_now`] can feed it
//! synchronously from any task. Its one caller is the OTA write loop (see
//! [`crate::ota`]), which spends tens of seconds alternating between ~50 ms
//! interrupt-off flash windows and yields; feeding from the loop removes the
//! dependence on the executor reaching the feeder's 2 s timer in time, where a
//! miss means a reboot mid-slot-write.
//! The other is the pusher's TLS provider ([`crate::push::tls`]), before
//! each public-key operation of a handshake, which together hold the executor
//! for up to about a second. Under the `crypto-selftest` feature,
//! [`crate::push::tls::hw::selftest`] feeds it between its checks.
//!
//! [`feed_now`] ignores the heartbeats: it is an unconditional feed for an
//! operation that monopolises the executor, so it is only sound for callers
//! whose operation is itself bounded (the OTA writer's bound is the image
//! size, a handshake's its few public-key operations). The feeder keeps running, and withholding on stale heartbeats,
//! throughout.

use core::cell::RefCell;
use core::sync::atomic::{AtomicU32, Ordering};

use defmt::warn;
use embassy_sync::blocking_mutex::CriticalSectionMutex;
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

/// Liveness grace period for the HTTP server: time since an acceptor last
/// finished waiting for a connection (see the module docs), independent of the
/// scrape interval. Six `http::ACCEPT_HEARTBEAT` ticks fit inside it, leaving
/// room for a BLE session or an OTA writer monopolising the executor for
/// seconds at a time.
const HTTP_GRACE_SECS: u64 = 90;

/// Liveness grace period for the BLE app loop. Must exceed the longest
/// legitimate gap between wake points: a full scan (`SCAN_TIMEOUT`, 20 s)
/// plus connect (`CONNECT_TIMEOUT`, 15 s) plus GATT setup
/// (`GATT_SETUP_TIMEOUT`, 10 s) plus assorted settle/poll waits comfortably
/// fits inside two minutes even on a bad attempt.
const BLE_GRACE_SECS: u64 = 120;

/// Liveness grace period for the setup HTTP server; the same signal and
/// reasoning as [`HTTP_GRACE_SECS`].
const PROVISIONING_GRACE_SECS: u64 = 90;

/// The armed watchdog, from [`arm`] until reset.
///
/// A `CriticalSectionMutex` because this is a `static` and therefore has to be
/// `Sync`, and because [`feed_now`] must work from anywhere without an `await`.
/// Feeding is two register writes, so the masked-interrupt window is short.
static WDT: CriticalSectionMutex<RefCell<Option<Wdt<TIMG0<'static>>>>> =
    CriticalSectionMutex::new(RefCell::new(None));

static NET_HEARTBEAT_SECS: AtomicU32 = AtomicU32::new(0);
static HTTP_HEARTBEAT_SECS: AtomicU32 = AtomicU32::new(0);
static BLE_HEARTBEAT_SECS: AtomicU32 = AtomicU32::new(0);
static PROVISIONING_HEARTBEAT_SECS: AtomicU32 = AtomicU32::new(0);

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

/// Records that the HTTP server is up and accepting; see the module docs for
/// why that, and not "a request was served", is the signal.
pub fn stamp_http() {
    HTTP_HEARTBEAT_SECS.store(now_secs(), Ordering::Relaxed);
}

/// Records that the setup HTTP server is up and accepting; see [`stamp_http`]
/// for why that, and not "a form was submitted", is the signal.
pub fn stamp_provisioning() {
    PROVISIONING_HEARTBEAT_SECS.store(now_secs(), Ordering::Relaxed);
}

/// Records that the BLE app loop is making progress.
pub fn stamp_ble() {
    BLE_HEARTBEAT_SECS.store(now_secs(), Ordering::Relaxed);
}

/// `true` if `ts` (a `stamp_*` timestamp) is more than `grace_secs` behind
/// `now`. A `ts` of `0` (never stamped) is never stale — see the module docs.
fn stale(ts: u32, now: u64, grace_secs: u64) -> bool {
    ts != 0 && now.saturating_sub(u64::from(ts)) > grace_secs
}

/// Configures, arms and takes ownership of the TIMG0 MWDT.
///
/// Call once at boot, before spawning [`feeder`]. Stage 0 defaults to
/// `ResetSystem` on `enable()`. The timer is parked in [`WDT`] rather than
/// handed to the feeder task; see the module docs for why.
pub fn arm(mut wdt: Wdt<TIMG0<'static>>) {
    wdt.set_timeout(MwdtStage::Stage0, MWDT_TIMEOUT);
    wdt.enable();
    WDT.lock(|slot| *slot.borrow_mut() = Some(wdt));
}

/// Feeds the watchdog unconditionally, ignoring every heartbeat.
///
/// For long, executor-monopolising operations that feed as they go (the OTA
/// slot writer, the TLS handshake). See the module docs before adding a
/// caller. A no-op before [`arm`] has run.
pub fn feed_now() {
    WDT.lock(|slot| {
        if let Some(wdt) = slot.borrow_mut().as_mut() {
            wdt.feed();
        }
    });
}

/// Feeds the TIMG0 MWDT every [`FEED_INTERVAL`], unless a monitored task's
/// heartbeat looks stale — in which case the feed is withheld and the
/// watchdog is left to fire.
#[embassy_executor::task]
pub async fn feeder() {
    loop {
        Timer::after(FEED_INTERVAL).await;

        let now = Instant::now().as_secs();
        let net_stale = stale(
            NET_HEARTBEAT_SECS.load(Ordering::Relaxed),
            now,
            NET_GRACE_SECS,
        );
        let http_stale = stale(
            HTTP_HEARTBEAT_SECS.load(Ordering::Relaxed),
            now,
            HTTP_GRACE_SECS,
        );
        let ble_stale = stale(
            BLE_HEARTBEAT_SECS.load(Ordering::Relaxed),
            now,
            BLE_GRACE_SECS,
        );
        let setup_stale = stale(
            PROVISIONING_HEARTBEAT_SECS.load(Ordering::Relaxed),
            now,
            PROVISIONING_GRACE_SECS,
        );

        if net_stale || http_stale || ble_stale || setup_stale {
            warn!(
                "wdt: withholding feed (net stale={} http stale={} ble stale={} setup stale={})",
                net_stale, http_stale, ble_stale, setup_stale
            );
            continue;
        }

        feed_now();
    }
}
