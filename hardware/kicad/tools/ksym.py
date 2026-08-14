"""Minimal s-expression tooling for KiCad symbol libs."""
import os, math

LIBDIR = "/Applications/KiCad/KiCad.app/Contents/SharedSupport/symbols"


def tokenize(s):
    i, n = 0, len(s)
    while i < n:
        c = s[i]
        if c in " \t\r\n":
            i += 1
        elif c in "()":
            yield c
            i += 1
        elif c == '"':
            j = i + 1
            buf = []
            while s[j] != '"':
                if s[j] == "\\":
                    buf.append(s[j + 1])
                    j += 2
                else:
                    buf.append(s[j])
                    j += 1
            yield ("str", "".join(buf))
            i = j + 1
        else:
            j = i
            while s[j] not in ' \t\r\n()"':
                j += 1
            yield ("atom", s[i:j])
            i = j


def parse(s):
    stack = [[]]
    for t in tokenize(s):
        if t == "(":
            new = []
            stack[-1].append(new)
            stack.append(new)
        elif t == ")":
            stack.pop()
        else:
            stack[-1].append(t)
    return stack[0]


def head(node):
    return node[0][1] if node and isinstance(node[0], tuple) else None


def kids(node, name):
    return [c for c in node[1:] if isinstance(c, list) and head(c) == name]


def kid(node, name):
    k = kids(node, name)
    return k[0] if k else None


def val(tok):
    return tok[1]


def num(tok):
    return float(tok[1])


_libcache = {}


def libtree(lib):
    if lib not in _libcache:
        _libcache[lib] = parse(open(os.path.join(LIBDIR, lib + ".kicad_sym")).read())[0]
    return _libcache[lib]


def find_symbol(lib, name):
    for c in kids(libtree(lib), "symbol"):
        if val(c[1]) == name:
            return c
    raise KeyError(f"{lib}:{name}")


def resolve(lib, name):
    """Follow (extends ...) to the symbol that actually carries the pins."""
    sym = find_symbol(lib, name)
    seen = set()
    while True:
        ext = kid(sym, "extends")
        if ext is None:
            return sym
        parent = val(ext[1])
        assert parent not in seen, "extends loop"
        seen.add(parent)
        sym = find_symbol(lib, parent)


# ---------- serialisation ----------

def ser(node, indent=0):
    pad = "\t" * indent
    if not isinstance(node, list):
        return _tok(node)
    # decide inline: no list children
    simple = all(not isinstance(c, list) for c in node)
    if simple:
        return pad + "(" + " ".join(_tok(c) for c in node) + ")"
    out = [pad + "(" + head(node)]
    rest = node[1:]
    # leading scalars on the same line as head
    i = 0
    while i < len(rest) and not isinstance(rest[i], list):
        out[0] += " " + _tok(rest[i])
        i += 1
    for c in rest[i:]:
        out.append(ser(c, indent + 1))
    out.append(pad + ")")
    return "\n".join(out)


def _tok(t):
    kind, v = t
    if kind == "atom":
        return v
    return ('"' + v.replace("\\", "\\\\").replace('"', '\\"')
            .replace("\n", "\\n") + '"')


def A(v):
    return ("atom", str(v))


def S(v):
    return ("str", str(v))


def fmtnum(x):
    x = round(x + 0.0, 4)
    if x == int(x):
        return str(int(x))
    return ("%f" % x).rstrip("0")


# ---------- pin geometry ----------

def pin_map(lib, name):
    """number -> (x, y, angle) connection point in symbol-local coords (Y up).

    In .kicad_sym a pin's (at x y angle) IS the electrical connection point;
    the graphic line runs from there `length` mm along `angle` into the body.
    """
    sym = resolve(lib, name)
    out = {}
    for unit in kids(sym, "symbol"):
        for p in kids(unit, "pin"):
            at = kid(p, "at")
            x, y = num(at[1]), num(at[2])
            ang = num(at[3]) if len(at) > 3 else 0.0
            out[val(kid(p, "number")[1])] = (round(x, 4), round(y, 4), ang)
    return out


def pin_names(lib, name):
    sym = resolve(lib, name)
    out = {}
    for unit in kids(sym, "symbol"):
        for p in kids(unit, "pin"):
            out[val(kid(p, "number")[1])] = val(kid(p, "name")[1])
    return out


def place(origin, rot, mirror, local):
    """Map symbol-local (Y-up) coords to sheet coords for a symbol placed at
    origin with rotation `rot` (deg CCW) and mirror in {None,'x','y'}."""
    lx, ly = local[0], local[1]
    if mirror == "y":
        lx = -lx
    elif mirror == "x":
        ly = -ly
    r = math.radians(rot)
    rx = lx * math.cos(r) - ly * math.sin(r)
    ry = lx * math.sin(r) + ly * math.cos(r)
    return (round(origin[0] + rx, 4), round(origin[1] - ry, 4))
