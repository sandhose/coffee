# Drawing KiCad schematics by hand (no GUI)

`epaper-node.kicad_sch` is written by `gen_epaper_node.py`, not drawn in
Eeschema. These notes are for the next agent who has to add a block, and for
anyone who wants to steal the machinery for a different board.

* `ksym.py` — a small s-expression reader/writer plus the two things that are
  genuinely hard to get right: pulling a symbol out of the system libraries,
  and working out where a placed symbol's pins actually land.
* `gen_epaper_node.py` — this board's sheet. Run it, then run `../check.sh`.

```sh
./gen_epaper_node.py        # draw every block
./gen_epaper_node.py 1      # block 1 only
../check.sh                 # ERC + DRC gate; must exit 0
```

The script rewrites the whole sheet each run, so **it is the source of truth**.
The moment someone starts editing the sheet in Eeschema instead, retire the
script to reference material — do not run it again over hand edits.

`uid()` hashes a caller-supplied key, so uuids are stable across runs: a
regeneration produces a clean diff instead of churning every uuid. It asserts
on a duplicate key, which is also how you find an accidentally duplicated
wire.

## The file format

The generator *emits* KiCad 8 grammar (`(version 20231120)`) and then
**canonicalises the file to KiCad 10's on-disk format** by running
`kicad-cli sch upgrade` on its own output (plus appending the
`(embedded_fonts no)` token the GUI writes but `upgrade` doesn't). The
committed file is therefore v10 (`version 20260306`), byte-identical to
what the GUI would save — verified: a `--force` re-upgrade is a no-op, so
opening + saving in Eeschema produces no diff. Keep the *emitted* grammar
v8-flavoured (that's what `ksym`/`embed` produce); the upgrade step owns
the translation. `KICAD_CLI` env var overrides the kicad-cli path.

**Why the canonicalisation matters beyond diff noise:** KiCad's save path
runs cleanups, e.g. merging collinear wires that overlap or share an
endpoint. A GUI save once merged two overlapping wires that each ended on
a pin of the buck's bootstrap cap into ONE wire passing over both pins
mid-span — disconnecting the cap and shorting VBST to SW, with ERC none
the wiser. The generator now has a **geometry lint** (`_lint_geometry`)
that fails the build on (a) collinear wires overlapping over a nonzero
length and (b) any wire crossing a symbol pin mid-span without a junction
exactly on the pin. Don't weaken it; it guards against the one failure
mode that survives both ERC and a netlist check until someone saves.

Two things will silently make `kicad-cli` refuse the file with only
`Failed to load schematic` and no line number:

* a **literal newline inside a quoted string**. Multi-line text must be
  written `"line one\nline two"`. `ksym._tok` escapes this for you.
* a **misplaced token**, e.g. `(size 2.54 2.54 (bold yes))` instead of
  `(font (size 2.54 2.54) (bold yes))`.

When you do hit "Failed to load", bisect: reserialise the sheet keeping only
the header plus the first N top-level nodes and binary-search N. That finds
the offending node in ~8 runs.

## Extracting a symbol into `lib_symbols`

Every symbol used on a sheet must be embedded in the sheet's own
`(lib_symbols ...)`, keyed `"LibName:SymbolName"` — the plain `SymbolName`
from the library file will not do.

```python
entry = embed("Regulator_Switching", "TPS563201")   # gen_epaper_node.py
```

`embed()` does three jobs:

1. **Follows `(extends ...)`.** Many library symbols are derived — e.g.
   `TPS563201` extends `TPS562200`, `USBLC6-2SC6` extends `USBLC6-2P6` — and
   carry no pins of their own. `embed()` flattens the parent's pins and
   graphics into the child and keeps the child's own properties, so the
   embedded entry is self-contained and there is no `extends` left to resolve.
2. **Renames the sub-unit symbols** (`TPS562200_1_1` → `TPS563201_1_1`).
3. **Strips KiCad 9/10-only tokens** that the shipped libraries are written
   in: `duplicate_pin_numbers_are_jumpers`, `in_pos_files`, `embedded_fonts`,
   `(show_name no)`, `(do_not_autoplace no)`, and moves a property-level
   `(hide yes)` back inside `(effects ...)` where v8 wants it.

Libraries live at
`/Applications/KiCad/KiCad.app/Contents/SharedSupport/symbols/*.kicad_sym`
(`ksym.LIBDIR`). Footprints are the sibling `footprints/*.pretty/*.kicad_mod`;
check a footprint exists before you write its name into a `Footprint`
property — nothing in the ERC gate will catch a typo there.

## Where a pin actually is

This is the part that eats an afternoon if you get it wrong, because the
symptom is a silent open circuit rather than an error.

**In a `.kicad_sym`, a pin's `(at x y angle)` is the electrical connection
point.** The `length` runs from there *into* the body, along `angle`. So
`angle` points from the pad end toward the symbol: `0` = pin on the left edge,
`180` = right edge, `270` = top edge, `90` = bottom edge. Do **not** add
`length` to `at` — that gives you the body end, which is 2.54 mm inside where
the wire has to land.

Symbol-local coordinates are **Y-up**; sheet coordinates are **Y-down**. For a
symbol placed at `origin` with rotation `rot` (degrees CCW on screen):

```python
ksym.place(origin, rot, mirror, (local_x, local_y))
# rx = lx·cos(rot) − ly·sin(rot)
# ry = lx·sin(rot) + ly·cos(rot)
# sheet = (origin.x + rx, origin.y − ry)      <- note the minus
```

In practice you never call these by hand — `Sym` wraps them:

```python
U2 = Sym("U2", "Regulator_Switching", "TPS563201", (109.22, 152.4),
         value="TPS563201", footprint="Package_TO_SOT_SMD:SOT-23-6")
wire(U2.p(3), (81.28, 149.86))      # U2.p("3") == VIN's exact sheet coords
```

`Sym.p(n)` is the only correct way to get a pin position. Deriving one by
eyeballing the rendered PDF will be off by a fraction and ERC will report the
pin as unconnected.

Useful while planning a block:

```python
ksym.pin_map("RF_Module", "ESP32-C6-MINI-1")    # number -> (x, y, angle)
ksym.pin_names("RF_Module", "ESP32-C6-MINI-1")  # number -> "IO18"
```

Two traps those will show you:

* **Stacked pins.** A symbol may put many pins at one coordinate — the
  ESP32-C6-MINI-1 has 20 GND pads all at local `(0, -25.4)`, the USB-C
  receptacle has four VBUS pins at one point. They are already connected to
  each other; wire the location once.
* **Pins that do not exist.** `ESP32-C6-MINI-1` genuinely has no IO10/IO11
  pad. Check `pin_names()` before promising a GPIO to a net.

### Grid

Every symbol origin and wire endpoint must be a multiple of 1.27 mm.
`wire()` asserts this, and also refuses zero-length and diagonal wires. The
standard `Device:R`/`C`/`L` symbols have pins at ±3.81 mm from the origin, so
placing a two-terminal part at a grid point keeps both its pins on grid —
`vpart(ref, lib, name, value, fp, x, ycentre)` does exactly that.

## Wires, labels, junctions, no-connects

```python
wire((x1, y1), (x2, y2), tag)   # tag only feeds the uuid hash; make it unique
junction((x, y), tag)           # REQUIRED wherever 3+ things meet
nc(U1.p(9), tag)                # no-connect marker, placed on the pin itself
glabel("SPI_SCK", (x, y), 180)  # global label; 0 = text right, 180 = text left
label("EN", (x, y))             # plain local label
text("note", (x, y), size, bold)
pwr("GND", (x, y))              # power symbol: power:GND / +3V3 / +5V /
                                # VBUS / PWR_FLAG
```

Connectivity rules worth knowing before you route:

* Coincident **wire endpoints** connect on their own. A junction dot is only
  strictly required where three or more items meet, but placing one there is
  not optional — without it the third branch is a separate net.
* A wire endpoint landing on the **middle** of another wire does **not**
  connect without a junction.
* **Crossing** wires never connect. Legal, but route around them anyway; a
  crossing you meant as a junction is invisible in review.
* Power symbols connect by **name**, sheet-wide. `pwr("+3V3", ...)` twenty
  times is one net — that is the normal way to move a rail across a sheet
  rather than drawing a wire the width of the page.
* A **power symbol's** connection point is its origin: `GND` draws below the
  origin, `+3V3`/`+5V`/`VBUS`/`PWR_FLAG` draw above. Route the stub in from
  the side the graphic is *not* on.
* `Connector:TestPoint` also connects at its origin, marker above; place it at
  rotation 180 when you need the marker below.

## ERC

`../check.sh` runs `kicad-cli sch erc --exit-code-violations --severity-all`,
so a *warning* fails the gate too.

* Every power net needs a `power:PWR_FLAG` somewhere, or any `power_in` pin on
  it (module 3V3/GND pins, regulator VIN) raises
  `power_pin_not_driven`. This board flags VBUS, +5V, +3V3 and GND.
* Unused pins need an explicit `no_connect` marker.
* `isolated_pin_label` ("Label connected to only one pin") is **active**
  (`"warning"` in `epaper-node.kicad_pro`) now that all four blocks are on
  the sheet — it is the check that catches a mistyped net name. Do not set
  it back to `ignore`. (History: it was `ignore` while blocks were drawn
  incrementally; ERC exclusions are not a workable substitute — `kicad-cli`
  reports excluded violations *in addition to* the live ones and still
  exits non-zero. Also: the file must carry kicad-cli's FULL normalized
  `rule_severities` map, or the tool silently resets missing keys to their
  defaults on load.)

To see what you have actually drawn:

```sh
kicad-cli sch export pdf --black-and-white -o /tmp/s.pdf ../epaper-node/epaper-node.kicad_sch
sips -s format png --out /tmp/s.png /tmp/s.pdf     # macOS, no extra tools
```

Render after every block. ERC proves the netlist; only the render shows you
the reference designator sitting on top of a note.

# Drawing the board by hand (no GUI either)

`epaper-node.kicad_pcb` is written by `gen_epaper_node_pcb.py`, the same way
the sheet is written by `gen_epaper_node.py`. Layout contract:
`../LAYOUT-HANDOVER.md`.

```sh
./gen_epaper_node_pcb.py       # outline + parts + planes + routing
./gen_epaper_node_pcb.py 1     # outline / mechanical only
./gen_epaper_node_pcb.py 2     # + footprints and keep-outs, no copper
../check.sh                    # ERC + DRC gate; must exit 0
PCBDEBUG=1 ./gen_epaper_node_pcb.py     # why a net failed to route
PCBMAP=SPI_SCK PCBDEBUG=1 ./…           # ...and an ASCII map around it
```

* `kpcb.py` — s-expr machinery for boards: placing a footprint (including
  the flip to the back), absolute pad positions, nets, zones, keep-outs,
  plus a small maze router.
* The netlist is read live from the schematic (`kicad-cli sch export netlist
  --format kicadxml`); there is no headless update-from-schematic, so every
  footprint is placed by this script and its pads mapped by hand.
* Emission is KiCad 8 grammar canonicalised with `kicad-cli pcb upgrade`,
  exactly as the schematic does. A `--force` re-upgrade is a no-op and a
  second run of the generator is byte-identical, so the committed file is
  what the GUI would save.
* Zones connect to **through-hole pads on thermal spokes** and to SMD pads
  solid (`connect="pth"`). A hand-soldered leg bonded solid to In1 plus both
  outer pours cannot be brought to reflow with an iron. `min_resolved_spokes
  = 2` is what stops KiCad quietly giving a pad one spoke or none — note
  that when it cannot find two it drops the connection entirely and the pad
  turns up as `unconnected_items`, not as a thermal warning.
* **A GND pad is only as good as its nearest via.** B.Cu's neighbouring
  plane is In2 (3V3), so the return has to cross the pour to a via before it
  reaches In1 at all. Every GND pad gets a stitch via beside it (not in it)
  before the 4 mm grid fills the rest. Do this AFTER routing: 90 vias placed
  first take the corridors the signals needed.
* Zone fills are baked in by running `kicad-cli pcb drc --refill-zones
  --save-board` on the output — `check.sh` does not refill, so without that
  step every plane-connected pad reads as unconnected.
* **If pcbnew has the project open it rewrites `epaper-node.kicad_pro`
  whenever the generator touches the board**, and the rewrite drops the
  netclasses and the constraints. DRC then runs on defaults and invents
  ~200 violations (min track 0.2 mm, edge clearance 0.5 mm) — and the
  refill step bakes the wrong clearances into the zones, so the board is
  wrong too, not just the report. `kicad-cli` itself never writes the file;
  it is only ever the GUI. Symptom: `jj status` shows `.kicad_pro` modified
  when you did not edit it. Cure: `jj restore` it, and `chmod 444` it for
  the duration of the session so the GUI cannot win the race.

Silkscreen: `Footprint.silk_ref(dx, dy)` moves a reference designator onto
the silk at a BOARD-relative offset (the caller should not have to think in
the footprint's rotated, mirrored frame). Two traps: `check.sh` fails on
warnings and both `silk_over_copper` and `silk_overlap` are warnings, so
every offset has to be picked to land on bare laminate; and a stock
footprint may carry `(unlocked yes)` on the field, which makes KiCad read
the angle relative to the footprint — the ESP32 module's designator came out
upside down until that token was dropped.

## The panel tail comes out of the wrong edge (open, blocking)

Measured off the GDEM0397T81P spec **p.6**, "Mechanical Drawing of EPD
Module", rev A0 2024-09-29. That page is a 984 × 696 raster at 150 dpi, so
rendering the PDF above ~150 dpi buys nothing; extract the image
(`pdfimages -f 6 -l 6 -png`) and measure pixels. Scale is 2.774 px/mm — the
outline rectangle is 156 × 269 px for 56.24 × 96.62 mm — which makes every
number below good to about ±0.2 mm. The three views cross-check: the back
view's 2.40 / 3.96 / 17.40 and the front view's 7.10 / 12.30 / 33.66 /
43.83 all land on the same outline.

* **The front view is portrait, 56.24 wide × 96.62 tall, and the FPC leaves
  the 56.24-wide SHORT edge.** The board mounts the glass landscape (96.62
  along x), so the tail exits a *side* edge, x = 0 or x = BW, at mid
  height — not the bottom edge at `PANEL_H`. LAYOUT-HANDOVER.md's "tail
  exiting the panel BOTTOM edge" is true only in the panel's own portrait
  frame.
* Free length, glass edge → tip **33.66 ±0.30**. Contact leg **12.30**
  wide — exactly the FH12-24S FPC width (24 × 0.5 + 0.3) — with the last
  **1.70 + 1.00 = 2.70 mm** exposed, exactly the FH12 insertion depth. The
  leg is flush with one long panel edge (**43.83 ±0.30** from the other).
* The tail is a staircase, not a strip: ~22 mm-wide head 0 → 7.2 mm out, a
  stiffened 12.6-wide neck 10.30 → **17.40** mm out (the **7.10** dim), a
  34.6-wide flare to 25.6, then the 12.30 leg to 33.66. So the connector
  end sits ~22 mm sideways from where the tail leaves the glass.
* Side view: **STIFFENER PI 0.30 ±0.05** on the front face at the tip,
  "CONNECT SIDE" on the back face — the contacts face the panel's back,
  i.e. face our board, which is what a bottom-contact FH12 on the back
  wants after a wrap. Flex body **0.10 ±0.03**.
* Back view: double-sided tape T=0.05, 20.90 wide, **2.40 → 6.36 mm** out,
  with the bend-positioning line on its edge. The panel is designed to
  hairpin flat onto its own back — which is exactly where this board is.

Why none of the obvious fixes is a generator change: a **fold slot** needs
board material inboard of the glass edge and there is none (glass width ==
board width, 96.62). A **wrap** is fine on length — a 180° turn around the
1.6 mm edge costs only π × 0.85 = 2.7 mm, leaving ~31 mm on the back face —
but it has to be a side edge, and the 22 mm head plus its neck then lie on
the back face over y ≈ 16.5 … 38.9 and up to 16 mm inboard: rotate the
panel CCW and that is on top of the NFC coil, CW and it is on top of the
ESP32's PCB antenna. **Moving J2 cannot help**; the collision is the flex
path, not the connector. So this is a floorplan/outline call for a human —
widen the board east by ~11 mm and slot the extension, or get the NFC zone
off the right-hand edge. Until then J2 stays where it is and the note lives
in the generator's FLOORPLAN section.

## Footprint placement: four facts that cost an evening each

1. **A footprint's children are stored in the footprint's own frame and
   KiCad rotates them itself.** Write board coordinates into a pad and
   KiCad will rotate them a second time.
2. **…but a pad's `(at x y angle)` angle is absolute.** KiCad does *not*
   add the footprint orientation to it, so the writer has to: a rotated
   footprint whose pads keep angle 0 renders with unrotated pads.
3. **A zone inside a footprint is the exception: its outline is in absolute
   board coordinates.** Get that wrong and the ESP32 module's antenna
   keep-out lands in a board corner and flags whatever footprint is there.
4. **The flip to the back is a y-mirror plus 180°, not an x-mirror.** Both
   give identical copper, but the 3D renderer flips *models* top-bottom
   without reading them back from the file, so an x-mirror leaves every
   back-side model floating beside its own pads (a 1×7 header ends up 15 mm
   off). Layers have to be swapped F↔B by hand, and any layer the board
   does not have must be dropped — the stock ESP32 keep-out names
   In1.Cu..In30.Cu, and naming a disabled layer is a DRC error.

## The router

Hand-picking waypoints for forty nets does not converge — every fix pushes a
track into something else. `kpcb.Router` is a 0.25 mm-grid maze router over
F.Cu/B.Cu (In1/In2 are solid planes), with a per-cell owner: a cell is
passable for net N if it is free or already owned by N, and obstacles are
rasterised inflated by clearance + half a track. Any path it returns is
DRC-clean by construction. What it needed to actually work:

* **Break-out fans.** Pads at 0.5 mm pitch (J1, J2) or 0.8 mm (U1) leave no
  legal grid cell to start from: the neighbours' clearance halos meet in the
  middle. Each of those parts gets a hand-drawn fan that spreads its pins to
  1.0–1.4 mm before the router takes over.
* **Staggered fan ends.** If every tooth of a comb ends on one line, the
  first net routed out of it walls in all the others. The tails end on a
  stagger, and the unused length is trimmed afterwards
  (`trim_dangling`) — `track_dangling` is a warning, and `check.sh` fails on
  warnings.
* **Real copper vs. halo.** A cell inside the halo is marked with the net
  too; starting a path there emits a track floating 0.3 mm beside its own
  stub. `cells_of()` returns only cells that carry copper, and `terminals`
  remembers a point that is genuinely *on* it so the path can be snapped.
* **Order.** Nets that leave a fan go before any long haul that would seal
  the fan's escape, and `connect()` joins the nearest island first —
  connecting a far pair first routes a track through the space a near pair
  needed.
* **The 0.5 mm-pitch clearance argument.** J2's own contacts are 0.2 mm
  apart, which no netclass can honour; its pads carry a local 0.1 mm
  clearance override. The fan-out below them is 8.6 mm deep for the same
  reason: at that depth the diagonals stay under ~37°, which is what keeps
  0.25 mm (the HV netclass) between two adjacent ±16 V contacts.
* **No via may touch an SMD pad** (`Router.PAD_VIA_GAP`). JLC's standard
  4-layer process plugs nothing, so a via inside a pad drains the paste down
  the barrel. Every SMD pad blocks via sites out to `via/2 + 0.25`, which
  forces the router to draw a stub out of the pad and put the via beside it.
  KiCad has no via-in-pad DRC, so nothing else would catch it. Two knock-on
  effects worth knowing: a pad in a dense field may end up with **no** legal
  via site at all (U2 pin 1 has none — see the buck's hand copper), and a
  net that used to escape through an in-pad via now has to be given a real
  way out or it comes back as UNROUTED.

### What the router cannot do: length matching

`Router` optimises one net at a time and has no notion of a partner, so a
differential pair comes out of it as two unrelated mazes — USB_DP/USB_DN
were 46.1 and 41.5 mm, 4.6 mm apart, against a contract of ±1 mm. There is
no knob for this; the pair is therefore **drawn** (`usb_pair()` in the
generator) before any net is routed, which also makes the corridor an
obstacle so the maze keeps out of it.

Draw it so it is matched *by construction* rather than tuned, and a later
edit cannot silently break it:

* both ends leave and enter travelling the same way (east here) with the
  tracks stacked across the direction of travel, and the spacing is constant
  the whole way, so the two tracks are exact offsets of one centre line;
* every corner is a right angle. At a right-angle corner the outer track
  gains exactly **2 × spacing**, so a corridor with as many left turns as
  right ones cancels to zero — the staircase south/east/south/east used here
  has two corners with DN outside and two with DP outside;
* where the pad pitch at one end differs from the pair spacing (U3's pins are
  1.9 mm apart, the pair is 0.8), spread it with a **symmetric** flare about
  the centre line, which adds the same length to both.

The generator asserts the two lengths agree and that each net is a single
copper island, so a mistyped waypoint fails the build instead of shipping.
Watch what the corridor seals in on its way past, though: U3's +5 V pin sits
between two pins 0.35 mm away, its only escape is the same slot the pair
uses, and every via site east of it is inside a pad's via keep-out — that
stub and its via are hand-placed too, and R2 moved 1.2 mm to make the slot
wide enough for both.

## Getting forty nets out of four pin fields

The router is greedy and never rips up, so almost every routing failure is
really an *ordering* or a *break-out* problem, and the failure always looks
the same: `PCBDEBUG=1` prints a hop whose `explored=` is either tiny (the
source is walled in) or nearly the whole board (the goal is). Both mean a
pad or tail is in a closed pocket. What actually fixes them:

* **Empty the deepest tail first.** Nets leaving one of U1's combs seal each
  other, so the ones with furthest to travel (BUZZER, LED_STATUS, NFC_*) go
  before the ones with a short hop into J2's own fan.
* **East to west, or west to east, but never interleaved.** Six tails all
  heading north-west out of J2 are fine if the eastmost leaves first, and
  deadlock if you alternate: an eastern net crosses over every tail west of
  it, so it has to be out of the way before they move.
* **Stagger every comb, in x AND in depth.** Ends on one line = the first
  net out walls in the rest. J2's six panel signals get a hand-drawn second
  lane apiece, each ending at a different y, which carries them clear of the
  congested band before the router is asked for anything; the two that also
  branch east to J3 are carried furthest of all.
* **Watch what a part sits across.** The test pads at y=20 stood in the only
  corridor between the panel connector and the charge pump — moving them to
  the north edge (a probe pad can afford a long stub) freed four nets at
  once. A break-out stub written in absolute coordinates does the same
  thing the moment you move the part it belongs to: J4's 10 mm-long stubs
  crossed the whole region south of U1 after the header moved.
