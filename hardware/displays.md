# E-paper display notes

Research snapshot: 2026-08-14. ⚠ = unverified. Prices USD, qty 1.

## Ecosystem

- **Good Display** (Dalian) is the panel maker behind most hobbyist e-paper;
  the Waveshare-panels-are-Good-Display-OEM claim is industry consensus but ⚠
  not confirmed by a primary source. Their catalogs share exact
  controller/resolution combos.
- Buy **raw panels** direct via **buy-lcd.com** (Good Display's purchasing
  site — confirmed working for single-unit orders) instead of Waveshare HATs.
  Raw panel ≈ 15–60 % of the HAT price: e.g. 2.9″ $6.84 vs $21.99 HAT,
  4.26″ $17–19 vs $31.99, 7.5″ $35–39 vs ~$53–57. That delta is what pays
  for our custom PCB.

## Panel survey (indoor signage candidates)

| Size | Good Display model | Res | Controller | Partial | 4-gray | Raw $ | WS HAT $ |
|---|---|---|---|---|---|---|---|
| 1.54″ | GDEY0154D67 | 200×200 | SSD1681 | yes | yes | 4.77 | 9.99 |
| 2.13″ | GDEY0213B74 | 250×122 | SSD1680Z | yes | yes | ~5 ⚠ | 14.99 |
| 2.66″ | GDEY0266T90 | 296×152 | SSD1680 | yes | yes | 5.58 | 13.99 |
| 2.9″ | GDEY029T94 | 296×128 | SSD1680 | yes | yes | 6.84 | 21.99 |
| **3.7″ (current)** | **none — ED037TC1, Waveshare-exclusive glass** | 480×280 | **SSD1677** | yes | via 2-bitplane waveform | — | 28.99 |
| 4.2″ | GDEY042T81 | 400×300 | SSD1683 | yes | **yes, best-documented (2 s 4-gray)** | ⚠ | 28.99 (WS V2 uses UC8176! revision drift) |
| **4.26″** | **GDEY0426T82** | **800×480** | **SSD1677** | yes | yes | **17.01–18.90** | 31.99 |
| 5.79″ | GDEY0579T93 | 792×272 strip | SSD1683 ⚠ (possibly dual-ctrl) | yes | yes | ⚠ | 27.99 |
| 5.83″ | GDEQ0583T31 | 648×480 | UC8179 | yes | **no (2-level only)** | ⚠ | 39.99 |
| 7.5″ | GDEM075T42 | 800×480 | UC8179 | yes | yes | 34.92–38.80 | ~53–57 |
| 9.7″/10.3″ | — | 1200×825+ | IT8951 T-con | A2/DU | 16-gray | — | 163/203 |

Avoid for grayscale: 3.52″ and 5.83″ (2-level only). 3-color (red/yellow)
variants exist everywhere but refresh in 12–16 s with no/limited partial —
wrong fit for live stats.

### Findings about our current 3.7″ panel

- Controller **confirmed SSD1677** (datasheet fetched; extracted text in
  session scratchpad). 960×680 max, dual RAM banks, Mode 1/Mode 2 with OTP or
  host-loaded LUTs — the ping-pong mechanism our Fast/Turbo waveforms use.
