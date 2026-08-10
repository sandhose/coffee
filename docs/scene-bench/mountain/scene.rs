//! From the mountain: where the coffee came from, in the time it takes to make
//! one.
//!
//! A landscape rather than a character. Two thirds of the stage is one
//! hillside, drawn as a staircase of terraces *climbing* left to right until it
//! stands over the counter, and a split-bamboo flume runs off its summit and out
//! above whatever the machine is making. That direction is the composition's
//! one hard constraint and not a stylistic choice: a chute takes water off high
//! ground, and every cup on this counter has its rim halfway up the stage, so
//! the far end of the farm is the low end and the near end is the tall one.
//!
//! The four phases of a brew are four hours of that hillside's day:
//!
//! | phase | the hillside |
//! |---|---|
//! | grinding | first light behind the low terraces; the bush drops its cherries into the picking basket |
//! | heating | the sun is up; the crop shimmers on the drying bed |
//! | pouring | cloud over the ridge, rain on the terraces, water spilling off each lip, the channel running and the flume pouring |
//! | enjoy | it clears to a rainbow over the cup, birds, steam — and the bush, picked bare three phases ago, sets a new cherry |
//!
//! # The one honest number
//!
//! The level in the cup is [`Fill::volume`] and nothing else. Everything else
//! here cycles with the beat and asserts only that the board is still watching:
//! the falling cherries, the rain, the gaps travelling down the channel and the
//! waterfall, the shimmer, the birds. There is no second signal — the channel is
//! *not* a pipe filling up, it is water moving, and the basket is a fixed row of
//! fruit with holes shifting through it rather than a heap that grows — so
//! [`Fill::progress`] is ignored exactly as it is in `clawd`, and
//! [`Scene::measured_fill`](super::Scene::measured_fill) hands this scene a zero
//! rather than a number it would have to find somewhere dishonest to put.
//!
//! # Why the hillside is white
//!
//! A landscape is mostly large flat area, which is the one thing the two washes
//! exist for — and the one thing that makes them dangerous, because this stage
//! repaints through DU. So the rule here is the one the shipped scenes keep and
//! the whole gallery is judged against: **there is one half-tone on the stage
//! and it is the coffee.** Not one per object that holds something, not one for
//! the landscape — one. [`only_the_coffee_is_washed`] asserts it over every
//! sprite in the file, and there is nothing left for it to make an exception
//! for.
//!
//! Two things paid for that. The hillside used to carry a quarter wash in the
//! two rows under each terrace's lip: sixty art pixels wide and eight deep, the
//! largest field of dither anywhere in the gallery, and a low-density lattice
//! over that area is precisely the pattern a DU refresh retains and furs up
//! after a few cycles. It is a **line** now — one solid contour two rows under
//! each flat, springing from the riser at its uphill end and stopping dead
//! where the flat does — which draws the same terrace as an edge rather than as
//! a tone, and costs a twentieth of the ink. The crockery gave up a one-column
//! wash down the inside of its far wall for the same reason and a second one:
//! a wash one cell wide is not a tone at all, it is four lit device pixels, and
//! it was sitting inside the very box whose grey is the reading.
//!
//! The slope is therefore white inside a hard outline, which is not taste
//! either. A first pass shaded the whole face and hung terrace lines across it;
//! black rain falling over that is black on grey, and at the panel's pitch from
//! across a kitchen that is no rain at all. What carries the reading is the
//! *skyline*: the staircase, the second contour under each step, and the things
//! standing on it in silhouette.
//!
//! # Where the coffee is
//!
//! A hillside is not self-evidently a coffee hillside, and this scene spent two
//! rounds being a landscape that turned out to have been about coffee only once
//! the cup filled. Four things say it now, in every phase, before a single drop
//! is poured:
//!
//! - the bush is in fruit, and is picked into a basket while the grinder runs;
//! - the crop dries on a bed on the terrace below it;
//! - a [`HOPPER`] of it stands at the head of the channel on the summit, so the
//!   chute has something to carry and the water in it has a reason to arrive as
//!   coffee;
//! - and one roasted [`BEAN`], big enough to show its fissure, lies on the
//!   counter beside the cup.
//!
//! The picture is a provenance, read left to right: the crop on the hill, the
//! store at the top of the chute, the bean on the counter, the drink between
//! them.
//!
//! # Provenance
//!
//! [`MOUNTAIN`] and [`RAINBOW`] are the output of `gen_mountain.py` — a skyline
//! function, an edge detector and a circle — pasted in below the sentinel line
//! the way `scripts/sprite_port.mjs` feeds `clawd`. Everything else was drawn by
//! hand on the grid. The tests read the skyline back out of [`MOUNTAIN`] rather
//! than restating it, so a regenerated hillside cannot leave the bush hovering.

use coffee_core::brew::Phase;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;
use epd_ui::ToneColor;

use super::{ART_W, Canvas, Fill, Vessel};

// -- layout, in art pixels ---------------------------------------------------
//
// Placed by eye against sprites of exactly these sizes. The three that hold
// the picture together are GROUND_Y (everything stands on it), STREAM_X (the
// flume's lip, which every vessel is centred under) and FILL_BOT (the row all
// five vessels fill up from).

/// The counter every part of this diorama stands on, and the speckled row of
/// shadow under it.
const GROUND_Y: i32 = 26;

/// The lowest row liquid can occupy, in any of the five vessels.
///
/// One number for all of them, because they all stand on the same counter: a
/// vessel's base is the row above [`GROUND_Y`] and the liquid sits one row
/// inside that.
const FILL_BOT: i32 = GROUND_Y - 2;

/// The column the flume's lip spills down, two art pixels wide.
///
/// Every vessel in [`CUPS`] is centred on `STREAM_X + 0.5`, which is why this
/// constant is the one thing the crockery is placed against rather than the
/// other way round.
const STREAM_X: i32 = 91;
/// How wide the pour is. See [`STREAM_X`].
const STREAM_W: i32 = 2;
/// The row the pour starts falling on: past the end of the flume's floor.
const STREAM_TOP: i32 = 6;

/// The flume's top-left. It leaves the hillside at the top of the near cliff —
/// the whole reason the terraces climb *towards* the counter rather than away
/// from it, because a chute takes water off high ground and every cup on this
/// counter has its rim halfway up the stage.
const FLUME_X: i32 = 78;
/// See [`FLUME_X`].
const FLUME_Y: i32 = 5;

/// The hero bush's top-left. It stands on a terrace flat rather than in the
/// slope, so its silhouette is against sky: the hillside's interior is white,
/// and a black bush drawn inside it would be a bush nobody sees.
const PLANT_X: i32 = 32;
/// See [`PLANT_X`].
const PLANT_Y: i32 = 2;

/// The picking basket, on the same flat, beside the bush.
const BASKET_X: i32 = 45;
/// See [`BASKET_X`].
const BASKET_Y: i32 = 8;
/// The basket's interior: where the cherries pile, and how wide.
const BASKET_FILL: (i32, i32, i32) = (BASKET_X + 1, BASKET_Y + 2, 5);

/// The drying bed, on the terrace below the bush's.
const BED_X: i32 = 19;
/// See [`BED_X`].
const BED_Y: i32 = 13;

/// Where a picked cherry falls: its column, and the two rows it alternates
/// between.
///
/// Two rows rather than a trajectory, for the same reason Clawd's beans hop
/// between two: at four frames a cycle a fall is a rhythm, not a simulation,
/// and a whole art pixel of travel is four on the glass.
const DROPS: [(i32, i32, i32); 3] = [(45, 4, 6), (48, 6, 4), (50, 5, 7)];

/// Where the celebration's new cherry sets, on the bush's lowest branch.
const NEW_CHERRY: (i32, i32) = (PLANT_X + 8, PLANT_Y + 4);

/// The heat shimmer over the drying bed: three columns, above the beans.
const SHIMMER: [(i32, i32); 3] = [(19, 8), (23, 8), (27, 8)];

/// Where the sun stands in each of the three fair phases: low over the low
/// terraces while the crop is picked, high in the sky for the other two.
///
/// Nine rows of travel between them, which is what says the morning moved.
/// Nothing else about the disc changes: a sun that grew or shrank would read as
/// a different object rather than as the same one later in the day.
///
/// Grinding used to put it *behind* the ridge and let [`MOUNTAIN`] clip it into
/// a sunrise — half a disc for the cost of a coordinate, and the whole reason
/// the disc was a hollow ring. Rendered honestly it was a mound with a speck
/// over it, sitting between two bushes that ate its side rays. Both positions
/// are open sky now, and the disc could go solid and round because of it.
const SUN_DAWN: (i32, i32) = (4, 10);
/// See [`SUN_DAWN`].
const SUN_NOON: (i32, i32) = (6, 1);

