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

        # `pcb upgrade` adds these two with random uuids if they are
        # missing, which would make every regeneration a fresh diff
        have = {val(q[1]) for q in kids(t, "property")}
        for name in ("Datasheet", "Description"):
            if name in have:
                continue
            t.append([A("property"), S(name), S(""),
                      [A("at"), A("0"), A("0"), A("0")],
                      [A("layer"), S("B.Fab" if self.back else "F.Fab")],
                      [A("hide"), A("yes")],
                      [A("effects"),
                       [A("font"), [A("size"), A("1.27"), A("1.27")]]]])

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
        self.padinfo = []
        for p in kids(t, "pad"):
            pn = val(p[1])
            pat = kid(p, "at")
            self._pads[pn] = self.loc(num(pat[1]), num(pat[2]))
            sz = kid(p, "size")
            lays = [val(c) for c in kid(p, "layers")[1:]]
            self.padinfo.append(dict(
                num=pn, at=self._pads[pn],
                w=num(sz[1]), h=num(sz[2]),
                ang=(num(pat[3]) if len(pat) > 3 else 0.0),
                layers=lays, kind=val(p[2]),
                net=nets.get(pn)))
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

    def silk_ref(self, dx, dy, size=0.9, thickness=0.15):
        """Move this footprint's reference designator onto the silkscreen,
        (dx, dy) mm from its origin **in board coordinates** — the caller
        should not have to think in the footprint's own rotated, mirrored
        frame. Angle is forced to 0 so every label reads horizontally
        whatever the part's orientation; on the back the mirror flag is
        already there from the Fab layer it came off."""
        r = math.radians(self.rot)
        c, s = math.cos(r), math.sin(r)
        px, py = dx * c - dy * s, dx * s + dy * c
        for p in kids(self.tree, "property"):
            if val(p[1]) != "Reference":
                continue
            self._set_layer(p, "B.SilkS" if self.back else "F.SilkS")
            # `(unlocked yes)` - which the stock ESP32-C6-MINI-1 footprint
            # carries - makes KiCad read the angle relative to the footprint
            # instead of absolutely, so the module's designator came out
            # upside down while every other label read correctly.
            u = kid(p, "unlocked")
            if u is not None:
                p.remove(u)
            at = kid(p, "at")
            at[1:] = [A(fmt(px)), A(fmt(py)),
                      A(fmt(180.0 if self.back else 0.0))]
            font = kid(kid(p, "effects"), "font")
            kid(font, "size")[1:] = [A(fmt(size)), A(fmt(size))]
            th = kid(font, "thickness")
            if th is None:
                font.append([A("thickness"), A(fmt(thickness))])
            else:
                th[1] = A(fmt(thickness))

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
        self.segments = []
        self.vias = []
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

    def track(self, net, pts, layer="B.Cu", width=0.2, chunk=None,
              trimmable=False):
        """chunk: split into pieces this long, so trim_dangling can erode
        an unused break-out tail instead of dropping the whole stub."""
        code = self.net(net)
        pts = [(round(p[0], 4), round(p[1], 4)) for p in pts]
        if chunk:
            out = [pts[0]]
            for a, b in zip(pts, pts[1:]):
                n = max(1, int(math.dist(a, b) / chunk + 0.999))
                for k in range(1, n + 1):
                    out.append((round(a[0] + (b[0] - a[0]) * k / n, 4),
                                round(a[1] + (b[1] - a[1]) * k / n, 4)))
            pts = out
        for a, b in zip(pts, pts[1:]):
            if a == b:
                continue
            self.segments.append((code, layer, a, b, len(self.tracks),
                                  trimmable))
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
        self.vias.append((code, (round(at[0], 4), round(at[1], 4))))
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
        # "solid"  -> (connect_pads yes)            every pad flooded
        # "relief" -> (connect_pads)                every pad on spokes
        # "pth"    -> (connect_pads thru_hole_only) SMD flooded, PTH on spokes
        # "none"   -> (connect_pads no)
        cp = [A("connect_pads")]
        if connect == "solid":
            cp.append(A("yes"))
        elif connect == "none":
            cp.append(A("no"))
        elif connect == "pth":
            cp.append(A("thru_hole_only"))
        elif connect != "relief":
            raise ValueError("connect=%r" % connect)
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


