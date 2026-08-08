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
use defmt::{debug, info, warn};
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
use jura_protocol as jura;
use trouble_host::prelude::*;

extern crate alloc;

const CONNECTIONS_MAX: usize = 1;
const L2CAP_CHANNELS_MAX: usize = 1;

/// How many primary services the GATT client can remember.
const MAX_SERVICES: usize = 4;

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
/// The dongle drops an unattended connection ~20 s after it was established
/// and wants a heartbeat at least every ~10 s; stay well inside that.
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(6);
/// How often the machine status (the alert bitfield) is re-read inside a
/// session. It is a single plain encoded read, so it is cheap enough to run at
/// roughly the scrape rate: "fill water" or "no beans" then shows up while
/// somebody is still standing in front of the machine.
const STATUS_INTERVAL: Duration = Duration::from_secs(3);
/// How often the lifetime (per-product) counters are re-read when nothing
/// happens at the machine. Each handshake occupies the link for ~10 s and the
/// counters only move when somebody brews — which the alert bitfield now
/// announces within seconds (see [`EVENT_REFRESH_DELAY`]) — so the background
/// cadence only has to bound how stale a brew that produced no alert edge can
/// get. Both metrics are served from their last snapshot in between.
const BACKGROUND_STATS_INTERVAL: Duration = Duration::from_secs(300);
/// First retry delay for a refresh that timed out or was discarded, doubled
/// per consecutive failure of the same query and capped at
/// [`BACKGROUND_STATS_INTERVAL`] (30/60/120/240/300 s — see
/// [`schedule_retry`]).
///
/// Sized to cover the dongle's ~20 s cleanup of a session that died without
/// disconnecting: reboot the chip mid-session and the next session's first
/// refresh regularly times out against a dongle still tearing the old one
/// down. Without a retry that costs a whole background interval — five
/// minutes with no `jura_brews_total` at all — for a problem that clears
/// itself in twenty seconds.
const STATS_RETRY_INITIAL: Duration = Duration::from_secs(30);
/// How long after a brew/care alert edge the matching refresh is run. The
/// machine shows "enjoy your product" (and the ready screen returns) a moment
/// before it commits the counter, so querying immediately would read the
/// pre-brew value — and then keep it until the next background refresh.
const EVENT_REFRESH_DELAY: Duration = Duration::from_secs(10);
/// Gap enforced between two refreshes that fall due together: lifetime runs
/// first and maintenance is pushed out by this much. Measured from the start
/// of the first handshake, which itself takes ~10 s, so the link gets a few
/// seconds of quiet in between — back-to-back queries are exactly what the
/// sticky-0x0E pipeline hazard feeds on (see 5e).
const STATS_STAGGER: Duration = Duration::from_secs(15);
/// Background lifetime refreshes after which the maintenance counters are
/// re-read even though no care event was seen (~20 min at
/// [`BACKGROUND_STATS_INTERVAL`]). Rinses and cleaning cycles normally
/// announce themselves in the alert bitfield; this is the safety net for the
/// ones that do not, and the reason maintenance needs no cadence of its own.
const MAINTENANCE_FALLBACK_EVERY: u32 = 4;
/// How long after connecting before status reads are trusted enough to
/// publish: the dongle serves a stale alert snapshot for the first seconds of
/// a session (truth observed at t+7 s on the EF562M, see RESEARCH.md).
const STATUS_TRUST_AFTER: Duration = Duration::from_secs(10);
/// Settle time between writing the statistics query and the first read-back.
///
/// The EF562M takes ~5 s to answer (RESEARCH.md); at the old 1.2 s every first
/// read-back still showed the *previous* command's completion marker, which is
/// how the maintenance response ended up being parsed as lifetime counters.
const STATS_SETTLE: Duration = Duration::from_millis(4000);
const STATS_POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Read-backs during which a 0x0E completion marker is still assumed to belong
/// to the *previous* command (phase 1 of the readiness poll, see 5e).
const STATS_ACK_ATTEMPTS: usize = 6;
/// Read-backs spent waiting for this command's completion marker (phase 2).
const STATS_POLL_ATTEMPTS: usize = 20;
/// How often the data characteristic is re-read when the blob it returns does
/// not have the shape the query asked for.
const STATS_DATA_ATTEMPTS: usize = 3;