/// The four puffs one overcast sky is made of, left to right.
///
/// One sprite blitted four times rather than one 60-wide cloud: the puffs
/// overlap, each carries its own `o` interior, and a later one occludes the
/// last — which is the whole trick that makes a bank of cloud out of 16x5.
const PUFFS: [(i32, i32); 4] = [(4, 0), (18, 0), (32, 0), (46, 0)];

/// Where the rain comes down: `(column, first row, last row)`.
///
/// Eight columns under the cloud, each stopping on the terrace it lands on
/// rather than at some shared row — rain drawn *inside* the hillside is rain
/// that has already fallen, and rain carried on past it is rain falling in the
/// kitchen. The columns are unevenly spaced and their dashes are offset from
/// one another, so a shower reads as a shower rather than as a comb.
const RAIN: [(i32, i32, i32); 8] = [
    (4, 5, 19),
    (10, 5, 19),
    (21, 5, 15),
    (27, 5, 15),
    (35, 5, 11),
    (46, 5, 11),
    (52, 5, 7),
    (57, 5, 7),
];

/// Where water spills off a terrace's lip after that rain: `(column, first
/// row, rows)`, two art pixels wide.
///
/// One at each riser, falling from the flat it leaves onto the flat below —
/// which is *down and to the left*, because that is the way this hillside
/// steps. They are twice the width of a rain column so that the two are never
/// the same mark.
const SPILLS: [(i32, i32, i32); 3] = [(16, 16, 4), (30, 12, 4), (62, 4, 4)];

/// How wide a spill is: twice a rain column, so the two are never the same
/// mark. See [`SPILLS`].
const SPILL_W: i32 = 2;

/// The rows a rain column's dashes repeat on: two wet, three dry.
///
/// Five rather than the water's [`DASH`] of four, so that the shower and the
/// waterfall are not beating the same time — two rhythms on one screen read as
/// weather, one rhythm reads as a machine.
const RAIN_PERIOD: i32 = 5;

/// The irrigation channel, in path order: the water's way down the terraces.
///
/// Each entry is a run of the channel — `(x, y, length, vertical)` — cut one
/// row *inside* the skyline it follows, because a channel drawn on the ridge
/// line itself is a black dash on a black line. The runs alternate: right along
/// a terrace, down the wall to the next, right along that one, and out onto the
/// flume. Their dashes travel with the beat on one lattice (see [`channel`]),
/// so the water reads as moving rather than as a dotted line that blinks.
const CHANNEL: (i32, i32, i32) = (64, 5, 29);

/// The three beans on the counter: two on the boards and one resting in the
/// notch between them.
///
/// They stand to the right of every vessel — the strip of counter no cup, beak
/// or handle reaches — which puts them a few art pixels from the level a reader
/// is looking at and gives the empty third of the stage something to do. They
/// never move and never change: the scene's *subject* is the coffee, and this
/// is the one piece of it that is on the counter rather than three years and a
/// mountain away.
const BEANS: [(i32, i32); 1] = [(105, 19)];

/// Where the celebration's birds are, out over the counter.
const BIRDS: [(i32, i32); 2] = [(50, 1), (58, 3)];

/// The rainbow's top-left. See [`RAINBOW`], which is generated against these.
const RAINBOW_X: i32 = 80;
/// See [`RAINBOW_X`].
const RAINBOW_Y: i32 = 1;

// -- what is standing on the counter -----------------------------------------

/// One vessel as this counter places it.
///
/// The same record `clawd` keeps, and for the same reason: everything below —
/// the pour, the splash, the steam — is written against a [`Cup`] and never
/// asks which product wanted it.
#[derive(Clone, Copy)]
struct Cup {
    /// The box itself.
    grid: &'static [&'static str],
    /// Where its top-left art pixel sits.
    x: i32,
    /// See [`Cup::x`].
    y: i32,
    /// The liquid's left edge, inset one column inside the wall.
    fill_x: i32,
    /// The liquid's width, inside those walls.
    fill_w: i32,
    /// How many rows of liquid it holds: this vessel's `Fill` unit.
    units: u16,
}

impl Cup {
    /// The row the liquid's meniscus sits on when it is `rows` deep.
    const fn surface(self, rows: i32) -> i32 {
        FILL_BOT - rows + 1
    }

    /// The first row of this vessel's own drawing that a pour coming down
    /// columns `x..x + w` runs into — its rim, or the beak or leaf standing
    /// over it.
    ///
    /// The pour stops one row above whatever this returns and never goes on.
    /// Round 1 ran it down to the liquid's surface instead, and what that drew
    /// was a two-pixel bar across the rim outline and three loose blocks down
    /// the middle of an empty mug: a crack in the crockery, or grit in it. A
    /// vessel is a closed silhouette, the water goes in over its edge, and what
    /// happens after that is [`impact`]'s to draw — on the coffee, where a
    /// reader is already looking.
    ///
    /// Read out of the sprite rather than from a per-vessel constant, because
    /// the two vessels whose top row is *not* their rim — the carafe wears a
    /// beak, the glass a leaf — are exactly the two a constant would get wrong.
    fn brim(self, x: i32, w: i32) -> i32 {
        for (row, line) in self.grid.iter().enumerate() {
            for column in x..x + w {
                let at = usize::try_from(column - self.x).unwrap_or(usize::MAX);
                if line.as_bytes().get(at).is_some_and(|cell| *cell != b'.') {
                    return self.y + i32::try_from(row).unwrap_or(0);
                }
            }
        }
        FILL_BOT + 1
    }
}

/// What each product is served in, and where it stands, in [`Vessel::ALL`]'s
/// order.
///
/// A `static` rather than a `match` that builds one, for the reason every table
/// in this module is: a record assembled on the stack is a stack frame the
/// crate lints against, and a table in flash is a pointer and an index.
///
/// Every one of them is centred under [`STREAM_X`], because the flume does not
/// move: what a product changes is the silhouette and how many rows of coffee
/// fit under its rim, never where the water lands.
static CUPS: [(Cup, Option<Cup>); Vessel::ALL.len()] = [
    // Demitasse.
    (
        Cup {
            grid: CUP_SMALL,
            x: 89,
            y: 18,
            fill_x: 90,
            fill_w: 5,
            units: DEMITASSE_UNITS,
        },
        None,
    ),
    // Twin: two of the same cup straddling the pour, with the gap between them
    // exactly the two columns it comes down (see [`FORK_ARMS`]).
    (
        Cup {
            grid: CUP_TWIN,
            x: 84,
            y: 18,
            fill_x: 85,
            fill_w: 5,
            units: DEMITASSE_UNITS,
        },
        Some(Cup {
            grid: CUP_TWIN,
            x: 93,
            y: 18,
            fill_x: 94,
            fill_w: 5,
            units: DEMITASSE_UNITS,
        }),
    ),
    // Mug.
    (
        Cup {
            grid: CUP_MUG,
            x: 84,
            y: 12,
            fill_x: 85,
            fill_w: 15,
            units: MUG_UNITS,
        },
        None,
    ),
    // Tall glass.
    (
        Cup {
            grid: TALL_GLASS,
            x: 88,
            y: 9,
            fill_x: 89,
            fill_w: 7,
            units: GLASS_UNITS,
        },
        None,
    ),
    // Carafe.
    (
        Cup {
            grid: CARAFE,
            x: 84,
            y: 10,
            fill_x: 85,
            fill_w: 15,
            units: CARAFE_UNITS,
        },
        None,
    ),
];

/// Rows of coffee in an espresso cup, and so in each half of the twin.
const DEMITASSE_UNITS: u16 = 6;
/// Rows of coffee in the mug.
const MUG_UNITS: u16 = 12;
/// Rows of water in the tall glass, whose rim is the highest under the flume.
const GLASS_UNITS: u16 = 13;
/// Rows of coffee in the carafe: a row shallower than the glass, because it
/// wears a beak where the glass wears only a leaf.
const CARAFE_UNITS: u16 = 12;

/// What `vessel` is served in.
fn cups(vessel: Vessel) -> (Cup, Option<Cup>) {
    CUPS[vessel.index()]
}

/// How many rows of liquid this scene's `vessel` holds: its `Fill` unit.
///
/// The mug's twelve is the one to read the others against — twelve rows is what
/// makes [`units_of`](super::units_of) move the level for every decile of a
/// brew, and a demitasse is coarser than that because a demitasse is smaller.
pub(crate) const fn volume_units(vessel: Vessel) -> u16 {
    match vessel {
        Vessel::Demitasse | Vessel::Twin => DEMITASSE_UNITS,
        Vessel::Mug => MUG_UNITS,
        Vessel::TallGlass => GLASS_UNITS,
        Vessel::Carafe => CARAFE_UNITS,
    }
}

