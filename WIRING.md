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
