#![no_std]
#![no_main]
#![deny(
    clippy::mem_forget,
    reason = "mem::forget is generally not safe to do with esp_hal types, especially those \
    holding buffers for the duration of a data transfer."
)]
#![deny(clippy::large_stack_frames)]

use core::cell::RefCell;

use bt_hci::controller::ExternalController;
use defmt::{info, warn};
use embassy_executor::Spawner;
use embassy_futures::select::{Either, Either3, select, select3};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use esp_backtrace as _;
use esp_hal::clock::CpuClock;
use esp_hal::timer::timg::TimerGroup;
use esp_println as _;
use esp_radio::ble::controller::BleConnector;
use jura_protocol as jura;
use trouble_host::prelude::*;

extern crate alloc;

const CONNECTIONS_MAX: usize = 1;
const L2CAP_CHANNELS_MAX: usize = 1;

/// How many primary services the GATT client can remember.
const MAX_SERVICES: usize = 4;

/// Give up on a round if the dongle does not advertise within this window.
const SCAN_TIMEOUT: Duration = Duration::from_secs(20);
/// After a first matching report, how long to wait for a second one that may
/// carry the other half of the data (name vs. manufacturer data).
const MERGE_WINDOW: Duration = Duration::from_millis(800);
/// How long to wait for the connection to be established.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Hard cap on one connected round (discovery + handshake + stats read).
const ROUND_BUDGET: Duration = Duration::from_secs(45);
/// Idle time between two rounds.
const ROUND_INTERVAL: Duration = Duration::from_secs(60);
/// Retry sooner after a failed round: BLE connection establishment to the
/// dongle fails transiently (HCI 0x3E) often enough that waiting the full
/// round interval would hurt.
const RETRY_INTERVAL: Duration = Duration::from_secs(10);
/// The ATT MTU exchange inside `GattClient::new` never resolves if the link
/// dies underneath it, so it gets its own timeout.
const GATT_SETUP_TIMEOUT: Duration = Duration::from_secs(10);
/// The dongle drops an unattended connection ~20 s after it was established
/// and wants a heartbeat at least every ~10 s; stay well inside that.
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(6);
/// Settle time between writing the statistics query and the first read-back.
const STATS_SETTLE: Duration = Duration::from_millis(1200);
const STATS_POLL_INTERVAL: Duration = Duration::from_millis(500);
const STATS_POLL_ATTEMPTS: usize = 20;

/// Largest statistics blob we are prepared to read.
const STATS_BUF_LEN: usize = 256;

// Advertising data types we look at while scanning.
const AD_SHORTENED_NAME: u8 = 0x08;
const AD_COMPLETE_NAME: u8 = 0x09;
const AD_MANUFACTURER_DATA: u8 = 0xFF;

// This creates a default app-descriptor required by the esp-idf bootloader.
// For more information see: <https://docs.espressif.com/projects/esp-idf/en/stable/esp32/api-reference/system/app_image_format.html#application-description>
esp_bootloader_esp_idf::esp_app_desc!();

/// `jura_protocol` stores UUIDs as `u128`; 128-bit GATT UUIDs go on the wire
/// little-endian, which is exactly what `Uuid::Uuid128` holds.
const fn uuid(raw: u128) -> Uuid {
    Uuid::new_long(raw.to_le_bytes())
}

/// A dongle we found while scanning.
#[derive(Clone, Copy)]
struct Peer {
    kind: AddrKind,
    addr: BdAddr,
    /// From the advertisement's manufacturer data, when it was present and
    /// long enough. The About characteristic is the authoritative fallback.
    info: Option<jura::MachineInfo>,
}

/// Collects matching advertisement reports for the application loop.
///
/// `EventHandler` callbacks are invoked synchronously from the host's rx
/// runner, so this only latches data; the application polls [`Self::peek`].
struct AdvSink {
    peer: RefCell<Option<Peer>>,
}

impl AdvSink {
    const fn new() -> Self {
        Self {
            peer: RefCell::new(None),
        }
    }

    fn clear(&self) {
        *self.peer.borrow_mut() = None;
    }

    fn peek(&self) -> Option<Peer> {
        *self.peer.borrow()
    }

