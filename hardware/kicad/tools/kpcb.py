"""Minimal s-expression tooling for KiCad *boards*.

Companion to ksym.py (which does the same job for schematic symbols). The
three things this file exists for:

* pulling a footprint out of the system libraries and placing it on a board,
  including the **flip to the back side** — KiCad stores a back-side
  footprint fully transformed, there is no implicit mirror at load time;
* getting a placed pad's absolute position, so routes can be written in terms
  of `fp.pad("3")` instead of magic numbers;
* emitting the board file (nets, tracks, vias, zones, keep-outs, outline).

Coordinate facts, all verified against kicad-cli 10.0.5 by rendering test
boards (see tools/README.md):

* a footprint child at local (px, py) lands at
      gx = X + px·cos(rot) + py·sin(rot)
      gy = Y − px·sin(rot) + py·cos(rot)
  i.e. `rot` is CCW on screen in KiCad's Y-down world.
* a pad's `(at x y angle)` angle is **absolute**, not relative to the
  footprint: KiCad does not add the footprint orientation to it. A rotated
  footprint whose pads keep angle 0 renders with unrotated pads. So the
  writer has to bake `rot` into every pad/text angle itself.
* a back-side footprint is stored already-mirrored, with F.* layers swapped
  for B.*. The mirror is in **local y** (y → −y) plus 180° of orientation.
  The two possible flips differ only by a 180° rotation as far as copper is
  concerned — but the 3D renderer flips *models* top-bottom without reading
  them back from the file, so an x-mirror leaves every back-side model
  displaced in the 3D view (a 1x07 header ends up 15 mm off its own pads).
  Mirroring in y is what KiCad itself does; models then land on their pads.
"""
import copy
import hashlib
import math
import os

import ksym
from ksym import A, S, kid, kids, head, val, num, ser

FPDIR = "/Applications/KiCad/KiCad.app/Contents/SharedSupport/footprints"

# Layers this board has. Anything referring to a layer outside this set is
# dropped — the stock ESP32-C6-MINI-1 footprint carries a keep-out zone that
# names In1.Cu..In30.Cu, and naming a layer the board hasn't got is an
# `item_on_disabled_layer` DRC error.
BOARD_LAYERS = [
    (0, "F.Cu", "signal", None),
    (1, "In1.Cu", "power", None),
    (2, "In2.Cu", "power", None),
    (31, "B.Cu", "signal", None),
    (32, "B.Adhes", "user", "B.Adhesive"),
    (33, "F.Adhes", "user", "F.Adhesive"),
    (34, "B.Paste", "user", None),
    (35, "F.Paste", "user", None),
    (36, "B.SilkS", "user", "B.Silkscreen"),
    (37, "F.SilkS", "user", "F.Silkscreen"),
    (38, "B.Mask", "user", None),
    (39, "F.Mask", "user", None),
    (40, "Dwgs.User", "user", "User.Drawings"),
    (41, "Cmts.User", "user", "User.Comments"),
    (42, "Eco1.User", "user", "User.Eco1"),
    (43, "Eco2.User", "user", "User.Eco2"),
    (44, "Edge.Cuts", "user", None),
    (45, "Margin", "user", None),
    (46, "B.CrtYd", "user", "B.Courtyard"),
    (47, "F.CrtYd", "user", "F.Courtyard"),
    (48, "B.Fab", "user", None),
    (49, "F.Fab", "user", None),
]
LAYER_NAMES = {l[1] for l in BOARD_LAYERS} | {"*.Cu", "*.Mask", "*.Paste",
                                              "*.SilkS", "*.Adhes"}
CU_LAYERS = ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"]

FLIP = {}
for _a, _b in [("F.Cu", "B.Cu"), ("F.Mask", "B.Mask"), ("F.Paste", "B.Paste"),
               ("F.SilkS", "B.SilkS"), ("F.CrtYd", "B.CrtYd"),
               ("F.Fab", "B.Fab"), ("F.Adhes", "B.Adhes")]:
    FLIP[_a] = _b
    FLIP[_b] = _a

