# E-paper stats display (docs/archive/STATS.md step 8, display half)

Design for the Waveshare 3.7″ e-paper task: what the screen shows, where
the data comes from, and when the glass refreshes. Builds on the imported
`epd3in7` driver and `epd-ui` widget kit (see `drivers/`, `epd-ui/`), the
pin map in WIRING.md, and the read API docs/archive/STATS.md already reserved seams
for (`history::SUMMARY`/`DETAIL`, the `PUBLISHED` watch's display slot,
`clock`'s receiver slot).

## Mode: one per screen, landscape

`Rotation::Rotate90` → 480×280 landscape, in both of the panel's modes.
Which of the two a screen is drawn in is a property of the screen
(`display::mode_of`):

- **4-gray** (`Gray4Frame`, `init_gray4`, `display_gray4`) for the
  dashboard and the status screen. `Gray4` is full-flash-only in the
  driver — one ~2.5 s GC refresh, no DU and no partial window — which is
  affordable exactly where the cadence is "a few quiet updates per hour"
  and nobody is standing at the glass waiting for the next frame. It is
  what puts real greys under the furniture ("Where the greys go", below).
- **B/W** (`BwFrame`, `init_bw`) for the NFC, provisioning and brewing
  screens, where somebody *is* watching: `RefreshMode::Fast` (DU, ~0.5 s,
  no flash) full-frame updates are the workhorse, `RefreshMode::Full`
  flashes are hygiene, and the brewing animation's partial window is the
  whole reason that screen can move at 1 Hz.

A mode switch is a full re-init (hardware reset plus the register
sequence, ~1–2 s) and wipes the controller's diff base, so the first
refresh after one is always `Full` — which a screen change forces anyway.
The redraw debounces are asymmetric between the two modes for the same
reason; see "Refresh policy" below.

The frame is drawn fresh every render (no diffing inside the frame); a
`Stamp` — a small projection of exactly the values that appear on glass —
gates rendering, so a publish that changes nothing visible costs nothing.

## Layout (480×280)

```
┌──────────────────────────────────────────────────────────────┐
│ ██ machine · 5 min ago   FRI 8 AUG      updated 14:32  ▂▄▆ ██ │ inverted StatusBar
├───────────────┬──────────────────────────────────────────────┤
│ TODAY         │  TYPICAL WEEK         avg of 56 days + today │
│               │  ▄ █ ▅ ▆ █ ▁ ▁  (6 averages + today, live)   │
│   12          │  M T W T F S S           (today underlined)  │
│ 2 h missed    │──────────────────────────────────────────────│
│               │  TODAY BY HOUR   1,845ml · busiest 9 h · 6   │
│ last brew 12 m│  ▁▁▂▄█▆▂▁… (24 slim marks, gap hours hollow) │
│ 43 this week  │  0     6     12     18                       │
│ 128 since desc│                                              │
├───────────────┴──────────────────────────────────────────────┤
│ 14:32 Espresso 45ml 4 beans · ~13:10 Cappuccino              │ ticker
│ [FILL WATER]                                 lifetime 8,423  │ alerts
└──────────────────────────────────────────────────────────────┘
```

- **StatusBar** (inverted — solid Ink/Paper blocks with no mid-tone to
  lose, so it is the one widget that looks the same whichever of the
  panel's two modes draws it):
  left = machine link state; center = local date; right =
  `status::updated` ("updated HH:MM") + Wi-Fi `SignalBars` (+ a `SIM`
  tag under `cfg(feature = "sim")`, so a synthetic screen can never be
  mistaken for real data).
- **Left column** (~148 px): `StatCard` with the big TODAY count, then
  three caption lines: how long ago the last coffee was, this week,
  cups-since-descale. Honesty rules bind here: `gap_hours_today > 0` ⇒
  the caption names the hole ("N h missed") and the figure itself is left
  alone; `today == None` (no clock / no data) renders as "-", never 0.
  The count used to carry a `~` as well and no longer does — one hedge
  per card is what a glance from a metre away can carry, and at 40 px of
  serif a tilde reads as decoration rather than as "at least".
- **Right column**: the week by weekday (7 marks — six weekday averages
  and today's own live count in today's column, underlined — M T W T F S S
  captions, and a caption saying what the row averages over, with
  "+ today" on the end whenever that live column is drawn), then a
  24-slim-mark "today by hour" row from the heatmap's today row with
  today's measured millilitres and the busiest hour called out beside it
  (the volume is here rather than under the TODAY card, whose 148 px
  caption slot is already spent hedging the count; it is absent when
  nothing today was measured, and is a lower bound whenever it is not —
  only a watched brew has a volume). Both rows draw the same four marks
  and gap hours draw hollow (gap ≠ zero, the docs/archive/STATS.md rule
  made visible).
- **Bottom band**: ticker line, newest first, from `Detail::ticker()` —
  `product_name_ef562`, then what the brew measured ("45ml", then
  "4 beans" / "3.5 beans" of grounds, shots summed) for the brews this
  board watched happening, "×N" for catch-up deltas, "~" prefix when
  `approx`; care events by `MAINTENANCE_KINDS` name. An entry is fitted
  or dropped whole, so a measured entry's ~200 px means the line holds
  two or three of them rather than four. Below/beside it the
  **alerts strip**: solid `Badge`s for active alert bits — only while
  `connected` (a stale alert about a machine we can't see is a lie), and
  only after the bit has held across two consecutive polls (the dongle's
  snapshot is documented-noisy for the first seconds) — with the
  machine's lifetime counter right-aligned on the same row.

### Where the greys go

The panel has four levels in its slow mode, the firmware drives the slow
screens there and the fast ones in 1-bit (see "Mode" above), and the slow
screens — dashboard, status, and the band they share — are written so
that both renders are true at once: the greys are only ever spent on
*objects*, never on type.

- **Text is always Ink.** Every label, caption, figure, ticker line and
  badge word on these screens is `Tone::Ink` (or `Tone::Paper` on the
  inverted band). A mid-tone glyph has no anti-aliasing to hold its edges
  at this pitch and reads as smudged across a kitchen, so hierarchy comes
  from the theme's font roles and from position — never from paling a
  line out. `epd-ui`'s widgets follow the same rule.
- **The greys are the furniture.** The `StatCard`'s Muted drop shadow;
  two Faint hairlines per bar row, at the row's peak and half its peak,
  which are the rows' only scale; the engraved (Ink + Faint) column
  dividing each screen's two halves; the Faint lip under the band; on the
  status screen a Faint strip behind each section heading and `ListRow`'s
  Faint hairline under each row. Every one of them is a hairline, a lip or
  a shadow, and **none of them has type sitting on it**.
- **The fold is free.** Every one of those is either Faint — paper in
  black & white — or a shadow that was already Muted, so a `BwFrame`
  render of these screens is *pixel for pixel* what it was before the
  greys arrived. `cargo run -p coffee-preview --bin gallery` renders both
  depths, and that identity is the test a new grey has to pass.

**The footer is paper, not a tray.** The dashboard's bottom strip — the
ticker line, the alert badges and the lifetime counter — was a Faint plate
under its rule for one release, on the argument that nothing down there is
drawn to scale so a tint could not be mistaken for a reading, and that the
solid `Badge`s would gain contrast by standing on a shelf. It passed "the
fold is free" perfectly (Faint is paper at 1 bit, so the B/W face never
had a tray at all) and still lost on the glass: 54 px of Faint was by far
the largest grey the screen ever had, the panel's Faint sits far closer to
its white than to its black, and a caption-sized ticker line of Ink on it
reads smudged from across a kitchen — which is "text is always Ink"
catching up with a *background* it was not written about. The badge half
of the argument was backwards too: a solid `Badge` is Ink filled with
Paper letters, so paper around it is the contrast and a tint only narrows
the step across its edge. So the `Rule` is the whole separator, exactly as
it is between the two halves of the body, and the two depths now agree
down there as well — the tray was the biggest thing only one of them had.

**History: this was not always four grey levels.** The first cut of this
document ruled 4-gray out entirely:

> `BwFrame` with `Rotation::Rotate90` → 480×280 landscape. Not 4-gray:
> `Gray4` is full-flash-only in the driver, and this display's cadence is
> "a few quiet updates per hour" — `RefreshMode::Fast` (DU, ~0.5 s, no
> flash) full-frame updates are the workhorse, with `RefreshMode::Full`
> flashes only for hygiene. Partial windows (the driver supports them)
> are deliberately **not** used in v1: a full-frame Fast update is
> visually equivalent for our update rate, and skipping the
> window/chrome bookkeeping keeps the first version honest and small.
> Revisit only if Fast updates prove distracting.

What changed: `coffee-preview`'s gallery and render suite made it
possible to look at four real grey levels, and judge them under `PANEL`
(see below), before any of this ever reached a panel — and the tuning
pass above, "Where the greys go", is what that harness turned the
original "revisit only if" into. A ~2.5 s GC flash turned out to be
worth paying for on the two screens nobody stands in front of. The
brewing animation never got a rematch, on any harness: the panel's only
*fast* waveform is DU, and DU is black-and-white — there is no fast grey
waveform to revisit into, whatever the furniture argument decided for
the slow screens.

Nothing in the data is tone-coded. The gap-versus-zero distinction stays
shape-coded (hollow box against solid stub, below), because the fast
screens and the partial-refresh window have two levels and no more.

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
  *typical*. Today's own column is not an average at all — see "Today's
  column on the week row is live" below — so a weekday with no history
  behind it still draws a real bar on the day it *is* today.
- **Today is real from hour one.** The TODAY count, the hour row, today's
  column on the week row and the ticker all work from the first refresh,
  and they are exactly what the hour-zero screen keeps rather than
  replaces.

## Screens

Six, three of them cycled by the devkit's BOOT button (GPIO9,
active-low, `Pull::Up` — WIRING.md), in the order dashboard → status →
NFC → dashboard:

- **Dashboard** — the layout above. What the panel shows by default and
  what it goes back to on its own.
- **Status** — the board rather than the coffee: a NETWORK block with
  the network's state as a `Badge` on its heading, then hostname, SSID,
  RSSI (with the same `SignalBars` the band carries), and the IPv4 and
  IPv6 addresses; BLE state as a `Badge`, machine identity (article,
  machine number and serial on one row) and last-read age; firmware
  version + `git describe` build id, OTA state + booted slot, clock
  sync, boot count, heap, storage health; and a DATA block with the
  aggregates' own honesty counters (`implausible_deltas`,
  `implausible_buckets`, `dropped_events`, `epoch_breaks`) plus records
  written/failed. **Zeros are drawn.** A screen that only showed those
  counters once they were non-zero could not be trusted when they were
  zero, and "all four are zero" is the fact worth checking.

  **The network badge names the IPv6 route.** It reads `offline` (not
  associated), `no address` (associated, neither DHCPv4 nor SLAAC has
  answered), `no v6 route` (a global IPv6 address and no IPv6 default
  route), `ipv6 only` (no DHCPv4 lease), `ipv4 only` or `dual stack`;
  the last two are quiet and the rest solid. "Address but no route" gets
  a state of its own because the board has shipped with exactly that
  bug: the address alone looks healthy and outbound IPv6 still fails.
  `ipv4 only` is quiet because that is what an IPv4-only network looks
  like, and the board cannot tell it from a broken router.

  **The two address rows are two lines tall.** A full IPv6 address is up
  to 316 px in the row face against a 224 px column, so the `ipv6` row
  prints it split at the /64 boundary: the prefix (with a trailing colon)
  over the interface identifier, every group printed without leading
  zeros and none `::`-compressed, so nothing is elided and the widest
  address still fits beside its label. The `ipv4` row puts the lease's
  gateway under the address as `via <gateway>` (`via -` for a lease that
  names none, nothing without a lease), which keeps the two families the
  same shape. A missing address is the section's usual `-`. All of it is
  one `net::net_info()` copy, so address, gateway and route come from the
  same heartbeat sample. The access point's BSSID and channel, the
  resolvers and the link-local address are on `/metrics`
  (`jura_wifi_info`, `jura_ipv4_info`, `jura_ipv6_info`) and not here:
  the column has no room left for them, and they rank below the route
  and the gateway for somebody standing at a board that is not
  reachable. The room for the two second lines is the machine's serial
  sharing its identity row and a 2 px inset at the bottom of the body
  (`MARGIN_BOTTOM`; the last row's hairline is Faint, so its type still
  has 10 px of paper under it) where the top keeps 6 px.
