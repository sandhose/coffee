#!/usr/bin/env python3
"""Draw ../epaper-node/epaper-node.kicad_sch.

Emits KiCad 8 grammar, then canonicalises to KiCad 10's on-disk format via
`kicad-cli sch upgrade` so a GUI save of the result is a no-op. The sheet is
written from scratch on every run, so this file is the source of truth for
everything it draws.  See README.md before editing.

    ./gen_epaper_node.py        # every block
    ./gen_epaper_node.py 1      # block 1 only (power + USB-C)
"""
import copy
import hashlib
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ksym
from ksym import A, S, kid, kids, head, val, ser, place, pin_map, find_symbol

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)),
                   os.pardir, "epaper-node", "epaper-node.kicad_sch")
ROOT_UUID = "c67d29df-a5c7-4d45-befa-7a7052a9da05"
PROJECT = "epaper-node"

BLOCKS = int(sys.argv[1]) if len(sys.argv) > 1 else 4

# ---------------------------------------------------------------- uuid helper
_seen = set()


def uid(*parts):
    """Deterministic uuid from a key, so regenerating is stable."""
    key = "|".join(str(p) for p in parts)
    assert key not in _seen, "duplicate uuid key " + key
    _seen.add(key)
    h = hashlib.sha1(("epaper-node:" + key).encode()).hexdigest()
    return "%s-%s-4%s-8%s-%s" % (h[0:8], h[8:12], h[13:16], h[17:20], h[20:32])


# ---------------------------------------------------------- symbol flattening
V9_ONLY = {"duplicate_pin_numbers_are_jumpers", "in_pos_files", "embedded_fonts"}


def strip_v9(node):
    """Drop KiCad 9/10-only tokens and normalise property flags to v8 form."""
    if not isinstance(node, list):
        return node
    out = []
    for c in node:
        if isinstance(c, list):
            h = head(c)
            if h in V9_ONLY:
                continue
            if h == "show_name" and len(c) == 2 and val(c[1]) == "no":
                continue
            if h == "do_not_autoplace" and len(c) == 2 and val(c[1]) == "no":
                continue
            out.append(strip_v9(c))
        else:
            out.append(c)
    return out


def hoist_property_hide(prop):
    """v9 writes (property .. (hide yes) (effects ..)); v8 wants the hide
    inside (effects ..)."""
    hides = [c for c in prop[1:] if isinstance(c, list) and head(c) == "hide"]
    if not hides:
        return prop
    prop = [c for c in prop if not (isinstance(c, list) and head(c) == "hide")]
    eff = kid(prop, "effects")
    if eff is None:
        eff = [A("effects")]
        prop.append(eff)
    if kid(eff, "hide") is None:
        eff.append([A("hide"), A("yes")])
    return prop


def normalise_props(node):
    if not isinstance(node, list):
        return node
    out = []
    for c in node:
        if isinstance(c, list):
            if head(c) == "property":
                c = hoist_property_hide(c)
            out.append(normalise_props(c))
        else:
            out.append(c)
    return out


def embed(lib, name):
    """Return a lib_symbols entry named "lib:name", parents flattened in."""
    sym = copy.deepcopy(find_symbol(lib, name))
    ext = kid(sym, "extends")
    if ext is not None:
        parent = copy.deepcopy(find_symbol(lib, val(ext[1])))
        pname = val(parent[1])
        # keep the parent's flags/graphics/pins, override with child properties
        merged = [A("symbol"), S("%s:%s" % (lib, name))]
        childprops = {val(p[1]): p for p in kids(sym, "property")}
        for c in parent[2:]:
            if not isinstance(c, list):
                merged.append(c)
                continue
            h = head(c)
            if h == "property":
                pn = val(c[1])
                merged.append(childprops.pop(pn, c))
            elif h == "symbol":
                c = copy.deepcopy(c)
                c[1] = S(val(c[1]).replace(pname, name, 1))
                merged.append(c)
            else:
                merged.append(c)
        for p in childprops.values():
            merged.append(p)
        sym = merged
    else:
        sym = [A("symbol"), S("%s:%s" % (lib, name))] + sym[2:]
    return normalise_props(strip_v9(sym))


# ---------------------------------------------------------------- sheet items
lib_used = []       # ordered (lib, name)
items = []          # serialised top-level nodes


def use(lib, name):
    if (lib, name) not in lib_used:
        lib_used.append((lib, name))
    return "%s:%s" % (lib, name)


_syms = []          # placed instances, for the post-build geometry check


class Sym:
    """A placed symbol instance."""

    def __init__(self, ref, lib, name, at, rot=0, mirror=None, value=None,
                 footprint="", datasheet="", ref_off=(2.54, -1.27),
                 val_off=(2.54, 1.27), hide_ref=False, hide_val=False,
                 in_bom="yes", on_board="yes"):
        self.ref, self.lib, self.name = ref, lib, name
        self.at, self.rot, self.mirror = at, rot, mirror
        self.value = value if value is not None else name
        self.footprint = footprint
        self.datasheet = datasheet
        self.pins = pin_map(lib, name)
        lib_id = use(lib, name)

        n = [A("symbol"),
             [A("lib_id"), S(lib_id)],
             [A("at"), A(fm(at[0])), A(fm(at[1])), A(fm(rot))]]
        if mirror:
            n.append([A("mirror"), A(mirror)])
        n += [[A("unit"), A("1")],
              [A("exclude_from_sim"), A("no")],
              [A("in_bom"), A(in_bom)],
              [A("on_board"), A(on_board)],
              [A("dnp"), A("no")],
              [A("uuid"), S(uid("sym", ref))]]
        n.append(prop("Reference", ref, (at[0] + ref_off[0], at[1] + ref_off[1]),
                      hide=hide_ref))
        n.append(prop("Value", self.value, (at[0] + val_off[0], at[1] + val_off[1]),
                      hide=hide_val))
        n.append(prop("Footprint", footprint, at, hide=True))
        n.append(prop("Datasheet", datasheet, at, hide=True))
        n.append(prop("Description", "", at, hide=True))
        for pn in sorted(self.pins, key=lambda s: (len(s), s)):
            n.append([A("pin"), S(pn), [A("uuid"), S(uid("pin", ref, pn))]])
        n.append([A("instances"),
                  [A("project"), S(PROJECT),
                   [A("path"), S("/" + ROOT_UUID),
                    [A("reference"), S(ref)],
                    [A("unit"), A("1")]]]])
        items.append(n)
        _syms.append(self)

    def p(self, number):
        px, py, _ = self.pins[str(number)]
        return place(self.at, self.rot, self.mirror, (px, py))


def fm(x):
    return ksym.fmtnum(x)


def prop(name, value, at, hide=False, rot=0, justify=None):
    eff = [A("effects"), [A("font"), [A("size"), A("1.27"), A("1.27")]]]
    if justify:
        eff.append([A("justify")] + [A(j) for j in justify.split()])
    if hide:
        eff.append([A("hide"), A("yes")])
    return [A("property"), S(name), S(value),
            [A("at"), A(fm(at[0])), A(fm(at[1])), A(fm(rot))], eff]


