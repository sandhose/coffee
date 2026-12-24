# Firmware proposals for more dashboard data

Sources: the code and research docs in `/Users/quenting/Documents/coffee`, the BLE captures in `docs/captures/`, and a copy of the production database (data through 2026-12-24 12:58 UTC). Paths below are relative to the repo; clock times are Paris time unless marked UTC. Nothing in the repo was changed, and nothing was run against the machine or the board.

## Ranked summary

| # | Proposal | Confidence | Wire / schema | Ring migration | Effort |
|---|---|---|---|---|---|
| 1 | Tell "machine off" from "radio dropout" | High (42 of 48 cases carry the signature) | New status name; backend unchanged | No | S |
| 2 | Stop losing brews across reboots | High (reproduced in a host test; one of the two big holes spans a reboot) | None | No | S/M |
| 3 | Board heartbeat ("last seen") | High | One small table; no new request format | No | S/M |
| 4 | Real descale / clean wear % (mode 8) | Medium-high: fields known, linearity not | New readings item and table | No | M |
| 5 | Forward the raw strength byte(s) for doubles | Hypothesis; needs the knob experiment | Optional event field and column | No (new optional section) | M |
| 6 | Daily counter snapshot, to prove completeness | High | Shares the table of #4 | No | M |
| 7 | Push aborted brews | High | New signal kind (table rebuild) | No | S/M |
| 8 | Mark brews joined part-way | High, but rare | One free flag bit | No | S |
| 9 | Per-person data (NFC) | Not recommended now | Opt-in aggregates only | - | L |

**Dashboard-only work comes first** (next section): it fixes the alert display and most of #1 for past data too.

**Rings are cheaper to extend than the brief assumed.** Records are a 12-byte prefix plus tagged sections, and unknown sections are skipped. A new optional section, or one of the free flag bits 5-7 (`coffee-core/src/record.rs:267-281`), needs no migration. Changing the prefix, an existing section or the partition layout would. None of these proposals does.

**Deploy order for any new field: backend, dashboard, then firmware.** The backend answers 400 to unknown keys (`backend/src/validate.ts:103-104`), and the board drops a batch on a 4xx.

## Dashboard-only fixes (no firmware)

