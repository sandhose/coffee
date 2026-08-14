# Design study: USB-powered NFC + e-paper node

The leanest fleet variant, dug into concretely: **ESP32-C6, WiFi only (no
Ethernet/PoE/battery), USB-C power + flash/debug, NFC, small-ish
high-quality e-paper**. Covers the check-in/out reader, the vending node,
and an NFC-enabled coffee/foosball node. Research snapshot 2026-08-14;
⚠ = verify before BOM lock.

## Relationship to the one-board architecture

This is the shared board from [combinations.md](combinations.md) with the
Ethernet, PoE, battery and sensor zones **unstuffed** — same schematic, DNP
in the BOM variant. If the chosen panel ends up smaller than the 4.26″, it
instead becomes the first spin of the "small board" layout (same schematic
library, different outline). Either way nothing here is throwaway.

## Display: GDEM0397T81P (3.97″, 800×480, 235 dpi)

(SKU note: the Good Display page prints both "GDEY0397T81P" and
"GDEM0397T81P"; the canonical slug/SKU is **GDEM0397T81P** —
buy-lcd.com/products/gdem0397t81p.)

Verified survey of Good Display's current small/high-DPI B/W panels
(buy-lcd.com, 2026-08-14; the pixel-density figures are site-stated).
"High-quality" here = pixel density + 4-gray + fast partial:

| Model | Size | Res | dpi | Controller | 4-gray | Price | Outline (mm) |
|---|---|---|---|---|---|---|---|
| **GDEM0397T81P** | **3.97″** | **800×480** | **235** | **SSD1677** | **yes** | **$15.75** | **96.6 × 56.2** |
| GDEY0426T82 (ref) | 4.26″ | 800×480 | 219 | SSD1677 | listed B/W only ⚠ | $17.01 | 105.3 × 62.4 |
| GDEY0154D67 | 1.54″ | 200×200 | 184 | SSD1681 | yes | $4.77 | 31.8 × 37.3 |
| GDEY0266T90H | 2.66″ | 360×184 | 152 | SSD1685 | **no** (2-level) | $5.67 | 72.5 × 37.1 |
| GDEY029T71H | 2.9″ | 384×168 | 144 | SSD1685 | **no** (2-level) | $6.93 | 80.0 × 35.6 |
| GDEY0213B74 | 2.13″ | 250×122 | 131 | SSD1680Z | yes | $5.24 | 59.2 × 29.2 |
| GDEY037T03 | 3.7″ | 416×240 | 130 | UC8253 | yes | $9.80 | 93.0 × 53.0 |

**The GDEM0397T81P is the answer to "small-ish + high-quality"** and a
better pick than the 4.26″ the earlier survey recommended:

- **235 dpi** — highest in the whole small/mid range, genuinely crisp text.
- **Same SSD1677 controller** as our current 3.7″ → the epd3in7 driver and
  custom Fast/Turbo waveform work port with geometry changes only. It's the
  *only* sub-4″ SSD1677 panel found.
- True 4-gray, 0.3 s partial refresh, and **cheaper** ($15.75 vs $17.01).
- Outline 96.6 × 56.2 mm — barely bigger than the current 3.7″ glass
  (93 × 53) while going 480×280 → 800×480 pixels (2.9× the pixels, same
  footprint class).
- Spec PDF freely downloadable from the product page.

If a truly *small* board is ever wanted (2″-class badge reader), the
strict-small field caps at ~130 dpi with 4-gray (GDEY0213B74) — the
144–152 dpi 2.66″/2.9″ panels are confirmed 2-level-only. Nothing small
beats the 3.97″ on quality; that fork stays deferred.

**Spec PDF read from primary source (2026-08-14)** — outline 96.62 × 56.24
× 0.92 mm, active 86.40 × 51.84 mm, and the full 24-pin FPC pinout +
per-panel application circuit are verified, no longer ⚠. Panel-specific
drive-stage facts that supersede the generic SSD1677 numbers in
[displays.md](displays.md):

