#!/usr/bin/env python3
"""Capture a full cleaning cycle: snapshot every statistics bank, watch the
whole programme at 1 Hz, snapshot again, and report what moved.

The weekly clean is the only routine event that exercises the half of this
protocol brewing never touches, so it is worth a script of its own:

1. **It pins `MAINTENANCE_KINDS`.** The mode-4 response is six 2-byte values
   whose order came from protocol-bt-cpp rather than from observation. A clean
   should increment exactly one of them; whichever moves *is* "cleaning", and
   the rest of the ordering becomes a great deal more believable for it.
2. **It gives mode 8 a meaning.** The wear-percentage response is captured but
   unparsed — three values against six kinds. A clean should reset or move
   whichever of them tracks cleaning, which says what the three are.
3. **It is where the unseen phases live.** Seven of ~70 `PROGRESS_STATE_INTAKE`
   values are named, all of them from brewing or rinsing. The cleaning
   programme walks through its own sequence of states, step by step.
4. **It is the best chance for the blank characteristics to say something.**
   `5a401532`, `5a401535` and `P_MODE_READ` have read all-zero through every
   session so far, all of them brewing sessions. Entering the machine's
   programme menu should at minimum raise the `program_mode` alert (bit 29),
   which nothing has yet observed either.
5. **It says whether a clean touches the counters** — the daily bank especially,
   which nothing has watched across one.

Preconditions are the usual ones: run from a Mac with the ESP32 unplugged, the
dongle serves a single central. A clean takes 15-20 minutes, so this script
tolerates the link dropping and reconnects rather than losing the session; the
"before" snapshot is written to the log as soon as it is taken, so even a hard
failure keeps it.

Usage: python3 bluefrog_clean.py [--log FILE] [--interval 1.0]
"""

import argparse
import asyncio
import datetime

from bleak import BleakClient

from bluefrog_capture import (
    ABOUT,
    GOODBYE_PLAIN,
    NAMES,
    P_MODE,
    SERVICE,
    encode_command,
    find_dongle,
)
from bluefrog_probe import (
    BOLD,
    QUERY_LIFETIME,
    QUERY_MAINTENANCE,
    QUERY_WEAR_PERCENT,
    Probe,
    ask,
    counter_map,
    heartbeat,
    poller,
    stats_query_bytes,
)

# Wire order from protocol-bt-cpp's StatParseMode handling, mirrored from
# `jura_protocol::stats::MAINTENANCE_KINDS`. Never verified against a machine
# doing the thing being counted — which is exactly what this script is for.
MAINTENANCE_KINDS = [
    "cleaning",
    "filter_change",
    "descaling",
    "cappuccino_rinse",
    "coffee_rinse",
    "cappuccino_clean",
]

BANKS = [
    (0x01, QUERY_LIFETIME, "lifetime counters"),
    (0x04, QUERY_MAINTENANCE, "maintenance counters"),
    (0x08, QUERY_WEAR_PERCENT, "maintenance wear %"),
    (0x10, stats_query_bytes(0x10), "daily / resettable counters"),
    (0x40, stats_query_bytes(0x40), "mode 0x40 (two blocks, unidentified)"),
]


async def snapshot(probe: Probe, label: str) -> dict[int, bytes | None]:
    """Read every statistics bank in turn, tagging the log with `label`."""
    probe.stage = label
    out: dict[int, bytes | None] = {}
    for mode, query, description in BANKS:
        blob = await probe.stats_query(query)
        out[mode] = blob
        head = "no answer" if blob is None else blob[:16].hex()
        probe.note(f"{label}: mode {mode:#04x} ({description}) -> {head}")
    return out


def maintenance_values(blob: bytes | None) -> list[int] | None:
    if not blob or len(blob) < 12:
        return None
    return [int.from_bytes(blob[i : i + 2], "big") for i in range(0, 12, 2)]


