# E-paper stats display (docs/archive/STATS.md step 8, display half)

Design for the Waveshare 3.7″ e-paper task: what the screen shows, where
the data comes from, and when the glass refreshes. Builds on the imported
`epd3in7` driver and `epd-ui` widget kit (see `drivers/`, `epd-ui/`), the
pin map in WIRING.md, and the read API docs/archive/STATS.md already reserved seams
for (`history::SUMMARY`/`DETAIL`, the `PUBLISHED` watch's display slot,
`clock`'s receiver slot).

## Mode: B/W, landscape, Fast-refresh-first

`BwFrame` with `Rotation::Rotate90` → 480×280 landscape. Not 4-gray:
`Gray4` is full-flash-only in the driver, and this display's cadence is
"a few quiet updates per hour" — `RefreshMode::Fast` (DU, ~0.5 s, no
flash) full-frame updates are the workhorse, with `RefreshMode::Full`
flashes only for hygiene. Partial windows (the driver supports them) are
deliberately **not** used in v1: a full-frame Fast update is visually
equivalent for our update rate, and skipping the window/chrome
bookkeeping keeps the first version honest and small. Revisit only if
Fast updates prove distracting.

The frame is drawn fresh every render (no diffing inside the frame); a
`Stamp` — a small projection of exactly the values that appear on glass —
gates rendering, so a publish that changes nothing visible costs nothing.

## Layout (480×280)

```
┌──────────────────────────────────────────────────────────────┐
│ ██ machine · 5 m ago     FRI 8 AUG      updated 14:32  ▂▄▆ ██ │ inverted StatusBar
├───────────────┬──────────────────────────────────────────────┤
│ TODAY         │  TYPICAL WEEK                 avg of 56 days │
│               │  ▄ █ ▅ ▆ ▂ ▁ ▁   (7 marks, today underlined) │
│   12          │  M T W T F S S                               │
│ 9 h observed  │──────────────────────────────────────────────│
│               │  TODAY BY HOUR                busiest 9 h · 6│
│ last brew 12 m│  ▁▁▂▄█▆▂▁… (24 slim marks, gap hours hollow) │
│ 43 this week  │  0     6     12     18                       │
│ 128 since desc│                                              │
├───────────────┴──────────────────────────────────────────────┤
│ 14:32 Espresso ×2 · ~13:10 Cappuccino · 12:01 Coffee         │ ticker
│ [FILL WATER]                                 lifetime 8 423  │ alerts
└──────────────────────────────────────────────────────────────┘
```

- **StatusBar** (inverted — the one widget that gets *better* in B/W):
  left = machine link state; center = local date; right =
  `status::updated` ("updated HH:MM") + Wi-Fi `SignalBars` (+ a `SIM`
  tag under `cfg(feature = "sim")`, so a synthetic screen can never be
  mistaken for real data).
- **Left column** (~148 px): `StatCard` with the big TODAY count, then
  three caption lines: how long ago the last coffee was, this week,
  cups-since-descale. Honesty rules bind here: `gap_hours_today > 0` ⇒
  the count renders with `~` and an "N h observed" caption;
  `today == None` (no clock / no data) renders as "-", never 0.
- **Right column**: the week by weekday (7 marks, today's column
  underlined, M T W T F S S captions, and a caption saying what the row
  averages over), then a 24-slim-mark "today by hour" row from the
  heatmap's today row with the busiest hour called out beside it. Both
  rows draw the same four marks and gap hours draw hollow (gap ≠ zero,
  the docs/archive/STATS.md rule made visible).
- **Bottom band**: ticker line, newest first, from `Detail::ticker()` —
  `product_name_ef562`, "×N" for catch-up deltas, "~" prefix when
  `approx`; care events by `MAINTENANCE_KINDS` name. Below/beside it the
  **alerts strip**: solid `Badge`s for active alert bits — only while
  `connected` (a stale alert about a machine we can't see is a lie), and
  only after the bit has held across two consecutive polls (the dongle's
  snapshot is documented-noisy for the first seconds) — with the
  machine's lifetime counter right-aligned on the same row.

### First-class degraded states

- **No machine in range** (the normal state at home): everything renders
  from history; status bar says "seen \<age\> ago" (or "no machine yet"),
  alerts strip hidden. Never blank.
- **No history yet** (fresh flash, or a board that has not completed a
  local day): the week row is replaced by the machine's own lifetime
  counter and a line saying what the board is doing about it. See "Hour
  zero" below.
- **Clock not synced**: date slot shows "clock syncing"; ticker entries
  without `at_unix` render relative ("today"), today/week show what the
  aggregates honestly know.

### Hour zero, day one, week two

The panel is installed in a kitchen with an empty flash, so its first
hours are a first-class state and not an edge case. Three things carry
it, and none of them changes the layout:

- **The machine's lifetime counter is real immediately.** It is on the
  first accepted BLE refresh, minutes after the board is plugged in,
  where every breakdown beside it needs a midnight to close. Until any
  local day has been recorded it takes the week row's place as a
  `HeroPanel`; after that it lives small in the footer, since it is
  always true and never urgent.
- **The week row degrades by column, not by section.** Each weekday is
  the average of the days actually recorded for it
  (`Detail::weekday_profile`), so a weekday no day has been recorded for
  is a hollow "unknown" mark rather than a zero-height bar, and the row
  says "N days so far" instead of "avg of N days" until every weekday
  has at least two days behind it. Only then does it call itself
  *typical*.
- **Today is real from hour one.** The TODAY count, the hour row and the
  ticker all work from the first refresh, and they are exactly what the
  hour-zero screen keeps rather than replaces.

## Screens

Two, cycled by the devkit's BOOT button (GPIO9, active-low, `Pull::Up` —
WIRING.md), with a third (NFC) reserved:

- **Dashboard** — the layout above. What the panel shows by default and
  what it goes back to on its own.
- **Status** — the board rather than the coffee: hostname, SSID, IPv4
  address and RSSI (with the same `SignalBars` the band carries); BLE
  state as a `Badge`, machine identity and last-read age; firmware
  version + `git describe` build id, OTA state + booted slot, clock
  sync, boot count, heap, storage health; and a DATA block with the
  aggregates' own honesty counters (`implausible_deltas`,
  `implausible_buckets`, `dropped_events`, `epoch_breaks`) plus records
  written/failed. **Zeros are drawn.** A screen that only showed those
  counters once they were non-zero could not be trusted when they were
  zero, and "all four are zero" is the fact worth checking.

