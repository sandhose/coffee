//! The board: an ESP32-C6-DevKitC-1 with the e-paper HAT and the PN532 on SPI2.
//!
//! This module is the one place in the code that says which peripheral and
//! which GPIO does what; WIRING.md is the pin map it implements. [`init`] hands
//! the chip's singletons out under the names of their jobs, and the functions
//! below build each job's driver from its group. Building is left to the
//! caller's timing: `main` calls each of them at the point in the boot sequence
//! where that hardware may come up (see the order constraints there).

use embassy_embedded_hal::shared_bus::asynch::spi::SpiDeviceWithConfig;
use embassy_sync::mutex::Mutex;
use esp_hal::clock::CpuClock;
use esp_hal::gpio::{Input, InputConfig, Level, Output, OutputConfig, Pull};
use esp_hal::peripherals::AES;
use esp_hal::peripherals::{
    BT, DMA_CH0, ECC, FLASH, FROM_CPU_INTR0, GPIO2, GPIO6, GPIO7, GPIO8, GPIO9, GPIO18, GPIO19,
    GPIO20, GPIO21, GPIO22, GPIO23, RMT, RSA, RTC_TIMER, SHA, SPI2, TIMG0, WIFI,
};
use esp_hal::rmt::Rmt;
use esp_hal::spi::master::{Config as SpiConfig, Spi};
use esp_hal::spi::{BitOrder, Mode as SpiMode};
use esp_hal::time::Rate;
use esp_hal::{dma_rx_buffer, dma_tx_buffer};
use esp_radio::ble::controller::BleConnector;
use esp_radio::wifi::{ControllerConfig, WifiController};
use static_cell::StaticCell;

use crate::ble::BleController;
use crate::led::StatusLed;
use crate::{display, led, nfc};

/// The chip's peripherals, grouped by what this board uses them for.
pub struct Board {
    /// Timer group 0: its watchdog is `crate::wdt`'s, its timer the RTOS tick.
    pub timg0: TIMG0<'static>,
    /// The software interrupt `esp_rtos` schedules on.
    pub sw_interrupt: FROM_CPU_INTR0<'static>,
    /// SPI flash, for `crate::storage`. Constructed once only:
    /// `FlashStorage::new` panics on a second instance.
    pub flash: FLASH<'static>,
    /// SHA accelerator, for `crate::push::tls::hw::sha`'s work queue.
    pub sha: SHA<'static>,
    /// AES accelerator, for `crate::push::tls::hw::aes`'s work queue.
    pub aes: AES<'static>,
    /// RSA accelerator, for `crate::push::tls::hw::rsa`.
    pub rsa: RSA<'static>,
    /// RTC timer, for `crate::clock`'s anchor across soft resets.
    pub rtc: RTC_TIMER<'static>,
    /// ECC accelerator, for `crate::push::tls::hw::ecc`.
    pub ecc: ECC<'static>,
    /// Both radios. See [`radios`].
    pub radio: RadioPeripherals,
    /// The onboard WS2812. See [`status_led`].
    pub led: LedPeripherals,
    /// SPI2 and the pins of its two devices. See [`spi_devices`].
    pub spi: SpiPeripherals,
    /// The devkit's BOOT button. See [`boot_button`].
    pub boot_button: GPIO9<'static>,
}

/// The BLE and Wi-Fi halves of the combo radio.
pub struct RadioPeripherals {
    pub bt: BT<'static>,
    pub wifi: WIFI<'static>,
}

/// The status LED: the onboard WS2812's data line, driven by RMT.
pub struct LedPeripherals {
    pub rmt: RMT<'static>,
    /// Also a strapping pin; the WS2812 is wired to it on the devkit.
    pub data: GPIO8<'static>,
}

/// SPI2 with its DMA channel, the shared bus lines, and each device's own pins.
pub struct SpiPeripherals {
    pub spi: SPI2<'static>,
    pub dma: DMA_CH0<'static>,
    pub sck: GPIO6<'static>,
    pub mosi: GPIO7<'static>,
    /// Read by the PN532 only; the panel is write-only.
    pub miso: GPIO2<'static>,
    pub epd_cs: GPIO18<'static>,
    pub epd_dc: GPIO19<'static>,
    pub epd_rst: GPIO20<'static>,
    pub epd_busy: GPIO21<'static>,
    pub nfc_cs: GPIO22<'static>,
    pub nfc_irq: GPIO23<'static>,
}