- **NFC** — what the PN532 last saw. A bench instrument, not a product:
  the question it answers is "what does the hardware see when I put this
  card on it". A full-width hero holds the identifier as spaced
  uppercase hex, labelled by family (`UID` / `IDm` / `PUPI`, which are
  three different kinds of thing and are named as such — a Type B PUPI
  is explicitly *pseudo*-unique and a card may change it every poll).
  Under it, badges for the card family and the chip family; an
  ANTICOLLISION block with ATQA, SAK, identifier length and the age of
  the last card; a READER block with the chip's firmware version (or the
  honest fact that it never answered) and scans/errors since boot; and a
  RECENT list of the last four *distinct* identifiers with a
  presentation count and an age each.

  **A guess is drawn as a guess.** The chip family comes from
  `nfc_cards::fingerprint::identify`, i.e. NXP's AN10833 decision tree —
  and AN10833 is explicit that several of its own answers name a *set*
  of chips anticollision cannot separate (Ultralight / Ultralight C /
  NTAG21x are identical from the air; "ISO/IEC 14443-4" is a capability,
  not an identity). Those get a `?` on the badge and a caption saying
  where the name came from. Same rule as a gap not being a zero, applied
  to hardware.

  **Tag hold: 4 s.** A presented card leads the screen for four seconds
  and then the hero reverts to the reader's own state. Only the hero:
  the badges, the anticollision numbers and the recent list still
  describe that card, so nothing is lost — the screen stops shouting
  about it, it does not forget it. That makes the hold a *content*
  change, not a screen change, and means nothing has to be undone. The
  reader's poll loop is paused for the duration, which also debounces
  the card still sitting on the antenna.

  **Auto-show.** A card presented while some other screen is up switches
  to this one, on exactly the terms a BOOT press gets — same arming,
  same two-minute auto-return, restarted by each further card so working
  through a stack of them does not lose the screen mid-stack. Only a
  *card* does this. The reader also publishes on its own bring-up
  failures, poll errors and backoff expiries, and those arm a redraw
  without touching which screen is up: a marginally-soldered PN532 that
  comes up and dies in a loop would otherwise take the kitchen's
  dashboard away every thirty seconds, forever. The comparison is on the
  scan counter, which only a card moves.