Mechanics, all of them in `firmware/src/display.rs`:

- A press is queued by `firmware::button` (a depth-4 channel, so a press
  landing during a two-second refresh is not lost) and folded by the
  display task: N queued presses are N screen advances and **one**
  redraw.
- The `Stamp` carries the screen, so a switch always reaches the glass
  even when the content hash matches.
- Entering a screen forces `RefreshMode::Full`. Not optional: DU drives
  only the pixels where the panel's two RAM banks differ, so a Fast
  refresh between two unrelated compositions leaves the outgoing screen
  ghosting under the incoming one wherever they agree.
- **Auto-return**: two minutes without a press goes back to the
  dashboard, through the same earliest-wins `arm()` deadline every other
  redraw path uses. The dashboard is what the kitchen is meant to see;
  a status check should not need undoing.
- The status view's content hash quantises everything volatile — heap to
  KiB, RSSI to its `SignalBars` bucket, ages to minutes — so an idle
  board does not spend a refresh on noise.

## Data flow

One view-model struct, built in one pass — a cheap `history::summary()`
clone plus one short `with_detail` closure that **copies out** the
handful of arrays the screen needs (the seven-weekday profile, 24 heatmap cells +
gap bits, ≤8 ticker entries, care numbers). The `DETAIL` lock is never
held anywhere near an SPI transfer; render works from the copy.
`metrics::snapshot()` supplies link state + alerts; `clock::now_unix()`
+ coffee-core's civil-time math supply local date/weekday/HH:MM.

## Refresh policy (docs/archive/STATS.md's plan, concretised)

The task selects on `PUBLISHED.changed()`, the clock receiver, and a
deadline timer:

