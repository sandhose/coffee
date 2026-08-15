#!/usr/bin/env python3
"""Draw ../epaper-node/epaper-node.kicad_pcb.

Same story as gen_epaper_node.py does for the schematic: emit KiCad 8 grammar
and canonicalise with `kicad-cli pcb upgrade`, so the committed file is what
the GUI would save. The board is written from scratch on every run — this
file is the source of truth for placement, keep-outs, planes and routing.

Nets come from the schematic, live: `kicad-cli sch export netlist
--format kicadxml`. There is no headless update-from-schematic, so every
footprint instance is placed here by hand and its pads mapped to net names.

    ./gen_epaper_node_pcb.py        # outline + parts + planes + routing
    ./gen_epaper_node_pcb.py 1      # outline / mechanical only
    ./gen_epaper_node_pcb.py 2      # + footprints and keep-outs (no copper)
    ../check.sh                     # ERC + DRC gate; must exit 0

Routing is done by kpcb.Router, a 0.25 mm-grid maze router; the only copper
drawn by hand is the break-out fans that give it somewhere legal to start.
Set PCBDEBUG=1 to see which hop of which net failed, PCBMAP=<net> to get an
occupancy map around it.

Layout contract: ../LAYOUT-HANDOVER.md. Everything positional lives in the
FLOORPLAN section below — moving a block should be a constant change.
"""
import os
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import kpcb
from kpcb import Board, rounded_rect

HERE = os.path.dirname(os.path.abspath(__file__))
SCH = os.path.join(HERE, os.pardir, "epaper-node", "epaper-node.kicad_sch")
OUT = os.path.join(HERE, os.pardir, "epaper-node", "epaper-node.kicad_pcb")
KICAD_CLI = os.environ.get(
    "KICAD_CLI", "/Applications/KiCad/KiCad.app/Contents/MacOS/kicad-cli")

STAGE = int(sys.argv[1]) if len(sys.argv) > 1 else 3

# ============================================================================
# FLOORPLAN — every number a reviewer might want to argue with
# ============================================================================
BW, BH = 96.62, 68.58          # board outline (handover §"Board outline")
CORNER_R = 2.0
PANEL_H = 56.24                # glass sits over y = 0 .. PANEL_H
HOLES = [(4.0, 4.0), (BW - 4.0, 4.0), (4.0, BH - 4.0), (BW - 4.0, BH - 4.0)]

# --- WiFi zone: U1 with its PCB antenna at the left board edge --------------
U1_AT = (11.7, 30.0)           # rot 90 => antenna end points to -x
U1_ROT = 90
# the stock footprint's courtyard is the module's *antenna clearance* area
# (32 x 43 mm). Kept as a keep-out, replaced as a courtyard - see README.
U1_BODY = (-6.85, -11.25, 6.85, 5.85)      # local, module body + 0.25
U1_ANT_KEEPOUT = (-8.0, -13.5, 8.0, -5.6)  # local, antenna end -> past edge

# --- NFC zone --------------------------------------------------------------
# The keep-out is the SOLID rectangle, all layers: the PN532's coil sits over
# the whole of it and nothing - track, via, pad or pour - may live inside.
# J3 (the 1x07 stand-in for the module's castellated row) therefore sits just
# WEST of the boundary, pads in a column on x = J3_AT[0], so all seven nets
# leave westward and never enter the zone. Pad copper is 1.7 mm wide, so
# 74.5 keeps it 0.65 mm clear of x = 76 (and clear of the router's own
# 0.4 mm-inflated hard block).
NFC = (76.0, 8.0, BW, 40.0)    # x0 y0 x1 y1 - coil sits over this
J3_AT = (74.5, 16.38)          # 1x07 stand-in, pin span centred on the zone
J3_FAN_X = 73.0                # stub end: pads -> west, out of the zone