_wires = []         # (p1, p2, tag) for the post-build geometry check


def wire(p1, p2, tag=None):
    assert p1 != p2, ("zero-length wire", p1)
    assert p1[0] == p2[0] or p1[1] == p2[1], ("diagonal wire", p1, p2)
    for p in (p1, p2):
        for c in p:
            assert abs(round(c / 1.27) * 1.27 - c) < 1e-6, ("off-grid", p)
    _wires.append((p1, p2, tag))
    items.append([A("wire"),
                  [A("pts"),
                   [A("xy"), A(fm(p1[0])), A(fm(p1[1]))],
                   [A("xy"), A(fm(p2[0])), A(fm(p2[1]))]],
                  [A("stroke"), [A("width"), A("0")], [A("type"), A("default")]],
                  [A("uuid"), S(uid("wire", p1, p2, tag))]])


def bus(pts, tag=None):
    for a, b in zip(pts, pts[1:]):
        wire(a, b, tag)


_juncts = []        # junction points, for the post-build geometry check


def junction(p, tag=None):
    _juncts.append(p)
    items.append([A("junction"),
                  [A("at"), A(fm(p[0])), A(fm(p[1]))],
                  [A("diameter"), A("0")],
                  [A("color"), A("0"), A("0"), A("0"), A("0")],
                  [A("uuid"), S(uid("jct", p, tag))]])


def nc(p, tag=None):
    items.append([A("no_connect"),
                  [A("at"), A(fm(p[0])), A(fm(p[1]))],
                  [A("uuid"), S(uid("nc", p, tag))]])


def glabel(name, p, rot=0):
    just = "left" if rot == 0 else "right"
    items.append([A("global_label"), S(name),
                  [A("shape"), A("bidirectional")],
                  [A("at"), A(fm(p[0])), A(fm(p[1])), A(fm(rot))],
                  [A("effects"),
                   [A("font"), [A("size"), A("1.27"), A("1.27")]],
                   [A("justify"), A(just)]],
                  [A("uuid"), S(uid("glbl", name, p))],
                  prop("Intersheetrefs", "${INTERSHEET_REFS}", (p[0], p[1]),
                       hide=True)])


def label(name, p, rot=0):
    items.append([A("label"), S(name),
                  [A("at"), A(fm(p[0])), A(fm(p[1])), A(fm(rot))],
                  [A("effects"),
                   [A("font"), [A("size"), A("1.27"), A("1.27")]],
                   [A("justify"), A("left"), A("bottom")]],
                  [A("uuid"), S(uid("lbl", name, p))]])


def text(s, p, size=1.27, bold=False):
    font = [A("font"), [A("size"), A(fm(size)), A(fm(size))]]
    if bold:
        font.append([A("bold"), A("yes")])
    eff = [A("effects"), font, [A("justify"), A("left"), A("bottom")]]
    items.append([A("text"), S(s),
                  [A("exclude_from_sim"), A("no")],
                  [A("at"), A(fm(p[0])), A(fm(p[1])), A("0")],
                  eff,
                  [A("uuid"), S(uid("text", s[:40], p))]])


_pwr_n = [0]


def pwr(kind, p, rot=0):
    """Place a power symbol (power:GND / power:+5V / ... / power:PWR_FLAG)."""
    _pwr_n[0] += 1
    ref = ("#FLG" if kind == "PWR_FLAG" else "#PWR") + "%02d" % _pwr_n[0]
    off = (0, 3.81) if kind == "GND" else (0, -3.81)
    return Sym(ref, "power", kind, p, rot=rot, value=kind,
               ref_off=(0, -6.35), val_off=off, hide_ref=True,
               hide_val=(kind == "PWR_FLAG"), in_bom="no", on_board="no")


# --------------------------------------------------------------- part helpers
def vpart(ref, lib, name, value, fp, x, ycenter, rot=0, datasheet=""):
    """Two-terminal Device symbol placed vertically: pins at ycenter -+ 3.81."""
    return Sym(ref, lib, name, (x, ycenter), rot=rot, value=value,
               footprint=fp, datasheet=datasheet,
               ref_off=(2.54, -1.905), val_off=(2.54, 1.905))


R_FP = "Resistor_SMD:R_0402_1005Metric"
C0603 = "Capacitor_SMD:C_0603_1608Metric"
C0805 = "Capacitor_SMD:C_0805_2012Metric"

# ============================================================================
# BLOCK 1 — USB-C input + power (5 V -> 3.3 V)
# ============================================================================
text("BLOCK 1 - USB-C INPUT + POWER (5 V -> 3.3 V)", (34.29, 54.61),
     size=2.54, bold=True)

J1 = Sym("J1", "Connector", "USB_C_Receptacle_USB2.0_16P", (44.45, 88.9),
         value="USB_C_Receptacle_USB2.0_16P",
         footprint="Connector_USB:USB_C_Receptacle_HRO_TYPE-C-31-M-12",
         ref_off=(-11.43, -26.67), val_off=(-11.43, -24.13))

# --- shell + signal ground
wire(J1.p("A1"), (44.45, 116.84), "j1gnd")
pwr("GND", (44.45, 116.84))
wire(J1.p("SH"), (36.83, 116.84), "j1shield")
pwr("GND", (36.83, 116.84))
text("SHIELD + GND tied at the connector (single-ground board).", (25.4, 143.51))

# --- unused sideband pins
nc(J1.p("A8"), "sbu1")
nc(J1.p("B8"), "sbu2")

# --- CC pulldowns: UFP, 5.1 k each to GND
R1 = vpart("R1", "Device", "R", "5.1k", R_FP, 78.74, 82.55)
wire(J1.p("A5"), R1.p(1), "cc1")
wire(R1.p(2), (78.74, 88.9), "cc1g")
pwr("GND", (78.74, 88.9))
R2 = vpart("R2", "Device", "R", "5.1k", R_FP, 69.85, 85.09)
wire(J1.p("B5"), R2.p(1), "cc2")
wire(R2.p(2), (69.85, 91.44), "cc2g")
pwr("GND", (69.85, 91.44))

# --- D+/D- : tie the A/B pin pairs at the connector, then through the ESD array
U3 = Sym("U3", "Power_Protection", "USBLC6-2SC6", (96.52, 101.6),
         value="USBLC6-2SC6", footprint="Package_TO_SOT_SMD:SOT-23-6",
         datasheet="https://www.st.com/resource/en/datasheet/usblc6-2.pdf",
         ref_off=(-13.97, -7.62), val_off=(-13.97, -5.08))
