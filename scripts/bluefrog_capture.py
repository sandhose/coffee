#!/usr/bin/env python3
"""Interactive BlueFrog capture: poll every readable characteristic of the
Jura TT214H dongle at ~1 Hz, print changes live, and log everything to JSONL.

Host-radio reverse-engineering tool, not part of the firmware: used from a
Mac (bleak, CoreBluetooth backend) with the ESP32 unplugged, since the
dongle serves only one BLE central at a time. Produced the 2026-08-09
capture that decoded the PROGRESS characteristic
(`jura-protocol/src/progress.rs`) — see docs/archive/RESEARCH.md's
"PROGRESS characteristic decoded" section for the findings, and
docs/captures/bluefrog-20260809.jsonl for this script's raw log from that
session.

Ported from the coffee repo's jura-protocol crate (codec.rs / lib.rs).
The ESP32 must be unplugged: the dongle serves one central at a time.

Usage: python3 bluefrog_capture.py [--log FILE] [--interval 1.0]
Stop with Ctrl-C (sends the goodbye frame before disconnecting).
"""

import argparse
import asyncio
import datetime
import json
import sys

from bleak import BleakClient, BleakScanner

# --- codec (port of jura-protocol/src/codec.rs) -----------------------------

NUMBERS1 = [14, 4, 3, 2, 1, 13, 8, 11, 6, 15, 12, 7, 10, 5, 0, 9]
NUMBERS2 = [10, 6, 13, 12, 14, 11, 1, 9, 15, 7, 0, 5, 3, 2, 4, 8]


def _shuffle(nibble: int, n: int, kl: int, kr: int) -> int:
    # Rust does wrapping u8 arithmetic then % 16; since 16 divides 256,
    # Python's non-negative % 16 of the full expression is identical.
    nb = n & 0xFF
    i5 = (n >> 4) & 0xFF  # the *unmasked* counter feeds >>4 first — porting hazard
    t1 = NUMBERS1[(nibble + nb + kl) % 16]
    t2 = NUMBERS2[(t1 + kr + i5 - nb - kl) % 16]
    t3 = NUMBERS1[(t2 + kl + nb - kr - i5) % 16]
    return (t3 - nb - kl) % 16


def enc_dec(data: bytes, key: int) -> bytes:
    """The BlueFrog obfuscation: involutive, position-dependent nibble shuffle."""
    kl, kr = key >> 4, key & 0x0F
    out = bytearray()
    n = 0
    for b in data:
        left = _shuffle(b >> 4, n, kl, kr)
        right = _shuffle(b & 0x0F, n + 1, kl, kr)
        out.append((left << 4) | right)
        n += 2
    return bytes(out)


def encode_command(data: bytes, key: int) -> bytes:
    buf = bytearray(data)
    buf[0] = key  # byte 0 only — never the last byte (breaks the stats mask)
    return enc_dec(bytes(buf), key)


# Reference vector from protocol-bt-cpp's README, same as codec.rs's test.
assert enc_dec(bytes([0x2A, 0x7F, 0x80]), 0x2A) == bytes([0x77, 0x65, 0x6D])
assert enc_dec(enc_dec(bytes(range(256)) * 3, 0x2A), 0x2A) == bytes(range(256)) * 3

# --- protocol constants ------------------------------------------------------

ADV_NAME_PREFIX = "TT214H BlueFrog"
SUFFIX = "-ab2e-2548-c435-08c300000710"
SERVICE = "5a401523" + SUFFIX
STATUS = "5a401524" + SUFFIX
PROGRESS = "5a401527" + SUFFIX
P_MODE = "5a401529" + SUFFIX
ABOUT = "5a401531" + SUFFIX
STATS_CMD = "5a401533" + SUFFIX
STATS_DATA = "5a401534" + SUFFIX