- Q1 is **Si1308EDL** (spec requirement: Vds ≥30 V, Vgs(th) ≤1.5 V,
  Rds(on) ≤400 mΩ), not the Si1304BDL of the generic datasheet.
- L1 **47 µH, Io 500 mA, NR3015 class** (3.0×3.0×1.5 mm).
- **R1 1 MΩ** GDR pulldown + **R2 2.2 Ω 1 %** RESE sense; C1–C12 are
  1 µF/4.7 µF, all ≥25 V X5R/X7R.
- FPC pinout: 1 NC · 2 GDR · 3 RESE · 4 NC · 5 VSH2 · 6/7 TSCL/TSDA (tie
  to GND, no external temp sensor) · 8 BS→GND (4-wire SPI) · 9 BUSY ·
  10 RES · 11 DC · 12 CSB · 13 SCL · 14 SDA · 15 VDDIO · 16 VCI · 17 GND ·
  18 VDDD (cap only) · 19 VPP open · 20 VSH1 · 21 VGH · 22 VSL · 23 VGL ·
  24 VCOM.
- Typical **peak current 120 mA** during refresh; 4-gray update 3 s,
  partial 0.3 s. VCOM reg 0x50 typ, LUT 105 bytes (firmware porting facts).

Still ⚠: the 4.26″ T82's 4-gray listing discrepancy in
[displays.md](displays.md), if that panel stays in any signage variant.

## MCU + USB: yes, the UART/JTAG is embedded

**ESP32-C6-MINI-1-N4** ($3.90, LCSC C5736265, JLC-assemblable). The answer
to "with embedded UART/JTAG?" is yes, in silicon:

- The C6 has a **USB-Serial-JTAG peripheral built into the chip** on
  GPIO12 (D−) / GPIO13 (D+). The USB-C receptacle wires *directly* to those
  two pins — **no CP2102/CH340, no external debug probe**.
- Over that one port you get: `espflash` flashing (it can reset the chip
  into download mode via USB control requests — no RTS/DTR circuit),
  serial logs (`espflash monitor`, CDC-ACM), and **real JTAG debugging**
  (probe-rs/OpenOCD see it as a debug probe).
- Still fit **BOOT (GPIO9) + RESET (EN) tactile buttons**: if firmware
  bricks the USB pins or panics early, hold BOOT while plugging in → ROM
  download mode, always recoverable.
- Caveat (irrelevant here, noted for other variants): USB-Serial-JTAG dies
  in deep sleep — a battery variant that sleeps loses its console.

USB-C receptacle: 16-pin USB 2.0 type (TYPE-C-31-M-12 class, ~$0.20 ⚠ exact
LCSC part TBD), **2× 5.1 kΩ CC pulldowns** (UFP), **USBLC6-2SC6** ESD
protection on D+/D−, and a polyfuse (500 mA hold) on VBUS.

## Power

USB-C 5 V → **TPS563201 buck** → 3.3 V ($0.08 + inductor/caps ≈ $0.40
total). An LDO would technically survive (~0.9 W dissipation at peak) but
the buck is the shared-core design and costs nothing — keep it.

Peak-load budget on 3.3 V:

| Load | Peak | Notes |
|---|---|---|
| C6 WiFi TX burst | ~330 mA | datasheet class ⚠ |
| PN532, RF field on | ~100–150 mA | |
| E-paper refresh | ~120 mA | spec typ peak (verified from PDF) |
| **Sum (pathological)** | **~600 mA** | ≈ 450 mA from 5 V at buck efficiency |

A USB-C wall charger (≥1.5 A advertised) doesn't care. A **legacy USB-A
port via an A-to-C cable guarantees only 500 mA** — the pathological
coincidence could nudge past it. Cheap firmware mitigation: don't start a
full display refresh while the NFC field is up. Plus ≥22 µF bulk on VBUS
and 5 V rails. Not worth hardware complexity.

## NFC