# D- (A7/B7) -> I/O1 (pins 1 <-> 6)
wire(J1.p("A7"), (64.77, 86.36), "dnA")
wire(J1.p("B7"), (64.77, 88.9), "dnB")
wire((64.77, 86.36), (64.77, 101.6), "dncol")
junction((64.77, 88.9), "dn")
wire((64.77, 101.6), U3.p(1), "dnin")
# D+ (A6/B6) -> I/O2 (pins 3 <-> 4)
wire(J1.p("A6"), (62.23, 91.44), "dpA")
wire(J1.p("B6"), (62.23, 93.98), "dpB")
wire((62.23, 91.44), (62.23, 104.14), "dpcol")
junction((62.23, 93.98), "dp")
wire((62.23, 104.14), U3.p(3), "dpin")
# protected side -> MCU
wire(U3.p(6), (114.3, 101.6), "dnout")
glabel("USB_DN", (114.3, 101.6), 0)
wire(U3.p(4), (114.3, 104.14), "dpout")
glabel("USB_DP", (114.3, 104.14), 0)
wire(U3.p(5), (96.52, 92.71), "u3vbus")
pwr("+5V", (96.52, 92.71))
wire(U3.p(2), (96.52, 113.03), "u3gnd")
pwr("GND", (96.52, 113.03))

# --- VBUS rail -> polyfuse -> +5V
wire(J1.p("A4"), (116.84, 73.66), "vbusrail")
junction((81.28, 73.66), "vbus_sym")
wire((81.28, 73.66), (81.28, 69.85), "vbusstub")
pwr("VBUS", (81.28, 69.85))
junction((92.71, 73.66), "vbus_flag")
wire((92.71, 73.66), (92.71, 69.85), "vbusflagstub")
pwr("PWR_FLAG", (92.71, 69.85))

F1 = vpart("F1", "Device", "Polyfuse", "500mA", "Fuse:Fuse_0805_2012Metric",
           116.84, 81.28)
wire((116.84, 73.66), F1.p(1), "fusein")
wire(F1.p(2), (116.84, 88.9), "fuseout")

wire((116.84, 88.9), (137.16, 88.9), "p5rail")
junction((123.19, 88.9), "p5sym")
wire((123.19, 88.9), (123.19, 85.09), "p5stub")
pwr("+5V", (123.19, 85.09))
wire((129.54, 88.9), (129.54, 85.09), "p5flagstub")
junction((129.54, 88.9), "p5flag")
pwr("PWR_FLAG", (129.54, 85.09))
C1 = vpart("C1", "Device", "C", "22uF", C0805, 137.16, 96.52)
wire((137.16, 88.9), C1.p(1), "c1top")
wire(C1.p(2), (137.16, 104.14), "c1gnd")
pwr("GND", (137.16, 104.14))
text("Polyfuse: 500 mA hold / 0805.\nLCSC part TBD (check hold+trip vs 5 V).",
     (110.49, 66.04))

# --- TPS563201 buck, 5 V -> 3.3 V (datasheet typical application)
U2 = Sym("U2", "Regulator_Switching", "TPS563201", (109.22, 152.4),
         value="TPS563201", footprint="Package_TO_SOT_SMD:SOT-23-6",
         datasheet="https://www.ti.com/lit/ds/symlink/tps563201.pdf",
         ref_off=(-10.16, -12.7), val_off=(-10.16, 12.7))

# input rail
wire((81.28, 149.86), U2.p(3), "vinrail")
junction((95.25, 149.86), "vin5v")
wire((95.25, 149.86), (95.25, 146.05), "vin5vstub")
pwr("+5V", (95.25, 146.05))
# EN tied to VIN (datasheet typical: always-on)
wire(U2.p(5), (92.71, 154.94), "enh")
wire((92.71, 154.94), (92.71, 149.86), "env")
junction((92.71, 149.86), "en")
C2 = vpart("C2", "Device", "C", "10uF", C0805, 87.63, 157.48)
junction((87.63, 149.86), "c2")
wire((87.63, 149.86), C2.p(1), "c2top")
wire(C2.p(2), (87.63, 165.1), "c2gnd")
pwr("GND", (87.63, 165.1))
C3 = vpart("C3", "Device", "C", "100nF", C0603, 81.28, 157.48)
wire((81.28, 149.86), C3.p(1), "c3top")
wire(C3.p(2), (81.28, 165.1), "c3gnd")
pwr("GND", (81.28, 165.1))
wire(U2.p(1), (109.22, 163.83), "u2gnd")
pwr("GND", (109.22, 163.83))

# bootstrap cap VBST -> SW
C4 = Sym("C4", "Device", "C", (127, 152.4), rot=270, value="100nF",
         footprint=C0603, ref_off=(0, -5.08), val_off=(0, 5.08))
wire(U2.p(6), C4.p(2), "vbst")
wire(C4.p(1), (134.62, 152.4), "vbst2")
wire((134.62, 152.4), (134.62, 149.86), "vbst3")
junction((134.62, 149.86), "vbst")

# SW -> inductor -> 3V3
wire(U2.p(2), (139.7, 149.86), "swrail")
L1 = vpart("L1", "Device", "L", "2.2uH", "Inductor_SMD:L_Taiyo-Yuden_NR-40xx",
           139.7, 144.78)
wire((139.7, 149.86), L1.p(2), "swl")

# 3V3 output rail
wire(L1.p(1), (177.8, 140.97), "v3rail")
C5 = vpart("C5", "Device", "C", "22uF", C0805, 146.05, 148.59)
junction((146.05, 140.97), "c5")
wire((146.05, 140.97), C5.p(1), "c5top")
wire(C5.p(2), (146.05, 156.21), "c5gnd")
pwr("GND", (146.05, 156.21))
C6 = vpart("C6", "Device", "C", "22uF", C0805, 152.4, 148.59)
junction((152.4, 140.97), "c6")
wire((152.4, 140.97), C6.p(1), "c6top")
wire(C6.p(2), (152.4, 156.21), "c6gnd")
pwr("GND", (152.4, 156.21))
junction((158.75, 140.97), "v3sym")
wire((158.75, 140.97), (158.75, 137.16), "v3stub")
pwr("+3V3", (158.75, 137.16))
junction((165.1, 140.97), "v3flag")
wire((165.1, 140.97), (165.1, 137.16), "v3flagstub")
pwr("PWR_FLAG", (165.1, 137.16))

# feedback divider: Vout = 0.768 * (1 + R3/R4) = 0.768 * (1 + 33.2k/10k) = 3.318 V
R3 = vpart("R3", "Device", "R", "33.2k", R_FP, 177.8, 146.05)
wire((177.8, 140.97), R3.p(1), "r3top")
wire(R3.p(2), (177.8, 163.83), "fbnode")
R4 = vpart("R4", "Device", "R", "10k", R_FP, 177.8, 167.64)
junction((177.8, 163.83), "fb")
wire(R4.p(2), (177.8, 175.26), "r4gnd")
pwr("GND", (177.8, 175.26))
wire((177.8, 163.83), (124.46, 163.83), "fbh")
wire((124.46, 163.83), (124.46, 154.94), "fbv")
wire((124.46, 154.94), U2.p(4), "fbin")
text("VFB = 0.768 V (typ).  Vout = 0.768 x (1 + R3/R4)\n"
     "     = 0.768 x (1 + 33.2k/10k) = 3.318 V", (60.96, 173.99))