- The 480×280 glass (**ED037TC1**) has **no Good Display equivalent** —
  single-sourced through Waveshare. Real supply risk for a fleet design.
  (Don't confuse with GDEW0371W7, a different EOL 416×240 UC8171 panel.)
- GxEPD2's README admits its ED037TC1 waveforms are "taken unmodified from
  Waveshare demo code; refresh behavior … not perfect, could not be
  resolved" — our in-house driver is ahead of the public art here.

### Update 2026-08-14: GDEM0397T81P beats it for the compact node

A follow-up survey (see [usb-nfc-node.md](usb-nfc-node.md)) found
**GDEM0397T81P — 3.97″, 800×480, 235 dpi, same SSD1677, 4-gray, $15.75,
96.62 × 56.24 mm outline** (page dual-prints "GDEY0397T81P"; GDEM is the
canonical SKU/slug): higher dpi, smaller, cheaper than the GDEY0426T82,
only sub-4″ SSD1677 panel in the catalog. It's the new default for the
compact/NFC node; the 4.26″ remains the pick where physical size matters
more (signage). Its spec PDF has been read from primary source — full
pinout + application circuit in [usb-nfc-node.md](usb-nfc-node.md).
**Panel-spec deltas vs the generic Table 13-1 below: Q1 = Si1308EDL (not
Si1304BDL), L1 = 47 µH NR3015-class 500 mA, plus a 1 MΩ GDR pulldown the
generic table omits.** ⚠ the survey also saw the T82 listed as B/W-only
(no 4-gray) on buy-lcd.com — re-check its spec PDF.

### Previously recommended: GDEY0426T82 (4.26″, 800×480)

- **Same SSD1677 controller** → the epd3in7 driver ports with mostly
  geometry changes; our custom waveform knowledge carries over.
- 2.9× the pixels of the 3.7″, multi-sourced with real single-unit pricing
  ($17–19), same 24-pin 0.5 mm FPC, fast-refresh waveforms in OTP.
- The small SSD1680/81 family (1.54″–2.9″) makes a coherent second driver
  target for little nodes (foosball score, check-in badge readers).

## Driving a raw panel: the HAT-replacement circuit

**Straight from the SSD1677 datasheet application circuit (Table 13-1,
fetched and read this session)** — the controller embeds booster + regulators
+ oscillator; the PCB provides only:

| Part | Value | Note |
|---|---|---|
| Q1 | **Si1304BDL** N-MOSFET | gate driven by the controller's GDR pin |
| L1 | **47 µH** (CDRH2D18 class) | booster inductor |
| D1–D3 | **MBR0530** Schottky ×3 | |
| R1 | 2.2 Ω 0805 1 % | RESE current-sense for the boost loop |
| C0–C1 | 1 µF 0603 6 V | |
| C2–C7 | 4.7 µF 0805 **25 V** X5R/X7R | rail reservoirs (VGH 15–20 V, VGL = −VGH, VSH/VSL ±9–17 V) |
| C8 | 1 µF 0805 25 V | |
| U1 | **24-pin 0.5 mm ZIF/FPC connector** | confirmed in the datasheet itself |

("Component value subject to change / depends on panel loading" — check the
specific panel's spec PDF, but this is the canonical topology.) BOM cost of
the whole driver stage ≈ $1. **BS1 to GND = 4-wire SPI** (the mode we already
use); interface is native 3.3 V, no level shifting.

SSD1680/81/83 small panels use the same topology; UC8179 (7.5″) similar ⚠
check its own datasheet if we go big.

Layout cautions: keep the 47 µH boost node away from the module antenna
keep-out; stabilizing caps (VGHR/VGLR/VSH1R/VSH2R/VSLR) tight to the
controller-side FPC pins. Waveshare's DESPI-C02 universal adapter is the
known-good reference to cross-check ⚠ (schematic not fetched this session).

FPC connector part number for JLC assembly still to pick (Hirose FH12-24S
class or LCSC equivalent) ⚠.

## Alternatives considered

- **Sharp Memory LCD** (LS027B7DH01, 2.7″ 400×240): still actively sold
  (Adafruit breakout $44.95; bare-panel price ⚠). Fast refresh, trivial
  drive — but needs a continuous COM-inversion clock (not zero-power static),
  costs more than a bigger e-paper panel, worse contrast. Wrong fit for
  signage that sits static for hours.
- **Transflective/FSTN LCDs**: cheaper and easy to drive, but no
  zero-power static image and poor signage contrast ⚠ pricing unverified.
  Not a fit.

## Mechanical

- Raw panels = bare glass with ACF-bonded FPC tail; no adhesive backing by
  default ⚠.
- Mounting: prefer a **3D-printed bezel clamping the glass edges** over
  double-sided tape (protects the fragile FPC bond edge, allows rework).
  Enclosure printing: shop in Strasbourg TBD.
- **FPC bend radius: no figure verified — read the panel spec PDF before
  routing the tail; never crease near the ACF bond.**
- Front-lit panels exist as special-order (confirmed: GDEY037T03-FL21 3.7″
  frontlight SKU; availability for 4.26″ ⚠). Not needed indoors.

## Open items

1. Pick the exact 24-pin 0.5 mm FPC connector (LCSC part, JLC-assemblable).
2. Order a GDEY0426T82 sample + its spec PDF; confirm waveform/OTP details
   and per-panel component values.
3. Decide the small-node panel (2.9″ GDEY029T94 likely) and port plan for
   the SSD1680 family.
4. If the 3.7″ stays in any design: stockpile ED037TC1 panels (single-source
   risk).