# ============================================================================
# a small maze router
# ============================================================================
# Hand-picking waypoints for forty nets does not converge: every fix moves a
# track into something else. This routes on a 0.25 mm grid over F.Cu/B.Cu
# (In1/In2 are solid planes), with a per-cell owner: a cell is passable for
# net N if it is free or already owned by N. Obstacles are rasterised
# inflated by clearance + half a track, so any path the search returns is
# DRC-clean by construction.
import heapq

FCU, BCU = 0, 1


class Router:
    # No via may land in - or touch - an SMD pad. JLC's standard 4-layer
    # process does not plug or cap vias, so a via inside a pad wicks the
    # paste down the barrel: starved joints on the fine-pitch parts and
    # tombstoned 0402s. KiCad has no via-in-pad DRC, so the ban lives here:
    # every SMD pad blocks via sites out to via_size/2 + PAD_VIA_GAP, which
    # leaves the via's own pad at least PAD_VIA_GAP clear of the pad edge and
    # forces the router to draw a stub out of the pad first.
    PAD_VIA_GAP = 0.25

    def __init__(self, board, w, h, grid=0.25, clearance=0.25, track=0.2,
                 via_size=0.6, via_drill=0.3, edge=0.3):
        self.b = board
        self.g = grid
        self.w, self.h = w, h
        self.nx = int(w / grid) + 3
        self.ny = int(h / grid) + 3
        self.clr = clearance
        self.track = track
        self.via_size = via_size
        self.via_drill = via_drill
        self.pad_r = clearance + track / 2.0          # obstacle inflation
        self.via_r = clearance + via_size / 2.0
        self.cells = [[0] * (self.nx * self.ny) for _ in range(2)]
        # a cell holding real copper is never downgraded by a later item's
        # clearance halo — otherwise a pad core gets clobbered by its
        # neighbour's inflation and the net falls into unreachable islands
        self.iscore = [bytearray(self.nx * self.ny) for _ in range(2)]
        self.blocked_via = [0] * (self.nx * self.ny)
        self.terminals = {}
        self.core = {}
        self.via_cells = {}
        # board edge
        for iy in range(self.ny):
            for ix in range(self.nx):
                x, y = ix * grid, iy * grid
                if (x < edge + track / 2 or y < edge + track / 2
                        or x > w - edge - track / 2 or y > h - edge - track / 2):
                    self.cells[0][iy * self.nx + ix] = -1
                    self.cells[1][iy * self.nx + ix] = -1

    # -- rasterising -------------------------------------------------------
    def _mark(self, layer, ix, iy, net):
        if not (0 <= ix < self.nx and 0 <= iy < self.ny):
            return
        i = iy * self.nx + ix
        if self.iscore[layer][i]:
            return
        cur = self.cells[layer][i]
        if cur == 0:
            self.cells[layer][i] = net
        elif cur != net:
            self.cells[layer][i] = -1

    def _force(self, layer, ix, iy, net):
        if 0 <= ix < self.nx and 0 <= iy < self.ny:
            self.cells[layer][iy * self.nx + ix] = net
            if net > 0:
                self.iscore[layer][iy * self.nx + ix] = 1
                self.core.setdefault(net, set()).add((layer, ix, iy))

    def _core_cells(self, x0, y0, x1, y1):
        """cells whose centre falls inside the rectangle — used for pad
        cores, where the generous _rect_cells rounding would let a 0.5 mm
        pitch neighbour overwrite the cell and open a via site on top of a
        pad."""
        ix0 = int(math.ceil(x0 / self.g))
        ix1 = int(math.floor(x1 / self.g))
        iy0 = int(math.ceil(y0 / self.g))
        iy1 = int(math.floor(y1 / self.g))
        for iy in range(max(0, iy0), min(self.ny - 1, iy1) + 1):
            for ix in range(max(0, ix0), min(self.nx - 1, ix1) + 1):
                yield ix, iy

    def _disc_cells(self, x, y, r):
        """cells whose CENTRE is within r of (x, y) — the marking used for
        real copper. Rounding outwards here lets a 0.5 mm pitch neighbour
        claim a cell it does not actually cover, which opens a via site on
        top of the pad next door."""
        n = int(r / self.g) + 1
        cx, cy = x / self.g, y / self.g
        for iy in range(int(cy) - n, int(cy) + n + 2):
            for ix in range(int(cx) - n, int(cx) + n + 2):
                if not (0 <= ix < self.nx and 0 <= iy < self.ny):
                    continue
                if (ix * self.g - x) ** 2 + (iy * self.g - y) ** 2 <= r * r:
                    yield ix, iy

    def _rect_cells(self, x0, y0, x1, y1, r):
        ix0 = max(0, int((x0 - r) / self.g))
        ix1 = min(self.nx - 1, int((x1 + r) / self.g) + 1)
        iy0 = max(0, int((y0 - r) / self.g))
        iy1 = min(self.ny - 1, int((y1 + r) / self.g) + 1)
        for iy in range(iy0, iy1 + 1):
            for ix in range(ix0, ix1 + 1):
                yield ix, iy

    def block_rect(self, layers, x0, y0, x1, y1, net=-1, r=None):
        r = self.pad_r if r is None else r
        for L in layers:
            for ix, iy in self._rect_cells(x0, y0, x1, y1, r):
                self._mark(L, ix, iy, net)

    def hard_rect(self, layers, x0, y0, x1, y1, r=0.0):
        for L in layers:
            for ix, iy in self._rect_cells(x0, y0, x1, y1, r):
                self._force(L, ix, iy, -1)

    def add_footprint(self, fp, planes=True):
        for p in fp.padinfo:
            x, y = p["at"]
            aw, ah = p["w"], p["h"]
            if abs(p["ang"] % 180 - 90) < 1:
                aw, ah = ah, aw
            layers = []
            if any(l in ("*.Cu", "F.Cu") for l in p["layers"]):
                layers.append(FCU)
            if any(l in ("*.Cu", "B.Cu") for l in p["layers"]):
                layers.append(BCU)
            net = self.b.nets.get(p["net"], -1) if p["net"] else -1
            if p["kind"] == "np_thru_hole":
                net = -1
            self.block_rect(layers, x - aw / 2, y - ah / 2, x + aw / 2,
                            y + ah / 2, net)
            # keep the pad core reachable for its own net
            if net > 0:
                for L in layers:
                    for ix, iy in self._core_cells(x - aw / 2, y - ah / 2,
                                                   x + aw / 2, y + ah / 2):
                        self._force(L, ix, iy, net)
                        self.terminals[(L, ix, iy)] = (round(x, 4), round(y, 4))
            # never drop a via on top of a through hole - nor on (or against)
            # an SMD pad: see PAD_VIA_GAP
            r = (self.via_size / 2 + self.PAD_VIA_GAP if p["kind"] == "smd"
                 else self.via_r)
            for ix, iy in self._rect_cells(x - aw / 2, y - ah / 2,
                                           x + aw / 2, y + ah / 2, r):
                self.blocked_via[iy * self.nx + ix] = 1
            if p["kind"] != "smd":
                if net > 0:
                    # a plated hole is its own layer transition, so the two
                    # sides must land in one component
                    for ix, iy in self._core_cells(x - aw / 2, y - ah / 2,
                                                   x + aw / 2, y + ah / 2):
                        self.via_cells.setdefault(net, set()).add((ix, iy))

    def add_track(self, net, pts, layer, w=None):
        w = self.track if w is None else w
        code = self.b.net(net) if isinstance(net, str) else net
        L = FCU if layer == "F.Cu" else BCU
        for a, bb in zip(pts, pts[1:]):
            steps = max(2, int(math.dist(a, bb) / (self.g / 2)) + 1)
            for k in range(steps + 1):
                t = k / steps
                x = a[0] + (bb[0] - a[0]) * t
                y = a[1] + (bb[1] - a[1]) * t
                for ix, iy in self._rect_cells(x, y, x, y, w / 2 + self.pad_r):
                    self._mark(L, ix, iy, code)
                for ix, iy in self._disc_cells(x, y, max(w / 2, 0.18)):
                    self._force(L, ix, iy, code)
                    # remember a point that is genuinely ON this copper, so
                    # a later path ending in this cell lands on the track
                    # instead of up to half a cell beside it
                    self.terminals[(L, ix, iy)] = (round(x, 4), round(y, 4))

    def add_via(self, net, at):
        code = self.b.net(net) if isinstance(net, str) else net
        self.via_cells.setdefault(code, set()).add(
            (int(round(at[0] / self.g)), int(round(at[1] / self.g))))
        for L in (FCU, BCU):
            for ix, iy in self._rect_cells(at[0], at[1], at[0], at[1],
                                           self.via_size / 2 + self.pad_r):
                self._mark(L, ix, iy, code)
            for ix, iy in self._disc_cells(at[0], at[1], self.via_size / 2):
                self._force(L, ix, iy, code)
                self.terminals[(L, ix, iy)] = (round(at[0], 4),
                                               round(at[1], 4))
        for ix, iy in self._rect_cells(at[0], at[1], at[0], at[1],
                                       self.via_r + self.via_size / 2):
            self.blocked_via[iy * self.nx + ix] = 1

    # -- search ------------------------------------------------------------
    def cells_of(self, net, layer=None):
        """only real copper of `net` — the inflation halo around it is
        marked with the net too, but a path may not start there or the
        track it emits will float 0.3 mm off its own stub."""
        code = self.b.net(net)
        out = self.core.get(code, set())
        if layer is not None:
            out = {c for c in out if c[0] == layer}
        return set(out)

    def components(self, net):
        """the net's existing copper, split into the islands that still have
        to be joined. Pads, break-out stubs and fan-out tails all land here
        automatically, so a caller never has to enumerate terminals."""
        code = self.b.net(net)
        cells = self.core.get(code, set())
        vias = self.via_cells.get(code, set())
        seen = set()
        comps = []
        for c in cells:
            if c in seen:
                continue
            stack = [c]
            seen.add(c)
            comp = set()
            while stack:
                cur = stack.pop()
                comp.add(cur)
                L, ix, iy = cur
                for dx, dy, _w in self.NB:
                    n = (L, ix + dx, iy + dy)
                    if n in cells and n not in seen:
                        seen.add(n)
                        stack.append(n)
                if (ix, iy) in vias:
                    n = (1 - L, ix, iy)
                    if n in cells and n not in seen:
                        seen.add(n)
                        stack.append(n)
            comps.append(comp)
        comps.sort(key=len, reverse=True)
        return comps

    def _via_ok(self, ix, iy, code):
        if self.blocked_via[iy * self.nx + ix]:
            return False
        for L in (FCU, BCU):
            for dy in (-1, 0, 1):
                for dx in (-1, 0, 1):
                    jx, jy = ix + dx, iy + dy
                    if not (0 <= jx < self.nx and 0 <= jy < self.ny):
                        return False
                    v = self.cells[L][jy * self.nx + jx]
                    if v != 0 and v != code:
                        return False
        return True

    NB = [(1, 0, 10), (-1, 0, 10), (0, 1, 10), (0, -1, 10),
          (1, 1, 14), (1, -1, 14), (-1, 1, 14), (-1, -1, 14)]

    def search(self, net, starts, goals, via_cost=60, wide=False):
        code = self.b.net(net)
        nx, ny = self.nx, self.ny
        dist = {}
        prev = {}
        pq = []
        for s in starts:
            dist[s] = 0
            heapq.heappush(pq, (0, s))
        test = goals if callable(goals) else (lambda c, g=set(goals): c in g)
        found = None
        while pq:
            d, cur = heapq.heappop(pq)
            if d > dist.get(cur, 1 << 30):
                continue
            if test(cur):
                found = cur
                break
            L, ix, iy = cur
            for dx, dy, w in self.NB:
                jx, jy = ix + dx, iy + dy
                if not (0 <= jx < nx and 0 <= jy < ny):
                    continue
                v = self.cells[L][jy * nx + jx]
                if v != 0 and v != code:
                    continue
                if wide:
                    bad = False
                    for ex, ey in ((1, 0), (-1, 0), (0, 1), (0, -1)):
                        u = self.cells[L][(jy + ey) * nx + jx + ex]
                        if u != 0 and u != code:
                            bad = True
                            break
                    if bad:
                        continue
                if dx and dy:
                    a = self.cells[L][iy * nx + jx]
                    b2 = self.cells[L][jy * nx + ix]
                    if (a != 0 and a != code) or (b2 != 0 and b2 != code):
                        continue
                nxt = (L, jx, jy)
                nd = d + w
                if nd < dist.get(nxt, 1 << 30):
                    dist[nxt] = nd
                    prev[nxt] = cur
                    heapq.heappush(pq, (nd, nxt))
            if self._via_ok(ix, iy, code):
                nxt = (1 - L, ix, iy)
                nd = d + via_cost
                if nd < dist.get(nxt, 1 << 30):
                    dist[nxt] = nd
                    prev[nxt] = cur
                    heapq.heappush(pq, (nd, nxt))
        if found is None:
            self.explored = len(dist)
            return None
        path = [found]
        while path[-1] in prev:
            path.append(prev[path[-1]])
        return path[::-1]

    # -- committing --------------------------------------------------------
    def commit(self, net, path, width=None):
        width = self.track if width is None else width
        runs = []
        cur = [path[0]]
        for a, b in zip(path, path[1:]):
            if a[0] != b[0]:
                runs.append(("seg", cur))
                runs.append(("via", a))
                cur = [b]
            else:
                cur.append(b)
        runs.append(("seg", cur))
        segs = [i for i, r in enumerate(runs) if r[0] == "seg"]
        for kind, item in runs:
            if kind == "via":
                at = (round(item[1] * self.g, 4), round(item[2] * self.g, 4))
                self.b.via(net, at, size=self.via_size, drill=self.via_drill)
                self.add_via(net, at)
            else:
                idx = runs.index((kind, item))
                head = self.terminals.get(item[0]) if idx == segs[0] else None
                tail = self.terminals.get(item[-1]) if idx == segs[-1] else None
                pts = self._simplify(item, head, tail)
                span = sum(math.dist(u, v) for u, v in zip(pts, pts[1:]))
                if len(pts) > 1 and span > 0.12:
                    layer = "F.Cu" if item[0][0] == FCU else "B.Cu"
                    self.b.track(net, pts, layer, width)
                    self.add_track(net, pts, layer, width)

    def _simplify(self, cells, head_pt=None, tail_pt=None):
        pts = [(round(c[1] * self.g, 4), round(c[2] * self.g, 4))
               for c in cells]
        if head_pt is not None:
            if math.dist(head_pt, pts[0]) < 0.25 and len(pts) > 1:
                pts[0] = head_pt
            else:
                pts = [head_pt] + pts
        if tail_pt is not None:
            if math.dist(tail_pt, pts[-1]) < 0.25 and len(pts) > 1:
                pts[-1] = tail_pt
            else:
                pts = pts + [tail_pt]
        out = [pts[0]]
        for i in range(1, len(pts) - 1):
            ax, ay = out[-1]
            bx, by = pts[i]
            cx, cy = pts[i + 1]
            if (bx - ax) * (cy - by) != (by - ay) * (cx - bx):
                out.append(pts[i])
        out.append(pts[-1])
        return out

    # -- high level --------------------------------------------------------
    def to_plane(self, net, start_cells, ok, width=None, via_cost=60,
                 floor=0.25):
        """route from a pad to the nearest legal via site into the planes"""
        code = self.b.net(net)

        starts = set(start_cells)

        def goal(c):
            if c in starts:
                return False          # the via has to leave the pad
            L, ix, iy = c
            x, y = ix * self.g, iy * self.g
            return ok(x, y) and self._via_ok(ix, iy, code)

        path = self.search(net, start_cells, goal, via_cost,
                           wide=(width or self.track) > 0.25)
        if path is None and (width or self.track) > 0.25:
            # a plane stub may neck down where the pad field is too tight for
            # a 0.4 mm track - but only to `floor`, never to signal width: a
            # 0.15 mm tail is not a rail however short it is
            width = floor
            path = self.search(net, start_cells, goal, via_cost)
        if path is None:
            return None
        self.commit(net, path, width)
        L, ix, iy = path[-1]
        at = (round(ix * self.g, 4), round(iy * self.g, 4))
        code = self.b.net(net)
        if not any(c == code and math.dist(at, v) < 0.05
                   for c, v in self.b.vias):
            self.b.via(net, at, size=self.via_size, drill=self.via_drill)
            self.add_via(net, at)
        return at

    def stitch(self, net, x, y, window=4.0):
        """a plane-stitching via as near (x, y) as legality allows"""
        code = self.b.net(net)
        g = self.g
        best = None
        n = int(window / g)
        cx, cy = int(round(x / g)), int(round(y / g))
        for dy in range(-n, n + 1):
            for dx in range(-n, n + 1):
                ix, iy = cx + dx, cy + dy
                if not (1 <= ix < self.nx - 1 and 1 <= iy < self.ny - 1):
                    continue
                if not self._via_ok(ix, iy, code):
                    continue
                d = dx * dx + dy * dy
                if best is None or d < best[0]:
                    best = (d, ix, iy)
        if best is None:
            return None
        at = (round(best[1] * g, 4), round(best[2] * g, 4))
        self.b.via(net, at, size=self.via_size, drill=self.via_drill)
        self.add_via(net, at)
        return at

    def connect(self, net, groups, width=None, via_cost=60):
        """groups: list of cell-sets (or point/layer tuples). Connects them
        one at a time, each new path becoming part of the source set."""
        # join the nearest island each time: connecting a far pair first
        # routes a track straight through the space a near pair needed
        def mid(cs):
            return (sum(c[1] for c in cs) / len(cs),
                    sum(c[2] for c in cs) / len(cs))

        rest = [set(g) for g in groups[1:]]
        src = set(groups[0])
        while rest:
            m = mid(src)
            rest.sort(key=lambda g: (mid(g)[0] - m[0]) ** 2
                      + (mid(g)[1] - m[1]) ** 2)
            g = rest.pop(0)
            if src & g:
                src |= g
                continue
            path = self.search(net, src, g, via_cost,
                               wide=(width or self.track) > 0.25)
            if path is None:
                sx = [c[1] * self.g for c in src]
                sy = [c[2] * self.g for c in src]
                gx = [c[1] * self.g for c in g]
                gy = [c[2] * self.g for c in g]
                self.fail = ("explored=%d " % self.explored +
                             "src x[%.1f,%.1f] y[%.1f,%.1f] L=%s -> goal "
                             "x[%.1f,%.1f] y[%.1f,%.1f] L=%s"
                             % (min(sx), max(sx), min(sy), max(sy),
                                sorted({c[0] for c in src}),
                                min(gx), max(gx), min(gy), max(gy),
                                sorted({c[0] for c in g})))
                return False
            self.commit(net, path, width)
            # only what is now electrically joined becomes a source: taking
            # every cell of the net would let a still-separate island count
            # as connected and silently skip its route
            src |= set(path) | g
        return True

    def pad_cells(self, fp, net, num=None):
        code = self.b.net(net)
        out = set()
        for p in fp.padinfo:
            if p["net"] != net or (num is not None and p["num"] != num):
                continue
            x, y = p["at"]
            aw, ah = p["w"], p["h"]
            if abs(p["ang"] % 180 - 90) < 1:
                aw, ah = ah, aw
            layers = []
            if any(l in ("*.Cu", "F.Cu") for l in p["layers"]):
                layers.append(FCU)
            if any(l in ("*.Cu", "B.Cu") for l in p["layers"]):
                layers.append(BCU)
            for L in layers:
                for ix, iy in self._core_cells(x - aw / 2, y - ah / 2,
                                               x + aw / 2, y + ah / 2):
                    if self.cells[L][iy * self.nx + ix] == code:
                        out.add((L, ix, iy))
                        self.terminals[(L, ix, iy)] = (round(x, 4),
                                                       round(y, 4))
        return out

    def plane_cells(self, net, ok):
        """every cell where a via into the planes is legal for `net`"""
        code = self.b.net(net)
        out = set()
        for iy in range(1, self.ny - 1):
            for ix in range(1, self.nx - 1):
                x, y = ix * self.g, iy * self.g
                if not ok(x, y):
                    continue
                if self._via_ok(ix, iy, code):
                    out.add((FCU, ix, iy))
                    out.add((BCU, ix, iy))
        return out


