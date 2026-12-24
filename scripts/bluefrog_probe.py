#!/usr/bin/env python3
"""Scripted BlueFrog probing: a directed follow-up to `bluefrog_capture.py`.

Where the capture script polls passively and waits for something to happen,
this one walks a list of *experiments* — each with a question it answers and
a stage tag written into the log — while the same 1 Hz poll of every readable
characteristic runs underneath. Same preconditions: run it from a Mac with
the ESP32 unplugged, since the dongle serves one BLE central at a time.

The questions this round is meant to settle, in the order the stages run:

1. `ABOUT` bytes 3 and 12-26, which `MachineInfo::parse` skips and which no
   capture in this repo has ever recorded. Free: one read at connect.
2. Whether any characteristic supports notify. Public RE says poll-only; the
   GATT properties agree, but nobody has tried to subscribe.
3. Whether `5a401536`/`5a401537` are an *independent* always-lifetime view of
   the counters or merely a mirror of whatever the last query left in
   `STATS_DATA`. They are byte-identical halves of that blob in the
   2026-08-09 capture, so a maintenance query is what tells the two apart —
   and if they are independent, the counters become two plain reads with no
   write-then-poll and no sticky-0x0E race at all.
4. Whether those two halves track a brew *live*, with no query written.
5. The mode-8 (maintenance wear %) response shape, which `stats.rs` has a
   query constant for and no parser.
6. Whether the `0xfe` strength byte really means "knob at maximum"
   (`progress::KNOB_MAX_MARKER`) — the falsification test written down there,
   run as stages `pair-min` and `pair-max`.
7. What the PROGRESS step bytes 7-14 hold: byte 14 looks like
   `(total shots << 4) | current shot` and byte 11 like a step kind. A pair
   product settles the first; a water product the second.
8. More of the ~70-state phase enum, of which six values are mapped. A rinse
   and a power cycle are where the unseen states live.
9. What the unprobed statistics mode bits do (`--probe-unknown-modes`). The
   known selectors are 0x01, 0x04 and 0x08 — powers of two with 0x02 missing,
   which reads as a bitmask over statistics banks rather than an enum, and
   makes the daily-counter bank (`@TR:42`) something to *find* rather than
   guess at. This one writes selectors nobody has ever sent, so it re-reads
   the counters after each and stops at the first that moves one downwards.

Usage: python3 bluefrog_probe.py [--log FILE] [--interval 1.0]
       [--only stage,stage] [--probe-unknown-modes]
Ctrl-C stops after sending the goodbye frame; stages can also be skipped
individually at their prompt.
"""

import argparse
import asyncio
import datetime
import json
import sys

from bleak import BleakClient

from bluefrog_capture import (
    ABOUT,
    GOODBYE_PLAIN,
    HEARTBEAT_EVERY,
    HEARTBEAT_PLAIN,
    NAMES,
    P_MODE,
    SERVICE,
    STATS_CMD,
    STATS_DATA,
    SUFFIX,
    alert_mask,
    alert_names,
    enc_dec,
    encode_command,
    find_dongle,
    hexdiff,
    ts,
)

UNK_36 = "5a401536" + SUFFIX
UNK_37 = "5a401537" + SUFFIX

# `5a401537` is the *second* half of the 200-byte statistics blob, and the
# codec is position-dependent: its plaintext only appears if the nibble
# counter starts where the first half left off (100 bytes = 200 nibbles).
# Decoding it from zero is what made it look like noise in the 2026-08-09
# capture. Everything else starts at 0.
DECODE_OFFSET = {UNK_37: 200}

QUERY_LIFETIME = bytes([0x00, 0x00, 0x01, 0xFF, 0xFF])
QUERY_MAINTENANCE = bytes([0x00, 0x00, 0x04, 0x01, 0x00])
QUERY_WEAR_PERCENT = bytes([0x00, 0x00, 0x08, 0x01, 0x00])

