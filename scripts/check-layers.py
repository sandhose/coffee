#!/usr/bin/env python3
"""Fails on a module dependency the layering does not allow.

The layering is described in docs/architecture-plan.md, "Target". The tables
below are the whole of it: a module may name, through `crate::`, only the
modules listed for it, and a new module needs an entry. Comments, strings and
`#[cfg(test)]` modules are ignored, as are `bin/` and `lib.rs`, which wire
everything together.
"""

import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent

ANY = None

# Items at a crate root that every module may name.
ROOT_ITEMS = {"BUILD_ID", "VERSION"}

FIRMWARE = {
    # Leaves.
    "boot": "retained",
    "button": "",
    "clock": "retained",
    "config": "storage",
    "crypto": "wdt",
    "logs": "",
    "machine": "clock",
    "memory": "",
    "retained": "",
    "scratch": "",
    "status": "",
    "storage": "",
    "wdt": "",
    # Domain.
    "brew": "clock",
    "care": "clock",
    "history": "boot brew care clock machine observe storage",
    "nfc": "clock",
    "net": "config observe restart status wdt",
    "ota": "crypto http storage wdt",
    "push": "boot brew care clock config crypto history machine memory net scratch status storage wdt",
    "restart": "history",
    # Fan-out.
    "observe": "brew care machine push status",
    # Sources.
    "ble": "care clock machine observe status wdt",
    "demo": "brew button",
    "sim": "machine observe",
    # Edges.
    "display": "boot brew button care clock config history machine net nfc ota status storage",
    "exposition": ANY,
    "http": "config exposition logs net ota restart scratch wdt",
    "led": "status",
    "mdns": "http memory net",
    "provisioning": "config http memory net restart wdt",
    # Wiring.
    "bsp": "ble display led nfc",
}

CORE = {
    "anchors": "record",
    "brew": "clock event record",
    "care": "brew clock",
    "clock": "time",
    "config": "push",
    "event": "brew clock record",
    "history": "anchors brew care clock event record snapshot time",
    "label": "",
    "layout": "record",
    "log_ring": "retained",
    "netinfo": "",
    "paced": "request",
    "push": "anchors brew care clock record render status text",
    "ra": "",
    "reader": "clock",
    "record": "clock",
    "render": "care clock history netinfo push record snapshot text",
    "request": "",
    "retained": "",
    "session": "clock snapshot",
    "setup": "",
    "snapshot": "clock record",
    "status": "",
    "text": "",
    "time": "",
}

# Edges narrower than a whole module: the only items that may be named.
ONLY = {
    "firmware": {("push", "history"): {"anchors"}},
    "coffee-core": {("push", "render"): {"BODY_LEN"}},
}

# The inputs of the firmware's domain modules, which only `observe` calls.
FAN_OUT = re.compile(
    r"^(push::observe_\w+|status::set|(brew|care)::(observe|observe_settling|reset))$"
)

SKIPPED = re.compile(
    r"""
      //[^\n]*
    | /\*.*?\*/
    | \br(\#*)".*?"\1
    | "(?:\\.|[^"\\])*"
    | '(?:\\.[^']*|[^'\\])'
    """,
    re.S | re.X,
)
TEST_MODULE = re.compile(r"#\[cfg\(test\)\]\s*(?:pub(?:\([\w ]+\))?\s+)?mod\s+(\w+)\s*([;{])")
TOKEN = re.compile(r"::|\w+|[{},*]|\S")


def blank(match):
    return "\n" * match.group().count("\n") or " "


def strip_tests(source):
    """Returns `source` without its test modules, and the names of those in files."""
    files = set()
    while match := TEST_MODULE.search(source):
        end = match.end()
        if match[2] == ";":
            files.add(match[1])
        else:
            depth = 1
            while depth and end < len(source):
                depth += {"{": 1, "}": -1}.get(source[end], 0)
                end += 1
        removed = source[match.start() : end]
        source = source[: match.start()] + "\n" * removed.count("\n") + source[end:]
    return source, files