/// The twin's spreader: `(left column, row, width)`, centred on the trunk.
///
/// One solid bar rather than round 2's two stepped pairs. The staircase was
/// read as "a crowded fork arch" and it was: four separate marks, a trunk and
/// two drops inside a dozen art pixels. A bar with a stem into it and a leg out
/// of each end is one shape, and one shape is what reads at this size. Static
/// across beats — only the dashes travelling down the legs move — because a
/// fork that flickered would look like a fault.
const FORK_BAR: (i32, i32, i32) = (87, 14, 10);
/// The column the left cup's drop comes down. See [`FORK_ARMS`].
const FORK_DROP_L: i32 = 87;
/// The column the right cup's drop comes down. See [`FORK_ARMS`].
const FORK_DROP_R: i32 = 96;
/// How wide a fork's drop is: half the trunk, because half the pour goes down
/// it.
const FORK_DROP_W: i32 = 1;

/// How far the dent the pour makes in the coffee's surface travels either side
/// of the column it comes down, per beat.
///
/// See [`impact`]: the pour is drawn *outside* the crockery, so what says the
/// water is arriving is what it is doing to the liquid, and a dent that stood
/// still would say nothing.
const DENT_DRIFT: i32 = 1;

/// The widest that dent may be — and never more than a third of a meniscus, so
/// the line whose height a person reads survives being landed in.
const DENT_MAX_W: i32 = STREAM_W;

/// Where the celebration's steam rises, per vessel.
///
/// Placed against each rim by hand rather than derived from it, and placed
/// *clear of the flume*: a wisp drawn through the chute would be steam behind a
/// plank.
const fn steam_of(vessel: Vessel) -> &'static [(i32, i32)] {
    match vessel {
        Vessel::Mug => &[(92, 8), (98, 8)],
        Vessel::Demitasse => &[(92, 13), (97, 12)],
        Vessel::Twin => &[(85, 13), (94, 13)],
        Vessel::TallGlass => &[(93, 7), (99, 7)],
        Vessel::Carafe => &[(92, 8), (98, 8)],
    }
}

// -- the scene ---------------------------------------------------------------

/// Paint the hillside into `area`.
///
/// `beat` is the brewing screen's own four-beat cycle, taken modulo 4 here so a
/// caller can hand over a free-running tick. `vessel` is what the machine said
/// it was making, as a shape; `fill` is read for its
/// [`volume`](Fill::volume) alone, in that vessel's own rows.
///
/// The order below is the scene's depth, and it is load-bearing twice over. The
/// sky goes down first so that [`MOUNTAIN`]'s opaque interior cuts the sun off
/// at the ridge and takes the rainbow's foot with it; the cups go down late so
/// that they stand in *front* of the hillside rather than in it.
#[inline(never)]
pub(crate) fn draw<D>(
    target: &mut D,
    area: Rectangle,
    phase: Phase,
    beat: u32,
    vessel: Vessel,
    fill: Fill,
) where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let canvas = Canvas::fit(area);
    let beat = i32::try_from(beat % 4).unwrap_or(0);

    counter(target, canvas);
    sky(target, canvas, phase, beat);
    hillside(target, canvas, phase);

    match phase {
        Phase::Grinding => harvest(target, canvas, beat),
        Phase::Heating => drying(target, canvas, beat),
        Phase::Pouring => weather(target, canvas, beat),
        Phase::Finishing => celebrating(target, canvas, beat),
    }

    let (left, right) = cups(vessel);
    let rows = i32::from(fill.volume.min(left.units));
    vessel_at(target, canvas, left, rows);
    if let Some(right) = right {
        vessel_at(target, canvas, right, rows);
    }

    match phase {
        Phase::Pouring => pour(target, canvas, beat, left, right, rows),
        Phase::Finishing => steaming(target, canvas, beat, steam_of(vessel)),
        Phase::Grinding | Phase::Heating => {}
    }
}

/// The farm itself: the hillside, the chute, and the three things standing on
/// the terraces.
///
/// Its own frame rather than five blits in [`draw`], which is the discipline
/// [`epd_ui`] asks of everything that draws in a loop and which this crate
/// keeps a lint on: five inlined copies of the blitter's locals is a stack
/// frame, and a board with 128 KB of heap left after the coexistence stack has
/// no interest in one.
#[inline(never)]
fn hillside<D>(target: &mut D, canvas: Canvas, phase: Phase)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, MOUNTAIN, 0, 0);
    canvas.blit(target, FLUME, FLUME_X, FLUME_Y);
    canvas.blit(target, HOPPER, HOPPER_X, HOPPER_Y);
    let (crop_x, crop_y, crop_w) = HOPPER_CROP;
    let mut berry = 0;
    while berry < crop_w {
        canvas.fill(target, crop_x + berry, crop_y, 1, 1);
        berry += 2;
    }
    canvas.blit(target, DRY_BED, BED_X, BED_Y);
    canvas.blit(target, BASKET, BASKET_X, BASKET_Y);
    // The bush is picked bare through the middle of the brew and sets again at
    // the end, which is the one piece of the story told by the *phase* rather
    // than by the beat.
    let bush = match phase {
        Phase::Grinding => PLANT_FULL,
        Phase::Heating | Phase::Pouring | Phase::Finishing => PLANT_BARE,
    };
    canvas.blit(target, bush, PLANT_X, PLANT_Y);

    // What is in the basket. Settled and solid once the picking is over, and
    // shifting under falling fruit while it is going on — which is `harvest`'s
    // job, so this stays out of its way. Neither is a level: the row is the
    // same row at the first second of a brew and at the fortieth.
    let (x, y, width) = BASKET_FILL;
    if phase != Phase::Grinding {
        canvas.fill(target, x, y, width, 1);
    }
}

/// The counter: a solid line with a dashed shadow under it, and the three
/// beans standing on it.
#[inline(never)]
fn counter<D>(target: &mut D, canvas: Canvas)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.fill(target, 0, GROUND_Y, ART_W, 1);
    let mut x = 1;
    while x < ART_W {
        canvas.fill(target, x, GROUND_Y + 1, 1, 1);
        x += 2;
    }
    for (x, y) in BEANS {
        canvas.blit(target, BEAN, x, y);
    }
}

/// The weather: whichever hour of the day this phase is.
///
/// Drawn before the hillside, so the sunrise is a whole disc placed behind a
/// ridge and the rainbow's legs go into the slope rather than across it.
#[inline(never)]
fn sky<D>(target: &mut D, canvas: Canvas, phase: Phase, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    // The disc never changes; the four rays swap between the cardinals and the
    // diagonals, which is a twinkle rather than a size change.
    let disc = if beat % 2 == 0 { SUN_A } else { SUN_B };
    let (x, y) = match phase {
        Phase::Grinding => SUN_DAWN,
        Phase::Heating | Phase::Finishing => SUN_NOON,
        Phase::Pouring => {
            for (x, y) in PUFFS {
                canvas.blit(target, CLOUD, x, y);
            }
            return;
        }
    };
    if phase == Phase::Finishing {
        canvas.blit(target, RAINBOW, RAINBOW_X, RAINBOW_Y);
    }
    canvas.blit(target, disc, x, y);
}

/// One vessel: its box, and the liquid in it.
///
/// The line on top of that liquid carries the reading — it is the edge whose
/// height a person measures, so it is as hard as the cup's own walls.
/// Everything below it is [`Canvas::wash`](super::Canvas::wash), because a
/// solid mug at a full fill is a black rectangle with a cup drawn round it. It
/// moves only when the volume does, which is the one kind of movement a wash is
/// allowed.
#[inline(never)]
fn vessel_at<D>(target: &mut D, canvas: Canvas, cup: Cup, rows: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, cup.grid, cup.x, cup.y);
    if rows > 0 {
        let surface = cup.surface(rows);
        canvas.fill(target, cup.fill_x, surface, cup.fill_w, 1);
        canvas.wash(target, cup.fill_x, surface + 1, cup.fill_w, rows - 1);
    }
}

/// Grinding, told as the harvest: cherries drop off the bush into the basket,
/// and what is already in the basket shifts as it settles.
#[inline(never)]
fn harvest<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    for (index, (x, high, low)) in DROPS.into_iter().enumerate() {
        let index = i32::try_from(index).unwrap_or(0);
        let y = if (beat + index) % 2 == 0 { high } else { low };
        canvas.blit(target, CHERRY, x, y);
    }

    // The pile is a dashed row whose gaps shift a pixel a beat — the same trick
    // Clawd's grounds drawer uses, and for the same reason: it is what makes a
    // heap of loose things look like a heap of loose things. It is emphatically
    // not a level, which is why it is a fixed row with holes moving through it
    // rather than a row that grows.
    let (x, y, width) = BASKET_FILL;
    for index in 0..width {
        if (index + beat) % 3 != 0 {
            canvas.fill(target, x + index, y, 1, 1);
        }
    }
}