# The three known mode selectors are 0x01, 0x04 and 0x08 — powers of two, with
# 0x02 conspicuously missing. That reads as a **bitmask of which statistics
# bank to return**, not an enum, which makes the unprobed bits the candidates
# worth spending a write on: 0x02 (the gap in the sequence) and 0x10 / 0x20 /
# 0x40 / 0x80 (everything above the known ones). `jura.py`'s daily-counter
# guess is 0x10, and it fits that reading rather than being an isolated hunch.
#
# Bytes 3-4 stay the all-products mask, as the lifetime query uses: the
# maintenance queries' `01 00` selects one bank, and a per-product bank
# answered under it would come back nearly empty and look like a refusal.
UNKNOWN_MODES = [0x02, 0x10, 0x20, 0x40, 0x80]


def stats_query_bytes(mode: int) -> bytes:
    return bytes([0x00, 0x00, mode, 0xFF, 0xFF])

STATS_POLL_TIMEOUT = 20.0
# Consecutive GATT failures that count as the link being gone even when bleak
# still calls the client connected (macOS answers "Service Discovery has not
# been performed yet" in that state, observed 2026-08-21).
FAIL_STREAK_LOST = 5
COMPLETION_MARKER = 0x0E
BUSY_MARKER = 0x0F

BOLD, DIM, CYAN, RESET = "\x1b[1m", "\x1b[2m", "\x1b[36;1m", "\x1b[0m"


