# MCU, Ethernet & PoE notes

Research snapshot: 2026-08-14. Prices are LCSC unless noted, USD, qty 1 (volume
price in parens where interesting). Anything marked ⚠ was not fully verified —
re-check before committing a BOM.

## ESP32 variant survey

| Chip | Arch | WiFi | BT | 802.15.4 | Native USB | RMII EMAC | SRAM | esp-hal (surveyed at 1.1.2) | Status |
|---|---|---|---|---|---|---|---|---|---|
| ESP32 (classic) | Xtensa LX6 2×240 MHz | 4 | 4.2 | – | **none** (needs bridge) | **yes** | 520 KB | stable | mature |
| ESP32-S2 | Xtensa LX7 1×240 | 4 | – | – | OTG FS | – | 320 KB | stable | mature |
| ESP32-S3 | Xtensa LX7 2×240 | 4 | 5 LE | – | OTG FS + USB-Serial-JTAG | – | 512 KB | stable | mature |
| ESP32-C3 | RISC-V 1×160 | 4 | 5 LE | – | USB-Serial-JTAG | – | 400 KB | stable | mature |
| **ESP32-C6** | RISC-V 1×160 + LP core | **6** | 5 LE | **yes** | USB-Serial-JTAG | – | 512 KB | **stable** | mature |
| ESP32-H2 | RISC-V 1×96 | – | 5.3 LE | yes | USB-Serial-JTAG | – | 320 KB | stable | mature |
| ESP32-P4 | RISC-V 2×400 + LP | – (needs companion) | – | – | OTG **HS** + FS | **yes** | 768 KB | unreleased (main only) | MP rev ≥v3.0 |
| ESP32-C5 | RISC-V 1×240 | **6 dual-band** (2.4+5 GHz) | 5 LE | yes | USB-Serial-JTAG | – | 384 KB | experimental (1.1.0+) | MP since 2025-04 |
| ESP32-C61 | RISC-V 1×160 | 6 (2.4G) | 5 LE | – | USB-Serial-JTAG | – | 320 KB | experimental | MP since 2025-06 |
| ESP32-S31 | RISC-V 2×320 | 6 | 5.4 | yes | pre-release | **gigabit** | 512 KB | not yet | MP Jul 2026 |

Key facts:

- All C-series have the **built-in USB-Serial-JTAG**: a USB-C connector + two
  5.1k CC pulldowns is a complete flash/debug port. No CP2102/CH340 needed.
- RISC-V chips build on **mainline rustc**; Xtensa (classic/S2/S3) still needs
  the espup rustc fork.
