# Firmware ideas, round three

What the firmware could do beyond [`firmware-data-proposals.md`](firmware-data-proposals.md) (cited below as P1 to P10). Items 1 to 5 are implemented, except the faster reconnect of idea 4; the rest are proposals.

Sources:

- the code at `35a47aa7`;
- the six BLE captures in `docs/captures/`;
- the production export of 2026-12-24 14:11;
- one read of the live `/metrics` the same evening, 17 days after boot.

Nothing here was flashed or tried on the machine.

## Ranked summary

| # | Idea | Evidence | Wire / schema | Flash format | Cost on the board | Effort |
|---|---|---|---|---|---|---|
| 1 | Turned-down knob counted as a second pour | At least 48 rows with impossible volumes, up to 610 ml | None | None | None | **Done** |
| 2 | One incident per descale or clean request | 26 falls of the two bits for 2 real services | None | None | 8 B | **Done** |
| 3 | Seal the boot counter and clock anchor | The board reports boot 100925467, which is 27 plus stray bits | None | None | None | **Done** |
| 4 | Keep the brew a link drop interrupts | 11 brews in 17 days lost their volume and time | None | None | About 24 B | **Done**, but for the faster reconnect |
| 5 | Trust a running brew during the first 10 s | 15 brews began within 14-23 s of a reconnect | Flag bit 5 | None | None | **Done** |
| 6 | Brews stopped early | About 8 of 558 stored at the full recipe | None | None | None | S, after a test at the machine |
| 7 | Do not lose a batch to one bad row | A 400 drops up to 30 brews; never happened so far | None | None | About 24 B | **Done** |
| 8 | Grounds countdown on the panel | 22 of 25 intervals were 22-24 brews | None | None | About 8 B | S/M |
| 9 | "Usual by now" and care due on the panel | Both are already on the board | None | None | None | S |
| 10 | Explain the statistics timeouts | 276 of 2,560 refreshes (11%) | None | None | None | S, log only |
| 11 | Say why the board restarted | No crash in the current 17-day run | A field on P5 or P6 | None | About 24 B RTC RAM | M |
| 12 | Log signal strength when a link drops | 124 disconnects, cause unknown | None | None | None | S, log only |

## What loses data today

| Path | Result | Verdict |
|---|---|---|
| Push errors, 4xx, Wi-Fi outage | 0 errors in 2,201 requests, 0 items dropped, worst signal delay 76 s | Healthy. Do not add machinery |
| Signal queue, 12 slots | Never overflowed | See below |
| Clock not set at boot | 1 row of 4,497 has no time | Leave it |
| BLE link drops | 124 disconnects against 45 pushed `away`, so about 79 short drops in 137 h of contact | Ideas 4, 5 and 12 |
| Reboot of the board | Covered by P2 | |
| Wrong volume, not missing | Ideas 1 and 6 | The largest data-quality problem found |

**Signal queue.** Replaying the run's signals against a dead network, starting at each signal in turn, gives the outage that 12 slots survive:

| Slots | With `coffee_ready` | Without it (P3) |
|---|---|---|
| 12 | median 50 min, 5% under 5 min | median 3.6 h, 5% under 21 min |
| 24 | median 1.9 h | median 18 h |

P3 is worth more than doubling the queue. No flash ring is justified.

---

## 1. Turned-down knob counted as a second pour (done)

**Problem.** When somebody turns the volume knob down, the machine reports one 5 ml step less for a sample: 20, then 15, then 20 again. The tracker read any decrease as the end of a shot and added the whole recipe to the total.

Both captured cases show it:

| Capture | Poured | Recorded before the fix |
|---|---|---|
| 2026-08-09 hot water, 240 turned down to 120 ml | 120 ml | 325 ml |
| 2026-08-14 two coffees, 100 turned down to 60 ml a cup | 120 ml | 160 ml |

For a double, the false step also switched off the two-cup multiplier.

**In production.** 48 rows are above what I take as the product's limit: 27 single coffees above 240 ml (up to 500), 5 hot waters above 250 ml (up to 610), and 16 others. They hold 15.6 l of the 545 l recorded. Brews that landed on a believable number are not counted here. Two of the 48 have a duration: 315 ml in 45 s and 275 ml in 43 s, which match about 160 and 150 ml.

**Fix.** A step ends only when the reading falls below half of the previous one, after more than half of the target had poured.

