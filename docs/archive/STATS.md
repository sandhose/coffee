> **Archived.** The flash-ring design below shipped, and the appended
> execution log corrects several of its claims (ring capacities, espflash's
> key spelling, no `flash_repairs` metric). Treat the code
> (`coffee-core::history`, `firmware::storage`) and its own comments as
> authoritative over this document.

# Persistent hourly/daily/weekly stats (for the e-paper display)

Design notes for keeping local brew statistics across reboots and power loss,
so an e-paper display (and a `GET /` HTML dashboard) can show "today / this
week", a year-long hourly heatmap, and the last few individual coffees
without asking Prometheus. Crate facts verified against sources on
2026-08-08 (sequential-storage 8.0.1, esp-storage 0.9.0,
embassy-embedded-hal 0.6.0, sntpc 0.11.0, espflash 4.5.0); the whole design
was then put through four independent reviews (storage/power-fail, time/data
model, architecture, display) and their surviving findings are folded in
below.

**Status: steps 0 and 2–7 are implemented, on hardware, and committed**
(2026-08-08, commits `4d90e86` → `c6810a4`), plus OTA.md's steps 3–4 which
were pulled forward the same day. The design below is left as written; the
as-built record — every place reality disagreed with this document, and
what the first day on hardware measured — is the "Execution log" section at
the end. Still open: step 1's measurements (items 1–4), step 8, and the
step-4 Prometheus cross-check.

## The core idea: persist baselines, not events

The machine already keeps the ground truth — lifetime counters per product —
and we already poll them into `metrics::Snapshot`. So the device never needs
to *count* anything itself: it only needs to remember **what the lifetime
counters were at known wall-clock instants**. "Coffees today" is then
`latest_total − total_at_local_midnight`, and every window (hour, day, week)
is a difference of two baselines.

This makes the store self-healing by construction:

- A missed hour (BLE down, device off) never corrupts totals — the next
  baseline just spans a wider interval, and the delta lands honestly in a
  wider bucket instead of being lost.
- A lost or corrupt record only coarsens resolution; it cannot double-count.
- The anchor values are **absolute** counters, so any two surviving records
  reconstruct the interval between them with no dependence on what sits in
  between.

An append-only log of per-brew events is deliberately **not** the backbone —
it misses everything brewed while the bridge is down. But it *is* included
as a third, small ring purely as display garnish: a "last few coffees"
ticker. If the event ring lies by omission, nothing downstream is wrong —
the baselines carry the totals.

## Prerequisite: wall-clock time

