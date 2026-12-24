#!/usr/bin/env python3
"""Prints where the firmware's RAM goes, for docs/memory.md.

Run after `cargo build --release` in firmware/, optionally with another ELF as
the argument. The stack figures come from reading the disassembly: a
function's frame is what its code subtracts from `sp`, and a chain is the
deepest path of direct calls. Calls through pointers (trait objects, wakers,
the radio blob's tables) are not followed, so a chain is a lower bound.
"""

import collections
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
ELF = ROOT / "target/riscv32imac-unknown-none-elf/release/firmware"
RAM = {".rwtext", ".rwtext.wifi", ".trap", ".data", ".data.wifi", ".bss", ".stack", ".dram2_uninit"}

HEADER = re.compile(r"^([0-9a-f]+) <(.+)>:$")
INSN = re.compile(r"^\s*[0-9a-f]+:\s+(\S+)\s*(.*)$")
TARGET = re.compile(r"<([^>+]+)>")


def tool(name, *args):
    sysroot = pathlib.Path(
        subprocess.check_output(["rustc", "--print", "sysroot"], cwd=ROOT, text=True).strip()
    )
    path = next(sysroot.glob(f"lib/rustlib/*/bin/{name}"))
    return subprocess.check_output([path, *args], text=True)


def number(text):
    try:
        return int(text, 0)
    except ValueError:
        return None


def frames(disassembly):
    """Each function's frame size and the functions it calls directly."""
    size = {}
    calls = collections.defaultdict(set)
    name = None
    for line in disassembly.splitlines():
        if header := HEADER.match(line):
            name = header[2]
            depth, registers = 0, {}
            size.setdefault(name, 0)
            continue
        insn = INSN.match(line)
        if insn is None or name is None:
            continue
        op, operands = insn[1], insn[2]
        args = [a.strip() for a in operands.split("<")[0].split(",")]
        if op == "lui":
            registers[args[0]] = (number(args[1]) or 0) << 12
        elif op == "li":
            registers[args[0]] = number(args[1]) or 0
        elif op == "addi" and args[0] == args[1] and args[0] in registers:
            registers[args[0]] += number(args[2]) or 0
        elif op == "addi" and args[:2] == ["sp", "sp"]:
            depth += max(0, -(number(args[2]) or 0))
        elif op == "sub" and args[:2] == ["sp", "sp"]:
            # A frame too large for `addi`; anything bigger is a register this
            # has lost track of.
            value = registers.get(args[2], 0)
            depth += value if 0 < value < 1 << 16 else 0
        size[name] = max(size[name], depth)
        if op in ("jal", "jalr", "j", "jr") and (target := TARGET.search(operands)):
            calls[name].add(target[1])
    return size, calls


def deepest(name, size, calls, memo, active=()):
    """The deepest chain of direct calls from `name`, as `[(function, frame)]`."""
    if name in memo or name in active:
        return memo.get(name, [])
    best = []
    for callee in calls.get(name, ()):
        if callee in size and callee != name:
            chain = deepest(callee, size, calls, memo, (*active, name))
            if sum(f for _, f in chain) > sum(f for _, f in best):
                best = chain
    memo[name] = [(name, size[name]), *best]
    return memo[name]


def short(name):
    """A v0-mangled name without its crate disambiguators."""
    return re.sub(r"Cs[0-9A-Za-z]{9,13}_", "", name)[:140]


def main():
    sys.setrecursionlimit(100_000)
    elf = sys.argv[1] if len(sys.argv) > 1 else ELF

    print("Sections in RAM")
    for line in tool("llvm-size", "-A", elf).splitlines():
        columns = line.split()
        if columns and columns[0] in RAM:
            print(f"{int(columns[1]):9}  {columns[0]}")

    print("\nStatics of 1 KiB and more")
    for line in tool("llvm-nm", "--size-sort", "-r", "-C", "-S", elf).splitlines():
        address, size, kind, name = line.split(maxsplit=3)
        if kind in "bBdD" and int(size, 16) >= 1024:
            print(f"{int(size, 16):9}  {name}")

    size, calls = frames(tool("llvm-objdump", "-d", "--no-show-raw-insn", elf))
    print("\nStack frames of 2 KiB and more")
    for name, frame in sorted(size.items(), key=lambda item: -item[1]):
        if frame >= 2048:
            print(f"{frame:9}  {short(name)}")

    memo = {}
    chains = [
        deepest(name, size, calls, memo)
        for name in size
        if re.search(r"TaskStorage.*4poll|SignatureVerificationAlgorithm16verify_signature$", name)
    ]
    print("\nDeepest direct call chains, by task and signature algorithm")
    for chain in sorted(chains, key=lambda c: -sum(f for _, f in c)):
        total = sum(f for _, f in chain)
        if total < 2048:
            break
        print(f"{total:9}  {short(chain[0][0])}")
        for name, frame in chain[1:]:
            if frame >= 512:
                print(f"{frame:17}  {short(name)}")


if __name__ == "__main__":
    main()