**What remains**

- The stored rows stay wrong. The dashboard's "largest brew" record is one of them. It should ignore single coffees above 240 ml and hot water above 250 ml from before the release.
- The board's own volume totals for past days contain the same error.

`coffee-core/tests/replay.rs` now replays all six captures through the brew and care trackers and compares the result with what was made.

## 2. One incident per descale or clean request (done)

**Problem.** The machine clears `decalc_alert` and `cleaning_alert` while it starts, stops or runs a programme. In the current run the bits fell 12 and 14 times. Each service was really done once, on 23 December. The dashboard hides the pieces with `FLAP_S` (45 s).

**Pattern.** In all 24 false falls `coffee_ready` was clear at the time. In 21 of them the bit came back in the same mask as `coffee_ready`.

**Fix.** `ServiceHold` keeps a service bit set until a mask with `coffee_ready` has it clear. Replaying the 17 days gives exactly one rise and one fall for each service. The real clean's fall is reported 22 s later than the machine cleared it.

The run is stored as `coffee-core/tests/fixtures/signals-2026-12.txt`, for testing any later filter such as P1's.

**Order matters for P3.** The hold needs `coffee_ready`, so mask bit 13 out after it, not before.

**What the dashboard can delete.** The 45 s rule for these two bits, for data after the release. Check the other bits before removing it for them.

## 3. Seal the boot counter and clock anchor (done)

**Problem.** `/metrics` shows boot 100925467, or `0x0604001B`. The low 16 bits are 27, the boot id in the pushed rows, so three high bits are strays. The validity word beside the counter was a constant and did not notice. How the bits got there is not established.

The counter is harmless, since records keep only 16 bits. The clock anchor sits in the same memory with the same check. A stray bit there could date brews years ahead until the first SNTP answer. After the next reboot those records would raise the floor below which later answers are refused.

**Fix.** The validity word is computed from the values (`coffee-core/src/retained.rs`). On the first boot of this build the counter restarts at 1 and the clock waits for SNTP once, as after a power loss.

## 4. Keep the brew a link drop interrupts (done, but for step 4)

**Evidence.** After a drop the board waits 10 s, scans, connects, and distrusts the first 10 s: about 35 s blind. A brew lasts 42 s on average. At 0.58 short drops an hour, chance alone predicts about 7 interrupted brews in 17 days; 11 were seen. Brewing does not need to cause the drops to explain them.

**Today.** `brew::reset()` forgets the product, start, target and strength. The counters later reveal the brew, stored without volume and dated to the minute of the counter read.

**Proposal**

1. On a lost link, keep a small `Interrupted { product, since, target_ml, strength }` for 10 minutes from its start: the next background counter read can come 5 minutes after the reconnect. If the next session finds the brew still running, it is resumed instead.
2. When reconciliation finds one unexplained brew of that product, attach the kept values to the `APPROX` record.
3. Date it from the start plus the usual duration for that volume, not from the counter read.
4. Reconnect faster after a session that worked: 2 s instead of 10 s for the first attempt, straight to the known address without a scan. Keep the 10 s and the backoff for failures. The comment on `RETRY_INTERVAL` says immediate retries often fail, so log the success rate first.

**Rule for the dashboard.** `APPROX` with a volume means "seen to start, not to finish".

**Cost.** State of about 24 B. The record already has optional volume and timing sections. It touches `history.rs`, so do it after P2.

**Accept when** a host test drops the link mid-pour and the counters rise by one: one row, right product, volume and start. If the product differs, today's row.

## 5. Trust a running brew during the first 10 s (done)

**Evidence.** P4 asks whether PROGRESS is stale after a connect, as STATUS is. The captures answer it. In 11 connects the first PROGRESS read was the empty idle payload ten times and the true state once. It became correct within 3-6 s. It never showed an old brew.

So an idle payload in the first seconds means nothing, but a running brew is real.

In production, 15 brews have a start 14-23 s after a pushed `connected`, which is when the first trusted sample arrives. Some of them were joined midway: a 160 ml coffee "took" 19 s and another 22 s, against a usual 45 s.

**Proposal**

- During the trust window, feed the brew tracker only payloads for which `BrewProgress::active()` holds.
- If the first active payload already has a percentage above 0, set flag bit 5 (`PARTIAL`): the volume is right, the duration is not. This replaces `MIN_COFFEE_S`. The backend stores flags as they come, so the wire does not change.