/// Initializes the HAL at full CPU clock, sets up the heap, and splits the
/// peripherals into a [`Board`].
pub fn init() -> Board {
    let config = esp_hal::Config::default().with_cpu_clock(CpuClock::max());
    let p = esp_hal::init(config);

    esp_alloc::heap_allocator!(#[esp_hal::ram(reclaimed)] size: 65536);
    // Second heap region, for coex. Unlike the reclaimed region above it is a
    // `static` in `.bss`, and esp-hal's `stack.x` gives the CPU0 stack whatever
    // RWDATA is left after `.bss`, so every byte added here comes off the
    // stack. The two together are a constant 147.5 KiB with the current
    // `.bss` (measured from the release ELF's `.bss` and `_stack_start` -
    // `_stack_end`):
    //
    // |  this size | `.bss`    |   stack  |
    // |------------|-----------|----------|
    // |     64 KiB | 254.8 KiB | 83.5 KiB |
    // |     88 KiB | 278.8 KiB | 59.5 KiB |
    // |     96 KiB | 286.8 KiB | 51.5 KiB |  <- here, 3.5 KiB above the floor
    // |    112 KiB | 302.8 KiB | 35.5 KiB |  under `STACK_FLOOR`, fails to link
    //
    // The `sim` build's `.bss` is 0.9 KiB larger, leaving 2.6 KiB.
    //
    // An 18.6 KiB stack overflows into `.bss` under `main`'s 8–12 KiB frame,
    // surfacing as a `Store/AMO access fault` inside the Wi-Fi blob's
    // `cnx_auth_done`; esp-hal's stack-guard watchpoint misses it because a
    // frame that large steps over the 4-byte guard word. `build.rs` fails the
    // link below its `STACK_FLOOR` of 48 KiB.
    //
    // Steady-state use measured on the board is 131–134 KiB, 32.8 KiB of it the
    // display's 4-gray buffer, so 64 + 96 = 160 KiB leaves about 26–29 KiB free.
    esp_alloc::heap_allocator!(size: 96 * 1024);

    Board {
        timg0: p.TIMG0,
        sw_interrupt: p.FROM_CPU_INTR0,
        flash: p.FLASH,
        sha: p.SHA,
        aes: p.AES,
        rsa: p.RSA,
        rtc: p.RTC_TIMER,
        ecc: p.ECC,
        radio: RadioPeripherals {
            bt: p.BT,
            wifi: p.WIFI,
        },
        led: LedPeripherals {
            rmt: p.RMT,
            data: p.GPIO8,
        },
        spi: SpiPeripherals {
            spi: p.SPI2,
            dma: p.DMA_CH0,
            sck: p.GPIO6,
            mosi: p.GPIO7,
            miso: p.GPIO2,
            epd_cs: p.GPIO18,
            epd_dc: p.GPIO19,
            epd_rst: p.GPIO20,
            epd_busy: p.GPIO21,
            nfc_cs: p.GPIO22,
            nfc_irq: p.GPIO23,
        },
        boot_button: p.GPIO9,
    }
}

/// Both radio controllers, BLE first.
pub struct Radios {
    pub ble: BleController,
    pub wifi: WifiController<'static>,
}

/// Brings up the BLE controller, then the Wi-Fi controller.
///
/// That is the order esp-radio's coex examples use. On this chip's combo PHY,
/// only Wi-Fi's own PHY enable switches Wi-Fi RX on, so it should be the last
/// PHY bring-up.
pub fn radios(radio: RadioPeripherals) -> Radios {
    let transport = BleConnector::new(radio.bt, Default::default())
        .expect("Failed to initialize the BLE controller/transport");

    // Modem power save while disconnected stays off. The default follows the
    // blobs' `CONFIG_ESP_WIFI_STA_DISCONNECTED_PM_ENABLE`, which is on.
    let wifi = WifiController::new(
        radio.wifi,
        ControllerConfig::default().with_sta_disconnected_pm(false),
    )
    .expect("Failed to initialize Wi-Fi controller");

    Radios {
        ble: BleController::new(transport),
        wifi,
    }
}

/// The status LED's driver, on RMT channel 0.
pub fn status_led(led: LedPeripherals) -> StatusLed {
    let rmt = Rmt::new(led.rmt, led::RMT_FREQUENCY)
        .expect("Failed to initialize RMT")
        .into_async();
    led::driver(rmt.channel0, led.data)
        .expect("Failed to configure the status LED's RMT TX channel")
}

/// The e-paper panel and the PN532, sharing SPI2 behind one mutex.
///
/// `SpiDeviceWithConfig` re-applies its device's `Config` on every
/// transaction, which is what lets a 10 MHz MSB-first panel and a 1 MHz
/// LSB-first reader interleave without either knowing about the other.
///
/// The reader is only constructed here: `SAMConfiguration` and the
/// firmware-version read happen inside `crate::nfc`'s task, after the first
/// paint, so a slow or dead chip costs the panel nothing.
pub fn spi_devices(spi: SpiPeripherals) -> (display::Panel, nfc::Reader) {
    // The panel is write-only, so the RX half exists only because the
    // buffers come in pairs; 512 bytes is the smallest useful size and is
    // already what the PN532's longest reply will want. 8 KiB of TX is
    // plenty for a 16.8 KiB frame — `SpiDma::write_async` chunks
    // anything larger by itself.
    let dma_rx_buf = dma_rx_buffer!(512).expect("Failed to build the SPI2 RX DMA buffer");
    let dma_tx_buf = dma_tx_buffer!(8192).expect("Failed to build the SPI2 TX DMA buffer");

    // Whatever config goes on the bus itself is overwritten by the first
    // device transaction, so the meaningful ones are the two below.
    let bus = Spi::new(spi.spi, SpiConfig::default())
        .expect("Failed to initialize SPI2")
        .with_sck(spi.sck)
        .with_mosi(spi.mosi)
        .with_miso(spi.miso)
        .with_dma(spi.dma)
        .with_buffers(dma_rx_buf, dma_tx_buf)
        .into_async();

    static SPI_BUS: StaticCell<display::Bus> = StaticCell::new();
    let bus = SPI_BUS.init(Mutex::new(bus));

    // The panel: 10 MHz, mode 0, MSB-first (the default bit order).
    let epd_config = SpiConfig::default()
        .with_frequency(Rate::from_mhz(10))
        .with_mode(SpiMode::_0);
    // The reader: mode 0 as well, but LSB-first in both directions — they
    // are separate fields, and getting only one of them right produces
    // plausible-looking garbage (pn532-async's module docs). 1 MHz against
    // the chip's 5 MHz ceiling: the driver adds no delay between transactions
    // and relies on the executor's gap at this clock being enough.
    let nfc_config = SpiConfig::default()
        .with_frequency(Rate::from_mhz(1))
        .with_mode(SpiMode::_0)
        .with_read_bit_order(BitOrder::LsbFirst)
        .with_write_bit_order(BitOrder::LsbFirst);

    let output = OutputConfig::default();
    let cs = Output::new(spi.epd_cs, Level::High, output);
    let dc = Output::new(spi.epd_dc, Level::Low, output);
    let rst = Output::new(spi.epd_rst, Level::High, output);
    // BUSY is active high, and the driver's wait for it has no timeout — a
    // panel that never releases it is a wiring fault. The pull-down keeps a
    // board with no panel attached from reading busy forever and parking the
    // display task in an await nothing can cancel.
    let busy = Input::new(spi.epd_busy, InputConfig::default().with_pull(Pull::Down));

    let panel = display::Panel::new(SpiDeviceWithConfig::new(bus, cs, epd_config), busy, dc, rst);

    // Idle-high CS, and an IRQ input with a pull-up: the chip pulls IRQ low
    // while it has a frame waiting and releases it as the host reads, so the
    // pull-up keeps the line defined while it is not driving — and, on a
    // board with no reader attached, makes "no frame ever" the state
    // `nfc::Irq` reports as an absent reader rather than an await nothing can
    // cancel.
    let reader = nfc::Reader::new(
        SpiDeviceWithConfig::new(
            bus,
            Output::new(spi.nfc_cs, Level::High, output),
            nfc_config,
        ),
        nfc::Irq::new(Input::new(
            spi.nfc_irq,
            InputConfig::default().with_pull(Pull::Up),
        )),
    );

    (panel, reader)
}

/// The BOOT button as an active-low input.
///
/// A strapping pin, sampled by the ROM at reset; once the app runs it is an
/// ordinary input with an onboard pull-up and a button to ground, and nothing
/// in this firmware drives it. `Pull::Up` all the same, so a devkit whose
/// button is not populated reads released rather than floating.
pub fn boot_button(pin: GPIO9<'static>) -> Input<'static> {
    Input::new(pin, InputConfig::default().with_pull(Pull::Up))
}