- **Provisioning** — how to get this board onto a network. **Not a
  member of the cycle**: it is selected by the board, not by a press,
  and only while `firmware::net` is beaconing its setup hotspot
  (PROVISIONING.md). A press *leaves* it for **status** rather than for
  the dashboard — somebody pressing BOOT on the setup screen is
  debugging a board that will not join a network, and status is the link
  diagnostics — and the auto-return below brings it back. The one screen
  here that is an *instruction* rather
  than a report, and laid out as one: an honesty line saying why it is
  up, two numbered QR codes — `WIFI:T:WPA;S:coffee-setup;P:…;;` to join
  the hotspot, `http://10.67.31.1/` to open the form — and the same four
  facts as text beside them (network, password, address, and
  `coffee.local` for a reader with no camera).

  **The reason is named.** "No Wi-Fi credentials are stored." and
  "Cannot reach `<ssid>` - still trying." are different problems with
  different remedies, and the SSID comes from `config::wifi_ssid()`,
  never from a guess. A screen that only said "setup" would leave the
  reader working out which one they have.

  **The codes are encoded once**, on the first render, into three
  408-byte static buffers (`qrcodegen-no-heap`, no allocation, an
  oversized payload is an `Err` and not a panic). Modules are drawn as
  filled rectangles at the largest *whole* number of pixels per module
  that fits a 150px box, quiet zone included — whole numbers because a
  scanner reading a code whose modules alternate between three and four
  pixels is a scanner reading noise. The payloads cannot change while
  the firmware runs, so after the entry refresh this screen redraws only
  on the 20-minute floor.

- **Brewing** — a brew as it happens, animated in a partial window.
  **Not a member of the cycle** either: the brew tracker selects it and
  it hands the glass back once the coffee is in the cup. The
  composition, the window and the two deadlines that end it are in "As
  built" below.

- **Care** — a descale or a clean as it happens, and the one screen
  written for somebody who has not looked at the panel yet. The whole of
  the glass under the band is inked, with two bands of hazard stripes
  and a `NOT AVAILABLE` sign set into the upper one, because for the
  next forty minutes the machine will not make anything. Inside that:
  the programme's name as a headline, a scene on the left, how long it
  has been running as the big figure, roughly how much longer under it
  (in whole minutes and hedged — `about 12 min left`, `waiting for you`
  while the machine wants the tray and the tank, `time unknown` before
  it has said which programme this is), and the four steps as a
  checklist with the current one marked.

  **Selected by the board, not by a press**, like the two bullets above
  it, and it outranks a brew — the two cannot overlap on the wire, so
  that order is a tie-break rather than a contest, and provisioning
  outranks both. It is taken on the tracker's
  first `Programme::Running` and given back on its `Idle`, which is a
  minute after the end: `coffee_core::care::DONE_LINGER_SECS` keeps the
  finished programme published for that long, so the `Done` checklist is
  what is on the glass for the minute somebody may be walking back to
  it. A BOOT press dismisses that programme exactly as it dismisses a
  brew — only the *next* one may take the glass — and
  `CARE_SCREEN_MAX` (80 min) is the backstop for a link that drops
  mid-descale and stops publishing anything at all.

  **The tick is 3 s**, where the brewing screen's is 1 s. Both figures
  are drawn in whole minutes, so nothing here moves faster than a
  minute; what is left to animate is the scene (three ticks a frame,
  i.e. a picture every ~9 s) and the checklist marker's blink (alternate
  ticks). At 1 Hz a descale would be ~2,400 windowed refreshes for the
  same amount of visible change. The window is the brewing stage's
  rectangle, constant for constant (`coffee-screens/src/care.rs`
  re-exports `STAGE_*` from `brewing` rather than copying them), because
  the display task allocates one `PartialFrame` and cannot afford a
  second — so `WINDOWS_PER_FULL = 40` applies unchanged, which on this
  screen is a flash about every two minutes rather than a backstop it
  never reaches.

Mechanics, decided in `coffee-screens/src/director.rs` and `glass.rs` and
carried out by `firmware/src/display.rs` and `display/`:

- A press is queued by `firmware::button` (a depth-4 channel, so a press
  landing during a two-second refresh is not lost) and folded by the
  display task: N queued presses are N screen advances and **one**
  redraw.
- **Holding** BOOT for 1.5 s asks `firmware::demo` for a demo brew: a
  scripted half-minute — grind, pour, celebrate — fed to the brew tracker
  so the now-brewing screen can be reviewed on the glass without making
  coffee. Nothing synthetic reaches `/metrics` or the history, and a real
  brew takes the tracker straight back off it. Successive holds cycle the
  scene and the vessel, so thirty of them tour every pairing. The hold also
  counts as an ordinary press (the screen advances first) — see
  `firmware::button` for why the press is not withheld.
- The `Stamp` carries the screen, so a switch always reaches the glass
  even when the content hash matches.
- Entering a screen forces `RefreshMode::Full`. Not optional: DU drives
  only the pixels where the panel's two RAM banks differ, so a Fast
  refresh between two unrelated compositions leaves the outgoing screen
  ghosting under the incoming one wherever they agree.
