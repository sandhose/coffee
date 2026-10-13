#!/usr/bin/env python3
"""Capture care programmes end to end: baseline the statistics banks while the
machine is idle, watch each programme at 1 Hz with the operator annotating what
the display asks for, snapshot again, and report what moved.

The weekly clean and the descale are the only routine events that exercise the
half of this protocol brewing never touches, so they are worth a script of
their own:

1. **It pins `MAINTENANCE_KINDS`.** The mode-4 response is six 2-byte values
   whose order came from protocol-bt-cpp rather than from observation. A
   programme should increment exactly one of them; whichever moves *is* the
   kind that ran. The descales pinned index 2 (and index 4, from the rinse the
   programme ends with); the clean that followed the 2026-10-13 descale pinned
   index 0. Indices 1, 3 and 5 are still borrowed.
2. **It says when the counters move.** Modes 4 and 8 answer from inside a
   programme, so they are re-read every `--mid-interval` seconds: the round at
   which the counter ticks and the wear byte resets places those events inside
   the programme rather than merely after it.
3. **It is where the unseen phases live.** Seven of ~70 `PROGRESS_STATE_INTAKE`
   values were named from brewing and rinsing; the programme frame (product
   byte `0x25`: `0x53` asking for the agent, `0x54` waiting, `0x04`/`0x01`/
   `0x02` running, `0x56` then `0x65` finishing) and the clean that can follow
   it (product `0x24`, `0x70` then `0x74` for most of ten minutes, ending on
   the idle flag) are recorded, but few phases are tied to a prompt. The
   operator's annotations are what do that.
4. **It is the best chance for the blank characteristics to say something.**
   `5a401532`, `5a401535` and `P_MODE_READ` have read all-zero through every
   session, programmes included, and a programme does **not** raise the
   `program_mode` alert (bit 29) — so that was never the way to detect one.

Preconditions are the usual ones: run from a Mac with the ESP32 unplugged, the
dongle serves a single central. A programme takes 15-30 minutes, so the script
tolerates the link dropping and reconnects; every snapshot is written to the
log as it is taken, so even a hard failure keeps what came before it.

How a session goes:

1. Start the script with the machine **idle** and leave it alone. It reads all
   five banks, retrying the ones the machine refuses — the counter banks (1,
   0x10, 0x40) go quiet inside a programme, which is why the baseline cannot be
   taken once the programme has begun. `skip` abandons a baseline that will not
   come; `--skip-before` joins a programme already running.
2. When it says so, enter the programme on the machine and follow its prompts.
3. Annotate as you go: every line typed is logged with the time since the
   programme started. Say what the display asks and what you did —
   `display: empty tray`, `did: poured solution`, `display: press rinse`.
4. Type `done` when the machine's display says the programme is over. Nothing
   else ends it, and the finish hint the script prints is only a hint.
5. It snapshots again, reports what moved, and asks for the next programme.
   When a clean is due at the end of a descale the machine runs it straight
   away, under product `0x24`; type `done` only once that is over too, and the
   report shows both counters moving.

Usage: python3 bluefrog_clean.py [--kind cleaning] [--log FILE] [--interval 1.0]
       [--mid-interval 60] [--skip-before]
"""

import argparse
import asyncio
import datetime
import json
import pathlib
import sys
import threading
import time

from bleak import BleakClient

from bluefrog_capture import (
    ABOUT,
    GOODBYE_PLAIN,
    NAMES,
    P_MODE,
    SERVICE,
    encode_command,
    find_dongle,
    ts,
)
from bluefrog_probe import (
    BOLD,
    CYAN,
    RESET,
    QUERY_LIFETIME,
    QUERY_MAINTENANCE,
    QUERY_WEAR_PERCENT,
    Probe,
    counter_map,
    heartbeat,
    poller,
    stats_query_bytes,
)

# Wire order from protocol-bt-cpp's StatParseMode handling, mirrored from
# `jura_protocol::stats::MAINTENANCE_KINDS`. Indices 0 (cleaning), 2
# (descaling) and 4 (the rinse a programme ends on) are verified; 1, 3 and 5
# are still the borrowed order.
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