**A better end to the window.** Status bit 150 is clear at each connect and rises 3-8 s later. In 10 of 11 connects the alerts were correct by then. The exception is 2026-10-13 11:02, where the service bits arrived 11 s after it, once a brew had finished. Idea 2 covers that case. Log bit 150 for a week before replacing the 10 s.

## 6. Brews stopped early

**Evidence.** Duration follows volume closely: a coffee takes 9.6 s plus 0.22 s per ml, usually within about 1 s. About 8 of the 558 timed brews are far too short although the board saw them start:

| Brew | Recorded | Duration | Usual duration |
|---|---|---|---|
| Two coffees, 12-10 13:44 | 200 ml | 25 s | 54 s |
| Coffee, 12-08 | 100 ml | 14 s | 32 s |
| Two espressos, 12-18 09:32 | 90 ml | 25 s | 50 s |

The likely cause is somebody pressing stop. The machine ends such a brew with the normal "finished" payload, and `step_poured` then believes the recipe over the measured volume.

**This changes P9.** `jura_brew_aborted_total` is 1 after 17 days. Stopped brews probably arrive as completed ones, so a table of aborts would stay empty.

**Test at the machine, 2 minutes.** Start a 200 ml coffee and stop it at about 80 ml, with the probe script running. Note the last percentage, the last dispensed value and whether the counter moves.

**Then.** Believe the recipe only when the last reading was within about 20 ml of it; otherwise record the reading. The margin depends on the test.

## 7. Do not lose a batch to one bad row (done)

**Risk.** Any 400 drops the whole batch: up to 30 brews and 4 signals. The backend answers 400 to one unknown key or one value out of range. It has not happened, but P5, P7 and P8 each change what is sent. A firmware that arrives before its backend would then discard history batch by batch. The rows stay in the flash ring, but the board moves its position past them.

**Proposal**

- After a 400 or 413 on a batch of more than one item, resend with half the limit, down to one item. Drop only a single refused item, then restore the limit.
- After three single items refused in a row, treat the board as misconfigured: keep the position and wait 30 minutes, as for a 401.

It fits in `Delivery::settle` and `prepare_into`, and is fully testable on the host.

**Built.** The backend's `at` narrows the search when it names the row. After three
drops in a row the board tries every 30 minutes and gives up one more row every 8
hours, so a long run of bad rows cannot block the ring for good. A backend that
does not know `raw`, `raw2` or `target` gets the batch without them.

**Accept when** a bad row among 30 costs one row, and a backend that refuses everything costs at most three.

## 8. Grounds countdown on the panel

**Evidence.** Counting brews since the drawer was last out for 5 s or more, `empty_grounds` rose after 22, 23 or 24 brews in 22 of 25 cases. The other three (44, 44, 46) are about two rounds: the drawer was probably emptied without the board seeing it.

**Proposal.** Count on the board and show "grounds: about 5 left" from 18 on, on the status screen. In the last few brews this lets somebody empty the drawer before the machine blocks. In this run the median block lasted a minute, and four lasted an hour because nobody came before the machine switched itself off.

- Restart the count when `insert_tray` clears after 5 s or more, or when `empty_grounds` clears.
- Lost at reboot: show nothing until the next restart rather than guess.
- Say "soon" past 24.

**Cost.** One counter and one timestamp. Pure logic in `coffee-core`, one line in `coffee-screens/src/status.rs`.

## 9. "Usual by now" and care due on the panel

The dashboard work showed that people compare today with a usual day at the same hour. The panel shows today's count and a typical whole day, so mornings always look quiet.

- **Usual by now.** Sum `typical(weekday, hour)` up to the current hour: "42 today, usually 35 by now". The data is in RAM already. Hide it until the weekday has two samples, as the week row does.
- **Care due.** `cups_since_care` is known on the board. The last full cycle raised the clean request near 180 brews and the descale request near 229. Show nothing before P7's percentage is confirmed; use that instead of a guessed limit.
- **Litres.** Already in the footer. Idea 1 makes the number right.

## 10. Explain the statistics timeouts

**Evidence.** 276 of 2,560 refreshes since boot ended without an answer. Each holds the statistics handshake for up to 17 s and delays the counters. It also turns the LED to "degraded" until a retry works.