def _on_seg(p, a, b, tol=0.02):
    ax, ay, bx, by = a[0], a[1], b[0], b[1]
    dx, dy = bx - ax, by - ay
    n2 = dx * dx + dy * dy
    if n2 < 1e-9:
        return math.dist(p, a) <= tol
    t = ((p[0] - ax) * dx + (p[1] - ay) * dy) / n2
    t = max(0.0, min(1.0, t))
    return math.dist(p, (ax + t * dx, ay + t * dy)) <= tol


def trim_dangling(board, footprints):
    """Drop track segments that end in mid-air.

    The break-out fans are drawn longer than any one net needs so the router
    has somewhere legal to start; whatever tail it did not use would
    otherwise be left as a `track_dangling` warning, and check.sh treats
    warnings as failures.
    """
    pads = {}
    for fp in footprints:
        for p in fp.padinfo:
            if not p["net"]:
                continue
            code = board.nets.get(p["net"])
            aw, ah = p["w"], p["h"]
            if abs(p["ang"] % 180 - 90) < 1:
                aw, ah = ah, aw
            pads.setdefault(code, []).append(
                (p["at"][0] - aw / 2, p["at"][1] - ah / 2,
                 p["at"][0] + aw / 2, p["at"][1] + ah / 2))
    def anchored(p, code, layer, idx, live):
        if any(x0 - 0.02 <= p[0] <= x1 + 0.02 and y0 - 0.02 <= p[1] <= y1 + 0.02
               for x0, y0, x1, y1 in pads.get(code, [])):
            return True
        if any(c == code and math.dist(p, v) < 0.3 for c, v in board.vias):
            return True
        for c2, l2, a2, b2, i2, _t in live:
            if i2 != idx and c2 == code and l2 == layer and _on_seg(p, a2, b2):
                return True
        return False

    def inside_one_pad(a, b, code):
        """Both ends inside one pad: the chunk is redundant with the pad's own
        copper. It matters because erosion stops at a pad — so an unused fan
        tail on a 1.45 mm-tall pad leaves its first two or three chunks behind
        as a stranded island, and DRC reports the net unconnected."""
        return any(all(x0 - 0.02 <= p[0] <= x1 + 0.02
                       and y0 - 0.02 <= p[1] <= y1 + 0.02 for p in (a, b))
                   for x0, y0, x1, y1 in pads.get(code, []))

    dead = set()
    while True:
        live = [s for s in board.segments if s[4] not in dead]
        changed = False
        for k, (code, layer, a, b, idx, trimmable) in enumerate(live):
            if not trimmable:
                continue
            if inside_one_pad(a, b, code) and not any(
                    c2 == code and l2 == layer and not t2
                    and (_on_seg(a, a2, b2, 0.16) or _on_seg(b, a2, b2, 0.16))
                    for c2, l2, a2, b2, i2, t2 in live):
                dead.add(idx)
                changed = True
                break
            fa = not anchored(a, code, layer, idx, live)
            fb = not anchored(b, code, layer, idx, live)
            if not (fa or fb):
                continue
            # a routed track may attach part-way along a break-out chunk;
            # keep only as much of the chunk as that attachment needs
            att = [q for c2, l2, a2, b2, i2, t2 in live if
                   c2 == code and l2 == layer and not t2
                   for q in (a2, b2) if _on_seg(q, a, b, 0.16)]
            if not att:
                dead.add(idx)
                changed = True
                break
            keep = [a, b]
            if fa:
                keep[0] = min(att, key=lambda q: math.dist(q, b))
            if fb:
                keep[1] = min(att, key=lambda q: math.dist(q, a))
            if math.dist(keep[0], keep[1]) < 0.03:
                dead.add(idx)
            else:
                node = board.tracks[idx]
                for tag, pt in (("start", keep[0]), ("end", keep[1])):
                    n = kid(node, tag)
                    n[1] = A(fmt(pt[0]))
                    n[2] = A(fmt(pt[1]))
                board.segments[board.segments.index(
                    (code, layer, a, b, idx, trimmable))] = (
                        code, layer, (round(keep[0][0], 4), round(keep[0][1], 4)),
                        (round(keep[1][0], 4), round(keep[1][1], 4)), idx,
                        False)
            changed = True
            break
        if not changed:
            break
    remap = {}
    keep = []
    for i, t in enumerate(board.tracks):
        if i in dead:
            continue
        remap[i] = len(keep)
        keep.append(t)
    board.tracks = keep
    board.segments = [(c, l, a, b, remap[i], t)
                      for c, l, a, b, i, t in board.segments if i not in dead]
    return len(dead)