    fn consider(&self, kind: AddrKind, addr: BdAddr, data: &[u8]) {
        let mut name_match = false;
        let mut mfg_match = false;
        let mut info = None;

        let mut rest = data;
        while rest.len() >= 2 {
            let len = rest[0] as usize;
            if len == 0 || len + 1 > rest.len() {
                break;
            }
            let ad_type = rest[1];
            let payload = &rest[2..1 + len];
            match ad_type {
                AD_SHORTENED_NAME | AD_COMPLETE_NAME => {
                    if let Ok(name) = core::str::from_utf8(payload)
                        && name.starts_with(jura::ADV_NAME_PREFIX)
                    {
                        name_match = true;
                    }
                }
                AD_MANUFACTURER_DATA if payload.len() >= 2 => {
                    let company = u16::from_le_bytes([payload[0], payload[1]]);
                    if company == jura::MANUFACTURER_ID {
                        mfg_match = true;
                        info = jura::MachineInfo::parse(&payload[2..]);
                        if info.is_none() {
                            warn!(
                                "[scan] manufacturer data too short ({} bytes): {=[u8]:02x}",
                                payload.len() - 2,
                                &payload[2..]
                            );
                        }
                    }
                }
                _ => {}
            }
            rest = &rest[1 + len..];
        }

        if !(name_match || mfg_match) {
            return;
        }

        let mut slot = self.peer.borrow_mut();
        match slot.as_mut() {
            // Name and manufacturer data can arrive in separate reports
            // (advertisement vs. scan response); merge them.
            Some(existing) if existing.addr == addr => {
                if existing.info.is_none() && info.is_some() {
                    existing.info = info;
                    if let Some(i) = info {
                        log_machine_info("scan", &i);
                    }
                }
            }
            Some(_) => {}
            None => {
                info!(
                    "[scan] found dongle at {:?} (name match {}, mfg match {})",
                    addr, name_match, mfg_match
                );
                if let Some(i) = info {
                    log_machine_info("scan", &i);
                }
                *slot = Some(Peer { kind, addr, info });
            }
        }
    }
}

impl EventHandler for AdvSink {
    fn on_adv_reports(&self, reports: LeAdvReportsIter) {
        for report in reports {
            match report {
                Ok(r) => self.consider(r.addr_kind, r.addr, r.data),
                Err(_) => warn!("[scan] malformed advertising report"),
            }
        }
    }

    fn on_ext_adv_reports(&self, reports: LeExtAdvReportsIter) {
        for report in reports {
            match report {
                Ok(r) => self.consider(r.addr_kind, r.addr, r.data),
                Err(_) => warn!("[scan] malformed extended advertising report"),
            }
        }
    }
}

fn log_machine_info(src: &str, info: &jura::MachineInfo) {
    info!(
        "[{}] key=0x{=u8:02x} bluefrog=V{=u8:02}.{=u8:02} article={=u16} machine={=u16} serial={=u16}",
        src,
        info.key,
        info.bf_ver_major,
        info.bf_ver_minor,
        info.article_number,
        info.machine_number,
        info.serial_number
    );
    match info.prod_date() {
        Some((y, m, d)) => info!("[{}] produced {=u16}-{=u8:02}-{=u8:02}", src, y, m, d),
        None => info!("[{}] production date not set", src),
    }
}

/// Logs the DHCP-acquired address once Wi-Fi comes up.
///
/// Its own task so that a down or misconfigured network never delays the BLE
/// polling loop.
#[embassy_executor::task]
async fn log_address(stack: embassy_net::Stack<'static>) {
    firmware::net::wait_for_ip(&stack).await;
}