# Banks 4 and 8 answer from inside a programme; the counter banks refuse for as
# long as it runs. Trying mode 1 every fifth round is how the lifting of that
# refusal gets a time attached to it.
MID_BANKS = [
    (0x04, QUERY_MAINTENANCE, "maintenance counters"),
    (0x08, QUERY_WEAR_PERCENT, "maintenance wear %"),
]
LIFETIME_EVERY = 5

# A refused bank reads back the busy marker for the whole 20 s poll, so each
# retry costs that long again. The baseline is worth four tries; the "after"
# snapshot doubles as the next programme's baseline but stands between two
# back-to-back programmes, so it gets fewer.
BASELINE_ATTEMPTS = 4
AFTER_ATTEMPTS = 2
RETRY_BACKOFF = 5.0

# PROGRESS bytes 1-2 hold the last brew's phase and product for as long as the
# machine sits idle, so neither a non-zero state nor a change of state is a
# programme beginning. What is: the product byte the programme announces itself
# with (`0x25` on every recorded run, `0x24` on the clean that can follow one,
# `0x26` the tick at the end), or the state leaving the value it
# held through the baseline while byte 15 says the machine is active. A
# finished programme leaves `0x26` sitting in byte 2, so the product byte
# counts only once the frame has moved off the one held at the start or the
# idle flag has cleared — otherwise a back-to-back pair would start its second
# clock on the first one's leftovers.
PROGRAMME_PRODUCTS = (0x24, 0x25, 0x26)
IDLE_FLAG = 15
END_STATE = 0x65
COFFEE_READY_BIT = 13


def default_log_path() -> str:
    root = pathlib.Path(__file__).resolve().parent.parent
    stamp = datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    path = root / "docs" / "captures" / f"bluefrog-care-{stamp}.jsonl"
    path.parent.mkdir(parents=True, exist_ok=True)
    return str(path)


class Console:
    """The one stdin reader for the whole run.

    A thread blocked on a read cannot be cancelled, so there is exactly one of
    them and every prompt and annotation is served from its queue — a reconnect
    inherits the reader rather than starting a rival on the same terminal. It
    is a daemon so a run can end while it sits in that read.
    """

    def __init__(self):
        self.lines: asyncio.Queue = asyncio.Queue()
        self.eof = False
        loop = asyncio.get_running_loop()

        def pump():
            while True:
                line = sys.stdin.readline()
                loop.call_soon_threadsafe(self.lines.put_nowait, line or None)
                if not line:
                    return

        threading.Thread(target=pump, daemon=True).start()

    async def get(self) -> str | None:
        """The next line typed, or None once stdin is closed."""
        line = await self.lines.get()
        if line is None:
            self.eof = True
            return None
        return line.strip()

    def poll(self) -> str | None:
        """Whatever has already been typed and not consumed, or None."""
        try:
            line = self.lines.get_nowait()
        except asyncio.QueueEmpty:
            return None
        if line is None:
            self.eof = True
            return None
        return line.strip()

    async def prompt(self, text: str) -> str:
        print(text, end="", flush=True)
        return ((await self.get()) or "").strip().lower()


class Programme:
    """One care programme: its snapshots, its clock, and what the mid-run
    queries saw while it ran."""

    def __init__(self, kind: str, tag: str, mid_interval: float, baseline_from: str):
        self.kind = kind
        self.tag = tag
        self.mid_interval = mid_interval
        self.baseline_from = baseline_from
        self.before: dict[int, bytes | None] | None = None
        self.after: dict[int, bytes | None] | None = None
        self.started_at: float | None = None
        self.idle_state: int | None = None
        self.idle_product: int | None = None
        self.hinted = False
        self.mid_rounds = 0
        self.mid_prev: dict[int, bytes] = {}
        self.mid_changed: dict[int, str] = {}
        self.lifetime_tries = 0
        self.refusal_lifted: str | None = None

    def stage(self, name: str) -> str:
        return f"{self.tag}:{name}"

    def elapsed(self) -> str:
        if self.started_at is None:
            return "--:--"
        seconds = int(time.monotonic() - self.started_at)
        return f"{seconds // 60:02d}:{seconds % 60:02d}"