text("L1 = 2.2 uH, >= 1.5 A sat.  (check DS: TPS563201\n"
     "580 kHz typ; footprint is a 4x4 mm shielded class)", (60.96, 182.88))

text("Blocks tie together by global label; ERC rule 'isolated_pin_label' is\n"
     "ACTIVE in epaper-node.kicad_pro - it is the check that catches a\n"
     "mistyped net name. Do not set it back to 'ignore'.",
     (25.4, 194.31))

# --- ground reference for ERC
pwr("PWR_FLAG", (36.83, 128.27))
wire((36.83, 128.27), (36.83, 132.08), "gndflag")
pwr("GND", (36.83, 132.08))

# ============================================================================
# BLOCK 2 — MCU core
# ============================================================================
if BLOCKS >= 2:
    text("BLOCK 2 - MCU CORE (ESP32-C6-MINI-1-N4)", (190.5, 54.61),
         size=2.54, bold=True)

    U1 = Sym("U1", "RF_Module", "ESP32-C6-MINI-1", (254, 114.3),
             value="ESP32-C6-MINI-1-N4",
             footprint="RF_Module:ESP32-C6-MINI-1",
             datasheet="https://www.espressif.com/sites/default/files/"
                       "documentation/esp32-c6-mini-1_mini-1u_datasheet_en.pdf",
             ref_off=(-16.51, -29.21), val_off=(-16.51, -26.67))

    # --- 3V3 supply + decoupling
    wire(U1.p(3), (254, 68.58), "u1v3")
    wire((254, 68.58), (294.64, 68.58), "v3decrail")
    pwr("+3V3", (294.64, 68.58))
    C7 = vpart("C7", "Device", "C", "10uF", C0805, 278.13, 76.2)
    junction((278.13, 68.58), "c7")
    wire((278.13, 68.58), C7.p(1), "c7top")
    wire(C7.p(2), (278.13, 83.82), "c7gnd")
    pwr("GND", (278.13, 83.82))
    C8 = vpart("C8", "Device", "C", "100nF", C0603, 288.29, 76.2)
    junction((288.29, 68.58), "c8")
    wire((288.29, 68.58), C8.p(1), "c8top")
    wire(C8.p(2), (288.29, 83.82), "c8gnd")
    pwr("GND", (288.29, 83.82))

    # --- module ground
    wire(U1.p(1), (254, 144.78), "u1gnd")
    pwr("GND", (254, 144.78))

    # --- EN: 10k pull-up, 1 uF, reset button, test point
    wire(U1.p(8), (182.88, 93.98), "enrail")
    R5 = vpart("R5", "Device", "R", "10k", R_FP, 215.9, 90.17)
    junction((215.9, 93.98), "r5")
    wire(R5.p(1), (215.9, 82.55), "r5top")
    pwr("+3V3", (215.9, 82.55))
    C9 = vpart("C9", "Device", "C", "1uF", C0603, 205.74, 101.6)
    junction((205.74, 93.98), "c9")
    wire((205.74, 93.98), C9.p(1), "c9top")
    wire(C9.p(2), (205.74, 109.22), "c9gnd")
    pwr("GND", (205.74, 109.22))
    SW1 = Sym("SW1", "Switch", "SW_Push", (195.58, 99.06), rot=270,
              value="RESET", footprint="Button_Switch_SMD:SW_SPST_B3U-1000P",
              ref_off=(-2.54, 0), val_off=(-6.35, 0))
    junction((195.58, 93.98), "sw1")
    wire(SW1.p(2), (195.58, 109.22), "sw1gnd")
    pwr("GND", (195.58, 109.22))
    label("EN", (210.82, 93.98))
    Sym("TP1", "Connector", "TestPoint", (182.88, 93.98), value="EN",
        footprint="TestPoint:TestPoint_Pad_1.5x1.5mm",
        ref_off=(2.54, -7.62), val_off=(2.54, -5.08))

    # --- GPIO9 / BOOT: 10k pull-up + button
    wire(U1.p(23), (182.88, 121.92), "bootrail")
    R6 = vpart("R6", "Device", "R", "10k", R_FP, 215.9, 118.11)
    junction((215.9, 121.92), "r6")
    wire(R6.p(1), (215.9, 110.49), "r6top")
    pwr("+3V3", (215.9, 110.49))
    SW2 = Sym("SW2", "Switch", "SW_Push", (195.58, 127), rot=270,
              value="BOOT", footprint="Button_Switch_SMD:SW_SPST_B3U-1000P",
              ref_off=(-2.54, 0), val_off=(-6.35, 0))
    junction((195.58, 121.92), "sw2")
    wire(SW2.p(2), (195.58, 137.16), "sw2gnd")
    pwr("GND", (195.58, 137.16))
    label("BOOT", (205.74, 121.92))
    Sym("TP2", "Connector", "TestPoint", (182.88, 121.92), value="BOOT",
        footprint="TestPoint:TestPoint_Pad_1.5x1.5mm",
        ref_off=(2.54, -7.62), val_off=(2.54, -5.08))

    # --- rail test points
    pwr("+3V3", (205.74, 149.86))
    wire((205.74, 149.86), (205.74, 153.67), "tp3")
    Sym("TP3", "Connector", "TestPoint", (205.74, 153.67), rot=180,
        value="+3V3", footprint="TestPoint:TestPoint_Pad_1.5x1.5mm",
        ref_off=(2.54, 7.62), val_off=(2.54, 5.08))
    Sym("TP4", "Connector", "TestPoint", (215.9, 149.86), value="GND",
        footprint="TestPoint:TestPoint_Pad_1.5x1.5mm",
        ref_off=(2.54, -7.62), val_off=(2.54, -5.08))
    wire((215.9, 149.86), (215.9, 153.67), "tp4")
    pwr("GND", (215.9, 153.67))
    text("Test pads (back side, flat): EN, BOOT/IO9, +3V3, GND",
         (190.5, 179.07))

    # --- left-side GPIO labels
    LEFT = [(12, "BTN1"), (13, "BTN2"), (5, "SPI_MISO"), (6, "BTN3"),
            (15, "SPI_SCK"), (16, "SPI_MOSI")]
    for pin, net in LEFT:
        p = U1.p(pin)
        wire(p, (232.41, p[1]), "l%s" % pin)
        glabel(net, (232.41, p[1]), 180)

    # --- right-side GPIO labels
    RIGHT = [(31, "UART0_TX"), (30, "UART0_RX"), (17, "USB_DN"), (18, "USB_DP"),
             (19, "BUZZER"), (20, "LED_STATUS"), (24, "EPD_CS"), (25, "EPD_DC"),
             (26, "EPD_RST"), (27, "EPD_BUSY"), (28, "NFC_CS"), (29, "NFC_IRQ")]
    for pin, net in RIGHT:
        p = U1.p(pin)
        wire(p, (275.59, p[1]), "r%s" % pin)
        glabel(net, (275.59, p[1]), 0)

    # --- everything else explicitly unused
    for pin in (9, 10, 22):          # IO4 / IO5 / IO8 - strapping reserve
        nc(U1.p(pin), "io%s" % pin)
    for pin in (4, 7, 21, 32, 33, 34, 35):   # module NC pads
        nc(U1.p(pin), "nc%s" % pin)

    text("Pin map follows WIRING.md, with one forced change:\n"
         "GPIO10/GPIO11 are NOT pinned out on ESP32-C6-MINI-1, so\n"
         "  BUZZER      -> GPIO14 (pin 19, non-strapping)\n"
         "  LED_STATUS  -> GPIO15 (pin 20, strapping: LED must be\n"
         "                 active-high to GND so the pin floats at boot)\n"
         "GPIO4 / GPIO5 / GPIO8 stay NC as the strapping reserve.",
         (241.3, 168.91))