#[allow(
    clippy::large_stack_frames,
    reason = "it's not unusual to allocate larger buffers etc. in main"
)]
#[esp_rtos::main]
async fn main(spawner: Spawner) -> ! {
    // generator version: 1.3.0
    // generator parameters: --chip esp32c6 -o unstable-hal -o alloc -o embassy -o wifi -o ble-trouble -o defmt -o esp-backtrace

    let config = esp_hal::Config::default().with_cpu_clock(CpuClock::max());
    let peripherals = esp_hal::init(config);

    esp_alloc::heap_allocator!(#[esp_hal::ram(reclaimed)] size: 65536);
    // COEX needs more RAM - so we've added some more
    esp_alloc::heap_allocator!(size: 64 * 1024);

    let timg0 = TimerGroup::new(peripherals.TIMG0);
    let sw_interrupt =
        esp_hal::interrupt::software::SoftwareInterruptControl::new(peripherals.SW_INTERRUPT);
    esp_rtos::start(timg0.timer0, sw_interrupt.software_interrupt0);

    info!("Embassy initialized!");

    let (wifi_controller, wifi_interfaces) =
        esp_radio::wifi::new(peripherals.WIFI, Default::default())
            .expect("Failed to initialize Wi-Fi controller");

    let net_stack = firmware::net::start(
        &spawner,
        wifi_controller,
        wifi_interfaces,
        firmware::net::WifiConfig::from_env(),
        esp_hal::rng::Rng::new(),
    )
    .await;
    // The BLE loop below must never wait on Wi-Fi: both the metrics server and
    // the address logging run as their own tasks, and answer/log whenever the
    // link happens to be up.
    spawner.spawn(
        firmware::http::serve(net_stack).expect("Failed to spawn the metrics HTTP server task"),
    );
    spawner.spawn(log_address(net_stack).expect("Failed to spawn the address-logging task"));

    // find more examples https://github.com/embassy-rs/trouble/tree/main/examples/esp32
    let transport = BleConnector::new(peripherals.BT, Default::default()).unwrap();
    let ble_controller = ExternalController::<_, 1>::new(transport);
    let mut resources: HostResources<DefaultPacketPool, CONNECTIONS_MAX, L2CAP_CHANNELS_MAX> =
        HostResources::new();
    let stack = trouble_host::new(ble_controller, &mut resources);
    let Host {
        central,
        mut runner,
        ..
    } = stack.build();

    let sink = AdvSink::new();
    let sink = &sink;

    let app = async {
        let mut central = central;

        loop {
            // ---------------------------------------------------------------
            // 1. Scan.
            // ---------------------------------------------------------------
            sink.clear();
            let mut scanner = Scanner::new(central);
            let scan_result = match scanner
                .scan(&ScanConfig {
                    active: true,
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
                firmware::metrics::record_round(false);
                Timer::after(ROUND_INTERVAL).await;
                continue;
            };

            // ---------------------------------------------------------------
            // 2. Connect.
            // ---------------------------------------------------------------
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
                    firmware::metrics::record_round(false);
                    Timer::after(RETRY_INTERVAL).await;
                    continue;
                }
                Err(_) => {
                    warn!("[ble] connect timed out");
                    firmware::metrics::record_round(false);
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
                GattClient::<_, _, MAX_SERVICES>::new(&stack, &conn),
            )
            .await
            {
                Ok(Ok(client)) => client,
                Ok(Err(e)) => {
                    warn!("[gatt] client setup failed: {:?}", e);
                    conn.disconnect();
                    firmware::metrics::record_round(false);
                    Timer::after(RETRY_INTERVAL).await;
                    continue;
                }
                Err(_) => {
                    warn!("[gatt] client setup timed out (link died during MTU exchange?)");
                    conn.disconnect();
                    firmware::metrics::record_round(false);
                    Timer::after(RETRY_INTERVAL).await;
                    continue;
                }
            };
            info!("[gatt] negotiated att mtu = {=u16}", conn.att_mtu());

            let session = async {
                let services = client.services_by_uuid(&uuid(jura::uuids::SERVICE)).await?;
                let service = services.first().ok_or(Error::NotFound)?;
                info!("[gatt] BlueFrog service at {:?}", service.handle_range());

                // -----------------------------------------------------------
                // 3. Heartbeat as early as possible: discover P-Mode first and
                //    write to it before doing the rest of the discovery (only
                //    possible when the advertisement already gave us a key).
                // -----------------------------------------------------------
                let p_mode: Characteristic<[u8]> = client
                    .characteristic_by_uuid(service, &uuid(jura::uuids::P_MODE))
                    .await?;

                let mut last_heartbeat = Instant::now();
                if let Some(info) = peer.info {
                    client
                        .write_characteristic(&p_mode, &jura::heartbeat(info.key))
                        .await?;
                    info!("[ble] heartbeat sent");
                }

                let about: Characteristic<[u8]> = client
                    .characteristic_by_uuid(service, &uuid(jura::uuids::ABOUT))
                    .await?;
                let stats_cmd: Characteristic<[u8]> = client
                    .characteristic_by_uuid(service, &uuid(jura::uuids::STATS_CMD))
                    .await?;
                let stats_data: Characteristic<[u8]> = client
                    .characteristic_by_uuid(service, &uuid(jura::uuids::STATS_DATA))
                    .await?;

                // -----------------------------------------------------------
                // 4. About (not encoded, authoritative key source).
                // -----------------------------------------------------------
                let mut about_buf = [0u8; 64];
                let about_len = client.read_characteristic(&about, &mut about_buf).await?;
                info!(
                    "[about] {} bytes: {=[u8]:02x}",
                    about_len,
                    &about_buf[..about_len]
                );
                let about_info = jura::MachineInfo::parse(&about_buf[..about_len]);
                if let Some(info) = about_info {
                    log_machine_info("about", &info);
                }

                let key = match about_info.or(peer.info).map(|i| i.key) {
                    Some(key) => key,
                    None => {
                        warn!("[ble] no codec key from advertisement or About, aborting round");
                        return Ok(());
                    }
                };

                if peer.info.is_none() {
                    // Could not heartbeat earlier for lack of a key.
                    client
                        .write_characteristic(&p_mode, &jura::heartbeat(key))
                        .await?;
                    last_heartbeat = Instant::now();
                    info!("[ble] heartbeat sent");
                }

                // -----------------------------------------------------------
                // 5a. Write the statistics query.
                // -----------------------------------------------------------
                // Plaintext form of what we write, for the read-back compare:
                // only byte 0 carries the key. Do NOT put the key in the last
                // byte (as protocol-bt-cpp does): bytes 3-4 are the product
                // mask and clobbering the trailing 0xFF with the key makes
                // the machine omit some counters (verified on the EF562M:
                // 0x30/0x3F read 0 with `..FF 2A`, real values with `..FF FF`).
                let mut plain = jura::stats::QUERY_LIFETIME_ALL;
                plain[0] = key;

                let mut cmd = jura::stats::QUERY_LIFETIME_ALL;
                jura::encode_command(&mut cmd, key, false);
                info!(
                    "[stats] query plain {=[u8]:02x} encoded {=[u8]:02x}",
                    &plain[..],
                    &cmd[..]
                );
                client.write_characteristic(&stats_cmd, &cmd).await?;

                // 5b. Let the machine work on it.
                Timer::after(STATS_SETTLE).await;

                // -----------------------------------------------------------
                // 5c. Poll the command characteristic until it changes.
                //
                // Public reverse-engineering disagrees on the exact "ready"
                // marker (byte 0 == 0x0E vs != 0x0E), so log every attempt and
                // treat "differs from what we wrote" as ready, proceeding
                // anyway once the attempts run out.
                // -----------------------------------------------------------
                let mut ready = false;
                for attempt in 0..STATS_POLL_ATTEMPTS {
                    if last_heartbeat.elapsed() >= HEARTBEAT_INTERVAL {
                        client
                            .write_characteristic(&p_mode, &jura::heartbeat(key))
                            .await?;
                        last_heartbeat = Instant::now();
                        info!("[ble] heartbeat sent");
                    }

                    let mut buf = [0u8; 32];
                    let n = client.read_characteristic(&stats_cmd, &mut buf).await?;
                    let raw_first = if n > 0 { buf[0] } else { 0 };
                    jura::decode_unchecked(&mut buf[..n], key);
                    info!(
                        "[stats] poll {} -> {} bytes, raw[0]=0x{=u8:02x}, decoded {=[u8]:02x}",
                        attempt,
                        n,
                        raw_first,
                        &buf[..n]
                    );

                    // Empirically verified on the EF562M (2026-07-30): after
                    // ~5 s the decoded read-back starts with 0x0E, which is
                    // the "command succeeded" marker (protocol-bt-cpp's code
                    // is right, its README has it backwards).
                    if n > 0 && buf[0] == 0x0E {
                        info!("[stats] ready marker 0x0E seen");
                        ready = true;
                        break;
                    }
                    // Fallback: any change from what we wrote (compare only
                    // the overlapping prefix; a differing length alone is not
                    // evidence of a state change).
                    let m = n.min(plain.len());
                    if m > 0 && buf[..m] != plain[..m] {
                        info!("[stats] read-back differs from the query: assuming ready");
                        ready = true;
                        break;
                    }
                    Timer::after(STATS_POLL_INTERVAL).await;
                }
                if !ready {
                    warn!("[stats] never saw a change, reading the data anyway");
                }

                // -----------------------------------------------------------
                // 5d. Read and decode the statistics blob.
                // -----------------------------------------------------------
                if last_heartbeat.elapsed() >= HEARTBEAT_INTERVAL {
                    client
                        .write_characteristic(&p_mode, &jura::heartbeat(key))
                        .await?;
                    info!("[ble] heartbeat sent");
                }

                let mut data = [0u8; STATS_BUF_LEN];
                // `read_characteristic_long` falls back to blob reads when the
                // negotiated MTU cannot carry the whole value in one go.
                let n = client
                    .read_characteristic_long(&stats_data, &mut data)
                    .await?;
                info!("[stats] data {} bytes raw: {=[u8]:02x}", n, &data[..n]);
                jura::decode_unchecked(&mut data[..n], key);
                info!("[stats] data decoded: {=[u8]:02x}", &data[..n]);

                for (code, count) in jura::stats::counters(&data[..n]) {
                    if code == 0 {
                        info!("[stats] block 0 (total) = {=u32}", count);
                    } else {
                        info!(
                            "[stats] 0x{=u8:02x} {} = {=u32}",
                            code,
                            jura::stats::product_name_ef562(code).unwrap_or("?"),
                            count
                        );
                    }
                }

                // Hand the counters to the /metrics endpoint.
                firmware::metrics::publish(
                    jura::stats::counters(&data[..n]),
                    about_info.or(peer.info).map(Into::into),
                    Instant::now(),
                );

                // -----------------------------------------------------------
                // 5e. Maintenance counters (mode-4 query; six 2-byte
                // big-endian values, layout verified against the JURA app).
                // -----------------------------------------------------------
                let mut cmd = jura::stats::QUERY_MAINTENANCE_COUNTERS;
                jura::encode_command(&mut cmd, key, false);
                client.write_characteristic(&stats_cmd, &cmd).await?;
                Timer::after(STATS_SETTLE).await;

                for attempt in 0..STATS_POLL_ATTEMPTS {
                    if last_heartbeat.elapsed() >= HEARTBEAT_INTERVAL {
                        client
                            .write_characteristic(&p_mode, &jura::heartbeat(key))
                            .await?;
                        last_heartbeat = Instant::now();
                        info!("[ble] heartbeat sent");
                    }

                    let mut buf = [0u8; 32];
                    let n = client.read_characteristic(&stats_cmd, &mut buf).await?;
                    jura::decode_unchecked(&mut buf[..n], key);
                    info!("[care] poll {} -> decoded {=[u8]:02x}", attempt, &buf[..n]);
                    if n > 0 && buf[0] == 0x0E {
                        break;
                    }
                    Timer::after(STATS_POLL_INTERVAL).await;
                }

                let mut care = [0u8; STATS_BUF_LEN];
                let n = client
                    .read_characteristic_long(&stats_data, &mut care)
                    .await?;
                jura::decode_unchecked(&mut care[..n], key);

                let mut care_values = [0u16; 6];
                for (slot, (kind, count)) in care_values
                    .iter_mut()
                    .zip(jura::stats::maintenance_counters(&care[..n]))
                {
                    info!("[care] {} = {=u16}", kind, count);
                    *slot = count;
                }
                firmware::metrics::publish_care(care_values);

                // -----------------------------------------------------------
                // 6. Say goodbye.
                // -----------------------------------------------------------
                client
                    .write_characteristic(&p_mode, &jura::goodbye(key))
                    .await?;
                info!("[ble] goodbye sent");

                Ok::<(), BleHostError<_>>(())
            };

            // If the dongle drops us mid-handshake, an outstanding ATT request
            // would never get its response, so watch the link and cap the
            // whole round instead of waiting forever.
            let link_watch = async {
                while conn.is_connected() {
                    Timer::after(Duration::from_millis(200)).await;
                }
            };

            let round_ok =
                match with_timeout(ROUND_BUDGET, select3(client.task(), session, link_watch)).await
                {
                    Ok(Either3::First(Err(e))) => {
                        warn!("[gatt] client task ended: {:?}", e);
                        false
                    }
                    Ok(Either3::First(Ok(()))) => false,
                    Ok(Either3::Second(Err(e))) => {
                        warn!("[ble] round failed: {:?}", e);
                        false
                    }
                    Ok(Either3::Second(Ok(()))) => {
                        info!("[ble] round complete");
                        true
                    }
                    Ok(Either3::Third(())) => {
                        warn!("[ble] link dropped mid-round");
                        false
                    }
                    Err(_) => {
                        warn!("[ble] round exceeded its time budget");
                        false
                    }
                };

            firmware::metrics::record_round(round_ok);

            conn.disconnect();
            drop(client);
            // Give the host a moment to process the disconnect before the
            // connection slot is released.
            Timer::after(Duration::from_millis(500)).await;
            drop(conn);

            Timer::after(if round_ok { ROUND_INTERVAL } else { RETRY_INTERVAL }).await;
        }
    };

    match select(runner.run_with_handler(sink), app).await {
        Either::First(Err(e)) => warn!("[host] runner stopped: {:?}", e),
        Either::First(Ok(())) => warn!("[host] runner stopped"),
        Either::Second(()) => warn!("[app] application loop stopped"),
    }

    loop {
        Timer::after(Duration::from_secs(60)).await;
    }
}