class Care:
    """Everything that has to outlive a reconnect: the programme queue, the
    snapshots taken so far, and the stdin reader."""

    def __init__(self, console: Console, kind: str, mid_interval: float, skip_before: bool):
        self.console = console
        self.mid_interval = mid_interval
        self.done: list[Programme] = []
        self.hinted_annotations = False
        self.pending_kind: str | None = None
        self.current = Programme(kind, kind, mid_interval, "idle")
        self.step = "baseline"
        if skip_before:
            # An empty (not absent) baseline: `report` reads it with .get, so
            # the diff quietly drops to whatever the "after" snapshot can say.
            self.current.before = {}
            self.current.baseline_from = "joined"
            self.step = "programme"

    def begin(self, kind: str, before: dict[int, bytes | None], source: str):
        self.done.append(self.current)
        n = 1 + sum(1 for p in self.done if p.kind == kind)
        tag = kind if n == 1 else f"{kind}{n}"
        self.current = Programme(kind, tag, self.mid_interval, source)
        self.current.before = before

    def drain(self, probe: "CareProbe") -> bool:
        """Log anything typed while a snapshot runs; `skip` abandons the rest.

        A kind named during the "after" snapshot is held back as the answer to
        the prompt that snapshot has not reached yet, rather than logged as an
        annotation and then asked for again.
        """
        skip = False
        while True:
            line = self.console.poll()
            if line is None:
                return skip
            if not line:
                continue
            low = line.lower()
            if low == "skip":
                skip = True
            elif self.step == "after" and low in (*MAINTENANCE_KINDS, "q", "quit"):
                self.pending_kind = low
            else:
                probe.annotate(line)


class CareProbe(Probe):
    """A Probe whose live lines are read against the running programme's clock."""

    def __init__(self, client: BleakClient, key: int, log_path: str, care: Care):
        super().__init__(client, key, log_path)
        self.care = care
        self.last_progress: bytes | None = None
        self.stamp = lambda: (
            "" if care.current.started_at is None else f"  [{care.current.elapsed()}]"
        )

    def annotate(self, text: str):
        self.log.write(
            json.dumps(
                {
                    "t": datetime.datetime.now().isoformat(),
                    "stage": self.stage,
                    "char": "NOTE",
                    "note": text,
                }
            )
            + "\n"
        )
        print(f"{ts()} {CYAN}{'NOTE':<13}{RESET} [{self.care.current.elapsed()}] {text}")

    def show(self, name: str, decoded: bytes):
        before = self.last.get(name)
        prev_mask = self.last_mask
        super().show(name, decoded)
        prog = self.care.current
        if name == "PROGRESS" and len(decoded) > IDLE_FLAG:
            self.last_progress = decoded
            self.programme_start(prog, decoded)
            if decoded != before:
                self.state_edge(prog, decoded, before)
        elif name == "STATUS" and decoded != before and prog.started_at is not None:
            rising = (self.last_mask or 0) & ~(prev_mask or 0)
            if rising & (1 << COFFEE_READY_BIT):
                self.finish_hint(prog, "coffee_ready is up")

    def programme_start(self, prog: Programme, decoded: bytes):
        """Start the programme clock, on whichever of the two signs comes first."""
        if prog.started_at is not None or self.care.step != "programme":
            return
        state, product = decoded[1], decoded[2]
        active = decoded[IDLE_FLAG] == 0
        moved = (state, product) != (prog.idle_state, prog.idle_product)
        if product in PROGRAMME_PRODUCTS and (active or moved):
            why = f"product byte {product:#04x}"
        elif active and state != prog.idle_state:
            held = "nothing" if prog.idle_state is None else f"{prog.idle_state:#04x}"
            why = f"state {state:#04x} against the {held} held while idle, idle flag clear"
        else:
            return
        prog.started_at = time.monotonic()
        self.note(f"{prog.kind}: the programme clock starts on {why} "
                  f"(state {state:#04x}, product {product:#04x})")

    def state_edge(self, prog: Programme, decoded: bytes, before: bytes | None):
        state = decoded[1]
        if before is not None and len(before) > 1 and before[1] == state:
            return
        print(f"{ts()} {CYAN}{'STATE':<13}{RESET} [{prog.elapsed()}] {state:#04x} "
              f"(product {decoded[2]:#04x}, idle {decoded[IDLE_FLAG]:#04x})")
        if state == END_STATE:
            self.finish_hint(prog, f"state {END_STATE:#04x}; a clean may follow under product 0x24")

    def finish_hint(self, prog: Programme, why: str):
        if prog.hinted:
            return
        prog.hinted = True
        self.note(f"{prog.kind}: finish hint at {prog.elapsed()} ({why})")
        print(f"\n  {BOLD}The machine looks finished ({why}).{RESET} "
              "Type `done` when its display agrees.\n")