/// Heating, told as the drying bed: shimmer coming off the beans.
///
/// The wisps swap frames *out of phase with one another* — one shows `A` while
/// the next shows `B` — because three columns of shimmer rising in lockstep
/// read as one wide shimmer.
#[inline(never)]
fn drying<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let (a, b) = if beat % 2 == 0 {
        (WISP_A, WISP_B)
    } else {
        (WISP_B, WISP_A)
    };
    for (index, (x, y)) in SHIMMER.into_iter().enumerate() {
        canvas.blit(target, if index % 2 == 0 { a } else { b }, x, y);
    }
}

/// Pouring, the half of it that happens on the hillside: rain on the terraces,
/// water spilling off their lips, and the channel running out to the flume.
#[inline(never)]
fn weather<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let phase = dash_phase(beat);
    shower(target, canvas, phase);

    for (x, top, rows) in SPILLS {
        fall(target, canvas, x, SPILL_W, top, top + rows - 1, phase);
    }

    // The channel along the summit and out over the chute: one run, keyed off
    // `x` with the pour's own phase, so the water arriving in the cup is
    // visibly the water that left the hillside.
    let (x, y, len) = CHANNEL;
    for step in 0..len {
        if wet(x + step, phase) {
            canvas.fill(target, x + step, y, 1, 1);
        }
    }
}

/// The rain itself.
///
/// Its own frame, like everything else here that draws in a loop.
#[inline(never)]
fn shower<D>(target: &mut D, canvas: Canvas, phase: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    for (index, (x, top, bot)) in RAIN.into_iter().enumerate() {
        // Each column's dashes start a row further on than the last, so a
        // shower is a shower rather than eight synchronised combs — and on a
        // period of five rather than the pour's four, so the rain and the
        // waterfall are not one metronome.
        let offset = phase + i32::try_from(index).unwrap_or(0);
        let mut y = top;
        while y <= bot {
            if (y + offset).rem_euclid(RAIN_PERIOD) < 2 {
                canvas.fill(target, x, y, 1, 1);
            }
            y += 1;
        }
    }
}

/// Pouring, the half of it that goes into the cup: the fall off the flume's
/// lip, and what it does when it gets there.
///
/// The fall stops one row above the vessel's own outline
/// ([`Cup::brim`]) — always, at every level including an empty cup — so the
/// crockery is never drawn through and the rim outline is never crossed. The
/// water arriving is told inside the cup by [`impact`] instead.
///
/// Two cups get a fork rather than two pours: the trunk comes down
/// [`STREAM_X`], [`FORK_ARMS`] steps outwards in two solid pairs, and a drop
/// falls into each. Both drops carry the trunk's own dash rhythm — one pour,
/// split — which is the honest picture of a dual spout.
#[inline(never)]
fn pour<D>(target: &mut D, canvas: Canvas, beat: i32, left: Cup, right: Option<Cup>, rows: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let phase = dash_phase(beat);

    let Some(right) = right else {
        let stop = left.brim(STREAM_X, STREAM_W) - 1;
        fall(target, canvas, STREAM_X, STREAM_W, STREAM_TOP, stop, phase);
        impact(target, canvas, beat, left, STREAM_X, rows);
        return;
    };

    let (bar_x, bar_y, bar_w) = FORK_BAR;
    fall(
        target,
        canvas,
        STREAM_X,
        STREAM_W,
        STREAM_TOP,
        bar_y - 1,
        phase,
    );
    canvas.fill(target, bar_x, bar_y, bar_w, 1);
    fork_drop(target, canvas, beat, left, FORK_DROP_L, rows, phase);
    fork_drop(target, canvas, beat, right, FORK_DROP_R, rows, phase);
}

/// One half of a fork: the drop down `x` into `cup`, and what it does to what
/// is already in there.
#[inline(never)]
fn fork_drop<D>(target: &mut D, canvas: Canvas, beat: i32, cup: Cup, x: i32, rows: i32, phase: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let from = FORK_BAR.1 + 1;
    let stop = cup.brim(x, FORK_DROP_W) - 1;
    fall(target, canvas, x, FORK_DROP_W, from, stop, phase);
    impact(target, canvas, beat, cup, x, rows);
}

/// Where the gaps in the water are this beat, on a period of [`DASH`].
///
/// Computed once per frame and handed to the channel, the terrace spills and
/// the pour alike, so the water leaving the hillside and the water arriving in
/// the cup are visibly the same water. Two steps a beat, which on a period of
/// four means the gap alternates between two positions: enough to read as
/// travel, and back where it started every second beat.
const fn dash_phase(beat: i32) -> i32 {
    if beat % 2 == 0 { 0 } else { 2 }
}

/// Whether the water is drawn at `along` this beat.
///
/// **Three on, one off** rather than Clawd's two and two. His pour has ten rows
/// of air to fall through and can afford to be half gaps; this one leaves a
/// chute five rows above a mug's rim, and at that length an even dash is not a
/// stream with something travelling down it — it is three squares hanging in
/// the air. The gap is what moves; the water is what stays.
const fn wet(along: i32, phase: i32) -> bool {
    (along + phase).rem_euclid(DASH) != 0
}

/// The period the water's gaps repeat on. See [`wet`].
const DASH: i32 = 4;

/// A dashed run of pour `w` wide down `x`, from `from` to `to`.
#[inline(never)]
fn fall<D>(target: &mut D, canvas: Canvas, x: i32, w: i32, from: i32, to: i32, phase: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let mut y = from;
    while y <= to {
        if wet(y, phase) {
            canvas.fill(target, x, y, w, 1);
        }
        y += 1;
    }
}

/// What the pour does once it is over the rim: a dent in the coffee's surface
/// and the two drops thrown off it, travelling from side to side with the beat.
///
/// This is the whole of what is drawn *inside* a vessel, and it is drawn on the
/// liquid rather than in the air above it. An empty cup gets nothing at all —
/// there is no surface to dent, and marks floating in a white box are the grit
/// round 1 was rightly pulled up for.
///
/// The dent is [`Tone::Paper`](epd_ui::Tone::Paper) punched back out of the
/// meniscus, which is why it can only ever be as wide as a third of it: the
/// meniscus is the edge whose height a person measures, and a bite out of it
/// has to read as a bite rather than as a break.
#[inline(never)]
fn impact<D>(target: &mut D, canvas: Canvas, beat: i32, cup: Cup, x: i32, rows: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    if rows <= 0 {
        return;
    }
    let surface = cup.surface(rows);
    let width = (cup.fill_w / 3).clamp(1, DENT_MAX_W);
    let drift = if beat % 2 == 0 {
        -DENT_DRIFT
    } else {
        DENT_DRIFT
    };
    let at = (x + drift).clamp(cup.fill_x, cup.fill_x + cup.fill_w - width);
    canvas.blit(
        target,
        if width > 1 { DENT_WIDE } else { DENT },
        at,
        surface,
    );

    // The crown: one drop off each lip of the dent, on the row above it — which
    // exists only once there is a row of coffee to be above.
    if surface - 1 <= cup.y {
        return;
    }
    for lip in [at - 1, at + width] {
        if lip >= cup.fill_x && lip < cup.fill_x + cup.fill_w {
            canvas.fill(target, lip, surface - 1, 1, 1);
        }
    }
}

/// Enjoy, on the hillside: birds over the counter and a cherry setting on the
/// bush that was picked bare four phases ago.
#[inline(never)]
fn celebrating<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let (a, b) = if beat % 2 == 0 {
        (BIRD_A, BIRD_B)
    } else {
        (BIRD_B, BIRD_A)
    };
    for (index, (x, y)) in BIRDS.into_iter().enumerate() {
        canvas.blit(target, if index % 2 == 0 { a } else { b }, x, y);
    }

    // Three beats on, one off: the new cherry blinks *into* being rather than
    // out of it, so what a reader catches is the crop coming back.
    if beat % 4 != 3 {
        let (x, y) = NEW_CHERRY;
        canvas.blit(target, CHERRY, x, y);
    }
}

/// Steam off whatever was filled.
#[inline(never)]
fn steaming<D>(target: &mut D, canvas: Canvas, beat: i32, steam: &[(i32, i32)])
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let (a, b) = if beat % 2 == 0 {
        (WISP_A, WISP_B)
    } else {
        (WISP_B, WISP_A)
    };
    for (index, (x, y)) in steam.iter().copied().enumerate() {
        canvas.blit(target, if index % 2 == 0 { a } else { b }, x, y);
    }
}

// ---- hand-drawn sprites -----------------------------------------------------

/// The split-bamboo flume: two uprights over a plank two rows thick,
/// cantilevered off the summit's edge and stopping one column short of
/// [`STREAM_X`] so the water has an open end to leave by — 13x3 art px.
#[rustfmt::skip]
const FLUME: &[&str] = &[
    "#.....#......",
    "#############",
    ".###########.",
];

