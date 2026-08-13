#![no_std]
#![no_main]
#![deny(
    clippy::mem_forget,
    reason = "mem::forget is generally not safe to do with esp_hal types, especially those \
    holding buffers for the duration of a data transfer."
)]
#![deny(clippy::large_stack_frames)]

use defmt::info;
use embassy_executor::Spawner;
use esp_backtrace as _;
use esp_hal::clock::CpuClock;
use esp_hal::rmt::{Rmt, TxChannelConfig, TxChannelCreator};
use esp_hal::timer::timg::TimerGroup;
use esp_println as _;
use esp_radio::ble::controller::BleConnector;
use firmware::ble::BleController;

extern crate alloc;

// This creates a default app-descriptor required by the esp-idf bootloader.
// For more information see: <https://docs.espressif.com/projects/esp-idf/en/stable/esp32/api-reference/system/app_image_format.html#application-description>
esp_bootloader_esp_idf::esp_app_desc!();

/// Logs the DHCP-acquired address once Wi-Fi comes up.
///
/// Its own task so that a down or misconfigured network never delays the BLE
/// polling loop.
#[embassy_executor::task]
async fn log_address(stack: embassy_net::Stack<'static>) {
    firmware::net::wait_for_ip(&stack).await;
}

// Still needed after the BLE stack moved into `firmware::ble`'s statics, which
// REFACTOR.md expected to be the whole story: measured with the threshold
// bisected, `main`'s frame is 8–12 KiB with the BLE bring-up removed entirely.
// What is left is the awaited boot sequence itself — storage, OTA, config, the
// Wi-Fi bring-up — whose futures are inlined into this one. Whoever removes
// this next should measure again rather than assume.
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
    // COEX needs more RAM - so we've added some more.
    //
    // READ THIS BEFORE CHANGING THE NUMBER. This one is not free RAM: it is a
    // `static` array in `.bss`, and esp-hal's `stack.x` gives the CPU0 stack
    // *whatever is left* of RWDATA after `.bss` — with no minimum and no
    // diagnostic. Every byte added here is a byte taken off the stack, one for
    // one. The two together are a constant 146.6 KiB on this chip:
    //
    // |  this size | `.bss`  |   stack  |
    // |------------|---------|----------|
    // |     64 KiB | 240 KiB | 82.6 KiB |
    // |     88 KiB | 264 KiB | 58.6 KiB |  <- here
    // |     96 KiB | 272 KiB | 50.6 KiB |
    // |    128 KiB | 304 KiB | 18.6 KiB |  crashes: see below
    //
    // 128 KiB was tried (OTA, 2026-08-10) and rolled itself back: an 18.6 KiB
    // stack against `main`'s own measured 8–12 KiB frame overflowed into the
    // top of `.bss`, and the corruption surfaced as a `Store/AMO access fault`
    // inside the Wi-Fi blob's `cnx_auth_done` — nowhere near the actual bug.
    // esp-hal's stack-guard watchpoint does not catch it, because a frame that
    // big steps straight over the 4-byte guard word.
    //
    // 96 KiB was sized from the measurement in PROVISIONING.md — ~89 KiB of
    // steady-state use before the display's 4-gray buffer, plus that buffer's
    // 32.8 KiB, is ~122 KiB — so 64 + 96 = 160 KiB kept the ~38 KiB of free
    // heap the pre-4-gray firmware ran on, and left the stack 4× `main`'s
    // frame. `build.rs` now fails the link if that stack floor is ever crossed
    // again, so the next person to raise this gets a build error, not a
    // rollback at the office.
    //
    // 88 KiB, not 96, since the MQTT publisher landed. Measured, it costs
    // 4.7 KiB of `.bss`: 2.0 KiB of packet buffers (`firmware::mqtt`'s size
    // constants have the breakdown) and 2.7 KiB of task future, which is what
    // `minimq`'s nested async call chain comes to. The stack had 1.5 KiB of room
    // above `build.rs`'s floor and the heap has ~38 KiB free, so the publisher
    // is paid for out of the pool with 30% headroom rather than the one with 3%.
    //
    // That is this table's trade run backwards, and it leaves both sides better
    // than a coin flip: free heap ~38 -> ~30 KiB (the ~122 KiB of measured
    // steady-state use, display buffer included, is unchanged), and the stack
    // comes out at 52.4 KiB — 4.4 KiB above the floor, where it had 1.5. The 8
    // KiB is deliberately more than the 4.7 needed, so the next `.bss` byte is
    // not another round of this. Reversing it is one line, and the link ASSERT
    // is what catches the other direction.
    esp_alloc::heap_allocator!(size: 88 * 1024);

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
    // history's ring views (see `firmware::storage` and docs/archive/STATS.md).
    //
    // Deliberately here — after the watchdog feeder exists, before either radio
    // does. Every flash ROM call masks *all* interrupts on the core, and a
    // first boot after the `stats` partition appeared erases half a megabyte in
    // ~30–45 ms windows; doing that while nothing is transmitting costs
    // nobody anything. `peripherals.FLASH` is consumed here and only here,
    // because `FlashStorage::new` panics if it is ever constructed twice.
    //
    // The handle it returns is a `Copy` reference to the three ring queues,
    // and goes to the history task, which is the only consumer now. A `None`
    // here is not fatal by design: no `stats` partition means no history,
    // nothing more — every consumer treats it as "storage is off" and carries
    // on.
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

    // Runtime configuration: the hostname, the Wi-Fi credentials and the
    // bearer token, read off the `nvs` partition and merged over the values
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

    // Two stacks come back: the station's, which everything below uses, and the setup
    // hotspot's, which is idle until the board finds it cannot join a network at all (see
    // `firmware::net`'s access-point docs and PROVISIONING.md).
    let stacks = firmware::net::start(
        &spawner,
        wifi_controller,
        wifi_interfaces,
        firmware::net::WifiConfig::from_config(),
        esp_hal::rng::Rng::new(),
    )
    .await;
    let net_stack = stacks.station;
    // The BLE loop below must never wait on Wi-Fi: both the metrics server and
    // the address logging run as their own tasks, and answer/log whenever the
    // link happens to be up.
    //
    // One task for the whole HTTP server: `edge-http` multiplexes its acceptor
    // and worker futures internally (see `firmware::http`), so the old
    // one-task-per-listener spawn loop is gone.
    spawner.spawn(
        firmware::http::serve(net_stack, updater, config)
            .expect("Failed to spawn the metrics HTTP server"),
    );
    spawner.spawn(log_address(net_stack).expect("Failed to spawn the address-logging task"));

    // The setup kiosk on the other stack: the form, the DHCP server that lets a phone reach
    // it, and the DNS responder that makes the phone open it by itself. All three park in
    // `net::provisioning_active` until the access point is up, which on a board that can join
    // its network is never (see `firmware::provisioning` and PROVISIONING.md).
    spawner.spawn(
        firmware::provisioning::serve(stacks.access_point, config)
            .expect("Failed to spawn the setup HTTP server"),
    );
    spawner.spawn(
        firmware::provisioning::lease(stacks.access_point)
            .expect("Failed to spawn the setup DHCP server"),
    );
    spawner.spawn(
        firmware::provisioning::hijack_dns(stacks.access_point)
            .expect("Failed to spawn the captive-portal DNS responder"),
    );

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
    //
    // The last thing it does before `software_reset` is ask the history task for
    // its shutdown record, so the reboot's hour is not hatched on the way back up
    // (see `firmware::history::flush_shutdown`) — which is why it needs no handle
    // of its own here.
    spawner.spawn(firmware::ota::rebooter().expect("Failed to spawn the OTA reboot task"));
    // Makes the board reachable as `coffee.local` on the same LAN, so the
    // metrics endpoint does not depend on knowing the DHCP address.
    spawner.spawn(firmware::mdns::respond(net_stack).expect("Failed to spawn the mDNS responder"));
    // The same name on the setup hotspot, so the `http://coffee.local` the panel prints under
    // its QR code is not a name that only works on the network the board cannot reach.
    spawner.spawn(
        firmware::mdns::respond_setup(stacks.access_point)
            .expect("Failed to spawn the setup mDNS responder"),
    );
    // Keeps the wall clock set. Like the two above, it waits for the stack on
    // its own; nothing here blocks on it having succeeded.
    spawner.spawn(firmware::clock::sync(net_stack).expect("Failed to spawn the SNTP client task"));
    // Pushes every completed brew to an MQTT broker, if this board has been
    // told about one — `mqtt_broker` unset makes the task log a line and return
    // (see `firmware::mqtt` and CONFIG.md). Like the three above it waits for a
    // lease itself, and like the display it is deliberately not on the
    // watchdog's list: a broker that is down is not a reason to reboot the
    // bridge.
    spawner.spawn(firmware::mqtt::publish(net_stack).expect("Failed to spawn the MQTT publisher"));

    // The RAM brew aggregates, and the records they imply. Needs neither radio,
    // and never waits for one: it wakes on an accepted publish, on the UTC
    // hour, and on a clock step. The aggregates it starts from are the ones
    // `history::replay` rebuilt above.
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
    // E-paper stats display (Waveshare 3.7", SSD1677) and PN532 card reader,
    // both on SPI2 — DISPLAY.md for the screens, WIRING.md for the pin map.
    // Only the wiring lives here; `firmware::display` owns the panel and every
    // decision about when the glass is refreshed, and `firmware::nfc` owns the
    // reader and every decision about when the RF field is up.
    //
    // The bus was mutexed and shared from the very first line of display
    // wiring, on the argument that the PN532 would join it on the same
    // SCK/MOSI/MISO. It has: `SpiDeviceWithConfig` re-applies its device's
    // `Config` on every transaction, which is what lets a 10 MHz MSB-first
    // panel and a 1 MHz LSB-first reader interleave without either knowing
    // about the other, and adding the second tenant really was a
    // `SpiDeviceWithConfig` and a CS pin with nothing here reworked.
    //
    // Nothing above waits for either of these and nothing below depends on
    // them. Neither task is on the watchdog's list: a wedged panel or an
    // absent reader must not reboot a board whose actual job is the BLE
    // bridge.
    // -------------------------------------------------------------------
    {
        use embassy_embedded_hal::shared_bus::asynch::spi::SpiDeviceWithConfig;
        use embassy_sync::mutex::Mutex;
        use esp_hal::dma::{DmaRxBuf, DmaTxBuf};
        use esp_hal::dma_buffers;
        use esp_hal::gpio::{Input, InputConfig, Level, Output, OutputConfig, Pull};
        use esp_hal::spi::master::{Config as SpiConfig, Spi};
        use esp_hal::spi::{BitOrder, Mode as SpiMode};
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
        // The reader: mode 0 as well, but **LSB-first in both directions** —
        // they are separate fields, and getting only one of them right produces
        // perfectly plausible garbage (pn532-async's module docs). 1 MHz
        // against the chip's 5 MHz ceiling, because nothing here is in a hurry
        // and a slower clock is also what covers the module's want of a little
        // dead time between transactions: the driver adds no explicit delay,
        // on the argument that at 1 MHz the gap the executor leaves between
        // operations is enough, and this board is not the exception it reserves
        // that judgement for.
        let nfc_config = SpiConfig::default()
            .with_frequency(Rate::from_mhz(1))
            .with_mode(SpiMode::_0)
            .with_read_bit_order(BitOrder::LsbFirst)
            .with_write_bit_order(BitOrder::LsbFirst);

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

        // The PN532, second tenant of the same bus. Idle-high CS on GPIO22 and
        // an IRQ input on GPIO23 with a pull-up: the chip pulls IRQ *low* while
        // it has a frame waiting and releases it as the host reads, so the
        // pull-up is what keeps the line defined while it is not driving —
        // and, on a board with no reader attached, what makes "no frame ever"
        // the state `firmware::nfc`'s bounded IRQ line reports as an absent
        // reader rather than an await nothing can cancel.
        //
        // Deliberately only *constructed* here. `SAMConfiguration` and the
        // firmware-version read happen inside the task, on the far side of the
        // first paint, so a slow or dead chip costs the glass nothing — the
        // ordering `esp32-epaper` learned the hard way and the reason this
        // spawn can sit next to the display's without qualification.
        let nfc = firmware::nfc::Reader::new(
            SpiDeviceWithConfig::new(
                bus,
                Output::new(peripherals.GPIO22, Level::High, output),
                nfc_config,
            ),
            firmware::nfc::Irq::new(Input::new(
                peripherals.GPIO23,
                InputConfig::default().with_pull(Pull::Up),
            )),
        );
        spawner.spawn(firmware::nfc::run(nfc).expect("Failed to spawn the card reader task"));

        // The BOOT button (GPIO9), which cycles the display's screens. A
        // strapping pin — it is what the ROM samples at reset to decide
        // between the download loader and the app — and therefore off
        // WIRING.md's list of pins to give a peripheral. That restriction is
        // about *reset*: once the app is running the pin is an ordinary input
        // with an onboard pull-up and a button to ground, and reading it costs
        // nothing and changes nothing. This code never drives it.
        //
        // `Pull::Up` all the same, so a devkit whose button is not populated
        // reads high (released) rather than floating into a stream of phantom
        // presses.
        spawner.spawn(
            firmware::button::run(Input::new(
                peripherals.GPIO9,
                InputConfig::default().with_pull(Pull::Up),
            ))
            .expect("Failed to spawn the BOOT button task"),
        );

        // The other half of that button: a press held for a second and a half
        // plays a demo brew through the tracker, so the now-brewing screen's
        // animations can be looked at on the glass without making coffee (see
        // `firmware::demo`). Nothing synthetic reaches `/metrics` or the
        // history, and a real brew always wins the tracker back. Spawned here
        // rather than beside the sim task because it is not a build-time mode
        // — it is what the button does.
        spawner.spawn(firmware::demo::run().expect("Failed to spawn the demo brew task"));
    }

    // find more examples https://github.com/embassy-rs/trouble/tree/main/examples/esp32
    let transport = BleConnector::new(peripherals.BT, Default::default())
        .expect("Failed to initialize the BLE controller/transport");
    // The host's resources, its stack and the runner driving it all live in
    // `firmware::ble` from here on — in statics, and in a task of their own —
    // rather than in this frame. That is what lets the application loop below
    // be a task too, instead of a future stitched onto `main` by a `select`:
    // a task's arguments have to be `'static`, and these used to be locals.
    let (stack, central, sink) = firmware::ble::start(BleController::new(transport), spawner);
    spawner.spawn(
        firmware::ble::app::run(stack, central, sink)
            .expect("Failed to spawn the BLE application task"),
    );

    // Every part of this firmware is a task now, and the main macro wants a
    // `!`: park forever instead of returning. The BLE host's own death is
    // handled by its supervisor (see `firmware::ble::start`), not here.
    loop {
        core::future::pending::<()>().await;
    }
}