async def snapshot(
    probe: CareProbe, care: Care, label: str, *, attempts: int = 1
) -> dict[int, bytes | None]:
    """Read every statistics bank in turn, retrying the ones that refuse."""
    probe.stage = label
    out: dict[int, bytes | None] = {}
    pending = list(BANKS)
    for attempt in range(1, attempts + 1):
        again = []
        for bank in pending:
            mode, query, description = bank
            blob = await probe.stats_query(query)
            if blob is None:
                again.append(bank)
            else:
                out[mode] = blob
                probe.note(f"{label}: mode {mode:#04x} ({description}) -> {blob[:16].hex()}")
            if care.drain(probe):
                probe.note(f"{label}: operator typed `skip`, giving up on the rest")
                for mode, _, _ in BANKS:
                    out.setdefault(mode, None)
                return out
        pending = again
        if not pending or attempt == attempts:
            break
        print(f"  {len(pending)} bank(s) refused; retrying in {RETRY_BACKOFF:.0f} s "
              f"(attempt {attempt + 1}/{attempts})")
        await asyncio.sleep(RETRY_BACKOFF)
        if care.drain(probe):
            probe.note(f"{label}: operator typed `skip`, giving up on the rest")
            break
    for mode, _, description in pending:
        out.setdefault(mode, None)
        probe.note(f"{label}: mode {mode:#04x} ({description}) -> no answer in "
                   f"{attempts} attempt(s)")
    return out


async def mid_round(probe: CareProbe, care: Care):
    """Re-read the banks a running programme still answers.

    `stats_query` takes `probe.lock` for each GATT operation, the same lock the
    poller and the heartbeat take, so this interleaves with them rather than
    racing them. Two queries at once would confuse each other's mode echo, so
    this runs inline in the watch loop and never as a task of its own.
    """
    prog = care.current
    prog.mid_rounds += 1
    stamp = prog.elapsed()
    banks = list(MID_BANKS)
    if prog.mid_rounds % LIFETIME_EVERY == 0:
        banks.append((0x01, QUERY_LIFETIME, "lifetime counters"))
        prog.lifetime_tries += 1

    for mode, query, description in banks:
        blob = await probe.stats_query(query)
        if blob is None:
            probe.note(f"mid {stamp}: mode {mode:#04x} ({description}) gave no answer")
            continue
        if mode == 0x01 and prog.refusal_lifted is None:
            prog.refusal_lifted = stamp
            probe.note(f"mid {stamp}: mode 0x01 answered — the counter banks read again")
            print(f"  {BOLD}[{stamp}] mode 0x01 answered{RESET} — the refusal has lifted")
        was = prog.mid_prev.get(mode)
        prog.mid_prev[mode] = blob
        if was is None or was == blob:
            continue
        prog.mid_changed.setdefault(mode, stamp)
        head_w, head_n = was[:12].hex(), blob[:12].hex()
        probe.note(f"mid {stamp}: mode {mode:#04x} changed {head_w} -> {head_n}", mode=mode)
        print(f"  {BOLD}[{stamp}] mode {mode:#04x} CHANGED{RESET} {head_w} -> {head_n}")