/// The pulping hopper at the head of the flume: an open bin of cherries
/// narrowing into a neck that drops into the chute — 9x4 art px.
///
/// This is the scene's answer to "why is a mountain making coffee". Round 2
/// left the hillside pouring *water* into a mug and hoped the cherries three
/// terraces away would carry the reading; they did not. The hopper puts the
/// crop and the chute in the same picture, one art pixel apart: what goes into
/// the flume is fruit, what comes out of it lands in your cup. It is a fixture,
/// not a gauge — the fruit in it never changes and never runs down, because a
/// container that empties as a brew proceeds is the second gauge the gallery's
/// own law forbids.
#[rustfmt::skip]
const HOPPER: &[&str] = &[
    "#.........#",
    "#ooooooooo#",
    "#ooooooooo#",
    ".#########.",
];

/// The hopper's top-left. Its neck lands between the flume's two uprights, so
/// the crop goes into the trough rather than beside it.
const HOPPER_X: i32 = 66;
/// See [`HOPPER_X`].
const HOPPER_Y: i32 = 0;
/// The crop lying in the hopper: where it starts, how wide the run is, and how
/// often a cell of it is fruit.
///
/// The picking basket's own idiom — a dashed row rather than a solid one,
/// because loose fruit is what it is. Fixed, on every beat of every phase: this
/// is a store, not a level, and a bin that ran down over a brew would be the
/// second gauge the gallery forbids.
const HOPPER_CROP: (i32, i32, i32) = (HOPPER_X + 1, HOPPER_Y + 2, 9);

/// The hero coffee bush, in fruit: an outlined canopy with four cherries on it
/// and a short trunk — 11x9 art px.
///
/// Outlined and white inside rather than a solid mass, which is what lets the
/// cherries be *ink* on it. A black canopy would have had to show its fruit as
/// holes.
#[rustfmt::skip]
const PLANT_FULL: &[&str] = &[
    "....#####....",
    "..##ooooo##..",
    ".#o##ooo##o#.",
    "#oo##ooo##oo#",
    ".#ooo##oooo#.",
    "..##o##oo##..",
    "....#####....",
    "......#......",
    "......#......",
    "....#####....",
];

/// The same bush, picked — 11x9 art px.
#[rustfmt::skip]
const PLANT_BARE: &[&str] = &[
    "....#####....",
    "..##ooooo##..",
    ".#ooooooooo#.",
    "#ooooooooooo#",
    ".#ooooooooo#.",
    "..##ooooo##..",
    "....#####....",
    "......#......",
    "......#......",
    "....#####....",
];

/// The picking basket, open at the top so the crop in it is visible — 7x4 art
/// px.
#[rustfmt::skip]
const BASKET: &[&str] = &[
    "#.....#",
    "#ooooo#",
    "#ooooo#",
    ".#####.",
];

/// The drying bed: a tray of turned crop on two legs. The legs are what keep
/// it a *thing standing on* a terrace rather than a thicker terrace wall —
/// 10x3 art px.
#[rustfmt::skip]
const DRY_BED: &[&str] = &[
    "#o##oo##o#",
    "##########",
    ".#......#.",
];

/// A cherry: one on the bush, one in the air, one setting — 2x2 art px.
#[rustfmt::skip]
const CHERRY: &[&str] = &[
    "##",
    "##",
];

/// A roasted bean: an outlined oval with the crease down it — 5x4 art px.
///
/// The crease is the whole sprite. An oval this size is a pebble, a bread roll
/// or a bean depending on one column of ink, and it is the only mark in the
/// picture that says *coffee* without a caption — which is why there are three
/// of them on the counter from the first second of a brew rather than a
/// landscape that turns out to have been about coffee at the end.
#[rustfmt::skip]
const BEAN: &[&str] = &[
    "...#####...",
    ".##ooooo##.",
    "#ooooooooo#",
    "#oo#####oo#",
    "#ooooooooo#",
    ".##ooooo##.",
    "...#####...",
];

/// The dent the pour makes in the coffee, and its wide form — 1x1 and 2x1 art
/// px of forced white. See [`impact`].
#[rustfmt::skip]
const DENT: &[&str] = &[
    "o",
];

/// See [`DENT`].
#[rustfmt::skip]
const DENT_WIDE: &[&str] = &[
    "oo",
];

/// The sun, cardinal rays — 9x9 art px. The disc is identical in [`SUN_B`].
///
/// A **round, solid** disc with detached rays. It was a ring for two rounds, on
/// the argument that a black disc on a white hillside reads as a boulder — true,
/// but the ring at 11x7 had a hollow centre and square shoulders and read as a
/// film strip or a battery, which is worse: a loud mark carrying no information.
/// The disc is 5x5 with its corners cut, which is as round as this grid gets,
/// and the boulder problem is solved where it was actually caused — the sun
/// stands in open sky in both of its positions now, rather than being clipped
/// into a mound by the ridge it used to rise behind.
#[rustfmt::skip]
const SUN_A: &[&str] = &[
    "....#....",
    ".........",
    "...###...",
    "..#####..",
    "#.#####.#",
    "..#####..",
    "...###...",
    ".........",
    "....#....",
];

/// The sun, diagonal rays — 11x7 art px. See [`SUN_A`].
#[rustfmt::skip]
const SUN_B: &[&str] = &[
    ".........",
    ".#.....#.",
    "...###...",
    "..#####..",
    "..#####..",
    "..#####..",
    "...###...",
    ".#.....#.",
    ".........",
];

/// One puff of the overcast: opaque inside, so four of them overlapping make
/// one bank rather than four outlines — 16x5 art px.
#[rustfmt::skip]
const CLOUD: &[&str] = &[
    "....######......",
    "..##oooooo##....",
    ".#oooooooooo###.",
    "#oooooooooooooo#",
    ".##############.",
];

/// A wisp — shimmer over the drying bed, steam off the cup — first frame; 3x5
/// art px.
#[rustfmt::skip]
const WISP_A: &[&str] = &[
    ".#.",
    "#..",
    ".#.",
    "..#",
    ".#.",
];

/// A wisp, second frame — 3x5 art px. See [`WISP_A`].
#[rustfmt::skip]
const WISP_B: &[&str] = &[
    "#..",
    ".#.",
    "..#",
    ".#.",
    "#..",
];

/// A bird, wings down — 5x2 art px.
#[rustfmt::skip]
const BIRD_A: &[&str] = &[
    "##.##",
    "..#..",
];

/// A bird, wings up — 5x2 art px. See [`BIRD_A`].
#[rustfmt::skip]
const BIRD_B: &[&str] = &[
    "#...#",
    ".###.",
];

// ---- the crockery -----------------------------------------------------------
//
// Five silhouettes on one counter, all centred under the flume and all filling
// up from FILL_BOT. They follow one set of conventions so that a reader who has
// learnt to read the mug has learnt to read all five: an `o` interior so a box
// is opaque against the hillside behind it, a base row inset one column either
// side, and *nothing* inside the walls but the coffee.
//
// That last one is round 2's. Each of these used to carry a quarter wash one
// column wide down the inside of its far wall, for depth. A one-column wash is
// the mark this crate's own rule forbids — four lit device pixels in a cell,
// which is dirt rather than a tone — and it put a second grey inside the very
// box whose grey is the reading. The column is liquid now, so every vessel is a
// column wider and the coffee is the only half-tone on the stage.

/// The mug. Interior cols 1..=15, rows 1..=12 — twelve fillable rows — 19x14
/// art px.
#[rustfmt::skip]
const CUP_MUG: &[&str] = &[
    "#################..",
    "#ooooooooooooooo#..",
    "#ooooooooooooooo###",
    "#ooooooooooooooo#o#",
    "#ooooooooooooooo#o#",
    "#ooooooooooooooo###",
    "#ooooooooooooooo#..",
    "#ooooooooooooooo#..",
    "#ooooooooooooooo#..",
    "#ooooooooooooooo#..",
    "#ooooooooooooooo#..",
    "#ooooooooooooooo#..",
    "#ooooooooooooooo#..",
    ".###############...",
];

/// The espresso cup. Interior cols 1..=5, rows 1..=6 — six fillable rows —
/// 9x8 art px.
#[rustfmt::skip]
const CUP_SMALL: &[&str] = &[
    "#######..",
    "#ooooo#..",
    "#ooooo###",
    "#ooooo#o#",
    "#ooooo###",
    "#ooooo#..",
    "#ooooo#..",
    ".#####...",
];

/// Half of the twin: the same cup without a handle, because two handles between
/// two cups three columns apart is two handles nobody can see — 7x8 art px.
#[rustfmt::skip]
const CUP_TWIN: &[&str] = &[
    "#######",
    "#ooooo#",
    "#ooooo#",
    "#ooooo#",
    "#ooooo#",
    "#ooooo#",
    "#ooooo#",
    ".#####.",
];

