# Firmware changes that replace dashboard guesses

This is an implementation brief for a fresh session. It says what to build, in what order, and how to check it.

Sources:

- the code at `838c1591`;
- the captures in `docs/captures/`;
- a production export taken 2026-12-24 14:11, covering machine 100 since August and the loaner, machine 5.

Paths are relative to the repo and times are Paris time. Nothing was built, flashed or run against the machine.

The proposals describe the code at `838c1591`. Its file paths and line numbers no longer all hold; see [Status](#status) for what has been built since.

**Not verified:** Prometheus answered 502 throughout, so every `/metrics` counter is unread. That covers aborted brews, disconnects and pushes. Read those counters first (see "Before you start").

## Ranked summary

| # | Proposal | Replaces | Measured size | Wire / schema | Flash format | Effort |
|---|---|---|---|---|---|---|
| 1 | Say `machine_off`, and stamp contact correctly | The "off" and shutdown guesses | 43 of 48 `away` periods are switch-offs; 4 of 51 returns are stamped 37-111 s late | New status name only | No | S |
| 2 | Restore product counters at boot | Lost brews, `total = 1` | About 44 of 4,418 brews missing, at least 16 of them across a proven reboot; 5 bad rows | None | No | M |
| 3 | Stop pushing `coffee_ready` | Noise | 64% of signals, 69% of pushes | None | No | S |
| 4 | Find the machine sooner after power-on | Brews without volume or time | About 18 of the 29 unmeasured brews since 7 December | None | No | S, with a Wi-Fi test |
| 5 | Push the daily counter baselines already on flash | Missing-brew detection, unknown rinses | About 1-2 records a day, possibly back to August | New request and table | No | M/L |
| 6 | Heartbeat | "No news" versus "board offline" | At most 144 requests a day | One small table | No | S/M |
| 7 | Machine's own descale and clean percentage | Median interval between care sessions | One full care cycle recorded so far | Reuses the table of #5, or a new one | No | M, logging trial first |
| 8 | Strength of doubles, and the stored recipe size | Unknown strength | About 1,240 rows (28%) without strength | Possibly none | Optional section only | S to M, knob sweep first |
| 9 | Aborted brews | Nothing today | Unknown | New table | No | M, read the metric first |
| 10 | Badge aggregates (NFC) | Nothing today | Unknown | New table | No | L, owner decision |

## Status

As of 2026-12-24. "Built" means merged with host tests. Nothing has been flashed or run against the machine, so no "Accept when" item that needs the board, the machine or production data has been checked.

| # | State | Unverified without the machine |
|---|---|---|
| 1 | Built: the board sends `machine_off` and holds it while scanning, holds falls during `please_wait`, debounces contact as one state; the dashboard reads it | That real switch-offs and dropouts are told apart. The second off condition rests on one case |
| 2 | Built: replay restores the product counters from the newest baseline plus later events | A reboot with a brew made while the board is down |
| 3 | Built: `coffee_ready` is not pushed; the seven alerts the dashboard follows are reported clear once per boot. A service request now falls only on a mask with `coffee_ready` set | Signal volume, and dropped queue items after a boot |
| 4 | Built: the backoff cap is 30 s, PROGRESS is logged in the trust window, a running brew is tracked from link-up, and a brew a dropped link interrupts is kept | The week of overnight scrape times, and what PROGRESS reports while a session opens |
| 5 | Built: `POST /v1/snapshots`, its table, the board's Baseline ring delivery, the dashboard's missing brews and rinses, and `tools/stats-dump` | How far back the flash ring reaches (not read) |
| 6 | Built: heartbeat, `contacts` and `outages`, and the dashboard's offline state | The 12 min freshness and single outage row on the real board |
| 7 | Built: the mode echo check, mode 8 read after each maintenance refresh, `POST /v1/readings` on change and once per boot, the `readings` table, and the dashboard's percentages with a range of brews and days until due | One care cycle: the step size, whether the percentage grows evenly with brews, and whether 100 coincides with the alerts |
| 8 | Optional detail section built (raw byte, first target, `PARTIAL`), with a smaller event batch; no marker byte added to the decode table | The knob sweep, and whether doubles report strength at all |
| 9 | Skipped: the board counted 1 aborted brew in 17 days (`jura_brew_aborted_total`, read 2026-12-24), so a table would stay nearly empty. Brews stopped early probably arrive as completed ones; see `docs/firmware-ideas-round3.md` | |
| 10 | Not built: needs the owner's decision | |

## Corrections to round one

- **Brews without volume are not replayed ring records.** Volume, strength and timing are stored in the event ring and are replayed (sections `0x07` and `0x08`, `coffee-core/src/record.rs`). The 221 rows flagged `APPROX` are brews nobody watched, inferred from a counter change. Their volume was never known. Extending the ring would not help; watching more brews would (#4).
- **`machine_off` cannot require `coffee_ready` to be clear and nothing else.** One of the 43 switch-offs never showed `please_wait`, and one dropout had `coffee_ready` clear because the tank was empty. The rule in #1 handles both.
- **A heartbeat does not fix the "newest run" rule.** The dashboard picks the newest board run by arrival time because the first mask after a boot reports only set bits. That is a signal-format question, covered in #3. A heartbeat only says when the board last spoke.
- **Doubles raise `total` by 1, not 2.** This holds for 640 of 647 two-espresso rows and 537 of 538 two-coffee rows. The doc comment on `cup_count_ef562` (`jura-protocol/src/stats.rs:370-374`) says +2 and is wrong.
- **"`0xfe` is the top knob notch" is doubtful for doubles.** None of about 1,150 live two-espresso, two-coffee and two-ristretto brews decoded to it, while single coffees report the top strength on about 14% of brews.
- **`0x3f` (two coffee specials) does not use the pair encoding.** 15 of its 19 rows carry a plain strength.
- **Several round-one dashboard fixes have shipped:** newest-run alerts, flap merging, the grounds countdown and ignoring `total = 1`.

## Release plan

### Before you start (no code)

1. Read `jura_brew_aborted_total`, `jura_ble_disconnects_total`, `jura_care_total{kind="coffee_rinse"}` and `jura_push_*`. If aborts are near zero, drop #9.
2. Measure stack margin, image size and free heap on the current build, as the baseline for the budgets below.

### Release A: no backend change (#1, #2, #3, #4)

1. **Dashboard first.** Add `machine_off` to `MACHINE_STATUSES` (`dashboard/src/lib/products.ts`) and map it to the existing `off` state. Unknown names are filtered out, so firmware sent first would leave the machine shown as on.
2. **Firmware.** #1, #2, #3, the mode-echo check from #7, and #7's logging-only trial. Ship #4 as its own commit so that it can be reverted alone.
3. Compare a week of data against each section's acceptance criteria.

### Release B: one backend migration (#5, #6, and #7 if its trial succeeded)

Deploy backend, then dashboard, then firmware. The backend answers 400 to unknown keys (`backend/src/validate.ts:103-104`) and the board drops a batch on a 4xx. A push to `main` applies the migrations and deploys the backend, then the dashboard (`.github/workflows/deploy.yml`). It does not flash the board, which needs `ota.sh`.

### At the machine

About two hours in total, and each test stands alone. Field names are in the [protocol map](protocol-map.md).

The dongle accepts one client, so the board must be off for anything that uses a script. The scripts write a JSONL file; type a note at each action, and move the file to `docs/captures/`. `probe` below is `scripts/bluefrog_probe.py`. Steps marked "board on" need no script: the board's own records answer them.

Ordered by value:

| # | Test | Exact steps | Record | Settles |
|---|---|---|---|---|
| 1 | Strength of doubles, 15 min | `probe --strength-sweep --interval 0.2`. For 2 espressi, then 2 coffee: start the brew, and turn the knob one notch at a time to the top and back **during the grind**. Before the grind the machine ignores it. Then one of each without touching the knob | Knob position and time at each notch; bytes 3 and 4 | Whether `0x80` means "not set", what `0xfe` is, and #8 |
| 2 | Temperature, 5 min | In the menu, note the temperature of 2 espressi and hot water. Brew a coffee, change its temperature setting, brew again, put it back | Setting and byte 11 for each brew | Byte 11 |
| 3 | Stored strength, 5 min | Note coffee's stored strength in the menu, then change it by one. Brew once without the knob and once turning it during the grind. Put it back. Works with the board on, reading `strength2_raw` | Setting, and bytes 3 and 4 for both brews | Byte 4 |
| 4 | Switch on and off, 15 min | `probe --only power-cycle --interval 0.2`. Press off, wait for the rinse, wait a minute, switch on, wait until ready. Put a measuring cup under the spout for each rinse. Then let the machine time out once with the script still running | Time of each display message; ml per rinse; whether the link drops | Phases `0x20`, `0x21`, `0x25`, bits 11, 18, 26 and 47, water used by rinses (#5), and whether the off button and the timeout look different (#1) |
| 5 | Stop a brew early, 2 min, board on | Read the coffee count in the machine's statistics menu. Start a coffee, stop it half way, read the count again. Repeat, stopping during the grind | Both counts; the board's log line; whether an event arrives, with which volume | Whether a stopped brew counts, and #9 |
| 6 | Drawer, 5 min, board on | When the drawer is nearly full, pull it for 2, 5, 8 and 15 s without emptying it | Whether the grounds alert comes back at once or after a full count | The 5 s threshold in `lib/supplies.ts` |
| 7 | Raw advertisement, 5 min | With a BLE scanner on a phone, read the dongle's whole manufacturer data (company `0x00ab`) with the machine ready, brewing, with the tank out, and off | The hex string in each state | Whether anything after the 12 parsed bytes is live |
| 8 | Programming menu, 5 min | `probe --interval 0.2`, leaving it at its first prompt. Open the menu, walk to one product's settings, stop 10 s on each screen, leave. Do it twice | Display text and time of each screen | The phase `0xFF` layout, bit 29, and whether the menu can be read passively |
| 9 | A clean on its own | Next time only a clean is due, start `scripts/bluefrog_clean.py` before touching the machine | Time of each prompt and button press | The clean without a descale before it; only 10-13 is complete, and it followed one |
| 10 | Settings lock, 3 min | `probe --interval 0.2`, leaving it at its first prompt. Start a coffee and turn the knob during the grind. If the machine refuses, press every button that might explain it | The display message; STATUS and byte 3 | Whether the lock reported on 2026-08-14 still exists, and bit 39 |

### Logging-only trials

- Mode 8, for one care cycle.
- Reconnect timing with the shorter backoff.

## Board budgets

| Budget | Available | Rule |
|---|---|---|
| Stack | See [memory.md](memory.md); a 48 KiB floor (`firmware/build.rs`) | Every byte of `.bss` comes out of it |
| Image | About 106 KB below the 2 MiB OTA slot | |
| Heap | See [memory.md](memory.md) | |
| `/metrics` body | `BODY_LEN` 16,896 (`coffee-core/src/render.rs:136`), about 326 B spare | New series barely fit; log instead |
| Push body | `WORST_BODY` 4,984 (`coffee-core/src/push/delivery.rs:57`), checked at compile time in `push/arena.rs:64` | A new field on events means lowering `BATCH_EVENTS` (30) |
| Signal queue | 12 slots, RAM only, oldest dropped (`firmware/src/push.rs:89`) | |
| Flash | About 1.5 MiB of the 2 MiB `stats` partition unassigned | |

Records are a 12-byte prefix plus tagged sections, and readers skip unknown tags. A new optional section (next free tag `0x09`) or flag bits 5-7 (`record.rs:267-281`) needs **no flash migration**. No proposal here needs one.

In D1, a new table or nullable column is cheap. A new `signals.kind` needs a **table rebuild**, because of the check constraint in `backend/migrations/0002_board_dated_cursor.sql`. No proposal here needs that either.

---

## 1. Say `machine_off`, and stamp contact correctly

**Heuristics replaced**

- `dashboard/src/lib/machine/away.ts`: `SHUTDOWN_S` (15 s), `IDLE_S` (55 min) and `heardAlerts`.
- `dashboard/src/lib/machine/incidents.ts`: `SHUTDOWN_CLEAR_S` (20 s).

**Evidence**

| `away` periods | Count | Signature |
|---|---|---|
| Announced switch-off | 42 | `please_wait` (bit 17) rises 5-8 s before and is still set |
| Unannounced switch-off (12-21 15:51) | 1 | Idle 60 min, `coffee_ready` (bit 13) clear for 45 s, no blocking alert |
| Dropout, `coffee_ready` still set | 2 | 12-07 15:59, 12-22 14:54 |
| Dropout, `coffee_ready` clear because of `fill_water` | 1 | 12-07 10:38 |
| Around a board boot or before alerts were pushed | 2 | 12-06 20:55, 12-07 10:22 |

In four of the switch-offs the machine cleared `empty_grounds` in the same mask that raised bit 17. That is not somebody emptying the drawer.

**Firmware**

1. **Off rule.** At teardown (`firmware/src/ble/app.rs:373-379`), use the last trusted mask. Publish `machine_off` if either condition holds:
   - bit 17 is set;
   - bit 13 is clear, no blocking alert is set, and neither a brew nor a care programme is active.

   Evaluate this before `brew::reset()` and `care::reset()`. The second condition rests on one case.
2. **Hold it.** Keep mapping scanning and connecting to `machine_off` until a session is up. For bit 17, the mask kept in `ALERTS` (`firmware/src/push.rs:158`) is enough. The second condition needs one stored flag. The names live in `PushedStatus` (`coffee-core/src/push/signal.rs:178`) and `pushed()` (`coffee-core/src/status.rs:81-93`).
3. **Freeze falls during shutdown.** In `AlertEdges`, while bit 17 is set, hold back bits that clear and report them once bit 17 clears. Keep reporting rises: `empty_grounds` normally rises about 5 s into a post-brew `please_wait`. Outside shutdown, no other bit fell during a `please_wait` in the data, so nothing should arrive late.
4. **Contact time.** `StatusFilter` (`signal.rs:224`) restarts its 60 s debounce whenever the pending status changes, so `connected` and `machine_alert` alternating delays both. Debounce "in contact" as one state, and stamp it with the start of contact.

**Limits**

- After a board reboot while the machine is off, the board can only say `away`. The dashboard should carry `off` across a boot with no contact in between.
- Auto-off and the button are not distinguishable from current data. `goodbye`, `energy_save` and `switchoff_delay_active` have never been seen.

**Cost.** A few bytes of state. No body, ring or schema change.

**Accept when**

- Host tests replay the six unusual cases above and give one `machine_off` and no false one.
- A test gives no `empty_grounds` fall when it clears in the mask that raises bit 17.
- Over a week, new `away` rows are followed by contact within about 5 min, or by a board boot.
- No contact status is stamped later than the first alert of that contact.

**Effort.** S.

## 2. Restore product counters at boot

**Heuristics replaced**

- `dashboard/src/lib/incomplete.ts`: rows with `total <= 1` are dropped.
- Most future entries in `recordingGaps`, along with the "About 1% of brews are missing" footnote for new data.

**Evidence.** The first reading after a boot seeds the counters and credits nothing (the `!self.seeded` check in `History::on_publish`). Round one reproduced it in a host test. The machine counted 4,418 brews between the first and last stored `total`, and 4,374 are stored:

| Hole | Missing | Boot id |
|---|---|---|
| 09-10 16:59 to 09-11 10:47 | 17 | 1 on both sides. Ids repeat after power loss, so a reboot is likely but unproven |
| 11-13 09:23 to 14:18 | 16 | 5, then 1 |
| 10-13, during the care capture | 3 | Board was unplugged |
| 08-14, 08-21, 11-16, 12-07 | 8 | 12-07 crosses a boot; the others are not established |

Five rows carry `total = 1`: 08-14 (two), 11-03 and 12-07 (two). `History::on_brew` uses `live_total.unwrap_or(0)` before the first reading.

**Firmware**

- `baseline_record` already stores every product counter. `History::restore_machine_state` restores only the serial and care counters.
- Restore the newest baseline that has counters, add the event deltas recorded after it, and set `seeded`. Normal reconciliation then creates `APPROX` events for the difference.
- Baselines from `History::on_shutdown` carry no counters. Skip them, or start writing counters there.
- Before crediting, check that the per-product changes add up to the change in block 0. If they do not, seed as today.
- Keep the existing guards: same serial, no discontinuity, and the 120-brew ceiling.
- A brew seen live before the first reading must not be counted twice, so `unreconciled` must survive that first publish.

**Cost.** One counter set during replay. Check the stack: this is the proposal most likely to touch the 3.5 KiB margin. No wire, schema or flash change.

**Accept when**

- Host tests cover: 16 brews while down gives 16; a live brew before the first reading gives one; a duplicate record, an undated record, a swapped machine and a missing baseline each give today's behaviour or better.
- Rebooting the board, with a brew made while it is down, produces one `APPROX` row and no `total = 1`.

**Limit.** Recovered brews have a catch-up time and no volume. The 44 already missing are not recovered; see #5.

**Effort.** M.

## 3. Stop pushing `coffee_ready`

**Why.** The dashboard has a name for bit 13 and never uses it. In the current 17-day run it accounts for:

- about 71 of 109 signals a day;
- 1,103 of 1,608 separate pushes, or about 65 HTTPS requests a day;
- two of the 12 queue slots for every brew, during an outage when slots matter most.

The dashboard rescans the whole `signals` table when data changes, so this also cuts D1 rows read.

**Firmware.** Mask bit 13 out in `observe_alerts` before queueing. The board still needs it locally for #1. Bits 12 and 18 have 12 rows in total, so leave them.

**What is lost.** The ready bit falls within 3 s of the start on 562 of 587 measured brews, so it can date a brew whose link dropped mid-way. That would have helped 11 brews since 7 December, by two to three minutes each. If that matters, use the bit on the board to date the inferred brew rather than storing 71 rows a day.

**Paired option: a full mask at boot.** `AlertEdges` (`coffee-core/src/push/signal.rs:145-174`) reports only set bits on its first mask, so an alert that cleared while the board was down has no end. The dashboard marks it `lost`.

- Reporting the clear level for the seven bits the dashboard uses (0, 1, 2, 4, 10, 33, 34) costs up to seven rows per boot and no schema change.
- This would let the dashboard drop `newestRun` once older runs no longer matter.
- Send these after the set bits. Together with `booting` and the first contact status they nearly fill the 12-slot queue, so check `jura_push_items_total{result="dropped"}` after a boot.

**Accept when**

- No new row has `bit = 13`, and signals fall to about 38 a day.
- After a reboot with an alert cleared meanwhile, the incident gets an end.

**Effort.** S.

## 4. Find the machine sooner after power-on

**Heuristics replaced.** Fewer uses of the median volume (`dashboard/src/lib/volume.ts`), median duration (`lib/rush.ts`) and "~" times.

**Evidence.** Since 7 December, 29 of 616 brews were inferred rather than watched:

| When | Brews | Likely cause |
|---|---|---|
| Within about 2 min of contact returning | About 18 | The machine was on, and a brew was made, before the board connected |
| During contact, with `coffee_ready` falling and rising again just before | 11 | A link drop shorter than the 60 s status debounce. Unproven without the disconnect metric |

After repeated failures the board waits up to 120 s between scans (`RETRY_INTERVAL_MAX`, `firmware/src/ble/app.rs:56`), and each scan runs up to 20 s. So contact can start about 140 s after power-on. Brew tracking then waits for `STATUS_TRUST_AFTER`, another 10 s.

**Firmware**

1. Lower the cap to 30 s. While the machine is off, the radio scans for 20 s in every 50 instead of every 140.
2. Consider letting the brew tracker run during the 10 s trust window on PROGRESS alone. The window exists because the dongle serves a stale STATUS snapshot for the first seconds of a session (`firmware/src/ble/session/poll.rs:47-50`). Whether PROGRESS is stale too is unknown, so log it first.

**Risk.** Scans take airtime from Wi-Fi. The comment at `app.rs:24-34` records scrapes of 1-12 s at full duty and about 36 ms otherwise; the current duty is 9%. The figure for 9% with a shorter cap has not been measured.

**Trial.** Run the 30 s cap for a week. Compare scrape duration and failures overnight, when the machine is off, with the week before.

**Accept when**

- Overnight scrape failures do not increase, and p95 scrape time stays below 1 s.
- Inferred brews within 2 min of contact fall from about 18 in 17 days to 5 or fewer.

**Effort.** S for the constant; S/M for the trust window.

## 5. Push the counter baselines already on flash

**Heuristics replaced**

- `dashboard/src/lib/incomplete.ts`: `GAP_MIN` (10), `recordingGaps` and incomplete days.
- The "About 1% of brews are missing" footnote.
- Water used by rinses, which nothing shows today.

**What the board has.** `History::on_boundary` writes a baseline at every local midnight, and others follow a boot or an epoch break. Each holds the lifetime total, every product counter, six care counters and the serial. The ring is 128 KiB, enough for one to two and a half years, so it probably reaches back to August. **I have not read the real flash.** No HTTP route exposes it, and pushes cover only the Events ring.

**What it gives**

- Missing brews per product and per day: counter change minus stored brews.
- Products for the 44 missing brews, wherever baselines bracket a hole.
- Rinses per day. The rinse counter went from 3,714 (08-14) to 3,849 (09-21) to 3,931 (10-13), about 3.7 a day. It is read about every 20 min and never pushed.

**Wire and schema**

- New request `POST /v1/snapshots`, one baseline per request. It leaves `WORST_BODY` alone: 20 counters take roughly 400 B, and the 63-counter maximum about 1.1 KB.
- New table, one row per baseline, with the counters as JSON:

  ```sql
  CREATE TABLE snapshots (
    machine INTEGER NOT NULL, boot INTEGER NOT NULL, clock INTEGER NOT NULL,
    t INTEGER NOT NULL, total INTEGER NOT NULL, flags INTEGER NOT NULL,
    at INTEGER, counters TEXT NOT NULL, care TEXT, received_ms INTEGER NOT NULL,
    PRIMARY KEY (machine, boot, clock, t, total)
  ) WITHOUT ROWID;
  ```

- Insert with `INSERT OR IGNORE`, so a replay is harmless.
- The board needs a second delivery position for the Baseline ring, with its own cursor endpoint. Do not reuse `cursors`, which the dashboard reads as "new events".
- Validate as strictly as events: product codes 1-127, u32 counts, six u16 care values.
- Skip anchor and shutdown records, which have no counters.
- Add `snapshots` to the `REVISION` query (`dashboard/src/server/db.ts:116`). One or two rows a day do not hurt the cache.

**Cost.** A second ring scan and position while pushing, using the borrowed `/metrics` buffer. Check the arena assertion and the stack. About 140-300 requests once, then 1-2 a day.

**Cheaper first step.** Someone at the board can read the `stats` partition over USB (`espflash read-flash`, offset `0x410000`, 2 MiB) and decode it with `coffee-core` on a laptop. That shows whether the August baselines exist before anything is built. Reset the board afterwards, as espflash leaves it halted.

**Accept when**

- Delivering the ring twice leaves the row count unchanged.
- For each day after #2 ships, the counter change minus stored brews is 0 for every product. Any other value is a bug or an outage to explain.
- The missing brews of 09-10 and 11-13 are named by product, or shown to be unrecoverable.

**Do not** insert the recovered brews as events: their times would be invented. Show them as a per-day correction.

**Effort.** M for daily snapshots, L with the backfill position done properly.

## 6. Heartbeat

**Heuristics replaced.** Nothing in the code today. The dashboard cannot tell a quiet machine from a dead board, and shows the last status as current.

**Firmware.** The pusher already wakes every 600 s when idle (`RESCAN_INTERVAL`, `firmware/src/push.rs:102`, wait at line 296). If nothing was sent in that time, send the existing `Cursor` request. Its answer (`push.rs:510`) must not move the delivery position. An empty batch is refused by the backend.

**Backend**

- A `contacts(machine PRIMARY KEY, last_ms)` row, updated on every authenticated board request.
- An `outages(machine, from_ms, to_ms)` row when contact resumes after more than 25 min, which is two missed beats plus margin.

**Dashboard.** Read `contacts` in a separate small query. **Do not add it to `REVISION`**, or every beat would invalidate the cache and rescan both tables.

**What it cannot say.** It does not prove the machine's state; #1 does that.

**Cost.** At most 144 requests a day, and #3 removes about 65. Scrapes may wait briefly for the shared buffer.

**Accept when**

- `last_ms` is never older than 12 min while the board is up.
- Unplugging the board for an hour creates exactly one outage row.
- An idle night causes no extra scans of `events` or `signals`.

**Effort.** S/M. Moderate urgency: the current run has no missing sequence number, and the longest signal delay is 76 s.

## 7. The machine's own descale and clean percentage

**Heuristics replaced**

- The "Usual interval" medians in `dashboard/src/components/maintenance/panel.tsx`, today's only hint of when care is next due.
- `dashboard/src/lib/care.ts`: `dueSince`, which infers when care became due from the alert edges.
- Later, perhaps `FLAP_S` (120 s) and `CLEAR_SLACK_S` (900 s), if the percentage proves steadier than the alert bits.

**What the machine exposes.** Statistics mode 8, named `QUERY_MAINTENANCE_PERCENT` (`jura-protocol/src/stats.rs:25`) and never sent. Byte 0 is cleaning, byte 1 the filter (`0xff`, none fitted), byte 2 descaling:

| Capture | Bytes |
|---|---|
| 08-14 | `0a ff 0a` |
| 09-21, around a descale | `00 ff 64`, then `00 ff 00` |
| 10-13, around both programmes | `64 ff 64`, then byte 2 to 0, then byte 0 to 0 |

So it counts up and 100 means due. Step size and linearity are unknown. The one full cycle in production raised the clean alert at about 180 brews and the descale alert at about 229.

**Fix this first.** `classify` (`stats.rs:128-149`) takes a mode-8 answer for maintenance counters, and `refresh.rs:154-164` only logs the mode echo. A stale mode-8 answer could be stored as cleaning counts. Require the echo to match the query, and treat `0x0F` as busy. This is worth shipping in release A on its own. Mode 8 often gives no answer while a care programme runs.

**Trial.** Read mode 8 on the maintenance schedule (`schedule.rs`, about every 20 min) and log changes with `total`, for one care cycle. Nothing is pushed. Someone has to collect the log over serial. If that is impractical, one gauge on `/metrics` must fit the 326 spare bytes.

**After the trial.** Push on change only. Either add a `wear` value to the snapshot of #5, or create `readings(machine, at, kind, value)`.

**Cost.** About 10 s more statistics handshake every 20 min, during which other reads wait.

**Accept when**

- Host tests reject a mode-8 blob answering a mode-4 query, and the reverse.
- Over the trial, values never fall except after a care programme, and reach 100 within a few brews of the alert.

**Effort.** S for the check and the trial, M for the rest.

## 8. Strength of doubles, and the stored recipe size

**Gap.** Two espressos (659 rows), two coffees (549) and two ristrettos (35) have no strength at all. Unmapped marker bytes become `None` (`jura-protocol/src/progress.rs:360-397`).

**Hypothesis.** The marker byte takes a distinct value per notch. Only `0x80` has been seen on real doubles. Single coffees show at least nine levels, not the five the code assumes.

**Experiment.** `scripts/bluefrog_probe.py --strength-sweep` walks the knob during three grinds.

- **Distinct bytes per notch:** extend the table in `progress.rs`. No wire, schema or flash change. Effort S.
- **Same byte at every notch:** the machine does not report it. JURA's own machine files point this way: none gives `0x11`, `0x12` or `0x13` a strength setting. Close this proposal.
- **Unclear:** forward the raw byte as below.

**Optional detail section (only if needed).** Add tag `0x09` with the raw strength byte and the target volume from the first active sample.

- The first target is probably the stored recipe size, before anyone turns the knob. `begin_measuring` in `coffee-core/src/brew.rs` drops it today. It would separate "the default changed" from "people turned the knob".
- The question is real: median coffee volume rose from 100 ml in August to 130 ml in December, while 100 ml stayed the most common size every month. That points to the knob, not a new default.
- The machine's settings cannot be read over BLE (`docs/archive/RESEARCH.md:597-602`), so this is the only route.
- **Cost:** 5 B per live event on flash, two nullable columns, two optional event keys, and a larger `WORST_BODY`. Lower `BATCH_EVENTS` until the assertion passes. No flash migration.
- Never put the raw byte in `strength`: `0x80` would read as 64 beans.

**Accept when** new doubles carry a strength that matches a notch set by hand on five test brews. Old rows stay unknown.

**Effort.** S after a good sweep, otherwise M.

## 9. Aborted brews

**Gap.** The dashboard cannot show cancelled brews. The board counts them in RAM (`ABORTED`, `firmware/src/brew.rs:108`) and logs product, percent, target, dispensed volume and seconds (lines 235-270).

**First.** Read `jura_brew_aborted_total`. The rate is unknown, and what the machine's counters do with a cancelled brew is unknown too. An "abort" after 180 s is the tracker's own timeout, so exclude it.

**Design, if worthwhile.** A separate `aborts` array and table, keyed by `(run, seq)`. A new `signals.kind` would force a table rebuild. Do not store aborts in the event ring: replay and totals would count them as brews. They are lost if the board reboots before sending.

**Cost.** A small RAM queue and a smaller event batch to keep the body within limits.

**Accept when** cancelling a brew at the machine gives one row with the right product and volume, and no brew row unless the machine counted it.

**Effort.** M.

## 10. Badge aggregates (NFC)

**Today.** The reader keeps card identifiers in RAM for the screen (`firmware/src/nfc.rs`, `coffee-core/src/reader.rs`). Nothing reaches flash or the backend, and nobody knows how many people tap.

**Honest limits**

- A card id identifies a person, and a plain hash of one is easily reversed.
- Linking a tap to a brew is a guess about timing.
- Matching cards to names through UniFi Access is possible, but coverage is partial. It belongs in a separate service, not the firmware.

**Smallest useful step.** Count taps and distinct cards per day on the board, and push two numbers. That measures adoption without storing an identifier. It needs a small table, and a bounded set of keyed hashes in RAM that is discarded at midnight.

**Anything per person needs the owner's explicit yes.** That includes pseudonyms: brew times are public to the second, so a stable pseudonym would identify regulars.

**Effort.** M for two daily numbers, L for anything more.

---

## Dashboard heuristics that need no firmware

| Heuristic | Why it stays |
|---|---|
| `FLAP_S` (45 s), `machine/signals.ts` | The descale and clean bits really clear and return within 45 s of a reconnect or wake (24 times). `AlertEdges` could absorb this, at the price of delaying real clears |
| `DRAWER_RESET_S` (5 s), `supplies.ts` | Pull length is already known to about 1 s. Only the drawer experiment can settle the threshold |
| `groundsForecast`, `supplies.ts` | The machine exposes no grounds counter. After pulls of 5 s or more, 23 of 24 intervals are 22-24 brews, so the estimate is good |
| Refill litres, `machine/tank.ts` | There is no tank level. Rinse counts (#5) would explain part of the remainder |
| `CARE_REPEAT_S`, `collapseCare`, `care.ts` | Five duplicate care rows from September and October. Programme ends are dated by the board since December, so this only serves old data |
| `RUSH_GAP_S`, `QUEUE_IDLE_S`, `rush.ts` | Definitions, not guesses. Live brews already give a start as `at - duration` |
| `MIN_COFFEE_S` (15 s), `products.ts` | Five short durations in 17 days. A `PARTIAL` flag (bit 5) set when the first sample is already pouring would replace it, at low value |
| `pace.ts` | Uses completion times and complete days only |

## Considered and dropped

- **A brew start field:** derivable for every live brew.
- **Volume for old or inferred brews:** never measured by anyone.
- **Clock-quality flags:** every brew since 7 December is either exact to the second or marked approximate.
- **Alert kinds on the wire:** a static table in `jura-protocol/src/status.rs:21-98`.
- **Temperature, hardness, recipes, bean or powder:** not readable, or never seen.
- **Live rinse events:** the machine shows a rinse as phase `0x23`, but the counter in #5 is complete and needs no tracking.

## Open questions for the owner

1. Can someone spend about an hour at the machine on the four tests above?
2. Is slightly slower Wi-Fi while the machine is off acceptable in exchange for measuring more first-of-the-day brews (#4)?
3. Can someone read the board's flash over USB once, to see whether the August baselines exist (#5)?
4. Should the recovered missing brews count in totals as a labelled correction, or only appear as a note?
5. Are cancelled brews interesting enough to show, if the counter is not near zero (#9)?
6. NFC: nothing, two daily numbers, or something per person with people's agreement (#10)?

## What the dashboard can delete

Old rows keep their old shape, so most rules must stay for dates before the release. "Delete" here means the code goes; "limit" means it applies only before a cut-off date.

| After | Delete | Limit to older data |
|---|---|---|
| #1 | - | `SHUTDOWN_S`, `IDLE_S`, `heardAlerts` (`away.ts`); `SHUTDOWN_CLEAR_S` (`incidents.ts`) |
| #2 | - | The `total <= 1` filter (`incomplete.ts`) |
| #3 | `ALERT_BIT.coffeeReady` | `lost` endings and `newestRun` (with the full mask at boot) |
| #5 | `GAP_MIN` and `recordingGaps`, if the baselines reach back to August; the "About 1%" footnote, replaced by a real count | Otherwise both, up to the first snapshot |
| #7 | Nothing; the "Usual interval" median stops being the only forecast | `dueSince` |
| #8 | "No strength for doubles" copy, for new brews | The same copy for old brews |

The #1 limits are in place, by board run instead of by date: runs in `board_runs` are read literally (`dashboard/src/lib/machine/firmware.ts`). `heardAlerts` stays for all runs, as an alert can still arrive before the status that has to hold for 60 s.

To delete the #1 rules outright, write the derived `machine_off` statuses into D1 once for the 43 past switch-offs. That changes production data, so ask first.
