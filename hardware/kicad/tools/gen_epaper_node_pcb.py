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
import math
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
HOLE_KEEPOUT = 2.25            # radius: an M2 pan head is 3.8 mm across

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
BOOST = (55.0, 28.0)           # L2, the rest of the charge pump hangs off it

# The panel's own rails (VDDD/VSH1/VSL/VCOM and the two pumped ones) are
# generated inside the SSD1677 on the glass; all this board owes them is a
# reservoir cap per rail, as close to its contact as the geometry allows.
# "As close as the geometry allows" is 12 mm, not the 3 mm a decoupling cap
# usually gets, and the reason is the fan: 0.5 mm contact pitch with +-16 V on
# ADJACENT contacts needs the 9.8 mm-deep diagonal fan to hold 0.25 mm, and
# a 1.96 mm-wide 0603 cannot stand on a 1.2 mm-pitch tail. So the six west
# rails get a SECOND spread - 1.2 -> 2.4 mm pitch, which is enough to stand a
# cap on every tail - and the caps sit in one row directly on top of it. The
# deltas below are monotonic, so the tails only ever diverge: no new clearance
# case is created by the second stage.
RAIL_Y = 33.8                  # reservoir-cap row, pad 1 facing the fan
RAIL_P = 2.4
# C17/C18 are the two GND pads on the board the 4 mm stitch grid cannot
# serve: five B.Cu panel-signal lanes run east-west 1.0 mm apart directly
# north of them, and by the time the stitching pass runs there is no legal
# via site within 6 mm - a return current that has to travel 6 mm across the
# pour before it reaches In1. A via beside the pad is worth more than a
# straight lane, so these two are placed BEFORE routing and the lanes go
# round them. 0.55 mm off the pad edge: never IN an SMD pad (see the router's
# PAD_VIA_GAP note), and same-net, so no clearance rule applies.
RAIL_GND_VIA_Y = 31.8
RAIL_X = {24: 32.11, 23: 34.51, 22: 36.91, 21: 39.31, 20: 41.71, 18: 44.11}

# The six panel SIGNALS have the same problem from the other end: they all
# leave northwards through the 7.5 mm gate between the reservoir-cap row and
# D3, and a tail that stops at the fan's own y is walled in by its neighbours
# the moment one of them turns west. So they are carried by hand clear of the
# congested band too, before the router is asked for anything.
# ...and staggered in depth, deepest for the contact with furthest to go:
# every one of them ends up heading west to U1, so the EASTERNMOST has to
# cross over all the others and must therefore turn above them.
# SPI_SCK and SPI_MOSI (13, 14) are carried further still: they are the two
# with a J3 branch as well as a U1 branch, so they need room to leave the
# pack in BOTH directions without crossing it.
SIG = {14: (45.31, 14.0), 13: (46.71, 17.0), 12: (48.11, 29.6),
       11: (49.51, 28.4), 10: (50.91, 27.2), 9: (52.31, 26.0)}
C10_AT = (57.31, 35.0)         # VSH2 sits on its own tail, east of the fan