- **Auto-return**: two minutes without a press goes back to *home*,
  through the same earliest-wins `arm()` deadline every other redraw
  path uses. Home is the dashboard — what the kitchen is meant to see;
  a status check should not need undoing — **except while provisioning
  is active, when home is the setup screen**. A board asking to be given
  a network has to keep asking, and a dashboard that ate the
  instructions two minutes after somebody walked over to read them would
  be the panel actively getting in the way. Provisioning never turns
  itself off (`net::PROVISIONING` is written once and never cleared), so
  home only ever moves once, in one direction.
- **Provisioning takes the screen without asking**, once: the display
  task selects on a `net::provisioning_receiver()` alongside the publish
  and reader watches — one of `net::PROVISIONING_SLOTS`, held for the
  whole task because that arm is rebuilt on every pass — and it fires at
  most once per boot. A press still leaves the screen (for status), and
  the auto-return above brings it back.
- The status view's content hash quantises everything volatile — heap to
  KiB, RSSI to its `SignalBars` bucket, ages to minutes — so an idle
  board does not spend a refresh on noise. The network facts enter it
  whole (association, both addresses, the gateway, the route bit), since
  none of them moves on an idle board. The NFC view's does the same:
  every age on it is drawn through `coffee_l10n`'s `write_ago`, which
  does not resolve below a minute, so a minute is what the gate compares. A new
  card changes the hash whatever the clock says (the identifier is in
  it), and so does the end of a tag hold — which is what gets both
  halves of the hold onto the glass.