BACK_LAYERS = {"B.Cu", "B.Mask", "B.Paste", "B.SilkS", "B.CrtYd", "B.Fab",
               "B.Adhes"}

# tokens whose (name x y ...) children are coordinates
XY_TOKENS = {"at", "start", "end", "mid", "center", "xy", "offset"}
DROP_TOKENS = {"version", "generator", "generator_version"}


def fmt(x):
    return ksym.fmtnum(x)


# ---------------------------------------------------------------- uuid helper
class Uid:
    """Deterministic uuids, keyed on a caller-supplied string.

    Same trick as gen_epaper_node.py's uid(): a regeneration produces a clean
    diff instead of churning every uuid, and a duplicate key is an assertion
    rather than a silent collision.
    """

    def __init__(self, salt):
        self.salt = salt
        self.seen = set()

    def __call__(self, *parts):
        key = "|".join(str(p) for p in parts)
        assert key not in self.seen, "duplicate uuid key " + key
        self.seen.add(key)
        h = hashlib.sha1((self.salt + ":" + key).encode()).hexdigest()
        return "%s-%s-4%s-8%s-%s" % (h[0:8], h[8:12], h[13:16], h[17:20],
                                     h[20:32])


# ------------------------------------------------------------ footprint load
_fpcache = {}


def load_fp(lib, name):
    key = (lib, name)
    if key not in _fpcache:
        path = os.path.join(FPDIR, lib + ".pretty", name + ".kicad_mod")
        _fpcache[key] = ksym.parse(open(path).read())[0]
    return copy.deepcopy(_fpcache[key])


def _set_xy(node, x, y):
    node[1] = A(fmt(x))
    node[2] = A(fmt(y))


def _walk(node, fn, skip=("model",)):
    """Depth-first over list children, calling fn(node) on every list."""
    if not isinstance(node, list):
        return
    fn(node)
    for c in node[1:]:
        if isinstance(c, list) and head(c) not in skip:
            _walk(c, fn, skip)


