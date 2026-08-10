# `mountain` — From the mountain

A brewing scene for `coffee-screens`: 120×28 art pixels, 480×112 on the glass,
1-bit, DU-refreshed once a second, watched from across a kitchen.

---

## The pitch

Every other scene in the gallery shows you the *last ninety seconds* of a
coffee: Clawd grinding it by hand, a contraption pushing it through a pipe.
This one shows you the other three years. It is a terraced hillside with a
split-bamboo flume running off its summit and out over your counter, and the
four phases of a brew are four hours of that hillside's day:

| phase | on the hill | what moves |
|---|---|---|
| **grinding** | first light low over the far terraces; the bush drops its cherries into the picking basket, and the summit's hopper already holds the crop the chute will carry | three cherries, the fruit settling in the basket, the sun's rays |
| **heating** | the sun is up; the crop shimmers on the drying bed | three heat wisps, out of phase with each other; the rays |
| **pouring** | cloud over the ridge, rain on the terraces, water spilling off each lip, the channel running, the flume pouring into your cup | eight rain columns, three spills, the channel, the waterfall, the dent it knocks in the coffee |
| **enjoy** | it clears to a rainbow over the cup, two birds, steam — and the bush, picked bare three phases ago, **sets a new cherry** | birds, steam, the cherry blinking in, the rays |

The cup is the only thing in the picture that carries a number, and it carries
the real one. The story closes: the crop that came off the bush in phase one
comes back onto it in phase four, one berry, just as your coffee is ready.

---

## Composition, and the one constraint that fixed it

The hillside is a **staircase of terraces climbing left to right**, not
descending. That is not a stylistic choice, it is the only arrangement that
works, and finding out why cost the first full rewrite:

- a flume takes water off **high** ground;
- every cup on this counter has its rim **halfway up the stage** (a mug is 14
  art pixels tall standing on row 25);
- so the end of the farm nearest the cup has to be the **tall** end.

Terraces descending towards the counter — the intuitive reading of "the coffee
comes down the mountain to you" — put the last lip at row 20 and the mug's rim
at row 12, i.e. the water would have had to run uphill for the last ten
columns. Climbing terraces put the summit at row 4, the chute at rows 5–7 and
the mug's rim at 12, with five rows of open waterfall in between. The far end
of the farm reads as distance; the near end reads as the cliff the cup stands
at the foot of.

### Anchors (art pixels; nothing below moves for the life of a brew)

| anchor | value | why |
|---|---|---|
| `GROUND_Y` | 26 | the counter; everything in the diorama stands on it, hill included |
| `FILL_BOT` | 24 | the lowest row liquid can occupy, shared by all five vessels |
| `STREAM_X` / `STREAM_W` | 91 / 2 | the flume's open end. **Every vessel is centred on 91.5** — the chute does not move, so the crockery lines up with it, not the other way round |
| `STREAM_TOP` | 6 | one row past the flume's plank |
| `FLUME_X/Y` | 78, 5 | cantilevered off the summit's edge, stopping one column short of `STREAM_X` |
| `PLANT_X/Y` | 32, 2 | on the third terrace's flat, base row 11 |
| `BASKET_X/Y` | 45, 8 | same flat, base row 11 |
| `BED_X/Y` | 19, 13 | the terrace below, base row 15 |
| `CHANNEL` | (64, 5, 29) | cut one row under the summit's skyline and running out to `STREAM_X + 1` |
| `HOPPER_X/Y` | 66, 0 | the crop store at the head of the channel, standing on the summit; base row 3 |
| `BEANS` | (105, 19) | one roasted bean, 11x7, on the counter right of every vessel — big enough for its fissure to read |

The skyline is `MOUNTAIN`'s own data, and the tests read it back out of the
sprite rather than restating it — so a regenerated hillside cannot leave the
bush hovering, the rain falling through the slope, or the channel cut in
mid-air.

### Where the greys are

**One place: the coffee under its meniscus.** That is the whole budget, and
`only_the_coffee_is_washed` asserts it over *every* sprite in the file — there
is no exception left for it to make. Everything else on the stage is solid ink
or white: rain, spills, cherries, channel, shimmer, steam, birds, rainbow,
flume, hillside and crockery.

Two washes were spent to get there and both are gone (see the round-5 log):
the hillside's terrace shading, which was the largest field of dither in the
gallery, and the one-column strip down the inside of every cup's far wall,
which was a wash narrower than the rule allows sitting inside the very box
whose grey is the reading.

