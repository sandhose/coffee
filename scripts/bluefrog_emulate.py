#!/usr/bin/env python3
"""Pretend to be a BlueFrog dongle so the JURA iOS app talks to *us*.

Every part of this protocol still unmapped is a **write**: `START_PRODUCT`,
`BARISTA`, the P-Mode command space beyond heartbeat and goodbye, `5a401528`,
`5a401532`/`5a401535`, and whatever writes machine settings. Reading cannot map
a write, and guessing at one costs a real machine's state. The official app
knows all of them, so the cheapest way to learn them is to stand in front of it
and write down what it says.

This serves the full GATT layout from a Mac (`bless`, CoreBluetooth) and logs
every write with its decoded plaintext. Reads replay **real captured bytes**
from a session log, so the app sees a plausible machine rather than zeroes, and
the statistics handshake is emulated well enough that the app gets past it —
otherwise it may never reach the commands worth learning.

⚠️ **The known limitation, and the reason this is the cheap experiment rather
than the good one.** macOS `CBPeripheralManager` does not let an application
put manufacturer data in its advertisement — only the local name and service
UUIDs. On a real dongle that field carries the codec key, article, machine and
serial numbers. If the app filters scan results on JURA's company identifier
(`0x00AB`) it will never list this fake, and no amount of GATT correctness will
help. If that happens, the fallback is a platform that can shape its own
advertisements: Linux/BlueZ, or the ESP32-C6, which already speaks this codec.

The key is also byte 0 of the unencoded `ABOUT` characteristic, so an app that
finds us by name has everything it needs once connected.

**Turn the coffee machine off first.** The dongle is powered by the machine, so
that takes the real one off the air; otherwise the app may well find it and
talk to that instead, and you will learn nothing while believing you did.

Usage: python3 bluefrog_emulate.py [--seed CAPTURE.jsonl] [--log FILE]
"""

import argparse
import asyncio
import collections
import datetime
import json
import sys

from bless import (
    BlessServer,
    GATTAttributePermissions,
    GATTCharacteristicProperties,
)

from bluefrog_capture import SUFFIX, enc_dec

SERVICE = "5a401523" + SUFFIX

# Declared in the order the real dongle enumerates them (handles 10..49 in the
# 2026-08-09 walk), which is not numeric by uuid — worth preserving in case the
# app cares about discovery order.
READ = GATTCharacteristicProperties.read
WRITE = GATTCharacteristicProperties.write | GATTCharacteristicProperties.write_without_response
R, W = GATTAttributePermissions.readable, GATTAttributePermissions.writeable

LAYOUT = [
    ("5a401524", "STATUS", READ, R),
    ("5a401525", "START_PRODUCT", WRITE, W),
    ("5a401529", "P_MODE", WRITE, W),
    ("5a401528", "UNK_28", WRITE, W),
    ("5a401530", "BARISTA", READ | WRITE, R | W),
    ("5a401527", "PROGRESS", READ, R),
    ("5a401531", "ABOUT", READ, R),
    ("5a401532", "UNK_32", READ | WRITE, R | W),
    ("5a401535", "UNK_35", READ | WRITE, R | W),
    ("5a401533", "STATS_CMD", READ | WRITE, R | W),
    ("5a401534", "STATS_DATA", READ, R),
    ("5a401536", "STATS_LOW", READ, R),
    ("5a401537", "STATS_HIGH", READ, R),
    ("5a401538", "P_MODE_READ", READ, R),
]
BY_UUID = {short + SUFFIX: name for short, name, _, _ in LAYOUT}

# Fallbacks for anything a seed capture does not cover: an idle machine with
# key 0x2a. Encoded on the way out, like the real dongle serves them.
KEY_DEFAULT = 0x2A
IDLE_STATUS = bytes([0x2A] + [0x00] * 19)
IDLE_PROGRESS = bytes([0x2A] + [0x00] * 14 + [0x01] + [0x00] * 4)
# The real 56-byte ABOUT from the 2026-08-14 machine (article 15416). Unencoded,
# and the only place the key lives once the advertisement cannot carry it.
ABOUT_BYTES = bytes.fromhex(
    "2a050803383ccc3364004d43134301c00000000000000000000000005630352e"
    "3038460045463536324d205630312e313000000000000000"
)

BOLD, RED, DIM, RESET = "\x1b[1m", "\x1b[31;1m", "\x1b[2m", "\x1b[0m"


