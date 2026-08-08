# E-paper stats display (STATS.md step 8, display half)

Design for the Waveshare 3.7″ e-paper task: what the screen shows, where
the data comes from, and when the glass refreshes. Builds on the imported
`epd3in7` driver and `epd-ui` widget kit (see `drivers/`, `epd-ui/`), the
pin map in WIRING.md, and the read API STATS.md already reserved seams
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
│ TODAY         │  TYPICAL WEEK            ·         peak 9 h  │
│               │  ▄ █ ▅ ▆ ▂ ▁ ▁   (7 bars, today highlighted) │
│   12          │  M T W T F S S                               │
│ 9 h observed  │──────────────────────────────────────────────│
│               │  TODAY BY HOUR                               │
│ week 43       │  ▁▁▂▄█▆▂▁… (24 slim bars, gap hours hollow)  │
│ streak 5 d    │                                              │
│ descale in ~n │                                              │
├───────────────┴──────────────────────────────────────────────┤
│ 14:32 Espresso ×2 · ~13:10 Cappuccino · 12:01 Coffee         │ ticker
│ [FILL WATER] [DESCALE DUE]        (solid badges, only live)  │ alerts
└──────────────────────────────────────────────────────────────┘
```

- **StatusBar** (inverted — the one widget that gets *better* in B/W):
  left = machine link state; center = local date; right =
  `status::updated` ("updated HH:MM") + Wi-Fi `SignalBars` (+ a `SIM`
  tag under `cfg(feature = "sim")`, so a synthetic screen can never be
  mistaken for real data).
- **Left column** (~140 px): `StatCard` with the big TODAY count, then
  caption lines: this week, streak, cups-since-descale. Honesty rules
  bind here: `gap_hours_today > 0` ⇒ the count renders with `~` and an
  "N h observed" caption; `today == None` (no clock / no data) renders
  as "—", never 0.
- **Right column**: typical-week `BarChart` (7 bars = column sums ÷
  `weeks_seen`, today's weekday highlighted, M T W T F S S captions,
  peak-hour callout), then a 24-slim-bar "today by hour" row from the
  heatmap's today row — gap hours draw as hollow stubs (gap ≠ zero, the
  STATS.md rule made visible).
- **Bottom band**: ticker line, newest first, from `Detail::ticker()` —
  `product_name_ef562`, "×N" for catch-up deltas, "~" prefix when
  `approx`; care events by `MAINTENANCE_KINDS` name. Below/beside it the
  **alerts strip**: solid `Badge`s for active alert bits — only while
  `connected` (a stale alert about a machine we can't see is a lie), and
  only after the bit has held across two consecutive polls (the dongle's
  snapshot is documented-noisy for the first seconds).

### First-class degraded states

- **No machine in range** (the normal state at home): everything renders
  from history; status bar says "seen \<age\> ago" (or "no machine yet"),
  alerts strip hidden. Never blank.
- **No history yet** (fresh flash, `summary() == None`): status bar +
  "warming up" line; still no blank screen.
- **Clock not synced**: date slot shows "clock syncing"; ticker entries
  without `at_unix` render relative ("today"), today/week show what the
  aggregates honestly know.

## Data flow

One view-model struct, built in one pass — a cheap `history::summary()`
clone plus one short `with_detail` closure that **copies out** the
handful of arrays the screen needs (7×u16 typical, 24 heatmap cells +
gap bits, ≤8 ticker entries, care numbers). The `DETAIL` lock is never
held anywhere near an SPI transfer; render works from the copy.
`metrics::snapshot()` supplies link state + alerts; `clock::now_unix()`
+ coffee-core's civil-time math supply local date/weekday/HH:MM.

## Refresh policy (STATS.md's plan, concretised)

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

Feature: `display` (default on, requires `history`) — same bisection
role as the `history` flag. The 16.8 KiB `BwFrame` is heap-allocated
once at task start and kept (steady-state, no per-render churn), against
the 128 KiB heap.

Stack discipline carried over from epd-ui: one `#[inline(never)]` draw
fn per screen section; main.rs's `deny(large_stack_frames)` stays.

## Open questions parked for later

- Partial-window updates (ticker/count only) if Fast full-frame ever
  feels busy.
- A second screen / carousel (year heatmap needs the HTML dashboard's
  density anyway).
- PN532 wiring (bus is ready; product is not defined).
