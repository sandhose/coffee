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