# --- EPD zone --------------------------------------------------------------
# rot 0 -> the 24 contacts face -y, into the open middle of the board. The
# handover had the connector the other way round; see the report - with the
# contacts facing the button strip there are 3 mm to fan 21 signals out in.
#
# UNRESOLVED - the panel tail does not come out where this board assumes.
# Measured off the GDEM0397T81P spec p.6 mechanical drawing (rev A0
# 2024-09-29; the drawing is a 984x696 150 dpi raster, scale 2.774 px/mm
# from the 56.24 x 96.62 outline, so every number below is +-0.2 mm):
#
#   * the front view is PORTRAIT, 56.24 wide x 96.62 tall, and the FPC
#     leaves the 56.24-wide SHORT edge. This board mounts the glass
#     landscape (96.62 along x), so the tail exits a SIDE edge - x = 0 or
#     x = BW - at mid height, NOT the bottom edge y = PANEL_H.
#   * free length, glass edge -> tip: 33.66 +-0.30
#   * contact leg: 12.30 wide (= FH12-24S FPC width 24*0.5+0.3), the last
#     1.70 + 1.00 = 2.70 mm of it exposed (= the FH12 insertion depth), and
#     it is FLUSH with one long edge of the panel: 43.83 +-0.30 from the
#     other edge (43.83 + 12.30 = 56.13 ~ 56.24).
#   * so the leg is offset ~22 mm sideways from where the tail leaves the
#     glass: head ~22 wide, 0 -> 7.2 mm out; stiffened neck 12.6 wide,
#     10.30 -> 17.40 mm out (the 7.10 dim); a 34.6-wide flare 17.40 ->
#     25.6; then the 12.30 leg to 33.66.
#   * side view: STIFFENER PI 0.30 +-0.05 on the FRONT face at the tip,
#     "CONNECT SIDE" on the BACK face -> contacts face the panel's back,
#     i.e. face the board. Flex is 0.10 +-0.03 thick.
#   * back view: double-sided tape T=0.05, 20.90 wide, 2.40 -> 6.36 mm out,
#     with the bend-positioning line at its edge: the panel wants a hairpin
#     fold flat onto its own back, which is exactly where this board is.
#
# Consequences (numbers, not taste):
#   (a) fold slot: impossible. Glass width == board width, so the tail
#       leaves AT the board edge; there is no board material inboard of it
#       to cut a slot through.
#   (b) wrap: works on length. Around a 1.6 mm edge the 180 deg arc costs
#       pi*0.85 = 2.7 mm, leaving ~31 mm on the back face - J2's mouth can
#       be up to ~28 mm in from the edge. But it must be a SIDE edge, and
#       the ~22 mm head+neck lands mid-height there: y 16.5..38.9 on the
#       back face, up to 16 mm inboard. Rotate the panel CCW and that is
#       on top of the NFC coil (x 76..BW, y 8..40); rotate it CW and it is
#       on top of the ESP32's PCB antenna. Both are hard keep-outs.
#   (c) moving J2 alone cannot help: the collision is the flex path, not
#       the connector.
# So: this needs a floorplan/outline decision a human has to take (widen
# the board east by ~11 mm and put the slot in the extension, or move the
# NFC zone out of the right-hand edge). J2 is left where it is until then.
J2_AT = (48.31, 50.15)         # contacts land on y = 48.3
J2_ROT = 0
FAN_Y = 37.8                   # J2 0.5 -> 1.2 mm pitch fan-out row
FAN_P = 1.2
BOOST = (60.5, 30.0)           # L2, the rest of the charge pump hangs off it

# --- power zone ------------------------------------------------------------
J1_AT = (48.31, 64.43)         # USB-C, mouth flush with the bottom edge
BUCK = (58.5, 60.5)            # U2
ISLAND = (58.0, 58.6, 69.0, 63.0)     # In2 5 V island around the buck input

# --- button strip (front face) ---------------------------------------------
BTN_Y = 60.15                  # SW_PUSH_6mm origin row (pad 1)
BTN_X = [8.75, 21.75, 34.75]   # SW3 SW4 SW5
LED1_AT = (47.5, 59.0)

