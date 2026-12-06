# Wiring: e-paper + NFC on ESP32-C6-DevKitC-1 (v1.2)

Peripherals:

- **Waveshare 3.7″ e-Paper HAT** (480×280 B/W, SSD-class controller) — wire via its
  8-pin PH2.0 connector/cable, ignore the Raspberry Pi 40-pin header.
  Rust driver: the in-house `epd3in7` crate (`drivers/epd3in7`, embedded-hal-async,
  fully async; B/W with partial refresh + Full/Fast/Turbo waveforms, and 4-gray).
- **PN532 NFC module, red "V3" board** — set the DIP switches to **SPI mode**
  (SET0=OFF, SET1=ON; table is silkscreened on the board). Solder the straight
  8-pin header (the pre-wired 4-pin cable is the I2C side — don't use I2C: the
  PN532 clock-stretches and is flaky on ESP32-class I2C).
  Rust driver: the in-house `pn532-async` crate (`drivers/pn532-async`,
  embedded-hal-async; card protocol decoding in `drivers/nfc-cards`).

Both share SPI2 (SCK + MOSI common, one CS each). Only the PN532 uses MISO —
the e-paper is write-only. Everything is 3.3 V; no level shifters.

**Status: as built.** Both peripherals are wired and driven. `firmware::bsp`
is the pin map below in code and builds both devices, `main.rs` spawns their
tasks; `firmware::display` owns the panel (DISPLAY.md) and `firmware::nfc`
owns the reader. See "As built" at the bottom for what the board taught us.

## Pin map

| Signal        | ESP32-C6 | E-paper (8-pin) | PN532 (SPI header) |
|---------------|----------|-----------------|--------------------|
| 3.3 V         | 3V3      | VCC             | VCC                |
| GND           | GND      | GND             | GND                |
| SPI SCK       | GPIO6    | CLK             | SCK                |
| SPI MOSI      | GPIO7    | DIN             | MOSI               |
| SPI MISO      | GPIO2    | —               | MISO               |
| CS (display)  | GPIO18   | CS              | —                  |
| DC            | GPIO19   | DC              | —                  |
| RST (display) | GPIO20   | RST             | —                  |
| BUSY          | GPIO21   | BUSY            | —                  |
| CS (NFC)      | GPIO22   | —               | SS/NSS             |
| IRQ (optional)| GPIO23   | —               | IRQ                |
| BOOT button   | GPIO9    | —               | —                  |

**BOOT** is the devkit's own button, wired on-board to GPIO9 and to ground —
nothing is soldered for it. The firmware reads it as an ordinary active-low
input with `Pull::Up` and uses it to cycle the display's screens (see
DISPLAY.md). It is a strapping pin, which is exactly why it appears in the
"avoid" list below and *not* in the SPI rows: the restriction is about the
level the ROM samples at reset, and a runtime input that is never driven does
not change that. Nothing in this firmware ever configures GPIO9 as an output.

All of the peripheral pins are exposed on the v1.2 headers (GPIO2/6/7 on J1,
GPIO18–23 on J3). The C6 GPIO matrix means any pin can move if the layout
prefers it — just avoid:

- GPIO4, 5, 8, 9, 15 — strapping pins (GPIO8 also drives the onboard WS2812,
  GPIO9 the BOOT button above)
- GPIO12/13 — native USB-JTAG port
- GPIO16/17 — UART0 to the CP2102N flashing/console bridge
- GPIO14, GPIO24–30 — not bonded out on the WROOM-1 module at all

## SPI configuration

The two devices need **different bus configs**:

- E-paper: mode 0, **MSB-first** (the usual default)
- PN532: mode 0, **LSB-first**

Share the bus with `embassy_embedded_hal`'s `SpiDeviceWithConfig` over a mutexed
SPI2, giving each device its own `esp_hal::spi::master::Config` (set
`BitOrder::LsbFirst` on the PN532's only). PN532 CS also wants a small dead time
between transactions.

As built: e-paper at 10 MHz, PN532 at 1 MHz, both mode 0, and the PN532's bit
order set on **both** `with_read_bit_order` and `with_write_bit_order` — they
are separate fields and getting only one right produces plausible garbage. The
dead time needs nothing here: the driver deliberately adds no delay, on the
argument that at 1 MHz the gap the executor leaves between operations covers
it, and this board is not the exception it reserves that judgement for. One
feature *is* load-bearing, though — `embassy-embedded-hal/time`, without which
`SpiDeviceWithConfig` rejects the `Operation::DelayNs` that `Pn532::wake_up`
uses to hold CS low for its 2 ms, and the reader never starts.

## Power

USB-C into the devkit is sufficient. Budget on the 3.3 V rail:

- ESP32-C6 WiFi TX burst: ~350 mA (ms-scale)
- PN532 with RF field on: ~100–150 mA
- E-paper during its 1–2 s refresh: ~30–50 mA

Worst-case simultaneous ≈ 550 mA vs. the onboard SGM2212 LDO rated 800 mA —
fine for bursts, but thermally marginal if *sustained* (~0.9 W in a SOT-223,
θJA 117 °C/W). In practice it never is: **duty-cycle the NFC polling** (field on
a few times per second, off between) and the average draw stays low. Escape
hatch if everything must run continuously in a hot enclosure: feed 3V3 from an
external buck instead of the LDO.

As built, `firmware::nfc` duty-cycles it two ways. The field is raised for one
poll and lowered before the sleep **whatever the poll did**, failures included —
that is the entire shape of `scan_once`, and the reason it is a separate
function from the polling it wraps. And the sleep itself is paced by which
screen is up: 300 ms while the NFC screen is showing (somebody is standing
there tapping cards), 1.5 s otherwise. Polling never stops, because a tag is a
fact about the world whatever is on the glass; only its rate changes. A poll is
a few tens of milliseconds — three families at five activation retries each —
so the background duty cycle is a couple of percent.

## As built

**The reader is not load-bearing, by construction.** `firmware::bsp`
*constructs* the PN532 and nothing more: `SAMConfiguration` and the
firmware-version read happen inside `firmware::nfc`'s task, on the far side of
the first display paint. A chip that is unplugged, in I2C mode or dead costs
the glass nothing, and the reader task is not on the watchdog's list — an
absent reader must not reboot a board whose actual job is the BLE bridge.

**IRQ gets a bound, and the bound is on the pin.** `pn532-async` has no
host-side timeouts on purpose, and bounds *the chip's* search instead. That does
not cover the case this board has to survive — no chip at all — where the
pull-up holds IRQ high forever and the first `SAMConfiguration` parks on a wait
nothing can cancel. Harmless (the bus was given back before the wait) but it
means the screen could only ever say "starting". So `firmware::nfc::Irq` wraps
GPIO23 in an `embedded_hal_async::digital::Wait` implementation that fails after
two seconds. Deliberately there rather than as a `select` around the driver's
futures: dropping a future that might be mid-transaction would leave chip-select
asserted with the bus mutex released, and the PN532 would then read the panel's
next refresh as commands. Failing the *pin* hands the driver an ordinary `Err`
from a point where the transaction has already completed. The driver's warning
about stale frames still applies to what is left, so any error at all sends the
task back through the full bring-up — `wake_up` included, which is the
resynchronisation the driver documents for power-on — behind a backoff that
doubles from 5 s to 60 s.

**MISO is no longer speculative.** It was wired from the first line of display
work "because the bus is shared"; the PN532 is the tenant that reads.