- **Which screen is up is published**, in one direction and for one
  consumer: `display::screens()` is a 1-slot watch that `firmware::nfc`
  observes non-blockingly to pace its RF duty cycle (300 ms while the
  NFC screen shows, 1.5 s otherwise — WIRING.md's power budget). The
  reader observes the display and never the reverse; a two-byte `Screen`
  is deliberately all it can learn, so the scan loop cannot end up with
  opinions about what is drawn.

## Data flow

One view-model struct, built in one pass — a cheap `history::summary()`
clone plus one short `with_detail` closure that **copies out** the
handful of arrays the screen needs (the seven-weekday profile, 24 heatmap cells +
gap bits, ≤8 ticker entries, care numbers). The `DETAIL` lock is never
held anywhere near an SPI transfer; render works from the copy.
`metrics::snapshot()` supplies link state + alerts; `clock::now_unix()`
+ coffee-core's civil-time math supply local date/weekday/HH:MM.

## Refresh policy (docs/archive/STATS.md's plan, concretised)

The task selects on six watches (`PUBLISHED.changed()`, `nfc::receiver()`,
the provisioning, brew, care and status receivers), the clock receiver, the
button queue and a deadline timer. That is nine futures against an
`embassy_futures` whose fixed-arity `select`s stop at six, so the six watches
share one arm — they all mean "something upstream moved, arm a redraw" — and
the outer `select4` takes that arm, the clock, the button and the deadline:

- **Publish debounce**: a publish arms a redraw ~5 s out while a
  `Mode::Bw` screen is up — in practice only the brewing screen, since
  NFC and provisioning arm their own redraws below — and ~30 s out
  while a `Mode::Gray4` one (dashboard, status) is up. Gray4 has no DU:
  every redraw there is the panel's own ~2.5 s GC flash, so five seconds
  would chain a flash to every counter publish in a morning rush; thirty
  coalesces a burst into one flash instead of six. Further publishes
  inside whichever window applies don't re-arm it, and which one applies
  is read from the screen that is up *right now*, not the one that was
  up when the publish fired — a screen switch between the two can only
  move the deadline earlier, never later (see `arm`'s earliest-wins
  rule, `coffee-screens/src/director.rs`).
- **Reader path**: a change in `firmware::nfc`'s published state arms a
  redraw ~1 s out — short because whoever is looking at a card screen is
  standing at the board, not zero like a press because a reader-state
  change can also be the reader talking to itself. What counts as a
  change is a three-field projection (`Attention`): cards presented,
  whether one is being held up, and the reader's state. Not the error
  counter, which a broken PN532 increments on every backoff cycle
  forever — that reaches the glass on the next scheduled redraw, or at
  once if somebody presses BOOT to go and look. A panel has a finite
  number of refreshes in it, and none of them should be spent reporting
  a diagnostic counter to an empty kitchen.
- **Alerts path**: snapshot polled every 5 s; an alert-bit change that
  holds across two polls arms a redraw — the same ~5 s (Bw) / ~30 s
  (Gray4) split as the publish debounce above, and for the same reason,
  so "fill water" still reaches a person at the machine fast on the
  screens that show it in B/W, without chaining a flash to every
  noisy-bit change on the two that don't.
- **Network path**: status screen only. The same 5 s poll compares the
  network facts the status screen draws (`display::data::network`) with
  the previous poll's; while the status screen is up a change arms a
  redraw 10 s out (`NETWORK_DEBOUNCE`), and on any other screen it only
  updates the comparison, so the dashboard never refreshes for a lease
  renewal and entering the status screen is not itself a change. After
  an association the facts step through no address → IPv4 → IPv6
  address → IPv6 route within a few seconds; ten seconds usually draws
  the end of that run once, and since `arm` is earliest-wins a value
  that flaps costs at most one flash per ten seconds, for the two
  minutes the screen stays up after a press. Without this a status
  screen entered mid-bring-up would hold "no v6 route" until some
  unrelated event redrew it.
- **Redraw floor**: 20 min — keeps "updated HH:MM" and ages honest.
  (The status bar shows *updated* time, not a live clock, precisely so
  nothing on glass demands per-minute refreshes.)
- **Stamp gate**: if the projection of on-glass values is unchanged,
  skip the refresh entirely.
- **Waveform hygiene**: `Mode::Bw` only — `Gray4` has exactly one
  waveform and every Gray4 redraw uses it (see "Mode" above). On Bw,
  `Fast` normally; `Full` on first draw and every 5th refresh or 60 min
  since the last flash, whichever comes first.
- **Panel sleep**: `sleep()` after each render, `wake()` before the
  next (deep sleep wipes registers; `wake` re-inits, and every render
  uploads the full frame so DU has correct RAM state). If wake-then-DU
  shows artifacts on hardware, fall back to staying awake — at this
  cadence either is fine for panel life.

## Wiring & plumbing

Exactly WIRING.md: shared SPI2 (SCK 6, MOSI 7, MISO 2) as a mutexed
`SpiDma` in a `StaticCell`, e-paper as `SpiDeviceWithConfig` (mode 0,
MSB-first, 10 MHz, CS 18) — the bus the PN532 shares
(WIRING.md). DC 19, RST 20, BUSY 21. `display::run` is an ordinary
spawned task taking the device + pins `firmware::bsp` builds; main.rs only
wires.

The display (like the history it draws) is always-on — the former
`display`/`history` feature flags were collapsed in 2026-08-09's
subtraction round after never once being varied. The 16.4 KiB `BwFrame`,
the 32.8 KiB `Gray4Frame` and the brewing stage's 10.3 KiB `PartialFrame`
are heap-allocated once at task start and kept (steady-state, no
per-render churn), against the 160 KiB heap.

That heap is 160 KiB (64 + 96) and not 128 because of the `Gray4Frame`: the
pre-4-gray firmware measured ~89 KiB of steady-state use, and 32.8 KiB
more would have left ~6 KiB free. Raising it is not free, though —
`firmware::bsp` explains why at the `heap_allocator!` calls, and `build.rs`
now fails the link rather than let the stack pay for it silently.

Stack discipline carried over from epd-ui: one `#[inline(never)]` draw
fn per screen section; main.rs's `deny(large_stack_frames)` stays.

## Previewing on the host

Every screen's `draw` is generic over `D: DrawTarget, D::Color: ToneColor`
(coffee-screens/src/lib.rs), and `epd3in7`'s own `BwFrame`/`Gray4Frame`
satisfy that on a host as well as on the panel — so `coffee-preview` builds
real framebuffers, hands them to the real `draw` functions, and reads the
pixels back out through their `pixel()` accessors. Nothing about the render
path is faked; only the SPI transfer and the glass are missing.

```sh
cargo run -p coffee-preview --bin gallery   # every screen -> target/screens/
cargo test -p coffee-preview                # the render suite
```

The gallery writes, all under `target/screens/` (`.gitignore`d, except the
golden below): each static screen (dashboard, status, nfc, provisioning) as
a `<screen>-bw.png` and a `<screen>-gray4.png`, one calibration image
(`dashboard-busy-gray4-linear.png`), the whole brewing animation space under
`brewing/` (every scene in the gallery x both faces x every phase), a
`brewing-<scene>-<variant>-strip.png` contact sheet drawn through the
*partial window* (exactly the bytes the panel receives per tick), a
`brewing-<scene>-<variant>.gif` for each of them, and the golden's candidate
under `golden/`.

The test suite (`coffee-preview/tests/render.rs`) checks the things a person
would otherwise have to notice by eye: that `BinaryColor::On` renders as ink
and not as `embedded-graphics`' own inverted default, that every screen and
every brewing fixture draws without panicking and lands between blank and
solid ink coverage, that the animated stage lands on identical pixels
whether it arrives as a full frame or through the partial window (the
property `brewing::draw_window`'s docs have always asserted in prose), and
that the one committed golden still matches byte for byte.

**PANEL vs LINEAR.** `coffee_preview::PANEL` is a warm off-white through
near-black with the two mid tones compressed towards the light end, because
that is roughly what the real panel's four grey levels look like across a
kitchen — it is the palette every screenshot and every GIF uses, because the
question they answer is "would a person read this". `coffee_preview::LINEAR`
is the same four levels spaced out evenly (255/170/85/0) instead, and is
deliberately *unflattering* — it exists only to answer "which of the four
levels is this pixel actually on", which `PANEL`'s compressed mids make hard
to tell by eye. That means **judging dither** — whether two adjacent tones
in a `Gray4` fill read as distinct steps or blur into one — has to be done
under `PANEL`, not `LINEAR`: `LINEAR` will always show four crisp bands
because it was built to, which is exactly the question it cannot answer. The
gallery therefore emits the calibration image through `LINEAR` once, for
telling levels apart, and everything else through `PANEL`, for judging what
they will look like.

**The golden is regenerated by hand, on purpose.** `coffee-preview/golden/`
holds one committed PNG, `brewing-clawd-blind-b0.png` — a scene's thousands
of whole blocks placed by arithmetic rather than text through a font, so a
rounding change in the drawing code shows up as something a person can see
rather than as a hinting difference nobody can judge. The render suite
compares it byte for byte against a fresh render every `cargo test`. To
change it: run the gallery, look at
`target/screens/golden/brewing-clawd-blind-b0.png` with your own eyes, decide
the difference on it is the one you meant to make, and only then copy it over
the committed file. A golden refreshed
without that look is a golden that asserts nothing — the assertion is the
one committed image standing in for a person's eyes on every future change,
not the fact of a file existing.

**Fixtures are the harness's vocabulary.** `coffee-screens::fixtures`
(behind the `fixtures` feature, which only `coffee-preview` turns on) names
every state worth looking at — `dashboard_busy`, `dashboard_watched_day`,
`status_faulty`, `nfc_presented`, `provisioning_unreachable`,
`brewing(scene, variant, stage, percent, beat)`, and so on — and both the
gallery and the render suite draw through the same named fixtures via
`coffee_preview::screens()` and `brewing_matrix()`. A new state added to
that catalogue reaches a picture and a test in the same place, rather than
one of them drifting from the other.

The two dashboards are deliberately a pair, because the card and the week
row each have two faces that cannot be photographed at once.
`dashboard_busy` is a day with a hole in it (`gap_hours` non-zero, so the
caption hedges) whose count beats every weekday average behind it (so
today's live column takes the row's ceiling and the averages are drawn
against it). `dashboard_watched_day` is the same kitchen on a Friday it
watched every hour of and brewed nine cups in: the unhedged "brews today",
a live column well below its own average, and the only dashboard with an
empty alert strip — which is the state the footer spends most of its life
in.

## Open questions parked for later

- **The NFC hold flag may not be visibly surfaced.** `State::holding`
  (coffee-core/src/reader.rs) is what makes the card screen's hero revert
  from the identifier back to the reader's own state once a presented card's
  four-second hold ends. The two committed NFC fixtures only cover
  `holding: true` (a card just presented) and `holding: false` with `last:
  None` (a reader that has never seen a card) — there is no fixture for the
  in-between case a real hold-expiry actually produces (`last: Some(_)`,
  `holding: false`), so nothing in the gallery or the render suite has ever
  shown what the post-hold hero looks like next to the held one. Worth a
  third fixture before trusting that the transition reads as intended.
- Partial-window updates (ticker/count only) if Fast full-frame ever
  feels busy. No longer parked for the *brewing* screen, which is where
  a 1 Hz animation forced the question — see "As built" — but still open
  for the dashboard, which redraws too rarely to need it.
- A year heatmap screen (it needs the HTML dashboard's density anyway).
  The carousel itself is no longer parked — see "Screens" above.
- Reading cards rather than only identifying them. The NFC screen stops
  at anticollision on purpose (see "As built"); `nfc-cards` and
  `pn532_async::desfire` already implement NDEF, NTAG page reads, the
  MIFARE default-key dictionary and a DESFire probe, and none of them
  are wired up. That is a different feature with a different power
  budget and a different screen.

## As built

Implemented in `firmware/src/display.rs` and `display/` (task: locks, watches,
the panel, and each screen's `build_*` view-model constructor) and
`coffee-screens` (the screens themselves — `band`, `dashboard`, `status`,
`nfc`, `provisioning`, `brewing` — and their view-model types; extracted
into their own no_std crate once every module there stopped touching
anything only the firmware knows, see coffee-screens/src/lib.rs and
"Previewing on the host" below), always on in the firmware (no
feature flag). Everything above holds; what follows is
where the code deviates from it, and why — including a few notes below
that predate the crate split and still say `display/…` for what is now
`coffee-screens/src/…`.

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
draw. The dashboard's later move to `Gray4Frame` did not undo that
argument, only its urgency: Muted is a real, distinct tone there now,
but "Where the greys go" spends the greys on furniture and never on
data, so the same shape rule still carries the distinction it was
written for. They therefore separate them by *shape*: a solid bar for a count,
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
afternoon while nothing about the kitchen changed.

Eight weeks rather than the year the daily totals cover, because "a
typical Tuesday" is a claim about the kitchen's rhythm *now* and a
Tuesday from ten months ago is not evidence for it.

**Today's column on the week row is live.** The exclusion above is right
about the averages and it used to be paid for by the one column a reader
looks at first: the underlined slot held six past Fridays' arithmetic and
did not move once between breakfast and going-home time, on a screen whose
whole left column is about today. So the row draws six averages and one
*actual* — today's own count, the same number the TODAY card prints, which
grows with every brew (`dashboard::week_cells`). It is the comparison
somebody standing at the machine is already making.

The two consequences are worth stating. **One scale, and today is in it:**
the marks are normalised against the largest count in the row, so a record
day takes the ceiling and the averages shrink against it rather than
today's bar clipping at the top gridline and under-reporting the record.
And **the disclosure is type, not tone:** six averages under the word
*average* plus one measured column need saying out loud, so the header
reads "avg of N days + today", while *which* column is today stays the 3 px
underline it has always been. A paler bar was refused for the reason every
grey on this screen is refused inside the data — it would vanish on the
1-bit face — and a fifth shape was refused because it would cost the
four-mark vocabulary the two rows share. A live zero is not an absence: it
is the flat stub, "watched, and nobody has brewed yet", which is exactly
true at eight in the morning.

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

**A watched, empty morning reads `0`, not `-`.** A day the board watched
and on which nothing was brewed only gets a daily slot at the *next*
local midnight, so on its first morning in a kitchen `Summary::today` is
absent while `observed_hours_today` already counts real, empty hours.
Absent under-claims there: had any observed hour counted anything the
slot would exist, so every one of them is a measured zero, and a zero over
the hours we watched — with the caption saying which hours we did not — is
exactly what the card is for. `build_dashboard` therefore promotes `None`
to `Some(0)` when, and only when, some hour of today was observed. (Its
own comments still describe the `~` this card used to wear; the promotion
they justify is unchanged.)

**The card hedges once, and it names the hole.** "N h observed" was the
first caption for a day with unwatched hours, and it asks the reader to
subtract against a day whose elapsed length they have to know — sixteen
hours in at 16:24, but only if they work that out. "N h missed" is the
whole fact on its own: those hours are not in this number and the rest of
the day is. `observed_hours_today` therefore no longer reaches the glass at
all; it stays on the view model because the builder's promotion above reads
it, which is documented on the field. This also cost the count its `~`
prefix: with the caption naming the gap there is nothing left for the
tilde to say, and it was reading as decoration on a 40 px serif figure
rather than as "at least". One hedge per card is what a glance from a metre
away can carry. It matters more now than it did — with short reboots no
longer manufacturing gap hours, a non-zero `gap_hours_today` means the
board really was off or away for a while, which is worth a sentence of its
own rather than a squiggle.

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
separated with a comma, which is what en-GB does — the panel used to use a
space on the theory that a comma is somebody's decimal separator, and that
theory lost to the locale actually being read here.

**Every word of prose comes out of CLDR.** The dates, clocks, ages,
plurals and grouped counters are formatted by ICU4X 2.4 against baked
en-GB data (`coffee-l10n`), not by tables written here. That is not
internationalisation — there is one panel and one kitchen — it is that the
tables were wrong in ways nobody had noticed: en-GB abbreviates September
as `Sept` and no other month with four letters, its short relative-time
units are `min`/`hr`/`day`, and "1 day" against "2 days" is a plural rule
rather than an `if` (the first typical week used to read "avg of 1 days").
What did **not** move is the calendar arithmetic: ICU4X deliberately ships
no timezone transition rules, so `coffee_core::time` remains the CET/CEST
engine and every rendering asks it for the local wall clock first. The
band's date line is upper-cased on its way to the glass by a `Write`
adapter, since the small caps are this panel's styling and CLDR quite
correctly declines to have an opinion about them. The seven `M T W T F S S`
chart captions stay hardcoded for the same reason in reverse: they are
geometry keyed by position, and the column under the letter is what gives
it meaning.

**Ages read `now`, `5 min ago`, `3 hr ago`, `2 days ago`.** One unit, never
two, always the coarsest that fits — the panel refreshes a few times an
hour, so a second unit would be precision the display does not have.
Under a minute is `now`, because CLDR has no zero form for a past relative
time and would otherwise render `in 0 min`; days saturate at 999, which is
past the point where the number means anything and inside the twelve-odd
characters the age slots are drawn in.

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
asks for `now + 5 s`, which is always later than what the first asked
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

**The brewing screen is a picture with a caption, and it says nothing
about itself.** Top to bottom: the band, 39 rows of paper, the scene's
480x112 of art, and a two-line caption — the phase as a solid `Badge` in
a 112px gutter, the product's name beside it in the *subtitle* face
(`osr18`, what a `KeyValue` sets a value in: the name is the headline
here, and it spent a while set in caption type beside its own figures as
though it were one of them), then the figures under the name in caption
type, then 40 rows of paper. The figures are placed fields rather than
one string — percentage, millilitres, beans, each in a column wide
enough for the widest thing it can say, parted by the same ` · ` the
ticker and the band use, with the elapsed second ranged right against
the margin. That costs a few pixels of air between short figures and
buys the property a *watched* screen needs: nothing moves except the
thing that changed. The percentage is the one field aligned from its
right edge, because the caption face's digits are tabular — `40%` and
`100%` end on the same pixel, so the dot after them never twitches. And
the bean count's column is sized against a finished brew's single volume
rather than a running brew's dispensed/target pair, because
`strength_half_beans` is `None` until a brew is done and the pair is
`None` once it is: the two are never neighbours, and a test pins that.

**Two paragraphs of prose were deleted rather than rewritten.** The
screen used to open with "The machine is busy - this screen came up on
its own. / It leaves when the brew does; a press on BOOT sends it away
sooner." and close with "the dashboard comes back on its own". All three
behaviours are still there and none of them is narrated any more: this
is the one screen a household reads hundreds of times, and an
explanation of what the panel is doing is the part they finished reading
after the first week. Everything the glass still says is about the
coffee. The honesty line on **provisioning** stays exactly where it is —
that screen is read once, by somebody who does not yet know why it is
up.

**The brewing screen animates in a window, and keeps its own hygiene
counter.** Its repeat frames do not go through the full-screen path at
all: the band of glass anything moves in is nailed down as consts
(`x=0, y=64, 480x176`, `y` and `h` multiples of 8 because the landscape
rotation maps `y` onto the controller's byte-granular RAM axis), one
10,560-byte `PartialFrame` is allocated over exactly those four numbers at
task start beside the 16.4 KiB frame, and a tick draws the stage into it
and pushes it with `display_partial_frame`. The window is exactly the
picture plus its caption and not a row more: the paper above and below
the composition is outside it, so generous margins cost a tick nothing.
The full-screen composition and the windowed one share a single
`draw_stage` — generic over the draw
target, in epd-ui's own `D: DrawTarget, D::Color: ToneColor` idiom —
called at the stage's rectangle in one case and at the origin in the
other, so a windowed frame and a whole frame cannot disagree about where
a pixel goes. `RefreshMode::Fast` (DU), never `Turbo` (A2): the driver
calls the fastest waveform the worst for ghosting and the whole module is
tuned around DU. The cost is that a tick settles in ~0.5 s, so the
animation's real period is nearer 1.5 s than the 1 s it arms — accepted,
for dashes moving down a pour stream.

**Windowed ticks deliberately do not count towards `FULL_EVERY`.** That
counter bounds ghosting on screens that hold the glass for hours, where
the only thing that can ever clear them is a count of their own
refreshes. The brewing screen is the opposite case: it lives for about a
minute and is bracketed by two flashing `Full`s it cannot avoid, because
entering it is a screen change and so is leaving it. What bounds it
instead is `WINDOWS_PER_FULL = 40` — roughly a minute of ticks — which
falls back to the ordinary full-screen path *and* forces `Full` there, so
the pathological brew the tracker's own `MAX_BREW_SECS` and
`BREW_SCREEN_MAX` exist for gets a mid-pour flash rather than four
minutes of accumulating partials. Entering the screen, a panel that is
not `Ready` (a window covering one band cannot create the diff base DU
needs for the rest of the glass), and a windowed push that errored all
fall back the same way; any full-screen refresh resets the budget.

**The stage is filled from one of a small gallery of pixel-art scenes.**
`Scene` (`coffee-screens/src/brewing/scenes/mod.rs`) is a closed set, six
members so far:

- **`clawd`** — Clawd the barista, cranking a burr grinder by hand at a
  cup that never moves.
- **`machine`** — a cutaway glass contraption plumbing coffee across a
  counter through a pipe that is its own progress bar.
- **`rocket`** — a launch pad where the cup *is* the vehicle: the coffee
  is its propellant and the gantry's six-lamp ladder is the count.
- **`beans`** — nobody at the machine: a crowd of bean-people run it,
  diving one per beat into the hopper, and one surfaces in a cup that is
  more than half full.
- **`railway`** — a steam branch line, one wagon doing two jobs (beans in
  the top, coffee out of the chute), whose single journey from the yard
  to the terminus is where the brew has got to.
- **`alchemist`** — a laboratory bench: mortar, retort over a tripod
  fire, worm condenser dripping the elixir into glassware, and a hanging
  sigil naming the phase in salt, fire, water and sol. **A trial
  member**, in on the owner's call over a review that said to cut it —
  the open question is how it reads on the glass from across a kitchen,
  which no contact sheet answers, and dropping it again is one variant
  and one module.

Which one a brew gets is `Scene::for_brew` — the millisecond the brew was
first seen on, modulo the gallery — which is stable for as long as that
brew exists (so every windowed tick, and the celebration frame after
them, agree on the picture), effectively a coin toss between brews since
nobody is synchronised to the low digit of an uptime clock, and needs
nothing persisted or reset across a reboot mid-brew. The gallery grows by
adding a module beside the six plus one more `Scene` variant:
`Scene::ALL` is what the rotation, the content hash and every fixture
sweep read out of, so nothing else has to be told it grew. One finished
scene is *not* in it: `docs/scene-bench/mountain/` holds a terraced
hillside, benched rather than deleted, to be re-judged against the
gallery as it then stands.

**Each scene is pixel art, not a drawing, in a five-character alphabet.**
`#` is `Tone::Ink`, `o` is a *forced* `Tone::Paper` that punches out
whatever it lands on (so a later sprite can overlap an earlier one —
Clawd's claws over his shell, the kettle over his grip — without erasing
first), `.` is transparent, and `+`/`-` are the two washes below. A scene
is authored once, on a 120x28 grid of *art pixels*, and painted through
`Canvas::fit`'s largest whole scale that fits the target — 4 on the
full-size stage, exactly the 480x112 top of it with nothing left over,
and shrunk and centred whenever a caller hands it less room than that.
**Provenance**: `scripts/sprite_port.mjs` ran once against the vendored
JS prototypes in `scripts/anim/` (`clawd.draw.js`, `machine.draw.js`) and
wrote the sprite tables committed below the generated sentinel in
`coffee-screens/src/brewing/scenes/{clawd,machine}.rs` — the prototypes
stay in the tree as the record of where every shape came from, not as a
build step, since composing Clawd's ten poses or the machine's chamber
and pipe interior happens once, at port time, and never again on the
board. Hand-edits below that sentinel are sanctioned, and both scenes
carry some: a quarter wash painted onto the mug, both kettles, the
grinder and the machine's two boxes, along their inner bottom and right
edges — a character the 256-grey JS canvas never needed and the
generator therefore cannot express. A rerun does not silently discard
that: it warns, by name, when a const it is about to overwrite currently
holds a `+` or a `-`, so re-applying the wash by hand after a rerun is a
deliberate step rather than a change nobody notices went missing.

**The honesty rule reaches all the way into the units a scene fills
itself in.** A measured brew's fill is `units_of(percent, units)` —
`round(percent / 100 * units)` against whichever unit count that scene
publishes for its mug or its pipe, rounded rather than truncated so every
decile moves the smallest of them by at least one art pixel — a real
percentage, in the scene's own scale. A blind brew's fill is
`BLIND_DENOMINATOR` (a third) of each unit count, always, whatever second
of the brew it is asked for: no argument to `Scene::blind_fill` exists
that could move it, which is the same guarantee the `brewing` module's
own docs describe as prose, now written as arithmetic a caller cannot
get around.
Everything that moves on a blind face — a crank, a flame, a dashed pour —
cycles with the beat instead, and asserts only that the board is still
watching; a fill derived from elapsed time, or from anything else the
firmware does not actually know, would be a progress bar in a costume.

**The two washes are dither, constrained twice over.** `+` (half) and
`-` (quarter) are resolved at *device* pixel resolution, keyed on the
target's own coordinate parity rather than the art-pixel cell being
painted — so neighbouring washed cells continue one lattice instead of
each restarting its own, and the stage's window sitting at a
multiple-of-8 offset from the frame's origin (`STAGE_Y`) means a scene
painted through the partial window lands on the same device pixels as
the same scene painted whole. And a wash may never sit on a sprite that
gets swapped between beats — never a crank, a flame, a bean, a drip, a
gear or the pipe's own advancing front, all of which stay solid always.
The reason is ghosting, not taste: a checker landing on different device
pixels every second is the fastest way there is to build up the DU
residue the firmware's every-40th-tick full refresh (`WINDOWS_PER_FULL`)
exists to flush, and it builds it fastest exactly where the spatial
frequency is already highest. Each scene's tests assert exactly that over
every sprite it swaps. Judging whether two washes read as distinct tones
rather than blurring into one has to be done under `coffee_preview::PANEL`,
never `LINEAR` — see "PANEL vs LINEAR" above.

**`BUSY` gets a pull-down.** The driver's busy wait deliberately has no
timeout, so a floating input on a board with no panel attached — which is
every board running this build until the HAT is wired — would park the
display task in an await nothing can cancel. Every driver error is logged
and retried from a fresh `init_bw` on the next render; nothing here
panics and nothing here can reboot the board (the display task is not on
the watchdog's list).

**The band is its own module.** The moment there was a second screen the
inverted status bar became shared composition, so it lives in
`coffee-screens/src/band.rs` and every screen hands it a `Band` (link state,
machine age, clock, signal bars, and an optional screen title). One composition,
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
renewal. The status screen has since moved to `net::net_info()`, the
same heartbeat's whole association-and-addresses record that `/metrics`
renders, because the gateway and the IPv6 address and route have to come
from one sample with the IPv4 address. `firmware::BUILD_ID` comes from `git describe --always --dirty`
in `firmware/build.rs`, falling back to `unknown` with no `.git` or no
`git`; its `rerun-if-changed` watches `../.git/HEAD` and the ref that
names, so the `-dirty` suffix follows commits rather than every
uncommitted edit.

**`status::STATUS` grew a slot.** It reserved two receivers, one of which
the LED bridge holds; the display's status screen takes the second, so
the count went to three to keep a spare for the next consumer.

**The NFC screen has no builder.** The other two get a `build_*` function
because their data is behind a lock and has to be copied out in one
pass. `firmware::nfc` already publishes exactly that: a small, flat,
`Copy` record designed to be taken whole by a renderer that must never
wait on the reader. So composing `NfcView` *is* the copy — a watch read
and two fields — and it awaits nothing, which is the same property the
other two arms go to some trouble to preserve.

**Exploration stops at anticollision.** Every poll identifies the card
and releases it: ATQA, SAK, UID, family, and the AN10833 fingerprint.
No NDEF, no key dictionary, no DESFire probe, even though the driver
crates implement all three. The screen's question is what the hardware
sees, and a card dialogue is a different power budget and a different
screen. It also keeps the reader task's state machine small, which
matters on a board where `deny(large_stack_frames)` is load-bearing.

**Four screens' worth of geometry, three screens.** `coffee-screens/src/nfc.rs`
repeats `MARGIN_X` / `MARGIN_Y` / `GUTTER` / `SECTION_H` rather than
sharing them with `coffee-screens/src/status.rs`. Each screen owning its own numbers is the existing convention here
and the right one: the values agreeing is a *design* fact, restated per
screen, not a coupling that should make one screen's layout move when
another's is retuned. What is genuinely shared — the band, the theme, the
widget kit — already is.

Cost: ~90 KiB of flash for the display (1,280 KiB of the 2 MiB slot with
it on, 1,190 KiB with it off) and the documented 16.4 KiB of heap.

The reader and its screen bring the image to **1,325 KiB of the 2 MiB
slot (64.7%)**, measured. That is ~45 KiB over the figure recorded above
for the display alone, covering `firmware::nfc`, `coffee-screens/src/nfc.rs` and
both driver crates — a soft comparison, since the 1,280 KiB was measured
at an earlier commit and everything else has moved since, but the right
order of magnitude and comfortably inside the slot. No heap at all: the
driver's 262-byte frame buffer lives in the task's own future, which the
executor allocates statically.

## First flash after the mode split

What to check at the machine, once a build with the per-screen mode
split (this document's "Mode" section) is on the panel — everything
below is visible without a laptop, and it is what a person standing at
the board will do anyway:

1. **Boot** flashes once and lands on the dashboard, in gray — four real
   tone levels under the furniture, not the flat B/W the panel used to
   show everywhere.
2. **BOOT press → Status.** Both screens are `Mode::Gray4`, so this
   redraw should *not* re-init the panel: no extra ~1–2 s pause before
   the flash, and nothing logged for a mode switch.
3. **BOOT press → NFC.** Gray4 → Bw is a real mode switch: expect the
   re-init pause this time, followed by the crisp DU full-frame refresh
   the NFC screen otherwise runs on.
4. **BOOT press → Dashboard.** Bw → Gray4 again — same re-init pause in
   the other direction, landing back on the four-tone dashboard.
5. **Hold BOOT for a demo brew.** From any screen, this should switch to
   Brewing (a cross-mode re-init if the screen it left was Gray4), run
   the windowed 1 Hz animation for its scripted half-minute, and return
   to gray on whichever screen is home — with nothing synthetic left
   behind in `/metrics` or the history.

The re-init pause is the tell: it belongs on exactly steps 3, 4 and the
Brewing leg of step 5, and nowhere else. If a same-mode transition
(dashboard ↔ status) shows it too, or a cross-mode one doesn't,
`mode_of` or the panel-state tracking has regressed.