async def watch_programme(probe: CareProbe, care: Care):
    """Log the programme, annotations and all, until the operator types `done`."""
    prog = care.current
    loop = asyncio.get_running_loop()
    next_mid = loop.time() + care.mid_interval
    prog.mid_prev = {
        mode: blob
        for mode, _, _ in MID_BANKS
        if (blob := (prog.before or {}).get(mode)) is not None
    }
    lost = asyncio.create_task(probe.lost.wait())
    try:
        while True:
            timeout = max(0.0, next_mid - loop.time())
            if care.console.eof:
                await asyncio.wait({lost}, timeout=timeout)
                line = None
            else:
                getter = asyncio.create_task(care.console.get())
                done, _ = await asyncio.wait(
                    {getter, lost}, timeout=timeout, return_when=asyncio.FIRST_COMPLETED
                )
                if getter in done:
                    line = getter.result()
                else:
                    getter.cancel()
                    line = None
            if lost.done():
                raise ConnectionError("link dropped while logging the programme")
            if line is None:
                await mid_round(probe, care)
                next_mid = loop.time() + care.mid_interval
                continue
            if not line:
                continue
            if line.lower() == "done":
                probe.note(f"{prog.kind}: operator called the programme finished at "
                           f"{prog.elapsed()}")
                return
            probe.annotate(line)
    finally:
        lost.cancel()


def maintenance_values(blob: bytes | None) -> list[int] | None:
    if not blob or len(blob) < 12:
        return None
    return [int.from_bytes(blob[i : i + 2], "big") for i in range(0, 12, 2)]


def mid_report(prog: Programme) -> list[str]:
    if not prog.mid_rounds:
        return []
    lines = [f"mid-programme rounds: {prog.mid_rounds}, one every {prog.mid_interval:.0f} s"]
    for mode, label in ((0x04, "maintenance counters"), (0x08, "wear %")):
        when = prog.mid_changed.get(mode)
        lines.append(
            f"    mode {mode:#04x} ({label}): "
            + (f"first seen changed {when} into the programme" if when
               else "no change between rounds")
        )
    if prog.refusal_lifted:
        lines.append(f"    mode 0x01: answered again {prog.refusal_lifted} into the programme")
    elif prog.lifetime_tries:
        lines.append(f"    mode 0x01: refused all {prog.lifetime_tries} time(s) it was tried")
    else:
        lines.append("    mode 0x01: never reached a round that tries it")
    return lines


def report(prog: Programme) -> list[str]:
    """The whole point of the exercise: what the programme actually moves."""
    before = prog.before or {}
    after = prog.after or {}
    kind = prog.kind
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

    lines.extend(mid_report(prog))
    return lines


def print_report(prog: Programme):
    print(f"\n{BOLD}=== what the {prog.kind} moved ==={RESET}\n")
    lines = report(prog)
    for line in lines or ["nothing to compare: no bank was read at both ends"]:
        print("  " + line)


def say_baseline_wanted(kind: str):
    print(f"\n{BOLD}Do NOT start the {kind} programme yet.{RESET}")
    print("  Leave the machine idle while the baseline is read: the counter banks refuse")
    print("  to answer from inside a programme, so this is the only chance to read them.")
    print("  Type `skip` to give up on a bank that will not come.")


def say_programme_wanted(care: Care):
    prog = care.current
    if prog.baseline_from == "joined":
        print(f"\n{BOLD}Logging the {prog.kind} programme already in progress.{RESET}")
    else:
        missing = sorted(m for m, blob in (prog.before or {}).items() if blob is None)
        if prog.baseline_from != "idle":
            source = f"The {prog.baseline_from} 'after' snapshot is this baseline."
        elif missing:
            source = ("Baseline short of "
                      + ", ".join(f"mode {m:#04x}" for m in missing) + ".")
        else:
            source = "Baseline complete."
        print(f"\n{BOLD}{source} Enter the {prog.kind} programme on the machine now{RESET}")
        print("  and follow its prompts as normal (tablet, tray, solution, and so on).")
    if not care.hinted_annotations:
        care.hinted_annotations = True
        print(f"\n  {BOLD}Annotate as you go.{RESET} Every line you type is logged with the")
        print("  time since the programme started. Say what the display asks and what you did:")
        print("    display: empty tray")
        print("    did: poured the solution in")
        print("    display: press rinse")
    print(f"  Type {BOLD}done{RESET} when the machine's display says the {prog.kind} is over. "
          "Nothing else ends it.\n")


