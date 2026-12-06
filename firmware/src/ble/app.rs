//! The BLE application loop: scan, connect, run a session, repeat.
//!
//! One task, spawned by `main` with the handles [`crate::ble::start`] returned.
//! It is a task rather than a future stitched onto `main` because everything it
//! borrows is `'static` now — see [`crate::ble::start`] — and because the host
//! runner it races against is one too.
//!
//! Its three steps live in three places: the scan is here (the sink it polls is
//! [`crate::ble::scan`]), the connect is here, and everything past a GATT
//! client is [`crate::ble::session`].

use core::cell::Cell;

use defmt::{info, warn};
use embassy_futures::select::{Either3, select3};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use trouble_host::prelude::*;

use crate::ble::scan::AdvSink;
use crate::ble::{BleCentral, BleStack, MAX_SERVICES, Peer, session};
use crate::{metrics, status, wdt};

/// Give up on a connection attempt if the dongle does not advertise within
/// this window.
const SCAN_TIMEOUT: Duration = Duration::from_secs(20);
/// Scan duty cycle: a 6.875 ms window every 80 ms (~9%), which encodes as
/// 128 and 11 units of 0.625 ms in LE Set Scan Parameters. trouble's
/// `ScanConfig::default()` is `window == interval`, the receiver on 100% of
/// the time, and under coex that starves Wi-Fi for the whole
/// `SCAN_TIMEOUT`: measured on the C6, /metrics scrapes went from ~36 ms to
/// 1–12 s (TCP SYN retransmits) while the scan loop ran. These are the
/// values that measurement validated, and short windows keep each Wi-Fi
/// outage short. The dongle advertises far more often than every 80 ms.
const SCAN_INTERVAL: Duration = Duration::from_micros(80_000);
/// See [`SCAN_INTERVAL`].
const SCAN_WINDOW: Duration = Duration::from_micros(6_875);
/// After a first matching report, how long to wait for a second one that may
/// carry the other half of the data (name vs. manufacturer data).
const MERGE_WINDOW: Duration = Duration::from_millis(800);
/// How long to wait for the connection to be established.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Idle time before reconnecting after a session ended. BLE connection
/// establishment to the dongle fails transiently (HCI 0x3E) often enough that
/// reconnecting instantly would mostly produce failed attempts, and the dongle
/// wants a moment to notice it is alone again.
///
/// Also the first delay of the failure backoff: every round that produced no
/// counters doubles it, capped at [`RETRY_INTERVAL_MAX`], and the first one
/// that publishes resets it. The case that pays for itself is the machine
/// being switched off — the office one sleeps overnight — where the loop would
/// otherwise spend a 20 s scan every 10 s, forever, stealing coex airtime from
/// Wi-Fi for nothing (see [`SCAN_INTERVAL`] on what that costs).
const RETRY_INTERVAL: Duration = Duration::from_secs(10);
/// Cap on the backoff over consecutive failed rounds (see [`RETRY_INTERVAL`]).
///
/// Two minutes is well inside `session::BACKGROUND_STATS_INTERVAL`, so a
/// machine that comes back is picked up within the interval its counters would
/// have been re-read in anyway.
const RETRY_INTERVAL_MAX: Duration = Duration::from_secs(120);
/// How often the watchdog is stamped while waiting between rounds (see
/// [`idle`]). Short enough to leave the grace period most of its margin, and
/// the only periodic wake left in a round that has nothing to do.
const WDT_STAMP_INTERVAL: Duration = Duration::from_secs(5);
/// The ATT MTU exchange inside `GattClient::new` returns as soon as the link is
/// torn down, but a peer that keeps the link up and never answers holds it for
/// trouble-host's 30 s ATT transaction timeout, so it gets a shorter one of its
/// own.
const GATT_SETUP_TIMEOUT: Duration = Duration::from_secs(10);

