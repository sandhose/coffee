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
use esp_hal::timer::timg::TimerGroup;
use esp_println as _;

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

    // The HAL, the heap, and the peripherals under the names of their jobs
    // (see `firmware::bsp`, and WIRING.md for the pin map).
    let board = firmware::bsp::init();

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

    let timg0 = TimerGroup::new(board.timg0);
    // Armed before `esp_rtos::start`: a panic or a wedged task during Wi-Fi/BLE
    // bring-up should reboot too, not just once the feeder task itself is
    // running (see `firmware::wdt`). The timer stays in that module from here
    // on, so that the OTA writer can feed it synchronously.
    firmware::wdt::arm(timg0.wdt);
    esp_rtos::start(timg0.timer0, board.sw_interrupt);

    info!("Embassy initialized!");

    spawner.spawn(firmware::wdt::feeder().expect("Failed to spawn the watchdog feeder task"));

    // Flash: the partition table, the boot's slot identity, and the brew
    // history's ring views (see `firmware::storage` and docs/archive/STATS.md).
    //
    // Deliberately here — after the watchdog feeder exists, before either radio
    // does. Every flash ROM call masks *all* interrupts on the core, and a
    // first boot after the `stats` partition appeared erases half a megabyte in
    // ~30–45 ms windows; doing that while nothing is transmitting costs
    // nobody anything. `board.flash` is consumed here and only here,
    // because `FlashStorage::new` panics if it is ever constructed twice.
    //
    // The handle it returns is a `Copy` reference to the three ring queues,
    // and goes to the history task, which is the only consumer now. A `None`
    // here is not fatal by design: no `stats` partition means no history,
    // nothing more — every consumer treats it as "storage is off" and carries
    // on.
    let flash = firmware::storage::init(board.flash).await;
    let rings = flash.rings;

    // OTA, and — first thing, before anything slow — the boot-time fail-safe:
    // an image that was activated but never confirmed marks itself invalid
    // here, so that every reset from this point on lands back on the previous
    // slot until `ota::self_test` says otherwise. That ordering is the whole
    // safety argument (see `firmware::ota` and OTA.md), which is why this sits
    // above the replay, the clock and both radios rather than next to the
    // task spawns below. Consumes the SHA accelerator, which nothing else
    // uses; it is what verifies an uploaded image against its own digest.
    let updater = firmware::ota::init(flash.slots, board.sha).await;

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
    firmware::clock::init(esp_hal::rtc_cntl::Rtc::new(board.rtc));

    // Both radio controllers, in the order `firmware::bsp::radios` documents.
    let radios = firmware::bsp::radios(board.radio);

    // Two stacks come back: the station's, which everything below uses, and the setup
    // hotspot's, which is idle until the board finds it cannot join a network at all (see
    // `firmware::net`'s access-point docs and PROVISIONING.md).
    let stacks = firmware::net::start(
        &spawner,
        radios.wifi,
        esp_radio::wifi::Interface::station(),
        esp_radio::wifi::Interface::access_point(),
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
    // Status LED, see `firmware::led`. `firmware::status` is what feeds it;
    // BLE/net code below only ever calls `firmware::status::set`.
    // -------------------------------------------------------------------
    let led = firmware::bsp::status_led(board.led);
    spawner.spawn(firmware::led::led_task(led).expect("Failed to spawn the LED task"));
    spawner
        .spawn(firmware::led::status_bridge().expect("Failed to spawn the status/LED bridge task"));

    // -------------------------------------------------------------------
    // E-paper stats display (Waveshare 3.7", SSD1677) and PN532 card reader,
    // both on SPI2 — DISPLAY.md for the screens, WIRING.md for the pin map.
    // `firmware::bsp` builds them; `firmware::display` owns the panel and every
    // decision about when the glass is refreshed, and `firmware::nfc` owns the
    // reader and every decision about when the RF field is up.
    //
    // Nothing above waits for either of these and nothing below depends on
    // them. Neither task is on the watchdog's list: a wedged panel or an
    // absent reader must not reboot a board whose actual job is the BLE
    // bridge.
    // -------------------------------------------------------------------
    let (panel, nfc) = firmware::bsp::spi_devices(board.spi);
    spawner.spawn(firmware::display::run(panel).expect("Failed to spawn the display task"));
    spawner.spawn(firmware::nfc::run(nfc).expect("Failed to spawn the card reader task"));

    // The BOOT button, which cycles the display's screens.
    spawner.spawn(
        firmware::button::run(firmware::bsp::boot_button(board.boot_button))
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

    // find more examples https://github.com/embassy-rs/trouble/tree/main/examples/esp32
    // The host's resources, its stack and the runner driving it all live in
    // `firmware::ble` from here on — in statics, and in a task of their own —
    // rather than in this frame. That is what lets the application loop below
    // be a task too, instead of a future stitched onto `main` by a `select`:
    // a task's arguments have to be `'static`, and these used to be locals.
    let (stack, central, sink) = firmware::ble::start(radios.ble, spawner);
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
