# Hardware notes

Custom PCB(s) for a fleet of coworking-space devices: e-ink display + ESP32 +
optional NFC / Ethernet+PoE / battery, one board design with stuffing
options. Research snapshot 2026-08-14 (live LCSC/vendor pricing; ⚠ marks in
the notes = re-verify before spending money).

## The questions, answered short

- **Which MCU?** Stay **ESP32-C6** (module: ESP32-C6-MINI-1-N4, $3.90). Only
  chip that's RISC-V + stable Rust (esp-hal/esp-radio/esp-rtos) + WiFi 6 +
  BLE (the coffee node needs WiFi/BLE coex) + in stock. RP2350's RISC-V mode
  is a mirage today — embassy-rp is Cortex-M-only. C5/P4/S31 not ready.
  → [mcu-and-networking.md](mcu-and-networking.md)
- **Ethernet?** **W5500** over SPI ($2.87), driven by `embassy-net-wiznet`
  (actively maintained, MACRAW → embassy-net). Everything else has no Rust
  story. → same file.
- **PoE?** Drop-in isolated module **SDAPO DP1435-5V** ($5.60, LCSC) + two
  DB107S bridges; same approach LILYGO ships. Discrete flyback only at
  volume. 802.3af gives 12.95 W; we need ~2 W. → same file.
- **Display?** Buy **raw panels from Good Display (buy-lcd.com)** — HATs are
  2–6× the raw price. Recommended: **GDEY0426T82 4.26″ 800×480** — same
  SSD1677 controller as our 3.7″, so the epd3in7 driver ports; multi-sourced,
  $17–19 (the current 3.7″ glass is Waveshare-single-sourced!). The HAT-
  replacement drive circuit is ~$1: 1 MOSFET + 1 inductor + 3 Schottkys +
  caps + 24-pin 0.5 mm FPC connector (exact BOM from the SSD1677 datasheet
  in the notes). → [displays.md](displays.md)
- **NFC?** Keep the **PN532** — only chip with full protocols *and* a mature
  Rust driver (ours). Rev 1: castellated daughterboard ($13.80, factory-tuned
  antenna) reflowed like a WROOM; bare chip + AN1445 PCB antenna later if
  volume justifies NanoVNA tuning work. → [nfc-and-input.md](nfc-and-input.md)
- **USB-C?** Always stuff it: 5 V power + the C6's built-in USB-Serial-JTAG
  = flashing/debug, for one connector + two 5.1 k resistors.
- **EDA?** **KiCad 10**. Agent loop = s-expression file edits +
  `kicad-cli pcb drc --exit-code-violations` as ground truth + the
  kicad-happy Claude skills; kicad-jlcpcb-tools + Fabrication Toolkit for
  output. atopile is a fun side-experiment (compiles to KiCad), not the
  main path. → [eda-and-fabrication.md](eda-and-fabrication.md)
- **Fab?** **JLCPCB with assembly** (DDP! — 2026 EU customs reform), qty
  5–10, ~$2 fab + assembly fees; C6 module forces Standard PCBA (X-ray).
  Get a comparison quote from **Aisler** (DE, zero customs). → same file.
- **Buy parts where?** JLC assembly BOM ← LCSC automatically; panels/PoE
  modules/scanners ← Aliexpress/buy-lcd.com; genuine module spares ←
  Mouser/Farnell; never the MCU module from Aliexpress.

## Files

- [mcu-and-networking.md](mcu-and-networking.md) — ESP32 variants, RP2350,
  W5500 vs the rest, PoE modules/discrete, power tree, battery.
- [displays.md](displays.md) — panel survey w/ prices, SSD1677 findings,
  raw-panel drive circuit BOM, alternatives, mounting.
- [nfc-and-input.md](nfc-and-input.md) — NFC ICs & Rust reality, PCB antenna
  design (AN1445), GM65 barcode scanner (has a Rust driver!), buttons,
  presence sensors.
- [eda-and-fabrication.md](eda-and-fabrication.md) — KiCad 10 + agent
  tooling, fab/assembly quotes & EU customs 2026, sourcing, DFA tips.
- [combinations.md](combinations.md) — one-board-with-stuffing-options
  architecture, per-device configs, rev-1 plan, cost sketch.
- [usb-nfc-node.md](usb-nfc-node.md) — **design study of the lean variant**:
  USB-C power + embedded USB-Serial-JTAG, NFC, GDEM0397T81P 3.97″ 235 dpi
  panel (same SSD1677 — new find, beats the 4.26″), pin map, BOM ≈ $39.
  Schematic in progress: [kicad/epaper-node/](kicad/epaper-node/).

## Next steps (when design starts)

1. Order samples: GDEY0426T82 panel, W5500 module, DP1435-5V, castellated
   PN532 — validate each on the devkit before committing the layout.
2. Pick the FPC connector + magjack (copy LILYGO/Olimex jack wiring).
3. KiCad 10 project: shared schematic, all stuffing zones, design variants
   for per-device BOMs.
4. JLCPCB + Aisler quotes on the real BOM.