The slope is otherwise **white inside a hard outline**. That is the single most
important decision in the scene and it came out of round 1: a stippled slope
makes black rain black-on-grey, which at 150 DPI across a kitchen is no rain at
all.

---

## Storyboard, beat by beat

Beat is `tick % 4`. Everything either swaps between two frames on beat parity,
steps its dash lattice by two, or blinks on one beat in four.

- **Water** is one rhythm, `wet(along, phase)`, **three on / one off** on a
  period of 4, moving two steps a beat. Clawd's pour is two-on-two-off because
  he has ten rows of air to fall through; this one leaves a chute five rows
  above a mug's rim, and at that length an even dash is not a stream, it is
  three squares hanging in the air. The *gap* moves; the water stays. The same
  call draws the summit channel, the terrace spills and the fall into the cup,
  so it is visibly one body of water.
- **Rain** is on a period of **five**, two on, and each of the eight columns is
  offset a row from the last. Two rhythms on one screen read as weather; one
  rhythm reads as a machine.
- **The sun** never changes size between phases — only where it stands, and
  which four of its eight rays are lit (cardinals on even beats, diagonals on
  odd). A sun that grew would read as a different object rather than as the
  same one later in the day.
- **Sunrise is free**: `SUN_DAWN` is placed low enough that `MOUNTAIN`, drawn
  after it, paints over its bottom rows. Half a disc for the cost of a
  coordinate.
- **The cloud** is one 16×5 puff blitted four times, overlapping. Each carries
  its own opaque interior, so a later one occludes the last and four of them
  make one bank.
- **The new cherry** blinks *in* three beats of four, not out, so what a reader
  catches is the crop coming back.

## The five vessels

Demitasse (6 rows), twin (6 each, on a spreader), mug (12), tall glass (13),
carafe (12). All centred under the flume, all filling up from `FILL_BOT`, all
following one set of conventions — opaque interior, base row inset a column
either side, and nothing inside the walls but the coffee — so a reader who has
learnt the mug has learnt all five. The twin straddles the trunk with a gap
exactly `STREAM_W` wide and gets a symmetrical two-armed fork, the same picture
of a dual spout the other two scenes draw.

---

## Iteration log

### Round 0 — first build
Terraces as **contour lines across the whole face** of a big white mass, three
of them, each with a two-row wash below it, plus rows of bushes drawn *inside*
the slope. Sun as a solid disc. Flume as an overhanging rock spout. Cup and
fill working from the first render.

### Round 1 — critique
Rendered all four phases at 3× and looked. Verdict: **the hillside reads as
three rows of decorative fencing, not as a mountain.**

1. Full-width contour lines + fence-like bush rows + wash bands = one texture,
   no silhouette. The staircase in the skyline was completely lost.
2. **The rain was invisible** — black dashes on a stippled slope.
3. The hero plant was invisible for the same reason: black bush inside a
   textured field.
4. A contour line at row 12 lined up exactly with the mug's rim, producing an
   accidental horizon straight across the screen.
5. The waterfall couldn't reach the cup: descending terraces put the last lip
   below every rim.

**Fixes:** reversed the terrace direction (see *Composition* above); threw away
all interior contour lines and interior bushes; made the slope white with a
hard outline and moved the wash to the two rows under each skyline step; moved
the bushes, the hero plant, the basket and the drying bed **on top of** the
terraces, silhouetted against sky; rewrote the sky as one weather slot.

### Round 2 — critique
Much better; the staircase, the rain and the cloud all read. Four things still
wrong:

1. **The near cliff read as a flagpole** — a one-pixel vertical line 21 rows
   tall with white on both sides. → Gave the hill a **near flank**: two more
   terrace steps dropping from the summit to the counter, so the silhouette is
   a peak with two flanks instead of a cut.
2. **The sun read as a boulder** — a solid black disc on a white hillside is
   indistinguishable from landscape. → Made it a **ring** with solid rays.
3. **The bush read as broccoli** — an outlined canopy whose berries touched the
   outline, so the whole thing lumped. → Redrew as a clean elliptical ring with
   three 2×2 berries well inside it, and split it into `PLANT_FULL` /
   `PLANT_BARE` differing *only* in cells that go interior→ink (there is a test
   for that).
4. **The drying bed merged with the terrace wall it stood on.** → Put it on
   legs.

Also: tightened the falling cherries from a four-row scatter to a tight drop
just above the basket rim; gave the flume a two-row plank so it stopped reading
as a stick.