TRACK = dict(sig=0.2, pwr=0.4, hv=0.3, thin=0.15, usb=0.2)

# ============================================================================
# netlist
# ============================================================================
PAD_ALIAS = {"Q2": {"G": "1", "S": "2", "D": "3"}}   # symbol pins are named


def netlist():
    with tempfile.TemporaryDirectory() as d:
        xml = os.path.join(d, "n.xml")
        subprocess.run([KICAD_CLI, "sch", "export", "netlist",
                        "--format", "kicadxml", "-o", xml, SCH],
                       check=True, capture_output=True)
        root = ET.parse(xml).getroot()
    nets, order = {}, []
    for n in root.find("nets"):
        name = n.get("name")
        order.append(name)
        for node in n:
            ref, pin = node.get("ref"), node.get("pin")
            pin = PAD_ALIAS.get(ref, {}).get(pin, pin)
            nets.setdefault(ref, {})[pin] = name
    fps = {c.get("ref"): (c.findtext("footprint"), c.findtext("value"))
           for c in root.find("components")}
    return nets, order, fps


NETS, NET_ORDER, FPS = netlist()

B = Board("epaper-node-pcb")
B.declare_nets(NET_ORDER)


def part(ref, at, rot=0, side="back", **kw):
    lib, name = FPS[ref][0].split(":")
    return B.footprint(ref, lib, name, at, rot=rot, side=side,
                       value=FPS[ref][1], nets=NETS.get(ref, {}), **kw)


def mech(ref, at):
    return B.footprint(ref, "MountingHole", "MountingHole_2.2mm_M2", at,
                       side="front", value="M2")


# ============================================================================
# 1. mechanical: outline, mounting holes, zone annotations
# ============================================================================
lines, arcs = rounded_rect(BW, BH, CORNER_R)
for a, b in lines:
    B.gr("gr_line", "Edge.Cuts", start=a, end=b, width=0.1)
for s, m, e in arcs:
    B.gr("gr_arc", "Edge.Cuts", start=s, mid=m, end=e, width=0.1)

# the glass edge: mechanical only, the panel is not a footprint
B.gr("gr_line", "Dwgs.User", start=(0, PANEL_H), end=(BW, PANEL_H), width=0.15)
B.text("GDEM0397T81P glass 96.62 x 56.24 above this line (front)",
       (BW / 2, PANEL_H + 1.6), "Cmts.User", size=1.2)
B.text("button strip - only front face the user sees", (BW / 2, BH - 1.2),
       "Cmts.User", size=1.2)

for i, h in enumerate(HOLES):
    mech("H%d" % (i + 1), h)