class Footprint:
    """A placed footprint. `pad(n)` gives absolute board coordinates."""

    def __init__(self, board, ref, lib, name, at, rot=0.0, side="front",
                 value=None, nets=None, hide_value=True, pad_clearance=None):
        self.pad_clearance = pad_clearance
        self.board = board
        self.ref = ref
        self.lib = lib
        self.name = name
        self.x, self.y = at
        self.back = side == "back"
        # the flip is y-mirror + 180 deg; see the module docstring
        self.rot = (float(rot) + (180.0 if self.back else 0.0)) % 360.0
        self.tree = load_fp(lib, name)
        self._pads = {}
        self._build(value if value is not None else name, nets or {},
                    hide_value)

    # -- geometry ---------------------------------------------------------
    def loc(self, px, py):
        """local (already-mirrored) footprint coords -> board coords"""
        r = math.radians(self.rot)
        c, s = math.cos(r), math.sin(r)
        return (round(self.x + px * c + py * s, 4),
                round(self.y - px * s + py * c, 4))

    def pad(self, n):
        return self._pads[str(n)]

    def pads(self):
        return dict(self._pads)

    # -- construction -----------------------------------------------------
    def _build(self, value, nets, hide_value):
        t = self.tree
        uid = self.board.uid
        mir = -1.0 if self.back else 1.0

        # header: (footprint "name" (layer ..) (uuid ..) (at ..) ...)
        body = [c for c in t[2:]
                if not (isinstance(c, list) and head(c) in DROP_TOKENS)
                and not (isinstance(c, list) and head(c) == "layer")]
        hdr = [A("footprint"), S(self.name),
               [A("layer"), S("B.Cu" if self.back else "F.Cu")],
               [A("uuid"), S(uid("fp", self.ref))]]
        at = [A("at"), A(fmt(self.x)), A(fmt(self.y))]
        if self.rot:
            at.append(A(fmt(self.rot)))
        hdr.append(at)
        t = hdr + body
        self.tree = t

        # mirror + rotate every child, swap layers, bake absolute angles
        def fix(node):
            h = head(node)
            if h in XY_TOKENS and len(node) >= 3 and not isinstance(node[1], list):
                try:
                    px, py = num(node[1]), num(node[2])
                except ValueError:
                    return
                # child coords stay in the footprint's own frame: KiCad
                # applies (at X Y rot) itself. Only the mirror is ours.
                _set_xy(node, px, mir * py)
                if h == "at":
                    # ... but a pad/text angle is stored ABSOLUTE, so the
                    # footprint rotation has to be baked into it here.
                    ang = num(node[3]) if len(node) > 3 else 0.0
                    a = (self.rot + (-ang if self.back else ang)) % 360.0
                    if len(node) > 3:
                        node[3] = A(fmt(a))
                    elif a:
                        node.append(A(fmt(a)))
            elif h == "layer" and len(node) == 2 and not isinstance(node[1], list):
                nm = val(node[1])
                if self.back:
                    nm = FLIP.get(nm, nm)
                node[1] = S(nm)
            elif h == "layers":
                out = []
                for c in node[1:]:
                    nm = val(c)
                    if self.back:
                        nm = FLIP.get(nm, nm)
                    if nm in LAYER_NAMES:
                        out.append(S(nm))
                node[1:] = out
            elif h == "chamfer" and self.back:
                node[1:] = [A(val(c).replace("left", "\0").replace("right", "left")
                              .replace("\0", "right")) for c in node[1:]]

        # A zone *inside* a footprint stores its outline in absolute board
        # coordinates, unlike every other child (which is relative and gets
        # rotated by KiCad). Get that wrong and the ESP32 antenna keep-out
        # lands in a board corner, flagging whatever footprint is there.
        def fix_abs(node):
            h = head(node)
            if h in XY_TOKENS and len(node) >= 3 and not isinstance(node[1], list):
                try:
                    px, py = num(node[1]), num(node[2])
                except ValueError:
                    return
                _set_xy(node, *self.loc(px, mir * py))
            else:
                fix(node)

        for c in t[5:]:
            if isinstance(c, list) and head(c) != "model":
                _walk(c, fix_abs if head(c) == "zone" else fix)

        # child coordinates are stored relative to the footprint origin;
        # `fix` wrote board-relative offsets, which is what KiCad wants.

        # text must read the right way round on the layer it sits on, or DRC
        # raises mirrored_text_on_front_layer / nonmirrored_text_on_back_layer
        def fix_text(node):
            lay = kid(node, "layer")
            if lay is None:
                return
            back = val(lay[1]) in BACK_LAYERS
            eff = kid(node, "effects")
            if eff is None:
                eff = [A("effects")]
                node.append(eff)
            just = kid(eff, "justify")
            words = [val(c) for c in just[1:]] if just else []
            words = [w for w in words if w != "mirror"]
            if back:
                words.append("mirror")
            if just is not None:
                eff.remove(just)
            if words:
                eff.append([A("justify")] + [A(w) for w in words])

        for c in t[5:]:
            if isinstance(c, list) and head(c) in ("fp_text", "property"):
                fix_text(c)

        # reference / value
        for p in kids(t, "property"):
            pname = val(p[1])
            if pname == "Reference":
                p[2] = S(self.ref)
                self._set_layer(p, "B.Fab" if self.back else "F.Fab")
                self._hide(p, False)
            elif pname == "Value":
                p[2] = S(value)
                self._set_layer(p, "B.Fab" if self.back else "F.Fab")
                self._hide(p, hide_value)
            else:
                self._hide(p, True)

        # uuids for everything that carries one
        n = 0
        for c in t[5:]:
            if not isinstance(c, list):
                continue
            h = head(c)
            if h in ("property", "fp_text", "fp_line", "fp_rect", "fp_circle",
                     "fp_arc", "fp_poly", "fp_curve", "pad", "zone"):
                tag = val(c[1]) if h in ("property", "pad") else str(n)
                if kid(c, "uuid") is None:
                    c.append([A("uuid"), S(uid("fpi", self.ref, h, tag, n))])
                else:
                    kid(c, "uuid")[1] = S(uid("fpi", self.ref, h, tag, n))
            n += 1

        # nets + absolute pad positions
        for p in kids(t, "pad"):
            pn = val(p[1])
            pat = kid(p, "at")
            self._pads[pn] = self.loc(num(pat[1]), num(pat[2]))
            net = nets.get(pn)
            if net is not None and val(p[2]) != "np_thru_hole":
                code = self.board.net(net)
                p.append([A("net"), A(str(code)), S(net)])
            if self.pad_clearance is not None:
                p.append([A("clearance"), A(fmt(self.pad_clearance))])

    @staticmethod
    def _set_layer(node, name):
        lay = kid(node, "layer")
        if lay is None:
            node.append([A("layer"), S(name)])
        else:
            lay[1] = S(name)

    @staticmethod
    def _hide(node, hidden):
        h = kid(node, "hide")
        if h is not None:
            node.remove(h)
        if hidden:
            node.insert(3, [A("hide"), A("yes")])

    def trim_courtyard(self, x0, y0, x1, y1):
        """Replace the library courtyard with a plain rectangle (local,
        pre-mirror coords). The ESP32 module ships a 32×43 mm courtyard that
        is really an antenna *clearance* recommendation; honouring it as a
        courtyard makes it impossible to put a decoupling cap near the part."""
        lay = "B.CrtYd" if self.back else "F.CrtYd"
        keep = []
        for c in self.tree[5:]:
            if isinstance(c, list) and head(c) in (
                    "fp_line", "fp_rect", "fp_arc", "fp_circle", "fp_poly"):
                l = kid(c, "layer")
                if l is not None and val(l[1]) == lay:
                    continue
            keep.append(c)
        self.tree[5:] = keep
        mir = -1.0 if self.back else 1.0
        pts = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
        for i, (ax, ay) in enumerate(pts):
            bx, by = pts[(i + 1) % 4]
            self.tree.append([
                A("fp_line"),
                [A("start"), A(fmt(ax)), A(fmt(mir * ay))],
                [A("end"), A(fmt(bx)), A(fmt(mir * by))],
                [A("stroke"), [A("width"), A("0.05")], [A("type"), A("solid")]],
                [A("layer"), S(lay)],
                [A("uuid"), S(self.board.uid("crtyd", self.ref, i))],
            ])

    def retarget_zone(self, x0, y0, x1, y1):
        """Re-cut the footprint's own keep-out zone to a rectangle given in
        local (pre-mirror) coordinates."""
        mir = -1.0 if self.back else 1.0
        for z in kids(self.tree, "zone"):
            pg = kid(z, "polygon")
            pts = kid(pg, "pts")
            pts[1:] = []
            for ax, ay in [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]:
                g = self.loc(ax, mir * ay)
                pts.append([A("xy"), A(fmt(g[0])), A(fmt(g[1]))])