def ts() -> str:
    return datetime.datetime.now().strftime("%H:%M:%S.%f")[:-3]


def interpret(name: str, plain: bytes) -> str:
    """Say what a write appears to be, and shout when it is one we cannot name."""
    if name == "P_MODE":
        known = {b"\x00\x7f\x80": "heartbeat", b"\x00\x7f\x81": "goodbye"}
        return known.get(bytes(plain), f"{BOLD}UNKNOWN P-MODE COMMAND{RESET}")
    if name == "STATS_CMD" and len(plain) >= 3:
        return f"statistics query, mode {plain[2]:#04x}, mask {plain[3:5].hex()}"
    if name == "START_PRODUCT":
        return f"{RED}START-PRODUCT — the remote-brew command, never before seen{RESET}"
    if name == "BARISTA":
        return f"{RED}BARISTA write — the lock/unlock command, never before seen{RESET}"
    return f"{RED}write to {name}, previously never written{RESET}"


class Dongle:
    def __init__(self, log_path: str, seed: dict[str, bytes], key: int):
        self.log = open(log_path, "a", buffering=1)
        self.key = key
        self.values = seed
        self.writes = collections.Counter()

    def record(self, kind: str, name: str, raw: bytes, plain: bytes, note: str = ""):
        self.log.write(
            json.dumps(
                {
                    "t": datetime.datetime.now().isoformat(),
                    "kind": kind,
                    "char": name,
                    "raw": raw.hex(),
                    "plaintext": plain.hex(),
                    "note": note,
                }
            )
            + "\n"
        )

    def on_read(self, name: str) -> bytearray:
        value = self.values.get(name, b"")
        self.record("read", name, value, enc_dec(value, self.key) if name != "ABOUT" else value)
        print(f"{ts()} {DIM}read  {name:<14} {value[:20].hex()}{RESET}")
        return bytearray(value)

    def on_write(self, name: str, value: bytes):
        plain = enc_dec(bytes(value), self.key)
        self.writes[name] += 1
        note = interpret(name, plain)
        self.record("write", name, bytes(value), plain, note)
        print(f"{ts()} {BOLD}WRITE {name:<14}{RESET} raw={bytes(value).hex()}")
        print(f"{'':>13}{BOLD}plaintext={plain.hex()}{RESET}  {note}")

        # Emulate the statistics handshake, so the app believes it is talking to
        # a machine and carries on to the commands actually worth learning. The
        # read-back is `0e <mode> ...`, the byte-1 mode echo found on 2026-08-09.
        if name == "STATS_CMD" and len(plain) >= 3:
            mode = plain[2]
            self.values["STATS_CMD"] = enc_dec(
                bytes([0x0E, mode, 0xFF, 0xFF, 0xFF]), self.key
            )
            blob = self.values.get(f"BANK_{mode:02x}")
            if blob:
                self.values["STATS_DATA"] = blob
                self.values["STATS_LOW"] = blob[:100]
                self.values["STATS_HIGH"] = blob[100:200]
                print(f"{'':>13}{DIM}serving the captured mode-{mode:#04x} bank{RESET}")
            else:
                print(f"{'':>13}{DIM}no captured bank for mode {mode:#04x}{RESET}")


def load_seed(path: str | None) -> tuple[dict[str, bytes], int]:
    """Real bytes beat plausible bytes: replay what a machine actually served."""
    seed: dict[str, bytes] = {
        "STATUS": enc_dec(IDLE_STATUS, KEY_DEFAULT),
        "PROGRESS": enc_dec(IDLE_PROGRESS, KEY_DEFAULT),
        "ABOUT": ABOUT_BYTES,
        "BARISTA": bytes(20),
        "UNK_32": enc_dec(bytes([KEY_DEFAULT] + [0] * 19), KEY_DEFAULT),
        "UNK_35": enc_dec(bytes([KEY_DEFAULT] + [0] * 19), KEY_DEFAULT),
        "P_MODE_READ": enc_dec(bytes([KEY_DEFAULT] + [0] * 39), KEY_DEFAULT),
        "STATS_CMD": enc_dec(bytes([0x0E, 0x01, 0xFF, 0xFF, 0xFF]), KEY_DEFAULT),
    }
    key = KEY_DEFAULT
    if not path:
        return seed, key

    names = {"STATUS", "PROGRESS", "BARISTA", "STATS_CMD", "STATS_DATA"}
    alias = {"UNK_5a401532": "UNK_32", "UNK_5a401535": "UNK_35",
             "UNK_5a401536": "STATS_LOW", "UNK_5a401537": "STATS_HIGH",
             "P_MODE_READ": "P_MODE_READ"}
    with open(path) as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            rec = json.loads(line)
            char, raw = rec.get("char"), rec.get("raw")
            if not char or not raw:
                continue
            blob = bytes.fromhex(raw)
            if char == "ABOUT":
                seed["ABOUT"] = blob
                key = blob[0]
            elif char in names:
                seed.setdefault(char, blob)
            elif char in alias:
                seed.setdefault(alias[char], blob)
            # Keep each statistics bank, so the emulated handshake can answer
            # whichever mode the app asks for with something real.
            note = rec.get("note") or ""
            if char == "STATS_DATA" and note.startswith("answer to mode "):
                seed[f"BANK_{int(note.split()[-1], 16):02x}"] = blob
    return seed, key