/// Largest statistics blob we are prepared to read.
const STATS_BUF_LEN: usize = 256;
/// Largest machine-status value we are prepared to read (the EF562 answers
/// with 8 bytes; only the first 9 can carry alerts anyway).
const STATUS_BUF_LEN: usize = 32;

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

/// Pulls a scheduled refresh in to `at`, keeping the earliest deadline
/// (`None` = nothing scheduled yet).
///
/// This is the coalescing rule for the event triggers: a second brew while a
/// refresh is already pending must not push that refresh further out, or a
/// steady stream of products would starve the counters indefinitely.
fn pull_in(slot: &mut Option<Instant>, at: Instant) {
    *slot = Some(slot.map_or(at, |current| current.min(at)));
}

/// Puts a refresh that failed back on the schedule, on an exponential backoff,
/// and returns the delay it picked (for the log line).
///
/// 5c reschedules *before* the handshake, so a refresh that times out (5e) or
/// is discarded (5f) would otherwise sit at a full
/// [`BACKGROUND_STATS_INTERVAL`] — five minutes without counters after a boot
/// whose first refresh lost the race with the dongle's stale-session cleanup.
/// So the failing query's own deadline is pulled back in to
/// [`STATS_RETRY_INITIAL`] doubled per consecutive failure, capped at the
/// background cadence (past which the retry would be the slower of the two).
/// The counter is reset when that query next publishes.
///
/// Only ever pulls in, never pushes out (see [`pull_in`]): an event edge that
/// lands during the failed handshake keeps its earlier deadline. The other
/// query is left alone, so 5c's stagger — which is enforced when a refresh
/// *runs*, not when it is scheduled — still keeps the two apart.
///
/// The retry inherits whatever trigger is pending rather than the failed
/// attempt's, because `record_refresh` counts attempts as they start and the
/// failed one was already counted under its own trigger.
fn schedule_retry(
    lifetime: bool,
    next_lifetime: &mut Instant,
    lifetime_failures: &mut u32,
    next_care: &mut Option<Instant>,
    care_failures: &mut u32,
) -> Duration {
    let failures = if lifetime {
        lifetime_failures
    } else {
        care_failures
    };
    let delay = Duration::from_secs(
        STATS_RETRY_INITIAL
            .as_secs()
            .saturating_mul(1u64.checked_shl(*failures).unwrap_or(u64::MAX))
            .min(BACKGROUND_STATS_INTERVAL.as_secs()),
    );
    *failures = failures.saturating_add(1);

    let at = Instant::now() + delay;
    if lifetime {
        *next_lifetime = (*next_lifetime).min(at);
    } else {
        pull_in(next_care, at);
    }
    delay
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
                let status: Characteristic<[u8]> = client
                    .characteristic_by_uuid(service, &uuid(jura::uuids::STATUS))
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
                        warn!("[ble] no codec key from advertisement or About, giving up");
                        // Also the only place naming the session's output
                        // type: the loop below never returns.
                        return Ok::<(), BleHostError<_>>(());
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
                // 5. Session loop.
                //
                // The dongle tolerates a single central at a time, so the
                // connection is held for as long as it survives: the alert
                // bitfield is then a few seconds fresh instead of up to a
                // minute stale. This is the only task touching the GATT
                // client, so the cadences below interleave sequentially and
                // cannot race — a status read falling due during the ~10 s
                // statistics handshake just waits for it.
                //
                // Scheduling, in one place:
                //
                // - status every STATUS_INTERVAL and a heartbeat every
                //   HEARTBEAT_INTERVAL, both unconditional;
                // - the lifetime counters right away, then every
                //   BACKGROUND_STATS_INTERVAL — but the status read diffs the
                //   alert mask and pulls that deadline in to
                //   EVENT_REFRESH_DELAY whenever a brew-completion bit rises
                //   (5a), which is what actually keeps `jura_brews_total`
                //   fresh;
                // - the maintenance counters once at session start, then only
                //   on a care event or every MAINTENANCE_FALLBACK_EVERY
                //   background lifetime refresh. They move a handful of times
                //   a week, so a cadence of their own would be pure link
                //   traffic.
                //
                // A refresh whose deadline is pulled in is never *pushed* out
                // by a later trigger (see `pull_in`), and only one runs per
                // wake — lifetime first when both are due (5c). One that
                // fails puts itself back on the schedule sooner than the
                // background cadence, on a backoff (see `schedule_retry`).
                // -----------------------------------------------------------
                let mut next_status = Instant::now();
                // The lifetime query is the primary refresh, so its deadline
                // always exists; maintenance is only scheduled when something
                // asks for it (`None` = nothing pending).
                let mut next_lifetime = Instant::now();
                let mut next_care = Some(Instant::now());
                let mut lifetime_trigger = firmware::metrics::Trigger::Initial;
                let mut care_trigger = firmware::metrics::Trigger::Initial;
                // Background lifetime refreshes since the last maintenance
                // one; see MAINTENANCE_FALLBACK_EVERY.
                let mut lifetime_since_care = 0u32;
                // Consecutive failed refreshes per query, driving the retry
                // backoff (see `schedule_retry`). Session-local: a fresh link
                // starts over at STATS_RETRY_INITIAL.
                let mut lifetime_failures = 0u32;
                let mut care_failures = 0u32;
                let mut last_alerts: Option<u64> = None;
                // The last mask read *after* the trust window, i.e. the only
                // one an edge may be computed against (see 5a).
                let mut last_trusted: Option<u64> = None;
                // The two inputs to the session's LED status. They are
                // combined by `status::session_status` (MachineAlert >
                // Degraded > Connected) and republished after every status
                // read and every refresh outcome, so neither call site can
                // clobber the other's finding.
                let mut blocking_alert = false;
                let mut refresh_failed = false;
                let session_start = Instant::now();

                loop {
                    // Sleep until the nearest deadline. They all start out in
                    // the past, so the first iteration reads status and
                    // statistics right away; a handshake that overruns a
                    // deadline leaves it in the past too, and `Timer::at` then
                    // returns at once rather than drifting.
                    let mut wake = next_status
                        .min(next_lifetime)
                        .min(last_heartbeat + HEARTBEAT_INTERVAL);
                    if let Some(at) = next_care {
                        wake = wake.min(at);
                    }
                    Timer::at(wake).await;
                    firmware::wdt::stamp_ble();

                    // -------------------------------------------------------
                    // 5a. Machine status: a plain encoded read, no handshake.
                    // Byte 0 echoes the key, bytes 1.. are the alert bitfield.
                    // -------------------------------------------------------
                    if Instant::now() >= next_status {
                        next_status = Instant::now() + STATUS_INTERVAL;

                        let mut status_buf = [0u8; STATUS_BUF_LEN];
                        let n = client.read_characteristic(&status, &mut status_buf).await?;
                        debug!("[status] {} bytes raw: {=[u8]:02x}", n, &status_buf[..n]);
                        if n == 0 {
                            warn!("[status] empty read, not publishing alerts");
                        } else if let Err(e) = jura::decode_read(&mut status_buf[..n], key) {
                            // Garbage here must not cost us the counters: the
                            // session carries on without touching the
                            // published alerts.
                            warn!("[status] {:?}, not publishing alerts", e);
                        } else {
                            debug!("[status] decoded: {=[u8]:02x}", &status_buf[..n]);
                            let mask = jura::status::alert_mask(&status_buf[..n]);
                            // Log the alert list only when it actually moved:
                            // at one read every few seconds, logging it every
                            // time would bury everything else.
                            if last_alerts != Some(mask) {
                                info!("[status] alerts changed, mask 0x{=u64:012x}", mask);
                                for bit in jura::status::alert_bits(&status_buf[..n]) {
                                    match jura::status::alert_ef562(bit) {
                                        Some((name, kind)) => {
                                            info!(
                                                "[status] alert {=u8}: {} ({})",
                                                bit,
                                                name,
                                                kind.as_str()
                                            )
                                        }
                                        None => info!("[status] alert {=u8}: unknown", bit),
                                    }
                                }
                                last_alerts = Some(mask);
                            }
                            // The dongle serves a stale snapshot right after a
                            // connection is established (observed on the
                            // EF562M: all-zeros at t+0 s with three alerts
                            // physically active, truth at t+7 s — see
                            // RESEARCH.md). Publishing it would clear real
                            // alerts for a scrape, so early reads are logged
                            // but the previous session's values stay published.
                            if session_start.elapsed() >= STATUS_TRUST_AFTER {
                                firmware::metrics::publish_alerts(mask);

                                // Event-triggered refreshes: the machine
                                // announces the end of a dispense and its care
                                // routines in this bitfield, so the counters
                                // can be re-read within seconds of moving
                                // instead of on the background cadence.
                                //
                                // Edges are computed against the last
                                // *trusted* mask, never against the opening
                                // snapshot the dongle serves stale: at t+7 s
                                // the real alerts appear all at once, and half
                                // of them would look like brew events. The
                                // first trusted read therefore only sets the
                                // baseline — no refresh is lost, the session
                                // opens with one anyway.
                                let rising = last_trusted.map_or(0, |prev| mask & !prev);
                                last_trusted = Some(mask);

                                if rising & jura::status::BREW_EVENT_BITS != 0 {
                                    info!(
                                        "[status] brew event (rising 0x{=u64:012x}), lifetime \
                                         refresh in {=u64} s",
                                        rising & jura::status::BREW_EVENT_BITS,
                                        EVENT_REFRESH_DELAY.as_secs()
                                    );
                                    let at = Instant::now() + EVENT_REFRESH_DELAY;
                                    if at < next_lifetime {
                                        next_lifetime = at;
                                        lifetime_trigger = firmware::metrics::Trigger::Event;
                                    }
                                }
                                if rising & jura::status::CARE_EVENT_BITS != 0 {
                                    info!(
                                        "[status] care event (rising 0x{=u64:012x}), maintenance \
                                         refresh in {=u64} s",
                                        rising & jura::status::CARE_EVENT_BITS,
                                        EVENT_REFRESH_DELAY.as_secs()
                                    );
                                    let at = Instant::now() + EVENT_REFRESH_DELAY;
                                    if next_care.is_none_or(|current| at < current) {
                                        care_trigger = firmware::metrics::Trigger::Event;
                                    }
                                    pull_in(&mut next_care, at);
                                }

                                // Same trust gate as the metrics: the stale
                                // opening snapshot must not flash the LED
                                // orange (nor, worse, clear a real alert).
                                // Only `block`-typed alerts escalate — `info`
                                // and `state` bits are advisory or transient
                                // (see `jura::status::mask_has_blocking`).
                                blocking_alert = jura::status::mask_has_blocking(mask);
                                firmware::status::set(firmware::status::session_status(
                                    blocking_alert,
                                    refresh_failed,
                                ));
                            } else {
                                debug!("[status] dongle snapshot still settling, not publishing");
                            }
                        }
                    }

                    // -------------------------------------------------------
                    // 5b. Heartbeat, tracked across the whole session: only a
                    // heartbeat write resets the timer, so the dongle keeps
                    // seeing one every HEARTBEAT_INTERVAL no matter what else
                    // the session was busy with.
                    // -------------------------------------------------------
                    if last_heartbeat.elapsed() >= HEARTBEAT_INTERVAL {
                        client
                            .write_characteristic(&p_mode, &jura::heartbeat(key))
                            .await?;
                        last_heartbeat = Instant::now();
                        info!("[ble] heartbeat sent");
                    }

                    // -------------------------------------------------------
                    // 5c. Statistics refresh: at most one query per wake, and
                    // lifetime wins when both fall due.
                    //
                    // The two queries must never be sent back to back (they
                    // used to be, 100 ms apart): the command characteristic
                    // keeps reporting the *previous* command's completion
                    // marker (see 5e), so every read handed back the other
                    // query's answer — the maintenance blob parsed as lifetime
                    // product counters, giving 1.6 M ristretti. Hence
                    // STATS_STAGGER rather than "run the second one now".
                    //
                    // Rescheduling happens here, before the handshake, so no
                    // refresh can retry itself in a tight loop: a failed one
                    // comes back only because 5e/5f pull its deadline in
                    // explicitly, on a backoff (see `schedule_retry`).
                    // -------------------------------------------------------
                    let now = Instant::now();
                    let lifetime = now >= next_lifetime;
                    let care_due = next_care.is_some_and(|at| now >= at);
                    if !lifetime && !care_due {
                        // Nothing due: back to sleep.
                        continue;
                    }

                    let trigger = if lifetime {
                        // Whatever maintenance was waiting for, it waits a
                        // stagger longer — including a care event that landed
                        // while this refresh was already due.
                        if let Some(at) = next_care {
                            next_care = Some(at.max(now + STATS_STAGGER));
                        }
                        let trigger = lifetime_trigger;
                        next_lifetime = now + BACKGROUND_STATS_INTERVAL;
                        lifetime_trigger = firmware::metrics::Trigger::Interval;
                        // Only the background refreshes drive the fallback:
                        // counting the event-triggered ones would re-read the
                        // maintenance counters every four coffees.
                        if trigger == firmware::metrics::Trigger::Interval {
                            lifetime_since_care += 1;
                        }
                        if lifetime_since_care >= MAINTENANCE_FALLBACK_EVERY {
                            pull_in(&mut next_care, now + STATS_STAGGER);
                        }
                        trigger
                    } else {
                        // Same stagger the other way round: an overdue
                        // lifetime deadline (a brew during this handshake, or
                        // one that simply came due meanwhile) must not fire
                        // the moment the maintenance query returns.
                        next_lifetime = next_lifetime.max(now + STATS_STAGGER);
                        let trigger = care_trigger;
                        next_care = None;
                        care_trigger = firmware::metrics::Trigger::Interval;
                        lifetime_since_care = 0;
                        trigger
                    };
                    firmware::metrics::record_refresh(trigger);

                    let (tag, mut cmd) = if lifetime {
                        ("stats", jura::stats::QUERY_LIFETIME_ALL)
                    } else {
                        ("care", jura::stats::QUERY_MAINTENANCE_COUNTERS)
                    };
                    // The query's mode selector (1 = lifetime per product,
                    // 4 = maintenance counters).
                    let mode = cmd[2];

                    // Plaintext form of what we write, for the log: only byte
                    // 0 carries the key. Do NOT put the key in the last byte
                    // (as protocol-bt-cpp does): bytes 3-4 are the product
                    // mask and clobbering the trailing 0xFF with the key makes
                    // the machine omit some counters (verified on the EF562M:
                    // 0x30/0x3F read 0 with `..FF 2A`, real values with
                    // `..FF FF`).
                    let mut plain = cmd;
                    plain[0] = key;

                    jura::encode_command(&mut cmd, key, false);
                    info!(
                        "[{}] refresh ({}): query plain {=[u8]:02x} encoded {=[u8]:02x}",
                        tag,
                        trigger.as_str(),
                        &plain[..],
                        &cmd[..]
                    );
                    client.write_characteristic(&stats_cmd, &cmd).await?;

                    // 5d. Let the machine work on it (~5 s on the EF562M).
                    Timer::after(STATS_SETTLE).await;

                    // -------------------------------------------------------
                    // 5e. Two-phase readiness poll.
                    //
                    // A decoded read-back starting with 0x0E is the "command
                    // completed" marker (verified on the EF562M 2026-07-30;
                    // protocol-bt-cpp's code is right, its README has it
                    // backwards) — but nothing clears it when a new command is
                    // written, so it still describes the *previous* one until
                    // the dongle picks ours up. Taking the first 0x0E at face
                    // value is what made every refresh read the previous
                    // query's blob.
                    //
                    // So: for the first STATS_ACK_ATTEMPTS reads only a
                    // *non*-0x0E read-back counts (the dongle has left the
                    // completed state, i.e. it is working on our command);
                    // after that a 0x0E is accepted. Missing the transition is
                    // possible — the dongle may finish before the first read,
                    // and on the EF562M the care query regularly never shows a
                    // non-0x0E poll at all (the sticky marker from the
                    // lifetime query outlives all the ack attempts, so the
                    // fallback below is load-bearing) — which is why the shape
                    // check in 5f is what actually guards the metrics.
                    // -------------------------------------------------------
                    let mut acked = false;
                    let mut ready = false;
                    for attempt in 0..STATS_ACK_ATTEMPTS + STATS_POLL_ATTEMPTS {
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
                        debug!(
                            "[{}] poll {} -> {} bytes, raw[0]=0x{=u8:02x}, decoded {=[u8]:02x}",
                            tag,
                            attempt,
                            n,
                            raw_first,
                            &buf[..n]
                        );

                        let complete = n > 0 && buf[0] == 0x0E;
                        if !complete {
                            if !acked {
                                info!("[{}] command taken up after {} poll(s)", tag, attempt + 1);
                            }
                            acked = true;
                        } else {
                            // If byte 2 of a completion response echoed the
                            // query's mode selector it would make an exact,
                            // race-free ready condition; no public source says
                            // it does, so it is only logged here until a
                            // capture settles it (see RESEARCH.md).
                            if n > 2 {
                                debug!(
                                    "[{}] completion byte2=0x{=u8:02x}, query mode 0x{=u8:02x}",
                                    tag, buf[2], mode
                                );
                            }
                            if acked || attempt >= STATS_ACK_ATTEMPTS {
                                info!(
                                    "[{}] completion marker 0x0E after {} poll(s) (ack seen: {})",
                                    tag,
                                    attempt + 1,
                                    acked
                                );
                                ready = true;
                                break;
                            }
                        }
                        Timer::after(STATS_POLL_INTERVAL).await;
                    }
                    if !ready {
                        // Reading the data anyway is exactly how stale blobs
                        // used to reach Prometheus; the previous values are
                        // the honest answer.
                        warn!(
                            "[{}] no completion marker within the poll budget, keeping the \
                             previous values",
                            tag
                        );
                        firmware::metrics::record_rejected(firmware::metrics::Rejected::Timeout);
                        firmware::metrics::record_round(false);
                        let delay = schedule_retry(
                            lifetime,
                            &mut next_lifetime,
                            &mut lifetime_failures,
                            &mut next_care,
                            &mut care_failures,
                        );
                        warn!("[{}] retrying in {=u64} s", tag, delay.as_secs());
                        refresh_failed = true;
                        firmware::status::set(firmware::status::session_status(
                            blocking_alert,
                            refresh_failed,
                        ));
                        continue;
                    }

                    // -------------------------------------------------------
                    // 5f. Read the answer, and publish it only once its shape
                    // matches the query that was sent.
                    //
                    // Length does *not* discriminate: `5a401534` is a fixed
                    // 200-byte buffer for both modes, only the meaningful
                    // prefix differs (192 bytes of counter blocks vs. 12 bytes
                    // of maintenance values, zero-padded). `jura::stats`
                    // classifies on that content instead; a mismatch means the
                    // dongle is still serving the previous command's answer,
                    // so give it another poll interval and re-read a couple of
                    // times before giving the refresh up.
                    // -------------------------------------------------------
                    let mut published = false;
                    for attempt in 0..STATS_DATA_ATTEMPTS {
                        if last_heartbeat.elapsed() >= HEARTBEAT_INTERVAL {
                            client
                                .write_characteristic(&p_mode, &jura::heartbeat(key))
                                .await?;
                            last_heartbeat = Instant::now();
                            info!("[ble] heartbeat sent");
                        }

                        let mut data = [0u8; STATS_BUF_LEN];
                        // `read_characteristic_long` falls back to blob reads
                        // when the negotiated MTU cannot carry the whole value
                        // in one go.
                        let n = client
                            .read_characteristic_long(&stats_data, &mut data)
                            .await?;
                        debug!("[{}] data {} bytes raw: {=[u8]:02x}", tag, n, &data[..n]);
                        jura::decode_unchecked(&mut data[..n], key);
                        info!(
                            "[{}] data {} bytes decoded: {=[u8]:02x}",
                            tag,
                            n,
                            &data[..n]
                        );

                        if lifetime {
                            match jura::stats::validate_lifetime(&data[..n]) {
                                Ok(()) => {
                                    for (code, count) in jura::stats::counters(&data[..n]) {
                                        if code == 0 {
                                            info!("[stats] block 0 (total) = {=u32}", count);
                                        } else {
                                            info!(
                                                "[stats] 0x{=u8:02x} {} = {=u32}",
                                                code,
                                                jura::stats::product_name_ef562(code)
                                                    .unwrap_or("?"),
                                                count
                                            );
                                        }
                                    }

                                    // Hand the counters to /metrics; the
                                    // sanity window there can still turn them
                                    // down, in which case re-reading the same
                                    // blob would not help.
                                    // `publish` signals the history task itself
                                    // in its accepted branch (STATS.md, "Seam
                                    // changes in metrics"), so there is nothing
                                    // to remember to do here; what comes back
                                    // is only whether the refresh counted.
                                    published = firmware::metrics::publish(
                                        jura::stats::counters(&data[..n]),
                                        about_info.or(peer.info).map(|info| {
                                            firmware::metrics::MachineId::new(
                                                info,
                                                peer.addr.into_inner(),
                                            )
                                        }),
                                        Instant::now(),
                                    )
                                    .is_some();
                                    break;
                                }
                                Err(e) => warn!(
                                    "[stats] read {} is not a lifetime response: {:?}",
                                    attempt, e
                                ),
                            }
                        } else {
                            match jura::stats::maintenance_values(&data[..n]) {
                                Ok(values) => {
                                    for (kind, count) in jura::stats::maintenance_counters(&values)
                                    {
                                        info!("[care] {} = {=u16}", kind, count);
                                    }
                                    firmware::metrics::publish_care(values);
                                    published = true;
                                    break;
                                }
                                Err(e) => warn!(
                                    "[care] read {} is not a maintenance response: {:?}",
                                    attempt, e
                                ),
                            }
                        }

                        firmware::metrics::record_rejected(firmware::metrics::Rejected::Length);
                        Timer::after(STATS_POLL_INTERVAL).await;
                    }

                    // The refresh's verdict also drives the LED: a session
                    // that stays up but stops producing usable counters is
                    // `Degraded`, not `Connected` (and not, on its own,
                    // enough to clear a `MachineAlert`).
                    if !published {
                        warn!("[{}] refresh discarded, previous values kept", tag);
                        firmware::metrics::record_round(false);
                        let delay = schedule_retry(
                            lifetime,
                            &mut next_lifetime,
                            &mut lifetime_failures,
                            &mut next_care,
                            &mut care_failures,
                        );
                        warn!("[{}] retrying in {=u64} s", tag, delay.as_secs());
                        refresh_failed = true;
                        firmware::status::set(firmware::status::session_status(
                            blocking_alert,
                            refresh_failed,
                        ));
                        continue;
                    }

                    refreshes.set(refreshes.get() + 1);
                    firmware::metrics::record_round(true);
                    // This query is healthy again: the next failure starts
                    // over at STATS_RETRY_INITIAL rather than at whatever the
                    // backoff had climbed to.
                    if lifetime {
                        lifetime_failures = 0;
                    } else {
                        care_failures = 0;
                    }
                    refresh_failed = false;
                    firmware::status::set(firmware::status::session_status(
                        blocking_alert,
                        refresh_failed,
                    ));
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