### Round 3 — critique
1. **The waterfall did not read.** Two-on-two-off over eleven rows, five of them
   behind the cup wall, gave *one* visible dash between the chute and the rim.
   → Changed the whole scene's water to three-on-one-off (`wet`). This is the
   single biggest legibility win in the scene.
2. **The rainbow was a thicket.** Three arcs off a small circle, legs included,
   rasterised into a black tangle over the cup, tangled further with the flume
   and the steam. Tried: fewer arcs, bigger radius, clipping the legs, moving it
   right. → Settled on **two arcs off a much larger circle, clipped to the four
   rows that clear the flume**, with the steam moved below it. Now it reads as a
   rainbow at a glance.
3. Rain columns had drifted onto the terrace bushes (the skyline test caught
   it, not the eye). → Respaced.
4. The basket looked empty and pointless outside the harvest. → It now carries a
   settled solid row of fruit in the other three phases, and the shifting one
   only while picking.

### Round 4 — engineering pass
`clippy::large_stack_frames` (this crate denies it) fired on `draw` and
`weather` at ~1 KB. Five inlined copies of the blitter's locals is a stack
frame. → Pulled the standing scenery into one `#[inline(never)] fn hillside`
and the rain into `#[inline(never)] fn shower`. Clean.

---

### Round 5 — the gallery critique (`critique-round1.md`), i.e. the bake-off's round 2

Judged against the shipped scenes at 480x144 by someone who had not drawn it.
Verdict: **needs a round** — "superb gauge, but the pour stream punches a black
bar through the mug, and its scenery-wash is the biggest ghosting exposure;
doesn't depict coffee until the end." Ranked 4th of 5.

Three of its findings were treated as mandatory. Each is a defect with a
mechanism, not a preference, and each is now held by a test.

#### 1. The pour was drawn through the crockery

> *"Confirmed at 4x on `07-pouring-beat0-fill0.png`: a solid 2-art-px black bar
> crosses the mug's rim outline (breaking it) and continues as three detached
> black rectangles down the middle of an empty mug… the single worst-looking
> pixel in the five candidates."*

Correct, and the cause was one line: `fall` ran from the flume to
`Cup::landing`, i.e. to the *liquid's surface*, which for an empty mug is the
floor — eleven rows of dashes, five of them inside a closed white box. The same
line put the twin's two fork drops inside the two demitasses.

- `Cup::landing` is gone. `Cup::brim(x, w)` replaces it: the first row of the
  vessel's **own sprite** that stands under the pour, read out of the grid
  rather than tabulated, because the carafe's beak and the glass's leaf are
  exactly the two cases a table gets wrong. The fall stops one row above it, at
  every level including 0, in all five vessels.