NAMES = {
    STATUS: "STATUS",
    "5a401525" + SUFFIX: "START_PRODUCT",
    PROGRESS: "PROGRESS",
    P_MODE: "P_MODE",
    "5a401530" + SUFFIX: "BARISTA",
    ABOUT: "ABOUT",
    STATS_CMD: "STATS_CMD",
    STATS_DATA: "STATS_DATA",
    "5a401538" + SUFFIX: "P_MODE_READ",
}

HEARTBEAT_PLAIN = bytes([0x00, 0x7F, 0x80])
GOODBYE_PLAIN = bytes([0x00, 0x7F, 0x81])
HEARTBEAT_EVERY = 6.0  # dongle drops the link without one every ~10 s

# EF562 alert table (jura-protocol/src/status.rs alert_ef562).
ALERTS = {
    0: "insert_tray", 1: "fill_water", 2: "empty_grounds", 3: "empty_tray",
    4: "insert_coffee_bin", 5: "outlet_missing", 6: "rear_cover_missing",
    7: "milk_alert", 8: "fill_system", 9: "system_filling", 10: "no_beans",
    11: "welcome", 12: "heating_up", 13: "coffee_ready", 14: "no_milk_sensor",
    15: "error_milk_sensor", 16: "no_signal_milk_sensor", 17: "please_wait",
    18: "coffee_rinsing", 19: "ventilation_closed", 20: "close_powder_cover",
    21: "fill_powder", 22: "system_emptying", 23: "not_enough_powder",
    24: "remove_water_tank", 25: "press_rinse", 26: "goodbye",
    27: "periphery_alert", 28: "powder_product", 29: "program_mode",
    30: "error_status", 31: "enjoy_product", 32: "filter_alert",
    33: "decalc_alert", 34: "cleaning_alert", 35: "cappu_rinse_alert",
    36: "energy_save", 37: "active_rf_filter", 38: "remote_screen",
    39: "locked_keys", 40: "close_tap", 41: "cappu_clean_alert",
    42: "info_cappu_clean", 43: "info_coffee_clean", 44: "info_decalc",
    45: "info_filter_used_up", 46: "steam_ready", 47: "switchoff_delay_active",
}


def alert_mask(decoded: bytes) -> int:
    """Alert i lives in byte (i>>3)+1, bit 7-(i&7) (MSB-first per byte)."""
    mask = 0
    for i in range(8 * (len(decoded) - 1)):
        if decoded[(i >> 3) + 1] & (1 << (7 - (i & 7))):
            mask |= 1 << i
    return mask


def alert_names(mask: int) -> list[str]:
    return [ALERTS.get(i, f"bit{i}") for i in range(64) if mask & (1 << i)]


# --- capture -----------------------------------------------------------------

RED, DIM, RESET = "\x1b[31;1m", "\x1b[2m", "\x1b[0m"


def hexdiff(now: bytes, before: bytes | None) -> str:
    parts = []
    for i, b in enumerate(now):
        changed = before is None or i >= len(before) or before[i] != b
        parts.append(f"{RED}{b:02x}{RESET}" if changed else f"{b:02x}")
    return " ".join(parts)


def ts() -> str:
    return datetime.datetime.now().strftime("%H:%M:%S.%f")[:-3]


class Capture:
    def __init__(self, log_path: str):
        self.log = open(log_path, "a", buffering=1)
        self.last: dict[str, bytes] = {}
        self.repeats: dict[str, int] = {}
        self.last_mask: int | None = None
        self.key = None

    def record(self, name: str, raw: bytes, decoded: bytes):
        self.log.write(json.dumps({
            "t": datetime.datetime.now().isoformat(),
            "char": name,
            "raw": raw.hex(),
            "decoded": decoded.hex(),
        }) + "\n")
        before = self.last.get(name)
        if decoded == before:
            self.repeats[name] = self.repeats.get(name, 0) + 1
            return
        rep = self.repeats.pop(name, 0)
        suffix = f" {DIM}(after {rep} unchanged){RESET}" if rep else ""
        print(f"{ts()} {name:<13} {hexdiff(decoded, before)}{suffix}")
        self.last[name] = decoded

        if name == "STATUS":
            mask = alert_mask(decoded)
            if mask != self.last_mask:
                prev = self.last_mask or 0
                rising = alert_names(mask & ~prev)
                falling = alert_names(prev & ~mask)
                edges = " ".join([f"+{n}" for n in rising] + [f"-{n}" for n in falling])
                print(f"{ts()} {'ALERTS':<13} {edges}  now: [{', '.join(alert_names(mask))}]")
                self.last_mask = mask