if STAGE >= 2:
    # ---------------------------------------------------------------- parts
    # --- MCU ---------------------------------------------------------------
    U1 = part("U1", U1_AT, U1_ROT)
    U1.trim_courtyard(*U1_BODY)
    U1.retarget_zone(*U1_ANT_KEEPOUT)
    V3X = U1.pad("3")[0]                  # 3V3 pin, the decoupling column
    C8 = part("C8", (V3X, 22.4))          # 100n, 1.7 mm from U1 pin 3
    C7 = part("C7", (6.5, 19.0))          # 10u bulk, off the fan-out
    R5 = part("R5", (18.0, 20.0))         # EN pull-up
    C9 = part("C9", (21.0, 20.0))         # EN cap
    R6 = part("R6", (18.0, 17.0))         # BOOT pull-up
    SW1 = part("SW1", (25.5, 20.0))
    SW2 = part("SW2", (31.5, 20.0))
    TP1 = part("TP1", (36.0, 20.0))
    TP2 = part("TP2", (39.0, 20.0))
    TP3 = part("TP3", (42.0, 20.0))
    TP4 = part("TP4", (45.0, 20.0))
    J4 = part("J4", (4.0, 44.0), 90)      # UART0 header, left edge

    # --- NFC ---------------------------------------------------------------
    J3 = part("J3", J3_AT)
    C23 = part("C23", (71.0, 15.0), 90)
    C24 = part("C24", (71.0, 19.0), 90)
    R9 = part("R9", (73.0, 34.8), 90)     # NFC_IRQ pull-up, at J3 pin 7

    # --- EPD panel connector + SSD1677 boost stage -------------------------
    # 0.5 mm pitch: the 0.2 mm pad gap is the connector's, not ours, so the
    # HV netclass clearance cannot apply between J2's own pads
    J2 = part("J2", J2_AT, J2_ROT, pad_clearance=0.1)
    L2 = part("L2", BOOST)                                # 15.5 mm clear of
    Q1 = part("Q1", (BOOST[0] + 5.0, BOOST[1]))           # the NFC zone
    R8 = part("R8", (BOOST[0] + 9.5, BOOST[1] + 2.0))     # RESE sense
    R7 = part("R7", (BOOST[0] + 9.5, BOOST[1] - 0.5))     # GDR pull-down
    D3 = part("D3", (BOOST[0] + 3.5, BOOST[1] + 3.5))     # SW -> PREVGH
    C22 = part("C22", (BOOST[0] - 5.5, BOOST[1]))         # flying cap
    D1 = part("D1", (BOOST[0] + 0.5, BOOST[1] - 3.5))
    D2 = part("D2", (BOOST[0] + 6.5, BOOST[1] - 3.5))
    C16 = part("C16", (BOOST[0] + 7.0, BOOST[1] + 6.5))    # PREVGH, at D3
    C10 = part("C10", (BOOST[0] - 4.5, BOOST[1] - 3.5))   # VSH2
    # rail caps west of J2, on a staircase: each one is fed by its own riser
    # off the fan-out, and the staircase is what keeps the six legs from
    # crossing each other
    C19 = part("C19", (32.0, 36.5))       # VCOM
    C18 = part("C18", (36.0, 34.5))       # PREVGL
    C17 = part("C17", (32.0, 32.5))       # VSL
    C21 = part("C21", (36.0, 30.5))       # PREVGH, at the panel pin
    C15 = part("C15", (32.0, 28.5))       # VSH1
    C14 = part("C14", (36.0, 26.5))       # VDDD
    C11 = part("C11", (33.0, 51.5))       # 3V3 at the panel
    C12 = part("C12", (33.0, 49.0))

    # --- power -------------------------------------------------------------
    J1 = part("J1", J1_AT)
    F1 = part("F1", (33.5, 67.0))
    R12 = part("R12", (30.0, 57.5))       # LED series
    R2 = part("R2", (40.5, 57.0), 270)    # CC2
    U3 = part("U3", (36.0, 57.0))         # USBLC6, stubs off D+/D-
    R1 = part("R1", (54.5, 57.0), 270)    # CC1
    C4 = part("C4", (57.0, 57.0), 180)    # VBST
    U2 = part("U2", BUCK)
    C3 = part("C3", (BUCK[0] + 3.5, BUCK[1]), 270)     # VIN 100n
    C1 = part("C1", (BUCK[0] + 5.9, BUCK[1]), 270)     # VIN 22u
    C2 = part("C2", (BUCK[0] + 8.4, BUCK[1]), 270)     # VIN 10u
    L1 = part("L1", (BUCK[0], BUCK[1] + 5.0), 180)
    R3 = part("R3", (54.8, 64.0), 270)
    R4 = part("R4", (54.8, 66.5), 270)
    C5 = part("C5", (BUCK[0] + 5.0, BUCK[1] + 5.0), 270)
    C6 = part("C6", (BUCK[0] + 7.5, BUCK[1] + 5.0), 270)

    # --- buzzer ------------------------------------------------------------
    R10 = part("R10", (71.0, 58.0), 270)
    R11 = part("R11", (71.0, 60.5), 270)
    Q2 = part("Q2", (74.5, 59.0))
    D4 = part("D4", (74.5, 62.5))
    BZ1 = part("BZ1", (87.5, 62.0))

    # --- front face --------------------------------------------------------
    SW3 = part("SW3", (BTN_X[0], BTN_Y), side="front")
    SW4 = part("SW4", (BTN_X[1], BTN_Y), side="front")
    SW5 = part("SW5", (BTN_X[2], BTN_Y), side="front")
    LED1 = part("LED1", LED1_AT, side="front")
    C25 = part("C25", (BTN_X[0] + 3.25, 62.4))
    C26 = part("C26", (BTN_X[1] + 3.25, 62.4))
    C27 = part("C27", (BTN_X[2] + 3.25, 62.4))

    # ------------------------------------------------------------- keep-outs
    # NFC: nothing on any layer under the PN532's coil - the full rectangle,
    # unnotched. J3 sits west of it (see the FLOORPLAN note), so nothing has
    # to reach in.
    x0, y0, x1, y1 = NFC
    B.keepout(kpcb.CU_LAYERS,
              [(x0, y0), (x1, y0), (x1, y1), (x0, y1)],
              "NFC coil keep-out (all layers)")
    B.text("NFC zone - PN532 coil, no copper any layer", (86.0, 10.0),
           "Cmts.User", size=1.2)
    B.text("WiFi: ESP32-C6-MINI-1 antenna keep-out (in U1 footprint)",
           (26.0, 30.0), "Cmts.User", size=1.2)