The captures name one cause: `0x0F` with the right mode means "busy". P7 handles that byte. Nobody knows how many of the 276 it explains.

**Proposal.** On a timeout, log the last two read-back bytes, the current phase and the seconds since connect. If most are `0x0F`, wait 30 s without counting a failure or changing the LED.

## 11. Say why the board restarted

**Evidence.** The current run has no crash. The boot baseline already stores the reset reason, and P5 would deliver it. What is missing is the place of a panic: it goes to the serial port, where nobody listens.

**Proposal.** Replace the panic handler of `esp-backtrace` with one that first writes the line number, a hash of the file name and the uptime to RTC memory, sealed as in idea 3. Report it once after boot, in the log and with P5 or P6. `esp-backtrace`'s own `custom-pre-backtrace` hook does not receive the location, so it is not enough.

Also worth sending with the heartbeat: uptime and the lowest free heap. The TLS client has seen 10.4 KB free at worst, on a 160 KB heap. That is the tightest budget on the board, and P5 and P6 both add requests.

**Priority.** Low until a crash happens, but it must be in place before one does.

## 12. Log signal strength when a link drops

`trouble-host` can read the RSSI of a connection (`Connection::rssi`). Read it once a minute and log the last value, the session length and the error at each disconnect. A weak signal means moving the board; a strong one means looking at Wi-Fi sharing or the dongle. Log first, since `/metrics` has about 326 B left.

---

## Protocol findings

The full map is [protocol-map.md](protocol-map.md).

**Statistics mode `0x40` is decoded.** Its two values are cups, with a double counted twice. The first covers the machine's life, the second the resettable bank:

| Capture | Mode `0x40` | Brews + doubles, mode `0x01` | Brews + doubles, mode `0x10` |
|---|---|---|---|
| 2026-08-14 | 37,982 and 37,472 | 37,982 | 37,472 |
| 2026-09-21 | 39,528 and 39,018 | 39,528 | 39,018 |
| 2026-10-13 | 40,597 and 40,087 | 40,597 | 40,087 |

The board can compute this from what it reads already, so there is no reason to query it. It confirms which four products are doubles: `0x11`, `0x12`, `0x13`, `0x3f`.

**Other fields**

| Field | Reading | Value to the dashboard |
|---|---|---|
| Status bit 150 | Clear at connect, set 3-8 s later: the dongle has the machine's state | Indirect, see idea 5 |
| Status bit 149 | Always set | None |
| Other status bits above 47 | Never seen | None |
| PROGRESS byte 14, high digit | Number of grinds in the recipe, low digit the current one; 0 for hot water | None beyond the product code |
| PROGRESS byte 11 | `0x11` or `0x22`, one value per product so far. Probably the temperature setting | None yet |
| PROGRESS second layout (`ff 50 01 04`) | The programming menu (`P_Mode`). Seen twice, refused by the parser | None |
| Mode 8, byte 4 | `0d` and `0f` for a minute each, one mid-soak and one idle | Unknown; collect with P7's trial |
| Advertisement | Key, article, serial, dates. Nothing live | None |

## Considered and dropped

- **Dating inferred brews from `coffee_ready`.** Idea 4 has the start, product and target, and is better in every case where the bit helps.
- **Live rinse events.** The counter moved from 3,931 to 4,245 between 13 October and 24 December, 4.4 a day. P5 delivers it. What is missing is the water per rinse, which needs a measuring cup.
- **Phase timings as a health signal.** Total duration already predicts to about 1 s per coffee, and the dashboard has duration and volume. Four-day averages in December stay within 1 s of the trend. Only three coffees follow the descale of 23 December, too few to say whether it changed anything. Try it on the dashboard first.
- **Time to clear an alert, length of a drawer pull.** The dashboard derives both to the second.
- **A larger or persistent signal queue.** See the table above.
- **Wi-Fi reconnect counter.** No push failed in 17 days.

## Suggested order

1. Ship ideas 1 to 3 with release A. They need no backend change.
2. Add ideas 5, 10 and 12 to the same release if the logs of P4 and P7 are being collected anyway.
3. Ship idea 7 before release B, which changes the wire.
4. Do idea 4 after P2, since both change reconciliation.
5. Add the two-minute stop test (idea 6) to the hour at the machine.
