# NFC, barcode & input notes

Research snapshot: 2026-08-14. ⚠ = not fully verified, re-check before BOM
lock. Prices USD.

## NFC reader ICs

| IC | Interface | Protocols | LCSC / price | Rust driver | Notes |
|---|---|---|---|---|---|
| **PN532** | SPI/I2C/UART | 14443A+B, FeliCa, MIFARE, **card emulation** | bare QFN40 ⚠ not found on LCSC (Digikey/Mouser likely) | **ours, in-tree, async** | keep |
| MFRC522 (genuine NXP) | SPI/I2C/UART | 14443A only, no emulation | C11322, $3.31 (2.09@1k) | `mfrc522` 0.8 blocking; `esp-hal-mfrc522` rough | cheapest family |
| — JSMSEMI clone | " | " (B claim on LCSC copy ⚠) | C2760772, $1.34 | " | |
| — FM17522 (Fudan) | " | 14443A | C90689, OOS | " | |
| PN5180 | SPI | 14443A/B, 15693, FeliCa; reader-only ⚠ | C1526287, $4.47 (2.88@100) | **none** | skip |
| PN7150/7160 | I2C (NCI) | full NFC forum incl. phone HCE ⚠ | not priced | **none** (C/Arduino only) | the "tap phone like a payment terminal" class; revisit only if HCE becomes a hard req |
| ST25R3916 | SPI | full incl. emulation ⚠ | C2908147, $1.59 but stock in the teens | placeholder stub only | supply too thin |
| ST25R3911B | SPI | reader | C273249, $1.25, 886 stock | none | |

**Verdict: keep the PN532.** It's the only chip with both full protocol
coverage (incl. card emulation) and a mature Rust driver — which we wrote,
LSB-first quirk and all, and which transfers unchanged from module to bare
chip (same registers, same host protocol).

### Three integration levels for PN532

1. **Red module on pin header** (status quo) — zero risk, ugly, big.
2. **Castellated daughterboard, reflowed like a WROOM**: Questwise Ventures
   "Ultra-Compact PN532 Castellated Module", Tindie, **$13.80**, 27×20 mm,
   7 castellated pins (SPI only), factory-tuned antenna, ~20 mm read range
   (short — tiny coil). Genuine middle ground: no RF work, real SMT part.
   ⚠ no LCSC/Aliexpress castellated equivalent found — worth one targeted
   search before paying Tindie prices ×10 boards.
3. **Bare QFN40 + antenna on our PCB** — see below.

## DIY 13.56 MHz PCB antenna (NXP AN1445, read in full)

- Chain: `TX1/TX2 → EMC filter (L0≈560 nH, C0≈220 pF, tuned 14.1–14.5 MHz) →
  matching (C1≈18–24 pF, C2≈54–103 pF) → damping RQ → loop`. Recommended
  topology: 8 C + 2 L + 2 R beyond the loop.
- Loop: 1–6 turns, target La 0.3–3 µH, self-resonance >35 MHz. Circular
  approx: `La[nH] = 24.6·N²·D[cm] / (1+2.75·s/D)`.
- Target Q ≈ 35 (ISO14443 timing caps it at ~40): trim with series
  `RQ = 0.5·(ω·La/35 − Ra)`.
- Passives must be **NP0/C0G, ≤±2%, ~50 V** — not the generic 0402 bin.
- Layout: symmetric or you fail EMC; center tap floats; tune **in the final
  enclosure position** (nearby metal detunes).
- JLCPCB 2-layer (0.10 mm trace/space) is far beyond what a 13.56 MHz loop
  needs (0.3–1 mm traces). Not a constraint. 1 oz copper fine.
- Tuning workflow: NanoVNA S11 sweep, nudge C1/C2 in 1–2 pF steps.
- Why bother tuning: documented Radboud case — fixing the matching network on
  an Elechouse-style board took card range **38 → 77 mm**. Untuned antennas
  don't fail, they *silently halve range*.
- BOM adder ≈ $0.50–1. Real cost = engineering time + a NanoVNA.

**Recommendation:** daughterboard (level 2) for board rev 1; go bare-chip
only if unit count grows enough to justify owning the antenna design.

## Barcode scanner (vending machine idea)

**GM65 is the standout — it has an existing Rust driver**:
`Amperstrand/gm65-scanner` on GitHub (not on crates.io → git dependency),
sync + **async (embedded-io-async/embassy)** implementations, HIL-tested
2026-04. UART 115200, framed command protocol (trigger/status/data), needs
500 ms settle before init; quirk: BarType register writes silently rejected
on fw 0x87 (QR autodetect works anyway).

Family survey ⚠ (training data, verify on Aliexpress before designing): GM65/
GM66 ≈ $8–15 1D+2D imager modules, TTL UART 3.3 V (+USB-HID variants),
continuous/auto-sense/command trigger modes; GM77/GM805 same family; Datalogic
DE2120 the quality step-up (no Rust prior art); Honeywell/Youjie engines
industrial-priced. Integration is just 3V3/GND/TX/RX.

## Buttons & feedback

- **ESP32-C6 has NO capacitive-touch peripheral** (verified on Espressif's
  product page — only classic/S2/S3 have it). Touch would need a TTP223
  (single) / AT42QT1070 (7-ch) external IC. Plain tactile switches are the
  pragmatic default.
- Tactile ⚠ (families right, exact SKUs unchecked): Omron B3F (6×6, the
  durable one — use for many-presses-per-day buttons), Alps SKHH, C&K PTS810
  (cheapest). Illuminated tactile variants exist in the same footprints +2
  LED pins.
- Rotary encoder: Alps EC11 (detent counts 15/20/24/30, push-switch variants)
  for scroll+select UIs. ⚠ SKU/price unchecked.
- Buzzer: **active** (fixed tone, GPIO on/off) for a simple tap-ack beep;
  passive (PWM) only if distinct success/error melodies wanted. Sub-$1 either
  way.

## Presence & environment (room-sign variants)

- **mmWave, verified via esphome docs**: HiLink **LD2410** (UART 256000 8N1,
  presence + moving/still distance + 9 gates, ~$7) and **LD2450** (same UART,
  tracks 3 targets with X/Y/speed, configurable zones — distinguishes
  "sitting at the table" from "walked past"). Protocols fully documented →
  a Rust UART parser is straightforward.
- PIR: AM312 ⚠ (3.3 V logic out, ~3 m range, µA-class — battery friendly).
- Light (gate e-ink refreshes at night): plain LDR + ADC divider is enough;
  BH1750 (I2C, real lux) only if calibrated readings become useful.
- Temp/RH: SHT40 (verified: I2C 0x44–46, ±1.8 %RH/±0.2 °C, 0.4 µA avg;
  reel-packaged — fine via JLC assembly) or AHT20 breakouts for hand-built
  protos; SHT30 the cheaper older gen ⚠.