/// Why a round produced no counters.
///
/// One value per way the path from "start scanning" to "the session published
/// something" can end early, so that the loop below can classify a round in
/// exactly one place instead of counting a failure at each of the five sites
/// that can produce one.
///
/// [`Self::as_str`] is deliberately label-shaped: REFACTOR.md item 4 wants
/// this as `jura_ble_rounds_total{result="failed", cause="..."}`, which is a
/// one-line change here once the rendering seam (and its golden test, in
/// `coffee_core::render`) is ready for it. Until then it is logged and
/// nothing more.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RoundFailure {
    /// Nothing matching advertised within [`SCAN_TIMEOUT`] — usually the
    /// machine being switched off or out of range.
    NoDongle,
    /// The controller refused or lost the connection attempt (HCI 0x3E is the
    /// common one on this dongle).
    ConnectFailed,
    /// The connection attempt never resolved within [`CONNECT_TIMEOUT`].
    ConnectTimeout,
    /// The link came up but the GATT client could not be built on it, either
    /// because the MTU exchange failed or because it never answered.
    GattSetup,
    /// A session ran and ended without ever publishing counters. It may still
    /// have refreshed the alert bitfield for minutes, so this is the least
    /// alarming of the five.
    SessionDied,
}

impl RoundFailure {
    /// Stable lowercase name, suitable as a metric label value.
    fn as_str(self) -> &'static str {
        match self {
            Self::NoDongle => "no_dongle",
            Self::ConnectFailed => "connect_failed",
            Self::ConnectTimeout => "connect_timeout",
            Self::GattSetup => "gatt_setup",
            Self::SessionDied => "session_died",
        }
    }
}

/// Scan, connect, run a session, repeat — forever.
///
/// Takes the `'static` handles [`crate::ble::start`] produced. The sink is
/// filled by the host runner task; this loop clears it, waits on it, and
/// reads it.
///
/// Everything that can go wrong in a round comes back as a [`RoundFailure`],
/// so the loop itself is the whole of the round bookkeeping: one
/// `record_round(false)`, one log line, one backoff.
#[embassy_executor::task]
pub async fn run(stack: &'static BleStack, mut central: BleCentral, sink: &'static AdvSink) {
    // Delay before the next round. Reset by a round that published counters,
    // doubled by one that did not — see [`RETRY_INTERVAL`].
    let mut retry = RETRY_INTERVAL;

    loop {
        let peer = find_dongle(&mut central, sink).await;

        let outcome = match peer {
            Some(peer) => attempt(stack, &mut central, peer).await,
            None => {
                status::set(status::SystemStatus::NoDongle);
                Err(RoundFailure::NoDongle)
            }
        };

        // The one place a round becomes a metric. Everything above logs what
        // it saw and returns; nothing above counts.
        match outcome {
            Ok(_) => retry = RETRY_INTERVAL,
            Err(cause) => {
                warn!(
                    "[ble] round failed ({}), retrying in {=u64} s",
                    cause.as_str(),
                    retry.as_secs()
                );
                metrics::record_round(false);
            }
        }

        idle(retry).await;
        if outcome.is_err() {
            retry = Duration::from_secs(
                retry
                    .as_secs()
                    .saturating_mul(2)
                    .min(RETRY_INTERVAL_MAX.as_secs()),
            );
        }
    }
}

/// Waits out the delay between two rounds, telling the watchdog it is a
/// deliberate idle rather than a wedge.
///
/// Every other wake point in a round stamps as it goes, so this is the only
/// gap that needs its own — and it is the only one that can approach `wdt`'s
/// 120 s BLE grace, because [`RETRY_INTERVAL_MAX`] *is* 120 s. A loop waiting
/// out its backoff against a machine that is switched off must not reboot the
/// board.
async fn idle(delay: Duration) {
    let until = Instant::now() + delay;
    loop {
        wdt::stamp_ble();
        let now = Instant::now();
        if now >= until {
            return;
        }
        Timer::after(WDT_STAMP_INTERVAL.min(until - now)).await;
    }
}