async def ask_next_kind(care: Care, probe: CareProbe) -> str | None:
    kinds = "/".join(MAINTENANCE_KINDS)
    while True:
        answer, care.pending_kind = care.pending_kind, None
        if answer:
            print(f"  taking the {answer!r} typed during the snapshot as the answer")
        else:
            answer = await care.console.prompt(
                f"\n  next programme kind? ({kinds} or q to quit): "
            )
        if answer in ("", "q", "quit", "n", "no"):
            return None
        if answer in MAINTENANCE_KINDS:
            return answer
        # Type-ahead from the snapshot lands here: it is an annotation the
        # prompt happened to read, not an answer, so keep it.
        probe.annotate(answer)
        print("  not a kind this script knows — logged as a note")


async def run_session(dev, log_path: str, interval: float, care: Care) -> bool:
    """One connected session. Returns True when the whole capture is complete."""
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
        probe = CareProbe(client, about[0], log_path, care)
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
            while True:
                prog = care.current
                if care.step == "baseline":
                    say_baseline_wanted(prog.kind)
                    prog.before = await snapshot(
                        probe, care, prog.stage("before"), attempts=BASELINE_ATTEMPTS
                    )
                    care.step = "programme"
                if care.step == "programme":
                    probe.stage = prog.stage("programme")
                    if prog.idle_state is None and probe.last_progress:
                        prog.idle_state = probe.last_progress[1]
                        prog.idle_product = probe.last_progress[2]
                    say_programme_wanted(care)
                    await watch_programme(probe, care)
                    care.step = "after"
                if care.step == "after":
                    prog.after = await snapshot(
                        probe, care, prog.stage("after"), attempts=AFTER_ATTEMPTS
                    )
                    print_report(prog)
                    care.step = "next"
                if care.step == "next":
                    kind = await ask_next_kind(care, probe)
                    if kind is None:
                        return True
                    care.begin(kind, prog.after or {}, prog.tag)
                    care.step = "programme"
                    if probe.lost.is_set():
                        raise ConnectionError("link dropped between programmes")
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
    ap.add_argument("--mid-interval", type=float, default=60.0,
                    help="seconds between the mid-programme reads of banks 4 and 8")
    ap.add_argument("--log", default=None)
    ap.add_argument("--reconnects", type=int, default=10)
    ap.add_argument(
        "--kind",
        choices=MAINTENANCE_KINDS,
        default="cleaning",
        help="which care programme is run first; names the slot the report expects to move",
    )
    ap.add_argument(
        "--skip-before",
        action="store_true",
        help="join a programme already in progress: no baseline, go straight to logging",
    )
    args = ap.parse_args()
    log_path = args.log or default_log_path()

    care = Care(Console(), args.kind, args.mid_interval, args.skip_before)
    dev = await find_dongle()
    print(f"logging to {log_path}")
    if args.skip_before:
        print(f"{BOLD}joining a {args.kind} in progress{RESET} — no baseline snapshot")

    # A programme runs 15-30 minutes and the link may not. Everything lives in
    # `care` (and in the log) across attempts, so a drop costs the polling in
    # between rather than the session. Reaching a new step refills the budget:
    # the limit is on fruitless retries, not on how long a session runs.
    attempt = 0
    while attempt < args.reconnects:
        mark = (len(care.done), care.step)
        try:
            if await run_session(dev, log_path, args.interval, care):
                break
        except Exception as e:  # noqa: BLE001
            attempt = 0 if (len(care.done), care.step) != mark else attempt
            attempt += 1
            print(f"\n{BOLD}link lost ({e}){RESET} — reconnecting "
                  f"(attempt {attempt}/{args.reconnects}); anything you type still "
                  "lands in the log")
            await asyncio.sleep(3.0)
    else:
        print("gave up reconnecting; the log holds everything captured so far")

    captured = [p for p in [*care.done, care.current] if p.after is not None]
    if captured:
        print("\nprogrammes captured: " + ", ".join(p.tag for p in captured))
    print(f"log: {log_path}")


if __name__ == "__main__":
    try:
        asyncio.run(main())
    except KeyboardInterrupt:
        print("\nstopped")
