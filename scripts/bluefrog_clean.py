#!/usr/bin/env python3
"""Capture a full care programme: snapshot every statistics bank, watch the
whole programme at 1 Hz, snapshot again, and report what moved.

The weekly clean and the descale are the only routine events that exercise the
half of this protocol brewing never touches, so they are worth a script of
their own:

1. **It pins `MAINTENANCE_KINDS`.** The mode-4 response is six 2-byte values
   whose order came from protocol-bt-cpp rather than from observation. A
   programme should increment exactly one of them; whichever moves *is* the
   kind that ran. The 2026-09-21 descale pinned index 2 (and index 4, from the
   rinse the programme ends with); indices 0, 1, 3 and 5 are still borrowed.
2. **It gives mode 8 a meaning.** Answered 2026-09-21: six 1-byte values on
   the same index as mode 4, each the percent of that service interval used
   up, `0xff` where the machine tracks no interval. The descale byte read 100
   before and 0 after.
3. **It is where the unseen phases live.** Seven of ~70 `PROGRESS_STATE_INTAKE`
   values were named from brewing and rinsing; the programme frame (`0x54`
   waiting, `0x04`/`0x01`/`0x02` running, `0x56` then `0x65` finishing, product
   byte `0x25`) is recorded now but no phase in it is resolved to a step.
4. **It is the best chance for the blank characteristics to say something.**
   `5a401532`, `5a401535` and `P_MODE_READ` have read all-zero through every
   session, programmes included, and a programme does **not** raise the
   `program_mode` alert (bit 29) — so that was never the way to detect one.
5. **It says whether a programme touches the counters** — the daily bank
   especially, which nothing has watched across one. Note that the counter
   banks (modes 1, 0x10, 0x40) often refuse to answer at all while the machine
   is inside a programme; only modes 4 and 8 stay reliable.

Preconditions are the usual ones: run from a Mac with the ESP32 unplugged, the
dongle serves a single central. A clean takes 15-20 minutes, so this script
tolerates the link dropping and reconnects rather than losing the session; the
"before" snapshot is written to the log as soon as it is taken, so even a hard
failure keeps it. `--kind` names the programme being run, so the report can say
whether the slot that moved is the one the table predicts.

Usage: python3 bluefrog_clean.py [--kind cleaning] [--log FILE] [--interval 1.0]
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
    RESET,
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
# `jura_protocol::stats::MAINTENANCE_KINDS`. Index 2 is verified (a descale on
# 2026-09-21 moved it) and index 4 with it (the rinse that programme ends on);
# the other four are still the borrowed order, which is what this script is
# for.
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


def report(
    before: dict[int, bytes | None], after: dict[int, bytes | None], kind: str
) -> list[str]:
    """The whole point of the exercise: what the programme actually moves."""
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
                f"     That is the slot the table calls '{kind}', so the wire order is"
                "\n     confirmed at that index and the rest of it gains real credibility."
                if name == kind
                else f"     That is NOT the slot the table calls '{kind}'. The wire order"
                f"\n     borrowed from protocol-bt-cpp is wrong here: index {i} is {kind}."
            )
        elif not moved:
            lines.append(f"  => nothing moved. Did the {kind} actually complete?")
        else:
            lines.append(
                f"  => {len(moved)} slots moved, so a {kind} is not a single counter."
            )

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
                lines.append(f"{label} counters: unchanged across the {kind}")
    return lines


async def run_session(dev, log_path: str, interval: float, state: dict, kind: str):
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
            if state["before"]:
                print(f"{BOLD}Start the machine's {kind} programme now.{RESET}")
                print("  Follow the machine's prompts as normal (tablet, tray, and so on).")
            else:
                print(f"{BOLD}Logging the {kind} programme already in progress.{RESET}")
            print("  Everything is being logged; new phase bytes and alert edges print live.\n")

            # One stdin reader for the whole run, not one per connection: a
            # thread blocked on `input` cannot be cancelled, so a second
            # session must inherit the first session's prompt rather than
            # start a rival reader on the same terminal.
            if "finished" not in state:
                state["finished"] = asyncio.create_task(
                    ask(f"  press Enter when the {kind} programme has FINISHED: ")
                )
            lost = asyncio.create_task(probe.lost.wait())
            done, _ = await asyncio.wait(
                {state["finished"], lost}, return_when=asyncio.FIRST_COMPLETED
            )
            lost.cancel()
            if state["finished"] not in done:
                raise ConnectionError("link dropped while logging the programme")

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
    ap.add_argument(
        "--kind",
        choices=MAINTENANCE_KINDS,
        default="cleaning",
        help="which care programme is being run; names the slot the report expects to move",
    )
    ap.add_argument(
        "--skip-before",
        action="store_true",
        help="join a programme already in progress: no baseline, go straight to logging",
    )
    args = ap.parse_args()
    log_path = args.log or datetime.datetime.now().strftime("bluefrog-clean-%Y%m%d-%H%M%S.jsonl")

    dev = await find_dongle()
    print(f"logging to {log_path}")
    state: dict = {}
    if args.skip_before:
        # An empty (not absent) baseline: `report` reads it with .get, so the
        # diff quietly drops to whatever the "after" snapshot can say alone.
        state["before"] = {}
        print(f"{BOLD}joining a {args.kind} in progress{RESET} — no baseline snapshot")

    # A clean runs 15-20 minutes and the link may not. The baseline lives in
    # `state` (and in the log) across attempts, so a drop costs the polling in
    # between rather than the whole session.
    for attempt in range(1, args.reconnects + 1):
        try:
            if await run_session(dev, log_path, args.interval, state, args.kind):
                break
        except Exception as e:  # noqa: BLE001
            print(f"\n{BOLD}link lost ({e}){RESET} — reconnecting "
                  f"(attempt {attempt}/{args.reconnects}); the prompt above stays live")
            await asyncio.sleep(3.0)
    else:
        print("gave up reconnecting; the log holds everything captured so far")

    if "before" in state and "after" in state:
        print(f"\n{BOLD}=== what the {args.kind} moved ==={RESET}\n")
        for line in report(state["before"], state["after"], args.kind):
            print("  " + line)
    print(f"\nlog: {log_path}")


if __name__ == "__main__":
    try:
        asyncio.run(main())
    except KeyboardInterrupt:
        print("\nstopped")