- What the water does after that is drawn *on the coffee*, by the new `impact`:
  a **dent** — one or two art pixels of forced white punched back out of the
  meniscus, never more than a third of it — plus one drop thrown off each lip of
  the dent on the row above. The dent slides one column either side of the pour
  on alternate beats, so the arrival has a rhythm and it happens at the exact
  place a reader is already looking (the critique's own "within 40 px of the
  fill" rule). An **empty** cup gets nothing at all: there is no surface to dent
  and floating marks in a white box are the thing being fixed.
- New test, `the_pour_never_draws_inside_a_vessel_above_the_coffee`, over 5
  vessels x 4 beats x every fill. It rasterises into a 64x64 window of *device*
  pixels with last-write-wins (a new `Patch` target — `Recorder` counts ink and
  `Fingerprint` compares frames; neither can say "is there ink **here**") and
  asserts no cell the sprite marks interior, above the crown row, carries ink.
  Reintroducing the old `stop` makes it fail; that was checked before it was
  kept.
- **Evidence:** `frames/15-pouring-mug-detail-fill0.png` and
  `frames/16-pouring-mug-detail-fill55.png`, the same crop as the critique's,
  and `frames/11-vessel-twin-fork.png` for the fork.

The fix cost the waterfall its length — the visible fall went from eleven rows
to four, which would have undone round 3's biggest win. So the **summit was
raised two rows** (skyline 4 -> 2, `FLUME_Y` 5 -> 3, `CHANNEL` and `STREAM_TOP`
with it, and the summit spill lengthened to match): the flume now leaves higher
and there are eight rows of open air over the mug's rim, six of them clear of
the plank. The peak is also simply a better mountain for it.

#### 2. The hillside's shade-wash — the ghosting exposure

> *"The quarter-wash bands under each terrace are a sparse dot lattice spanning
> ~300 screen px… under DU at 1 Hz, a low-density dot field over that area is
> exactly the pattern that retains… It is also the only place in the gallery
> where a wash is used as scenery rather than as data."*

Both halves granted. Traded for outline work, as asked:

- `gen_mountain.py` no longer emits `-` at all. Each flat wide enough to carry
  one gets a **lip**: a single solid contour two rows under its skyline,
  springing from the riser at its uphill end and stopping dead where the flat
  does, with a row of white between. Four lips. It draws the terrace as an
  *edge* — the thing that reads at kitchen distance — for about a twentieth of
  the ink, and it is whole art pixels, not a sub-cell lattice, so DU has nothing
  fine to retain.
- The **summit gets no lip**, and that is not an omission: the irrigation
  channel is cut along the row a lip would sit beside, and a line under a line
  with running water between them is a three-row black bar with the water
  invisible inside it. Rendered, seen, fixed. The summit's second line *is* the
  channel — and the flat's own edge above it now gives the channel two banks, so
  it reads as a cut channel rather than as a dashed line drawn on a slope.
- The critique's cross-cutting note ("beware the second grey object") caught a
  second one nobody had flagged: every cup carried a **one-column quarter wash**
  down the inside of its far wall. A wash one cell wide is four lit device
  pixels — dirt, not a tone — and this crate's own rule already forbade it. Gone;
  the column is liquid now, so **every vessel is one column wider** and the
  gauge got bigger while the stage got cleaner.
- `only_the_hillside_and_the_coffee_are_washed` is renamed
  `only_the_coffee_is_washed` and strengthened: it now runs `is_solid` over
  *every* sprite in the module, `MOUNTAIN` and all five vessels included, and
  separately counts the four terrace lips so the trade cannot be quietly undone
  in either direction.
- **Evidence:** `frames/01-grinding-beat0-fill0.png` against the round-1 file —
  the mug is the only halftone left anywhere on the stage.

#### 3. No coffee until the end

> *"There is no grinder, no machine, no bean — `01` could be a hiking screen."*

Three roasted **beans on the counter**, right of every vessel, in every phase.
5x4 each, outlined white with the crease down the middle — the crease is the
whole sprite, since an oval this size is a pebble or a bread roll without it —
stacked two-and-one. They cost nothing per beat, they fill the dead strip of
counter the critique's motion note complained about, and they put the picture's
subject a few art pixels from its number. The scene now reads as a provenance
from frame one: the crop on the hill, the beans on the counter, the drink
between them.

The critique's own suggestion here — tip the basket into the flume head — was
tried on paper and dropped: the basket is at x=45 and the flume head at x=78,
thirty columns and two terraces apart, so the "cause" would have been a thing
happening nowhere near its effect.

#### What was looked at and not changed

- **The sun reading as an eye** (finding 6). The fix asked for — fill the centre
  solid, keep the rays — was drawn and rendered. At noon and at the celebration
  it is an improvement. At **dawn** it is not: `SUN_DAWN` sits behind the low
  terrace so that `MOUNTAIN` clips it into a sunrise, and a solid disc there is
  a black mound merging with the terrace's two bushes — round 2's "the sun read
  as a boulder", straight back. Lowering it to (6, 16) so only its crown clears
  the ridge was tried too and lands in the same bushes. Reverted to the ring,
  with the render kept as the reason.
- **"Three of four phases barely move"** (finding 3) and **the twin's
  composition** (finding 6) are real and are the next round's, not this one's.
  The twin does at least no longer draw two bars into its two cups.

#### Result

`cargo test -p coffee-screens --features fixtures` — **57 passed, 0 failed**, 15
of them this scene's (14 kept, `only_the_coffee_is_washed` renamed and widened,
`the_pour_never_draws_inside_a_vessel_above_the_coffee` added).
`cargo test -p coffee-preview` — 7 passed, including the window-versus-full-frame
equality that keeps the one remaining wash honest. `cargo clippy -p
coffee-screens --all-targets --features fixtures` clean; `rustfmt` clean.
Frames and GIF in `frames/` are all re-rendered from this build.

### Round 6 — the verification round (`critique-round2.md`), the bake-off's round 3

Verdict **HOLD**. The two mandatory defects were confirmed fixed —
*"the worst pixel in the five candidates is gone"*, *"the batch's biggest
ghosting exposure is closed"* — but three of round 1's six items were still
declared undone, and the sun had become a regression:

> *"a thick **rectangular** ring with a hollow centre and four corner pips. It no
> longer reads as an eye — it reads as a film-strip or a battery icon, which is
> worse, and at thumbnail it is the second-loudest mark on the stage behind the
> mug while carrying no information."*

This round closes all four.

#### The sun (round-1 item 6) — fixed

The ring is gone. The disc is **5x5 with its corners cut**, solid, inside a 9x9
sprite whose four detached rays swap between cardinals and diagonals on beat
parity. Round, no hollow, no corners.

The reason it had been a ring was the *dawn* position: `SUN_DAWN` sat behind the
low terrace so [`MOUNTAIN`] would clip it into a sunrise, and a solid disc there
was a black mound. Rendered at three heights — (6,14), (6,15), (6,16) — it was a
mound at all of them, and at two of them the terrace's own bushes ate its side
rays. So the *placement* was the bug, not the fill: dawn is now open sky at
(4,10) and noon at (6,1), nine rows apart, which is a morning moving rather than
a coordinate trick. "Sunrise is free" was a good line and a bad picture.

#### A coffee cause (round-1 item 4) — taken

> *"being static they add a prop, not a story… `01` is still a hiking screen with
> a mug in it."*

Two changes.

**The [`HOPPER`]**: an open bin of crop, 11x4, standing on the summit at the head
of the channel, with a dashed row of fruit in it — the picking basket's own
idiom, because loose fruit is what it is. It is in **every phase**, which the
beans were and the harvest was not, and it puts the crop and the chute in one
picture: the flume now has something to be carrying. It is a *store*, not a
gauge — the fruit never runs down, because a container that empties over a brew
is exactly the second gauge the gallery's third law forbids.

Getting there cost four renders. On the flume head (9x4, a funnel) it piled the
neck, the channel and a two-row plank into four dense rows and read as a black
slab. As a small closed funnel on the summit it read as a lump. Cherries riding
the channel two at a time were drawn, rendered and deleted: at the summit the
channel sits one row under the skyline, so a 2x2 berry merges with both. The
version that reads is the widest and simplest one — an open crate with rim posts
and fruit showing over the edge. Evidence: `frames/17-summit-hopper-detail.png`.

Paying for it: the summit came **down one row** (skyline 2 → 4, `FLUME_Y` 3 → 5)
to give the bin four rows of headroom. The waterfall keeps six rows of open air
over the mug's rim, which is still the length round 3 fought for.

**The [`BEAN`]**: the critique was right that 5x4 was not a bean —
*"they read as barrels, coins or cotton reels"*. The error was orientation as
much as size: the crease on a coffee bean runs the **long** axis, and mine ran
across it, so the oval read as two lobes — a bowtie. It is now **one** bean,
11x7, lying down, with a horizontal fissure that stops clear of both ends.
Evidence: `frames/18-counter-bean-detail.png`.

#### The twin (round-1 item 5) — taken, differently

> *"still puts two small cups in the bottom-right against the cliff base… under a
> crowded fork arch."*

The suggestion was "move the fork left to x≈70". That half is declined and stays
declined: every vessel on this counter is centred under `STREAM_X`, the chute
does not move, and moving *one* product off the axis would mean drawing a second
chute for it. The other half — *cut the cliff base back* — is taken, and it was
the half that mattered:

- The hillside's bottom flank step is **gone**. `MOUNTAIN` is 81 columns wide
  now instead of 84, ending at column 80 in a two-step silhouette (summit → one
  flank → counter), so every vessel gets three columns of white counter between
  the cliff and its wall. The mug never needed it; the demitasse, which is only
  as tall as the ledge that used to abut it, did.
- The stepped fork is one **spreader bar**: `FORK_BAR`, ten columns at row 14,
  with the trunk into the middle of it and one leg down each end. Four marks
  became one shape. Evidence: `frames/11-vessel-twin-fork.png`.

#### Export consistency — taken

Round 1 asked for one export convention across the batch and round 2 noted
`mountain` was now the only scene still exporting the stage alone. `frames/` is
the **whole 480x280 screen at 3x** now, matching `beans`; the 6x stage view is
kept as one frame (`14-`) and the two mug crops the critique itself asked for
(`15-`, `16-`) plus the two new detail crops.

#### Still open, deliberately

