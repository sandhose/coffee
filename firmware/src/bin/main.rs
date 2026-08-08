#![no_std]
#![no_main]
#![deny(
    clippy::mem_forget,
    reason = "mem::forget is generally not safe to do with esp_hal types, especially those \
    holding buffers for the duration of a data transfer."
)]
#![deny(clippy::large_stack_frames)]

use core::cell::{Cell, RefCell};

use bt_hci::controller::ExternalController;
use defmt::{info, warn};
use embassy_executor::Spawner;
use embassy_futures::select::{Either, Either3, select, select3};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use esp_backtrace as _;
use esp_hal::clock::CpuClock;
use esp_hal::rmt::{Rmt, TxChannelConfig, TxChannelCreator};
use esp_hal::system::software_reset;
use esp_hal::timer::timg::TimerGroup;
use esp_println as _;
use esp_radio::ble::controller::BleConnector;
use firmware::ble::{MAX_SERVICES, Peer, log_machine_info};
use jura_protocol as jura;
use trouble_host::prelude::*;

extern crate alloc;

const CONNECTIONS_MAX: usize = 1;
const L2CAP_CHANNELS_MAX: usize = 1;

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

// Advertising data types we look at while scanning.
const AD_SHORTENED_NAME: u8 = 0x08;
const AD_COMPLETE_NAME: u8 = 0x09;
const AD_MANUFACTURER_DATA: u8 = 0xFF;