if STAGE >= 3:
    # ========================================================================
    # planes
    #   In1  solid GND, no splits anywhere
    #   In2  3V3 pour + a small 5 V island over the buck's input loop
    #   F.Cu long hauls (panel side) + GND pour
    #   B.Cu local routing (component side) + GND pour
    # ========================================================================
    ALL = [(0, 0), (BW, 0), (BW, BH), (0, BH)]
    ix0, iy0, ix1, iy1 = ISLAND
    B.zone("GND", ["In1.Cu"], ALL, name="GND plane")
    B.zone("GND", ["F.Cu"], ALL, name="GND pour front")
    B.zone("GND", ["B.Cu"], ALL, name="GND pour back")
    B.zone("+3V3", ["In2.Cu"], ALL, name="3V3 pour")
    B.zone("+5V", ["In2.Cu"],
           [(ix0, iy0), (ix1, iy0), (ix1, iy1), (ix0, iy1)],
           name="5V island", priority=1)

    def in_island(x, y):
        return ix0 <= x <= ix1 and iy0 <= y <= iy1

    def on_3v3(x, y):
        return not (ix0 - 0.8 <= x <= ix1 + 0.8 and iy0 - 0.8 <= y <= iy1 + 0.8)

    # ========================================================================
    # routing
    # ========================================================================
    R = kpcb.Router(B, BW, BH, grid=0.25, clearance=0.25, track=0.2)

    def rt(net, pts, layer="B.Cu", w=TRACK["sig"], chunk=0.3):
        # hand-drawn break-out copper: trimmable, the router's is not
        B.track(net, pts, layer, w, chunk=chunk, trimmable=True)
        R.add_track(net, pts, layer, w)

    def pin(fp, net):
        pads = [p for p, n in NETS[fp.ref].items() if n == net]
        assert pads, "%s has no pad on %s" % (fp.ref, net)
        return fp.pad(sorted(pads)[0])

    # keep-outs are hard blocks for the router too
    R.hard_rect([kpcb.FCU, kpcb.BCU], NFC[0], NFC[1], NFC[2], NFC[3], r=0.4)
    R.hard_rect([kpcb.FCU, kpcb.BCU], -2.0, 22.0, 6.4, 38.0, r=0.4)  # antenna

    for fp in B.footprints:
        R.add_footprint(fp)

    # ---------------------------------------------------------- break-outs
    # fine-pitch pads: a straight stub out of every pad, so the 0.25 mm
    # router grid has somewhere legal to start
    # U1: a diagonal fan off each edge, 0.8 -> 1.2 mm pitch. A plain
    # straight stub leaves the pads in a comb whose teeth the first net
    # routed out of it seals for all the others.
    def u1_fan(pads_, axis, base, out, spread, step=0.9):
        # the tail ends are staggered as well as spread: if they all ended
        # on one line, the first net routed away from the comb would wall
        # off every other tooth.
        used = [q for q in pads_
                if NETS["U1"].get(q, "") not in (None, "", "GND", "+3V3")
                and not NETS["U1"][q].startswith("unconnected")]
        for k, pad in enumerate(used):
            net = NETS["U1"][pad]
            p = U1.pad(pad)
            off = step * min(k, len(used) - 1 - k)
            if axis == "x":                      # east edge
                mid = (p[0] + 0.8, p[1])
                end = (out + off, base + (p[1] - base) * spread)
            else:                                # north / south edge
                d = 0.8 if out > p[1] else -0.8
                mid = (p[0], p[1] + d)
                end = (base + (p[0] - base) * spread,
                       out + (off if out > p[1] else -off))
            rt(net, [p, mid, end])

    u1_fan(("3", "5", "6", "8"), "y", 10.9, 21.0, 1.5)        # north
    # U1's 3V3 pin is boxed in by its own pad field; hop straight to C8,
    # which is the pad that carries the via into the In2 pour
    rt("+3V3", [U1.pad("3"), (U1.pad("3")[0], 23.2), pin(C8, "+3V3")],
       chunk=None)
    u1_fan(("25", "26", "27", "28", "29", "30", "31"), "y", 13.3, 39.0, 1.5)
    u1_fan(("12", "13", "15", "16", "17", "18", "19", "20", "23", "24"),
           "x", 30.0, 21.0, 1.5)                              # east
    for pad in ("1", "2", "3", "4", "5", "6", "7"):            # J3
        p = J3.pad(pad)
        rt(NETS["J3"][pad], [p, (J3_FAN_X, p[1])])
    for pad in ("1", "2", "3", "4"):                           # J4
        p = J4.pad(pad)
        rt(NETS["J4"][pad], [p, (p[0], 41.8)])

    # J1: stub every used contact north, then a 0.5 -> 1.0 mm fan. The fan is
    # what lets the D+/D- pair un-interleave: A6/B6 and A7/B7 alternate on
    # the receptacle, and at 0.5 mm pitch there is no room for the crossover.
    J1FAN = ["A9", "B5", "B6", "A7", "A6", "B7", "A5", "A4"]
    J1X = {}
    for k, pad in enumerate(J1FAN):
        net = NETS["J1"][pad]
        x0 = J1.pad(pad)[0]
        x1 = round(48.31 + (k - 3.5) * 1.4, 4)
        y1 = round(56.95 - 0.5 * abs(k - 3.5), 4)
        J1X[pad] = x1
        rt(net, [J1.pad(pad), (x0, 59.4), (x1, y1)], w=TRACK["thin"])
        if pad not in ("B6", "A6"):
            rt(net, [(x1, y1), (x1, y1 - 0.5 - 0.7 * (k % 2))],
               w=TRACK["thin"])
    # J1's GND contacts (A1/A12/B1/B12) and the shield tabs just sit in the
    # B.Cu pour, so they get no tail at all.
    # D+ : A6 and B6 straddle A7, so the pair un-interleaves through F.Cu
    for pad in ("B6", "A6"):
        xv = J1X[pad]
        rt("Net-(J1-D+-PadA6)", [(xv, 56.2), (xv, 55.0)], w=TRACK["thin"])
        B.via("Net-(J1-D+-PadA6)", (xv, 55.0))
        R.add_via("Net-(J1-D+-PadA6)", (xv, 55.0))
    rt("Net-(J1-D+-PadA6)", [(J1X["B6"], 55.0), (J1X["A6"], 55.0)],
       layer="F.Cu")

    # J2: 0.5 -> 1.0 mm fan, one diagonal per contact
    def fanx(i):
        return round(J2_AT[0] + (12.5 - i) * FAN_P, 4)

    # The fan is 8.6 mm deep on purpose: at 0.5 mm contact pitch the
    # diagonals only clear 0.25 mm (the HV netclass) if they stay under
    # ~37 degrees, and the ±16 V rails sit on adjacent contacts.
    for i in range(1, 25):
        net = NETS["J2"].get(str(i))
        if net is None or net.startswith("unconnected-"):
            continue
        p = J2.pad(str(i))
        pts = [p, (p[0], 47.6), (fanx(i), FAN_Y)]
        if i % 2:                     # alternate the tail ends, so the
            pts.append((fanx(i), FAN_Y - 1.4))   # first net out of the fan
        rt(net, pts, w=TRACK["thin"])            # cannot wall in the rest

    # ------------------------------------------------------------ the router
    UNROUTED = []

    def link(net, w=TRACK["sig"], vc=30):
        """join whatever copper this net already has into one island"""
        comps = R.components(net)
        if len(comps) < 2:
            return True
        if not R.connect(net, comps, w, vc):
            UNROUTED.append(net)
            if os.environ.get("PCBDEBUG"):
                # PCBDEBUG=1 says which hop failed; PCBMAP=<net> prints the
                # occupancy grid around it (. free, # blocked, O this net,
                # x someone else) — that is how you tell "the source is
                # walled in" from "the far end is".
                print("  FAIL", net, R.fail)
                if net == os.environ.get("PCBMAP"):
                    code = B.net(net)
                    c0 = sorted(comps[0])[len(comps[0]) // 2]
                    print("        x from %.2f" % ((c0[1] - 10) * R.g))
                    for iy in range(c0[2] - 6, c0[2] + 14):
                        row = "".join(
                            "." if v == 0 else "#" if v == -1
                            else "O" if v == code else "x"
                            for v in (R.cells[c0[0]][iy * R.nx + ix]
                                      for ix in range(c0[1] - 10, c0[1] + 26)))
                        print("   %6.2f %s" % (iy * R.g, row))
            return False
        return True

    # rails into the planes first: In2 carries 3V3 everywhere and 5 V over
    # the buck's input loop, so most power "routing" is one via per pad
    for fp in B.footprints:
        for p in fp.padinfo:
            if p["net"] == "+3V3":
                if R.to_plane("+3V3", R.pad_cells(fp, "+3V3", p["num"]),
                              on_3v3, width=TRACK["pwr"]) is None:
                    UNROUTED.append("+3V3@%s.%s" % (fp.ref, p["num"]))
            elif p["net"] == "+5V" and in_island(*p["at"]):
                if R.to_plane("+5V", R.pad_cells(fp, "+5V", p["num"]),
                              in_island, width=TRACK["pwr"]) is None:
                    UNROUTED.append("+5V@%s.%s" % (fp.ref, p["num"]))

    # the USB-C neighbourhood first: it is the tightest place on the board,
    # so anything routed through it earlier would seal it
    link("VBUS", w=TRACK["pwr"])
    link("Net-(J1-CC1)")
    link("Net-(J1-CC2)")
    link("Net-(J1-D+-PadA6)")
    link("Net-(J1-D--PadA7)")
    link("USB_DP", vc=400)
    link("USB_DN", vc=400)

    # the buck loop, tight, then what is left of the 5 V chain
    for net in ("Net-(U2-SW)", "Net-(U2-VBST)", "Net-(U2-VFB)"):
        link(net, w=TRACK["pwr"] if net == "Net-(U2-SW)" else TRACK["sig"])
    link("+5V", w=TRACK["pwr"])
    link("Net-(BZ1--)", w=TRACK["pwr"])

    # SSD1677 charge pump: these leave the J2 fan, so they go before any
    # long haul that would otherwise seal the fan's escape
    for net in ("Net-(D3-A)", "Net-(D1-K)", "/GDR", "/RESE", "/VSH2",
                "/VDDD", "/VSH1", "/PREVGH", "/VSL", "/PREVGL", "/VCOM"):
        link(net, w=TRACK["hv"])

    # alternate through the J2 fan-out: the tails with the long spurs come
    # out first, then the short ones use the room they left
    for net in ("SPI_MISO", "BTN1", "BTN2", "BTN3", "SPI_SCK", "EPD_CS",
                "EPD_RST", "EPD_DC", "EPD_BUSY", "LED_STATUS", "NFC_CS",
                "SPI_MOSI", "NFC_IRQ", "UART0_TX", "UART0_RX", "/EN",
                "/BOOT", "BUZZER"):
        link(net)

    for net in ("Net-(Q2-PadG)", "Net-(LED1-A)"):
        link(net)

    # GND: every pad sits in the B.Cu / F.Cu pour; stitch the pours to In1
    for gx in range(4, 96, 4):
        for gy in range(4, 68, 4):
            if in_island(gx, gy):
                continue
            R.stitch("GND", float(gx), float(gy), window=2.2)

    # one retry pass: a net that failed early can succeed once its
    # neighbours have taken their own way out
    retry = [n for n in UNROUTED if "@" not in n]
    UNROUTED[:] = [n for n in UNROUTED if "@" in n]
    for net in retry:
        link(net)

    n = kpcb.trim_dangling(B, B.footprints)
    for _ in range(3):
        if not kpcb.split_at_tees(B):
            break
        n += kpcb.trim_dangling(B, B.footprints)
    if UNROUTED:
        print("UNROUTED:", ", ".join(sorted(set(UNROUTED))))
    print("trimmed %d unused break-out tails" % n)
# ============================================================================
# emit + canonicalise
# ============================================================================
STACKUP = """(stackup
\t\t\t(layer "F.SilkS" (type "Top Silk Screen"))
\t\t\t(layer "F.Paste" (type "Top Solder Paste"))
\t\t\t(layer "F.Mask" (type "Top Solder Mask") (thickness 0.01))
\t\t\t(layer "F.Cu" (type "copper") (thickness 0.035))
\t\t\t(layer "dielectric 1" (type "prepreg") (thickness 0.2104) (material "7628") (epsilon_r 4.4) (loss_tangent 0.02))
\t\t\t(layer "In1.Cu" (type "copper") (thickness 0.0152))
\t\t\t(layer "dielectric 2" (type "core") (thickness 1.065) (material "FR4") (epsilon_r 4.6) (loss_tangent 0.02))
\t\t\t(layer "In2.Cu" (type "copper") (thickness 0.0152))
\t\t\t(layer "dielectric 3" (type "prepreg") (thickness 0.2104) (material "7628") (epsilon_r 4.4) (loss_tangent 0.02))
\t\t\t(layer "B.Cu" (type "copper") (thickness 0.035))
\t\t\t(layer "B.Mask" (type "Bottom Solder Mask") (thickness 0.01))
\t\t\t(layer "B.Paste" (type "Bottom Solder Paste"))
\t\t\t(layer "B.SilkS" (type "Bottom Silk Screen"))
\t\t\t(copper_finish "ENIG")
\t\t\t(dielectric_constraints no)
\t\t)"""

txt = B.render(setup_extra=[STACKUP])
open(OUT, "w").write(txt)

subprocess.run([KICAD_CLI, "pcb", "upgrade", OUT], check=True,
               capture_output=True)
if STAGE >= 3:
    # zones must carry their filled polygons, or DRC (which does not refill
    # by default) sees every plane-connected pad as unconnected
    subprocess.run([KICAD_CLI, "pcb", "drc", "--refill-zones", "--save-board",
                    "-o", os.devnull, OUT], capture_output=True)
    subprocess.run([KICAD_CLI, "pcb", "upgrade", "--force", OUT], check=True,
                   capture_output=True)
print("wrote %s (stage %d)" % (os.path.relpath(OUT), STAGE))
