# Board architecture & variant combinations

The fleet idea: NFC readers + e-ink signs scattered around the coworking
space — coffee stats, meeting-room signs, foosball scoreboard, check-in,
vending. Different spots have different power/network realities. The trick is
to cover them all with **one PCB design and stuffing options (DNP zones)**,
not one design per device.

## The shared core (always populated)

- **ESP32-C6-MINI-1-N4** ($3.90) — RISC-V, WiFi 6, stable esp-hal, what the
  firmware already targets.
- **USB-C receptacle** + 2× 5.1 k CC pulldowns → 5 V power **and**
  flash/debug via the C6's built-in USB-Serial-JTAG. One connector, both
  jobs, ~$0.30 total. Always stuff it: even PoE boards want a debug port.
- 3.3 V regulation: buck (TPS563201, $0.08) so the same rail design accepts
  5 V USB, 5 V PoE-module output, or battery.
- SSD1677-class e-paper drive stage (~$1: Si1304BDL + 47 µH + 3× MBR0530 +
  caps) + 24-pin 0.5 mm FPC connector.
- 2–4 tactile buttons (Omron B3F for the high-traffic ones), active buzzer,
  test pads (GND/3V3/EN/GPIO9).

Board size = panel size. Two panel classes → likely **two PCB layouts
sharing one schematic library**:
- **Big board**: 4.26″ GDEY0426T82 (800×480, same SSD1677 controller as
  today's driver) — ~100×64 mm class.
- **Small board** (later): 2.9″ GDEY029T94, SSD1680 — badge-reader nodes.

## Stuffing-option zones

| Zone | Parts | Adds | Cost |
|---|---|---|---|
| **Ethernet** | W5500 + 25 MHz xtal + magjack | wired network (MACRAW → embassy-net) | ~$6 |
| **PoE** | 2× DB107S bridges + SDAPO DP1435-5V module (isolated, 13 W) | power over the same jack | ~$6 |
| **NFC** | castellated PN532 daughterboard (Questwise $13.80) or header for the red module; long-term: bare PN532 + AN1445 antenna | card/phone taps | $14 ⚠ |
| **Battery** | TP4056 + protection + JST + ORing | wire-free spots | ~$2 + cell |
| **Sensors** | LD2410 header (UART), SHT40, LDR | room-sign presence | $1–7 |

Zone rules that make one layout work:
- PoE zone depends on Ethernet zone (shares the magjack); USB-C works with
  everything (Schottky ORing onto the 5 V rail).
- NFC antenna area must be a copper keep-out on all layers — reserve it even
  on non-NFC builds (free real estate behind the panel).
- W5500 shares SPI with the panel/PN532 buses or gets SPI pins of its own —
  C6 GPIO matrix makes routing flexible; the C6 has enough pins either way.

## The five devices as stuffing configs

| Device | Panel | Network | Power | NFC | Extra |
|---|---|---|---|---|---|
| Coffee stats (current firmware) | 4.26″ (3.7″ today) | WiFi (BLE to the Jura!) | USB-C | optional | buttons |
| Meeting-room sign | 4.26″ | **Ethernet+PoE** (hallway drops) or WiFi+battery | PoE / battery | yes (badge = book room) | LD2410 presence |
| Foosball scoreboard | 4.26″ | WiFi | USB-C | optional (players badge in) | 2 big buttons per side |
| Check-in/out reader | 2.9″ small board (or big) | Ethernet+PoE near the door | PoE | **yes** | buzzer |
| Vending machine | 4.26″ | WiFi or Ethernet | USB-C | yes | **GM65 scanner on UART header** |

Note the C6 bonus nobody else has: the coffee firmware needs **BLE + WiFi
simultaneously** (Jura BLE link + Wi-Fi for `/metrics` and OTA) — the C6 does coex on one chip.
That alone rules out RP2350 for the coffee node.

## Rejected / deferred alternatives (see the other notes for details)

- **RP2350**: RISC-V mode unusable from embassy (`embassy-rp` is
  Cortex-M-only); no radio. Revisit if embassy-rp gains RISC-V.
- **ESP32 classic + RMII PHY**: Xtensa (rustc fork), EMAC Rust support
  3 months old, REF_CLK pain. A $2.87 W5500 wins.
- **ESP32-C5**: 5 GHz would be nice; Rust experimental, modules unbuyable.
  Watch.
- **Discrete PoE flyback**: only wins at volume; $5.60 isolated module for
  rev 1 (validated by LILYGO shipping the same family).
- **Bare PN532 + own antenna**: doable (AN1445 formulas in
  [nfc-and-input.md](nfc-and-input.md), needs NanoVNA tuning) — rev 2+ if
  unit count justifies it.

## Rev-1 plan sketch

One 4-layer board (sig / gnd / pwr / sig — 4-layer is ~$5 extra and makes
the boost + RF + FPC routing much more forgiving), 4.26″ panel outline:

1. Schematic in KiCad 10 with **all** zones drawn; per-variant BOMs via
   KiCad design variants.
2. Order qty 5–10 at JLCPCB (DDP, Standard PCBA — the C6 module forces it):
   e.g. 2× full (Ethernet+PoE+NFC), 3× WiFi/USB-only.
3. Rough unit cost, full variant, before fab/assembly fees: module 3.90 +
   W5500 zone 6 + PoE 6 + NFC 14 + panel 18 + misc 3 ≈ **$51**; WiFi/USB
   variant ≈ **$26**. Plus PCB+assembly amortized ≈ $15–25/board at qty 5.
   (A Waveshare 3.7″ HAT alone is $29 — the economics work.)
4. Enclosure: 3D-printed bezel-front case (shop in Strasbourg TBD), panel
   clamped at the glass edges, FPC never creased.

Open questions before schematic work: FPC connector part number; magjack
part (copy LILYGO/Olimex wiring); whether JLC forces whole-order Standard
PCBA; GDEY0426T82 sample validation against the epd3in7 driver.