class Probe:
    """The shared BLE connection, the log, and the stage the log is tagged with."""

    def __init__(self, client: BleakClient, key: int, log_path: str):
        self.client = client
        self.key = key
        self.log = open(log_path, "a", buffering=1)
        self.lock = asyncio.Lock()  # one GATT operation at a time
        self.stage = "connect"
        self.last: dict[str, bytes] = {}
        self.last_mask: int | None = None
        self.phases_seen: dict[int, str] = {}
        # Appended to the live alert and phase lines by a caller that has a
        # clock of its own, such as a programme's elapsed time.
        self.stamp = lambda: ""
        # A dropped link fails every read with the same message forever. The
        # poller cannot usefully carry on through that, so one failure that
        # looks like a disconnect ends the session and lets the caller
        # reconnect -- a 15-20 minute programme outlives more than one link.
        self.lost = asyncio.Event()
        self.fail_streak = 0

    def decode(self, uuid: str, raw: bytes) -> bytes:
        offset = DECODE_OFFSET.get(uuid, 0)
        if not offset:
            return enc_dec(raw, self.key)
        # Decode a padded buffer so the shuffle's counter reaches `raw` having
        # already walked `offset` nibbles, then drop the padding.
        pad = bytes(offset // 2)
        return enc_dec(pad + raw, self.key)[len(pad) :]

    def record(self, name: str, raw: bytes, decoded: bytes, *, note: str | None = None):
        entry = {
            "t": datetime.datetime.now().isoformat(),
            "stage": self.stage,
            "char": name,
            "raw": raw.hex(),
            "decoded": decoded.hex(),
        }
        if note:
            entry["note"] = note
        self.log.write(json.dumps(entry) + "\n")

    def note(self, text: str, **extra):
        """A marker record: what the operator was asked to do, and when."""
        self.log.write(
            json.dumps(
                {
                    "t": datetime.datetime.now().isoformat(),
                    "stage": self.stage,
                    "char": "#note",
                    "note": text,
                    **extra,
                }
            )
            + "\n"
        )
        print(f"{ts()} {CYAN}{'#note':<13}{RESET} {text}")

    def show(self, name: str, decoded: bytes):
        before = self.last.get(name)
        if decoded == before:
            return
        print(f"{ts()} {name:<13} {hexdiff(decoded, before)}")
        self.last[name] = decoded

        if name == "STATUS":
            mask = alert_mask(decoded)
            if mask != self.last_mask:
                prev = self.last_mask or 0
                edges = " ".join(
                    [f"+{n}" for n in alert_names(mask & ~prev)]
                    + [f"-{n}" for n in alert_names(prev & ~mask)]
                )
                print(f"{ts()} {'ALERTS':<13} {edges}{self.stamp()}")
                self.last_mask = mask

        # The phase enum is one of the things this round is hunting, so a
        # value no capture has shown before is worth shouting about rather
        # than leaving to be noticed in the log afterwards.
        if name == "PROGRESS" and len(decoded) > 2:
            phase = decoded[1]
            if phase not in self.phases_seen:
                self.phases_seen[phase] = self.stage
                known = {0x39: "grinding", 0x3C: "pouring", 0x3E: "finished",
                         0x40: "heating", 0x41: "pouring (water)", 0x70: "cleaning start"}
                label = known.get(phase, f"{BOLD}UNMAPPED{RESET}")
                print(f"{ts()} {CYAN}{'PHASE':<13}{RESET} 0x{phase:02x} {label} "
                      f"(product 0x{decoded[2]:02x}, steps {decoded[7:15].hex()})"
                      f"{self.stamp()}")

    def failed(self, name: str, e: Exception):
        """A GATT operation failed: transient, or the whole link going away."""
        self.fail_streak += 1
        if self.lost.is_set():
            return
        gone = not self.client.is_connected or self.fail_streak >= FAIL_STREAK_LOST
        if gone:
            print(f"{ts()} {BOLD}link lost{RESET} on {name}: {e}")
            self.note(f"link lost on {name} after {self.fail_streak} failure(s): {e}")
            self.lost.set()
        elif self.fail_streak <= 3:
            print(f"{ts()} {name:<13} read failed: {e}")

    async def read(self, uuid: str, name: str, *, note: str | None = None) -> bytes | None:
        async with self.lock:
            try:
                raw = bytes(await self.client.read_gatt_char(uuid))
            except Exception as e:  # noqa: BLE001 — a failed read is data too
                self.failed(name, e)
                return None
        self.fail_streak = 0
        decoded = self.decode(uuid, raw)
        self.record(name, raw, decoded, note=note)
        self.show(name, decoded)
        return decoded

    async def write(self, uuid: str, plain: bytes, name: str):
        async with self.lock:
            await self.client.write_gatt_char(uuid, encode_command(plain, self.key), response=True)
        self.record(f"{name}<-write", plain, plain, note="plaintext of an outgoing command")
        print(f"{ts()} {name:<13} {DIM}wrote {plain.hex()}{RESET}")

    async def stats_query(self, plain: bytes) -> bytes | None:
        """Write a statistics query and wait for the answer that belongs to it.

        Uses the byte-1 mode echo found in the 2026-08-09 capture as the ready
        check: a completion read-back is `0e <mode> ...`, so requiring the mode
        to match is the exact test the sticky-0x0E marker cannot give on its
        own. If that echo does not hold up here, this stage is also the thing
        that says so.
        """
        mode = plain[2]
        await self.write(STATS_CMD, plain, "STATS_CMD")
        deadline = asyncio.get_event_loop().time() + STATS_POLL_TIMEOUT
        polls = 0
        while asyncio.get_event_loop().time() < deadline:
            await asyncio.sleep(0.5)
            polls += 1
            decoded = await self.read(STATS_CMD, "STATS_CMD")
            if decoded and len(decoded) >= 2 and decoded[0] == COMPLETION_MARKER:
                if decoded[1] == mode:
                    self.note(f"mode {mode:#04x} completed after {polls} poll(s), byte-1 echo matched")
                    return await self.read(STATS_DATA, "STATS_DATA", note=f"answer to mode {mode:#04x}")
                self.note(f"mode {mode:#04x}: sticky completion still echoing {decoded[1]:#04x}")
            elif decoded and len(decoded) >= 2 and decoded[0] == BUSY_MARKER and decoded[1] == mode:
                # 2026-08-21: mid-cleaning, every bank read back `0f <mode> ...`
                # -- byte 0 one greater than the completion marker, byte 1 the
                # right mode echo -- and `STATS_DATA` never moved off the
                # previous session's answer. So this is the query being taken
                # up and refused, not completed: worth naming in the log, not
                # worth believing the buffer over.
                if polls == 1:
                    self.note(f"mode {mode:#04x}: read-back {BUSY_MARKER:#04x} (query taken up, "
                              "answer withheld -- machine busy in a programme?)")
        self.note(f"mode {mode:#04x} never completed within {STATS_POLL_TIMEOUT} s")
        return None


async def poller(probe: Probe, chars: list[tuple[str, str]], interval: float, stop: asyncio.Event):
    """The 1 Hz background poll, running underneath every stage."""
    tick = 0
    while not (stop.is_set() or probe.lost.is_set()):
        for uuid, name in chars:
            if stop.is_set() or probe.lost.is_set():
                return
            if uuid == ABOUT:
                continue  # static, read once at connect
            if uuid in (STATS_DATA, UNK_36, UNK_37) and tick % 10 != 0:
                continue  # 100/200-byte blobs, sample at 0.1 Hz
            await probe.read(uuid, name)
        tick += 1
        try:
            await asyncio.wait_for(stop.wait(), interval)
        except asyncio.TimeoutError:
            pass


async def heartbeat(probe: Probe, stop: asyncio.Event):
    while not (stop.is_set() or probe.lost.is_set()):
        async with probe.lock:
            try:
                await probe.client.write_gatt_char(
                    P_MODE, encode_command(HEARTBEAT_PLAIN, probe.key), response=True
                )
            except Exception as e:  # noqa: BLE001
                probe.failed("heartbeat", e)
        try:
            await asyncio.wait_for(stop.wait(), HEARTBEAT_EVERY)
        except asyncio.TimeoutError:
            pass


async def ask(prompt: str) -> str:
    """Prompt without blocking the poller."""
    return (await asyncio.to_thread(input, prompt)).strip().lower()


# --- the strength sweep ------------------------------------------------------

# Bytes 3-4 carry a plain half-bean count on single products and a marker on
# pair products (0x80 at the knob's bottom notch, 0xfe at its top, nothing
# known between). What settles the scale is the values in between.
#
# **Strength is a mid-brew control on this machine**, not a setting chosen
# beforehand: the knob is turned during the GRIND to set that cup's strength,
# and during the POUR it sets that cup's volume. Both are per-cup and both are
# ordinary use -- the stored defaults live in an advanced settings menu that
# none of this goes near. So one brew per product is enough: the operator walks
# the knob across its notches while the grinder runs, and the payload tracks it
# live, which the 2026-08-09 capture already showed it does.
SWEEP = [
    ("pair", "a PAIR product (2 Espressi / 2 Ristretti / 2 Coffee)"),
    ("single", "a SINGLE Espresso"),
    ("doppio", "an Espresso Doppio"),
]

GRIND_PHASE, POUR_PHASES = 0x39, (0x3C, 0x41)
TERMINAL_PHASE = 0x3E

# The grind is short and the knob is being walked through five positions inside
# it, so the 1 Hz background poll would catch those positions only by luck.
# This stage reads PROGRESS itself, fast, for as long as the brew lasts.
SWEEP_POLL_HZ = 5.0


async def collect_strengths(probe: Probe, kind: str, timeout: float = 150.0):
    """Fast-poll PROGRESS for a whole brew, keeping every distinct recipe seen."""
    seen: list[tuple[int, int, int]] = []  # (phase, byte 3, byte 4)
    deadline = asyncio.get_event_loop().time() + timeout
    started = False
    while asyncio.get_event_loop().time() < deadline:
        d = await probe.read(PROGRESS, "PROGRESS")
        if d and len(d) >= 17:
            phase, product, b3, b4 = d[1], d[2], d[3], d[4]
            if phase in (GRIND_PHASE, *POUR_PHASES) and product != 0:
                started = True
                row = (phase, b3, b4)
                if row not in seen:
                    seen.append(row)
                    probe.note(
                        f"{kind}: phase {phase:#04x} strength bytes "
                        f"{b3:#04x}/{b4:#04x} (product {product:#04x})",
                        kind=kind, product=product, phase=phase,
                        strength1=b3, strength2=b4,
                    )
                    print(f"      {b3:#04x} / {b4:#04x}   (phase {phase:#04x})")
            elif started and (phase == TERMINAL_PHASE or d[15] == 1):
                break
        await asyncio.sleep(1.0 / SWEEP_POLL_HZ)
    return seen


async def stage_strength_sweep(probe: Probe):
    summary: dict[str, list[tuple[int, int, int]]] = {}
    for kind, description in SWEEP:
        probe.stage = f"sweep-{kind}"
        print(f"\n  {BOLD}{kind}{RESET}")
        print(f"    1. Start {description}.")
        print(f"    2. {BOLD}While the grinder runs{RESET}, turn the strength knob all the way")
        print("       from its lowest notch to its highest, pausing about a second at each.")
        print("    3. Then leave it alone and let the brew finish: during the pour the same")
        print("       knob sets volume, which would only add noise to this reading.")
        answer = await ask("    press Enter the moment you start it (or 's' to skip): ")
        if answer == "s":
            probe.note(f"{kind} SKIPPED")
            continue

        print("    reading (each distinct value appears as it arrives):")
        seen = await collect_strengths(probe, kind)
        summary[kind] = seen
        if not seen:
            print(f"    {BOLD}nothing captured{RESET} -- was the brew started?")

    probe.stage = "sweep-done"
    print(f"\n  {BOLD}sweep complete.{RESET}\n")
    for kind, seen in summary.items():
        grind = sorted({(b3, b4) for ph, b3, b4 in seen if ph == GRIND_PHASE})
        print(f"    {kind:<7} during the grind: "
              + (", ".join(f"{a:#04x}/{b:#04x}" for a, b in grind) or "nothing"))
    print("\n  Five distinct pair values between 0x80 and 0xfe settle the scale; the")
    print("  single says whether plain half-beans hold across the same range, and the")
    print("  doppio says whether being a pair or being two-shot is what switches it.")


# --- the stages --------------------------------------------------------------


async def stage_notify_probe(probe: Probe, chars):
    """Public RE says poll-only. Nobody has actually tried to subscribe."""
    for uuid, name in chars:
        async with probe.lock:
            try:
                await probe.client.start_notify(uuid, lambda _c, d: None)
                await probe.client.stop_notify(uuid)
                probe.note(f"{name} ACCEPTED a notify subscription", char=name)
            except Exception as e:  # noqa: BLE001 — the expected outcome
                probe.record(f"{name}<-notify", b"", b"", note=f"refused: {e}")


def check_block_zero(probe: Probe, blob: bytes | None):
    """Re-test "block 0 = sum of the product counters, truncated to 16 bits".

    That reading came from one machine's two readings ten days apart, where
    the difference was exactly 65536 on both dates. A *second* machine is an
    independent test of it, and this one may not even have wrapped yet — under
    65536 lifetime products, block 0 should equal the sum outright.
    """
    if not blob or len(blob) < 192:
        return
    blocks = [int.from_bytes(blob[i : i + 3], "big") for i in range(0, 192, 3)]
    total = blocks[0]
    products = {i: v for i, v in enumerate(blocks) if i and v not in (0xFFFF, 0xFFFFFF)}
    summed = sum(products.values())
    wraps, remainder = divmod(summed, 65536)
    verdict = (
        f"HOLDS ({wraps} wrap(s))" if remainder == total else f"FAILS (sum%65536={remainder})"
    )
    probe.note(
        f"block 0 = {total}, sum of {len(products)} product counters = {summed} -> {verdict}",
        block0=total,
        product_sum=summed,
        products={f"{c:#04x}": v for c, v in sorted(products.items())},
    )


async def stage_stats_views(probe: Probe):
    """Are 5a401536/37 an independent lifetime view, or a mirror of STATS_DATA?

    Ask for the lifetime blob, snapshot all three; then ask for maintenance
    and snapshot again. If 36/37 still read as counters while STATS_DATA has
    turned into the six maintenance values, they are their own view — and the
    firmware can drop the whole write-then-poll handshake for counters.
    """
    check_block_zero(probe, await probe.stats_query(QUERY_LIFETIME))
    await probe.read(UNK_36, "UNK_5a401536", note="after a lifetime query")
    await probe.read(UNK_37, "UNK_5a401537", note="after a lifetime query")

    await probe.stats_query(QUERY_MAINTENANCE)
    await probe.read(UNK_36, "UNK_5a401536", note="after a maintenance query — mirror or not?")
    await probe.read(UNK_37, "UNK_5a401537", note="after a maintenance query — mirror or not?")

    probe.note("mode 8 (maintenance wear %) has a query constant and no parser; capturing its shape")
    await probe.stats_query(QUERY_WEAR_PERCENT)

    # Leave the machine's own buffer holding counters again, so a stage that
    # follows does not inherit a maintenance blob.
    await probe.stats_query(QUERY_LIFETIME)


def counter_map(blob: bytes | None) -> dict[int, int] | None:
    """The lifetime blob as {block index: value}, unset slots dropped."""
    if not blob or len(blob) < 192:
        return None
    blocks = {
        i // 3: int.from_bytes(blob[i : i + 3], "big") for i in range(0, 192, 3)
    }
    return {k: v for k, v in blocks.items() if v not in (0xFFFF, 0xFFFFFF)}


async def stage_unknown_modes(probe: Probe):
    """Sweep the unprobed bits of the statistics mode byte.

    Every one of these is a write with a selector no public source has ever
    sent, so the thing to be afraid of is not a garbage answer but a mode that
    *resets* a bank instead of reading it. The counters are this project's
    whole dataset and the machine has no undo.

    So the sweep re-reads the lifetime counters after every single unknown
    mode and compares them against the baseline. A counter that **fell** is
    the signature of a reset, and one is enough to abandon the rest of the
    sweep — the point of checking between writes rather than at the end is to
    lose one bank at most instead of five. Counters that *rise* are fine and
    expected: someone may well pull a coffee while this runs.
    """
    baseline = counter_map(await probe.stats_query(QUERY_LIFETIME))
    if baseline is None:
        probe.note("no readable baseline — refusing to send unknown mode selectors")
        return
    probe.note(
        f"baseline captured: {len(baseline)} counters, total {baseline.get(0)}",
        baseline={f"{c:#04x}": v for c, v in sorted(baseline.items())},
    )

    for mode in UNKNOWN_MODES:
        probe.note(f"sending UNVERIFIED mode {mode:#04x} (mask ff ff)")
        answer = await probe.stats_query(stats_query_bytes(mode))
        if answer is None:
            probe.note(f"mode {mode:#04x}: no completion — the dongle ignored it")
        else:
            nonzero = sum(1 for b in answer if b)
            probe.note(
                f"mode {mode:#04x} answered: {len(answer)} bytes, {nonzero} non-zero",
                head=answer[:24].hex(),
            )
            await probe.read(UNK_36, "UNK_5a401536", note=f"after mode {mode:#04x}")

        after = counter_map(await probe.stats_query(QUERY_LIFETIME))
        if after is None:
            probe.note(f"mode {mode:#04x}: counters unreadable afterwards — STOPPING the sweep")
            return
        fell = {c: (v, after.get(c)) for c, v in baseline.items() if after.get(c, v) < v}
        if fell:
            probe.note(
                f"{BOLD}mode {mode:#04x} MOVED COUNTERS DOWNWARDS — stopping the sweep{RESET}",
                fell={f"{c:#04x}": {"was": w, "now": n} for c, (w, n) in fell.items()},
            )
            print(f"\n{BOLD}!! mode {mode:#04x} looks like a RESET, not a query.{RESET}\n"
                  f"   Fell: " + ", ".join(f"{c:#04x} {w}->{n}" for c, (w, n) in fell.items()) +
                  "\n   The baseline is in the log; no further unknown modes will be sent.\n")
            return
        probe.note(f"mode {mode:#04x}: counters intact, continuing")
        baseline = after  # absorb any genuine brew that landed mid-sweep

    probe.note("unknown-mode sweep finished with every counter intact")


async def stage_counter_liveness(probe: Probe):
    """Do 36/37 move on their own when a brew lands, with no query written?"""
    before = await probe.read(UNK_36, "UNK_5a401536", note="before the brew")
    await ask("  brew ANY drink, wait for it to finish, then press Enter: ")
    after = await probe.read(UNK_36, "UNK_5a401536", note="after the brew, no query written")
    if before and after:
        probe.note(
            "36 changed across the brew with no query written"
            if before != after
            else "36 unchanged across the brew — it needs a query to refresh"
        )


STAGES = [
    (
        "notify",
        "Probing every characteristic for notify support (no action needed).",
        None,
    ),
    (
        "stats-views",
        "Statistics views: lifetime vs maintenance vs 5a401536/37 (no action needed).",
        None,
    ),
    (
        "counter-live",
        "Do the counter halves update live, with no query written?",
        None,
    ),
    (
        "pair-min",
        "THE FALSIFICATION TEST. Set the strength knob to its MINIMUM notch, then\n"
        "  brew a pair product (2 Espressi, 2 Coffee or 2 Ristretti). If byte 3\n"
        "  still reads 0xfe at minimum strength, the 'knob at maximum' reading in\n"
        "  progress::KNOB_MAX_MARKER is dead and 0xfe means something else.\n"
        "  Also watch step byte 14: the guess is 0x21 then 0x22 across the shots.",
        "brew it, wait for it to finish, then press Enter",
    ),
    (
        "pair-max",
        "Same pair product again, knob at its MAXIMUM notch, for the other end of\n"
        "  the comparison.",
        "brew it, wait for it to finish, then press Enter",
    ),
    (
        "single-walk",
        "Strength walk: brew a single Espresso at MINIMUM, and if you have the\n"
        "  patience another at MAXIMUM. Nobody has ever watched byte 3 walk up to\n"
        "  0xfe as the knob turns, which is the evidence the marker hypothesis\n"
        "  most lacks.",
        "brew (one or both), then press Enter",
    ),
    (
        "water",
        "A water product (Hotwater Portion or the green-tea one) — the step bytes\n"
        "  read 0x22 at byte 11 and 0x00 at byte 14 for water, which is what makes\n"
        "  byte 14 look like a shot counter rather than a step count.",
        "brew it, then press Enter",
    ),
    (
        "rinse",
        "Press the machine's rinse button and let the rinse run. The phase enum has\n"
        "  ~70 states and six are mapped; the rinse sequence is where several of\n"
        "  the unseen ones live.",
        "run the rinse, then press Enter",
    ),
    (
        "power-cycle",
        "Switch the machine OFF, wait for it to finish its shutdown rinse, then\n"
        "  switch it back ON and let it heat up and rinse. Startup/heating/standby\n"
        "  phases are unmapped too. (The BLE link survives; the dongle stays\n"
        "  powered.)",
        "power cycle it, wait until it is ready, then press Enter",
    ),
]


SWEEP_STAGE = (
    "strength-sweep",
    "Three brews, walking the strength knob across its notches during each\n"
    "  grind, to settle how pair products encode strength. Strength is a mid-brew\n"
    "  control here, so this is ordinary use of the machine: the knob sets this\n"
    "  cup only, and the stored defaults live in a menu none of this touches.",
    None,
)


async def run_stages(probe: Probe, chars, only: set[str] | None, probe_modes: bool,
                     sweep_only: bool = False):
    if sweep_only:
        stages = [SWEEP_STAGE]
    else:
        stages = list(STAGES)
    if probe_modes and not sweep_only:
        stages.insert(
            2,
            (
                "unknown-modes",
                "Sweeping the unprobed statistics mode bits (0x02, 0x10, 0x20, 0x40, 0x80),\n"
                "  re-reading the counters after each one and stopping at the first sign of\n"
                "  a reset. No action needed — but leave the machine alone while it runs.",
                None,
            ),
        )

    for i, (name, description, action) in enumerate(stages, 1):
        if only and name not in only:
            continue
        probe.stage = name
        print(f"\n{BOLD}── stage {i}/{len(stages)}: {name} ──{RESET}\n  {description}\n")
        probe.note(f"stage {name} begins")

        if name == "notify":
            await stage_notify_probe(probe, chars)
        elif name == "stats-views":
            await stage_stats_views(probe)
        elif name == "unknown-modes":
            await stage_unknown_modes(probe)
        elif name == "strength-sweep":
            await stage_strength_sweep(probe)
        elif name == "counter-live":
            await stage_counter_liveness(probe)

        if action:
            answer = await ask(f"  {action} (or 's' to skip): ")
            if answer == "s":
                probe.note(f"stage {name} SKIPPED by the operator")
                continue
        probe.note(f"stage {name} ends")

    probe.stage = "done"


async def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--interval", type=float, default=1.0)
    ap.add_argument("--log", default=None)
    ap.add_argument("--only", default=None, help="comma-separated stage names to run")
    ap.add_argument(
        "--strength-sweep",
        action="store_true",
        help="run only the strength sweep: three brews with the knob walked across its "
        "notches during each grind (see SWEEP)",
    )
    ap.add_argument(
        "--probe-unknown-modes",
        action="store_true",
        help="sweep the unprobed statistics mode bits — writes selectors nobody has sent "
        "before, verifying the counters between each (see UNKNOWN_MODES)",
    )
    args = ap.parse_args()
    log_path = args.log or datetime.datetime.now().strftime("bluefrog-probe-%Y%m%d-%H%M%S.jsonl")
    only = set(args.only.split(",")) if args.only else None

    dev = await find_dongle()
    async with BleakClient(dev) as client:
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
        probe = Probe(client, key, log_path)
        print(f"logging to {log_path}")
        # ABOUT is unencoded, and bytes 3 and 12-26 have never been written
        # down anywhere in this repo. Log the whole thing verbatim.
        probe.record("ABOUT", about_raw, about_raw, note="unencoded; full raw for the unmapped bytes")
        article = int.from_bytes(about_raw[4:6], "little")
        print(f"ABOUT: key=0x{key:02x} article={article} "
              f"machine={int.from_bytes(about_raw[6:8], 'little')} "
              f"serial={int.from_bytes(about_raw[8:10], 'little')} raw={about_raw.hex()}")
        # Everything decoded so far — product codes, the 48-bit alert table, the
        # phase enum — comes from the EF562 machine XML, which article 15154
        # selects. A different article is a different XML and none of it
        # transfers automatically.
        if article != 15154:
            print(f"{BOLD}WARNING{RESET}: article {article} is not the EF562's 15154 — the "
                  f"product-code and alert tables in this repo may not apply to this machine.")

        stop = asyncio.Event()
        tasks = [
            asyncio.create_task(heartbeat(probe, stop)),
            asyncio.create_task(poller(probe, chars, args.interval, stop)),
        ]
        try:
            await run_stages(probe, chars, only, args.probe_unknown_modes, args.strength_sweep)
            print(f"\n{BOLD}all stages done{RESET} — phases seen this session: "
                  + ", ".join(f"0x{p:02x} ({s})" for p, s in sorted(probe.phases_seen.items())))
        except (KeyboardInterrupt, asyncio.CancelledError):
            pass
        finally:
            stop.set()
            for t in tasks:
                t.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)
            try:
                await client.write_gatt_char(P_MODE, encode_command(GOODBYE_PLAIN, key), response=True)
                print("goodbye sent")
            except Exception:  # noqa: BLE001
                pass
            print(f"log: {log_path}")


if __name__ == "__main__":
    try:
        asyncio.run(main())
    except KeyboardInterrupt:
        print("\nstopped", file=sys.stderr)