# --- power zone ------------------------------------------------------------
# The chain is J1 -> F1 -> U2 -> L1, laid out west to east in that order so
# no rail doubles back: F1 sits in the 2.8 mm slot between J1's courtyard and
# U2's, its +5 V pad 1.2 mm from U2 pin 5 (EN, tied to VIN). The input caps
# chain EAST off the IC (C3 100n, C1 22u, C2 10u) on one B.Cu spine per rail,
# so the switching loop C3-U2.3-U2.1-C3.2 is 2.4 mm around. SW leaves U2 pin 2
# eastward on B.Cu only - pin 3 blocks the straight line south to L1, and
# going over the top on F.Cu (as the first draft did) puts the switch node on
# the panel side.
J1_AT = (48.31, 64.43)         # USB-C, mouth flush with the bottom edge
# --- the USB differential pair, drawn by hand ------------------------------
# The maze router has no length tuning, so it cannot honour the contract's
# "same length +-1 mm": left to itself it produced DP 46.12 / DN 41.52 mm,
# 4.59 mm apart. The corridor below is therefore drawn pad-to-pad, before any
# other net is routed (so the router treats it as an obstacle and keeps out),
# and it comes out matched to a rounding error BY CONSTRUCTION rather than by
# tuning:
#
#   * both ends leave/enter travelling EAST with the pair stacked in y, and
#     the pair keeps a constant USB_S centre spacing the whole way, so the
#     two tracks are exact offsets of one centre line;
#   * every corner is a right angle, and at a right-angle corner the outer
#     track gains exactly 2*USB_S. The corridor turns south, east, south,
#     east - two corners with DN outside, two with DP outside - so the four
#     cancel in pairs;
#   * U1's pads are USB_S apart, so no taper is needed at that end; U3's are
#     1.9 mm apart, so the last hop is a SYMMETRIC 45 deg flare about the
#     pair's centre line, which adds the same length to both.
#
# The route: east out of U1's comb, south down the open lane west of the
# reservoir-cap row, east under C11/C12, then south into the slot between R2
# and U3. R2 moved 1.2 mm west to make that slot wide enough for the pair AND
# for U3 pin 5's +5V via, which has nowhere else to go: pins 4/5/6 are 0.35 mm
# apart, so pin 5's only escape is west, and every via site east of x = 38 is
# inside a pad's via keep-out.
USB_S = 0.8                    # pair centre-to-centre spacing
USB_LANE1 = 25.2               # DP (west track) x, leaving U1 southward
USB_BAND = 54.1                # DN (north track) y, the east-west leg
USB_LANE2 = 36.0               # DP (west track) x, dropping into U3
USB_FLARE = 0.55               # symmetric spread onto U3's 1.9 mm pitch
R2_AT = (34.8, 57.0)           # CC2 - west of the USB slot, see above
U3_5V_VIA = (37.75, 57.0)      # U3 pin 5's only way into the In2 5 V island
BUCK = (58.5, 60.5)            # U2
C3_AT = (61.5, 60.5)           # VIN 100n, upright, straddling the SW run
L1_AT = (64.7, 60.5)           # inductor in line with pin 2, due east
SW_TAP = 57.0                  # C4's SW leg runs over the top to L1
GND_TAP = (61.5, 57.8)         # the buck's GND island reaches In1 here
F1_AT = (55.5, 57.0)           # polyfuse, in the band north of J1
C4_AT = (59.2, 57.9)           # bootstrap cap, across the top of U2
F1_5V = 56.2                   # the fuse's +5V leg, west of U2's pad field
# In2 5 V island, an L: the block round F1/U2/the bulk caps, plus a strip
# running WEST along the band north of J1 to reach U3's +5V pin. U3 is 16 mm
# from the buck with J1's whole break-out fan in between, and the strip turns
# that haul into one via beside the pad. It stops at x=65 (L1's +3V3 pad is
# at 65.5..66.7 and has to reach the 3V3 pour) and no +3V3 pad falls inside.
ISLAND = (53.8, 54.5, 65.0, 63.0)
ISLAND_W = (36.0, 55.3, 65.0, 58.6)

# --- UART header -----------------------------------------------------------
J4_AT = (12.0, 52.0)           # UART0 header, clear of the WiFi strip