- esp-hal ecosystem (versions in this repo's lock, Dec 2026): esp-hal 1.2.3,
  `esp-wifi` → **`esp-radio`** (1.0.0-beta.1), `esp-hal-embassy` merged into
  **`esp-rtos`** (0.4.0). Embassy
  works on everything except P4.
- **ESP32-C5** would buy 5 GHz WiFi, but Rust support is explicitly
  experimental and modules were out of stock on LCSC (⚠ indicative $14.28).
  Revisit later; not for this board.
- **ESP32-P4** and **S31** are the only Espressif RISC-V parts with an
  Ethernet MAC, but P4 has no radio + no released esp-hal support, and S31 has
  no Rust story yet.

### Module prices (LCSC, live 2026-08)

| Module | LCSC | $1 / $100 / $1k | Stock |
|---|---|---|---|
| ESP32-C6-MINI-1-N4 | C5736265 | 3.90 / 3.01 / 2.81 | 3 095 |
| ESP32-C6-MINI-1-H4 | C6553337 | 4.55 / 3.12 / 2.86 | 1 028 |
| ESP32-C6-WROOM-1-N8 | C5366877 | 4.23 / 3.26 / 3.04 | 1 729 |
| ESP32-C3-MINI-1-N4 | C2838502 | 3.83 / 2.92 / 2.79 | 10 823 |
| ESP32-S3-WROOM-1-N4 | C2913197 | 4.13 / 3.14 / 2.92 | 2 236 |
| ESP32-WROOM-32E-N4 | C701341 | 3.75 / 2.70 / 2.53 | 12 745 |

JLCPCB note: ESP32-C6-MINI-1 is in the assembly catalog but **Standard PCBA
only** (castellated/leadless → X-ray inspection + fixture). See
[eda-and-fabrication.md](eda-and-fabrication.md).

**Verdict: ESP32-C6 stays.** Only chip that is simultaneously RISC-V,
tier-1-stable in esp-hal/esp-radio/esp-rtos, WiFi 6, ~$3–4/module, and in
stock. It's also what the firmware already targets.

## RP2040 / RP2350

| | RP2040 | RP2350 (Arm) | RP2350 (RISC-V) | ESP32-C6 |
|---|---|---|---|---|
| Cores | 2× M0+ 133 MHz | 2× M33 150 MHz | 2× Hazard3 RV32 150 MHz | 1× RV32 160 MHz |
| Radio | none | none | none | WiFi6+BLE+15.4 |
| Flash | external QSPI | external (RP2354: 2 MB in-pkg ⚠ availability) | same | in module |
| USB | 1.1 dev+host, UF2 boot | same | same | USB-Serial-JTAG |
| PIO | 2 blocks / 8 SM | 3 / 12 | same | none |
| Embassy | mature | mature | **unsupported** | mature |
| Bare chip LCSC | C2040 ~$0.99 | not stocked ⚠ | — | module $3.90 |
| Deep sleep | ⚠ | ~19–30 µA | same | **7 µA** |

- Core selection on RP2350 is per-boot: the bootrom reads the target arch of
  the flashed image and starts the matching cores. Not a fuse.
- **The killer:** `embassy-rp` is Cortex-M-only (features `rp2040`/`rp235xa`/
  `rp235xb`, hard deps on cortex-m-rt/NVIC). RISC-V mode means bare-metal
  rp235x-hal with only partial examples working and no async runtime. So the
  RISC-V appeal is not actually reachable from our embassy-style firmware.
- WiFi on RP2xxx needs a CYW43439 companion (Pico W design: half-duplex
  SPI-over-PIO + firmware blob; bare-chip sourcing ⚠ historically spotty).
- Where RP2350 *does* shine: W5500 Ethernet — embassy's own `examples/rp` has
  a full W5500 suite (`ethernet_w5500_tcp_server.rs` etc.). Native UF2 USB
  flashing is nice too. SolderParty **RP2350 Stamp** (castellated 1"×1", 16 MB
  flash, ⚠ ~$9–12) is the WROOM-analog if we ever go there.

**Verdict:** stay all-ESP32-C6 for fleet uniformity (one HAL, one toolchain,
one firmware target, genuinely RISC-V on mainline rustc). Revisit RP2350 if
embassy-rp ever gains RISC-V support.

## Wired Ethernet for the C6 (no MAC on chip → SPI Ethernet)

| Chip | Speed | LCSC | $1 | Rust | Verdict |
|---|---|---|---|---|---|
| **W5500** (WIZnet) | 10/100 | C32843 | 2.87 (2.51@10) | **`embassy-net-wiznet` 0.3.0, active (Jul 2026 commits)** | **pick this** |
| CH390H (WCH) | 10/100 | C7498452 | 1.47 | none | cheapest, no driver |
| DM9051NP | 10/100 | C113756 | 2.46 | none | skip |
| KSZ8851SNL | 10/100 | C631671 | 2.59 (11 in stock) | beta crate, unused | skip |
| ENC28J60 | 10 only | C47351 | 3.00 | abandoned (2019, eh-0.2) | legacy, skip |
| CH9120 | UART bridge w/ own TCP stack | C2681747 | 4.50, **discontinued** | n/a | different animal |

- `embassy-net-wiznet` drives the W5500 in **MACRAW** mode through
  `embassy-net-driver-channel` → plugs straight into embassy-net/smoltcp.
  Supports W5500/W5100S/W6100/W6300. The old hardware-socket crates
  (`w5500`, newAM's `w5500-ll/hl/dhcp`) are stale or a different architecture.
- No upstream ESP32 example exists — the RP2040 examples are the reference;
  known friction point is wiring esp-hal async SPI into
  `embedded-hal-async::SpiDevice` (esp-hal discussion #1411). Expected to be
  an evening of glue, not a driver port.
- W5500 needs: SPI (can share or get its own bus), INT pin, RST pin, 25 MHz
  crystal, magnetics (see PoE below). LQFP-48 — hand-solderable, JLC-basic-ish.

### RMII alternative (rejected)

ESP32 classic (or P4) + LAN8720A (C45223, $0.41) / IP101GA (C336124, $0.73).
esp-hal EMAC support for classic ESP32 only merged **2026-05** (PR #5546,
single descriptor, "the beginning not the end"; P4 PR #5556) and ⚠ may be
main-branch-only. Plus classic = Xtensa = rustc fork, and the 50 MHz REF_CLK
sourcing is a known headache. Not worth it vs a $2.87 W5500.

## PoE (802.3af, PD side)

Power budget: 802.3af guarantees **12.95 W at the PD** — 4–10× what this
device needs. Consider classifying as Class 1 (3.84 W) so the switch doesn't
reserve a full port.

### Drop-in isolated modules (the pragmatic choice)

| Part | Out | Power | Isolation | Price | Source |
|---|---|---|---|---|---|
| **SDAPO DP1435-5V** | 5.15 V / 2.4 A | 13 W | 1.5 kV | **$5.60 (4.83@10)** | LCSC C5380097 |
| SDAPO DP1435-12V | 12 V | 13 W | 1.5 kV | $5.64 | LCSC C5380098 |
| SDAPO DP9900 (Ag9900 clone) | 5/12/24 V | 9–12 W | 1.5 kV | $5.40–20 | Aliexpress |
| WINCHEN WC-PD13C050I | 5 V / 2 A | 10 W | 1.5 kV | $8.69 | LCSC C520540 |
| Silvertel Ag9905 | 5 V / 1.8 A | 9 W | 1.5 kV | ~$15 (brand pedigree) | Digikey/Mouser |

**LILYGO T-Internet-POE ships with the DP9900LP-5V** — the cheap-clone-module
approach is validated in a real product. Olimex ESP32-POE (open hardware,
schematic on GitHub) instead does discrete TPS2375 + flyback.

### Discrete (rejected for now)

TPS2375 (PD interface only) or TPS23730/23731 (integrated flyback
controllers). Note: TI documents these as **transformer-isolated topologies
only** — the "cheap non-isolated buck PD" design basically doesn't exist as a
supported reference anywhere, and every shipping PD product surveyed is
isolated. 25–35 external parts, EMC risk, transformer sourcing. Only wins at
real production volume. Keep isolation; at $5.60/module it's free.

### Connector & front-end

- PD needs **two diode bridges** ahead of the module (Mode A/B polarity
  insensitivity) — DB107S, LCSC C190797, $0.02–0.04 each. Modules do NOT
  include them.
- MagJack: LCSC coverage of "PoE-branded" jacks is thin (Bel 0826-1X1T-GH-F =
  $13.86 and 1 in stock; HanRun HR911130A $2.51 is NOT PoE). Practical route:
  standard center-tapped magjack, take power off the center taps + spare
  pairs — copy the jack wiring straight from the LILYGO/Olimex schematics. ⚠
  pick the exact jack when drawing the schematic.

## Power tree

- **USB-C 5 V sink**: two independent 5.1 kΩ CC pulldowns (one per CC pin,
  never tied together). Bare pulldowns = 900 mA default budget (fine).
  Receptacle: Hroparts TYPE-C-31-M-12, LCSC C165948, $0.17.
- **5 V → 3.3 V**: WiFi TX bursts ~500 mA. Espressif's own C6 devkit uses an
  800 mA LDO (SGM2212-3.3); a buck like TPS563201 (LCSC C116592, $0.08, 3 A)
  is better for PoE (input could be 12 V) and battery variants. AMS1117/
  XC6206 class LDOs are too weak or too lossy — don't.
- **PoE + USB coexistence**: passive Schottky ORing (2× SS34, LCSC C8678,
  $0.035) onto the 5 V rail. ~0.4 V drop is immaterial for a mains/PoE
  device; ideal-diode ICs only if a battery variant makes every mV count. ⚠
  ideal-diode part not re-verified.
- **Battery option**: LiPo + TP4056 (LCSC C16581, $0.19; add DW01A+FS8205A
  protection pair, ⚠ C-numbers unchecked) or BQ24074 for power-path
  (run-while-charging). LiFePO4 is tempting (3.2 V nominal ≈ skip the
  regulator) but charger ICs for 3.6 V termination are hard to source — LiPo
  is the path of least resistance.
- **ESP32-C6 sleep** (datasheet v1.5 table 5-11): deep sleep **7 µA**,
  light sleep 35–180 µA, power-off 1 µA. E-ink + 7 µA deep sleep makes a
  battery room-sign variant genuinely plausible.
