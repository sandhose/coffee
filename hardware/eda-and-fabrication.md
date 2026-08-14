# EDA tooling, fabrication & sourcing notes

Research snapshot: 2026-08-14. ⚠ = get a live quote / re-verify. Chinese-fab
prices in USD.

## EDA: KiCad is the answer

- Current: **KiCad 10.0.5** (10.0.0 Mar 2026). Relevant 10.x features: design
  variants (multi-BOM from one schematic — directly useful for our stuffing-
  option variants), Design Blocks (reusable sub-layouts), graphical DRC rule
  editor.
- **`kicad-cli` is the agent loop**: headless DRC/ERC with
  `--exit-code-violations` + JSON reports, plus gerber/drill/POS/BOM export.
  `edit → kicad-cli pcb drc → fix → repeat` works in CI and for Claude.
- Python APIs are mid-transition: old SWIG `pcbnew` deprecated (removal in
  v11, still the battle-tested one); new IPC API (`kicad-python` 0.7.1) is
  the future but headless use is still shaky — even kicad-jlcpcb-tools
  reverted a DRC path to SWIG in Apr 2026. Build agent workflows on
  kicad-cli + file edits, not the IPC API, for now.
- File formats: documented s-expressions, git-diffable, genuinely editable by
  agents — but treat as a grammar (parse-mutate-serialize, preserve UUIDs),
  not something to sed. (kicad-skip exists but stale since 2024.)
- Plugins to install: **kicad-jlcpcb-tools** (LCSC part assignment + JLC
  BOM/CPL, release 2026-04), **Fabrication Toolkit** (one-click JLC
  production package), **InteractiveHtmlBom**.
- Agent integrations that are real (young, analysis-focused):
  **aklofas/kicad-happy** (963★, Claude Code skills package: design review,
  power tree, DFM — no server to run, most directly usable for us),
  mixelpixx/Konnect (KiCad 10 plugin, ~180 MCP tools, beta),
  Seeed-Studio/kicad-mcp-server (honest "editing experimental"),
  lamaalrajih/kicad-mcp (read-only analysis, 494★). None claim autonomous
  layout — that restraint is the maturity signal.

### Code-first alternatives (verdict: not primary, one worth a side-try)

- **atopile**: declarative language compiling into a real KiCad project;
  constraint solving + part picking; layout still happens in KiCad. Real
  user report (atomic14, ESP32-S3 board): got USB-C/decoupling right,
  forgot a cap, picked 330 Ω where 10 k was meant. "Enthusiastic, forgetful
  assistant." Lowest lock-in (output is KiCad) — worth an experiment.
- **tscircuit**: React-for-circuits, fun devloop, but its own benchmark suite
  is all 2-layer 3–35-component boards. Not proven at ESP32+display class.
- **SKiDL**: python schematic capture, can emit editable KiCad scH now; still
  KiCad for layout.
- **JITX**: enterprise/defense, no self-serve. **Flux.ai**: $20–200/mo, no
  KiCad export → lock-in; poor fit vs free file-owned KiCad.

**Plan: KiCad 10 + kicad-cli DRC/ERC as ground truth + kicad-happy skills,
atopile as a curiosity on a small sub-circuit.**

## Fab + assembly

### The 2026 customs plot twist

EU customs reform, **July 1 2026**: €150 exemption gone, flat **€3 duty per
HS line** on small parcels + 20 % import VAT; France adds its own **€2
small-parcel tax** (Mar 2026). Carrier disbursement fees if unpaid (min
€15–18). → **Always order DDP** from Chinese fabs, and EU fabs (Aisler,
Eurocircuits) got structurally more competitive.

### Vendors

| Vendor | Fab (≈100×80 mm) | Assembly | Customs | Verdict |
|---|---|---|---|---|
| **JLCPCB** | 2-layer qty5 ≈ **$2** promo tier; 4-layer from ~$7 ⚠ | Economic: $8 setup + $1.50 stencil + $0.0016/joint; Standard: $25/side setup. Extended part fee **$1.5–3/unique part** ⚠ | real since Jul 2026 → DDP; ship $18–28 | cheapest total, default |
| PCBWay | slightly higher | comparable; accepts **customer-furnished parts** | same | if self-sourcing the module |
| **Aisler** (DE) | ~€10–12 / 3 pcs ⚠ | yes ("Amazing Assembly") ⚠ capability for X-ray parts unconfirmed | **none** (intra-EU) | get a real quote — gap has narrowed |
| Eurocircuits (BE) | pricier | yes | none | pay-for-DFM-support option |
| Seeed Fusion | ≈JLC | yes | same as JLC | no edge |

### JLCPCB specifics for this board

- **ESP32-C6-MINI-1 is in the catalog** (C5736265 etc.) but flagged
  **"Standard PCBA only"** + mandatory X-ray (bottom-terminated). ⚠ Check
  whether that forces the whole order to Standard ($25–50 setup) or just the
  line item.
- Expect ~4–6 extended parts (module, FPC connector, USB-C, magjack, PoE
  module) → $6–18 one-time feeder fees.
- Fiducials: JLC adds their own, nothing to do.
- Panelization: at qty 5–10 submit single boards; they panelize internally.
- Double-sided assembly roughly doubles setup+stencil — keep all SMT on one
  side if possible.

### Bare chip vs module

**Use the pre-certified module (ESP32-C6-MINI-1).** Absorbs all RF layout
risk, and carries Espressif's CE-RED certification — a bare chip + custom
antenna means full radio compliance testing from scratch if these devices
ever go beyond personal use. Module premium is ~$1 over chip+parts. Not a
real decision.

## Sourcing strategy (EU, cost-optimized)

- Parts on the JLC assembly BOM: **let JLCPCB source them from LCSC** — one
  order, no separate shipping.
- Hand-solder/prototype stock: **LCSC** direct (⚠ current France
  shipping/VAT handling post-reform unverified — check at cart).
- Guaranteed-genuine module spares / anything urgent: Mouser/Digi-Key/
  Farnell France (thresholds ⚠, their pages 404'd; typically €50–65 free
  shipping).
- Connectors/mechanical not in LCSC: **TME** (PL).
- Panels, scanner modules, PoE modules, enclosure bits: **Aliexpress** — but
  **never the ESP32 module itself** (documented counterfeit risk).

## Design-for-assembly quick list

- 0402 fine for machine-placed passives; keep 0603+ on anything you might
  hand-rework (strapping resistors, fuses).
- QFN is fine for JLC assembly; it's hand-rework that suffers. (Relevant if
  we ever do bare PN532.)
- USB-C + C6's built-in USB-Serial-JTAG = flashing/debug solved. Still put
  bare test pads on GND/3V3/EN/GPIO9(BOOT) as insurance.
- Leave copper-free corners for their fiducials; mouse-bites required for
  Economic assembly if self-panelizing.