/// The tall glass, for hot water and green tea: a narrow column with a leaf on
/// the rim, so a glass of hot water is not just a glass. Interior cols 1..=7,
/// rows 3..=15 — thirteen fillable rows — 11x17 art px.
#[rustfmt::skip]
const TALL_GLASS: &[&str] = &[
    ".........##",
    "........##.",
    "#########..",
    "#ooooooo#..",
    "#ooooooo#..",
    "#ooooooo#..",
    "#ooooooo#..",
    "#ooooooo#..",
    "#ooooooo#..",
    "#ooooooo#..",
    "#ooooooo#..",
    "#ooooooo#..",
    "#ooooooo#..",
    "#ooooooo#..",
    "#ooooooo#..",
    "#ooooooo#..",
    ".#######...",
];

/// The carafe, for a pot: a beak at the top left and a ring handle on the
/// right, so its silhouette is a pot's rather than a big mug's. Interior cols
/// 1..=15, rows 3..=14 — twelve fillable rows — 20x16 art px.
#[rustfmt::skip]
const CARAFE: &[&str] = &[
    "###.................",
    "#oo#................",
    "#################...",
    "#ooooooooooooooo#...",
    "#ooooooooooooooo#...",
    "#ooooooooooooooo####",
    "#ooooooooooooooo#oo#",
    "#ooooooooooooooo#oo#",
    "#ooooooooooooooo####",
    "#ooooooooooooooo#...",
    "#ooooooooooooooo#...",
    "#ooooooooooooooo#...",
    "#ooooooooooooooo#...",
    "#ooooooooooooooo#...",
    "#ooooooooooooooo#...",
    ".###############....",
];

// ---- generated sprite data (gen_mountain.py) ----

/// The hillside: a staircase of terraces climbing towards the counter and a
/// short near flank stepping back down to it, white inside a hard outline, with
/// a second contour two rows under each flat's lip and a bush standing on each
/// flat — 84x26 art px.
///
/// No wash. The lip lines are what replaced it (see this module's header), and
/// on the summit they do a second job for nothing: the flat's own edge and the
/// line under it leave a one-row white lane between them, which is exactly
/// where [`CHANNEL`] runs, so the irrigation reads as a cut channel with banks
/// rather than as a dashed line drawn on a slope.
#[rustfmt::skip]
const MOUNTAIN: &[&str] = &[
    ".................................................................................",
    ".................................................................................",
    ".................................................................................",
    ".................................................................................",
    "................................................................##############...",
    "................................................................#oooooooooooo#...",
    ".......................................................#....#...#oooooooooooo#...",
    "......................................................###..###..#oooooooooooo#...",
    "....................................................############ooooooooooooo#...",
    "....................................................#oooooooooooooooooooooooo#...",
    "....................................................############ooooooooooooo#...",
    "....................................................#oooooooooooooooooooooooo#...",
    "................................####################ooooooooooooooooooooooooo#...",
    "................................#oooooooooooooooooooooooooooooooooooooooooooo#...",
    "................................####################ooooooooooooooooooooooooo#...",
    "................................#ooooooooooooooooooooooooooooooooooooooooooooo###",
    "..................##############oooooooooooooooooooooooooooooooooooooooooooooooo#",
    "..................#ooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooo#",
    ".......#.....#....##############oooooooooooooooooooooooooooooooooooooooooooooooo#",
    "......###...###...#ooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooo#",
    "....##############oooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooo#",
    "....#ooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooo#",
    "....##############oooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooo#",
    "####oooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooo#",
    "#ooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooo#",
    "#ooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooo#",
];

/// The celebration's rainbow: the crown of two arcs off one circle centred
/// well below the counter, clipped to the four rows that clear the flume. Three
/// bands, and the steep legs of any of them, were both tried: at this pitch
/// they raster into one thicket over the cup — 33x4 art px.
#[rustfmt::skip]
const RAINBOW: &[&str] = &[
    "..........###########............",
    "......#####.........#####........",
    "...####...###########...####.....",
    ".###..#####.........#####..###...",
];

// ---- end of generated sprite data ----

#[cfg(test)]
mod tests {
    use coffee_core::brew::Phase;

    use super::super::SCALE;
    use super::super::check::{dimensions, frame, is_solid, stage};
    use super::super::harness::Recorder;
    use super::*;

    /// Every phase, in the order the machine walks them.
    const PHASES: [Phase; 4] = [
        Phase::Grinding,
        Phase::Heating,
        Phase::Pouring,
        Phase::Finishing,
    ];

    /// A hash of every pixel a draw put down, in the order it put them.
    ///
    /// [`Recorder`] answers "how much ink, and inside what box", which is the
    /// right question for containment and the wrong one for "are these two
    /// frames the same picture" — two different phases can easily agree on
    /// both. This answers the second question and nothing else.
    struct Fingerprint(u64);

    impl Dimensions for Fingerprint {
        fn bounding_box(&self) -> Rectangle {
            frame()
        }
    }

    impl DrawTarget for Fingerprint {
        type Color = embedded_graphics::pixelcolor::BinaryColor;
        type Error = core::convert::Infallible;

        fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
        where
            I: IntoIterator<Item = Pixel<Self::Color>>,
        {
            for Pixel(at, color) in pixels {
                let cell = (u64::from(at.x.unsigned_abs()) << 20)
                    ^ (u64::from(at.y.unsigned_abs()) << 4)
                    ^ u64::from(color == embedded_graphics::pixelcolor::BinaryColor::On);
                self.0 = self.0.rotate_left(7) ^ cell.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            }
            Ok(())
        }
    }

    /// What one frame of this scene looks like, as a number.
    fn shot(phase: Phase, beat: u32, vessel: Vessel, volume: u16) -> u64 {
        let mut target = Fingerprint(0);
        draw(
            &mut target,
            stage(),
            phase,
            beat,
            vessel,
            Fill {
                progress: 0,
                volume,
            },
        );
        target.0
    }

    /// The first row of [`MOUNTAIN`] that is hillside in column `x`, i.e. the
    /// skyline.
    ///
    /// Read out of the sprite rather than restated as a table, because the
    /// sprite is generated and the table would be the copy that goes stale: a
    /// bush, a basket or a rain column placed against a skyline that has since
    /// moved is exactly the bug the assertions below are for.
    fn skyline(x: i32) -> i32 {
        let column = usize::try_from(x).expect("a column inside the sprite");
        MOUNTAIN
            .iter()
            .position(|row| row.as_bytes()[column] != b'.')
            .and_then(|row| i32::try_from(row).ok())
            .expect("every column of the hillside has a skyline")
    }

    #[test]
    fn every_sprite_is_the_rectangle_it_was_drawn_as() {
        for (name, grid, width, height) in [
            ("MOUNTAIN", MOUNTAIN, 81, 26),
            ("RAINBOW", RAINBOW, 33, 4),
            ("FLUME", FLUME, 13, 3),
            ("HOPPER", HOPPER, 11, 4),
            ("PLANT_FULL", PLANT_FULL, 13, 10),
            ("PLANT_BARE", PLANT_BARE, 13, 10),
            ("BASKET", BASKET, 7, 4),
            ("DRY_BED", DRY_BED, 10, 3),
            ("CHERRY", CHERRY, 2, 2),
            ("BEAN", BEAN, 11, 7),
            ("DENT", DENT, 1, 1),
            ("DENT_WIDE", DENT_WIDE, 2, 1),
            ("SUN_A", SUN_A, 9, 9),
            ("SUN_B", SUN_B, 9, 9),
            ("CLOUD", CLOUD, 16, 5),
            ("WISP_A", WISP_A, 3, 5),
            ("WISP_B", WISP_B, 3, 5),
            ("BIRD_A", BIRD_A, 5, 2),
            ("BIRD_B", BIRD_B, 5, 2),
            ("CUP_MUG", CUP_MUG, 19, 14),
            ("CUP_SMALL", CUP_SMALL, 9, 8),
            ("CUP_TWIN", CUP_TWIN, 7, 8),
            ("TALL_GLASS", TALL_GLASS, 11, 17),
            ("CARAFE", CARAFE, 20, 16),
        ] {
            dimensions(name, grid, width, height);
        }
    }

    #[test]
    fn the_two_bushes_are_the_same_bush_with_and_without_fruit() {
        // A bare bush that was a different *shape* from the one in fruit would
        // read as the plant being replaced halfway through the brew rather than
        // as its crop being taken off it. So the two differ only in cells that
        // go from interior to ink: same silhouette, same trunk, same footprint.
        assert_eq!(PLANT_FULL.len(), PLANT_BARE.len());
        for (index, (full, bare)) in PLANT_FULL.iter().zip(PLANT_BARE).enumerate() {
            for (full, bare) in full.chars().zip(bare.chars()) {
                let changed = full != bare;
                assert!(
                    !changed || (bare == 'o' && full == '#'),
                    "row {index}: the bush's silhouette moved, not just its fruit"
                );
            }
        }
        assert_ne!(PLANT_FULL, PLANT_BARE, "the bush is never picked");
    }