# ============================================================================
# BLOCK 3 — EPD DRIVE (GDEM0397T81P / SSD1677 panel connector + boost stage)
# ============================================================================
if BLOCKS >= 3:
    text("BLOCK 3 - EPD DRIVE (GDEM0397T81P / SSD1677)", (342.9, 54.61),
         size=2.54, bold=True)

    J2 = Sym("J2", "Connector_Generic", "Conn_01x24", (546.10, 95.25),
             value="GDEM0397T81P",
             footprint="Connector_FFC-FPC:"
                       "Hirose_FH12-24S-0.5SH_1x24-1MP_P0.50mm_Horizontal",
             ref_off=(2.54, -35.56), val_off=(2.54, -33.02))

    # Connector fan: every connected pin gets a short UNIFORM stub ending
    # in a net label (or a shared GND/3V3 drop for adjacent supply pins).
    # The reservoir caps live in a separate "cap farm" row below, tied in
    # by net name - no wire ever runs from the fan to a capacitor, which
    # is what kept this block legible-proof before the tidy.
    THIN = 15 * 1.27
    DEEP = 20 * 1.27

    def stub(pin, d):
        p = J2.p(pin)
        c = (round(p[0] - d, 4), p[1])
        wire(p, c, "j2stub%d" % pin)
        return c

    # --- pins the panel spec says to leave open
    for pin in (1, 4, 19):
        nc(J2.p(pin), "j2nc%d" % pin)

    # --- net-label pins: boost-stage nets (GDR/RESE/PREVGH/PREVGL) and
    #     the cap-farm rails (VSH2/VDDD/VSH1/VSL/VCOM)
    for pin, net in ((2, "GDR"), (3, "RESE"), (5, "VSH2"), (18, "VDDD"),
                     (20, "VSH1"), (21, "PREVGH"), (22, "VSL"),
                     (23, "PREVGL"), (24, "VCOM")):
        label(net, stub(pin, THIN))

    # --- BUSY/RST/DC/CS/SCK/MOSI -> global labels, tie into the MCU block
    SPI_PINS = [(9, "EPD_BUSY"), (10, "EPD_RST"), (11, "EPD_DC"),
                (12, "EPD_CS"), (13, "SPI_SCK"), (14, "SPI_MOSI")]
    for pin, net in SPI_PINS:
        glabel(net, stub(pin, THIN), 180)

    # --- TSCL/TSDA (no external temp sensor) + BS (4-wire SPI): one GND
    c6 = stub(6, DEEP)
    stub(7, DEEP)
    c8 = stub(8, DEEP)
    wire(c6, c8, "j2gnd678")
    junction((c6[0], J2.p(7)[1]), "j2gnd7jc")
    pwr("GND", c8)

    # --- VDDIO + VCI -> +3V3 (one symbol, shared vertical)
    c15 = stub(15, DEEP)
    c16 = stub(16, DEEP)
    wire(c15, c16, "j2v3316")
    junction(c15, "j2v33jc")
    pwr("+3V3", c15)

    # --- VSS -> GND
    pwr("GND", stub(17, DEEP))

    # ------------------------------------------------------------------
    # Cap farm: the panel's reservoir caps in one row over a common GND
    # rail, connected to the fan purely by net name.  (VDDIO/VCI decouple
    # the +3V3 rail itself, so their caps sit under +3V3 symbols here.)
    # ------------------------------------------------------------------
    FARM_X0 = 363 * 1.27                 # 461.01
    FARM_Y = round(J2.p(24)[1] + 24 * 1.27, 4)
    FARM_RAIL = round(FARM_Y + 6 * 1.27, 4)
    FARM = [("C11", "+3V3", "1uF 25V", C0603),    # VDDIO
            ("C12", "+3V3", "4.7uF 25V", C0805),  # VCI
            ("C14", "VDDD", "1uF 25V", C0603),
            ("C10", "VSH2", "4.7uF 25V", C0805),
            ("C15", "VSH1", "4.7uF 25V", C0805),
            ("C16", "PREVGH", "4.7uF 25V", C0805),
            ("C17", "VSL", "4.7uF 25V", C0805),
            ("C18", "PREVGL", "4.7uF 25V", C0805),
            ("C19", "VCOM", "1uF 25V", C0603)]
    farm_xs = []
    for i, (ref, net, value, fp) in enumerate(FARM):
        x = round(FARM_X0 + i * 10 * 1.27, 4)
        farm_xs.append(x)
        cap = vpart(ref, "Device", "C", value, fp, x, FARM_Y)
        top = (x, round(cap.p(1)[1] - 2 * 1.27, 4))
        wire(cap.p(1), top, "farmtop%s" % ref)
        if net == "+3V3":
            pwr("+3V3", top)
        else:
            label(net, top, 90)
        wire(cap.p(2), (x, FARM_RAIL), "farmdn%s" % ref)
    rail_l = (round(FARM_X0 - 4 * 1.27, 4), FARM_RAIL)
    bus([rail_l] + [(x, FARM_RAIL) for x in farm_xs], "farmrail")
    for x in farm_xs[:-1]:
        junction((x, FARM_RAIL), "farmjc%d" % int(x * 100))
    pwr("GND", rail_l)
    text("panel reservoir caps (spec C1-C12: X5R/X7R, >=25V)",
         (FARM_X0 - 2.54, FARM_Y - 11.43))

    # ------------------------------------------------------------------
    # Boost stage: 3V3 -> L2 -> SW -> D3 -> PREVGH, Q1 chops SW to ground
    # through RESE/GDR, and a C-flying-cap charge pump on SW hangs a
    # PREVGL rail off the same switch node.  Diode directions per the
    # panel's app-circuit diagram (300dpi crop, re-verified): D2 clamps
    # the pump node to GND (anode=PUMP) while D1 pulls charge OFF the
    # PREVGL reservoir (anode=PREVGL, cathode=PUMP) - that inversion is
    # what makes VGL negative. ERC cannot check diode polarity; if this
    # is ever touched, re-check against the panel spec PDF p.22.
    # ------------------------------------------------------------------
    def r4(v):
        return round(v, 4)

    SW_Y = r4(J2.p(24)[1] + 24 * 1.27)      # same band as the cap farm,
    X_BUS = r4(J2.p(1)[0] - 110 * 1.27)     # well to its left
    X_L2 = r4(X_BUS - 20 * 1.27)
    X_D3 = r4(X_BUS + 14 * 1.27)
    D_TOP_Y = r4(SW_Y - 22 * 1.27)           # D1 row
    D_BOT_Y = r4(SW_Y - 12 * 1.27)           # D2 row
    Q_Y = r4(SW_Y + 14 * 1.27)
    RR_Y = r4(Q_Y + 9 * 1.27)

    text("L2: 47uH NR3015 500mA per panel spec",
         (X_L2 - 12 * 1.27, RR_Y + 18 * 1.27))

    # +3V3 -> L2 -> SW bus
    L2 = Sym("L2", "Device", "L", (X_L2, SW_Y), rot=90, value="47uH",
             footprint="Inductor_SMD:L_Taiyo-Yuden_NR-30xx",
             ref_off=(0, -5.08), val_off=(0, 5.08))
    wire(L2.p(1), (L2.p(1)[0], L2.p(1)[1] - 6 * 1.27), "l2in")
    pwr("+3V3", (L2.p(1)[0], L2.p(1)[1] - 6 * 1.27))

    # NOTE: no cap on the SW node - it must swing freely for the boost to
    # work. The panel's C1-C12 numbering simply skips C1/C8 in its own
    # diagram (10 caps drawn + input + flying = the full complement here).

    # Si1308EDL: D top / S bottom / G left, all offset +2.54 in x from the
    # symbol origin -> place the origin 2.54 left of the bus so D lands on it
    Q1 = Sym("Q1", "Transistor_FET", "Si1308EDL", (X_BUS - 2.54, Q_Y),
             value="Si1308EDL", footprint="Package_TO_SOT_SMD:SOT-323_SC-70",
             ref_off=(7.62, -2.54), val_off=(7.62, 2.54))

    D3 = Sym("D3", "Diode", "MBR0530", (X_D3, SW_Y), rot=180, value="MBR0530",
             footprint="Diode_SMD:D_SOD-123", ref_off=(-1.27, -3.81),
             val_off=(-1.27, 3.81))

    # SW bus: L2 -- (Q1 drain tap) -- D3 anode
    bus([L2.p(2), (X_BUS, SW_Y), D3.p("2")], "swbus")
    junction((X_BUS, SW_Y), "swjc")
    wire((X_BUS, SW_Y), Q1.p("3"), "q1drain")

    # D3 cathode -> PREVGH, with its own 4.7uF reservoir (the 2nd on this
    # net - the 1st is C16 up at pin 21)
    C21 = vpart("C21", "Device", "C", "4.7uF 25V", C0805,
                D3.p("1")[0] + 8 * 1.27, SW_Y + 3.81)
    wire(D3.p("1"), C21.p(1), "d3prevgh")
    label("PREVGH", C21.p(1))
    g = (C21.p(1)[0], C21.p(2)[1] + 3.81)
    wire(C21.p(2), g, "c21gnd")
    pwr("GND", g)

    # Q1 source -> RESE, with the 2.2R sense resistor to GND
    # panel spec: R1/R2 must be 0603/0805 >=0.05W - R8 senses the full
    # switch current, do not shrink it back to 0402
    R8 = vpart("R8", "Device", "R", "2.2R 1%",
               "Resistor_SMD:R_0805_2012Metric", X_BUS, RR_Y + 6 * 1.27)
    # one continuous wire source->R8; the RESE label binds mid-span
    wire(Q1.p("2"), R8.p(1), "q1src")
    label("RESE", (X_BUS, RR_Y))
    g = (X_BUS, R8.p(2)[1] + 3.81)
    wire(R8.p(2), g, "r8gnd")
    pwr("GND", g)

    # Q1 gate -> GDR, with the 1M pulldown to GND
    X_GATE = Q1.p("1")[0]
    GX = r4(X_GATE - 8 * 1.27)
    wire(Q1.p("1"), (GX, Q_Y), "q1gate")
    label("GDR", (GX, Q_Y))
    R7 = vpart("R7", "Device", "R", "1M",
               "Resistor_SMD:R_0805_2012Metric", GX, RR_Y)
    wire((GX, Q_Y), R7.p(1), "r7top")
    g = (GX, R7.p(2)[1] + 3.81)
    wire(R7.p(2), g, "r7gnd")
    pwr("GND", g)

    D1 = Sym("D1", "Diode", "MBR0530", (X_BUS, D_TOP_Y), rot=0,
             value="MBR0530", footprint="Diode_SMD:D_SOD-123",
             ref_off=(-1.27, -3.81), val_off=(-1.27, 3.81))
    D2 = Sym("D2", "Diode", "MBR0530", (X_BUS, D_BOT_Y), rot=180,
             value="MBR0530", footprint="Diode_SMD:D_SOD-123",
             ref_off=(-1.27, -3.81), val_off=(-1.27, 3.81))

    # PUMP node: D1 CATHODE - D2 anode on the left column (D1 rot=0 puts
    # its cathode where D2's anode sits), then a jog onto the X_BUS column
    # to reach the flying cap and the SW-node bus below
    wire(D1.p("1"), D2.p("2"), "pumpbus")

    CFLY_Y = r4(D_BOT_Y + 8.89)
    CFLY = vpart("C22", "Device", "C", "4.7uF 25V", C0805, X_BUS, CFLY_Y)
    wire(D2.p("2"), (X_BUS, D_BOT_Y), "pumpjog")
    wire((X_BUS, D_BOT_Y), CFLY.p(1), "pumpcfly")
    wire(CFLY.p(2), (X_BUS, SW_Y), "cflybot")

    # D2 cathode -> GND (rectifies the pump's low phase); the drop sits
    # a few grids right so the symbol clears the flying cap's value text
    g = (round(D2.p("1")[0] + 10 * 1.27, 4), D_BOT_Y)
    wire(D2.p("1"), g, "d2gnd")
    pwr("GND", g)

    # D1 ANODE -> PREVGL: when the pump node swings to -(PREVGH-2Vf), D1
    # conducts PREVGL->PUMP, dragging the reservoir negative (VGL=-VGH)
    lblpt = (D1.p("2")[0] + 10 * 1.27, D_TOP_Y)
    wire(D1.p("2"), lblpt, "d1prevgl")
    label("PREVGL", lblpt)