# --- button strip (front face) ---------------------------------------------
# J1's courtyard (x 42.99..53.63) cuts the strip in two. The buttons get the
# left half and the LED the right, each centred in its own half, so the face
# reads as symmetric about the USB-C axis instead of trailing off. A
# SW_PUSH_6mm's visible centre is its origin + (3.25, 2.25), which is what is
# spaced evenly here - spacing the ORIGINS leaves the row 8 mm off centre.
BTN_Y = 60.65                  # SW_PUSH_6mm origin row (pad 1)
# H3's screw courtyard eats x < 6.45 and J1's starts at 42.99, so the three
# are centred in what is actually left rather than in the nominal half-strip
BTN_MID = [11.72, 24.72, 37.72]                 # button centres
BTN_X = [x - 3.25 for x in BTN_MID]             # SW3 SW4 SW5 origins
LED1_AT = (75.1, 62.9)         # mirror of the button row, right of J1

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
    # test pads on the north edge: at y=20 they stood across the only
    # corridor the panel signals have between TP4 and the charge pump, and
    # a probe pad is the one thing on the board that can afford a long stub
    TP1 = part("TP1", (20.0, 5.0))
    TP2 = part("TP2", (23.0, 5.0))
    TP3 = part("TP3", (26.0, 5.0))
    TP4 = part("TP4", (29.0, 5.0))
    # UART0 header: OUT of the WiFi strip (x 0..8 belongs to U1, and pad 1 at
    # x=4 sat 5.6 mm off the antenna keep-out). Parked instead in the open
    # ground south of U1, where the two UART pins are a 5 mm hop off U1's own
    # south fan; the alternative empty region (x 56..96) would have shipped
    # both signals 50 mm across the board to save nothing.
    J4 = part("J4", J4_AT, 90)            # UART0 header, south of U1

    # --- NFC ---------------------------------------------------------------
    J3 = part("J3", J3_AT)
    C23 = part("C23", (71.0, 15.0), 90)
    C24 = part("C24", (71.0, 19.0), 90)
    R9 = part("R9", (73.0, 34.8), 90)     # NFC_IRQ pull-up, at J3 pin 7

    # --- EPD panel connector + SSD1677 boost stage -------------------------
    # 0.5 mm pitch: the 0.2 mm pad gap is the connector's, not ours, so the
    # HV netclass clearance cannot apply between J2's own pads
    J2 = part("J2", J2_AT, J2_ROT, pad_clearance=0.1)
    # the charge pump, laid out along the current path and nothing else:
    # +3V3 -> L2 -> (switch node) -> Q1 to ground, D3 pumping PREVGH north of
    # the L2/Q1 axis and C22/D1/D2 pumping PREVGL south of it. D3 is
    # deliberately OFF that axis: on it, it stands between L2 and Q1 and the
    # switch node has to dogleg 9.5 mm around it for a 5.2 mm hop.
    L2 = part("L2", BOOST, 180)                    # pad 2 (switch node) east
    Q1 = part("Q1", (BOOST[0] + 5.0, BOOST[1]))    # pad 3 (drain) west
    R8 = part("R8", (BOOST[0] + 8.5, BOOST[1] + 0.65), 180)   # RESE, Kelvin
    R7 = part("R7", (BOOST[0] + 8.5, BOOST[1] - 2.2), 180)    # GDR pull-down
    D3 = part("D3", (BOOST[0], BOOST[1] + 4.0), 180)   # cathode west, to C21
    C16 = part("C16", (BOOST[0] - 4.5, BOOST[1] - 4.0))    # PREVGH, at D3
    C22 = part("C22", (BOOST[0] + 2.5, BOOST[1] - 5.0), 90)   # flying cap
    D1 = part("D1", (BOOST[0] - 3.0, BOOST[1] - 7.0))      # -> PREVGL, west
    D2 = part("D2", (BOOST[0] + 2.5, BOOST[1] - 9.0))      # clamp to GND
    C10 = part("C10", C10_AT, 270)        # VSH2, standing on its own tail
    # the reservoir caps, one per rail, in a row on top of the second spread
    C19 = part("C19", (RAIL_X[24], RAIL_Y), 270)   # VCOM
    C18 = part("C18", (RAIL_X[23], RAIL_Y), 270)   # PREVGL
    C17 = part("C17", (RAIL_X[22], RAIL_Y), 270)   # VSL
    C21 = part("C21", (RAIL_X[21], RAIL_Y), 270)   # PREVGH
    C15 = part("C15", (RAIL_X[20], RAIL_Y), 270)   # VSH1
    C14 = part("C14", (RAIL_X[18], RAIL_Y), 270)   # VDDD
    C11 = part("C11", (33.0, 51.5))       # 3V3 at the panel
    C12 = part("C12", (33.0, 49.0))

    # --- power -------------------------------------------------------------
    J1 = part("J1", J1_AT)
    F1 = part("F1", F1_AT, 180)           # VBUS pad west, +5V east
    R12 = part("R12", (69.0, 65.5), 180)  # LED series: pad 1 west,
                                          # so the two nets do not cross
    # The TVS belongs at the connector, not 12 mm away: the whole point of a
    # USBLC6 is that the transient sees it before it sees any track. The only
    # gap left for it is the 4.1 mm band between J2's courtyard and J1's, west
    # of J1's break-out fan - hence 40.5, which puts its D+/D- pads ~7 mm of
    # track from the contacts and keeps USB_DP/DN heading west towards U1
    # instead of doubling back across the fan.
    R2 = part("R2", R2_AT, 270)           # CC2, clear of U3 pin 5
    U3 = part("U3", (40.5, 57.0))         # USBLC6, stubs off D+/D-
    R1 = part("R1", (58.5, 55.8))         # CC1, east of VBUS' slot
    C4 = part("C4", C4_AT)                # VBST, pad 2 (VBST) at U2 pin 6
    U2 = part("U2", BUCK)
    C3 = part("C3", C3_AT, 270)           # VIN 100n, the hot loop
    C1 = part("C1", (62.0, 55.0), 270)    # VIN 22u, bulk - island via, not
    C2 = part("C2", (64.5, 55.0), 270)    # VIN 10u,  a spine off the 100n
    L1 = part("L1", L1_AT)
    R3 = part("R3", (54.8, 64.0), 270)
    R4 = part("R4", (54.8, 66.5), 270)
    C5 = part("C5", (BUCK[0] + 5.0, BUCK[1] + 5.0), 270)
    C6 = part("C6", (BUCK[0] + 7.5, BUCK[1] + 5.0), 270)

    # --- buzzer ------------------------------------------------------------
    R10 = part("R10", (71.0, 58.0), 270)
    R11 = part("R11", (71.0, 60.5), 270)
    Q2 = part("Q2", (74.5, 59.0))
    D4 = part("D4", (74.5, 65.2))
    BZ1 = part("BZ1", (87.5, 62.0))

    # --- front face --------------------------------------------------------
    SW3 = part("SW3", (BTN_X[0], BTN_Y), side="front")
    SW4 = part("SW4", (BTN_X[1], BTN_Y), side="front")
    SW5 = part("SW5", (BTN_X[2], BTN_Y), side="front")
    LED1 = part("LED1", LED1_AT, side="front")
    C25 = part("C25", (BTN_MID[0], BTN_Y + 2.25))
    C26 = part("C26", (BTN_MID[1], BTN_Y + 2.25))
    C27 = part("C27", (BTN_MID[2], BTN_Y + 2.25))

    # ------------------------------------------------------------ silkscreen
    # Not every part - a legend nobody can read is worse than none. What
    # earns silk is what a human has to identify with the board in their
    # hand: everything hand-soldered, every connector, and the two ICs you
    # would want to confirm before powering it up. Everything else keeps its
    # designator on the Fab layer, where the assembler's drawing wants it.
    # Offsets are BOARD-relative and hand-picked to land on bare laminate:
    # silk_over_copper and silk_overlap are warnings, and check.sh fails on
    # warnings, so a legend that drifts onto a pad breaks the build.
    for ref, dx, dy in (
            (SW3, 3.25, -2.8), (SW4, 3.25, -2.8), (SW5, 3.25, -2.8),
            (LED1, 0.0, -2.2),
            (J1, 0.0, -6.6), (J2, 0.0, -3.6), (J3, 0.0, -10.5),
            (J4, 0.0, -2.6), (BZ1, -3.8, -7.4),
            (U1, 0.0, -8.4), (U2, 0.0, 2.6), (U3, -3.5, 2.3),
            (F1, 0.0, -1.7), (L1, 0.0, 3.0), (L2, 0.0, -2.6),
            (TP1, 0.0, 1.9), (TP2, 0.0, 1.9), (TP3, 0.0, 1.9),
            (TP4, 0.0, 1.9)):
        ref.silk_ref(dx, dy)

    # the board's own name, in the one strip a user ever looks at
    B.text("epaper-node  rev A", (74.0, 67.4), "F.SilkS", size=1.2,
           thickness=0.2)

    # ------------------------------------------------------------- keep-outs
    # NFC: nothing on any layer under the PN532's coil - the full rectangle,
    # unnotched. J3 sits west of it (see the FLOORPLAN note), so nothing has
    # to reach in.
    x0, y0, x1, y1 = NFC
    B.keepout(kpcb.CU_LAYERS,
              [(x0, y0), (x1, y0), (x1, y1), (x0, y1)],
              "NFC coil keep-out (all layers)")
    # M2 mounting holes: an M2 pan head is 3.8 mm across and a washer more,
    # and the pours came to 0.25 mm of the drill on both faces - i.e. the
    # head sat on live copper. 4.5 mm of clear board around each hole, all
    # layers. H1/H2 are under the glass: their heads can only be on the BACK
    # face, so use a countersink or a standoff on the front side there.
    for i, (hx, hy) in enumerate(HOLES):
        B.keepout(kpcb.CU_LAYERS,
                  [(round(hx + HOLE_KEEPOUT * math.cos(math.radians(a)), 4),
                    round(hy + HOLE_KEEPOUT * math.sin(math.radians(a)), 4))
                   for a in range(0, 360, 30)],
                  "H%d screw-head keep-out" % (i + 1), pads="allowed")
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
    # connect="pth": SMD pads keep a solid connection (they are reflowed, and
    # the buck/boost want the copper), but every THROUGH-HOLE pad gets thermal
    # spokes. The THT parts here - SW3/4/5, J4, BZ1, J3, J1's shield legs -
    # are hand-soldered, and a pad bonded solid to a 5808 mm2 In1 plane plus
    # both outer pours at once cannot be brought to reflow with an iron.
    # min_resolved_spokes=2 + starved_thermal=error keep the spokes honest.
    ALL = [(0, 0), (BW, 0), (BW, BH), (0, BH)]
    ix0, iy0, ix1, iy1 = ISLAND
    wx0, wy0, wx1, wy1 = ISLAND_W
    B.zone("GND", ["In1.Cu"], ALL, name="GND plane", connect="pth")
    B.zone("GND", ["F.Cu"], ALL, name="GND pour front", connect="pth")
    B.zone("GND", ["B.Cu"], ALL, name="GND pour back", connect="pth")
    B.zone("+3V3", ["In2.Cu"], ALL, name="3V3 pour", connect="pth")
    B.zone("+5V", ["In2.Cu"],
           [(wx0, wy0), (wx1, wy0), (ix1, iy1), (ix0, iy1), (ix0, wy1),
            (wx0, wy1)],
           name="5V island", priority=1, connect="pth")

    def in_island(x, y, m=0.0):
        return ((ix0 - m <= x <= ix1 + m and iy0 - m <= y <= iy1 + m)
                or (wx0 - m <= x <= wx1 + m and wy0 - m <= y <= wy1 + m))

    def on_3v3(x, y):
        return not in_island(x, y, 0.8)

    # ========================================================================
    # routing
    # ========================================================================
    R = kpcb.Router(B, BW, BH, grid=0.25, clearance=0.25, track=0.2)

    def rt(net, pts, layer="B.Cu", w=TRACK["sig"], chunk=0.3):
        # hand-drawn break-out copper: trimmable, the router's is not
        B.track(net, pts, layer, w, chunk=chunk, trimmable=True)
        R.add_track(net, pts, layer, w)

    def hand(net, pts, layer="B.Cu", w=TRACK["sig"]):
        """copper drawn deliberately, pad to pad - never trimmed"""
        B.track(net, pts, layer, w)
        R.add_track(net, pts, layer, w)

    def pin(fp, net):
        pads = [p for p, n in NETS[fp.ref].items() if n == net]
        assert pads, "%s has no pad on %s" % (fp.ref, net)
        return fp.pad(sorted(pads)[0])

    # keep-outs are hard blocks for the router too
    R.hard_rect([kpcb.FCU, kpcb.BCU], NFC[0], NFC[1], NFC[2], NFC[3], r=0.4)
    R.hard_rect([kpcb.FCU, kpcb.BCU], -2.0, 22.0, 6.4, 38.0, r=0.4)  # antenna
    for hx, hy in HOLES:                                     # screw heads
        R.hard_rect([kpcb.FCU, kpcb.BCU], hx - HOLE_KEEPOUT, hy - HOLE_KEEPOUT,
                    hx + HOLE_KEEPOUT, hy + HOLE_KEEPOUT, r=0.3)

    for fp in B.footprints:
        R.add_footprint(fp)

    # ---------------------------------------------------------- break-outs
    # fine-pitch pads: a straight stub out of every pad, so the 0.25 mm
    # router grid has somewhere legal to start
    # U1: a diagonal fan off each edge, 0.8 -> 1.2 mm pitch. A plain
    # straight stub leaves the pads in a comb whose teeth the first net
    # routed out of it seals for all the others.
    def u1_fan(pads_, axis, base, out, spread, step=0.9, skip=()):
        # the tail ends are staggered as well as spread: if they all ended
        # on one line, the first net routed away from the comb would wall
        # off every other tooth.
        used = [q for q in pads_
                if NETS["U1"].get(q, "") not in (None, "", "GND", "+3V3")
                and not NETS["U1"][q].startswith("unconnected")]
        for k, pad in enumerate(used):
            # a skipped pad still counts for k: the stagger is what keeps the
            # comb's teeth from sealing each other, and re-indexing it would
            # move every other tooth on the edge.
            if pad in skip:
                continue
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
           "x", 30.0, 21.0, 1.5, skip=("17", "18"))           # east
    # 17/18 are USB_DN/USB_DP: they leave in the hand-drawn coupled corridor
    # below instead of on a fan tooth, so the router never sees them.
    for k, pad in enumerate(("1", "2", "3", "4", "5", "6", "7")):  # J3
        p = J3.pad(pad)                          # staggered, same as U1's
        rt(NETS["J3"][pad], [p, (J3_FAN_X - 0.9 * min(k, 6 - k), p[1])])
    for k, pad in enumerate(("1", "2", "3", "4")):             # J4
        p = J4.pad(pad)
        rt(NETS["J4"][pad], [p, (p[0], J4_AT[1] - 1.6 - 0.9 * min(k, 3 - k))])

    # J1: stub every used contact north, then a 0.5 -> 1.0 mm fan. The fan is
    # what lets the D+/D- pair un-interleave: A6/B6 and A7/B7 alternate on
    # the receptacle, and at 0.5 mm pitch there is no room for the crossover.
    # widths follow the contact: VBUS lands on 0.6 mm-wide pads and carries
    # the whole 500 mA the fuse allows, so it gets 0.4; CC and D+/D- land on
    # 0.3 mm pads and get 0.2. Nothing here needs to be 0.15.
    J1FAN = ["A9", "B5", "B6", "A7", "A6", "B7", "A5", "A4"]
    J1X = {}
    for k, pad in enumerate(J1FAN):
        net = NETS["J1"][pad]
        w = TRACK["pwr"] if net == "VBUS" else TRACK["usb"]
        x0 = J1.pad(pad)[0]
        x1 = round(48.31 + (k - 3.5) * 1.4, 4)
        y1 = round(56.95 - 0.5 * abs(k - 3.5), 4)
        J1X[pad] = x1
        rt(net, [J1.pad(pad), (x0, 59.4), (x1, y1)], w=w)
        if pad not in ("B6", "A6"):
            rt(net, [(x1, y1), (x1, y1 - 0.5 - 0.7 * (k % 2))], w=w)
    # J1's GND contacts (A1/A12/B1/B12) and the shield tabs just sit in the
    # B.Cu pour, so they get no tail at all.
    # D+ : A6 and B6 straddle A7, so the pair un-interleaves through F.Cu
    for pad in ("B6", "A6"):
        xv = J1X[pad]
        rt("Net-(J1-D+-PadA6)", [(xv, 56.2), (xv, 55.0)], w=TRACK["usb"])
        B.via("Net-(J1-D+-PadA6)", (xv, 55.0))
        R.add_via("Net-(J1-D+-PadA6)", (xv, 55.0))
    rt("Net-(J1-D+-PadA6)", [(J1X["B6"], 55.0), (J1X["A6"], 55.0)],
       layer="F.Cu")

    # ------------------------------------------- the USB pair, drawn by hand
    # Why by hand, and why it comes out matched: see the USB_* block in
    # FLOORPLAN. Nothing here is tuned - the four right-angle corners cancel
    # in pairs and the flare is symmetric, so the two nets are the same
    # length exactly. All B.Cu, no via, straight over the solid In1 plane.
    def usb_pair():
        s = USB_S
        dn_y, dp_y = USB_BAND, USB_BAND + s          # east-west leg: DN north
        dp_x1, dn_x1 = USB_LANE1, USB_LANE1 + s      # leg out of U1: DP west
        dp_x2, dn_x2 = USB_LANE2, USB_LANE2 + s      # leg into U3:   DP west
        p4, p6 = U3.pad("4"), U3.pad("6")            # DP south, DN north
        yc = (p4[1] + p6[1]) / 2.0                   # U3's pin-5 axis
        assert abs((p4[1] - yc) - (s / 2 + USB_FLARE)) < 1e-9, "flare != 45 deg"
        pair = {
            "USB_DP": [U1.pad("18"), (17.4, 30.0), (dp_x1, 30.0),
                       (dp_x1, dp_y), (dp_x2, dp_y), (dp_x2, yc + s / 2),
                       (dp_x2 + USB_FLARE, p4[1]), p4],
            "USB_DN": [U1.pad("17"), (17.4, 29.2), (dn_x1, 29.2),
                       (dn_x1, dn_y), (dn_x2, dn_y), (dn_x2, yc - s / 2),
                       (dn_x2 + USB_FLARE, p6[1]), p6],
        }
        for net, pts in pair.items():
            hand(net, pts, w=TRACK["usb"])
        return {n: sum(math.dist(a, b) for a, b in zip(p, p[1:]))
                for n, p in pair.items()}

    USB_LEN = usb_pair()

    # U3 pin 5 (+5V) has exactly one escape and it is west: pins 4/5/6 are
    # 0.35 mm apart, so nothing leaves north or south, and every via site east
    # of x = 38 falls inside a pad's via keep-out. West, the pair leaves it a
    # 1.9 mm slot - roomy for a 0.6 mm via at the board's 0.15 mm clearance,
    # but the router rasterises with 0.25 mm plus outward grid rounding and
    # reads the slot as sealed. So the stub and its via are placed by hand.
    hand("+5V", [U3.pad("5"), U3_5V_VIA], w=TRACK["pwr"])
    B.via("+5V", U3_5V_VIA)
    R.add_via("+5V", U3_5V_VIA)

    # J2: 0.5 -> 1.0 mm fan, one diagonal per contact
    def fanx(i):
        return round(J2_AT[0] + (12.5 - i) * FAN_P, 4)

    # The fan is 8.6 mm deep on purpose: at 0.5 mm contact pitch the
    # diagonals only clear 0.25 mm (the HV netclass) if they stay under
    # ~37 degrees, and the ±16 V rails sit on adjacent contacts.
    # the reservoir cap that stands on each rail's own tail. Everything in
    # RAILCAP is finished copper the moment the fan is drawn - the router
    # never sees these seven nets.
    RAILCAP = {24: C19, 23: C18, 22: C17, 21: C21, 20: C15, 18: C14, 5: C10}
    for i in range(1, 25):
        net = NETS["J2"].get(str(i))
        if net is None or net.startswith("unconnected-"):
            continue
        p = J2.pad(str(i))
        pts = [p, (p[0], 47.6), (fanx(i), FAN_Y)]
        if i % 2 and i not in RAILCAP and i not in SIG:
            pts.append((fanx(i), FAN_Y - 1.4))   # stagger the tail ends: on
        rt(net, pts, w=TRACK["thin"])            # one line the first net out
                                                 # of the fan walls in the rest
    # second spread: 1.2 -> 2.4 mm pitch, straight onto the cap's rail pad
    for i, cap in RAILCAP.items():
        hand(NETS["J2"][str(i)], [(fanx(i), FAN_Y), cap.pad("1")],
             w=TRACK["hv"])
    # the two reservoir caps the stitch grid cannot reach afterwards - see
    # RAIL_GND_VIA_Y. Placed here, before a single signal is routed.
    for _cap in (C17, C18):
        _at = (_cap.pad("2")[0], RAIL_GND_VIA_Y)
        B.via("GND", _at)
        R.add_via("GND", _at)

    # ...and the signals, straight up through the gate into open board
    for i, (gx, gy) in SIG.items():   # trimmable: the router may well pick
        rt(NETS["J2"][str(i)], [(fanx(i), FAN_Y), (gx, gy)])   # a net up
                                                  # part-way along the lane

    # ---------------------------------------------------- the buck, by hand
    # The one loop on this board where the router's idea of "shortest" is the
    # wrong answer. All of it is B.Cu, none of it uses a via: a via in the SW
    # node's 1.4 MHz edge is 1 nH nobody asked for, and the panel side is
    # 0.21 mm away from In1 - a switch node up there radiates into the glass.
    #   SW    U2.2 -> east, past pin 3, then one straight drop to L1.2
    #   VBST  C4 sits across the top of the package, pin 6 is 1.7 mm away
    #   VIN   C3 stands upright east of the package with its two pads either
    #         side of the SW run, so the hot loop U2.3 - C3.1 - C3.2 - U2.1
    #         is 5 mm around; C1/C2 are bulk and reach +5V through the In2
    #         island rather than through a spine that would have to cross SW
    #   EN    tied to VIN through the package, not around it
    hand("Net-(U2-SW)", [U2.pad("2"), L1.pad("2")], w=0.25)
    hand("Net-(U2-SW)", [C4.pad("1"), (C4.pad("1")[0], SW_TAP),
                         (L1.pad("2")[0], SW_TAP), L1.pad("2")], w=0.3)
    hand("Net-(U2-VBST)", [C4.pad("2"), U2.pad("6")], w=0.3)
    hand("+5V", [U2.pad("3"), C3.pad("1")], w=0.4)
    # U2 pin 1, C3's ground pad and the scrap of B.Cu pour around them are
    # fenced in by the bootstrap leg, the SW run and C3 itself, and the
    # fence leaves nowhere a via can legally sit (every gap is under 1 mm,
    # and a via wants 0.55 mm of clear pad on each side). Left alone that
    # island floats: the buck's ground would reach In1 only the long way
    # round, through C3 and the input caps. So the ground is walked out of
    # the pen deliberately and dropped into the plane north of C3.
    hand("GND", [U2.pad("1"), C3.pad("2"), (C3.pad("2")[0], GND_TAP[1])],
         w=0.4)
    B.via("GND", GND_TAP)
    R.add_via("GND", GND_TAP)
    hand("+5V", [U2.pad("5"), U2.pad("3")], w=0.3)      # EN <- VIN, straight
    # +5V leaves F1's east pad, runs down the 0.5 mm slot west of U2's pad
    # field and turns into pin 5. A straight line from pad to pad instead
    # would cut the corner off U2 pin 6.
    hand("+5V", [F1.pad("2"), (F1_5V, F1_AT[1]), (F1_5V, BUCK[1]),
                 U2.pad("5")], w=0.4)

    # ------------------------------------------------- the charge pump, ditto
    # The switch node is one straight 0.4 mm run from L2 to Q1's drain with
    # C22 and D3 tapping it side-on; nothing about it crosses a layer.
    # RESE is the sense resistor for the pump's peak current, so it is a
    # KELVIN connection or it is nothing: full switch current through 5 mm of
    # 0.3 mm track and two vias (as the first draft had it) adds ~30 mohm in
    # series with a 1 ohm sense - a 3% error that moves with temperature.
    # R8 therefore sits 1.7 mm off Q1's source with one B.Cu segment between
    # them, and J2's own sense pin (contact 3) is routed to R8's terminal
    # rather than to Q1's pad.
    hand("Net-(D3-A)", [L2.pad("2"), Q1.pad("3")], w=0.4)
    hand("Net-(D3-A)", [C22.pad("2"), (C22.pad("2")[0], BOOST[1])], w=0.3)
    hand("Net-(D3-A)", [D3.pad("2"), (D3.pad("2")[0], BOOST[1])], w=0.3)
    hand("/RESE", [Q1.pad("2"), R8.pad("1")], w=TRACK["hv"])

    # feedback divider: U2 pin 4 has one way out (south - the EN link's
    # clearance halo owns the north side), and R3/R4 stack behind R3's own
    # body, so the tap runs down the 0.4 mm-wide slot between F1 and L1
    hand("Net-(U2-VFB)", [U2.pad("4"), (57.0, 63.0), (55.7, 63.49),
                          R3.pad("2")])
    hand("Net-(U2-VFB)", [(55.7, 63.49), (55.7, 67.01), R4.pad("1")])

    # ------------------------------------------------------------ the router
    UNROUTED = []

    def link(net, w=TRACK["sig"], vc=30):
        """join whatever copper this net already has into one island"""
        comps = R.components(net)
        planed = [(int(round(x / R.g)), int(round(y / R.g)))
                  for x, y in PLANED.get(net, ())]
        if planed:      # collapse every plane-connected island into one
            hit = [c for c in comps
                   if any((L, ix, iy) in c for ix, iy in planed
                          for L in (kpcb.FCU, kpcb.BCU))]
            if hit:
                comps = [max(hit, key=len)] + [c for c in comps if c not in hit]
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
    # a pad that reaches a plane is joined to every other pad on that plane;
    # the router only sees B.Cu/F.Cu, so remember them or link() will route
    # copper between two pads that are already one net through In2.
    PLANED = {"+5V": {U3_5V_VIA}}          # U3 pin 5, stitched by hand above

    for fp in B.footprints:
        for p in fp.padinfo:
            if (fp.ref, p["num"]) == ("U3", "5"):
                continue                   # already in the island, by hand
            if p["net"] == "+3V3":
                at = R.to_plane("+3V3", R.pad_cells(fp, "+3V3", p["num"]),
                                on_3v3, width=TRACK["pwr"])
                if at is None:
                    UNROUTED.append("+3V3@%s.%s" % (fp.ref, p["num"]))
                else:
                    PLANED.setdefault("+3V3", set()).add(at)
            elif p["net"] == "+5V" and in_island(*p["at"]):
                at = R.to_plane("+5V", R.pad_cells(fp, "+5V", p["num"]),
                                in_island, width=TRACK["pwr"])
                if at is None:
                    UNROUTED.append("+5V@%s.%s" % (fp.ref, p["num"]))
                else:
                    PLANED.setdefault("+5V", set()).add(at)

    # the USB-C neighbourhood first: it is the tightest place on the board,
    # so anything routed through it earlier would seal it
    link("VBUS", w=TRACK["pwr"])
    link("Net-(J1-CC1)")
    link("Net-(J1-CC2)")
    link("Net-(J1-D+-PadA6)")
    link("Net-(J1-D--PadA7)")
    # USB_DP/USB_DN are finished copper already (usb_pair above); the router
    # is never asked for them. Assert it rather than trust it: one component
    # per net means the hand-drawn corridor really does reach both pads.
    for _n in ("USB_DP", "USB_DN"):
        assert len(R.components(_n)) == 1, "%s is in %d pieces" % (
            _n, len(R.components(_n)))
    print("USB pair: DP %.4f mm, DN %.4f mm, delta %.4f mm"
          % (USB_LEN["USB_DP"], USB_LEN["USB_DN"],
             abs(USB_LEN["USB_DP"] - USB_LEN["USB_DN"])))
    assert abs(USB_LEN["USB_DP"] - USB_LEN["USB_DN"]) < 0.05

    # the buck loop, tight, then what is left of the 5 V chain
    for net in ("Net-(U2-SW)", "Net-(U2-VBST)", "Net-(U2-VFB)"):
        link(net, w=TRACK["pwr"] if net == "Net-(U2-SW)" else TRACK["sig"])
    link("+5V", w=TRACK["pwr"])
    link("Net-(BZ1--)", w=TRACK["pwr"])

    # SSD1677 charge pump: these leave the J2 fan, so they go before any
    # long haul that would otherwise seal the fan's escape
    for net in ("Net-(D3-A)", "Net-(D1-K)", "/GDR", "/RESE", "/VSH2",
                "/VDDD", "/VSH1", "/PREVGH", "/VSL", "/PREVGL", "/VCOM"):
        link(net, w=TRACK["hv"], vc=60)

    # alternate through the J2 fan-out: the tails with the long spurs come
    # out first, then the short ones use the room they left
    # Order is the whole game here. U1's two combs are the only way out of
    # the module and their teeth seal each other: whichever net leaves a
    # tooth last finds its neighbours' tracks across the mouth. So the nets
    # with the FURTHEST to travel (BUZZER and LED_STATUS cross the board;
    # NFC_* run to x=73) come out first, and the ones with a short hop to
    # J2's own fan go last, using whatever room is left.
    for net in ("BUZZER", "LED_STATUS", "NFC_CS", "NFC_IRQ",
                "EPD_BUSY", "UART0_TX", "UART0_RX", "EPD_RST", "EPD_DC",
                "EPD_CS", "/BOOT", "/EN", "SPI_MISO", "SPI_MOSI", "SPI_SCK",
                "BTN1", "BTN2", "BTN3"):
        link(net)

    for net in ("Net-(Q2-PadG)", "Net-(LED1-A)"):
        link(net)

    # GND: every pad sits in the B.Cu / F.Cu pour, and a pour is only as
    # good as its nearest via. B.Cu's neighbouring plane is In2 (3V3), so
    # the return current has to travel across the pour to a via before it
    # reaches In1 at all - a blind 4 mm grid left the buck's own GND pad
    # 3.6 mm from one, and left the little pour island inside the buck's
    # hand copper with no via at all, i.e. floating. So: one via beside
    # EVERY GND pad first (beside, never in - see PAD_VIA_GAP), then the
    # grid fills in whatever open board is left.
    def gnd_stitch(x, y, window=1.8):
        code = B.net("GND")
        if any(c == code and math.hypot(v[0] - x, v[1] - y) < window
               for c, v in B.vias):
            return                      # already served
        return R.stitch("GND", x, y, window=window)

    for w in (1.8, 3.2):        # second sweep for pads the routing boxed in
        for fp in B.footprints:
            for p in fp.padinfo:
                if p["net"] == "GND" and p["kind"] == "smd":
                    gnd_stitch(*p["at"], window=w)
        for fp in B.footprints:         # THT pads reach In1 on their spokes
            for p in fp.padinfo:        # anyway; this is for the outer pours
                if p["net"] == "GND" and p["kind"] != "smd":
                    gnd_stitch(*p["at"], window=max(w, 2.4))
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
    n += kpcb.collapse_slivers(B)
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