    #[test]
    fn nothing_that_changes_between_beats_is_washed() {
        // The ghosting rule from `Canvas::blit`, as a test rather than a
        // paragraph: a `+` or a `-` on any of these is a checker landing on new
        // pixels every second, on a stage that is only fully refreshed every
        // fortieth tick. Everything this scene swaps, moves or blinks is here.
        for (name, sprite) in [
            ("PLANT_FULL", PLANT_FULL),
            ("PLANT_BARE", PLANT_BARE),
            ("CHERRY", CHERRY),
            ("SUN_A", SUN_A),
            ("SUN_B", SUN_B),
            ("WISP_A", WISP_A),
            ("WISP_B", WISP_B),
            ("BIRD_A", BIRD_A),
            ("BIRD_B", BIRD_B),
        ] {
            is_solid(name, sprite);
        }
    }

    #[test]
    fn only_the_coffee_is_washed() {
        // The other half of the same rule, and the one a landscape is in danger
        // of breaking: a scene with this much flat area is tempting to shade
        // everywhere, and round 1 shaded two things — the strip under every
        // terrace lip and a column down the inside of every cup. Neither was
        // the data. The gallery's rule is that a stage carries exactly one
        // half-tone and it is the coffee, so *no* sprite in this file may hold
        // a `+` or a `-`: the only wash left is the one `vessel_at` paints
        // under the meniscus, and it is a number.
        for (name, sprite) in [
            ("MOUNTAIN", MOUNTAIN),
            ("RAINBOW", RAINBOW),
            ("FLUME", FLUME),
            ("HOPPER", HOPPER),
            ("BASKET", BASKET),
            ("DRY_BED", DRY_BED),
            ("BEAN", BEAN),
            ("CLOUD", CLOUD),
            ("CUP_MUG", CUP_MUG),
            ("CUP_SMALL", CUP_SMALL),
            ("CUP_TWIN", CUP_TWIN),
            ("TALL_GLASS", TALL_GLASS),
            ("CARAFE", CARAFE),
        ] {
            is_solid(name, sprite);
        }
        // …and the hillside still has the lines it traded that wash for: one
        // solid contour two rows under a flat's lip, with a row of white
        // between them. Four of them — every flat wide enough to carry one bar
        // the summit, whose second line is the channel cut along it.
        let lips = MOUNTAIN
            .windows(3)
            .filter(|rows| {
                let (top, lip) = (rows[0].as_bytes(), rows[2].as_bytes());
                (0..MOUNTAIN[0].len())
                    .any(|x| top[x] == b'#' && lip[x] == b'#' && rows[1].as_bytes()[x] == b'o')
            })
            .count();
        assert_eq!(lips, 4, "the hillside lost a terrace lip");
    }

    #[test]
    fn nothing_on_the_hillside_stands_in_mid_air() {
        // Each of the three things on the terraces has a *base row*, and the
        // row under it has to be the hillside. The skyline is generated, so
        // this is the assertion that catches the day somebody regenerates it
        // with different steps and leaves the bush hovering.
        for (name, x, width, base) in [
            ("the bush", PLANT_X, 13, PLANT_Y + 9),
            ("the basket", BASKET_X, 7, BASKET_Y + 3),
            ("the drying bed", BED_X, 10, BED_Y + 2),
            ("the hopper", HOPPER_X, 11, HOPPER_Y + 3),
        ] {
            for column in x..x + width {
                assert_eq!(
                    skyline(column),
                    base + 1,
                    "{name} is not standing on the terrace at column {column}"
                );
            }
        }
    }

    #[test]
    fn the_rain_and_the_spills_stop_where_the_hillside_starts() {
        // Rain drawn inside the slope is rain that has already fallen, and rain
        // carried past it is rain in the kitchen. Same for a terrace's spill:
        // it lands on the flat below, not through it.
        for (x, top, bot) in RAIN {
            assert!(top < bot, "a rain column at {x} falls no distance");
            assert_eq!(bot + 1, skyline(x), "the rain at {x} misses the hillside");
        }
        for (x, top, rows) in SPILLS {
            for column in x..x + 2 {
                assert_eq!(
                    top + rows,
                    skyline(column),
                    "the spill at {x} does not land on the terrace below"
                );
            }
        }
    }

    #[test]
    fn the_water_runs_from_the_terrace_channel_into_the_cup_without_a_gap() {
        // The one path the eye follows: a channel cut a row under the summit's
        // skyline, straight onto the flume at the same row, off its open end
        // and down. Every join here is a place a one-pixel slip would leave the
        // water crossing thin air.
        let (channel_x, channel_y, channel_len) = CHANNEL;
        assert_eq!(
            channel_y,
            skyline(channel_x) + 1,
            "the channel is not cut into the summit"
        );
        assert_eq!(
            channel_y, FLUME_Y,
            "the channel and the flume are not level"
        );
        assert_eq!(
            FLUME_X + i32::try_from(FLUME[0].len()).unwrap(),
            STREAM_X,
            "the water leaves the flume somewhere other than its end"
        );
        assert_eq!(
            channel_x + channel_len - 1,
            STREAM_X + STREAM_W - 1,
            "the channel stops short of the water it feeds"
        );
        assert_eq!(
            STREAM_TOP,
            FLUME_Y + 1,
            "the fall starts inside the flume's own plank"
        );
    }

    #[test]
    fn every_vessel_holds_exactly_its_fill_units() {
        // A cup's rows are the distance from its rim to the shared bottom row,
        // and its liquid is inset one column inside its walls, so a full cup
        // still has a wall drawn round it. Checked against the sprites rather
        // than restated.
        for vessel in Vessel::ALL {
            let (left, right) = cups(vessel);
            for cup in [Some(left), right].into_iter().flatten() {
                let name = vessel.name();
                let rows = i32::try_from(cup.grid.len()).unwrap();
                let width = i32::try_from(cup.grid[0].len()).unwrap();
                assert_eq!(cup.y + rows - 1, FILL_BOT + 1, "{name}: not on the counter");
                assert_eq!(
                    FILL_BOT - cup.surface(i32::from(cup.units)) + 1,
                    i32::from(cup.units),
                    "{name}: does not hold what it claims"
                );
                assert!(cup.fill_x > cup.x, "{name}: liquid outside the left wall");
                assert!(
                    cup.fill_x + cup.fill_w < cup.x + width,
                    "{name}: liquid outside the right wall"
                );
                assert!(
                    cup.surface(i32::from(cup.units)) > cup.y,
                    "{name}: overfull"
                );
            }
        }
    }

    #[test]
    fn the_flume_pours_into_the_middle_of_whatever_is_under_it() {
        // The flume does not move, so the crockery is what has to line up with
        // it — and not merely overlap it: a pour that lands against a cup's
        // inside wall reads as a machine that has been knocked out of true.
        for vessel in Vessel::ALL {
            let (left, right) = cups(vessel);
            let Some(right) = right else {
                assert!(
                    left.fill_x <= STREAM_X && STREAM_X + STREAM_W <= left.fill_x + left.fill_w,
                    "{}: the pour misses the liquid",
                    vessel.name()
                );
                // Centred to within half a column, which is as close as an even
                // pour can be to the middle of an even cup.
                let slack = (left.fill_x * 2 + left.fill_w) - (STREAM_X * 2 + STREAM_W);
                assert!(
                    slack.abs() <= 1,
                    "{}: the pour is off centre",
                    vessel.name()
                );
                continue;
            };
            // The twin straddles it instead: the gap between the two cups is
            // exactly the columns the trunk comes down.
            assert_eq!(
                left.x + i32::try_from(left.grid[0].len()).unwrap(),
                STREAM_X
            );
            assert_eq!(right.x, STREAM_X + STREAM_W);
        }
    }

    /// The last colour written to each pixel of a 64x64 device window.
    ///
    /// [`Recorder`] answers "how much ink and inside what box" and
    /// [`Fingerprint`] answers "is this the same picture"; neither can answer
    /// "is there ink *here*", which is the only question that catches a pour
    /// drawn through the crockery. Last write wins, exactly as the panel sees
    /// it, so a `Tone::Paper` cell that punches an earlier mark back out counts
    /// as clear.
    struct Patch {
        at: Point,
        ink: [u64; 64],
    }

    impl Patch {
        fn new(at: Point) -> Self {
            Self { at, ink: [0; 64] }
        }

        /// Whether any device pixel of the art cell at `(x, y)` carries ink.
        fn inked(&self, canvas: Canvas, x: i32, y: i32) -> bool {
            let corner = canvas.at(x, y) - self.at;
            (0..SCALE).any(|dy| {
                let row = corner.y + dy;
                usize::try_from(row)
                    .ok()
                    .and_then(|row| self.ink.get(row))
                    .is_some_and(|bits| {
                        (0..SCALE).any(|dx| {
                            u32::try_from(corner.x + dx)
                                .is_ok_and(|bit| bit < 64 && bits >> bit & 1 == 1)
                        })
                    })
            })
        }
    }