- **Publish debounce**: a publish arms a redraw ~120 s out; further
  publishes inside the window don't re-arm it. A morning rush is one
  update.
- **Alerts path**: snapshot polled every 30 s; an alert-bit change that
  holds across two polls arms a ~5 s redraw — a person at the machine
  sees "fill water" fast, without the noisy-bit flicker.
- **Redraw floor**: 20 min — keeps "updated HH:MM" and ages honest.
  (The status bar shows *updated* time, not a live clock, precisely so
  nothing on glass demands per-minute refreshes.)
- **Stamp gate**: if the projection of on-glass values is unchanged,
  skip the refresh entirely.
- **Waveform hygiene**: `Fast` normally; `Full` on first draw and every
  5th refresh or 60 min since the last flash, whichever comes first.
- **Panel sleep**: `sleep()` after each render, `wake()` before the
  next (deep sleep wipes registers; `wake` re-inits, and every render
  uploads the full frame so DU has correct RAM state). If wake-then-DU
  shows artifacts on hardware, fall back to staying awake — at this
  cadence either is fine for panel life.

## Wiring & plumbing

Exactly WIRING.md: shared SPI2 (SCK 6, MOSI 7, MISO 2) as a mutexed
`SpiDmaBus` in a `StaticCell`, e-paper as `SpiDeviceWithConfig` (mode 0,
MSB-first, 10 MHz, CS 18) — the bus shape the PN532 will join later
without rework. DC 19, RST 20, BUSY 21. `display::run` is an ordinary
spawned task taking the constructed device + pins; main.rs only wires.

The display (like the history it draws) is always-on — the former
`display`/`history` feature flags were collapsed in 2026-08-09's
subtraction round after never once being varied. The 16.8 KiB `BwFrame`
is heap-allocated once at task start and kept (steady-state, no
per-render churn), against the 128 KiB heap.

Stack discipline carried over from epd-ui: one `#[inline(never)]` draw
fn per screen section; main.rs's `deny(large_stack_frames)` stays.

## Open questions parked for later

- Partial-window updates (ticker/count only) if Fast full-frame ever
  feels busy.