Per [nfc-and-input.md](nfc-and-input.md): **Questwise castellated PN532
daughterboard** ($13.80, 27×20 mm, SPI-only castellations, factory-tuned
antenna) reflowed onto the board like a WROOM. Our async LSB-first driver
runs unchanged.

- Placement: antenna end at a **board edge, outside the panel outline** —
  don't bury the coil behind the e-paper glass (ITO layers + drive
  electronics = detuning ⚠ untested) and keep the PCB copper keep-out under
  it on all layers.
- Its ~20 mm read range is fine for deliberate badge taps; if a config
  needs more, that's the bare-PN532 + AN1445 antenna project (rev 2+).
- The IRQ pin matters: our driver uses PN532 IRQ (GPIO23) instead of
  polling — confirm the castellated module breaks IRQ out ⚠ (7 pins listed:
  likely VCC/GND/SCK/MOSI/MISO/CS/IRQ, verify on the Tindie page).

## Pin map (devkit-compatible)

Keep the as-built WIRING.md assignments so today's firmware runs on the
custom board unmodified:

| Function | GPIO | Note |
|---|---|---|
| SPI2 SCK / MOSI / MISO | 6 / 7 / 2 | shared bus: panel 10 MHz, PN532 1 MHz |
| E-paper CS / DC / RST / BUSY | 18 / 19 / 20 / 21 | |
| PN532 CS / IRQ | 22 / 23 | |
| USB D− / D+ | 12 / 13 | fixed by silicon |
| BOOT button | 9 | strapping — button pulls low, has internal pull-up |
| User buttons ×3 | 0, 1, 3 | non-strapping, wake-capable LP pins |
| Buzzer (active, via NMOS) | 14 | GPIO10/11 are NOT bonded out on the MINI-1 module (verified) |
| Status LED | 15 | strapping pin — LED wired active-high so it floats at boot |
| UART0 TX / RX | 16 / 17 | **broken out to a 4-pin header** (3V3/GND/TX/RX): GM65 scanner or LD2410 later, spare console today |
| Test pads | EN, 9, 3V3, GND | flat pads, back side |

Avoid parking anything on GPIO4/5/8 (strapping) unless pins run out —
they're the reserve. (GPIO15, also strapping, got the LED because the
MINI-1 exposes only IO0–9/12–15/18–23 and pins ran out.)

## BOM sketch (this variant, qty-1 prices)

| Block | Cost |
|---|---|
| ESP32-C6-MINI-1-N4 | $3.90 |
| Panel GDEY0397T81P | $15.75 |
| E-paper drive stage (Si1304 + 47 µH + 3× MBR0530 + caps + FPC conn) | ~$1.30 |
| PN532 castellated module | $13.80 |
| USB-C + ESD + polyfuse + CC resistors | ~$0.60 |
| Buck (TPS563201 + L + caps) | ~$0.40 |
| Buttons ×4 (Omron B3F) + buzzer + LED | ~$1.50 |
| Passives, test pads, misc | ~$1.50 |
| **Parts total** | **≈ $39** |

Plus PCB + assembly amortized ≈ $15–25/board at qty 5 (JLCPCB DDP, Standard
PCBA because of the module). NFC is the swing item: the no-NFC build of the
same board is ≈ $26.

## Mechanical

- Board outline = panel outline; panel glass face-out, PCB behind, FPC
  folds over the top edge (gentle radius, never creased near the ACF bond).
- 3D-printed bezel clamps the glass edges (Strasbourg shop TBD); buttons
  and USB-C exit on the bottom edge; NFC tap zone marked on the bezel where
  the daughterboard antenna sits.
- 4-layer stackup (sig/gnd/pwr/sig) per the rev-1 plan — the booster, USB
  and FPC routing all get easier, +$5.

## Schematic status (2026-08-15)