/// 1. Scan.
///
/// Borrows the central mutably because `Scanner` does, for the duration of
/// the scan.
async fn find_dongle(central: &mut BleCentral, sink: &'static AdvSink) -> Option<Peer> {
    status::set(status::SystemStatus::Scanning);
    sink.clear();
    let mut scanner = Scanner::new(central);
    let found = match scanner
        .scan(&ScanConfig {
            // Active: the name and the manufacturer data arrive in
            // separate reports, and the scan *response* carries half
            // of them.
            active: true,
            interval: SCAN_INTERVAL,
            window: SCAN_WINDOW,
            // trouble-host's default is off, which hands the host every
            // advertising report of every device in range.
            filter_duplicates: bt_hci::param::FilterDuplicates::Enabled,
            ..Default::default()
        })
        .await
    {
        Ok(session) => {
            // A scan can legitimately run for the whole `SCAN_TIMEOUT`
            // without a single report; stamp the watchdog heartbeat around
            // the wait rather than relying solely on the session's own wake
            // point, which this round has not reached yet.
            wdt::stamp_ble();
            let found = match with_timeout(SCAN_TIMEOUT, sink.wait()).await {
                // The local name and the manufacturer data may arrive in
                // separate reports (advertisement vs. scan response), so a
                // peer that arrives without its machine info gets one merge
                // window for the other report to land — and is taken anyway
                // if it does not, since the codec key is only *preferably*
                // from the advertisement (see below).
                Ok(peer) if peer.info.is_none() => Some(
                    with_timeout(MERGE_WINDOW, sink.wait())
                        .await
                        .unwrap_or(peer),
                ),
                Ok(peer) => Some(peer),
                Err(_) => None,
            };
            wdt::stamp_ble();
            drop(session);
            // A report that lands as the scan deadline expires can lose the
            // race above and leave `found` empty with the sink holding a
            // perfectly good peer. Take it: a peer without manufacturer data
            // is only missing the codec key, which `session::Session::open`
            // reads off the About characteristic before it does anything else
            // — and About is the authoritative source of it regardless.
            // Reporting "no dongle seen" for a dongle we are holding would
            // cost a whole retry interval for nothing.
            found.or_else(|| sink.peek())
        }
        Err(e) => {
            warn!("[scan] could not start scanning: {:?}", e);
            None
        }
    };
    if found.is_none() {
        warn!("[scan] no BlueFrog dongle seen");
    }
    found
}

