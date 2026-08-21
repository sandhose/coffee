> **Archived.** Kept as the protocol's research record. The **protocol**
> sections (UUIDs, codec, handshake, alert bits, timings) remain verified
> ground truth and are cited from code comments. The **architecture**
> sections ("no long-lived session", "dumb stateless firmware", key-in-last-
> byte) were superseded by the shipped design — persistent session,
> heartbeats, on-flash history — see the code and README.md.

# Jura X300 BLE coffee counter — research notes (2026-07-30)

Goal: ESP32-C6-WROOM-1 devboard connects to the Jura's "TT214H BlueFrog" BLE
dongle, polls the per-product brew counters, pushes them over WiFi to a server.
Later: history + display on the coworking-space website.

Sources: `~/Documents/jura.py` (working exploration script),
[Jutta-Proto/protocol-bt-cpp](https://github.com/Jutta-Proto/protocol-bt-cpp)
(canonical C++ reference), [AlexxIT/Jura](https://github.com/AlexxIT/Jura)
(Home Assistant integration, independently re-derived, ships the JURA app's
machine XML files in `custom_components/jura/core/resources.zip`).

## The machine

`jura.py` output: key `0x2a`, article **15154**, CM version `EF562M V01.09`.
Article 15154 maps to machine family **EF562 = Jura X6** in the JURA app's
`JOE_MACHINES.TXT` (the X300 is sold under different names/regions; firmware
identifies as the EF562 family). Product list from `documents/xml/EF562/1.0.xml`:

| Code | Drink                        | Count on 2026-07-30 |
|------|------------------------------|---------------------|
| 0x01 | Ristretto                    | 4037  |
| 0x02 | Espresso                     | 10798 |
| 0x03 | Coffee                       | 20970 |
| 0x0C | Pot                          | 46    |
| 0x0D | Hotwater Portion             | 2059  |
| 0x11 | 2 Ristretti                  | 2881  |
| 0x12 | 2 Espressi                   | 17122 |
| 0x13 | 2 Coffee                     | 4780  |
| 0x2D | Hotwater Portion (Green tea) | 1637  |
| 0x2F | 1 coffee special             | 5473  |
| 0x30 | Espresso Doppio              | 994   |
| 0x3F | 2 coffee special             | 240   |

Exact match: every code the XML defines is every slot that isn't `0xFFFF` in
the scan output. Slots reading 65535 (`0xFFFF`) are *unset*, not real counters
(the `jura.py` filter `count < 0xFFFF00` fails to exclude them — 3-byte read
of an unset 16-bit slot). Note "lifetime cups" block 0 read 5501, which is
inconsistent with the per-product sums — ~~semantics of block 0 unverified~~
**resolved 2026-08-13, see below**.

### Block 0 is the product sum, wrapped at 16 bits (resolved 2026-08-13)

Block 0 looked like a different quantity for a fortnight: 5501 against a
per-product sum of 71037. It is the same quantity, one wrap short — the
machine's total is a **u16** even though the blob gives it a 3-byte slot like
every other block:

| date | Σ product counters | block 0 | difference |
|------|-------------------:|--------:|-----------:|
| 2026-07-30 | 71037 | 5501 | **65536** |
| 2026-08-06 | 71174 | 5638 | **65536** |
| 2026-08-09 | 71217 | 5681 | **65536** |

Exactly one wrap on all three readings, and the movement agrees too: +180
products between the first and last, +180 on block 0. So block 0 counts
**products dispensed** — one per button press, so a "2 Espressi" adds 1, not
2 — modulo 2^16.

No new capture was needed for this: the three readings were already in this
document (2026-07-30), in `stats.rs`'s `CAPTURE_LIFETIME` fixture (2026-08-06)
and in `docs/captures/bluefrog-20260809.jsonl`. Shipped as
`jura_protocol::stats::total_agrees` / `BLOCK_ZERO_MODULUS`, which is the
authority if this table and that module disagree. Deliberately *not* folded
into `validate_lifetime`: all three readings are of one machine, and a
validator encoding one machine's accident would reject every counter read on
the next one. It is a check to log, and to promote once a second machine
agrees.

## Protocol essentials (verified against both reference implementations)

- **Discovery**: advertises as `TT214H BlueFrog`. Manufacturer data
  (company ID `0x00AB` = 171) contains, *without connecting*:
  byte 0 = **the codec key**, bytes 4–5 = article number (LE),
  6–7 machine number, 8–9 serial, 10–11 production date
  (`year = ((v & 0xFE00) >> 9) + 1990`). No live stats in the advertisement.
  The key is also byte 0 of the (unencoded) About characteristic `5a401531`.
- **Codec**: involutive per-nibble shuffle keyed by one byte
  (`jura.py: enc_dec_bytes`, verified identical to both references).
  Outgoing: set `data[0] = key` before encoding; for *long* commands
  (5-byte stats cmd, 9/18-byte start-product) also set the *last* byte to
  the key. Incoming: after decode, `data[0] == key` or the read is garbage.
  About characteristic is the one thing not encoded.
- **Connection lifecycle**: dongle drops the connection after **~20 s**
  unless you write the heartbeat — encoded `00 7F 80` to P-Mode `5a401529`
  every ≤9 s (AlexxIT: "10 is too late, 9 is ok"). Graceful goodbye:
  `00 7F 81` to P-Mode before disconnecting. Single BLE central at a time —
  while connected, the JURA phone app can't connect.
- **Stats handshake**:
  1. Write encoded 5-byte cmd to `5a401533`: `00 00 01 FF FF` = lifetime
     per-product counters, all products. (`00 00 04 01 00` = maintenance
     counters, `00 00 08 01 00` = maintenance wear %.)
  2. Poll: re-read `5a401533` until ready. ⚠️ The three sources contradict
     each other on the ready check (README: byte0 ≠ 0x0E; C++ code:
     byte0 == 0x0E; AlexxIT: *raw* byte1 ≠ 0xE1). Verified on the EF562M
     (2026-07-30): decoded byte0 == **0x0E** is "last command completed" —
     the C++ code is right, its README backwards.
     ⚠️⚠️ **0x0E is sticky** (found 2026-08-06): writing a new command does
     *not* clear it, so the marker still describes the **previous** command
     until the dongle picks the new one up (~5 s). Polling "until byte0 ==
     0x0E" therefore returns instantly with the previous query's answer still
     in `5a401534` — a one-command-lag pipeline. It cost us a week of
     `jura_brews_total` garbage: the maintenance blob parsed as product
     counters (1638429 ristretti = `19 00 1d` of the cleaning /
     filter-change fields). Wait for the dongle to *leave* the completed
     state before accepting an 0x0E, and validate the answer's **shape**
     (see 3) before believing it. Whether a completion response
     echoes the query's mode selector somewhere (which would give an exact,
     race-free ready check) was **unknown** as of 2026-08-06 — the firmware
     logged a candidate byte at `debug` for whoever captured it next.
     **Answered 2026-08-09**: see "PROGRESS characteristic decoded, live
     capture" below — it does, at decoded byte 1 of the read-back (the
     firmware's candidate log had been watching byte 2, one to the right).
     ⚠️ The "wait for a non-0x0E poll first" ack is **not** reliable: in the
     2026-08-06 capture the lifetime query saw it (`taken up after 1 poll`,
     complete after 10) but the maintenance query that followed never did —
     `[care] completion marker 0x0E after 7 poll(s) (ack seen: false)`, the
     sticky marker from the lifetime query outliving all six ack attempts.
     The "accept an 0x0E after `STATS_ACK_ATTEMPTS` anyway" fallback is
     therefore load-bearing, and the shape check in 3 is the real guard.
  3. Read `5a401534`. ⚠️ **It is a fixed 200-byte buffer for *both* modes**
     (EF562M, capture 2026-08-06) — the length does *not* tell the responses
     apart, only the content does. Older/shorter reads (exactly 192 / 14
     bytes) have also been seen, so both shapes must be accepted.
     - **Mode 1 (lifetime)**: the first **192 bytes** are 0x40 blocks of
       **3-byte big-endian** counters (everything else in the protocol is LE).
       Index = product code, block 0 = total. An unset slot reads `00 ff ff`
       (= 0x00FFFF = 65535, *not* `ff ff ff`) → treat as absent. The last real
       block in the capture is 0x3F `00 00 f0` = 240 "2 coffee special"; the
       8 bytes past 192 were all zero (they are not a whole block anyway —
       200 % 3 = 2 — so a parser must slice to 192 rather than chunk the lot).
     - **Mode 4 (maintenance)**: the first **12 bytes** are six 2-byte
       big-endian values, and **everything from byte 12 to 199 is 0x00**.
     That zero padding is the discriminator: maintenance ⇔ all-zero past
     byte 12; lifetime ⇔ ≥192 bytes and not that. Only an all-zero,
     never-used machine is ambiguous, and then both readings are zeroes.
- **Daily counters**: the machine XML defines a separate daily-counter bank
  (`@TR:42`, resettable) but no public source had the BLE selector for it —
  the `00 00 10 FF FF` guess in `jura.py` was unverified. ✅ **Confirmed
  2026-08-14**: the guess is right, found by sweeping the mode byte rather than
  trusting it (see "Statistics mode byte" below). Still irrelevant to what we
  publish — poll lifetime counters periodically and diff server-side — but it
  is `stats::QUERY_DAILY_COUNTERS` now.
- **Notifications**: nobody has observed notify/indicate working; the
  protocol is poll-only as far as public RE goes.
- Unexplored: `5a401536`/`5a401537` (unknown), `5a401538` "P-Mode read".

## Machine status / alerts (researched 2026-07-30, characteristic `5a401524`)

The Machine Status characteristic is a plain encoded read (no command handshake
needed, unlike stats): decode with the key, byte 0 echoes the key, bytes 1+ are
an alert **bitfield, MSB-first within each byte** — alert bit `i` lives at
byte `(i >> 3) + 1`, bit `7 - (i & 7)`. Both references (Jutta-Proto
`parse_machine_status`, AlexxIT `Device.read_alerts`) use identical logic, and
AlexxIT's test vectors confirm it (e.g. decoded byte1 `0x88` = bits 0+4 =
"insert tray" + "insert coffee bin"). ⚠️ `jura.py: decode_status` iterates
byte 1 **LSB-first** — its two labels are misassigned; fix before trusting.