# ------------------------------------------------------------------- board
class Board:
    def __init__(self, salt, paper="A3", thickness=1.6):
        self.uid = Uid(salt)
        self.paper = paper
        self.thickness = thickness
        self.nets = {"": 0}
        self.footprints = []
        self.graphics = []
        self.tracks = []
        self.zones = []
        self._n = 0

    # -- nets -------------------------------------------------------------
    def net(self, name):
        if name not in self.nets:
            self.nets[name] = len(self.nets)
        return self.nets[name]

    def declare_nets(self, names):
        for n in names:
            self.net(n)

    # -- items ------------------------------------------------------------
    def footprint(self, ref, lib, name, at, **kw):
        fp = Footprint(self, ref, lib, name, at, **kw)
        self.footprints.append(fp)
        return fp

    def _tag(self):
        self._n += 1
        return self._n

    def track(self, net, pts, layer="B.Cu", width=0.2):
        code = self.net(net)
        pts = [(round(p[0], 4), round(p[1], 4)) for p in pts]
        for a, b in zip(pts, pts[1:]):
            if a == b:
                continue
            self.tracks.append([
                A("segment"),
                [A("start"), A(fmt(a[0])), A(fmt(a[1]))],
                [A("end"), A(fmt(b[0])), A(fmt(b[1]))],
                [A("width"), A(fmt(width))],
                [A("layer"), S(layer)],
                [A("net"), A(str(code))],
                [A("uuid"), S(self.uid("seg", self._tag()))],
            ])

    def via(self, net, at, size=0.6, drill=0.3, layers=("F.Cu", "B.Cu")):
        code = self.net(net)
        self.tracks.append([
            A("via"),
            [A("at"), A(fmt(at[0])), A(fmt(at[1]))],
            [A("size"), A(fmt(size))],
            [A("drill"), A(fmt(drill))],
            [A("layers")] + [S(l) for l in layers],
            [A("net"), A(str(code))],
            [A("uuid"), S(self.uid("via", self._tag()))],
        ])
        return at

    def gr(self, kind, layer, **kw):
        node = [A(kind)]
        for k in ("start", "mid", "end", "center"):
            if k in kw:
                node.append([A(k), A(fmt(kw[k][0])), A(fmt(kw[k][1]))])
        node += [
            [A("stroke"), [A("width"), A(fmt(kw.get("width", 0.1)))],
             [A("type"), A("default")]],
            [A("fill"), A("none")],
            [A("layer"), S(layer)],
            [A("uuid"), S(self.uid("gr", self._tag()))],
        ]
        if kind == "gr_line" or kind == "gr_arc":
            node = [c for c in node if head(c) != "fill"]
        self.graphics.append(node)

    def text(self, s, at, layer="Cmts.User", size=1.0, thickness=0.15,
             angle=0, mirror=False):
        eff = [A("effects"), [A("font"), [A("size"), A(fmt(size)), A(fmt(size))],
                              [A("thickness"), A(fmt(thickness))]]]
        if mirror:
            eff.append([A("justify"), A("mirror")])
        self.graphics.append([
            A("gr_text"), S(s),
            [A("at"), A(fmt(at[0])), A(fmt(at[1])), A(fmt(angle))],
            [A("layer"), S(layer)],
            [A("uuid"), S(self.uid("txt", self._tag()))],
            eff,
        ])

    # -- zones ------------------------------------------------------------
    def zone(self, net, layers, pts, name="", priority=0, filled=True,
             connect="solid", clearance=0.25, min_thickness=0.25):
        code = self.net(net)
        node = [A("zone"),
                [A("net"), A(str(code))],
                [A("net_name"), S(net)]]
        if len(layers) == 1:
            node.append([A("layer"), S(layers[0])])
        else:
            node.append([A("layers")] + [S(l) for l in layers])
        node.append([A("uuid"), S(self.uid("zone", name or self._tag()))])
        if name:
            node.append([A("name"), S(name)])
        node.append([A("hatch"), A("edge"), A("0.5")])
        if priority:
            node.append([A("priority"), A(str(priority))])
        cp = [A("connect_pads")]
        if connect == "solid":
            cp.append(A("yes"))
        elif connect == "none":
            cp.append(A("no"))
        cp.append([A("clearance"), A(fmt(clearance))])
        node.append(cp)
        node.append([A("min_thickness"), A(fmt(min_thickness))])
        node.append([A("filled_areas_thickness"), A("no")])
        fill = [A("fill")]
        if filled:
            fill.append(A("yes"))
        fill += [[A("thermal_gap"), A("0.3")],
                 [A("thermal_bridge_width"), A("0.4")]]
        node.append(fill)
        node.append([A("polygon"), [A("pts")] +
                     [[A("xy"), A(fmt(p[0])), A(fmt(p[1]))] for p in pts]])
        self.zones.append(node)

    def keepout(self, layers, pts, name, tracks="not_allowed",
                vias="not_allowed", pads="not_allowed",
                copperpour="not_allowed", footprints="allowed"):
        node = [A("zone"),
                [A("net"), A("0")],
                [A("net_name"), S("")],
                [A("layers")] + [S(l) for l in layers],
                [A("uuid"), S(self.uid("zone", name))],
                [A("name"), S(name)],
                [A("hatch"), A("full"), A("0.5")],
                [A("connect_pads"), [A("clearance"), A("0")]],
                [A("min_thickness"), A("0.25")],
                [A("filled_areas_thickness"), A("no")],
                [A("keepout"),
                 [A("tracks"), A(tracks)],
                 [A("vias"), A(vias)],
                 [A("pads"), A(pads)],
                 [A("copperpour"), A(copperpour)],
                 [A("footprints"), A(footprints)]],
                [A("fill"), [A("thermal_gap"), A("0.3")],
                 [A("thermal_bridge_width"), A("0.4")]],
                [A("polygon"), [A("pts")] +
                 [[A("xy"), A(fmt(p[0])), A(fmt(p[1]))] for p in pts]]]
        self.zones.append(node)

    # -- serialise --------------------------------------------------------
    def render(self, setup_extra=()):
        out = ['(kicad_pcb', '\t(version 20240108)', '\t(generator "pcbnew")',
               '\t(generator_version "8.0")', '\t(general',
               '\t\t(thickness %s)' % fmt(self.thickness),
               '\t\t(legacy_teardrops no)', '\t)',
               '\t(paper "%s")' % self.paper, '\t(layers']
        for n, nm, typ, alias in BOARD_LAYERS:
            line = '\t\t(%d "%s" %s' % (n, nm, typ)
            if alias:
                line += ' "%s"' % alias
            out.append(line + ')')
        out.append('\t)')
        out.append('\t(setup')
        for l in setup_extra:
            out.append('\t\t' + l if not l.startswith('\t') else l)
        out.append('\t\t(pad_to_mask_clearance 0)')
        out.append('\t\t(allow_soldermask_bridges_in_footprints no)')
        out.append('\t)')
        for name, code in sorted(self.nets.items(), key=lambda kv: kv[1]):
            out.append('\t(net %d "%s")' % (code, name))
        for fp in self.footprints:
            out.append(ser(fp.tree, 1))
        for g in self.graphics:
            out.append(ser(g, 1))
        for t in self.tracks:
            out.append(ser(t, 1))
        for z in self.zones:
            out.append(ser(z, 1))
        out.append(')')
        return "\n".join(out) + "\n"


# ------------------------------------------------------------------ routing
def manh(a, b, first="h", off=None):
    """L-shaped route between two points."""
    if abs(a[0] - b[0]) < 1e-6 or abs(a[1] - b[1]) < 1e-6:
        return [a, b]
    if first == "h":
        return [a, (b[0], a[1]), b]
    return [a, (a[0], b[1]), b]


def rounded_rect(w, h, r, seg=None):
    """Board outline as (lines, arcs) with rounded corners."""
    lines = [((r, 0), (w - r, 0)), ((w, r), (w, h - r)),
             ((w - r, h), (r, h)), ((0, h - r), (0, r))]
    arcs = []
    for (cx, cy, sx, sy, ex, ey) in [
            (w - r, r, w - r, 0, w, r),
            (w - r, h - r, w, h - r, w - r, h),
            (r, h - r, r, h, 0, h - r),
            (r, r, 0, r, r, 0)]:
        vx, vy = (sx - cx) + (ex - cx), (sy - cy) + (ey - cy)
        n = math.hypot(vx, vy)
        arcs.append(((sx, sy), (cx + vx / n * r, cy + vy / n * r), (ex, ey)))
    return lines, arcs