# ============================================================================
# BLOCK 4 — NFC + INPUT (PN532 castellated module, buttons, buzzer, LED, UART)
# ============================================================================
if BLOCKS >= 4:
    text("BLOCK 4 - NFC + INPUT (PN532, buttons, buzzer, LED, UART)",
         (25.4, 274.32), size=2.54, bold=True)

    # --- PN532 castellated module (Questwise, SPI-only, 7 castellations)
    J3 = Sym("J3", "Connector_Generic", "Conn_01x07", (63.5, 304.8),
             value="PN532 castellated (Questwise)",
             footprint="Connector_PinHeader_2.54mm:"
                       "PinHeader_1x07_P2.54mm_Vertical",
             ref_off=(15.24, -11.43), val_off=(15.24, -8.89))
    text("WARNING - placeholder footprint: draw real castellated land\n"
         "pattern at layout; pinout to confirm from Tindie.\n"
         "ANTENNA (module's own, factory-tuned) rules for layout:\n"
         "  - copper keep-out ALL layers under the antenna end\n"
         "  - module at board edge, antenna away from the panel glass\n"
         "  - keep the 47uH EPD boost inductor far from the coil",
         (58.42, 318.77))

    J3STUBX = 43.18
    p1, p2, p7 = J3.p(1), J3.p(2), J3.p(7)
    wire(p1, (p1[0] - 5.08, p1[1]), "j3v33a")
    wire((p1[0] - 5.08, p1[1]), (p1[0] - 5.08, p1[1] - 7.62), "j3v33b")
    pwr("+3V3", (p1[0] - 5.08, p1[1] - 7.62))
    J3RAIL = 24.13
    wire(p2, (J3RAIL, p2[1]), "j3gnda")
    wire((J3RAIL, p2[1]), (J3RAIL, p7[1] + 5.08), "j3gndb")
    pwr("GND", (J3RAIL, p7[1] + 5.08))
    J3_SIG = ((3, "SPI_SCK"), (4, "SPI_MISO"), (5, "SPI_MOSI"),
              (6, "NFC_CS"), (7, "NFC_IRQ"))
    for pin, net in J3_SIG:
        p = J3.p(pin)
        wire(p, (J3STUBX, p[1]), "j3sig%d" % pin)
        glabel(net, (J3STUBX, p[1]), 180)

    # --- PN532 +3V3 decoupling (10uF + 100nF) and NFC_IRQ pullup (10k)
    C23 = vpart("C23", "Device", "C", "10uF", C0805, 137.16, 297.18)
    wire(C23.p(1), (137.16, 289.56), "c23top")
    pwr("+3V3", (137.16, 289.56))
    wire(C23.p(2), (137.16, 304.8), "c23gnd")
    pwr("GND", (137.16, 304.8))

    C24 = vpart("C24", "Device", "C", "100nF", C0603, 149.86, 297.18)
    wire(C24.p(1), (149.86, 289.56), "c24top")
    pwr("+3V3", (149.86, 289.56))
    wire(C24.p(2), (149.86, 304.8), "c24gnd")
    pwr("GND", (149.86, 304.8))

    R9 = vpart("R9", "Device", "R", "10k", R_FP, 165.1, 297.18)
    wire(R9.p(1), (165.1, 289.56), "r9top")
    pwr("+3V3", (165.1, 289.56))
    wire(R9.p(2), (165.1, 304.8), "r9irq")
    glabel("NFC_IRQ", (165.1, 304.8), 0)

    text("PN532 +3V3 decoupling (10uF + 100nF) and NFC_IRQ pullup (10k).\n"
         "Nets tie back to the module by label, not by direct wire.",
         (137.16, 281.94))

    # --- user buttons: BTN1/BTN2/BTN3 (globals already declared on the MCU
    #     block), Omron B3F class, THT footprint on purpose (high-traffic
    #     buttons), 100nF debounce cap across each (by shared net name)
    BUTTONS = ((3, "BTN1", 45.72, 25), (4, "BTN2", 109.22, 26),
               (5, "BTN3", 172.72, 27))
    for n, net, xc, cn in BUTTONS:
        sw = Sym("SW%d" % n, "Switch", "SW_Push", (xc, 340.36), rot=270,
                 value=net, footprint="Button_Switch_THT:SW_PUSH_6mm",
                 ref_off=(-2.54, 0), val_off=(-6.35, 0))
        wire(sw.p(1), (xc, 320.04), "sw%dlbl" % n)
        glabel(net, (xc, 320.04), 0)
        wire(sw.p(2), (xc, 353.06), "sw%dgnd" % n)
        pwr("GND", (xc, 353.06))

        cx = xc + 12.7
        cap = vpart("C%d" % cn, "Device", "C", "100nF", C0603, cx, 340.36)
        wire(cap.p(1), (cx, 320.04), "c%dlbl" % n)
        glabel(net, (cx, 320.04), 0)
        wire(cap.p(2), (cx, 353.06), "c%dgnd" % n)
        pwr("GND", (cx, 353.06))
    text("Buttons: Omron B3F class, THT footprint on purpose (high-traffic\n"
         "buttons). 100nF across each for debounce (tied in by shared label).",
         (45.72, 367.03))

    # --- buzzer: BUZZER global -> 1k gate series -> Q2 (2N7002) chops
    #     +5V through the buzzer; 100k gate pulldown; 1N4148W flyback
    #     across the buzzer (cathode +5V, anode = drain node)
    BZ1 = Sym("BZ1", "Device", "Buzzer", (243.84, 360.68), value="12mm 5V",
              footprint="Buzzer_Beeper:Buzzer_12x9.5RM7.6",
              ref_off=(6.35, -5.08), val_off=(6.35, -2.54))
    wire(BZ1.p("1"), (241.3, 350.52), "bz1v5")
    pwr("+5V", (241.3, 350.52))
    wire(BZ1.p("2"), (241.3, 365.76), "bz1drain")

    Q2 = Sym("Q2", "Device", "Q_NMOS", (238.76, 373.38), value="2N7002",
             footprint="Package_TO_SOT_SMD:SOT-23",
             ref_off=(7.62, -2.54), val_off=(7.62, 2.54))
    D4 = Sym("D4", "Diode", "1N4148W", (266.7, 361.95), rot=270,
             value="1N4148W", footprint="Diode_SMD:D_SOD-123",
             ref_off=(2.54, -5.08), val_off=(2.54, 5.08))

    junction((241.3, 365.76), "bz1drainjc")
    wire((241.3, 365.76), Q2.p("D"), "q2drain")
    wire((241.3, 365.76), D4.p("2"), "d4anode")
    wire(Q2.p("S"), (241.3, 386.08), "q2src")
    pwr("GND", (241.3, 386.08))
    wire(D4.p("1"), (266.7, 350.52), "d4v5")
    pwr("+5V", (266.7, 350.52))

    R10 = Sym("R10", "Device", "R", (217.17, 373.38), rot=90, value="1k",
              footprint=R_FP, ref_off=(0, -3.81), val_off=(0, 3.81))
    wire(R10.p("1"), (203.2, 373.38), "r10buzz")
    glabel("BUZZER", (203.2, 373.38), 180)
    junction(R10.p("2"), "r10gatejc")
    wire(R10.p("2"), Q2.p("G"), "r10gate")

    R11 = vpart("R11", "Device", "R", "100k", R_FP, 220.98, 387.35)
    wire(R10.p("2"), R11.p(1), "r11top")
    wire(R11.p(2), (220.98, 398.78), "r11gnd")
    pwr("GND", (220.98, 398.78))
    text("Q2 2N7002: buzzer- -> drain, source -> GND. Gate: 1k series from\n"
         "BUZZER, 100k pulldown to GND. D4 flyback across the buzzer,\n"
         "cathode +5V / anode drain node.", (241.3, 340.36))

    # --- status LED: LED_STATUS (GPIO15, active-high) -> 1k -> LED -> GND
    R12 = vpart("R12", "Device", "R", "1k", R_FP, 292.1, 355.6)
    wire(R12.p(1), (292.1, 342.9), "r12led")
    glabel("LED_STATUS", (292.1, 342.9), 0)

    LED1 = Sym("LED1", "Device", "LED", (292.1, 368.3), rot=90,
               value="green", footprint="LED_SMD:LED_0603_1608Metric",
               ref_off=(2.54, -2.54), val_off=(2.54, 2.54))
    wire(R12.p(2), LED1.p("2"), "r12anode")
    wire(LED1.p("1"), (292.1, 379.73), "led1gnd")
    pwr("GND", (292.1, 379.73))

    # --- UART0 header (GM65/LD2410/console)
    J4 = Sym("J4", "Connector_Generic", "Conn_01x04", (63.5, 391.16),
             value="UART0 peripherals (GM65 scanner / LD2410)",
             footprint="Connector_PinHeader_2.54mm:"
                       "PinHeader_1x04_P2.54mm_Vertical",
             ref_off=(20.32, -8.89), val_off=(20.32, -6.35))
    J4STUBX = 43.18
    q1, q2, q4 = J4.p(1), J4.p(2), J4.p(4)
    wire(q1, (q1[0] - 5.08, q1[1]), "j4v33a")
    wire((q1[0] - 5.08, q1[1]), (q1[0] - 5.08, q1[1] - 7.62), "j4v33b")
    pwr("+3V3", (q1[0] - 5.08, q1[1] - 7.62))
    wire(q2, (J3RAIL, q2[1]), "j4gnda")
    wire((J3RAIL, q2[1]), (J3RAIL, q4[1] + 5.08), "j4gndb")
    pwr("GND", (J3RAIL, q4[1] + 5.08))
    for pin, net in ((3, "UART0_TX"), (4, "UART0_RX")):
        p = J4.p(pin)
        wire(p, (J4STUBX, p[1]), "j4sig%d" % pin)
        glabel(net, (J4STUBX, p[1]), 180)