Everything is keyed to hour/day boundaries, and today the firmware only has
`embassy_time::Instant` (monotonic uptime, **reset to zero on every boot**,
including the `software_reset()` fallback in main.rs's BLE-wedge path).

- **SNTP** via `sntpc` 0.11.0 + `sntpc-net-embassy` 0.11.0 (adapter around
  `embassy_net::udp::UdpSocket`; pins `embassy-net >=0.9, <0.10` — exactly
  our line) + `sntpc-time-embassy` 0.6.0 (pins `embassy-time >=0.5, <0.6` —
  also exactly ours; the version families are not aligned, 0.6 is correct).
  Async, no_std, stable Rust. `edge-net` has no SNTP. Runs as its own small
  task; consumers take a `clock::receiver()` off the anchor `Watch` and
  `.get()` it to wait for the first sync or notice a later step. **DNS
  gotcha**: the
  firmware's embassy-net features deliberately exclude `dns` today (the
  Cargo.toml comment even celebrates that edge-nal can't switch it on
  behind our back) — resolving `pool.ntp.org` means consciously enabling
  `embassy-net/dns` (smoltcp's `proto-dns`/`socket-dns` are already on).
  The alternative — hardcoding an NTP IP — is worse; take the feature.
- Clock state: one `(unix_at_sync, Instant_at_sync)` pair behind a
  critical-section mutex. **Conversion must be signed**: BLE typically
  connects before Wi-Fi/SNTP, so `last_success` can *precede* the sync
  anchor — compute via `i64`, clamp/reject negatives.
- Sanity: reject an SNTP answer that lands before the newest record already
  in flash (the rings are a hard monotonic lower bound on "now", available
  before the network is). Same defence-in-depth instinct as `publish`'s
  sanity window.

### Schedule in UTC, always

**Never compute a sleep from local time.** Wakeups fire every UTC hour on
the hour (`unix_now` rounded up to a multiple of 3600) all year. CET/CEST
offsets are whole hours, so local midnight is always exactly some UTC hour
mark — the daily boundary is just "is local-hour-of-day 0 at this tick?".
Local time is used only to *classify* a tick, never to schedule one. This
kills the whole DST double-fire/skip bug class (spring-forward: local
02:00–02:59 never exists; fall-back: it exists twice) in one decision.

The CET/CEST rule (last Sunday of March/October) is ~20 lines, no tzdb, and
lives in the pure crate (see coffee-core below) where it can actually be
tested — DST gives a 23 h and a 25 h day per year, ISO week 53 exists, and
day-of-year indexing is off-by-one country.

### Why records store UTC and not local bucket ids

UTC→local is total and well-defined; local→UTC is partial/ambiguous exactly
on the two transition days. Storing local ids would bake that lossy
direction into records that outlive the firmware, and would need a
migration if the EU ever drops DST. UTC-stored + rule-applied-at-read-time
reinterprets all history correctly under any future rule.

### Records before first sync are kept, not dropped

A week of Wi-Fi downtime must not mean a blank heatmap. Records carry a
`TIME_VALID` flag; when the clock is not yet synced they are stamped with
`(boot_id, uptime_minutes)` instead of unix time. When SNTP lands, one
`ANCHOR` record maps `(boot_id, uptime) → unix`, and replay dates the
unsynced records retroactively. Unsynced records whose boot never got an
anchor (power lost before sync) stay unresolvable — counted, shown as
"unclocked recent data", excluded from time buckets. ~30 LoC for a whole
loss class. Optionally, an RTC-fast `persistent` `(unix, Instant)` anchor
(same magic-word pattern as `BOOT_COUNT`) carries time across soft/WDT
resets so only true power cycles wait for SNTP at all.

## Storage stack

Bare-metal esp-hal has no NVS/filesystem. The stack, bottom to top:

- **`esp-storage` 0.9.0** (`FlashStorage`) — already planned for OTA.
  Sync-only `embedded-storage` traits (READ 4 / WRITE 4 / ERASE 4096).
  `FlashStorage::new` **panics if called twice** — there is exactly one
  instance, period. Two constraints verified in source: every ROM flash op
  runs in its own global interrupt-off critical section, and both `write`
  *and unaligned `read`* take a hidden 4 KiB stack frame
  (`FlashSectorBuffer`) that `deny(large_stack_frames)` cannot see — so all
  record/replay buffers are `#[repr(align(4))]` statics sized for the
  worst-case record, and the history task's stack gets headroom.
- **`storage` module** (new): owns the singleton as
  `static FLASH: Mutex<NoopRawMutex, YieldingAsync<BlockingAsync<FlashStorage>>>`
  in a `StaticCell`, and hands out
  `embassy_embedded_hal::flash::partition::Partition` views — one per ring,
  plus `ota_0`/`ota_1` later. This is not optional plumbing:
  **sequential-storage has owned its flash since 7.0** (changelog:
  "the flash is owned now… use embassy-embedded-hal's Partition"), so three
  queues over one chip *require* this shape. `Partition` locks per flash
  op, so a long replay and an OTA write interleave at sector granularity —
  nobody starves anybody. `YieldingAsync` inserts a `yield_now()` after
  every flash op, which is what actually keeps the executor breathing:
  `BlockingAsync` alone never returns `Pending`, so an unyielding 512 KiB
  replay would be one uninterruptible poll (the MWDT is 8 s / feeder every
  2 s — a multi-second stall is a reboot). Zero new crates:
  embassy-embedded-hal 0.6.0 and embedded-storage-async 0.4.1 are already
  compiled in via esp-hal 1.1.2.
- **`sequential-storage` 8.0.1** on top, one `QueueStorage` per ring.
  Verified: `push(data, allow_overwrite_old)` gives ring semantics (oldest
  page erased when full); iteration is oldest→newest and needs only plain
  `NorFlash` (only `pop` needs `MultiwriteNorFlash`, and we never pop);
  item header CRC-16 + data CRC-32; pages cycled → wear leveling free.
  **Caches are mandatory, not optional**: with `Cache::new_uncached()`
  every push/replay does a full page scan — hundreds of interrupt-off ROM
  reads per operation. Budget: `CalculatedPageStates` + `ArrayPagePointers`
  per ring, ~1–2 KiB RAM total at the ring sizes below. (Careful:
  `CalculatedPageStates::new(n)` panics if `n` mismatches the real page
  count — derive it from the partition, don't hardcode.)

### Why flash and not RTC RAM

The C6's 16 KiB LP SRAM (`#[ram(rtc_fast, persistent)]`) survives soft/
watchdog resets but **not** a power cycle — and a year of history must
survive the machine being unplugged. Flash also survives reflashes. RTC RAM
stays what it is today: boot diagnostics (plus, optionally, the clock
anchor above).

### Radio impact: small, but measure it

Every flash ROM call disables **all** interrupts on the core
(`esp_sync::RawMutex` clears `mstatus.MIE`; esp-radio's own lock is
separate and uncoordinated — unlike ESP-IDF, nothing stays IRAM-safe).
Moving flash code "away from the radio loop" changes which *task* blocks,
not whether the BLE stack stalls: it's all one executor, and the HCI runner
is `select`ed inside `main`'s own future. What matters is total blocking
time per poll — hence `YieldingAsync` everywhere and single-sector ops
only. The arithmetic (sub-ms programs; one ~30–45 ms sector erase per page
wrap, i.e. every day-plus per ring) says this is negligible, but the erase
figure is a floor under radio load, and per-call ROM read overhead on C6
has **no published benchmark**. The OTA plan's step-2 measurement harness
gates this design too; it's the same harness.

## Partition layout

Extend the OTA plan's `partitions.csv` with one data partition, **in the
same repartition step** (OTA plan step 1) so the flash is only relaid once:

```csv
# Name,   Type, SubType, Offset,   Size,     Flags
nvs,      data, nvs,     0x9000,   0x4000,
otadata,  data, ota,     0xd000,   0x2000,
phy_init, data, phy,     0xf000,   0x1000,
ota_0,    app,  ota_0,   0x10000,  0x200000,
ota_1,    app,  ota_1,   0x210000, 0x200000,
stats,    data, undefined, 0x410000, 0x200000,
```

2 MiB reserved for stats-and-friends, subdivided **in firmware** (a ring is
just a flash range) — generous headroom is free, unpartitioned flash is not
reachable later without another repartition:

| ring     | offset in partition | size    | contents                              | capacity                      |
|----------|---------------------|---------|----------------------------------------|-------------------------------|
| hourly   | +0x00000            | 256 KiB | hourly *delta* records (~24 B framed)   | ~10,900 ≈ 15 months           |
| baseline | +0x40000            | 128 KiB | full absolute records: daily + boot + epoch breaks (~140 B typ, ~360 B worst) | ~930 typ / ~350 worst ≈ 1–2.5 y |
| events   | +0x60000            | 128 KiB | per-brew ticker records (~24 B framed)  | ~5,400 ≈ years                |
| chkpt    | +0x80000            | 32 KiB  | reserved: A/B aggregate checkpoint (only if replay measures slow) | —     |
| reserved | +0x88000            | ~1.5 MiB| future                                  | —                             |

(Offsets are relative to the `stats` partition's base, which is looked up
by name at boot — see below. The sub-layout is firmware-private; changing
it later requires the ring-identity check to force a re-erase, i.e. it
costs stored history, so treat these offsets as append-only too.)

This is the review's biggest structural change: the original design stored
~20 absolute per-product counters every hour (1.5 MiB for 16 months) and
then discarded all but the last day of them at boot. The heatmap only needs
*total brews per hour*; per-product detail beyond the recent window only
ever comes from daily baselines. Splitting hourly-delta from full-baseline
records keeps the same display power in ~⅓ the flash and makes boot replay
~4–5× smaller. Two RESEARCH.md facts back the worst-case math: counters
are 3-byte big-endian on the wire (fit u24), and the blob has 64 blocks —
"~20 set products" is an observation, not a bound, so full-baseline
records are sized for 63.

**Rules learned from espflash/bootloader source, all sharp:**

- espflash **does not erase** a new partition's range on repartition — the
  stats region will initially contain old app-image bytes, which
  sequential-storage's auto-repair would silently "fix" by erasing pages.
  Instead: each ring starts with an **identity record** (magic + layout
  version + ring id); on first open, a mismatch triggers one explicit
  `erase_all()` for that ring. This also protects against a future
  partition-table change moving the rings.
- Ring ranges are **looked up by partition name** (`stats`) via
  esp-bootloader-esp-idf's table parser at boot, `debug_assert!`ed against
  the compile-time constants. A csv/firmware disagreement must degrade to
  "history disabled", never write into `ota_1`.
- `espflash.toml` must pin `flash_size = "8mb"`: `FlashStorage` bounds every
  op against the flash size *in the flashed bootloader header* — a 4 MB
  header makes the entire stats partition `OutOfBounds`, silently. Export
  `FlashStorage::capacity()` as a gauge.
- `--erase-parts otadata` only. Never `--erase-data-parts undefined` — the
  stats partition's subtype is `undefined`, that flag would nuke it.

## Record formats

Forward-compatible, not just versioned: a fixed prefix plus length-prefixed
optional sections, so a v2 decoder reads v1 records fully and a v1 decoder
reads v2's prefix and skips unknown sections. (With 15-month retention,
"unknown version → skip" would blank a year of display history on the
first format tweak; skipping *sections* is free.) Decode with
`from_le_bytes` on slices — the layouts put u32s at odd offsets, no
pointer casts. Truly unknown versions still skip (the outer framing carries
the length, so that's always safe).

```text
prefix (12 B, all records, all rings):
  version:  u8
  flags:    u8    bit 0 TIME_VALID  bit 1 BOOT   bit 2 EPOCH_BREAK
                  bit 3 APPROX      bit 4 ANCHOR  bit 5 PARTIAL
  boot_id:  u16   truncated persistent boot counter
  time:     u32   unix_minute if TIME_VALID, else uptime_minutes
  total:    u32   machine total counter, absolute, always

sections (tag u8, len u8, payload):
  0x01 product deltas    [(code u8, delta u8)]  only products that moved
  0x02 absolute counters [(code u8, count u32)]
  0x03 care counters     [6 × u16]
  0x04 machine serial    u16   (from MachineId — forensics across swaps)
  0x05 reset reason      u8    (SocResetReason mapping, on BOOT records)
  0x06 anchor            u32 unix_minute matching the prefix's uptime
  0x07 brew detail       volume_ml u16 (0xFFFF unknown), strength u8 (0xFF
                         unknown)                                  (version 2)
  0x08 brew timing       end_second u8 (0..=59), duration_secs u16 (0xFFFF
                         unknown): completion second within the prefix's
                         minute, in the prefix's clock               (version 3)
  0x09 brew recipe       strength_byte u8 (0xFF not applicable), target_ml
                         u16 (0xFFFF unknown): PROGRESS byte 3 undecoded,
                         and the brew's first target volume          (version 4)
```

The section list and version history in `coffee-core/src/record.rs`'s module
docs are the authoritative copy.

- **hourly ring**: prefix + product-delta section. Typically 1–3 products
  moved → ~16–20 B. `total` stays absolute, so the self-healing anchor is
  in every record; the per-product *deltas* are garnish-grade (recoverable
  exactly by walking from the last baseline, merely coarsened if a record
  is lost).
- **baseline ring**: prefix + absolute counters + care + serial (+ reset
  reason on BOOT). Written at local midnight, on boot (rate-limited to one
  per hour — OTA development reboots dozens of times a day), and on epoch
  breaks.
- **events ring**: prefix + one product-delta entry, plus brew detail and
  brew timing on a brew the bridge watched live (16 B without them, 26 B
  with). `APPROX` set whenever
  the entry is a catch-up (delta > 1 or a widened interval), so the ticker
  can render "~14:32" instead of a falsely precise time. **Product codes
  ≥ 0x80 are reserved for care events** (EF562 product codes top out at
  0x3F) — descale/clean can appear in the ticker later without a format
  change.

## Failure model (what the CRCs do and don't cover)

- Torn *item* writes: detected by CRC, skipped. Fine.
- Power cut during a ring-advance **erase**: the half-erased page reads as
  `Corrupted`, and sequential-storage's auto-repair (which runs on reads
  too — `iter()`/`peek()` are not read-only!) erases the whole page. Cost:
  one page of history (~170 hourly or ~30 baseline records), not one
  record. Acceptable here, but it must be **visible**: count repairs and
  export them (`jura_stats_flash_repairs_total`).
- Replay must tolerate **out-of-order, duplicate, and stale timestamps**: a
  half-erased page can leave perfectly CRC-valid items from the previous
  ring cycle, and a corrupted page-state map can rotate the iteration
  start. Bucket strictly by record timestamp; never fold records in as a
  trusted sequence. Absolute totals make this survivable — if the code is
  written that way from the start.
- **Epoch breaks need two guards, not one.** Machine swapped out (total
  drops): treat as fresh start. Machine swapped *back* (total lower than
  the loaner's but real and huge relative to the last record): naive
  clamping would attribute the returning machine's whole lifetime to one
  bucket. So the clamped delta gets its own plausibility ceiling; a bucket
  that exceeds it renders as "epoch reset, no reliable count" — honesty
  over fabrication, same rule as everywhere else.
- Health: the storage module keeps a `Health` state; N consecutive flash
  errors trip it to `Disabled` — history stops touching flash but keeps
  serving RAM aggregates, and `/metrics`/BLE are never casualties of a bad
  ring. A `history` cargo feature (default on) exists purely to bisect
  suspected flash/radio interactions by build flag.
- Observability, since every failure above is otherwise silent:
  `jura_history_health`, `jura_stats_flash_repairs_total`,
  `jura_stats_items_replayed`, `jura_stats_items_corrupt`,
  `jura_stats_replay_seconds`, `jura_stats_pushes_total{ring}`,
  `jura_stats_push_errors_total{reason}`, `jura_flash_capacity_bytes`,
  `jura_time_synced`.

## Runtime shape

### Seam changes in `metrics` (small, load-bearing)

- `publish` gains a **generation counter** on the snapshot and bumps a
  `Watch` itself in its accepted branch — not the BLE loop. Rationale: the
  accept/reject decision already lives inside `publish`; signalling there
  removes a "remember to signal" invariant from the 1265-line main.rs, and
  survives REFACTOR.md's planned extraction of the call site.
- `publish` returns / signals `Accepted::{Normal, Discontinuity}` instead
  of `bool`. The existing escape hatch (accept after 3 consecutive sanity
  rejects) is exactly the machine-swap case: on `Discontinuity` the history
  task re-baselines silently and writes one EPOCH_BREAK baseline record —
  **no per-product events** (otherwise the ticker gets ~20 garbage entries
  with underflowed deltas).
- Watch payload = `{generation, accepted}`, so a consumer waking late can
  tell "the publish I was told about" from "three newer ones landed" —
  aggregation stays idempotent by construction.

### Ownership / communication topology

| static | primitive | writer → readers |
|---|---|---|
| `metrics::SNAPSHOT` | CS `Mutex<RefCell<Snapshot>>` (exists) | BLE loop → render, history |
| `metrics::PUBLISHED` | `Watch<{generation, accepted}>` | `publish` → history, display, spare |
| `clock::OFFSET` | CS mutex + `Watch` for synced | sntp task → history, display, render |
| `storage::FLASH` | async `Mutex<YieldingAsync<BlockingAsync<FlashStorage>>>` + `Partition` views | — → history (sub-ms ops), OTA handler (tens of s) |
| `history::SUMMARY` | CS `Mutex<RefCell<Summary>>`, ~200 B, clonable | history → `render` (sync!), http |
| `history::DETAIL` | async `Mutex<Detail>` in `StaticCell`, ~18 KiB | history → display task, dashboard |

The split matters because `metrics::render` is a plain `fn` called from the
HTTP handler: it can clone a small `Summary` out of a critical section
(existing pattern) but must never memcpy an 18 KiB aggregate with
interrupts masked. Big state uses the async mutex held across `await`s,
exactly like http.rs's body buffer. Neither aggregate lives inside the task
future (task-pool `.bss` that nothing lints) — `StaticCell` statics, like
http/mdns already do.

The flash-mutex shape also resolves the OTA collision for free: history
missing an hour boundary because the OTA handler held the lock simply
writes no record, and the staleness rule makes the next record span the
gap honestly. That property is the design's best accident; it is now load-
bearing, so it's stated here as an invariant: **hourly records are written
only when there is genuinely fresh data, and a quiet-but-connected hour
produces a real zero-delta record** (`last_success` advances every
background refresh while BLE is up), so "no coffees for 8 h" and "bridge
down for 8 h" are distinguishable *from the ring alone*. Don't break this
when touching the staleness rule.

### The history task

1. **Replay first, before radio bring-up.** Replay needs no clock (records
   carry their own time) and no network — and doing it before
   Wi-Fi/BLE exist means the interrupt-off read windows can't hurt anyone.
   With the shrunk rings it's ~400–500 KiB worst case; `YieldingAsync`
   paces it regardless. Export `jura_stats_replay_seconds`.
2. Build the RAM aggregates; **seed the event-diff baseline from the
   newest replayed record / current snapshot — never from zero** (or the
   first publish after boot becomes one giant fabricated event; also: no
   events at all from the first publish of a session).
3. Await first clock sync (or RTC anchor); write the ANCHOR record; write
   the (rate-limited) BOOT baseline record.
4. Loop on `select`:
   - **UTC hour tick** (pre-sync: every 3600 s of *uptime* instead, records
     stamped `TIME_VALID=0` with uptime_minutes — same code path, different
     stamp): read snapshot, staleness rule, push hourly delta record; if
     the tick is local midnight, push the daily baseline. On the first
     synced tick after unsynced ones, re-align to the UTC hour grid.
   - **PUBLISHED watch**: update live aggregates; on `Normal`, diff
     per-product counters against the last seen set and append event
     records; on `Discontinuity`, re-baseline + EPOCH_BREAK record.
5. Republish `Summary`; signal the display.

Hour-bucket accuracy is bounded by the 300 s refresh cadence, not the
clock: at a boundary the freshest counters can be ~5 min old. The
staleness rule keeps the *timestamp* honest (fuzzy columns, never wrong
ones). Optional sharpening, the one change inside the BLE scheduler this
plan ever wants: a fourth `Trigger::Boundary` that pulls a refresh in at
HH:59:50 — best done after the scheduler-struct extraction (see
coffee-core), not by adding a sixth `&mut` to `schedule_retry`.

### RAM aggregates

Built incrementally during replay and on each publish:

- **year heatmap**: brews-per-hour, saturating u8, 366×24 = 8.8 KiB,
  keyed by **UTC hour**, rolling by calendar date (index =
  day_of_year % 366, later year overwrites), each day slot carries an
  epoch tag so January doesn't render last year's December as live data.
  Local projection happens at render time (fall-back day: two UTC hours
  sum into local cell 02; spring-forward: local cell 02 legitimately
  stays 0 — that hour didn't exist). Kept despite being dense because the
  HTML dashboard renders 8784 cells happily even if the e-paper doesn't.
- **gap bitmap**: 366×24 bits ≈ 1.1 KiB marking cells that overlap an
  outage — so displays can hatch "unknown" instead of drawing a zero that
  lies. Cross-boundary deltas follow the event-ring convention: credited
  to the bucket containing the later record's timestamp.
- **typical week**: 7×24 sums (u16) + week count — the aggregate the
  e-paper actually renders as its heatmap, and the base for "busier than a
  typical Tuesday" and peak-hour callouts.
- **daily totals**: ~400 × u16 + epoch tags, for calendar view and weekly
  windows (ISO weeks, Monday).
- **recent baselines**: last ~26 hourly + ~8 daily for live per-product
  windows.
- **records & streaks scalars**: current/longest streak, peak hour — a few
  dozen bytes, huge personality-per-byte on an office display.
- **care state**: last-moved date + total-then per care kind (built by
  scanning the small baseline ring backward at replay; kept live by also
  diffing care counters on publish) → "cups since last descale".
- **last N=8 events** for the ticker.

~18 KiB + ~1–2 KiB queue caches, against 512 KiB HP SRAM. Rare queries
(arbitrary date ranges, per-product trends) are explicitly allowed to be a
**cold path**: a bounded on-demand scan of the baseline ring (≤ ~950
records) rather than something the hot aggregate must pre-answer.

## Machine-out-of-range is a first-class state

The devkit will regularly run away from the machine (development happens at
home; the machine lives at the coworking space). This is not an error case,
it's a mode, and two consequences follow:

- **UX**: every renderer must be designed for "no machine in range" as a
  normal screen, not a degenerate one. The Summary always carries link
  state + last-data age (both already in `Snapshot`); replayed history
  still renders fully when the bridge is down — the display shows the
  heatmap/records/ticker from flash with a "last seen the machine
  <age> ago" line, rather than blanking. The existing honesty rules
  (absent ≠ zero, gap ≠ quiet) already point this way; this section makes
  it binding: **every display/dashboard view must be reviewed against the
  no-machine state**.
- **Testing**: a `sim` cargo feature (off by default) adds a task that
  plays synthetic counter movements — a scripted "office day" or a random
  walk — through the *real* `metrics::publish` seam. Everything downstream
  (Watch, history task, rings, aggregates, e-paper, dashboard) runs
  unmodified against fabricated but well-formed data. This is how the
  display and the whole persistence pipeline get developed at home, and
  how DST/epoch-break scenarios get exercised on real hardware instead of
  only in host tests. It reuses the publish path on purpose: if the sim
  needs a special path, the seam is wrong.

Which plan steps need the machine at all: only step 4's "cross-check
against Prometheus for a few days" (deploy at the office, passive) and
final end-to-end validation. Steps 0–3, 5–6, the display, and the
dashboard are all home-testable — flash rings don't care where the
counters came from.

## Display & dashboard (consumers of the read API)

Three renderers, one query layer — which is exactly why the aggregate is a
standalone module, not display code:

1. `/metrics` gains a few cheap derived series (`jura_brews_today`, …) from
   `Summary` — free cross-check against Prometheus's own windowing before
   any display exists. The heatmap does **not** go on `/metrics` (the 8 KiB
   body buffer is already crowded; truncation is the failure mode).
2. **e-paper task** (Waveshare 3.7″, 480×280, SSD1677): driven by the
   in-house `epd3in7` crate (`../esp32-epaper/drivers/epd3in7`) — fully
   async on `embedded-hal-async` traits (any `SpiDevice`), B/W **partial
   refresh with byte-aligned windows** plus Full/Fast/Turbo waveforms, and
   embedded-graphics framebuffers with rotation. Two integration facts:
   its framebuffers are heap-allocated (16.8 KiB for 1bpp — fine,
   esp-alloc is already installed), and its documented refresh hygiene is
   a **full refresh roughly every 5 partials** to shed ghosting. Renders
   the typical-week heatmap, today/this-week, ticker (product names via
   `jura::stats::product_name_ef562`, "×2" from delta, "~" when APPROX),
   the live **alerts strip** (fill water / empty grounds / descale due —
   already in `Snapshot`, zero new storage, the single most useful thing
   for a person standing at the machine), care countdown, streak/records
   line. Refresh policy, now that partial refresh is real: ticker/today
   counters update via partial windows on the publish-signal debounce
   (~2–5 min coalescing so a morning rush is one update, not five); the
   hygiene full-refresh doubles as the slow-cadence repaint that picks up
   heatmap/streak changes (plus a 15–20 min force-redraw floor). Alerts
   get a shorter debounce (~30 s) but require the bit to hold across ≥2
   polls — the dongle's snapshot is documented-stale for the first seconds
   and bits 149–151 are noisy.
3. **`GET /` HTML dashboard** (later): server-rendered from the same API,
   `metrics::render`-style buffer writing, no JS in v1, meta-refresh for
   liveness; the one place the full 366×24 year heatmap shines (inline
   SVG/table). Needs its own, bigger body buffer.

## The coffee-core crate (do this before writing record code)

`firmware` **cannot host-test anything** — `[lib] test = false`, target
pinned to riscv32 with build-std; the only host tests in the workspace are
`cargo test -p jura-protocol`. So "pure code with unit tests" is not a
style preference, it's the only way to get a test at all. New crate
(`coffee-core`; keep `jura-protocol`'s identity clean — our record format
and Prometheus rendering are not Jura's protocol):

- `Snapshot` + the sanity window (`anomaly` — subtle, load-bearing,
  currently zero tests), with `Instant` replaced by a plain `Uptime(u64)`
  newtype so the crate has no embassy dependency.
- `render_into` + `product_label` + `BufWriter`, with the four impurities
  (reset reason, boot count, heap stats, elapsed) folded into a
  `Diagnostics` parameter → the exposition format becomes golden-testable.
- Civil-time math (days-from-civil, last-Sunday rule, ISO week).
- Record encode/decode with golden byte fixtures per version.
- `History` as a **pure state machine**: `on_publish(at, snap, accepted) ->
  records-to-write`, `on_boundary(at) -> Option<Record>`, `replay(iter)`,
  `summary()`. The firmware's history.rs becomes a ~60-line I/O shell:
  await, call, push, republish. Every edge case in this document — gaps,
  reboots, epoch breaks, both DST days, clock steps, out-of-order replay —
  becomes a host test that runs in milliseconds instead of an assertion in
  markdown.

Later (separately, it's independent): extract main.rs's refresh scheduler
(`next_status`/`next_lifetime`/`next_care` + `schedule_retry`'s five
out-params) into a tested `Scheduler` struct in the same crate; that's
where `Trigger::Boundary` lands as a one-liner.

## Hardware measurements that gate this design

Run these on the OTA plan's step-2 harness *before* freezing the record
layout; every timing claim above inherits from them:

1. Per-call ROM read overhead / bulk read throughput on C6 — no published
   benchmark exists; the replay budget is an estimate.
2. Sector-erase duration under active BLE + Wi-Fi (30–45 ms is a floor;
   IDF warns interrupts prolong erases) and whether the links ride through
   repeated interrupt-off windows (no known C6 issue either way — the
   historical hangs were dual-core S3 cache problems).
3. espflash's flash-size header on this module (then pin `8mb` anyway).
4. How many product slots this machine actually sets (worst-case baseline
   record sizing).
5. Whether esp-hal's RTC clock survives a software reset (optional
   nicety only).

## Alternatives considered

- **Per-brew event log as the backbone**: misses offline brews;
  reconciliation against lifetime counters rebuilds the baseline design
  anyway. Hence backbone/garnish split.
- **RTC RAM as the store**: dies on power loss.
- **Pull history from Prometheus**: couples the display to LAN + server;
  fine later as enrichment, wrong as the primary path.
- **`ekv`**: stale release (1.0.0, 2024), own flash trait, own README
  points small datasets at sequential-storage.
- **`map` for history**: append-only time series want the queue's ring
  semantics. But `map`'s rejection is narrowed, not total: the reserved
  checkpoint region would hold a compacted aggregate under one key,
  rewritten daily, making boot ~one bulk read + a tail replay (~10 ms).
  Deferred until replay is *measured* slow — the shrunk hourly ring may
  make it moot.
- **`SharedRamRing`** (sequential-storage 7.2+, `shared-ram-ring`
  feature): a sync, ISR-safe RAM ring with a drain task — a nice
  alternative shape for the event pipeline (enqueue in `publish`, drain to
  flash elsewhere) if the Watch+diff seam ever feels racy. Its lossiness
  on power cut is exactly event-ring-acceptable. Noted, not required.
- **Hand-rolled fixed-stride ring** (one bulk 4 KiB read per page instead
  of two ROM calls per item, ~100× fewer critical sections on replay):
  real, but you inherit the power-fail reasoning sequential-storage has
  fuzzers for. Only if measurements demand it, and never by parsing
  sequential-storage's private framing.

## Dependency changes, in one place

- New crates: `esp-storage = { version = "0.9.0", features = ["defmt",
  "esp32c6"] }`, `sequential-storage = "8.0.1"`, `sntpc = "0.11.0"`,
  `sntpc-net-embassy = "0.11.0"`, `sntpc-time-embassy = "0.6.0"` (0.6 is
  correct — the family's versions aren't aligned), and later `epd3in7`
  as a path dependency from `../esp32-epaper/drivers/`.
- Promote to direct dependency (already in the tree via esp-hal):
  `embassy-embedded-hal` (for `BlockingAsync`, `YieldingAsync`,
  `flash::partition::Partition`).
- Feature changes: `embassy-net` gains `dns` (for pool.ntp.org — see the
  SNTP section); new firmware features `history` (default on, bisection
  aid) and `sim` (default off, synthetic publisher).
- New workspace member: `coffee-core` (pure, host-tested; no embassy/
  esp-hal deps).
- Check at add-time (not verified): sequential-storage's and sntpc's
  defmt-integration feature names.

## Incremental plan (resequenced: validate math before flash, measure before layout)

0. **Shared repartition** = OTA step 1 + the `stats` csv entry + the
   `storage` module (partition lookup by name, flash mutex, `Partition`
   views, ring identity magic, Health) + `espflash.toml` with
   `flash_size = "8mb"` + partition/capacity metrics. (~1 day)
1. **Measurement harness** = OTA step 2, extended with timed bulk reads
   (gates replay budget and the erase-under-radio question for both
   plans). (~half day on top of OTA's)
2. **coffee-core extraction** (~half–1 day): pure move of Snapshot/sanity/
   render + first-ever tests for them. No behaviour change.
3. **Clock** (~half day): sntp task, offset module, civil-time math in
   coffee-core with DST tests, `jura_time_synced`.
4. **RAM-only aggregates + read API + derived `/metrics` series + the
   `sim` feature** (~1 day): live publishes only, zero flash. The sim
   publisher is built here, first — it's what generates data at home, and
   it's also the honesty check that the aggregates work from the publish
   seam alone. Then, when next at the office, run for a few days against
   Prometheus — this splits "is my date math right?" from "is my flash
   ring right?" into independently debuggable questions.
5. **Rings, write-only** (~1 day): record codecs (golden tests), pushes +
   push metrics, token-gated `GET /history.bin` dump (reuse the OTA_TOKEN
   pattern); verify on-flash bytes offline before any decoder runs on
   boot.
6. **Replay** (~1 day): before-radio, yielding, out-of-order-tolerant;
   replay metrics; then the boot record + anchor logic.
7. **Event ring** (~half day): publish-seam changes (generation,
   Accepted enum, Watch in publish), diff with discontinuity suppression,
   care-code reservation honored.
8. **Display task / HTML dashboard / OTA steps 3–4**: independent of the
   above and of each other.

## Execution log (2026-08-08): what was built and where reality disagreed

Steps 0 and 2–7 were implemented in one day (steps in order 0 → core →
2 → 3 → 4 → 5 → 6 → 7, each verified before the next), then OTA.md's
steps 3–4 on top. coffee-core carries 113 host tests; the firmware builds
warning-free in all three feature combos (`default`, `sim`,
`no-default-features`). Everything below was validated on the devkit at
home — machine out of range, which exercised exactly the mode this
document said must be first-class.

### Corrections to claims made above

- **espflash config**: there is no top-level `flash_size` — it's
  `[flash] size = "8MB"`, and the case matters twice over: lowercase
  `"8mb"` in the TOML makes espflash **silently discard the entire file**
  (partition table included, no warning, exit 0), while the *CLI* enum
  wants lowercase `8mb`. Worse, espflash resolves the config's
  `partition_table` path against the CWD, not the config file, so the
  cargo runner passes `--partition-table ../partitions.csv` explicitly.
- **`jura_stats_flash_repairs_total` cannot exist**: sequential-storage's
  auto-repair runs behind `run_with_auto_repair!` and a successful repair
  is byte-identical to a plain success at the API. The substitute is
  `jura_stats_push_errors_total{reason="corrupted"}` — corruption that
  *survived* the library's own repair pass, strictly worse news.
- **`YieldingAsync::read` does not yield** (only write and per-sector
  erase do), so the "replay is paced by YieldingAsync regardless" claim
  was wrong — replay yields explicitly after every item instead.
- **The record format's u8 section length cannot hold the 63-product
  worst case** (63×5 = 315 B). The absolute-counters section is allowed
  to repeat (51 entries per section); decoders concatenate. Worst-case
  baseline record: 358 B, right at the "~360" estimate.
- **`day_of_year % 366` collides** (leap-year Dec 31 vs Jan 1) with
  1-based day-of-year; the heatmap index is 0-based instead, with the UTC
  year as the epoch tag.
- **sntpc pulls chrono in** (its defmt feature is non-optional about it —
  compiles fine no_std, costs nothing at runtime), and
  **sntpc-net-embassy needs its `ipv6` feature** on our dual-stack build
  or it fails with a non-exhaustive-match compile error. `embassy-net`'s
  `dns` feature also adds a DNS socket to the SocketSet (SOCKET_COUNT
  +2 with the SNTP socket) and smoltcp's DNS tables default to **1**
  result and 1 server — `dns-max-result-count-4` and
  `dns-max-server-count-3` are required for rotation to mean anything.
- **The "hourly record at tick T" convention hid a one-hour shift**: the
  live path credited a publish to the hour it arrived in, replay credited
  the stamp's hour — a replayed heatmap disagreed with the live one by one
  hour. Both paths now share one rule, `credit_instant = stamp − 1 s`
  (interval end exclusive; identical to "bucket of the later record" for
  gap spans), locked by a round-trip test that aggregates a scripted day
  live, encodes the records it emitted, replays them into a fresh History
  and asserts identical heatmap/daily totals.
- **Two cross-cutting bugs found by the step-7 audit**: a machine swap
  reset every "cups since descale" countdown (care folding ran before the
  discontinuity branch — the loaner's totals leaked in), and a product
  counter in the reserved ≥0x80 range would have rendered in the ticker
  as a phantom descale. Both fixed with tests.
- **Replay dedup needed more than the design said**: a stale CRC-valid
  record from the previous ring cycle doesn't just double-count — it can
  roll a heatmap row *backwards* a year, zeroing a live day. Heat rows and
  daily slots only roll forward now; dedup is a 32-entry sliding window
  keyed `(ring, boot_id, time, total)`.
- **`clock::set_floor` needed its own plausibility guard**: one
  corrupt-but-CRC-valid record dated 2087 would otherwise veto every SNTP
  answer forever, and be replayed again next boot.

### Structural choices made at build time

- Each ring's first 4 KiB sector holds the identity record; the range
  handed to sequential-storage starts at +0x1000, so the library never
  sees the identity sector. Capacities: hourly ~9 200 records
  (~12.8 months), baseline ~850, events ~5 300.
- `Health` has three states (`Disabled`/`Ok`/`Faulted`) — "never sound"
  and "went wrong later" are different alerts.
- `History` measures 18 240 B, `Summary` 112 B (asserted in tests, and
  the gap bitmap stores *observed* bits, not gap bits — the `0xFF`
  initialiser had silently moved all 17 KiB into `.data`).
- The `sim` feature accelerates *volume* 60× but not the calendar (a
  second "what time is it" would fork the clock seam); DST/epoch
  scenarios live in host tests. The sim publishes only while no machine
  is connected and never fakes `set_connected`.
- The /metrics body buffer grew to 12 KiB (8 621 B measured with 24
  products; the old 8 KiB left ~340 B of margin).
- Care events in the ticker: codes 0x80–0x85 in `MAINTENANCE_KINDS`
  order, but only person-performed kinds are *emitted* (descale, filter,
  cleaning, cappuccino-clean) — the EF562M capture shows 2 718 automatic
  coffee-rinses against 5 638 brews, which would evict every real coffee
  from an 8-entry ticker. Emission policy, not format: all six codes stay
  reserved and decodable.

### First day on hardware (devkit at home, no machine)

- Boot: rings open (63+31+31 pages, ~1.5 KiB cache), identity sectors
  written on first open, replay of the day's accumulated records in 4 ms;
  the counter climbed 0 → 14+ across the day's reboots and never lost or
  duplicated a record through ~10 reboots and 4 OTA slot switches.
- **Measurement item 5 is answered: yes** — the C6's LP timer survives
  soft/WDT resets (verified in esp-hal source *and* live: the RTC-fast
  anchor gave history a valid clock before Wi-Fi associated, and the
  first SNTP answer confirmed it with a 0 s step). Items 1–4 (ROM read
  overhead, erase-under-radio, worst-case product slots) still need the
  office.
- **An unplanned radio finding, the mirror image of the section above**:
  trouble's `ScanConfig::default()` scans with window == interval — the
  receiver on 100% of the time — and under coex that starves *Wi-Fi*:
  /metrics scrapes measured 1–12 s (TCP SYN retransmits) whenever the
  machine was out of range. Duty-cycling to the classic background-scan
  pairing (112.5 ms / 1.28 s ≈ 9%) brought scrapes back to ~40 ms.
- **OTA (OTA.md steps 3–4) is live**: four updates pushed, ~23 s for a
  1.19 MB image including the read-back SHA-256, history writing to its
  rings *during* the OTA write — the shared-flash-mutex design holding in
  practice, not just on paper. The auto-revert fired for real once: the
  AP here can take >3 min of `NoAccessPointFound` before a lease, the
  120 s self-test window reverted a good image, and the widened 300 s
  window was itself shipped via OTA. OTA.md's own execution notes record
  the crate-level traps (OtaUpdater's sequence underflow on erased
  otadata, edge-http draining bodies even on the error path).
- Build-time secrets (`WIFI_SSID`, `OTA_TOKEN`, `HISTORY_TOKEN`) come
  from the direnv-managed `.envrc` and **nothing rebuilds when they
  change** — `ota.sh` touches the `option_env!` call sites before
  building for exactly this reason. A cached build once shipped
  literal-`changeme` credentials; `strings <elf> | grep changeme` is the
  cheap pre-flash check.

### Still open

Step 1's measurement harness (items 1–4 above); step 8 (e-paper task,
`GET /` dashboard); the step-4 cross-check against Prometheus once the
device sits near the machine for a few days; `Trigger::Boundary`
(deferred until the scheduler extraction); the checkpoint region stays
reserved and empty until replay is *measured* slow (at 4 ms for today's
tail it is nowhere close).