def collapse_slivers(board, tol=0.12):
    """Drop sub-0.12 mm segments that double back along a segment they are
    already lying on. They are the crumbs left where a routed track attached
    part-way down a break-out chunk: harmless copper, but they read as a
    zero-degree foldback in review and hide real ones."""
    dead = set()
    for code, layer, a, b, idx, _t in board.segments:
        if math.dist(a, b) >= tol:
            continue
        cover = [(a2, b2) for c2, l2, a2, b2, i2, _u in board.segments
                 if c2 == code and l2 == layer and i2 != idx and i2 not in dead]
        if all(any(_on_seg(p, u, v, 0.03) for u, v in cover) for p in (a, b)):
            dead.add(idx)
    if not dead:
        return 0
    remap, keep = {}, []
    for i, t in enumerate(board.tracks):
        if i in dead:
            continue
        remap[i] = len(keep)
        keep.append(t)
    board.tracks = keep
    board.segments = [(c, l, a, b, remap[i], t)
                      for c, l, a, b, i, t in board.segments if i not in dead]
    return len(dead)


def split_at_tees(board):
    """Split a track wherever another track of the same net ends on its
    middle. The connection is real either way, but an explicit vertex is
    what stops KiCad calling the branch a dangling end."""
    added = 0
    changed = True
    while changed:
        changed = False
        for code, layer, a, b, idx, trim in list(board.segments):
            ends = [p for c2, l2, a2, b2, i2, _t in board.segments
                    if c2 == code and l2 == layer and i2 != idx
                    for p in (a2, b2)]
            for p in ends:
                if math.dist(p, a) < 0.01 or math.dist(p, b) < 0.01:
                    continue
                if not _on_seg(p, a, b, 0.01):
                    continue
                if min(math.dist(p, a), math.dist(p, b)) < 0.15:
                    continue          # do not carve off a sliver
                node = board.tracks[idx]
                kid(node, "end")[1] = A(fmt(p[0]))
                kid(node, "end")[2] = A(fmt(p[1]))
                board.segments[board.segments.index(
                    (code, layer, a, b, idx, trim))] = (code, layer, a, p,
                                                        idx, trim)
                w = num(kid(node, "width")[1])
                board.track(next(k for k, v in board.nets.items()
                                 if v == code), [p, b], layer, w)
                added += 1
                changed = True
                break
            if changed:
                break
    return added