# ============================================================================
# geometry lint — catches what ERC can't
# ============================================================================
# A KiCad GUI/upgrade save merges collinear wires that overlap or share an
# endpoint. If a wire overlaps another THROUGH a symbol pin, that cleanup
# silently rewires the circuit (it disconnected the buck's bootstrap cap
# once). So: (a) no two collinear wires may overlap over a nonzero length,
# (b) no wire may pass over a symbol pin mid-span UNLESS a junction sits
# exactly on that pin (junction + pin-on-wire is legal KiCad and survives
# the GUI's wire-merge cleanup; bare mid-span contact is always a bug).
EPS = 1e-4


def _lint_geometry():
    segs = []
    for p1, p2, tag in _wires:
        (x1, y1), (x2, y2) = p1, p2
        if x1 == x2:
            segs.append(("v", x1, min(y1, y2), max(y1, y2), tag))
        else:
            segs.append(("h", y1, min(x1, x2), max(x1, x2), tag))
    for i, a in enumerate(segs):
        for b in segs[i + 1:]:
            if a[0] == b[0] and abs(a[1] - b[1]) < EPS:
                lo, hi = max(a[2], b[2]), min(a[3], b[3])
                assert hi - lo <= EPS, (
                    "overlapping collinear wires", a[4], b[4])
    pins = []
    for sym in _syms:
        for pn in sym.pins:
            px, py = sym.p(pn)
            pins.append((px, py, sym.ref, pn))
    for kind, c, lo, hi, tag in segs:
        for px, py, ref, pn in pins:
            along, across = (py, px) if kind == "v" else (px, py)
            if abs(across - c) < EPS and lo + EPS < along < hi - EPS:
                if any(abs(jx - px) < EPS and abs(jy - py) < EPS
                       for jx, jy in _juncts):
                    continue
                raise AssertionError(
                    ("wire runs through pin mid-span, no junction",
                     tag, ref, pn))