    impl Dimensions for Patch {
        fn bounding_box(&self) -> Rectangle {
            frame()
        }
    }

    impl DrawTarget for Patch {
        type Color = embedded_graphics::pixelcolor::BinaryColor;
        type Error = core::convert::Infallible;

        fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
        where
            I: IntoIterator<Item = Pixel<Self::Color>>,
        {
            for Pixel(at, color) in pixels {
                let at = at - self.at;
                let (Ok(x), Ok(y)) = (u32::try_from(at.x), usize::try_from(at.y)) else {
                    continue;
                };
                if x >= 64 || y >= 64 {
                    continue;
                }
                let on = color == embedded_graphics::pixelcolor::BinaryColor::On;
                let bit = 1u64 << x;
                if on {
                    self.ink[y] |= bit;
                } else {
                    self.ink[y] &= !bit;
                }
            }
            Ok(())
        }
    }

    #[test]
    fn the_pour_never_draws_inside_a_vessel_above_the_coffee() {
        // Round 1's defect, as an assertion. The stream used to run from the
        // flume down to the liquid's surface, which meant it crossed the rim
        // outline and left a column of loose blocks down the middle of an empty
        // mug — a crack in the crockery at 0%, grit in it at 55%. Nothing may
        // be drawn in a vessel's interior except the coffee, the dent in its
        // surface and the two drops thrown off that dent, and this checks every
        // vessel, every beat and every level including the empty one.
        let canvas = Canvas::fit(stage());
        for vessel in Vessel::ALL {
            let (left, right) = cups(vessel);
            for beat in 0..4u32 {
                for volume in 0..=volume_units(vessel) {
                    for cup in [Some(left), right].into_iter().flatten() {
                        let mut patch = Patch::new(canvas.at(cup.fill_x, cup.y));
                        draw(
                            &mut patch,
                            stage(),
                            Phase::Pouring,
                            beat,
                            vessel,
                            Fill {
                                progress: 0,
                                volume,
                            },
                        );
                        // One row above the meniscus is the crown's; everything
                        // over that is air inside a closed box.
                        let rows = i32::from(volume.min(cup.units));
                        let air = if rows > 0 {
                            cup.surface(rows) - 1
                        } else {
                            FILL_BOT + 1
                        };
                        for row in cup.y..air {
                            for x in cup.fill_x..cup.fill_x + cup.fill_w {
                                let cell = cup.grid[usize::try_from(row - cup.y).unwrap()]
                                    .as_bytes()[usize::try_from(x - cup.x).unwrap()];
                                assert!(
                                    cell != b'o' || !patch.inked(canvas, x, row),
                                    "{vessel:?} beat {beat} fill {volume}: ink at \
                                     ({x}, {row}), inside the vessel and above the coffee"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_forks_two_arms_land_in_the_two_cups() {
        // The pour splits between the twin's cups rather than favouring one, so
        // each drop comes down inside the liquid it is filling — and the whole
        // figure is symmetrical about the trunk, or the flume looks like it is
        // filling one cup and dribbling on the other.
        let (left, right) = cups(Vessel::Twin);
        let right = right.expect("the twin is two cups");
        for (cup, x) in [(left, FORK_DROP_L), (right, FORK_DROP_R)] {
            assert!(x >= cup.fill_x && x + FORK_DROP_W <= cup.fill_x + cup.fill_w);
        }
        let axis = STREAM_X * 2 + 1;
        assert_eq!(FORK_DROP_L + FORK_DROP_R, axis);
        // The spreader is one bar: centred on the same axis, long enough to
        // reach both legs, and clear of both cups.
        let (bar_x, bar_y, bar_w) = FORK_BAR;
        assert_eq!(bar_x * 2 + bar_w, axis + 1, "the spreader is off centre");
        assert!(
            bar_x <= FORK_DROP_L && FORK_DROP_R < bar_x + bar_w,
            "a leg hangs off the end of the spreader"
        );
        assert!(bar_y < left.y, "the fork is drawn inside the cups");
        assert!(bar_y > STREAM_TOP, "the fork is drawn inside the flume");
    }

    #[test]
    fn nothing_leaves_the_stage_at_any_vessel_phase_beat_or_fill() {
        for vessel in Vessel::ALL {
            let units = volume_units(vessel);
            for phase in PHASES {
                for beat in 0..8u32 {
                    for volume in 0..=units {
                        let mut target = Recorder::new(frame());
                        let fill = Fill {
                            progress: 0,
                            volume,
                        };
                        draw(&mut target, stage(), phase, beat, vessel, fill);
                        assert!(
                            target.drawn() > 0,
                            "{vessel:?} {phase:?} beat {beat} fill {volume} drew nothing"
                        );
                        assert!(
                            target.stayed_within(stage()),
                            "{vessel:?} {phase:?} beat {beat} fill {volume} left the stage: {:?}",
                            target.touched()
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_beat_past_the_cycle_is_the_same_frame_as_the_beat_itself() {
        for vessel in Vessel::ALL {
            for phase in PHASES {
                for beat in 0..4u32 {
                    let volume = volume_units(vessel) / 2;
                    assert_eq!(
                        shot(phase, beat, vessel, volume),
                        shot(phase, beat + 4, vessel, volume),
                        "{vessel:?} {phase:?} beat {beat}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_progress_number_reaches_nothing() {
        // The honesty rule with teeth. This scene has one signal and it is the
        // level in the cup; a caller that handed it a progress percentage as
        // well must not be able to see it anywhere, because there is nowhere
        // honest to put it.
        for phase in PHASES {
            for beat in 0..4u32 {
                let mut lots = Fingerprint(0);
                draw(
                    &mut lots,
                    stage(),
                    phase,
                    beat,
                    Vessel::Mug,
                    Fill {
                        progress: u16::MAX,
                        volume: 5,
                    },
                );
                assert_eq!(
                    shot(phase, beat, Vessel::Mug, 5),
                    lots.0,
                    "{phase:?} beat {beat}: a progress number reached the glass"
                );
            }
        }
    }

    #[test]
    fn a_fill_beyond_the_cup_is_clamped_rather_than_spilt() {
        for vessel in Vessel::ALL {
            let mut full = Recorder::new(frame());
            let mut over = Recorder::new(frame());
            let fill = Fill {
                progress: 0,
                volume: volume_units(vessel),
            };
            draw(&mut full, stage(), Phase::Finishing, 0, vessel, fill);
            draw(
                &mut over,
                stage(),
                Phase::Finishing,
                0,
                vessel,
                Fill {
                    volume: u16::MAX,
                    ..fill
                },
            );
            assert_eq!(full.drawn(), over.drawn(), "{vessel:?}");
            assert_eq!(full.touched(), over.touched(), "{vessel:?}");
        }
    }

    #[test]
    fn every_vessel_fills_as_the_volume_rises() {
        // On the celebration nothing else moves with the fill — no stream to
        // shorten — so every extra row is exactly one row more ink, times
        // however many cups this vessel is. The first row is the solid meniscus
        // and every row after it is the half wash the meniscus was promoted
        // from, which is what makes the level both readable and strictly
        // monotonic.
        for vessel in Vessel::ALL {
            let (left, right) = cups(vessel);
            let cups = 1 + u32::from(right.is_some());
            let row = u32::try_from(left.fill_w * SCALE * SCALE).unwrap() * cups;
            let mut last = None;
            for volume in 0..=left.units {
                let mut target = Recorder::new(frame());
                draw(
                    &mut target,
                    stage(),
                    Phase::Finishing,
                    0,
                    vessel,
                    Fill {
                        progress: 0,
                        volume,
                    },
                );
                if let Some(previous) = last {
                    let step = if volume == 1 { row } else { row / 2 };
                    assert_eq!(
                        target.drawn(),
                        previous + step,
                        "{vessel:?} row {volume} is not a row"
                    );
                }
                last = Some(target.drawn());
            }
        }
    }

    #[test]
    fn each_phase_draws_a_different_hillside() {
        // Four visibly different faces: no two phases lay down the same pixels
        // on the same beat, over every beat of the cycle. Phases that had
        // quietly drifted together — a sun that stopped moving, an effect that
        // stopped being drawn — fail here rather than in a kitchen.
        for beat in 0..4u32 {
            for (index, phase) in PHASES.into_iter().enumerate() {
                for other in PHASES.into_iter().skip(index + 1) {
                    assert_ne!(
                        shot(phase, beat, Vessel::Mug, 6),
                        shot(other, beat, Vessel::Mug, 6),
                        "{phase:?} and {other:?} draw the same picture on beat {beat}"
                    );
                }
            }
        }
    }
}
