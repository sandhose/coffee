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
from kpcb import Board, manh, rounded_rect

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
NFC = (76.0, 8.0, BW, 40.0)    # x0 y0 x1 y1 - coil sits over this
NFC_FEED = (76.0, 14.5, 88.5, 33.5)   # notch: J3's pads + its feed corridor
J3_AT = (86.31, 16.38)         # 1x07 stand-in, pin span centred on the zone

# --- EPD zone --------------------------------------------------------------
J2_AT = (48.31, 50.15)         # rot 180 -> contacts at y = 52.0, FPC from +y
J2_ROT = 180
BOOST = (26.0, 46.0)           # L2, the rest of the charge pump hangs off it

# --- power zone ------------------------------------------------------------
J1_AT = (48.31, 64.43)         # USB-C, mouth flush with the bottom edge
BUCK = (58.0, 60.0)            # U2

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
    C8 = part("C8", (V3X, 22.3))          # 100n, 1.8 mm from U1 pin 3
    C7 = part("C7", (V3X, 19.5))          # 10u bulk, straight above it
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
    C23 = part("C23", (73.0, 15.0), 90)
    C24 = part("C24", (73.0, 19.0), 90)
    R9 = part("R9", (73.0, 22.0), 90)     # NFC_IRQ pull-up

    # --- EPD panel connector + SSD1677 boost stage -------------------------
    # 0.5 mm pitch: the 0.2 mm pad gap is the connector's, not ours, so the
    # HV netclass clearance cannot apply between J2's own pads
    J2 = part("J2", J2_AT, J2_ROT, pad_clearance=0.1)
    L2 = part("L2", BOOST)
    Q1 = part("Q1", (BOOST[0] + 5.5, BOOST[1]))
    R8 = part("R8", (BOOST[0] + 10.0, BOOST[1] + 0.65))   # RESE sense
    R7 = part("R7", (BOOST[0] + 10.0, BOOST[1] - 2.0))    # GDR pull-down
    D3 = part("D3", (BOOST[0] + 4.0, BOOST[1] + 3.5))     # SW -> PREVGH
    C22 = part("C22", (BOOST[0] - 1.0, BOOST[1] + 4.0))   # flying cap
    D1 = part("D1", (BOOST[0] - 2.0, BOOST[1] - 3.5))
    D2 = part("D2", (BOOST[0] + 4.0, BOOST[1] - 3.5))
    C16 = part("C16", (BOOST[0] + 10.0, BOOST[1] - 4.5))  # PREVGH, at source
    C10 = part("C10", (BOOST[0] + 10.0, BOOST[1] + 4.0))  # VSH2
    C21 = part("C21", (60.5, 50.0))       # PREVGH, at the panel pin
    C18 = part("C18", (60.5, 47.0))       # PREVGL
    C15 = part("C15", (60.5, 44.0))       # VSH1
    C17 = part("C17", (65.0, 50.0))       # VSL
    C19 = part("C19", (65.0, 47.0))       # VCOM
    C14 = part("C14", (65.0, 44.0))       # VDDD
    C11 = part("C11", (69.0, 50.0))       # 3V3 at the panel
    C12 = part("C12", (69.0, 47.0))

    # --- power -------------------------------------------------------------
    J1 = part("J1", J1_AT)
    F1 = part("F1", (37.5, 57.5))
    R12 = part("R12", (43.0, 57.5))       # LED series
    R2 = part("R2", (45.0, 57.8), 90)     # CC2
    U3 = part("U3", (48.31, 57.0))        # USBLC6, stubs off D+/D-
    R1 = part("R1", (51.5, 57.8), 90)     # CC1
    C4 = part("C4", (54.2, 57.6), 180)    # VBST
    R3 = part("R3", (54.5, 61.0), 90)
    R4 = part("R4", (54.5, 63.5), 90)
    U2 = part("U2", BUCK)
    C3 = part("C3", (BUCK[0] + 3.2, BUCK[1]), 90)      # VIN 100n
    C1 = part("C1", (BUCK[0] + 5.6, BUCK[1]), 90)      # VIN 22u
    C2 = part("C2", (BUCK[0] + 8.0, BUCK[1]), 90)      # VIN 10u
    L1 = part("L1", (BUCK[0], BUCK[1] + 5.0))
    C5 = part("C5", (BUCK[0] + 4.5, BUCK[1] + 5.0), 90)
    C6 = part("C6", (BUCK[0] + 7.5, BUCK[1] + 5.0), 90)

    # --- buzzer ------------------------------------------------------------
    R10 = part("R10", (69.0, 58.0), 90)
    R11 = part("R11", (69.0, 60.5), 90)
    Q2 = part("Q2", (72.0, 59.0))
    D4 = part("D4", (72.0, 62.5))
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
    # NFC: nothing on any layer under the PN532's coil. The stand-in header
    # has to be reachable, so a corridor is notched out of the rectangle -
    # see the note in the report; the handover asks for both and they fight.
    x0, y0, x1, y1 = NFC
    fx0, fy0, fx1, fy1 = NFC_FEED
    B.keepout(kpcb.CU_LAYERS,
              [(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, fy1),
               (fx1, fy1), (fx1, fy0), (x0, fy0)],
              "NFC coil keep-out (all layers)")
    B.text("NFC zone - PN532 coil, no copper any layer", (86.0, 10.0),
           "Cmts.User", size=1.2)
    B.text("WiFi: ESP32-C6-MINI-1 antenna keep-out (in U1 footprint)",
           (26.0, 30.0), "Cmts.User", size=1.2)

