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
use crate::ble::{BleCentral, BleStack, MAX_SERVICES, session};
use crate::{metrics, status, wdt};

/// Give up on a connection attempt if the dongle does not advertise within
/// this window.
const SCAN_TIMEOUT: Duration = Duration::from_secs(20);
/// Scan duty cycle. trouble's `ScanConfig::default()` is `window == interval`
/// — the receiver on 100% of the time — and under coex that starves Wi-Fi
/// outright for the whole `SCAN_TIMEOUT`: measured on the C6, /metrics
/// scrapes went from ~36 ms to 1–12 s (TCP SYN retransmits) whenever the
/// machine was out of range and the scan loop was running. The classic BLE
/// background-scan pairing (112.5 ms window every 1.28 s ≈ 9% duty) leaves
/// Wi-Fi its airtime; the dongle advertises far more often than once per
/// interval, so discovery still lands in the first window or two.
const SCAN_INTERVAL: Duration = Duration::from_micros(1_280_000);
/// See [`SCAN_INTERVAL`].
const SCAN_WINDOW: Duration = Duration::from_micros(112_500);
/// After a first matching report, how long to wait for a second one that may
/// carry the other half of the data (name vs. manufacturer data).
const MERGE_WINDOW: Duration = Duration::from_millis(800);
/// How long to wait for the connection to be established.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Idle time before reconnecting after a session ended. BLE connection
/// establishment to the dongle fails transiently (HCI 0x3E) often enough that
/// reconnecting instantly would mostly produce failed attempts, and the dongle
/// wants a moment to notice it is alone again.
const RETRY_INTERVAL: Duration = Duration::from_secs(10);
/// The ATT MTU exchange inside `GattClient::new` never resolves if the link
/// dies underneath it, so it gets its own timeout.
const GATT_SETUP_TIMEOUT: Duration = Duration::from_secs(10);

/// Scan, connect, run a session, repeat — forever.
///
/// Takes the `'static` handles [`crate::ble::start`] produced. The sink is
/// filled by the host runner task; this loop only clears and reads it.
#[embassy_executor::task]
pub async fn run(stack: &'static BleStack, mut central: BleCentral, sink: &'static AdvSink) {
    loop {
        // ---------------------------------------------------------------
        // 1. Scan.
        // ---------------------------------------------------------------
        status::set(status::SystemStatus::Scanning);
        sink.clear();
        let mut scanner = Scanner::new(central);
        let scan_result = match scanner
            .scan(&ScanConfig {
                // Active: the name and the manufacturer data arrive in
                // separate reports, and the scan *response* carries half
                // of them.
                active: true,
                interval: SCAN_INTERVAL,
                window: SCAN_WINDOW,
                ..Default::default()
            })
            .await
        {
            Ok(session) => {
                let deadline = Instant::now() + SCAN_TIMEOUT;
                let mut found = None;
                // The local name and the manufacturer data may arrive in
                // separate reports (advertisement vs. scan response), so
                // once we have a match give the other report a moment to
                // land before committing.
                let mut first_seen: Option<Instant> = None;
                while Instant::now() < deadline {
                    if let Some(peer) = sink.peek() {
                        let settled = match first_seen {
                            None => {
                                first_seen = Some(Instant::now());
                                false
                            }
                            Some(t) => t.elapsed() >= MERGE_WINDOW,
                        };
                        if peer.info.is_some() || settled {
                            found = Some(peer);
                            break;
                        }
                    }
                    // A scan can legitimately run for the whole
                    // `SCAN_TIMEOUT`; stamp the watchdog heartbeat here
                    // too rather than relying solely on the main session
                    // wake point below, which this loop hasn't reached
                    // yet.
                    wdt::stamp_ble();
                    Timer::after(Duration::from_millis(100)).await;
                }
                drop(session);
                found
            }
            Err(e) => {
                warn!("[scan] could not start scanning: {:?}", e);
                None
            }
        };
        central = scanner.into_inner();

        let Some(peer) = scan_result else {
            warn!("[scan] no BlueFrog dongle seen, retrying later");
            status::set(status::SystemStatus::NoDongle);
            metrics::record_round(false);
            Timer::after(RETRY_INTERVAL).await;
            continue;
        };

        // ---------------------------------------------------------------
        // 2. Connect.
        // ---------------------------------------------------------------
        status::set(status::SystemStatus::Connecting);
        let addr = peer.addr;
        let accept_list = [(peer.kind, &addr)];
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
            scan_config: ScanConfig {
                active: true,
                filter_accept_list: &accept_list,
                ..Default::default()
            },
        };

        let conn = match with_timeout(CONNECT_TIMEOUT, central.connect(&connect_config)).await {
            Ok(Ok(conn)) => conn,
            Ok(Err(e)) => {
                warn!("[ble] connect failed: {:?}", e);
                metrics::record_round(false);
                Timer::after(RETRY_INTERVAL).await;
                continue;
            }
            Err(_) => {
                warn!("[ble] connect timed out");
                metrics::record_round(false);
                Timer::after(RETRY_INTERVAL).await;
                continue;
            }
        };
        info!("[ble] connected to {:?}", conn.peer_address());

        // The GATT client exchanges the ATT MTU on construction, asking
        // for the packet pool's MTU (251 - 4 = 247 by default). The
        // exchange never resolves if the link dies underneath it, hence
        // the timeout.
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
                metrics::record_round(false);
                Timer::after(RETRY_INTERVAL).await;
                continue;
            }
            Err(_) => {
                warn!("[gatt] client setup timed out (link died during MTU exchange?)");
                conn.disconnect();
                metrics::record_round(false);
                Timer::after(RETRY_INTERVAL).await;
                continue;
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

        // If the dongle drops us mid-handshake, an outstanding ATT request
        // would never get its response, so watch the link instead of
        // waiting forever. A persistent session has no overall budget: it
        // ends when the link, the GATT client or a request does.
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
        // Only a session that never got as far as its counters counts as a
        // failed refresh; the drop itself is counted by `set_connected`.
        if refreshes.get() == 0 {
            metrics::record_round(false);
        }
        metrics::set_connected(false);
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

        Timer::after(RETRY_INTERVAL).await;
    }
}