async def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--seed", default="../docs/captures/bluefrog-probe-20260814.jsonl",
                    help="session log to replay read values from")
    ap.add_argument("--log", default=None)
    ap.add_argument("--name", default="TT214H BlueFrog")
    ap.add_argument(
        "--advertise",
        choices=("service", "name"),
        default="service",
        help="what to put in the advertisement. CoreBluetooth allows 28 bytes and bless "
        "drops the service UUIDs entirely for any name longer than 10 characters, which "
        "'TT214H BlueFrog' is — so the default forces the service UUID in and lets the "
        "name be truncated. Try 'name' if the app looks for the name instead.",
    )
    args = ap.parse_args()
    log_path = args.log or datetime.datetime.now().strftime("bluefrog-emul-%Y%m%d-%H%M%S.jsonl")

    try:
        seed, key = load_seed(args.seed)
        print(f"seeded from {args.seed}: {len(seed)} values, key=0x{key:02x}")
    except OSError as e:
        print(f"no seed capture ({e}); serving idle defaults")
        seed, key = load_seed(None)

    dongle = Dongle(log_path, seed, key)
    server = BlessServer(name=args.name)
    server.read_request_func = lambda char, **_: dongle.on_read(BY_UUID[char.uuid.lower()])
    server.write_request_func = lambda char, value, **_: dongle.on_write(
        BY_UUID[char.uuid.lower()], value
    )

    await server.add_new_service(SERVICE)
    for short, name, props, perms in LAYOUT:
        # `value=None` on every characteristic, deliberately. CoreBluetooth
        # refuses a cached value on anything writable ("Characteristics with
        # cached values must be read-only"), and a cached value on a readable
        # one is worse than an error: it is served straight from the cache, so
        # `read_request_func` never runs and the emulated statistics handshake
        # would never reach the app. Dynamic means every read comes to us.
        await server.add_new_characteristic(SERVICE, short + SUFFIX, props, None, perms)

    await server.start(prioritize_local_name=(args.advertise == "name"))
    carrying = (
        "the service UUID (name may be truncated)"
        if args.advertise == "service"
        else "the local name only (no service UUID)"
    )
    print(f"\n{BOLD}advertising as '{args.name}'{RESET}, carrying {carrying}")
    print(f"log: {log_path}")
    print(f"{DIM}macOS cannot advertise manufacturer data, so an app filtering on JURA's")
    print(f"company id 0x00AB will not list us however correct the GATT is — that outcome")
    print(f"is this experiment's real question. Turn the real machine OFF first.{RESET}")
    print(f"\n{BOLD}Check discoverability first{RESET} with any BLE scanner on the phone")
    print("(nRF Connect, LightBlue): if 'TT214H BlueFrog' does not appear there, the JURA")
    print("app cannot see it either, and the answer is the ESP32-C6 rather than more")
    print("fiddling here. Try --advertise name before giving up.")
    print("\nThen open the JURA app and try, in order: connect, read the counters, start a")
    print("product, and anything that locks the machine or edits a product's settings.")
    print("Ctrl-C to stop.\n")

    try:
        while True:
            await asyncio.sleep(3600)
    except (KeyboardInterrupt, asyncio.CancelledError):
        pass
    finally:
        await server.stop()
        print(f"\nwrites seen: {dict(dongle.writes) or 'none'}")
        print(f"log: {log_path}")


if __name__ == "__main__":
    try:
        asyncio.run(main())
    except KeyboardInterrupt:
        print("\nstopped", file=sys.stderr)