// This creates a default app-descriptor required by the esp-idf bootloader.
// For more information see: <https://docs.espressif.com/projects/esp-idf/en/stable/esp32/api-reference/system/app_image_format.html#application-description>
esp_bootloader_esp_idf::esp_app_desc!();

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

    // Boot diagnostics: why did we come up, and how many times has that
    // happened? Both are cheap boot-time facts exposed on `/metrics` (see
    // `firmware::metrics`) rather than anything gated on Wi-Fi or BLE.
    let boot_count = firmware::metrics::record_boot();
    let reset_reason = esp_hal::rtc_cntl::reset_reason(esp_hal::system::Cpu::ProCpu);
    info!(
        "boot: #{=u32}, reset reason {}",
        boot_count,
        defmt::Debug2Format(&reset_reason)
    );
    firmware::status::set(firmware::status::SystemStatus::Booting);

    esp_alloc::heap_allocator!(#[esp_hal::ram(reclaimed)] size: 65536);
    // COEX needs more RAM - so we've added some more
    esp_alloc::heap_allocator!(size: 64 * 1024);

    let timg0 = TimerGroup::new(peripherals.TIMG0);
    // Armed before `esp_rtos::start`: a panic or a wedged task during Wi-Fi/BLE
    // bring-up should reboot too, not just once the feeder task itself is
    // running (see `firmware::wdt`). The timer stays in that module from here
    // on, so that the OTA writer can feed it synchronously.
    firmware::wdt::arm(timg0.wdt);
    let sw_interrupt =
        esp_hal::interrupt::software::SoftwareInterruptControl::new(peripherals.SW_INTERRUPT);
    esp_rtos::start(timg0.timer0, sw_interrupt.software_interrupt0);

    info!("Embassy initialized!");

    spawner.spawn(firmware::wdt::feeder().expect("Failed to spawn the watchdog feeder task"));

    // Flash: the partition table, the boot's slot identity, and the brew
    // history's ring views (see `firmware::storage` and STATS.md).
    //
    // Deliberately here — after the watchdog feeder exists, before either radio
    // does. Every flash ROM call masks *all* interrupts on the core, and a
    // first boot after the `stats` partition appeared erases half a megabyte in
    // ~30–45 ms windows; doing that while nothing is transmitting costs
    // nobody anything. `peripherals.FLASH` is consumed here and only here,
    // because `FlashStorage::new` panics if it is ever constructed twice.
    //
    // The handle it returns is a `Copy` reference to the three ring queues; it
    // goes to the history task (which writes records) and to the HTTP server
    // (which dumps raw bytes on `/history.bin`). A `None` here is not fatal by
    // design: no `stats` partition means no history, nothing more — every
    // consumer treats it as "storage is off" and carries on.
    let flash = firmware::storage::init(peripherals.FLASH).await;
    let rings = flash.rings;

    // OTA, and — first thing, before anything slow — the boot-time fail-safe:
    // an image that was activated but never confirmed marks itself invalid
    // here, so that every reset from this point on lands back on the previous
    // slot until `ota::self_test` says otherwise. That ordering is the whole
    // safety argument (see `firmware::ota` and OTA.md), which is why this sits
    // above the replay, the clock and both radios rather than next to the
    // task spawns below. Consumes the SHA accelerator, which nothing else
    // uses; it is what verifies an uploaded image against its own digest.
    let updater = firmware::ota::init(flash.slots, peripherals.SHA).await;

    // Runtime configuration: the hostname, the Wi-Fi credentials and the two
    // bearer tokens, read off the `nvs` partition and merged over the values
    // this image was compiled with (see `firmware::config` and CONFIG.md).
    //
    // Here because of what is on either side of it: `storage::init` above is
    // where the partition view comes from, and the Wi-Fi bring-up below is the
    // first thing that asks what the credentials are. Still before both radios,
    // like every other flash user at boot. A `None` means no writable store —
    // the accessors then answer with the compile-time values, which is exactly
    // the behavior this firmware had before the partition existed.
    let config = firmware::config::load(flash.config).await;

    // Rebuild the brew aggregates from what is already on flash. Awaited rather
    // than spawned, and here rather than in the history task, because
    // everything below depends on it having finished:
    //
    // - it must precede `clock::init`, since the newest replayed record is the
    //   floor a restored RTC anchor is checked against;
    // - it must precede both radios, because it is thousands of interrupt-off
    //   ROM reads and nothing should be transmitting through them;
    // - it must follow the watchdog feeder spawn above, because it takes
    //   seconds — it yields between items precisely so the feeder keeps
    //   running (see `firmware::storage::Rings::replay`).
    #[cfg(feature = "history")]
    firmware::history::replay(rings).await;

    // Wall-clock time. Here rather than next to the SNTP task spawn below,
    // because this is also where a soft or watchdog reset gets its clock back
    // — the RTC counter kept running while `Instant` restarted at zero — and
    // that must happen before anything asks what time it is. A true power
    // cycle finds no anchor and simply waits for the network (see
    // `firmware::clock`).
    firmware::clock::init(esp_hal::rtc_cntl::Rtc::new(peripherals.LPWR));

    let (wifi_controller, wifi_interfaces) =
        esp_radio::wifi::new(peripherals.WIFI, Default::default())
            .expect("Failed to initialize Wi-Fi controller");

    let net_stack = firmware::net::start(
        &spawner,
        wifi_controller,
        wifi_interfaces,
        firmware::net::WifiConfig::from_config(),
        esp_hal::rng::Rng::new(),
    )
    .await;
    // The BLE loop below must never wait on Wi-Fi: both the metrics server and
    // the address logging run as their own tasks, and answer/log whenever the
    // link happens to be up.
    //
    // One task for the whole HTTP server: `edge-http` multiplexes its acceptor
    // and worker futures internally (see `firmware::http`), so the old
    // one-task-per-listener spawn loop is gone.
    spawner.spawn(
        firmware::http::serve(net_stack, rings, updater, config)
            .expect("Failed to spawn the metrics HTTP server"),
    );
    spawner.spawn(log_address(net_stack).expect("Failed to spawn the address-logging task"));

    // The other half of the OTA fail-safe. `self_test` returns immediately
    // unless this is a trial boot, in which case it has `ota::SELF_TEST_WINDOW`
    // from boot to see Wi-Fi, a DHCP lease and the HTTP server — and resets
    // onto the previous slot if it does not.
    if let Some(updater) = updater {
        spawner.spawn(
            firmware::ota::self_test(updater, net_stack)
                .expect("Failed to spawn the OTA self-test task"),
        );
    }
    // `rebooter` performs a requested reset out of band, so the response that
    // asked for it can drain first. Spawned unconditionally, unlike the
    // self-test: `POST /reboot` (see `firmware::http`) wants it on a board with
    // no usable OTA slots too, and it costs one parked task.
    spawner.spawn(firmware::ota::rebooter().expect("Failed to spawn the OTA reboot task"));
    // Makes the board reachable as `coffee.local` on the same LAN, so the
    // metrics endpoint does not depend on knowing the DHCP address.
    spawner.spawn(firmware::mdns::respond(net_stack).expect("Failed to spawn the mDNS responder"));
    // Keeps the wall clock set. Like the two above, it waits for the stack on
    // its own; nothing here blocks on it having succeeded.
    spawner.spawn(firmware::clock::sync(net_stack).expect("Failed to spawn the SNTP client task"));

    // The RAM brew aggregates, and the records they imply. Needs neither radio,
    // and never waits for one: it wakes on an accepted publish, on the UTC
    // hour, and on a clock step. The aggregates it starts from are the ones
    // `history::replay` rebuilt above.
    #[cfg(feature = "history")]
    spawner.spawn(firmware::history::run(rings).expect("Failed to spawn the history task"));

    // Synthetic counter movements for developing away from the machine. Only
    // publishes while the BLE session is down, and goes through the same
    // `metrics::publish` seam the BLE loop does — see `firmware::sim`.
    #[cfg(feature = "sim")]
    spawner.spawn(firmware::sim::run().expect("Failed to spawn the synthetic publisher"));

    // -------------------------------------------------------------------
    // Status LED (WS2812 on GPIO8): a hand-rolled RMT driver, since
    // esp-hal-smartled does not support esp-hal 1.1 yet (see
    // `firmware::led`'s module docs). `firmware::status` is what feeds it;
    // BLE/net code below only ever calls `firmware::status::set`.
    // -------------------------------------------------------------------
    let rmt = Rmt::new(peripherals.RMT, firmware::led::RMT_FREQUENCY)
        .expect("Failed to initialize RMT")
        .into_async();
    let led_channel = rmt
        .channel0
        .configure_tx(&TxChannelConfig::default().with_clk_divider(1))
        .expect("Failed to configure the status LED's RMT TX channel")
        .with_pin(peripherals.GPIO8);
    spawner.spawn(firmware::led::led_task(led_channel).expect("Failed to spawn the LED task"));
    spawner
        .spawn(firmware::led::status_bridge().expect("Failed to spawn the status/LED bridge task"));

    // -------------------------------------------------------------------
    // E-paper stats display (Waveshare 3.7", SSD1677) on SPI2 — DISPLAY.md
    // for the screen, WIRING.md for the pin map. Only the wiring lives here;
    // `firmware::display` owns the panel, the framebuffer and every decision
    // about when the glass is refreshed.
    //
    // The bus is mutexed and shared from the very first line even though the
    // panel is its only tenant today, because the PN532 joins it on the same
    // SCK/MOSI/MISO later: `SpiDeviceWithConfig` re-applies its device's
    // `Config` on every transaction, which is what will let an MSB-first
    // panel and an LSB-first reader interleave without either knowing about
    // the other. Adding the second device is then a `SpiDeviceWithConfig`
    // and a CS pin, with nothing here to rework.
    //
    // Nothing above waits for this and nothing below depends on it. The
    // display task is not on the watchdog's list either: a wedged panel must
    // not reboot a board whose actual job is the BLE bridge.
    // -------------------------------------------------------------------
    #[cfg(feature = "display")]
    {
        use embassy_embedded_hal::shared_bus::asynch::spi::SpiDeviceWithConfig;
        use embassy_sync::mutex::Mutex;
        use esp_hal::dma::{DmaRxBuf, DmaTxBuf};
        use esp_hal::dma_buffers;
        use esp_hal::gpio::{Input, InputConfig, Level, Output, OutputConfig, Pull};
        use esp_hal::spi::Mode as SpiMode;
        use esp_hal::spi::master::{Config as SpiConfig, Spi};
        use esp_hal::time::Rate;
        use static_cell::StaticCell;

        // The panel is write-only, so the RX half exists only because the
        // buffers come in pairs; 512 bytes is the smallest useful size and is
        // already what the PN532's longest reply will want. 8 KiB of TX is
        // plenty for a 16.8 KiB frame — `SpiDmaBus::write_async` chunks
        // anything larger by itself.
        let (rx_buffer, rx_descriptors, tx_buffer, tx_descriptors) = dma_buffers!(512, 8192);
        let dma_rx_buf = DmaRxBuf::new(rx_descriptors, rx_buffer)
            .expect("Failed to build the SPI2 RX DMA buffer");
        let dma_tx_buf = DmaTxBuf::new(tx_descriptors, tx_buffer)
            .expect("Failed to build the SPI2 TX DMA buffer");

        // Whatever config goes on the bus itself is overwritten by the first
        // device transaction, so the meaningful one is `epd_config` below.
        let spi = Spi::new(peripherals.SPI2, SpiConfig::default())
            .expect("Failed to initialize SPI2")
            .with_sck(peripherals.GPIO6)
            .with_mosi(peripherals.GPIO7)
            // Unused by the panel, wired now because the bus is shared.
            .with_miso(peripherals.GPIO2)
            .with_dma(peripherals.DMA_CH0)
            .with_buffers(dma_rx_buf, dma_tx_buf)
            .into_async();

        static SPI_BUS: StaticCell<firmware::display::Bus> = StaticCell::new();
        let bus = SPI_BUS.init(Mutex::new(spi));

        // The panel: 10 MHz, mode 0, MSB-first (the default bit order).
        let epd_config = SpiConfig::default()
            .with_frequency(Rate::from_mhz(10))
            .with_mode(SpiMode::_0);

        let output = OutputConfig::default();
        let cs = Output::new(peripherals.GPIO18, Level::High, output);
        let dc = Output::new(peripherals.GPIO19, Level::Low, output);
        let rst = Output::new(peripherals.GPIO20, Level::High, output);
        // BUSY is active *high*, and the driver's wait for it deliberately has
        // no timeout — a panel that never releases it is a wiring fault, and
        // silently continuing would only produce garbage. The pull-down is
        // what keeps that from being a trap on a board with no panel attached
        // (which is every board running this build until the HAT is wired): a
        // floating input would read busy forever and park the display task in
        // an await nothing can cancel.
        let busy = Input::new(
            peripherals.GPIO21,
            InputConfig::default().with_pull(Pull::Down),
        );

        let panel = firmware::display::Panel::new(
            SpiDeviceWithConfig::new(bus, cs, epd_config),
            busy,
            dc,
            rst,
        );
        spawner.spawn(firmware::display::run(panel).expect("Failed to spawn the display task"));
    }

    // find more examples https://github.com/embassy-rs/trouble/tree/main/examples/esp32
    let transport = BleConnector::new(peripherals.BT, Default::default())
        .expect("Failed to initialize the BLE controller/transport");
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
            firmware::status::set(firmware::status::SystemStatus::Scanning);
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
                        firmware::wdt::stamp_ble();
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
                firmware::status::set(firmware::status::SystemStatus::NoDongle);
                firmware::metrics::record_round(false);
                Timer::after(RETRY_INTERVAL).await;
                continue;
            };

            // ---------------------------------------------------------------
            // 2. Connect.
            // ---------------------------------------------------------------
            firmware::status::set(firmware::status::SystemStatus::Connecting);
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

            firmware::status::set(firmware::status::SystemStatus::Connected);
            firmware::metrics::set_connected(true);

            // Statistics refreshes this session completed. A session that dies
            // before its first one counts as a failed refresh; one that ran
            // for a while and then dropped only counts as a disconnect.
            // `Cell` because the session future below borrows it while it runs.
            let refreshes = Cell::new(0u32);

            let session = async {
                // Discovery, the first heartbeat and About; then the loop that
                // keeps the alerts and the counters fresh until the link goes.
                // Only errors that end a session escape it — see
                // `firmware::ble::session`.
                match firmware::ble::session::Session::open(&client, peer).await? {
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
                firmware::metrics::record_round(false);
            }
            firmware::metrics::set_connected(false);
            // Back to `Scanning` immediately rather than waiting out
            // `RETRY_INTERVAL` showing a stale `Connected`; the top of the
            // next iteration will set it again regardless.
            firmware::status::set(firmware::status::SystemStatus::Scanning);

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
    };

    match select(runner.run_with_handler(sink), app).await {
        Either::First(Err(e)) => warn!("[host] runner stopped: {:?}", e),
        Either::First(Ok(())) => warn!("[host] runner stopped"),
        Either::Second(()) => warn!("[app] application loop stopped"),
    }

    // Getting here means the BLE host runner or the application loop itself
    // died outright — not a single session dropping, which the loop above
    // already retries forever on its own. Nothing is left driving BLE (the
    // GATT client, scanner and connection are all gone with it), so rather
    // than parking forever with a wedged-but-still-HTTP-serving board (the
    // old behavior), reboot: with the watchdog armed this turns a silent,
    // permanent BLE outage into a bounded one.
    firmware::status::set(firmware::status::SystemStatus::BleDown);
    warn!("[ble] host stack died, rebooting in 5 s");
    Timer::after(Duration::from_secs(5)).await;
    software_reset();
}