def report(before: dict[int, bytes | None], after: dict[int, bytes | None]) -> list[str]:
    """The whole point of the exercise: what a clean actually moves."""
    lines: list[str] = []

    b, a = maintenance_values(before.get(0x04)), maintenance_values(after.get(0x04))
    if b and a:
        lines.append("maintenance counters (mode 0x04):")
        moved = []
        for i, (was, now) in enumerate(zip(b, a)):
            name = MAINTENANCE_KINDS[i] if i < len(MAINTENANCE_KINDS) else f"slot {i}"
            flag = ""
            if now != was:
                flag = "   <-- MOVED"
                moved.append((i, name, was, now))
            lines.append(f"    [{i}] {name:<18} {was:6d} -> {now:6d}{flag}")
        if len(moved) == 1:
            i, name, was, now = moved[0]
            lines.append(
                f"  => exactly one slot moved: index {i}, which this table calls "
                f"'{name}' ({was} -> {now})."
            )
            lines.append(
                "     That is the slot the table calls 'cleaning', so the wire order is"
                "\n     confirmed at that index and the rest of it gains real credibility."
                if name == "cleaning"
                else "     That is NOT the slot the table calls 'cleaning'. The wire order"
                f"\n     borrowed from protocol-bt-cpp is wrong here: index {i} is cleaning."
            )
        elif not moved:
            lines.append("  => nothing moved. Did the clean actually complete?")
        else:
            lines.append(f"  => {len(moved)} slots moved, so a clean is not a single counter.")

    for mode in (0x08, 0x40):
        was, now = before.get(mode), after.get(mode)
        if was and now:
            head_w, head_n = was[:12].hex(), now[:12].hex()
            verdict = "unchanged" if head_w == head_n else "CHANGED"
            lines.append(f"mode {mode:#04x}: {head_w} -> {head_n}  ({verdict})")

    for mode, label in ((0x01, "lifetime"), (0x10, "daily")):
        cb, ca = counter_map(before.get(mode)), counter_map(after.get(mode))
        if cb and ca:
            diff = {k: (cb.get(k, 0), ca[k]) for k in ca if ca[k] != cb.get(k)}
            if diff:
                lines.append(
                    f"{label} counters moved: "
                    + ", ".join(f"{k:#04x} {w}->{n}" for k, (w, n) in sorted(diff.items()))
                )
            else:
                lines.append(f"{label} counters: unchanged across the clean")
    return lines


async def run_session(dev, log_path: str, interval: float, state: dict):
    """One connected session. Returns True when the capture is complete."""
    async with BleakClient(dev) as client:
        chars = []
        for service in client.services:
            if service.uuid.lower() != SERVICE:
                continue
            for c in service.characteristics:
                u = c.uuid.lower()
                if "read" in c.properties:
                    chars.append((u, NAMES.get(u, f"UNK_{u[:8]}")))

        about = bytes(await client.read_gatt_char(ABOUT))
        probe = Probe(client, about[0], log_path)
        probe.record("ABOUT", about, about, note="unencoded")
        article = int.from_bytes(about[4:6], "little")
        print(f"connected: key=0x{about[0]:02x} article={article} "
              f"serial={int.from_bytes(about[8:10], 'little')}")

        stop = asyncio.Event()
        tasks = [
            asyncio.create_task(heartbeat(probe, stop)),
            asyncio.create_task(poller(probe, chars, interval, stop)),
        ]
        try:
            if "before" not in state:
                state["before"] = await snapshot(probe, "before")
                print(f"\n{BOLD}Baseline captured.{RESET}\n")

            probe.stage = "cleaning"
            print(f"{BOLD}Start the machine's cleaning programme now.{RESET}")
            print("  Everything is being logged; new phase bytes and alert edges print live.")
            print("  Follow the machine's prompts as normal (tablet, tray, and so on).\n")
            await ask("  press Enter when the cleaning programme has FINISHED: ")

            state["after"] = await snapshot(probe, "after")
            return True
        finally:
            stop.set()
            for t in tasks:
                t.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)
            try:
                await client.write_gatt_char(
                    P_MODE, encode_command(GOODBYE_PLAIN, probe.key), response=True
                )
            except Exception:  # noqa: BLE001
                pass


async def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--interval", type=float, default=1.0)
    ap.add_argument("--log", default=None)
    ap.add_argument("--reconnects", type=int, default=5)
    args = ap.parse_args()
    log_path = args.log or datetime.datetime.now().strftime("bluefrog-clean-%Y%m%d-%H%M%S.jsonl")

    dev = await find_dongle()
    print(f"logging to {log_path}")
    state: dict = {}

    # A clean runs 15-20 minutes and the link may not. The baseline lives in
    # `state` (and in the log) across attempts, so a drop costs the polling in
    # between rather than the whole session.
    for attempt in range(1, args.reconnects + 1):
        try:
            if await run_session(dev, log_path, args.interval, state):
                break
        except Exception as e:  # noqa: BLE001
            print(f"\n{BOLD}link lost ({e}){RESET} — reconnecting "
                  f"(attempt {attempt}/{args.reconnects})")
            await asyncio.sleep(3.0)
    else:
        print("gave up reconnecting; the log holds everything captured so far")

    if "before" in state and "after" in state:
        print(f"\n{BOLD}=== what the clean moved ==={RESET}\n")
        for line in report(state["before"], state["after"]):
            print("  " + line)
    print(f"\nlog: {log_path}")


if __name__ == "__main__":
    try:
        asyncio.run(main())
    except KeyboardInterrupt:
        print("\nstopped")