def use_tree(tokens, i, prefix):
    """Expands the path or `{..}` group at `tokens[i]` into full paths."""
    paths = []
    if tokens[i][0] == "{":
        i += 1
        while tokens[i][0] != "}":
            more, i = use_tree(tokens, i, prefix)
            paths += more
            if tokens[i][0] == ",":
                i += 1
        return paths, i + 1
    path = prefix + [tokens[i]]
    i += 1
    if i < len(tokens) and tokens[i][0] == "::":
        return use_tree(tokens, i + 1, path)
    if i < len(tokens) and tokens[i][0] == "as":
        i += 2
    return [path], i


def paths(source, depth):
    """Every `a::b` path in `source`, rooted at the crate where it can be.

    Yields `(line, segments)`; a path from the crate root starts with "crate".
    `depth` is how many modules deep the file is.
    """
    tokens = []
    line = 1
    last = 0
    for match in TOKEN.finditer(source):
        line += source.count("\n", last, match.start())
        last = match.start()
        tokens.append((match.group(), line))
    i = 0
    while i < len(tokens):
        word, at = tokens[i]
        if not (word[0].isalpha() or word[0] == "_") or i + 1 >= len(tokens) or tokens[i + 1][0] != "::":
            i += 1
            continue
        found, i = use_tree(tokens, i, [])
        for path in found:
            words = [w for w, _ in path]
            supers = 0
            while supers < len(words) and words[supers] == "super":
                supers += 1
            if supers >= depth and supers:
                words = ["crate"] + words[supers:]
            yield at, words


def check(crate, table):
    src = ROOT / crate / "src"
    sources = {}
    test_files = set()
    for file in sorted(src.rglob("*.rs")):
        rel = file.relative_to(src)
        if rel.parts[0] in ("bin", "lib.rs"):
            continue
        source, files = strip_tests(SKIPPED.sub(blank, file.read_text()))
        sources[rel] = source
        parent = rel.with_suffix("")
        test_files.update(parent / name for name in files)

    errors = []
    modules = set()
    for rel, source in sources.items():
        if rel.with_suffix("") in test_files:
            continue
        parts = list(rel.with_suffix("").parts)
        if parts[-1] == "mod":
            parts.pop()
        module = parts[0]
        modules.add(module)
        where = f"{crate}/src/{rel.as_posix()}"
        if module not in table:
            errors.append(f"{where}: module `{module}` has no entry in scripts/check-layers.py")
            continue
        allowed = table[module] if table[module] is ANY else set(table[module].split())
        for line, words in paths(source, len(parts)):
            if words[0] == "crate":
                target = words[1]
                item = words[2] if len(words) > 2 else None
                if target != module and target not in ROOT_ITEMS:
                    if allowed is not ANY and target not in allowed:
                        errors.append(f"{where}:{line}: `{module}` may not depend on `{target}`")
            # `crate::target::item`, or `target::item` after `use crate::target`.
            named = words[1:] if words[0] == "crate" else words
            only = ONLY[crate].get((module, named[0]))
            if only and len(named) > 1 and named[1] not in only:
                errors.append(
                    f"{where}:{line}: `{module}` may use only "
                    f"{', '.join(sorted(only))} of `{named[0]}`"
                )
            call = "::".join(words[-2:])
            if (
                crate == "firmware"
                and words[0] not in ("coffee_core", "coffee_screens", "jura_protocol", "jura")
                and module != "observe"
                and module != words[-2]
                and FAN_OUT.match(call)
            ):
                errors.append(f"{where}:{line}: only `observe` may call `{call}`")

    errors += [
        f"scripts/check-layers.py: no module `{name}` in {crate}" for name in sorted(table.keys() - modules)
    ]
    return errors


def main():
    errors = check("firmware", FIRMWARE) + check("coffee-core", CORE)
    for error in errors:
        print(error, file=sys.stderr)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