Bit → meaning is defined per machine in the JURA app XML (`<ALERTS>` in
`documents/xml/EF562/1.0.xml`, from AlexxIT's `resources.zip`). Full EF562
table (48 bits; `Type=block` = machine refuses to brew, `info` = advisory):

| Bit | Name | Type | | Bit | Name | Type |
|-----|------|------|-|-----|------|------|
| 0 | insert tray | block | | 24 | remove water tank | — |
| 1 | fill water | block | | 25 | press rinse | — |
| 2 | empty grounds | block | | 26 | goodbye (shutdown) | — |
| 3 | empty tray | block | | 27 | periphery alert | info |
| 4 | insert coffee bin | block | | 28 | powder product | info |
| 5 | outlet missing | block | | 29 | program-mode status | block |
| 6 | rear cover missing | block | | 30 | error status | block |
| 7 | milk alert (empty) | — | | 31 | enjoy product | — |
| 8 | fill system | block | | 32 | filter alert (change) | info |
| 9 | system filling | — | | 33 | decalc alert (descale) | info |
| 10 | no beans | info | | 34 | cleaning alert | info |
| 11 | welcome | — | | 35 | cappu rinse alert | info |
| 12 | heating up | — | | 36 | energy save | — |
| 13 | coffee ready | — | | 37 | active RF filter | — |
| 14 | no milk (milk sensor) | info | | 38 | RemoteScreen | — |
| 15 | error milk (sensor) | info | | 39 | LockedKeys | — |
| 16 | no signal (sensor) | info | | 40 | close tab (hot-water tap) | block |
| 17 | please wait | block | | 41 | cappu clean alert | info |
| 18 | coffee rinsing | — | | 42 | Info: cappu clean | — |
| 19 | ventilation closed | — | | 43 | Info: coffee clean | — |
| 20 | close powder cover | block | | 44 | Info: decalc | — |
| 21 | fill powder | block | | 45 | Info: filter used up | — |
| 22 | system emptying | — | | 46 | steam ready | — |
| 23 | not enough powder | info | | 47 | SwitchOff delay active | block |

The interesting ones for us: **1 fill water, 10 no beans, 2 empty grounds,
3 empty tray, 0/4 tray/bin missing, 33 descale, 34 clean, 32 filter** — plus
12/13/18/46 give a coarse "machine is doing something" signal. AlexxIT polls
this every 60 s alongside stats and exposes ~8 of these as HA binary sensors;
"machine off / unreachable" is just a failed connect (state goes stale, not
cleared — remember to handle that distinctly in metrics).

**Verified live on our EF562M (2026-07-30**, probe: `~/Documents/probe_status.py`):
pulling the cup tray sets bits 0+4 (`insert_tray` + `insert_coffee_bin` — the
grounds bin rides in the tray), the water reservoir sets bit 1, all clear on
reinsert. Bit 13 "coffee ready" = *showing the ready screen*, not just
post-brew. Two caveats:

- ⚠️ **The dongle serves a stale status snapshot for the first ~5-10 s of a
  BLE connection** (observed: all-zeros at t+0 s with three alerts physically
  active, truth appeared at t+7 s with no physical change). A one-shot
  read-right-after-connect is worthless; hold the connection and poll — which
  is why Jutta-Proto's heartbeat thread reads status every 1 s. Presumably the
  machine pushes updates to the dongle only while a session is up.
- The EF562M answers 20 bytes (the XML defines bits 0-47 only). Bit 149 is
  always set; bit 150 turned on alongside real alerts and stayed latched after
  they cleared. AlexxIT hardcodes bits 148-151 as to-be-ignored noise.
  `status'` (5a401532) / `status''` (5a401535) read all-zero throughout,
  including with alerts active; progress (5a401527) idles at byte15=0x01.

Also in the XML but **not** readable via any publicly-RE'd path: a
`<PROGRESS_STATE_INTAKE>` single-byte state enum (~70 states: Startup,
Heating Up, Rinse process, Decalcify/Cleaning/Filter sequences step-by-step,
Coffee Ready…). Likely lives behind the Product Progress characteristic
`5a401527` — Jutta-Proto decodes but discards its payload, AlexxIT never reads
it. Would need empirical poking; the alert bitfield covers most needs anyway.
**Decoded 2026-08-09** by exactly that empirical poking — see "PROGRESS
characteristic decoded, live capture" below.

## PROGRESS characteristic decoded, live capture (2026-08-09)

Interactive capture over the host BLE radio, not the firmware: the ESP32 was
unplugged (the dongle serves one central at a time) and a Mac ran
`scripts/bluefrog_capture.py` (bleak/CoreBluetooth, this crate's codec
ported to Python) against the office X300 (EF562M, article 15154), polling
`STATUS`, `PROGRESS` and the four never-explored characteristics
(`5a401532`/`35`/`36`/`37`) at 1 Hz for the whole session while brewing
Coffee (115 ml, strength 4), Hotwater Portion (250 ml, adjusted down to
120 ml mid-pour) and Espresso Doppio (90 ml, strength adjusted 4 → 1 beans
mid-grind). Raw log, 3028 timestamped records, one JSON object per
characteristic read: `docs/captures/bluefrog-20260809.jsonl`.

### `5a401527` is an encoded, key-echoing read after all

Despite the "unexplored"/poll-only note above, `PROGRESS` decodes exactly
like `STATUS`: `enc_dec` with the key, decoded byte 0 echoes the key. The
shipped decoder is `jura-protocol/src/progress.rs`
(`BrewProgress::parse` + `Phase`); the byte table below mirrors that
module's docs and must be kept in sync with them if either changes.

| byte | meaning |
|---|---|
| 0 | key echo |
| 1 | phase enum (the machine XML's `PROGRESS_STATE_INTAKE`, ~70 states total, only a handful named here): `0x39` grinding, `0x3c` pouring (coffee), `0x40` heating (hot water), `0x41` pouring (hot water), `0x3e` terminal "finished", `0x70` rinse-prompt ("please press rinse" — not a brew at all) |
| 2 | product code — same code space as the statistics counters |
| 3, 4 | shot 1 / shot 2 strength, half-bean units (value = beans × 2, e.g. `0x08` = 4 beans); `0xff` = not applicable (hot water). Tracks the rotary strength knob live, mid-brew |
| 5 | current step's dispensed volume, ÷5 ml; resets to 0 at the second shot of a double |
| 6 | current step's target volume, ÷5 ml; tracks the volume knob live (observed 48 → 24 as a user turned 240 ml down to 120 ml mid-pour) |
| 7–14 | step list, `0xff`-padded, only partially understood — byte 14's low nibble was seen incrementing 1 → 2 at a doppio's second shot |
| 15 | idle flag: `0x01` idle, `0x00` active — **but** blinks at ~2 s period in sync with the `coffee_ready` alert during the rinse-prompt (phase `0x70`), with byte 6 (target) staying 0 throughout |
| 16 | whole-product percent, 0..100, decile-rounded, spanning *all* steps of a multi-shot product (a doppio's first shot ends at 50%); may never visibly reach 100 before the payload clears |

All-idle payload: bytes 1..20 all zero except byte 15 == `0x01`. After a
brew, bytes 1-2 keep the last phase/product until the next brew rewrites
them.

**2026-08-13 addendum, bytes 3–4.** This capture only ever saw `0x00`, `0x02`,
`0x04`, `0x07`, `0x08` and `0xff` in the strength bytes. Two live brews since
have shown `0xfe`: a 2 Coffee (`0x13`) whose byte 3 held `0xfe` for the whole
brew, and a 2 Espressi (`0x12`) brewed with the knob deliberately at its top
notch. Since 2026-08-13 the decoder therefore reads `0xfe` as "knob at maximum"
= 10 half-beans (5 beans) — a *hypothesis on trial*, with the evidence and the
test that would kill it written down at
`jura_protocol::progress::KNOB_MAX_MARKER`, which is the authority if that
module and this table ever disagree.

### Brew lifecycle timings

- The payload activates within ~1 s of the button press — `coffee_ready`
  (status bit 13) falls simultaneously.
- Pours ran 31–39 s for a single-shot product; the Espresso Doppio (two
  shots, strength changed mid-grind) ran ~70 s.
- Terminal: phase byte reaches `0x3e` and the recipe/progress bytes clear
  together; the idle flag returns to `0x01` ~1 s later; `coffee_ready` rises
  2–8 s after *that* — or not at all, if a block alert (`empty_grounds`)
  intervenes instead of a clean finish.

### Robustness notes

- **Brew-start gate**: `idle == 0 && target(byte 6) > 0`, never the idle
  flag alone — during the blinking rinse-prompt (phase `0x70`) the idle flag
  toggles at ~2 s period while byte 6 stays 0 and `coffee_ready` blinks too,
  so neither bit alone tells a brew from a rinse prompt.
  `BrewProgress::active()` implements exactly this compound gate.
- **Brew-end gate**: the terminal phase (`0x3e`) or the payload clearing —
  never `percent == 100` (may never be reached before the payload clears)
  and never `coffee_ready` (a block alert can suppress it entirely).
  `BrewProgress::finished()` implements this.
- **1 Hz polling of `STATUS` + `PROGRESS` + the four unknowns
  simultaneously**: zero read failures over the whole ~12-minute capture on
  the EF562M.

### `STATS_CMD` read-back byte 1 echoes the query's mode

Resolves the open question flagged in "Stats handshake" above and in the
matching comment in `firmware/src/ble/session.rs`'s completion-poll loop.
No stats query was written during this capture (the ESP32 was unplugged),
so all 333 passive `STATS_CMD` reads saw one sticky value left over from an
earlier session: decoded `0e 01 ff ff ff`. Byte 0 is the `0x0E` completion
marker; byte **1** is `0x01`, matching a lifetime query's mode selector
(`cmd[2] == 0x01` in the five-byte plaintext command) — one byte to the
left of the `buf[2]` the firmware's speculative debug log had been
watching. A completion read-back does identify which command it is
answering, at decoded byte 1: an exact, race-free ready check is possible
after all, though the firmware still keeps the `0x0E`-plus-shape-check
guard as its primary logic and only corrected the log's byte index.

### `5a401536` / `5a401537` are the statistics blob, handshake-free (2026-08-13)

Catalogued above as "unknown, read" and recorded that way in the GATT table
below. They are not unknown: re-reading this capture on 2026-08-13 showed
`5a401536`'s raw bytes are **byte-identical to `STATS_DATA`'s first 100** and
`5a401537`'s to its **last 100**. Together they are the same 200-byte blob,
served as two plain reads with no command handshake.

What hid this for four days is the codec. `5a401537` decodes to noise from
nibble zero — which is exactly what the capture script logged, and why the
characteristic read as unintelligible — because the shuffle is
*position-dependent* and those bytes were encoded at their offset **within the
blob**. Decode 100 bytes of padding followed by the payload and discard the
padding (or carry the nibble counter across from `5a401536`) and the plaintext
is `STATS_DATA[100..200]` exactly, blocks 0x21 onward.

This looked like it might be a counter read with **no write-then-poll**, and so
no sticky-`0x0E` one-command-lag pipeline — the race that cost a week of
`jura_brews_total` garbage.

**It is not. Answered 2026-08-14: they are a mirror.** The discriminating test
was to run a maintenance query and read them again, and they follow it — after
`00 00 04 01 00` both halves show the six maintenance values, after mode `0x10`
they show that bank, and across a brew with no query written they do not move
at all. So `5a401536/37` are a second window onto the same buffer, not a
second source: the handshake stays, and so does the shape check that guards it.

Worth keeping anyway for what it costs nothing to know: the halves are a
cheaper way to re-read the *current* buffer (100 bytes instead of 200 when only
the low blocks matter), and their agreement with `STATS_DATA` is a free
integrity check on a decode.

Shipped as `jura_protocol::uuids::STATS_DATA_LOW` / `STATS_DATA_HIGH`, whose
doc comments carry the decode caveat.

### Uncatalogued write-only characteristic

`5a401528` — served by the dongle (write-only), appearing in the GATT
enumeration immediately after `PROGRESS`; purpose unknown, never written
during this passive capture. Recorded in `jura-protocol/src/uuids.rs` as
`UNKNOWN_28` with a doc note; no decode attempted.

### GATT enumeration

Walking the `5a401523` service's characteristics at connect time
(`client.services` in the capture script, which also printed each
characteristic's declared properties and handle) enumerates GATT handles
in the **10–49** range on this dongle firmware — spanning the primary
service declaration, the full known characteristic set above (`STATUS`
through `P_MODE_READ`, the four `UNK_*` characteristics, and the
newly-seen `5a401528`), and their descriptors.

The exact enumeration, from the live session's console (uuid suffix
`-ab2e-2548-c435-08c300000710` elided; properties as declared):

| handle | uuid       | name           | props      |
|-------:|------------|----------------|------------|
| 10     | `5a401524` | `STATUS`       | read       |
| 13     | `5a401525` | `START_PRODUCT`| write      |
| 16     | `5a401529` | `P_MODE`       | write      |
| 19     | `5a401528` | *(unknown)*    | write      |
| 22     | `5a401530` | `BARISTA`      | read/write |
| 25     | `5a401527` | `PROGRESS`     | read       |
| 28     | `5a401531` | `ABOUT`        | read       |
| 31     | `5a401532` | *(unknown)*    | read/write |
| 34     | `5a401535` | *(unknown)*    | read/write |
| 37     | `5a401533` | `STATS_CMD`    | read/write |
| 40     | `5a401534` | `STATS_DATA`   | read       |
| 43     | `5a401536` | `STATS_DATA_LOW`  | read    |
| 46     | `5a401537` | `STATS_DATA_HIGH` | read    |
| 49     | `5a401538` | `P_MODE_READ`  | read       |

Note the declaration order is not numeric by uuid (`5a401528` sits between
`P_MODE` and `BARISTA`, `PROGRESS` after both), which is worth knowing
before assuming uuid-adjacency implies handle-adjacency on this dongle.

### PROGRESS serves a second payload, and a key echo does not tell them apart

The last PROGRESS read of this capture (20:00:36.067, at teardown) decodes with
a **valid key echo in byte 0** and then nonsense: phase `0xff`, product `0x50`,
dispensed 535 ml against a target of 565 ml, and non-zero bytes 17-19 which are
zero in all 332 other reads. It read as corruption until the 2026-08-14 probe
produced one too, at the start of a rinse:

```
2026-08-09  2a ff 50 01 04 6b 71 00 ff 66 72 00 02 66 bf 00 00 ff 67 73
2026-08-14  2a ff 50 01 04 66 71 00 02 66 72 00 01 66 bf 00 00 ff 67 73
```

Two machines with different article numbers, five days apart, differing in
three bytes out of twenty. That is a **second payload layout** the
characteristic serves, not a corrupt read — undecoded, both times seen at a
transition.

It matters because `decode_read` accepts it and `BrewProgress::active()`
returned **true** on it: idle flag clear, target non-zero, which is the whole
compound gate. One of these injects a phantom brew of a product that does not
exist. `BrewProgress::parse` now refuses any payload with non-zero bytes past
16 — a structural rule (zero in all 630 dispensing-state reads across both
machines, non-zero in both alternate payloads) rather than a magic-value match
on bytes nobody has decoded. See `progress::TRAILING_BYTES_MUST_BE_ZERO`.

### Artifacts

- `scripts/bluefrog_capture.py` — the passive capture script.
- `scripts/bluefrog_probe.py` — the directed follow-up: same 1 Hz poll
  underneath, but walking a list of experiments (stage-tagged in the log) aimed
  at the open questions listed below.
- `docs/captures/bluefrog-20260809.jsonl` — the raw session log referenced
  throughout this section.

## Directed probe session, second machine (2026-08-14)

`scripts/bluefrog_probe.py` against the co-working X300 **after it came back
from repair** — a different unit from every capture above. Raw log:
`docs/captures/bluefrog-probe-20260814.jsonl` (2514 records, stage-tagged).

### The machine is a different article, same firmware family

`ABOUT` reads, in full, for the first time anywhere in this repo:

```
2a 05 08 03 38 3c cc 33 64 00 4d 43 13 43 01 c0 00 …
```

- key `0x2a`, **the same as the previous dongle** — so the key is not per-unit
  after all, and code that reads it from `ABOUT` rather than assuming was
  right for a different reason than expected.
- article **15416** (not 15154), machine 13260, serial 100, built 2023-10-13.
- CM version string `EF562M V01.10` (the old unit: `V01.09`). Same EF562 family
  despite the different article, so the product codes, the 48-bit alert table
  and the phase enum all still apply — but the article check is what says so,
  which is why the probe script warns when it is not 15154.
- **Byte 3 = `0x03`** and **bytes 12-13 = `13 43`**, both previously unmapped.
  `0x4313` decodes under the *same* packed-date rule as `prod_date` to
  **2023-08-19**, two months before the machine's own build date — plausibly
  the dongle's build date or a commissioning date. One sample, one machine:
  a hypothesis, not a mapping. Bytes 14-15 read `01 c0`, 16-26 are zero.

### Statistics mode byte: a bitmask, and the daily bank found

The known selectors are `0x01`, `0x04`, `0x08` — powers of two with `0x02`
conspicuously missing, which reads as a bitmask over statistics banks rather
than an enum. Sweeping the unprobed bits (with a lifetime re-read between each
to catch a reset, none occurred):

| mode | result |
|------|--------|
| `0x02` | no completion — ignored by the dongle |
| **`0x10`** | **full 192-byte counter layout, every block below the lifetime bank's** (block 0: 29316 vs 29705) — the resettable `@TR:42` bank, confirming `jura.py`'s guess |
| `0x20` | no completion — ignored |
| `0x40` | answers with exactly two set blocks (37982, 37472); units unidentified |
| `0x80` | no completion — ignored |

`stats::QUERY_DAILY_COUNTERS` is mode `0x10`. Nothing consumes it: it is a
different *bank*, not a different view, so a consumer has to decide what a
reset means for its history before diffing it.

Mode `0x08` (maintenance wear %) was captured for the first time in the same
run and answers `0a ff 0a 00 00 …` — three meaningful bytes then zero padding,
consistent with the documented "1-byte values", with `0xff` presumably the
not-applicable slot. Three values against `MAINTENANCE_KINDS`' six means the
mapping is not simply positional, so it still has no parser.

Notify was probed against all 11 readable characteristics before any of this:
**every one refused** the subscription. The protocol really is poll-only, which
until now was an absence of evidence rather than evidence of absence.

### Block 0 confirmed on a second machine, and promoted

Article 15416 has dispensed fewer than 65536 products, so it is the unwrapped
case the rule predicted: block 0 = 29705 = the product sum **exactly**, zero
wraps. It holds on that machine's mode-`0x10` bank too. Two machines — one
wrapped once, one not — is what moved `stats::total_agrees` from a check to
log into a `validate_lifetime` rejection (`BlobError::TotalMismatch`).

One casualty worth recording: protocol-bt-cpp's README example blob fails the
check (total 334 against 213 of products). That is not a counterexample — the
README prints the first few blocks of a machine, not all of it, so its total
counts products the excerpt omits — but it is a good reminder that the rule
needs a *whole* blob.

### Strength bytes: pair products do not use half-beans at all

The `0xfe` = "knob at maximum" hypothesis **survived its falsification test**.
A 2 Espressi (`0x12`) and a 2 Coffee (`0x13`) brewed at the knob's bottom notch
both read `0x80`, not `0xfe` — the two ends of the knob produce different
bytes, which is what the test demanded.

What it also showed is that the hypothesis was framed too narrowly. In the same
session a single Coffee (`0x03`) read a plain `0x05`, and the 2026-08-09 doppio
(`0x30`) read plain counts too. So **pair products encode bytes 3-4 differently
from everything else**: `0x80` at the bottom, `0xfe` at the top, nothing known
between. `0x80` is deliberately *not* decoded into a strength — two knob
positions is not a scale, and the obvious readings disagree (`0x80` is one bit
set and `0xfe` seven, which is not a five-notch knob; as a plain range they do
not divide into five either). Reporting "0 beans" for a real coffee is worse
than reporting nothing. See `progress::KNOB_MIN_MARKER_PAIR`, which also
carries the experiment that would finish the job: brew a pair at each of the
five notches.

### Step byte 14 counts grinds, not cups

`(total shots << 4) | current shot` fitted the 2026-08-09 doppio walking
`0x21` → `0x22`. A 2 Coffee (`0x13`) — a genuine two-cup product — held `0x11`
for its whole brew, which kills it. Byte 14 counts **grind cycles**: a doppio
grinds twice, a pair product grinds once for both cups. Byte 11 fell over in
the same session: `0x11` for coffee and `0x22` for hot water looked like a step
*kind*, then a 2 Espressi read `0x22`.

### Phase `0x23` is the rinse cycle

Pressing the machine's rinse button produces phase `0x23` with product byte
`0x22`, distinct from `0x70`'s prompt *asking* for a rinse. Volume and step
bytes stay zero throughout, so it never reads as a brew. Shipped as
`Phase::Rinsing`. Seven of ~70 phase values are now named.

### How the knob actually works (and a wrong conclusion, corrected)

The `pair-min` stage asked the operator to set the strength knob to its minimum
"before" brewing, which is not how this machine is used. **Strength is a
mid-brew control**: the knob is turned during the *grind* to set that cup's
strength, and during the *pour* it sets that cup's volume. Both are per-cup and
both are ordinary use. The stored per-product defaults live in an advanced
settings menu that nothing here goes near.

The capture duly shows both products' target volumes moving during the pour:

| product | target at brew start | at brew end |
|---------|---------------------:|------------:|
| `0x12` 2 Espressi | 45 ml | 15 ml |
| `0x13` 2 Coffee | 100 ml | 60 ml |

⚠️ **This was first written up as "two products lost their saved recipes",
which was wrong** — an inference from how some Jura models memorise a mid-pour
adjustment, not from this machine. Those numbers are one cup each, not a
setting. Nothing here changed a default.

What the mistake did cost is real though, and is why it stays written down: the
stage's instructions were built on a wrong model of the machine, so it gathered
one strength reading per brew where the machine will happily show the whole
scale inside a single grind. `bluefrog_probe.py --strength-sweep` is the
corrected design — walk the knob across its notches while the grinder runs and
fast-poll PROGRESS at 5 Hz to catch each position.

### Still unexplained: the settings lock

Separately, users reported afterwards that the machine no longer lets them
adjust settings during a brew. Nothing in the BLE log accounts for it: every
write the session made was a five-byte statistics query to `STATS_CMD` (plus
heartbeats), `BARISTA` held one all-zero value across all 333 of its polls, and
neither `LockedKeys` (bit 39) nor `program_mode` (bit 29) was ever set, through
to the end of the session.

That is not proof of innocence. The unknown-mode sweep sent five selectors
nobody had sent before, and its safety check verified *counters* — a mode byte
that flips a flag rather than returning a bank is exactly the side effect that
check cannot see, and `0x02`, `0x20` and `0x80` returned no completion at all,
which is as consistent with "not a query" as with "ignored". **Machine settings
are not readable over any characteristic mapped here**, so BLE cannot confirm
or deny it either way. Worth resolving before any further unknown-mode writes.

## Still unmapped (as of 2026-08-14)

**Never observed at all.** `START_PRODUCT` (`5a401525`, the remote-brew
command — documented from references, never sent); `5a401528` (write-only,
never written); `BARISTA` (`5a401530`, reads 20 literal zero bytes with *no*
key echo, unlike every other encoded characteristic, and has never been
written — it held that same value across the entire 2026-08-14 session too);
`5a401532` / `5a401535` (read/write, key echo then all zeros through both
sessions, alerts active included); `P_MODE_READ` (`5a401538`, 40 bytes, key
echo then 39 zeros — the longest payload after the stats blob and entirely
blank); the P-Mode command space beyond `00 7F 80` / `00 7F 81`; statistics
modes `0x02` / `0x20` / `0x80` (the dongle never completes them, so they may
be nothing at all); and what mode `0x40`'s two blocks count. Mode `0x08`'s
response is captured now but still unparsed — three values where
`MAINTENANCE_KINDS` has six.

**Machine settings are not readable on any characteristic we know.** Worth
stating explicitly, because it is the gap that made the 2026-08-14 volume
change impossible to confirm over BLE: per-product recipes, the programming
lock and everything else in the machine's own menu are invisible to every read
path mapped here. `BARISTA` and `P_MODE_READ` are the obvious suspects and
both read blank.

**Partially mapped.** The phase enum: seven values of ~70 (`0x39` grind,
`0x3c`/`0x41` pour, `0x3e` finished, `0x40` heat, `0x23` rinse cycle, `0x70`
rinse prompt), plus the programme frame recorded on 2026-09-21 below (`0x54`
waiting, `0x04`/`0x01`/`0x02` running, `0x56` then `0x65` finishing, and the
`0x70`/`0x71`/`0x74`/`0x75` tail of the 2026-08-21 log), none of which is
resolved to a step — startup and standby states are still unseen, and the
2026-08-14 power cycle did not produce them (the BLE link survives, but nothing
new appeared). PROGRESS step bytes 7-14: both readings of bytes 11 and
14 were falsified on 2026-08-14; byte 14 counts grind cycles, byte 11 is
unexplained. The pair-product strength encoding has two of five knob positions
(`progress::KNOB_MIN_MARKER_PAIR`). The second PROGRESS payload layout
(`ff 50 01 04 …`) is refused but not decoded. `ABOUT` bytes 12-13 look like a
second packed date from one sample; bytes 14-15 (`01 c0`) and byte 3 (`0x03`)
are unexplained. And notify/indicate: attempted on 2026-08-14 against every
readable characteristic, **every one refused** — the protocol really is
poll-only.

## Descale programme, captured end to end (2026-09-21)

`scripts/bluefrog_clean.py` against the co-working X300 while it ran its
descaling programme. Raw log:
`docs/captures/bluefrog-clean-20260921-113145.jsonl` (6116 records, 11:32:17
to 11:58:36 CEST, stage-tagged `before` / `cleaning` / `after`). Two earlier
attempts sit beside it and are cited below:
`docs/captures/bluefrog-clean-20260821-111629.jsonl` (baseline only — every
bank timed out, so the run was abandoned) and
`docs/captures/bluefrog-clean-20260821-114047.jsonl` (a programme joined with
`--skip-before`, phases only, no snapshot at either end; which programme it
was is not recorded).

**The start was missed.** The machine was already inside the programme at the
first PROGRESS poll, which read phase `0x54`. What entering a programme looks
like over BLE is still unobserved, and so is the tablet/acid prompt.

### Mode 4 index 2 is descaling, and mode 8 indexes the same way

The two banks that answered at both ends:

| index | `MAINTENANCE_KINDS` name | before | after |
|---|---|---|---|
| 0 | cleaning | 115 | 115 |
| 1 | filter_change | 1 | 1 |
| 2 | descaling | **107** | **108** |
| 3 | cappuccino_rinse | 0 | 0 |
| 4 | coffee_rinse | **3849** | **3850** |
| 5 | cappuccino_clean | 0 | 0 |

Index 2 moved, so the wire order borrowed from protocol-bt-cpp is **confirmed
at index 2**. Index 4 moved with it, which the programme accounts for: it ends
in a rinse (phase `0x23` at 11:55:16) and `coffee_rinse` is the counter a rinse
belongs to. Indices 1, 3 and 5 are still taken on trust; index 0 is argued
below.

Mode 8 read `00 ff 64` before and `00 ff 00` after, zero-padded to the same
200-byte buffer as every other response. Byte 2 going 100 → 0 across the
descale puts mode 8 on the **same index as mode 4**, one byte each, and gives
it its meaning: **percent of the service interval used up**, `0xff` for a kind
the machine keeps no interval for — byte 1 is filter change and no filter is
fitted. It was never three values against six kinds; it is six values, three of
which this machine leaves at zero.

### The counter banks go quiet inside a programme

Of the five banks the script snapshots, only `0x04` and `0x08` answered in the
`before` snapshot, both on the first poll; `0x01`, `0x10` and `0x40` each ran
the full 20 s of polling with no completion. After the programme finished all
five answered — `0x01`, `0x10` and `0x40` after 14-15 polls rather than one.
The 2026-08-21 baseline attempt, taken against an equally busy machine, got
nothing at all: **all five** timed out, which is why that run was given up.

It is not the handshake failing. The `STATS_CMD` read-back tells the two apart:
a completed query reads back `0e <mode> …`, and every one of these timeouts sat
at **`0f <mode> …`** for the full 20 s — byte 0 one greater than the completion
marker, byte 1 the correct mode echo, and `STATS_DATA` never moving off the
previous answer. `0x0F` is therefore the query being *taken up and refused*,
which is what a machine busy in a programme says. `scripts/bluefrog_probe.py`
names it `BUSY_MARKER` and logs it rather than believing the stale buffer —
without that, a poller reads the previous session's numbers back as fresh.

So: during a programme, poll modes 4 and 8 and expect the counter banks to
refuse.

The `after` snapshot's counter maps, for the record:

- mode `0x01` (lifetime): `{0: 30908, 1: 103, 2: 2240, 3: 17129, 12: 8,
  13: 313, 17: 159, 18: 3140, 19: 5161, 45: 11, 47: 2395, 48: 89, 63: 160}`
- mode `0x10` (daily): `{0: 30519, 1: 100, 2: 2201, 3: 16931, 12: 7, 13: 312,
  17: 158, 18: 3097, 19: 5085, 45: 11, 47: 2383, 48: 75, 63: 159}`
- mode `0x40`: `{0: 39528, 1: 39018}`

### The programme's phase sequence

PROGRESS byte 1 through the run, with byte 2 — the product code — reading
`0x25` from before the capture started until the very last transition. `0x25`
is outside the brewing code space, so the programme announces itself there:

| time (CEST) | byte 1 | reading |
|---|---|---|
| — 11:49:16 | `0x54` | waiting; covers the missed start and the soak |
| 11:49:16 | `0x04` | |
| 11:51:48 | `0x01` | |
| 11:52:21 | `0x02` | |
| 11:53:00 | `0x54` | waiting again, ~2 min (emptying the tray, fresh water) |
| 11:55:16 | `0x23` | the rinse |
| 11:55:37 | `0x04` | |
| 11:55:53 | `0x56` | |
| 11:55:54 | `0x65` | over: byte 2 ticks `0x25` → `0x26`, byte 15 goes to `0x01` |

`0x54` is one value for every wait, so BLE cannot say how long the soak was or
when the programme started — only that the machine is between steps. `0x04`,
`0x01` and `0x02` run in that order between the waits; which pump or valve each
one is cannot be read off the log. `0x23` is the same phase the rinse button
produces, but here it carries product byte `0x25` rather than `0x22`: the phase
names the action, byte 2 names what asked for it.

The 2026-08-21 log walks the same skeleton — `0x54`, `0x04`, `0x01`, `0x02`,
`0x22`, `0x54`, `0x23`, `0x04`, `0x01`, `0x56`, then `0x65` with byte 2 ticking
`0x25` → `0x26` — and then a tail the descale did not have: `0x70`, `0x71`,
`0x03`/`0x01` alternating, `0x22`, `0x74`, `0x75`, all with byte 2 at `0x24`,
which is the rinse prompt and the rinse the machine asks for once a programme
is done. The skeleton belonging to both runs suggests these phases are the
programme *frame* rather than anything descale-specific.

### Alerts during a programme

STATUS read all zeros throughout except byte 19, which was `0x04` on the first
poll and `0x06` from 11:32:22 to the end — alert indices 149 and 150, far past
the 48 bits the EF562 table names, so unnamed here. The two edges inside the
table both come *after* the programme:

- `fill_water` (bit 1) rose at 11:55:56, two seconds after the end phase;
- it cleared at 11:56:43, in the same read that raised `coffee_ready` (bit 13).

What did *not* appear matters more. `program_mode` (bit 29) was never set —
this script was written partly to catch it, and a programme does not raise it.
Neither did `decalc_alert` (bit 33), although the machine had been demanding
this descale since 2026-09-18 (below): inside a programme the bitfield reports
the programme's own prompts and drops the standing service alerts.

`5a401532`, `5a401535` and `P_MODE_READ` read all-zero for the whole session,
`BARISTA` held its usual constant, and `5a401536` / `5a401537` mirrored the
statistics pages exactly as on 2026-08-14.

### Cross-check against the ESP32's own scrapes

`prometheus.100do.se` (job `jura`) has the same machine from the other side.
The ESP32 was unplugged for the capture — one central at a time — but the
scrapes either side of the gap agree with the BLE snapshots:

- `jura_machine_total_counter` read 30908 before the gap, which is block 0 of
  the `after` snapshot: a descale does not touch the lifetime total.
- `jura_care_total` came back at 12:05 with `descaling` 108 and `coffee_rinse`
  3850, so the firmware's care tracking picked up both increments unaided.
- `jura_alert{alert="decalc_alert"}` was 1 from 2026-09-18 17:50 and 0 by
  12:05 — the machine had asked for this descale, matching the 100 % wear byte.
- `jura_alert{alert="program_mode"}` was 0 across the whole ten days, so the
  bit is not merely being missed by a slow poll.

### Index 0 `cleaning`: corroborated, still not captured

No before/after pair covers a clean — the 2026-08-21 attempts produced neither
— so index 0 still rests on the borrowed wire order. Two things in the ESP32's
history argue for it:

- `jura_care_total{kind="cleaning"}` increments once a week and only on a
  Monday: 112 → 113 on 09-07, → 114 on 09-14 at 11:20, → 115 on 09-21 at 11:15.
  The machine is cleaned on a weekly routine here, so 110 → 115 over the month
  since 2026-08-21 is five Mondays, not an implausible count.
- Each increment lands on the falling edge of `cleaning_alert` (bit 34), in the
  same scrape: 11:20 on 09-14, 11:15 on 09-21.

The same Mondays carry a `descaling` increment roughly 45 minutes later, which
is the pair this capture caught: the clean at ~11:15, then the descale running
from before 11:32 to 11:55. That the descale moved index 2 and left index 0
alone is the useful half — the two programmes have separate counters, so index
2 is descaling specifically and not a generic "a care programme ran".

Pinning index 0 needs a clean captured with both snapshots
(`bluefrog_clean.py --kind cleaning`), which means starting the script before
11:15 on a Monday.

## Architecture insight that de-risks everything

The duty cycle can be tiny: **connect → about/key check → stats handshake →
disconnect** is < 10 s of BLE activity per poll, then push over WiFi and
sleep for minutes. Consequences:

- No long-lived heartbeat session needed (heartbeat only matters while the
  ~5 s handshake runs; play safe and send one on connect).
- The JURA app stays usable between polls (single-central constraint).
- WiFi/BLE **coexistence pressure is minimal** — BLE and WiFi traffic can
  even be time-sliced sequentially, never truly concurrent.
- Counter diffs are computed server-side, so a missed poll loses resolution,
  not data. Firmware can be dumb and stateless.

## Path A — ESPHome (ESP-IDF, C6)

- C6 is supported (ESP-IDF framework only, Arduino unsupported on C6);
  historically lagged classic ESP32/S3 in polish, fine by mid-2026.
- Stock YAML `ble_client` has **no generic write-then-delayed-read action**;
  reads only exist via sensor polling / notify. The Jura handshake therefore
  needs a small **external component** (C++ subclass of `BLEClientNode`,
  which exposes `write` + `read_characteristic()` + `set_timeout()` —
  roughly 150–300 lines). Skeletons: myhomeiot/esphome-components,
  dvb6666/esphome-components.
- Codec + parsing trivial in C++. Push via `http_request.post` (JSON lambda)
  or `mqtt`. OTA, WiFi provisioning, logging, HA integration all free.
- Prior art: **nobody has done Jura-over-BLE in ESPHome** (existing ESPHome
  Jura components are UART/service-port for older machines;
  AlexxIT/Jura uses HA's Bluetooth stack, optionally through an ESPHome
  BLE *proxy*, with the logic in Python on the HA host).

## Path B — Rust no_std (esp-hal)

Stack as of mid-2026: **esp-hal 1.1.x** (1.0 stable since 2025-10) +
**esp-radio** (renamed from esp-wifi; BLE + coex features still `unstable`)
+ **esp-rtos** (new, now required to init the radio) + embassy +
**trouble-host 0.7** (BLE host; central + GATT client:
`characteristic_by_uuid`, `read_characteristic`, `write_characteristic`,
`subscribe` — covers the whole handshake) + embassy-net + **reqwless**
(HTTP; TLS via esp-mbedtls — embedded-tls is TLS1.3-only, no cert
verification in no_std) or **rust-mqtt**.

- bleps is peripheral-only/toy — TrouBLE is the way.
- **No public example combines WiFi + BLE central on any ESP32 in no_std.**
  Known-good halves: esp-hal `examples/wifi/embassy_coex` (WiFi + BLE
  *peripheral* concurrently on C6) and trouble `examples/esp32`
  (`ble_bas_central.rs`, no WiFi). Assembly required; C6 coex had bugs
  through 2025, actively fixed since.
- trouble-host open issues to watch: GattClient MTU-negotiation hang (#619),
  central connection-drop handling (#609).
- Batteries missing vs ESPHome: OTA (esp-hal-ota untested on C6), NVS
  (sequential-storage + esp-storage), provisioning, cert management.
  Watchdog + panic backtraces are fine.

## Path C — Rust std (esp-idf-svc) — the middle ground

esp-idf-hal/esp-idf-svc + **esp32-nimble** (BLE central works) +
`EspHttpConnection`/`EspMqttClient` (mature mbedTLS/esp-mqtt underneath) +
IDF's OTA/NVS for free. Rust ergonomics on proven C stacks. C6 friction:
pin IDF versions carefully (5.2.x/5.3.2+). Even esp-rs maintainers concede
std is the more confident choice for WiFi+BLE combos today.

## Verdict

- Want it *running this weekend*: **ESPHome** — but note the interesting
  part is still custom C++ (external component), it's not a pure-YAML job.
- Want the *fun*: **Rust no_std** is genuinely viable now and the
  short-duty-cycle design sidesteps the scariest unknown (sustained coex).
  Would likely be the first public WiFi+BLE-central esp-hal project.
- Hedge: **Rust std** keeps the language fun with boring-reliable radio
  stacks underneath.

Either way, step 1 is identical and firmware-independent: port the codec +
handshake (already proven in `jura.py`), decide the push format
(HTTP POST of raw counters + timestamp), stand up the ingest endpoint.

## Appendix: Tailscale-on-the-ESP32 feasibility (researched 2026-07-30)

Question: could the C6 join the tailnet directly, à la tsnet?

**tailscale-rs** (github.com/tailscale/tailscale-rs): official Tailscale
project (Apr 2026, BSD-3), a Rust tsnet-preview. Gated behind
`TS_RS_EXPERIMENT=this_is_unstable_software`. Full protocol suite: ts2021
Noise control client, netmap, own sans-io WireGuard (`ts_tunnel`, RustCrypto
based — no boringtun/ring), DERP client, smoltcp userspace netstack.
State: **DERP-relay-only data plane** (disco/NAT traversal incomplete),
no MagicDNS. no_std status: wire-format crates + netstack are deliberately
no_std-first (`std` optional), but `flume` (in netstack_core) breaks true
no_std today; `ts_control`/`ts_derp`/`ts_runtime` are tokio+reqwest-bound.
Zero embedded mentions in repo/issues.

Crypto on C6 @160 MHz (software only — the C6's AES/SHA/P-256 accelerators
don't help ChaCha20/BLAKE2s/X25519): X25519 ~21 ms/op → ~40-60 ms handshake;
ChaCha20-Poly1305 ~2 MB/s. Totally fine for metrics traffic.

Prior art: **MicroLink** (CamM2325/microlink, C/ESP-IDF) is a real Tailscale
client for ESP32 — ts2021 + WG + DERP + disco + STUN in **~100 KB SRAM** —
plus an ESPHome wrapper (Csontikka/esphome-tailscale). Proves the concept
fits this chip class. No Rust equivalent exists.
no_std WireGuard crates: wireguard-sans-io (ideal shape, 5 weeks old,
unaudited hand-rolled crypto), rustyguard (needs alloc), boringtun PR#448
(unmerged, buggy). Or port tailscale-rs's own `ts_tunnel` (sans-io, official).

Ladder of options:
1. **Subnet router** (zero firmware work): any tailnet node in the space
   advertises the coworking LAN; Prometheus scrapes the ESP over the tailnet
   today. Tailscale's own documented IoT pattern.
2. **Plain WireGuard to one tailnet peer** (companion pattern,
   esp32-tailbridge style): bounded few-weeks project; vendor a sans-io WG
   crate over embassy-net UDP. No control protocol on the device.
3. **Real tailnet node in no_std Rust**: port tailscale-rs guts to embassy —
   reuse the no_std crates (keys, control_serde, packet, tunnel-after-port,
   netstack minus flume), rewrite control/DERP I/O on embassy-net +
   esp-mbedtls. DERP-only upstream actually *simplifies* this (no NAT
   traversal; one TLS connection to a relay). Months-scale, would be a
   first anywhere. Upstream is a fast-moving experiment — expect churn.