1. **Classify past `away` periods.** Use the rule in #1 on the signals already stored.
2. **Restrict active alerts to the newest `run`.** The overview takes the latest row per bit over all runs (`dashboard/src/server/data.ts:137`). The first mask after a boot only reports set bits (`coffee-core/src/push/signal.rs:145-174`), so an alert that cleared while the board was down stays "on" forever. While the machine is away, label alerts "at last contact". This answers gap 4: no "mask unknown" signal is needed, because the board diffs against its last mask about 10 s after reconnecting.
3. **Alert kinds.** `AlertKind {Block, Info, State}` is a static table (`jura-protocol/src/status.rs:21-98`). Copy it next to `backend/src/names.ts`; sending it per signal would spend body space on a constant.
4. **Merge alert flaps.** The descale and clean alerts often go off and come back within 2-45 s around a reconnect or power-on (for example 2026-12-16, 08:04:11 to 08:04:20). Treat short gaps as continuous, or alert counts and durations are wrong.
5. **"Grounds due in N".** `empty_grounds` mostly rises every 22-25 brews (about 25-32 cups), with outliers at 38 and 40. A countdown can be computed today.
6. **Ignore `total = 1`.** Five brews on machine 100 carry it (cause in #2). They break any gap detection based on `total`.

## 1. Machine off versus radio dropout (S)

**Data.** A distinct state for "the machine switched itself, or was switched, off".

**Evidence.** Of 48 `away` transitions, 42 have `please_wait` (bit 17) rising 5-8 s earlier and still set at disconnect. The other six: two around board boots, two that returned within about 90 s, one likely power-off that was missed (2026-12-21 15:51, 60 min after the last brew), and one real dropout (2026-12-22 14:54, back within 4 min). The bits that sound relevant (`goodbye`, `energy_save`, `switchoff_delay_active`) have never appeared.

**Firmware.** At session teardown (`firmware/src/ble/app.rs:373-379`), look at the last trusted mask (`firmware/src/ble/session/poll.rs:183-184`). If bit 17 is set and bit 13 (`coffee_ready`) is clear, publish `machine_off` instead of `Away`, and hold it until the next connection. The mapping is `PushedStatus` (`coffee-core/src/push/signal.rs:178`) and `pushed()` (`coffee-core/src/status.rs:81-93`).

**Wire / schema.** None on the backend: any `[a-z][a-z0-9_]{0,31}` status is accepted. The dashboard must add the name to `MACHINE_STATUSES` (`dashboard/src/lib/products.ts:82`) *before* the firmware ships, otherwise it filters the row out and shows the previous status as current.

**Cost.** One remembered mask. No ring or body change.

**Dashboard gain.** "Off since 18:42" instead of "Out of reach", machine-on hours per day, and a true dropout count.

**Limits.** `please_wait` also shows for 2-18 s in normal use (26 spells seen), so a dropout in that window is misread. If the board boots while the machine is off, it can only say `away`. No capture contains an auto-off; the signature comes from production signals. The rule does not separate auto-off from someone pressing the button.

## 2. Stop losing brews across reboots (S/M)

**Data.** Brews made while the board is down or restarting. About 45 of 4,419 on machine 100 are missing.

**Cause.** The first counter reading after a boot only sets the baseline and credits nothing (`if !self.seeded` in `History::on_publish`, `coffee-core/src/history.rs:2204`). I confirmed this with a host test on a scratch copy: a flash baseline, 16 brews while down, then two publishes gives 0 events.

**Where the missing brews are.**

| Hole | Missing | Reboot across it? |
|---|---|---|
| 2026-11-13, 09:23 to 14:18 (total 32645 to 32662) | 16 | Yes, boot 5 to 1 |
| 2026-09-10 16:59 to 09-11 10:47 (30528 to 30546) | 17 | Not proven: boot id is 1 on both sides, but ids repeat. The next brew is exact, not approximate, which fits a re-seed |
| 2026-08-14, 11-03 and 12-07 | about 9 | Yes, each around a boot change |
| 2026-10-13, during the care capture (31729 to 31733) | 3 | Unexplained |

**Firmware.** `baseline_record` already stores absolute per-product counters (`history.rs:3543`), but `restore_machine_state` (`history.rs:2929`) only brings back the serial and care counters. Restore the product counters the same way: newest dated baseline, plus the event deltas recorded after it. The first publish then goes through the normal reconciliation and writes `APPROX` events.

- Keep the existing guards: same serial, no discontinuity, and the 120-brew ceiling (`history.rs:321`).
- Do not clear `unreconciled` on that first publish, or a brew seen live before it is counted twice.
- Fall back to today's seeding when no usable baseline exists.

**Side benefit.** It removes the `total = 1` rows. `on_brew` (`history.rs:2005`) computes `total` from `live_total.unwrap_or(0)`, which is empty until the first reading.

**Wire / schema / cost.** None. The main RAM cost is one per-product counter set during replay; measure stack and heap, since the stack margin is 3.5 KiB. Main risk is double counting if an event after the baseline is missed in replay, so it needs tests for duplicate, undated and swapped-machine records.

**Dashboard gain.** Correct totals. Recovered brews show as approximate, and their time is the catch-up time, not the brew time. It does not recover the 45 already lost.

**Backfill of the old holes.** The totals are known, the products are not (unless a baseline on flash still brackets a hole; not checked). Show "17 brews not recorded" from the `total` jump rather than inventing rows.

## 3. Board heartbeat (S/M)

**Data.** When the backend last heard from the board, so "no brews" and "board offline" differ.

**Firmware.** The pusher already wakes every 600 s when idle (`RESCAN_INTERVAL`, `firmware/src/push.rs:102`, wait at 296) and already has a `Cursor` request (`push.rs:396, 464`). Send that request when nothing else went out. Its answer (`push.rs:510`) must not move the delivery position. An empty `POST` is not an option: the backend refuses it (`validate.ts:189`).

**Schema.** Backend records the time of every authenticated device request in a small table. To show past gaps rather than only "last seen", insert a row when contact resumes after more than about 15 min.

**Cost.** At most one TLS connection per 10 min while idle, usually resumed. It borrows the shared `/metrics` buffer, so scrapes can wait briefly. No new buffers.

**Dashboard gain.** "Board last seen 4 min ago", and hatched periods where data is unknown.

**Urgency is moderate.** Since 2026-12-07 the longest signal delay was 90 s and no signal sequence number is missing, so there is no sign of a long outage so far.

## 4. Descale and clean wear percentage (M)

**Data.** The machine's own percentage of the cleaning, filter and descaling intervals.

**Protocol.** Statistics mode 8, already named `QUERY_MAINTENANCE_PERCENT` (`jura-protocol/src/stats.rs:25`) but never sent. Byte 0 is cleaning, byte 1 filter (`0xff`: none fitted), byte 2 descaling. Captures show `0a ff 0a` (2026-08-14), then `64 ff 64` before care, `64 ff 00` after descaling and `00 ff 00` after cleaning (2026-10-13). So it counts up, and 100 means due.

**Firmware.** Add a parser and a third query beside the two in `firmware/src/ble/session/refresh.rs:44-48`, on the maintenance schedule (`schedule.rs:40`).

**Hazard to fix first.** A mode-8 answer looks like a maintenance-counter answer to `classify` (`stats.rs:128-149`). `refresh.rs` only logs the mode echo in completion byte 1 (line 154-164). A stale mode-8 answer could therefore be stored as cleaning counts. Require the echo to match the query, and treat `0x0F` as busy, before adding the query.

**Wire / schema.** A `readings` array in the batch and a table such as `readings(machine, at, kind, value)`, sent on change only. `signals` would need a table rebuild because of its `kind` check. The new item must fit the compile-time body assertion (`coffee-core/src/push/arena.rs:64`), possibly by lowering `BATCH_EVENTS`.

**Cost.** About 10 s more statistics handshake per maintenance round, during which other statistics wait.

**Dashboard gain.** "Descaling 80% used" and, from the observed slope, an estimated due date. The machine does not expose a brew threshold: production has only one full cycle, with the clean alert at about 180 brews and descale at about 229.

**Unknown.** Step size and linearity. Experiment: read mode 8 once a day over one care cycle (one to two weeks at current use) and plot it against `total`. Logging it on the board first would settle this before any schema work.

## 5. Strength of doubles (M, experiment first)

**Data.** 28% of brews have no strength. Single brews report half-beans directly; pairs send a marker byte instead.

**What is known.** `0x80` is the bottom knob notch and `0xfe` the top. Everything between is unmapped and becomes `None` (`jura-protocol/src/progress.rs:71-152, 360-397`). All 162 live pair brews have no strength, so none of them was at the top notch or carried a plain value.

**Experiment (10-20 min at the machine, uses coffee).** Run `scripts/bluefrog_probe.py` with the existing `strength-sweep` stage on a 2-coffee brew, stopping at each notch. The dongle accepts one client, so the board must be off. If each notch gives a distinct byte, a five-line table in `progress.rs` fixes this with **no wire or schema change**. That is an S and is the best outcome.

**If the sweep is not done.** Forward the raw byte:
- optional record section (for example tag `0x09`, version 4), 3-4 bytes per live event;
- optional `strength_raw` event field and nullable column, backend first;
- larger `EVENT_MAX_LEN` and `WORST_BODY` (`coffee-core/src/push/delivery.rs:57`), checked at compile time.

Never put the raw byte in `strength`: `0x80` would read as 64 beans.

**Two code assumptions the data contradicts.**
- Singles report nine distinct values (1-8 and 10), so the knob probably has more than the five levels assumed.
- One "2 coffee special" (`0x3F`) reported 8, although it is documented as using the pair encoding.

**Dashboard gain.** Strength for all products, and bean-use estimates that include doubles. Old brews stay unknown.

## 6. Daily counter snapshot (M)

**Data.** The machine's own lifetime total and per-product counters, once a day. The firmware reads them every 5 min and stores them in baselines, but never pushes them.

**Wire / schema.** About 20 counters per snapshot, sent as its own request so it does not enlarge the worst event batch. It can share the `readings` table of #4.

**Dashboard gain.** `missed = counter change - recorded brews`, per product and per day, plus lifetime totals including the 29,694 brews before recording began. This is an audit; #2 is the fix, and `total` jumps already reveal most holes. Do it after #2, or together with #4.

## 7. Aborted brews (S/M)

**Data.** Brews cancelled part-way. The firmware detects them and counts them in RAM (`ABORTED`, `firmware/src/brew.rs:108, 251`), exposed only on `/metrics`.

**Wire / schema.** A new signal kind with product and dispensed volume. This needs a `signals` table rebuild in D1 (check constraint) and validation changes. Being a signal, it is lost if the board reboots before sending. Do not store it as an event: replay and totals would count it as a brew.

**Dashboard gain.** Cancel rate per product. I did not measure how often it happens; read `jura_brew_aborted_total` from Prometheus first and skip this if it is near zero.

**Related.** Knob turns during a brew (volume target at start versus end) are also seen and dropped. Low value.

## 8. Brews joined part-way (S, low value)

**Already available.** For live brews the start is `at - duration` (`coffee-core/src/event.rs:68-70`), so no start field is needed.

**Size of the problem.** Of 587 brews with a duration, 5 are under 15 s, and only one is clearly truncated (2 s, on 2026-12-18, just after a reconnect). Separately, 29 of 590 brews in the current boot have no duration; 18 of those fall within 10 min of a reconnect.

**Firmware.** If the first active sample already has progress or dispensed volume (`begin_measuring`, `coffee-core/src/brew.rs`), set flag bit 5 (`PARTIAL`). The backend stores flags as sent. The dashboard can get nearly the same result now by leaving durations under about 10 s out of averages.

## 9. Who brewed (L, not recommended now)

**Recorded today: nothing.** The NFC reader keeps card identifiers in RAM for the screen (`firmware/src/nfc.rs`, `coffee-core/src/reader.rs`). I found no path from there to flash or the pusher, and no UniFi lookup in the firmware.

**If wanted later.** Opt-in only. Never send a card id, a hash of one or a name: a hash of a short id is easy to reverse. Restrict the public page to aggregates such as "share of brews with a badge" or "distinct opted-in people this month", hidden below a minimum group size. Brew times are public to the second, so even a pseudonym per brew would identify regulars in a small space. Linking a tap to a brew is also a guess about timing.

## Not available from this machine

- **Temperature, water hardness, recipes and settings:** not readable on any mapped characteristic (`docs/archive/RESEARCH.md:597-602`).
- **Grounds counter:** only the `empty_grounds` alert exists; see the countdown above.
- **Filter:** none is fitted, so there is nothing to show.
- **Bean versus powder:** only alert bits that have never appeared in production.
- **Statistics modes `0x10` and `0x40`:** no new information. Mode `0x40`, previously "units unidentified", is lifetime *cups* with doubles counted twice. It equals the per-product sum exactly in all three captures that have it (37,982, 39,528 and 40,597). The research doc can be updated.

## Suggested order

1. Dashboard-only fixes, with `machine_off` already in the status list.
2. One firmware release with #1, #2 and the mode-echo check from #4.
3. The strength sweep and a mode-8 logging trial, both before any schema work.
4. One backend migration covering #3, #4 and, if still wanted, #6 and #7.
