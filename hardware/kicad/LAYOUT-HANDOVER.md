# Layout handover — epaper-node first-draft PCB

Brief for the agent doing the first board draft. The schematic
(epaper-node.kicad_sch) is finished, ERC-clean, netlist-verified; this doc
is the layout contract. "Winged" decisions below were made deliberately to
unblock a first draft — flag anything that fights you, don't silently
redesign. Read tools/README.md first for the file-format machinery.

## Reality check: what is placeholder

- **J3 (PN532 castellated)**: footprint is a 1×7 pin header STAND-IN. Real
  castellated land pattern comes later from the Tindie drawing. Place the
  header footprint centered in the reserved NFC zone (below) — it marks the
  zone; do not route tight against it.
- **Panel**: GDEM0397T81P is NOT a footprint — it's the glass mounted in
  front of the board. Its only electrical presence is J2 (the FH12 FPC
  connector). Outline/tail facts from the spec PDF (scratchpad
  gdem0397-extraction.md has the digest; outline 96.62 × 56.24 mm, active
  area 86.40 × 51.84, 24-pin 0.5 mm tail exiting the panel BOTTOM edge,
  folding around to the board's back).

## Board outline & mechanical (winged, revisable)

- Outline: **96.62 wide × 68.58 tall**, origin top-left at (0,0), corners
  rounded r=2 mm. Top region y=0..56.24 sits behind the glass ("panel
  zone"); y=56.24..68.58 is the **front-facing button strip** (the only
  part of the front face the user sees beside the glass).
- **Front face**: panel (mechanical only) + 3× THT buttons (SW3/4/5) evenly
  spaced in the button strip + LED1 (front, in the strip, right of the
  buttons). EVERYTHING ELSE on the **back** — single-sided SMT assembly on
  the back, THT hand-soldered.
- 4× **M2 mounting holes** (2.2 mm drill, MountingHole footprint, board-only
  items) at (4, 4), (92.62, 4), (4, 64.58), (92.62, 64.58) — adjust a hole
  if it truly can't clear, note it.
- **USB-C (J1)** on the BOTTOM edge, centered horizontally, connector on the
  back face, tongue flush with the board edge.
- **J4 UART header** back face, anywhere sane near an edge. **BZ1 buzzer**
  back face. **Test pads**: back face, flat pads (they already exist as
  TestPoint footprints).

## Zone plan (back face, looking at the back: mirrored left/right vs front)

Give each zone a commented rule-area / keep-out where stated:

1. **WiFi zone — LEFT edge strip** (x=0..8 over the panel-zone height):
   U1 (ESP32-C6-MINI-1) placed with its PCB-antenna end AT the left board
   edge. The module datasheet wants no copper under the antenna portion:
   **keep-out all layers under the antenna end** extending to the edge.
2. **NFC zone — RIGHT edge** (x=76..96.62, y=8..40): J3 stand-in centered;
   **keep-out all layers** across the whole zone (the module's coil sits
   over it). Nothing routes through this rectangle, any layer.
3. **EPD zone — bottom-center of the panel region**: J2 (FH12-24S,
   bottom-contact) near y≈52 so the folded tail reaches it naturally;
   the SSD1677 boost stage (L2/Q1/D1-D3/CFLY/R7/R8 + reservoir caps)
   clustered right next to J2. Keep L2 ≥ 15 mm from both the WiFi and NFC
   zones. High-voltage nets (PREVGH/PREVGL/VGH/VGL/VSH*/VSL, ±16 V class):
   0.25 mm min clearance to other nets is fine, just don't interleave them
   through the SPI bus.
4. **Power zone — bottom strip near USB-C**: F1, USBLC6 (as close to J1
   pins as possible, stubs off the D+/D− lines short), buck U2+L1+C2-C6
   (tight loop: VIN cap – IC – SW – L1 – output caps, minimal SW node
   copper), then 3V3 fans out.
5. **MCU decoupling**: C7/C8 within 2 mm of U1's 3V3 pin. PN532 caps
   C23/C24 adjacent to the NFC zone edge (they serve J3), R9 nearby.
   Button debounce caps near their buttons (front THT pads, caps on back
   near the through-holes is fine).

## Stackup & rules

- **4-layer JLC7628**: L1=signal (back... KiCad: F.Cu = back-face copper
  here? NO — keep KiCad convention: F.Cu faces the FRONT (panel side).
  Since SMT lives on the back, footprints go on **B.Cu** (flip them);
  THT buttons/LED on front. Say so in the setup notes if confusing.)
  Layers: F.Cu=signal (mostly unused, panel side), In1.Cu=**GND plane
  solid**, In2.Cu=**3V3 pour** + 5V island near the power zone,
  B.Cu=signal+components.
- Rules: min track 0.15 mm / clearance 0.15 mm; default signal 0.2 mm;
  power nets (5V/3V3/VBUS) 0.4 mm; boost/USB as below. Vias 0.3 mm drill /
  0.6 mm annular. These are inside JLC 4-layer capabilities.
- **USB D+/D− (USB_DP/USB_DN)**: route as a coupled pair, same length
  ±1 mm, over solid GND, no via if avoidable, from J1 through USBLC6 to
  the module pins. At 15 mm total length this is about discipline, not
  impedance math.
- **SPI bus** (SCK/MOSI/MISO + CS lines): keep together, over GND, out of
  the NFC zone.
- GND: solid In1 plane, stitch via near every GND pad, no plane splits
  under USB or SPI.

## Workflow (mirror the schematic tooling story)

1. The netlist source of truth: `kicad-cli sch export netlist --format
   kicadxml`. There is NO headless update-from-schematic — you must
   place footprints into epaper-node.kicad_pcb yourself. Build the
   machinery in tools/ (reuse ksym.py's s-expr reader/writer; footprints
   are .kicad_mod s-expr under /Applications/KiCad/KiCad.app/Contents/
   SharedSupport/footprints/). Each (footprint ...) instance needs pads
   mapped to net numbers/names from the netlist export. Study one GUI-made
   board file if needed... there are none in this repo; a demo board ships
   in KiCad's SharedSupport/demos — read one for grammar, sparingly.
2. Make the generator deterministic (stable uuids, like uid() in
   gen_epaper_node.py) and finish by running `kicad-cli pcb upgrade` on
   the output (same canonicalisation story as the schematic — see
   tools/README.md).
3. Gate: `check.sh` (ERC+DRC) must exit 0. DRC must run with the real
   board setup (rules above), not defaults.
4. Visual loop: `kicad-cli pcb render` (3D PNG, both sides) and
   `kicad-cli pcb export pdf` per layer — render after placement BEFORE
   routing, and again after. Save renders to the session scratchpad, not
   the repo.
5. Route: power first (buck loop, boost loop tight), then USB pair, SPI,
   then the rest. 100% ratsnest cleared + DRC clean is the goal; if a few
   nets genuinely won't route, leave them unrouted and REPORT which — do
   not creatively re-pin anything. Schematic is read-only this pass.
6. Commit per milestone (jj, from repo ROOT, `jj commit hardware -m ...`,
   whimsical first line, Co-Authored-By: Claude Fable 5
   <noreply@anthropic.com> trailer; verify non-empty — see
   tools/README.md history for the cwd-relative fileset trap).

## Acceptance for this draft

- Generated .kicad_pcb, KiCad-10-canonical, opens clean.
- All 24 schematic footprints + 4 mounting holes placed per the zone plan,
  correct sides, no courtyard overlaps.
- Keep-outs drawn for WiFi antenna + NFC zone.
- Planes poured, routing complete or exceptions reported.
- DRC exit 0; renders of front + back produced.
- This is a DRAFT for human review — expect placement critique; keep the
  generator parameterised enough that moving a zone is a constant change,
  not surgery.