async def find_dongle():
    print(f"scanning for '{ADV_NAME_PREFIX}' / manufacturer 0x00ab...")
    while True:
        devs = await BleakScanner.discover(timeout=8.0, return_adv=True)
        for d, adv in devs.values():
            by_name = adv.local_name and ADV_NAME_PREFIX in adv.local_name
            by_mfg = 0x00AB in adv.manufacturer_data
            if by_name or by_mfg:
                print(f"found {adv.local_name} ({d.address}, rssi {adv.rssi})")
                mfg = adv.manufacturer_data.get(0x00AB)
                if mfg:
                    print(f"  adv mfg data: {mfg.hex()} (key=0x{mfg[0]:02x})")
                return d
        print("not seen yet, rescanning (is the ESP32 unplugged?)")


async def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--interval", type=float, default=1.0)
    ap.add_argument("--log", default=None)
    args = ap.parse_args()
    log_path = args.log or datetime.datetime.now().strftime("bluefrog-%Y%m%d-%H%M%S.jsonl")

    dev = await find_dongle()
    cap = Capture(log_path)
    print(f"logging every read to {log_path}")

    async with BleakClient(dev) as client:
        # Enumerate the whole service: poll everything readable, not just the
        # characteristics public RE knows about.
        chars = []
        for service in client.services:
            if service.uuid.lower() != SERVICE:
                continue
            for c in service.characteristics:
                u = c.uuid.lower()
                name = NAMES.get(u, f"UNK_{u[:8]}")
                print(f"  characteristic {u[:8]} ({name}) props={'/'.join(c.properties)} handle={c.handle}")
                if "read" in c.properties:
                    chars.append((u, name))

        about_raw = bytes(await client.read_gatt_char(ABOUT))
        key = about_raw[0]
        cap.key = key
        print(f"ABOUT: key=0x{key:02x} article={int.from_bytes(about_raw[4:6], 'little')} "
              f"machine={int.from_bytes(about_raw[6:8], 'little')} raw={about_raw.hex()}")

        stop = asyncio.Event()

        async def heartbeat():
            while not stop.is_set():
                await client.write_gatt_char(P_MODE, encode_command(HEARTBEAT_PLAIN, key), response=True)
                try:
                    await asyncio.wait_for(stop.wait(), HEARTBEAT_EVERY)
                except asyncio.TimeoutError:
                    pass

        hb = asyncio.create_task(heartbeat())
        print(f"connected; polling {len(chars)} characteristics every {args.interval} s. "
              f"Brew something! (Ctrl-C to stop)\n")

        tick = 0
        try:
            while True:
                for u, name in chars:
                    if u == ABOUT:
                        continue  # static, already captured
                    if u == STATS_DATA and tick % 10 != 0:
                        continue  # 200-byte blob, sample it at 0.1 Hz
                    try:
                        raw = bytes(await client.read_gatt_char(u))
                    except Exception as e:  # noqa: BLE001 — log and keep polling
                        print(f"{ts()} {name:<13} read failed: {e}")
                        continue
                    cap.record(name, raw, enc_dec(raw, key))
                tick += 1
                await asyncio.sleep(args.interval)
        except (KeyboardInterrupt, asyncio.CancelledError):
            pass
        finally:
            stop.set()
            await hb
            try:
                await client.write_gatt_char(P_MODE, encode_command(GOODBYE_PLAIN, key), response=True)
                print("goodbye sent")
            except Exception:
                pass


if __name__ == "__main__":
    try:
        asyncio.run(main())
    except KeyboardInterrupt:
        print("\nstopped")