_lint_geometry()

# ============================================================================
# assemble
# ============================================================================
libsyms = [A("lib_symbols")] + [embed(l, n) for l, n in lib_used]

out = ["(kicad_sch",
       '\t(version 20231120)',
       '\t(generator "eeschema")',
       '\t(generator_version "8.0")',
       '\t(uuid "%s")' % ROOT_UUID,
       '\t(paper "A2")',
       "\t(title_block",
       '\t\t(title "e-paper fleet node")',
       '\t\t(company "coffee project")',
       '\t\t(comment 1 "USB-C + WiFi + NFC + SSD1677 e-paper — '
       'lean variant first, stuffing zones later")',
       "\t)",
       ser(libsyms, 1)]
for n in items:
    out.append(ser(n, 1))
out += ["\t(sheet_instances",
        '\t\t(path "/"',
        '\t\t\t(page "1")',
        "\t\t)",
        "\t)",
        ")",
        ""]
open(OUT, "w").write("\n".join(out))
print("wrote", OUT, "blocks=", BLOCKS, "symbols=", len(lib_used))

# ============================================================================
# canonicalise: upgrade the v8 emission to KiCad 10's on-disk format, so a
# GUI save of the result is a no-op instead of a 30k-line diff
# ============================================================================
import subprocess

KICAD_CLI = os.environ.get(
    "KICAD_CLI", "/Applications/KiCad/KiCad.app/Contents/MacOS/kicad-cli")
subprocess.run([KICAD_CLI, "sch", "upgrade", OUT],
               check=True, capture_output=True)
txt = open(OUT).read()
if "(embedded_fonts" not in txt:
    # the GUI writes this token; `sch upgrade` doesn't - add it so the
    # first GUI save stays a no-op
    txt = txt[:txt.rstrip().rfind(")")] + "\t(embedded_fonts no)\n)\n"
    open(OUT, "w").write(txt)
print("upgraded to KiCad 10 format")
