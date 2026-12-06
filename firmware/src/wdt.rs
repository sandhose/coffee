//! TIMG0 main watchdog (MWDT) wiring and per-task liveness tracking.
//!
//! `esp_hal::init()` disables every watchdog on the chip (the RWDT, the super
//! watchdog and both TIMG MWDTs), and `esp-backtrace`'s panic handler (with the `panic-handler`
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
//! - [`stamp_http`]: the HTTP server's acceptor, once per completed `accept()`
//!   — *including* the ones that time out with no client in sight, which is
//!   what makes this "the server is up and accepting" rather than "somebody
//!   scraped us recently". `http::ACCEPT_HEARTBEAT` (15 s) is the cadence on a
//!   board nobody talks to. (It used to be stamped per request served, which
//!   rebooted the board whenever Prometheus went away for [`HTTP_GRACE_SECS`]
//!   — and during an OTA trial boot that reboot rolled back a good image.)
//! - [`stamp_provisioning`]: the setup server's acceptor, on exactly the terms
//!   [`stamp_http`] is stamped — a completed `accept()`, client or no client.
//!   Its own facet rather than a second caller of [`stamp_http`] because the
//!   two servers are on different stacks and either can wedge without the
//!   other: sharing one heartbeat would let a live metrics endpoint vouch for
//!   a dead setup form, which is the exact failure a person standing at the
//!   board is trying to get past. Never stamped at all on the overwhelming
//!   majority of boots (nothing provisions), which costs nothing — see the
//!   "never stamped is never stale" rule below.
//!
//!   The DHCP server and the captive-portal DNS responder beside it are
//!   deliberately **not** monitored: both sit in a `recv` that a board nobody
//!   has walked up to never leaves, so the only honest heartbeat they could
//!   offer would be one on a timer, which proves nothing the acceptor's does
//!   not already prove.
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
//!
//! # Why the timer lives in a `static`
//!
//! The [`Wdt`] itself is handed to [`arm`] and kept behind a critical-section
//! mutex rather than being owned by [`feeder`]'s future, so that [`feed_now`]
//! can feed it **synchronously, from any task**. That exists for exactly one
//! caller: the OTA write loop (see [`crate::ota`]), which spends tens of
//! seconds alternating between ~50 ms interrupt-off flash windows and yields.
//! It yields often enough that the feeder task does keep getting polled, but
//! "the executor gets around to a 2 s timer in time" is a scheduling
//! assumption, and the cost of it being wrong during an update is a reboot in
//! the middle of writing a slot. Feeding directly from the loop removes the
//! assumption.
//!
//! [`feed_now`] deliberately **ignores the heartbeats**: it is an unconditional
//! feed, and its whole point is to keep the board alive across an operation
//! that legitimately monopolises the executor. It is therefore only sound for
//! callers whose operation is itself bounded — the OTA writer's bound is the
//! image size — and it never *replaces* the feeder, which keeps running (and
//! keeps withholding on stale heartbeats) throughout.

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

/// Liveness grace period for the HTTP server. This is "time since an acceptor
/// last finished waiting for a connection" (see the module docs), so it no
/// longer has anything to do with the scrape interval — six
/// `http::ACCEPT_HEARTBEAT` ticks fit inside it, and a board that misses all
/// six has a server that is not accepting anything.
///
/// Still 90 s rather than something tight: the ticks share an executor with a
/// BLE session and an OTA writer that legitimately monopolise it for seconds at
/// a time, and the failure this guards against (a wedged server) is not one
/// that gets better by being caught 30 s sooner.
const HTTP_GRACE_SECS: u64 = 90;

/// Liveness grace period for the BLE app loop. Must exceed the longest
/// legitimate gap between wake points: a full scan (`SCAN_TIMEOUT`, 20 s)
/// plus connect (`CONNECT_TIMEOUT`, 15 s) plus GATT setup
/// (`GATT_SETUP_TIMEOUT`, 10 s) plus assorted settle/poll waits comfortably
/// fits inside two minutes even on a bad attempt.
const BLE_GRACE_SECS: u64 = 120;

/// Liveness grace period for the setup HTTP server, the same 90 s
/// [`HTTP_GRACE_SECS`] gives the metrics one and for the same reasons: the
/// signal is "an acceptor finished waiting", six of its 15 s ticks fit inside
/// this, and the executor it shares is one a BLE session can monopolise for
/// seconds at a time.
const PROVISIONING_GRACE_SECS: u64 = 90;

/// The armed watchdog, from [`arm`] until reset.
///
/// A `CriticalSectionMutex` because this is a `static` and therefore has to be
/// `Sync`, and because [`feed_now`] must work from anywhere without an `await`
/// — feeding is two register writes, so the masked-interrupt window is far
/// shorter than any of the flash operations it is there to protect.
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

/// `true` if `ts` (a [`stamp_*`] timestamp) is more than `grace_secs` behind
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
/// For long, executor-monopolising operations that feed as they go — today,
/// only the OTA slot writer. See the module docs before adding a second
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
        let net_stale = stale(NET_HEARTBEAT_SECS.load(Ordering::Relaxed), now, NET_GRACE_SECS);
        let http_stale = stale(
            HTTP_HEARTBEAT_SECS.load(Ordering::Relaxed),
            now,
            HTTP_GRACE_SECS,
        );
        let ble_stale = stale(BLE_HEARTBEAT_SECS.load(Ordering::Relaxed), now, BLE_GRACE_SECS);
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