- A year heatmap screen (it needs the HTML dashboard's density anyway).
  The carousel itself is no longer parked — see "Screens" above.
- PN532 wiring (bus is ready; product is not defined).

## As built

Implemented in `firmware/src/display.rs` (task, view model, refresh
policy) and `firmware/src/display/screen.rs` (composition), behind the
`display` feature (default on, requires `history`). Everything above
holds; what follows is where the code deviates from it, and why.

**Signal bars are real.** The status bar's `SignalBars` needed a number
nobody was measuring. Rather than fake one from "the link is up",
`net::rssi_dbm` was added: the connection manager already sits idle with
the `WifiController` in hand every 5 s (it stamps the watchdog there), so
it samples `rssi()` into one atomic. `coffee_core::label::signal_bars`
quantises dBm to the staircase's four steps, in 10 dB bands so a
stationary board does not flicker between two heights.

**Both bar rows are hand-drawn, not `BarChart`s.** The widget's three
slot styles collapse in 1-bit: a zero-valued past slot is a 1px Ink
outline and a not-yet slot is a 1px Muted one, and Muted *is* Ink here —
so "nobody brewed" and "nobody was watching" would be the same three
pixels, which is exactly the distinction this document asks the rows to
draw. They therefore separate them by *shape*: a solid bar for a count,
a flat 2px solid stub for an observed empty slot, a hollow 9px box for a
gap, nothing at all for a slot that has not happened, and a rule under
all of it so an empty slot is still countable. The geometry is still a
`BarGeometry`, so the numbers stay in the kit's vocabulary.

The week row started as a `BarChart` with its highlight out of range and
is now the same four marks as the hour row, drawn through the same
`draw_cells`. Two reasons, and the second is the load-bearing one. The
widget cannot say "unknown" — its only non-data mark is *pending*, and a
weekday nobody has recorded yet has not "not happened", it has not been
watched — so a board in its first fortnight could not have drawn its
week honestly with it. And one vocabulary across both rows is worth more
than either row is alone: a reader who has worked out what a hollow box
means under TODAY BY HOUR already knows what it means under the week,
which is exactly the week they are looking at during the first fortnight.
Today is still marked by a solid rule under its column rather than by a
highlight, which would have turned every later day into a 3px stub.

**`-`, not `—`.** The theme's faces are `_tf` cuts, which carry Latin-1
and stop there; U+2014 renders as nothing at all, which is the one thing
an absent-value marker must not do. Same reason `×` (U+00D7) and `·`
(U+00B7) are fine and anything above U+00FF is not.

**Ticker entries with no `at_unix` render `--:--`,** not "today" — the
same shape the status bar's stamp degrades to without a clock, so the two
undated states on the screen look like each other rather than like two
different bugs. The `status::updated` wording is likewise reproduced
through the `StatusBar` painter rather than calling the helper, because
the painter owns the right cluster's cursor and the helper draws at an
anchor the caller must already have computed.

**The typical week divides by days, not by weeks.** The first cut
averaged each weekday column of `Detail::typical` over `weeks_seen`, and
that divisor is wrong in a way that gets worse the earlier in the week
you read it: on a Monday morning `weeks_seen` has already ticked over, so
Tuesday through Sunday — which this week has not contributed to — are
divided by a week they do not have and the chart reads six sevenths
short. `Detail::weekday_profile` walks the daily totals of the last eight
weeks instead and divides each weekday by the days that actually fed it,
which is both correct at every point in the week and able to report
`None` for a weekday nothing is known about. Today is excluded from it on
purpose: it is a partial day, and averaging a Friday morning into "a
typical Friday" would make the column sag all morning and climb all
afternoon while nothing about the kitchen changed. Today already has the
whole left column.

Eight weeks rather than the year the daily totals cover, because "a
typical Tuesday" is a claim about the kitchen's rhythm *now* and a
Tuesday from ten months ago is not evidence for it.

**The peak-hour callout is today's, not the typical week's.** It moved
from the week header to the hour row's, where it describes the row it
sits over — and it is true from the first coffee of the morning rather
than after a fortnight. The typical week's own peak is still in
`/metrics`; two "busiest hour" figures on one screen would have been the
sort of near-duplicate a reader has to stop and disambiguate.

**No streak line.** A streak is consecutive *days* with a brew, so in a
workplace kitchen it reads `0 d` every Monday morning — the run broken by
a weekend nobody was in. A number whose normal value is a lie about the
kitchen is not worth eighteen pixels; `/metrics` still has it. Its line
went to "last brew \<age\> ago", which is the only *relative* reading on
the screen and the one thing that answers "has anybody been here
recently" at a glance. It is deliberately not the same fact as the
ticker's newest entry, which prints that brew's clock time.

**A watched, empty morning reads `~0`, not `-`.** A day the board watched
and on which nothing was brewed only gets a daily slot at the *next*
local midnight, so on its first morning in a kitchen `Summary::today` is
absent while `observed_hours_today` already counts real, empty hours.
Absent under-claims there: had any observed hour counted anything the
slot would exist, so every one of them is a measured zero, and "at least
zero over the hours we watched" is exactly what the `~` plus the "N h
observed" caption say. `build_dashboard` therefore promotes `None` to
`Some(0)` when — and only when — some hour of today was observed.

**The hour row without a clock draws its axis and nothing else.** All
twenty-four cells would be "gap", i.e. "nobody was watching any of
today", and the board has no idea whether that is true — it does not know
what day it is. So the rule and the hour ticks stay (the section still
reads as a day waiting to be filled) and a "waiting for the clock"
caption stands where the bars would be.

**The lifetime counter is in the alerts strip.** It is always true, never
urgent, and moves by a handful between refreshes: the wrong shape for the
middle of the screen and the right shape for the row along the bottom,
which is empty whenever nothing is wrong with the machine. The badges
that share the row are given a limit short of it, so a full alert strip
crowds the counter out rather than overprinting it. Thousands are
separated with a space, not a comma or a point, because both of those are
somebody's decimal separator.

**Care line counts up, not down.** `cups_since_care` is cups *since* the
last descale and there is no threshold in the aggregates to count down
from, so the line reads `128 since descale` (or `descale unknown` before
the counter has been seen to move) rather than "descale in ~n".

**One day is 24 hours here.** The hour row walks the local day's real UTC
hour marks like `Summary` does, but shows 24 of them; the fall-back day's
25th hour is dropped from the row (the count above it still includes it).

**Scheduling is earliest-wins.** Every path into the schedule goes
through one `arm()` that takes the earlier of the existing deadline and
the new one. That gives the publish debounce for free — a second publish
asks for `now + 120 s`, which is always later than what the first asked
for, so the window cannot recede — and it stops an alert from having to
wait out a publish window. A clock step arms 3 s out rather than
immediately, so the history task can republish on the same signal first
and the screen redraws once instead of twice.

**Panel sleep: no — and Fast renders go through `display_partial`.** The
first cut of this section argued the opposite ("`display_bw` writes both
RAM banks before the refresh, so the DU waveform sees the same state
whether or not the panel slept") and shipped `sleep()`-per-render with
`display_bw(Fast)`. On the glass that reasoning refutes itself: DU
drives only the pixels where the two banks *differ*, and `display_bw`
makes them identical before every refresh — so every Fast render was a
visual no-op and the panel froze on its first frame (a boot-time "clock
syncing" screen) until the next Full flash. First hardware session
caught it. As fixed: Fast frames use `display_partial` with a
full-screen window — the driver path that keeps `0x26` holding the
previous frame, diffs honestly, then re-syncs both banks (the GxEPD2
ping-pong sequence, the one the playground validated for months) — and
the panel stays awake between renders, because waking from deep sleep
re-runs init, which auto-fills both banks and would force every render
back to a flashing Full. The 20-minute redraw floor already provides the
periodic refresh that the deep-sleep hygiene advice exists to protect;
a `Fresh` (or failed) panel's first refresh is upgraded to Full so a
diff base always exists before the first DU.

**`BUSY` gets a pull-down.** The driver's busy wait deliberately has no
timeout, so a floating input on a board with no panel attached — which is
every board running this build until the HAT is wired — would park the
display task in an await nothing can cancel. Every driver error is logged
and retried from a fresh `init_bw` on the next render; nothing here
panics and nothing here can reboot the board (the display task is not on
the watchdog's list).

**The band is its own module.** The moment there was a second screen the
inverted status bar became shared composition, so it lives in
`display/band.rs` and both screens hand it a `Band` (link state, machine
age, clock, signal bars, and an optional screen title). One composition,
one set of words: the band is the panel's answer to "how much of this can
I believe", and that answer must not depend on which button was last
pressed. The status screen's band leads its left cluster with `SYSTEM`;
the dashboard's carries no title, being the default.

**No view enum.** The obvious shape — one `enum` of both screens' view
models, matched on to hash and draw — is 250 bytes of union carried
through every render of the smaller screen, and clippy's
`large_enum_variant` says so. `run` instead has one match arm per screen
that builds, gates and draws in place, which also means no view model
ever crosses an `await`.

**Two accessors were missing and are now there.** `net::ip_v4` caches the
DHCPv4 address in an atomic beside `RSSI_DBM`, written by the same
connection-manager heartbeat and cleared on the same link drop — not by
`wait_for_ip`, which returns after the first lease and would never see a
renewal. `firmware::BUILD_ID` comes from `git describe --always --dirty`
in `firmware/build.rs`, falling back to `unknown` with no `.git` or no
`git`; its `rerun-if-changed` watches `../.git/HEAD` and the ref that
names, so the `-dirty` suffix follows commits rather than every
uncommitted edit.

**`status::STATUS` grew a slot.** It reserved two receivers, one of which
the LED bridge holds; the display's status screen takes the second, so
the count went to three to keep a spare for the next consumer.

Cost: ~90 KiB of flash (1,280 KiB of the 2 MiB slot with the display on,
1,190 KiB with it off) and the documented 16.8 KiB of heap.