**Captured and ERC/DRC-clean**: [kicad/epaper-node/](kicad/epaper-node/) —
all four blocks (USB-C+power, MCU core, EPD drive, NFC+input) drawn,
gated by `kicad/check.sh`, with the `isolated_pin_label` ERC rule ACTIVE
(catches mistyped net names). The sheet is **generated** by
`kicad/tools/gen_epaper_node.py` — edit that script and regenerate, never
the .kicad_sch directly. Design decisions baked in:

- Charge-pump polarity (D1 anode on PREVGL) verified against the panel
  spec PDF at 300 dpi — **ERC cannot check diode polarity**; a comment in
  the generator warns future editors.
- No cap on the boost SW node (it must swing); the panel's C1–C12 list
  skips C1/C8 in its own diagram.
- GDR/RESE resistors 0805 per panel spec (RESE senses full switch
  current — don't shrink to 0402).
- Buzzer on +5 V via 2N7002 + 1N4148W flyback; LED green 0603 on GPIO15
  (active-high, strapping-safe); UART0 header = peripherals only
  (GM65 / LD2410) — flashing/console/JTAG all live on USB-C.

## BOM: verified LCSC parts (live pages, 2026-08-15)

| Part | LCSC | MPN | Stock | ~@10 |
|---|---|---|---|---|
| ESP32-C6-MINI-1-N4 | C5736265 | Espressif | 3 070 | $3.48 |
| USB-C 16P receptacle | C165948 | HRO TYPE-C-31-M-12 | 416 k | $0.17 |
| Polyfuse 0805 500 mA | C66452 | TECHFUSE SMD0805-050 | 22 k | $0.03 |
| Buck TPS563201 | C116592 | TI TPS563201DDCR | 96 k | $0.08 |
| Buck L 2.2 µH 4×4 | C280530 | Chilisin LVS404018-2R2T-N (Isat 2.8 A) | 700 | $0.06 |
| USB ESD USBLC6-2SC6 | C7519 | ST genuine | 24 k | $0.18 |
| FPC 24P 0.5 mm | C202112 | Hirose FH12-24S-0.5SH(55) — **bottom contact**, flip-lock | 16 k | $0.55 |
| Boost NMOS Si1308EDL | C469327 | Vishay SI1308EDL-T1-GE3 | 20 k | $0.27 |
| Schottky MBR0530 | C77336 | JSCJ (onsemi C232832 OOS) | 48 k | $0.04 |
| 2N7002 | C8545 | JSCJ | 1.3 M | $0.02 |
| 1N4148W | C81598 | "ST(Semtech)" house brand | 115 k | $0.01 |

⚠ Unresolved (LCSC search was JS-walled, search engines rate-limited):
- **6×6 THT tactile switch** (Omron B3F-1000 class) — no C-code verified.
  THT anyway = hand-solder, can buy anywhere; pick at layout.
- **12 mm 5 V active buzzer THT** — same.
- **47 µH boost inductor**: Taiyo NR3015T470M (C87171) is the panel
  spec's own reference but its LCSC page says **300 mA rated** (spec note
  reads "Io=500mA(max)") *and* it's OOS. Candidate: Sunlord
  SWPA3015S470MT class — verify rating + stock; also check what the
  DESPI-C02 adapter BOM ships, since the real inductor current is set by
  the panel's modest 120 mA peak.
- JLC Basic/Extended status: not visible to non-JS fetches for any part —
  check in the JLC BOM tool when quoting.

## Open items before layout (next session)

1. Order a **GDEM0397T81P** sample; validate against the epd3in7 driver on
   the devkit. (Spec PDF already read: pinout/outline/booster verified.)
2. Confirm castellated PN532 pinout includes IRQ (Tindie page / ask
   Questwise); then draw its castellated land pattern (J3 currently has a
   placeholder pin-header footprint).
3. Resolve the 47 µH inductor + tactile switch + buzzer C-codes (above).
4. Verify NFC-next-to-panel detuning empirically on the devkit (tape the
   red module behind/beside the current panel, measure read range).
5. Set LCSC part numbers as symbol properties in the generator so
   kicad-jlcpcb-tools picks them up.