**Per-beat life on the landform** (round-2 fix 3, "PARTIAL"). The landform is
identical in every phase by design — it is the same hill all morning — and what
moves is the weather, the sun, the crop and the cup. Making the *hill* move
would be making it a different hill. The honest fix would be a bird crossing the
sky on a lattice, which is round-1 item 3's other half and is not in this
round's brief; noted for whoever takes it.

#### Result

`cargo test -p coffee-screens --features fixtures` — **57 passed, 0 failed**, 15
this scene's; the new `nothing_on_the_hillside_stands_in_mid_air` row pins the
hopper to the summit's own skyline the way the bush and the bed are pinned, and
`the_forks_two_arms_land_in_the_two_cups` now checks the spreader is centred on
the trunk's axis and long enough to carry both legs.
`cargo test -p coffee-preview` — 7 passed.
`cargo clippy -p coffee-screens --all-targets --features fixtures` clean;
`rustfmt` clean.

## Tests

`cargo test -p coffee-screens --features fixtures` — **57 passed, 0 failed**
(15 of them this scene's). `cargo test -p coffee-preview` — 7 passed, including
the render suite's assertion that the stage draws identical pixels through the
partial window and through a full frame, which is what keeps the washes honest.
`cargo clippy -p coffee-screens --all-targets --features fixtures` clean;
`rustfmt` clean. (A whole-workspace clippy fails in `drivers/epd3in7` on
`large_stack_frames`, which predates this scene and is untouched by it.)

This scene's tests:

| test | what it pins |
|---|---|
| `every_sprite_is_the_rectangle_it_was_drawn_as` | 24 sprites, exact dimensions and alphabet |
| `the_two_bushes_are_the_same_bush_with_and_without_fruit` | picking the bush changes fruit, never silhouette |
| `nothing_that_changes_between_beats_is_washed` | the DU-ghosting rule over every swapped sprite |
| `only_the_coffee_is_washed` | …and over every sprite that *isn't*, hillside and crockery included: one halftone on the stage, and it is the data. Plus the four terrace lips the hillside's wash was traded for |
| `the_pour_never_draws_inside_a_vessel_above_the_coffee` | round 5's defect: no ink in a closed vessel above the crown row, 5 vessels x 4 beats x every fill, by device pixel |
| `nothing_on_the_hillside_stands_in_mid_air` | bush, basket, bed and hopper base rows against `MOUNTAIN`'s own skyline |
| `the_rain_and_the_spills_stop_where_the_hillside_starts` | rain lands on the slope, spills land on the flat below |
| `the_water_runs_from_the_terrace_channel_into_the_cup_without_a_gap` | every join of channel → flume → fall |
| `every_vessel_holds_exactly_its_fill_units` | crockery geometry read off the sprites |
| `the_flume_pours_into_the_middle_of_whatever_is_under_it` | centred to within half a column, all five vessels |
| `the_forks_two_arms_land_in_the_two_cups` | twin symmetry about the trunk; the spreader centred, long enough for both legs, clear of both cups |
| `nothing_leaves_the_stage_…` | 5 vessels × 4 phases × 8 beats × every fill |
| `a_beat_past_the_cycle_is_the_same_frame_…` | beat stability, by **pixel fingerprint** |
| `the_progress_number_reaches_nothing` | `Fill::progress` is invisible — the honesty rule with teeth |
| `a_fill_beyond_the_cup_is_clamped_rather_than_spilt` | |
| `every_vessel_fills_as_the_volume_rises` | strictly monotonic, one row at a time |
| `each_phase_draws_a_different_hillside` | all six phase pairs differ, on every beat, by fingerprint |

### One change outside the scene

`mod.rs`'s `the_gallery_rotates_with_the_millisecond_a_brew_started_on` had
`Uptime::from_millis(1_000_000 + index)` hard-coded, which only lands on the
right residue when `Scene::COUNT` divides 1 000 000 — true for a two-scene
gallery, false for three. Changed to `1_000 * Scene::COUNT + index`, which is
what the surrounding comment already claims the test is doing.

## Files

- `scene.rs` — the module, as it would land at
  `coffee-screens/src/brewing/scenes/mountain.rs`
- `gen_mountain.py` — the generator for `MOUNTAIN` and `RAINBOW` (provenance,
  not a build step)
- `frames/` — 18 stills. `01`–`13` are the **whole 480×280 screen at 3×**, the
  batch's shared convention; `14` is the stage alone at 6×; `15`–`18` are 6×
  detail crops (the critique's own mug crop at fill 0 and 55, the summit hopper,
  the counter bean). Plus `mountain-brew.gif`, one whole brew at roughly the rate
  it happens