if STAGE >= 3:
    # ========================================================================
    # planes.  In1 = solid GND, In2 = 3V3 pour + a 5V island over the power
    # zone, F.Cu / B.Cu = GND pours around the routing.
    # ========================================================================
    ALL = [(0, 0), (BW, 0), (BW, BH), (0, BH)]
    ISL = [(33.0, 56.0), (BW, 56.0), (BW, BH), (33.0, BH)]   # 5 V island
    ISL_VOID = [(32.6, 55.6), (BW, 55.6), (BW, BH), (32.6, BH)]
    B.zone("GND", ["In1.Cu"], ALL, name="GND plane")
    B.zone("GND", ["F.Cu"], ALL, name="GND pour front")
    B.zone("GND", ["B.Cu"], ALL, name="GND pour back")
    B.zone("+3V3", ["In2.Cu"],
           [(0, 0), (BW, 0), (BW, 55.6), (32.6, 55.6), (32.6, BH), (0, BH)],
           name="3V3 pour")
    B.zone("+5V", ["In2.Cu"], ISL, name="5V island", priority=1)

    # ========================================================================
    # routing
    # ========================================================================
    def rt(net, pts, layer="B.Cu", w=TRACK["sig"]):
        B.track(net, pts, layer, w)

    def drop(net, at, w=TRACK["sig"], frm=None, layers=("F.Cu", "B.Cu")):
        """via to the planes, with an optional stub from a pad"""
        if frm is not None:
            rt(net, [frm, at], w=w)
        B.via(net, at, layers=layers)

    # --- GND: pads sit in the B.Cu pour; stitch it to In1 near each cluster
    for p in [(6.0, 26.0), (6.0, 34.0), (12.0, 32.0), (18.5, 24.0),
              (24.0, 24.0), (30.0, 24.0), (35.5, 22.5), (44.5, 22.5),
              (20.0, 40.0), (33.0, 39.0), (40.0, 43.0), (57.0, 43.0),
              (64.0, 41.5), (70.5, 43.0), (74.5, 25.0), (76.0, 45.0),
              (44.0, 55.0), (52.0, 55.0), (58.0, 55.0), (36.0, 61.0),
              (48.31, 68.0), (56.0, 57.0), (61.0, 63.0), (68.0, 65.0),
              (76.0, 60.0), (80.0, 66.0), (12.0, 55.0), (25.0, 55.0),
              (8.0, 47.0), (18.0, 47.0), (66.0, 30.0), (55.0, 30.0),
              (44.0, 30.0), (33.0, 30.0), (22.0, 33.0), (63.0, 20.0),
              (55.0, 12.0), (30.0, 10.0), (14.0, 10.0), (85.0, 55.0),
              (91.0, 50.0), (86.0, 68.0), (66.0, 68.0), (24.0, 68.0),
              (5.0, 60.0), (5.0, 15.0), (52.0, 6.0), (72.0, 6.0)]:
        B.via("GND", p)

    # --- 3V3 / 5V: one via per pad, straight off the pad
    def rail(net, fp, pad, dx=0.0, dy=0.0, w=TRACK["pwr"]):
        p = fp.pad(pad)
        v = (round(p[0] + dx, 4), round(p[1] + dy, 4))
        rt(net, [p, v], w=w)
        B.via(net, v)

    for fp, pad, dx, dy in [
            (C8, "2", 0.9, 0), (C7, "2", 1.3, 0), (R5, "1", -1.0, 0),
            (C11, "1", 0, -1.6), (C12, "1", 0, -1.6),
            (C23, "1", 0, -1.6), (C24, "1", 0, -1.4),
            (R9, "1", 0, -1.2), (L2, "1", 1.4, 0), (TP3, "1", 0, -1.4),
            (L1, "2", -1.6, 0), (R3, "1", 0, -1.4), (J4, "1", 0, 1.6),
            (J3, "1", -2.0, 0), (J2, "15", 0, 1.9), (J2, "16", 0, 2.6)]:
        rail("+3V3", fp, pad, dx, dy)

    for fp, pad, dx, dy in [
            (F1, "2", 1.2, 0), (U3, "5", -1.4, 0), (U2, "3", 1.2, 0),
            (U2, "5", -1.4, 0), (C1, "1", 0, -1.6), (C2, "1", 0, -1.6),
            (C3, "1", 0, -1.4), (D4, "1", 1.4, 0), (BZ1, "1", 1.6, 0)]:
        rail("+5V", fp, pad, dx, dy)

    # --- USB-C -> USBLC6 -> module ----------------------------------------
    rt("VBUS", [J1.pad("A9"), (45.86, 58.6), (38.44, 58.6), F1.pad("1")],
       w=TRACK["pwr"])
    rt("VBUS", [J1.pad("A4"), (50.76, 59.0), (45.86, 59.0), J1.pad("A9")],
       w=TRACK["pwr"])
    rt("Net-(J1-CC1)", [J1.pad("A5"), (49.56, 59.3), (51.5, 58.5),
                        R1.pad("1")])
    rt("Net-(J1-CC2)", [J1.pad("B5"), (46.56, 59.3), (45.0, 58.5),
                        R2.pad("1")])
    # D+ : A6 and B6 straddle A7, so one of the pair hops to F.Cu
    rt("Net-(J1-D+-PadA6)", [J1.pad("A6"), (48.56, 59.2), (49.9, 58.4)])
    B.via("Net-(J1-D+-PadA6)", (49.9, 58.4))
    rt("Net-(J1-D+-PadA6)", [J1.pad("B6"), (47.56, 59.2), (46.9, 58.4)],
       layer="B.Cu")
    B.via("Net-(J1-D+-PadA6)", (46.9, 58.4))
    rt("Net-(J1-D+-PadA6)", [(46.9, 58.4), (49.9, 58.4)], layer="F.Cu")
    rt("Net-(J1-D+-PadA6)", [(49.9, 58.4), (49.9, 57.95), U3.pad("3")])
    rt("Net-(J1-D--PadA7)", [J1.pad("A7"), (48.06, 59.4), (48.6, 58.9),
                             (48.6, 56.6), (49.0, 56.2), U3.pad("1")])
    rt("Net-(J1-D--PadA7)", [J1.pad("B7"), (49.06, 59.4), (48.6, 58.9)])
    rt("USB_DP", [U3.pad("4"), (45.0, 57.95), (44.0, 54.0), (21.0, 54.0),
                  (18.0, 51.0), (18.0, 30.0), U1.pad("18")], w=TRACK["usb"])
    rt("USB_DN", [U3.pad("6"), (45.4, 56.05), (44.4, 53.6), (21.4, 53.6),
                  (18.4, 50.6), (18.4, 29.2), (17.0, 29.2), U1.pad("17")],
       w=TRACK["usb"])

    # --- buck --------------------------------------------------------------
    rt("Net-(U2-SW)", [U2.pad("2"), (60.6, 60.0), (60.6, 65.0), L1.pad("1")],
       w=TRACK["pwr"])
    rt("Net-(U2-SW)", [C4.pad("1"), (55.3, 58.0), (55.3, 62.0), (60.6, 62.0)],
       w=TRACK["sig"])
    rt("Net-(U2-VBST)", [U2.pad("6"), (56.4, 59.05), (56.4, 58.0),
                         C4.pad("2")])
    rt("Net-(U2-VFB)", [U2.pad("4"), (56.0, 60.95), (55.4, 61.0), R3.pad("2")])
    rt("Net-(U2-VFB)", [R3.pad("2"), (54.5, 62.4), R4.pad("1")])
    rt("+3V3", [L1.pad("2"), (55.0, 65.0), (55.0, 66.6), (60.0, 66.6),
                (61.0, 65.9), C5.pad("2")], w=TRACK["pwr"])
    rt("+3V3", [C5.pad("2"), (64.0, 66.6), C6.pad("2")], w=TRACK["pwr"])
    rt("+3V3", [R3.pad("1"), (54.5, 59.6), (55.0, 59.2), (55.0, 65.0)],
       w=TRACK["sig"])

    # --- buzzer ------------------------------------------------------------
    rt("Net-(Q2-PadG)", [R10.pad("2"), (69.0, 59.5), R11.pad("1")])
    rt("Net-(Q2-PadG)", [R11.pad("1"), (70.0, 59.5), (70.0, 61.05),
                         Q2.pad("1")])
    rt("Net-(BZ1--)", [Q2.pad("3"), (70.4, 62.5), D4.pad("2")], w=TRACK["pwr"])
    rt("Net-(BZ1--)", [D4.pad("2"), (70.4, 64.5), (79.9, 64.5), BZ1.pad("2")],
       w=TRACK["pwr"])

    # --- LED ---------------------------------------------------------------
    rt("Net-(LED1-A)", [R12.pad("2"), (41.0, 57.5), (41.0, 55.4),
                        (49.6, 55.4), (49.6, 58.4)])
    B.via("Net-(LED1-A)", (49.6, 58.4))
    rt("Net-(LED1-A)", [(49.6, 58.4), (49.6, 59.0), LED1.pad("2")],
       layer="F.Cu")

    # --- EN / BOOT ---------------------------------------------------------
    rt("/EN", [U1.pad("8"), (12.6, 21.4), (16.4, 21.4), (17.0, 20.9),
               R5.pad("2")])
    rt("/EN", [R5.pad("2"), (18.6, 20.0), (19.4, 20.0), C9.pad("1")])
    rt("/EN", [C9.pad("1"), (21.0, 21.4), (24.0, 21.4), (24.0, 20.0),
               SW1.pad("1")])
    rt("/EN", [SW1.pad("1"), (23.0, 20.0), (23.0, 18.2), (36.0, 18.2),
               TP1.pad("1")])
    rt("/BOOT", [U1.pad("23"), (17.6, 34.0), (17.6, 15.6), (18.0, 15.6),
                 R6.pad("2")])
    rt("/BOOT", [R6.pad("2"), (19.4, 17.0), (23.0, 17.0), (23.0, 20.0),
                 SW2.pad("1")])
    rt("/BOOT", [SW2.pad("1"), (33.4, 20.0), (34.0, 20.6), (34.0, 22.0),
                 (39.0, 22.0), TP2.pad("1")])

    # --- buttons -----------------------------------------------------------
    rt("BTN1", [U1.pad("12"), (16.9, 25.2), (16.9, 51.5), (11.0, 57.0),
                (11.0, 62.4), C25.pad("1")])
    rt("BTN1", [C25.pad("1"), (11.0, 60.15), SW3.pad("1")])
    rt("BTN2", [U1.pad("13"), (17.3, 26.0), (17.3, 51.9), (24.0, 57.6),
                (24.0, 62.4), C26.pad("1")])
    rt("BTN2", [C26.pad("1"), (24.0, 60.15), SW4.pad("1")])
    rt("BTN3", [U1.pad("6"), (11.0, 21.0), (12.0, 20.0), (12.0, 15.0),
                (15.4, 12.0), (15.4, 52.3), (37.0, 58.0), (37.0, 62.4),
                C27.pad("1")])
    rt("BTN3", [C27.pad("1"), (37.0, 60.15), SW5.pad("1")])

    # --- SPI + EPD control -------------------------------------------------
    rt("SPI_SCK", [U1.pad("15"), (19.0, 27.6), (19.0, 33.5), (74.0, 33.5),
                   (79.0, 30.0), (84.0, 30.0), (84.0, 21.46), J3.pad("3")])
    rt("SPI_SCK", [(30.0, 33.5), (30.0, 35.5), (44.0, 35.5), (48.56, 40.06),
                   (48.56, 53.8), (48.56, 52.0)])
    rt("SPI_MOSI", [U1.pad("16"), (19.4, 28.4), (19.4, 34.1), (74.4, 34.1),
                    (79.4, 30.6), (84.6, 30.6), (84.6, 26.54), J3.pad("5")])
    rt("SPI_MOSI", [(31.0, 34.1), (31.0, 36.1), (44.6, 36.1), (49.06, 40.56),
                    (49.06, 53.4), (49.06, 52.0)])
    rt("SPI_MISO", [U1.pad("5"), (10.2, 21.2), (11.4, 20.0), (11.4, 14.0),
                    (17.0, 11.0), (73.0, 11.0), (80.0, 17.0), (85.4, 17.0),
                    (85.4, 24.0), J3.pad("4")])
    rt("NFC_CS", [U1.pad("28"), (12.6, 38.0), (69.0, 38.0), (74.0, 33.0),
                  (81.0, 33.0), (83.4, 30.6), (83.4, 29.08), J3.pad("6")])
    rt("NFC_IRQ", [U1.pad("29"), (11.8, 38.6), (68.4, 38.6), (73.0, 34.0),
                   (73.0, 22.8), R9.pad("2")])
    rt("NFC_IRQ", [R9.pad("2"), (74.6, 23.0), (74.6, 31.62), J3.pad("7")])

    for pad, upad, chan in [("12", "24", 0.0), ("11", "25", 0.5),
                            ("10", "26", 1.0), ("9", "27", 1.5)]:
        p = J2.pad(pad)
        u = U1.pad(upad)
        y = 54.4 + chan
        rt("EPD_" + {"12": "CS", "11": "DC", "10": "RST",
                     "9": "BUSY"}[pad],
           [p, (p[0], y), (20.0 + chan, y), (16.2 + chan * 0.4, y - 4.0),
            (16.2 + chan * 0.4, u[1]), u])

    # --- UART --------------------------------------------------------------
    rt("UART0_TX", [U1.pad("31"), (10.2, 38.0), (9.08, 40.0), J4.pad("3")])
    rt("UART0_RX", [U1.pad("30"), (11.0, 39.0), (11.62, 41.0), J4.pad("4")])

    # --- SSD1677 boost stage ----------------------------------------------
    rt("/GDR", [J2.pad("2"), (43.06, 53.4), (38.6, 49.0), (33.4, 46.65),
                Q1.pad("1")], w=TRACK["hv"])
    rt("/GDR", [Q1.pad("1"), (34.0, 45.35), (34.0, 44.0), R7.pad("1")],
       w=TRACK["hv"])
    rt("/RESE", [J2.pad("3"), (43.56, 54.0), (39.2, 49.6), (34.6, 47.4),
                 (34.6, 46.65), R8.pad("1")], w=TRACK["hv"])
    rt("/RESE", [Q1.pad("2"), (33.6, 46.65), R8.pad("1")], w=TRACK["hv"])
    rt("Net-(D3-A)", [L2.pad("2"), (29.2, 46.0), Q1.pad("3")], w=TRACK["hv"])
    rt("Net-(D3-A)", [Q1.pad("3"), (30.0, 46.0), (28.0, 48.0),
                      (28.35, 49.5)], w=TRACK["hv"])
    rt("Net-(D3-A)", [(28.35, 49.5), (26.4, 50.0)], w=TRACK["hv"])
    rt("Net-(D1-K)", [C22.pad("1"), (26.6, 47.6), (26.6, 44.0), (25.65, 43.0),
                      D1.pad("1")], w=TRACK["hv"])
    rt("Net-(D1-K)", [D1.pad("1"), (27.0, 42.5), D2.pad("2")], w=TRACK["hv"])
    rt("/PREVGL", [D1.pad("2"), (21.0, 42.5), (21.0, 55.0), (53.56, 55.0),
                   (53.56, 52.0)], w=TRACK["hv"])
    rt("/PREVGL", [(53.56, 55.0), (59.0, 55.0), (59.0, 47.0), C18.pad("1")],
       w=TRACK["hv"])
    rt("/PREVGH", [D3.pad("1"), (33.2, 49.5), (33.2, 53.2), (52.56, 53.2),
                   (52.56, 52.0)], w=TRACK["hv"])
    rt("/PREVGH", [C16.pad("1"), (37.9, 41.5), (39.0, 42.6), (39.0, 53.2)],
       w=TRACK["hv"])
    rt("/PREVGH", [(52.56, 53.2), (58.0, 53.2), (58.0, 50.0), C21.pad("1")],
       w=TRACK["hv"])
    rt("/VSH2", [J2.pad("5"), (44.56, 54.6), (38.0, 54.6), (38.0, 51.6),
                 (36.95, 50.0)], w=TRACK["hv"])
    rt("/VSH1", [J2.pad("20"), (52.06, 55.6), (59.4, 55.6), (59.4, 44.0),
                 C15.pad("1")], w=TRACK["hv"])
    rt("/VSL", [J2.pad("22"), (53.06, 56.2), (60.0, 56.2), (63.0, 53.0),
                (63.0, 50.0), C17.pad("1")], w=TRACK["hv"])
    rt("/VCOM", [J2.pad("24"), (54.06, 56.8), (62.0, 56.8), (65.6, 53.2),
                 (65.6, 47.0), C19.pad("1")], w=TRACK["hv"])
    rt("/VDDD", [J2.pad("18"), (51.06, 54.9), (57.0, 54.9), (57.0, 43.0),
                 (63.6, 43.0), (63.6, 44.0), C14.pad("1")], w=TRACK["hv"])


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
