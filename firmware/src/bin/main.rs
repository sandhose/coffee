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

extern crate alloc;

// This creates a default app-descriptor required by the esp-idf bootloader.
// For more information see: <https://docs.espressif.com/projects/esp-idf/en/stable/esp32/api-reference/system/app_image_format.html#application-description>
esp_bootloader_esp_idf::esp_app_desc!();

/// The first bytes of the SHA-256 of the ELF file this image was made from.
fn elf_hash() -> [u8; 8] {
    let hash = core::ptr::from_ref(ESP_APP_DESC.app_elf_sha256());
    // SAFETY: a valid reference. Volatile because espflash fills the hash in
    // when it makes the image: the compiler only ever sees zeros.
    let hash = unsafe { hash.read_volatile() };
    core::array::from_fn(|i| hash[i])
}

// `main`'s frame is 8–12 KiB even without the BLE bring-up: the awaited boot
// sequence (storage, OTA, config, Wi-Fi) inlines its futures into it.
#[allow(
    clippy::large_stack_frames,
    reason = "it's not unusual to allocate larger buffers etc. in main"
)]
#[esp_rtos::main]
async fn main(spawner: Spawner) -> ! {
    // generator version: 1.3.0
    // generator parameters: --chip esp32c6 -o unstable-hal -o alloc -o embassy -o wifi -o ble-trouble -o defmt -o esp-backtrace

    firmware::memory::paint_stack();

    // The HAL, the heap, and the peripherals under the names of their jobs
    // (see `firmware::bsp`, and WIRING.md for the pin map).
    let board = firmware::bsp::init();

    // Boot diagnostics: why did we come up, and how many times has that
    // happened? Both are cheap boot-time facts exposed on `/metrics` (see
    // `firmware::metrics`) rather than anything gated on Wi-Fi or BLE.
    let boot_count = firmware::boot::record_boot();
    let reset_reason = esp_hal::rtc_cntl::reset_reason(esp_hal::system::Cpu::ProCpu);
    firmware::logs::open(boot_count, firmware::boot::reset_reason_code(), elf_hash());
    info!(
        "boot: #{=u32}, reset reason {}",
        boot_count,
        defmt::Debug2Format(&reset_reason)
    );
    firmware::observe::status(firmware::status::SystemStatus::Booting);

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
    // history's ring views (see `firmware::storage`).
    //
    // After the watchdog feeder exists, before either radio does: every flash
    // ROM call masks all interrupts on the core, and a first boot after the
    // `stats` partition appeared erases half a megabyte in ~30–45 ms windows.
    // `board.flash` is consumed here and only here, because
    // `FlashStorage::new` panics if it is ever constructed twice.
    //
    // The handle it returns is a `Copy` reference to the three ring queues,
    // and goes to the history task. A `None` (no `stats` partition) is not
    // fatal: every consumer treats it as "storage is off" and carries on.
    let flash = firmware::storage::init(board.flash).await;
    let rings = flash.rings;

    // OTA, and — first thing, before anything slow — the boot-time fail-safe:
    // an image that was activated but never confirmed marks itself invalid
    // here, so that every reset from this point on lands back on the previous
    // slot until `ota::self_test` says otherwise (see `firmware::ota` and
    // OTA.md), so this sits above the replay, the clock and both radios rather
    // than next to the task spawns below.
    let updater = firmware::ota::init(flash.slots).await;

    // The crypto accelerators (see `firmware::crypto`). Their drivers
    // busy-wait on the hardware, so they start only once the watchdog is armed
    // and a trial boot is marked `Invalid`: a wait that never ends then resets
    // onto the previous slot. Before the HTTP server (OTA's image digest) and
    // the pusher (TLS), whose SHA and AES operations spin forever on a work
    // queue that has no driver yet.
    firmware::crypto::sha::start(board.sha);
    firmware::crypto::aes::start(board.aes);
    firmware::crypto::ecc::start(board.ecc);
    firmware::crypto::rsa::start(board.rsa);
    // Holds the executor for a few seconds, feeding the watchdog between its
    // checks.
    #[cfg(feature = "crypto-selftest")]
    firmware::crypto::selftest();

    // Runtime configuration: the hostname, the Wi-Fi credentials and the
    // bearer token, read off the `nvs` partition (see `firmware::config` and
    // CONFIG.md).
    //
    // After `storage::init`, which provides the partition; before the Wi-Fi
    // bring-up, which reads the credentials, and before both radios like every
    // boot-time flash user. A `None` means no writable store: the accessors
    // fall back to their compile-time defaults (hostname `coffee`,
    // `OTA_TOKEN`) and there are no Wi-Fi credentials.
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
    //   seconds — it yields between items so the feeder keeps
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
    )
    .await;
    let net_stack = stacks.station;
    // The BLE loop below must never wait on Wi-Fi: both the metrics server and
    // the address logging run as their own tasks, and answer/log whenever the
    // link happens to be up.
    //
    // One task for the whole HTTP server: `edge-http` multiplexes its acceptor
    // and worker futures internally (see `firmware::http`).
    spawner.spawn(
        firmware::http::serve(net_stack, updater, config)
            .expect("Failed to spawn the metrics HTTP server"),
    );
    spawner.spawn(
        firmware::net::log_address(net_stack).expect("Failed to spawn the address-logging task"),
    );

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
    spawner.spawn(firmware::restart::rebooter().expect("Failed to spawn the OTA reboot task"));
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

    // Delivers the rings to the coffee-log backend; inert without `push_url`
    // and `push_token` (see `firmware::push`). After the radios, which the
    // RNG behind its signal run id draws entropy from.
    spawner.spawn(firmware::push::run(net_stack, rings).expect("Failed to spawn the pusher task"));

    // Synthetic counter movements for developing away from the machine. Only
    // publishes while the BLE session is down, and goes through the same
    // `machine::publish` seam the BLE loop does — see `firmware::sim`.
    #[cfg(feature = "sim")]
    spawner.spawn(firmware::sim::run().expect("Failed to spawn the synthetic publisher"));

    // -------------------------------------------------------------------
    // Status LED, see `firmware::led`. `firmware::status` is what feeds it;
    // BLE/net code below only ever calls `firmware::observe::status`.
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
    // history, and a real brew always wins the tracker back.
    spawner.spawn(firmware::demo::run().expect("Failed to spawn the demo brew task"));

    // The BLE host's resources, stack and runner live in `firmware::ble`'s
    // statics and its own task, so the application loop can be a task too
    // (task arguments must be `'static`).
    let (stack, central, sink) = firmware::ble::start(radios.ble, spawner);
    spawner.spawn(
        firmware::ble::app::run(stack, central, sink)
            .expect("Failed to spawn the BLE application task"),
    );

    // This frame is the largest of the boot and is not on the stack again.
    info!(
        "boot: stack {=u32} B never used, heap {=u32} B free",
        firmware::memory::stack_free_min(),
        firmware::memory::heap_free()
    );

    // The main macro wants a `!`: park forever. The BLE host's own death is
    // handled by its runner task (see `firmware::ble::start`), not here.
    loop {
        core::future::pending::<()>().await;
    }
}