/// 2-5. Connect, hand the link to the session, and tear it down again.
///
/// Returns how many statistics refreshes published, or why none did. A
/// session that ran but never published counts as [`RoundFailure::SessionDied`]
/// — the same rule as before, where it was a `record_round(false)` at the
/// bottom of the loop.
async fn attempt(
    stack: &'static BleStack,
    central: &mut BleCentral,
    peer: Peer,
) -> Result<u32, RoundFailure> {
    // ---------------------------------------------------------------
    // 2. Connect.
    // ---------------------------------------------------------------
    status::set(status::SystemStatus::Connecting);
    let addr = peer.addr;
    let accept_list = [Address::new(peer.kind, addr)];
    let connect_config = ConnectConfig {
        // trouble's default is 80 ms, which makes the discovery +
        // handshake round trips slow enough to matter against the
        // dongle's ~20 s unattended-connection timeout.
        connect_params: RequestedConnParams {
            // Not too aggressive: the BlueFrog is an old BLE module
            // and establishment already fails transiently (0x3E) at
            // 15 ms.
            min_connection_interval: Duration::from_millis(30),
            max_connection_interval: Duration::from_millis(50),
            max_latency: 0,
            min_event_length: Duration::from_secs(0),
            max_event_length: Duration::from_secs(0),
            supervision_timeout: Duration::from_secs(5),
        },
        // The initiator's scan: 62.5 ms window and interval (100 units of
        // 0.625 ms), the values connections to the dongle were validated with.
        scan_config: ScanConfig {
            active: true,
            filter_accept_list: &accept_list,
            interval: Duration::from_micros(62_500),
            window: Duration::from_micros(62_500),
            ..Default::default()
        },
    };

    let conn = match with_timeout(CONNECT_TIMEOUT, central.connect(&connect_config)).await {
        Ok(Ok(conn)) => conn,
        Ok(Err(e)) => {
            warn!("[ble] connect failed: {:?}", e);
            return Err(RoundFailure::ConnectFailed);
        }
        Err(_) => {
            warn!("[ble] connect timed out");
            return Err(RoundFailure::ConnectTimeout);
        }
    };
    info!("[ble] connected to {:?}", conn.peer_address());

    // The GATT client exchanges the ATT MTU on construction, asking
    // for the packet pool's MTU (251 - 4 = 247 by default). A peer
    // that keeps the link up and never answers would hold the
    // exchange for 30 s, hence the shorter timeout.
    let client = match with_timeout(
        GATT_SETUP_TIMEOUT,
        GattClient::<_, _, MAX_SERVICES>::new(stack, &conn),
    )
    .await
    {
        Ok(Ok(client)) => client,
        Ok(Err(e)) => {
            warn!("[gatt] client setup failed: {:?}", e);
            conn.disconnect();
            return Err(RoundFailure::GattSetup);
        }
        Err(_) => {
            warn!("[gatt] client setup timed out (link died during MTU exchange?)");
            conn.disconnect();
            return Err(RoundFailure::GattSetup);
        }
    };
    info!("[gatt] negotiated att mtu = {=u16}", conn.att_mtu());

    status::set(status::SystemStatus::Connected);
    metrics::set_connected(true);

    // Statistics refreshes this session completed. A session that dies
    // before its first one counts as a failed refresh; one that ran
    // for a while and then dropped only counts as a disconnect.
    // `Cell` because the session future below borrows it while it runs.
    let refreshes = Cell::new(0u32);

    let session = async {
        // Discovery, the first heartbeat and About; then the loop that
        // keeps the alerts and the counters fresh until the link goes.
        // Only errors that end a session escape it — see
        // `crate::ble::session`.
        match session::Session::open(&client, peer).await? {
            Some(mut session) => session.run(&refreshes).await,
            // No codec key from either the advertisement or About:
            // also the only place naming the session's output type,
            // since `run` above never returns `Ok`.
            None => Ok::<(), BleHostError<_>>(()),
        }
    };

    // An ATT request outstanding on a dropped link waits out the 30 s
    // ATT transaction timeout, and `client.task()` only ends once the
    // host has processed the disconnection, so the watcher ends the
    // session as soon as the link leaves `Connected` — including when
    // trouble-host itself asked for the disconnect. A persistent
    // session has no overall budget: it ends when the link, the GATT
    // client or a request does.
    let link_watch = async {
        while conn.is_connected() {
            Timer::after(Duration::from_millis(200)).await;
        }
    };

    match select3(client.task(), session, link_watch).await {
        Either3::First(Err(e)) => warn!("[gatt] client task ended: {:?}", e),
        Either3::First(Ok(())) => warn!("[gatt] client task ended"),
        Either3::Second(Err(e)) => warn!("[ble] session failed: {:?}", e),
        Either3::Second(Ok(())) => warn!("[ble] session gave up"),
        Either3::Third(()) => warn!("[ble] link dropped"),
    }

    info!(
        "[ble] session ended after {=u32} statistics refresh(es)",
        refreshes.get()
    );
    metrics::set_connected(false);
    crate::brew::reset();
    crate::care::reset();
    // Back to `Scanning` immediately rather than waiting out
    // `RETRY_INTERVAL` showing a stale `Connected`; the top of the
    // next iteration will set it again regardless.
    status::set(status::SystemStatus::Scanning);

    // No goodbye write: a session only ends on error or link loss, so
    // the link is usually gone already and the write would only add a
    // timeout to the teardown.
    conn.disconnect();
    drop(client);
    // Give the host a moment to process the disconnect before the
    // connection slot is released.
    Timer::after(Duration::from_millis(500)).await;
    drop(conn);

    // Only a session that never got as far as its counters counts as a
    // failed refresh; the drop itself is counted by `set_connected`.
    if refreshes.get() == 0 {
        return Err(RoundFailure::SessionDied);
    }
    Ok(refreshes.get())
}
