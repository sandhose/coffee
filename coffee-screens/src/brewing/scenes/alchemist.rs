//! The alchemist's bench: coffee as the Great Work.
//!
//! Left to right, and it is a laboratory rather than a kitchen: a mortar with
//! its pestle grinds the beans, a round-bottomed retort simmers over a tripod
//! fire, the vapour climbs the retort's neck into a coiled worm condenser that
//! runs the width of the bench, and the elixir drips out of the worm's nozzle
//! into whatever glassware the product asked for. A skull keeps the mortar
//! company, a recipe scroll is pinned over the bench, and a hanging sigil says
//! which stage of the work is under way.
//!
//! # The sigil is the phase, spelled the way an alchemist would
//!
//! One 5x5 plate hangs off the shelf line, and it carries the classical symbol
//! for what the bench is doing: **salt** while the beans are being ground,
//! **fire** while the retort heats, **water** while the elixir runs, and
//! **sol** — gold, the work completed — once there is a cup. It never animates;
//! it is the one mark on the bench a reader can check without waiting a beat.
//!
//! # What is under the nozzle
//!
//! One of [`Vessel`]'s five, and every one of them is a piece of glassware with
//! a mouth on the same column ([`SPOUT_X`]) so the drip lands in it whatever it
//! is: a phial for an espresso, two phials off a forked delivery for the twin,
//! the round elixir flask for a mug, a tall tube for hot water, a demijohn for
//! a pot.
//!
//! The level in it is [`Fill::volume`] and nothing else. Unlike the other two
//! scenes the glassware here is *round*, so a fill cannot be one rectangle:
//! each vessel publishes [`Glass::rows`], the interior span of every row it can
//! hold liquid in, bottom row first. The fill is the first *n* of those, the
//! topmost drawn solid because a meniscus is the edge a reader measures by and
//! the rest washed because a full demijohn drawn solid is a black egg. That is
//! also what makes a full flask read as full: the liquid climbs into the neck,
//! narrowing exactly as the glass does.
//!
//! # What each phase moves
//!
//! | phase | what moves |
//! |---|---|
//! | grinding | the pestle pounds, husks fly out of the mortar |
//! | heating | the fire flickers, bubbles rise in the retort, vapour climbs the neck |
//! | brewing | the elixir runs through the worm and drips into the glass |
//! | enjoy | the fire is out, the elixir sparkles, the runes twinkle |
//!
//! Everything that swaps or moves between beats is solid ink; the washes are
//! the retort's charge, the mortar's stone and the liquid's body, none of which
//! changes with the beat. See [`Canvas::blit`](super::Canvas::blit) for why
//! that division is not a matter of taste.

use coffee_core::brew::Phase;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;
use epd_ui::ToneColor;

use super::{ART_W, Canvas, Fill, Vessel};

// -- layout, in art pixels ---------------------------------------------------
//
// Placed by eye against sprites of exactly these sizes, so they are constants
// rather than arithmetic relating one to another.

/// The benchtop everything stands on, and the row of speckle under it.
const BENCH_Y: i32 = 26;

/// The lowest row liquid can occupy in any of the five vessels: one row inside
/// every base, which all sit on the bench.
const FILL_BOT: i32 = 24;

/// The recipe scroll, pinned over the bench.
const SCROLL_X: i32 = 1;
/// See [`SCROLL_X`].
const SCROLL_Y: i32 = 1;

/// The hanging sigil plate, and the cord it swings from.
const SIGIL_X: i32 = 20;
/// See [`SIGIL_X`].
const SIGIL_Y: i32 = 9;
/// The column the sigil's cord runs down.
const CORD_X: i32 = SIGIL_X + 3;

/// The skull, sitting on the bench beside the mortar.
const SKULL_X: i32 = 0;
/// See [`SKULL_X`].
const SKULL_Y: i32 = 20;

/// The mortar's top-left: its lip row, and the bowl below it.
const MORTAR_X: i32 = 8;
/// See [`MORTAR_X`].
const MORTAR_Y: i32 = 18;

/// The pestle's column. Its bulb lands in the middle of the bowl.
const PESTLE_X: i32 = 12;
/// Where the pestle rests — bulb in the mortar, which is where a pestle is
/// left. Every phase but grinding draws it here.
const PESTLE_DOWN: i32 = 13;
/// Where the pestle is lifted to on the up beat. Three rows, which is enough
/// travel to see from across a kitchen and little enough that the bulb never
/// leaves the bowl's mouth.
const PESTLE_UP: i32 = 10;

/// The stoppered bottle standing between the mortar and the furnace.
const BOTTLE_X: i32 = 23;
/// See [`BOTTLE_X`].
const BOTTLE_Y: i32 = 22;

/// The retort's body: a round-bottomed flask, widest in the middle.
const RETORT_X: i32 = 28;
/// See [`RETORT_X`].
const RETORT_Y: i32 = 10;
/// The row the retort's charge shows its meniscus on. Static: the charge is
/// what went into the retort, not a reading of anything.
const CHARGE_Y: i32 = 17;

/// The retort's neck: two walls, and a bore between them.
const NECK_X: i32 = 34;
/// The topmost row of that bore — where it meets the worm's first turn.
const NECK_TOP: i32 = 5;
/// The row the neck leaves the retort's shoulder on.
const NECK_BOT: i32 = 9;

/// The athanor: the little brick furnace the retort stands on.
///
/// It replaced a tripod, and the reason is the whole lesson of this scene's
/// second draft: a ring on two legs with a fire under it draws as one black
/// band with teeth in it, because every part of it is a thin mark touching
/// every other. A furnace is a *silhouette* with a hole in it, and a fire in a
/// hole is unmistakably a fire.
const ATHANOR_X: i32 = 27;
/// See [`ATHANOR_X`].
const ATHANOR_Y: i32 = 21;

/// The fire in the athanor's mouth.
const FIRE_X: i32 = 31;
/// The top row of the flame. Its bottom row is the embers, which is the only
/// part that stays when the fire is out.
const FIRE_Y: i32 = 22;
/// How wide the fire is.
const FIRE_W: i32 = 7;

/// The jars of ingredients, standing on the bench past the fire.
const JARS_X: i32 = 45;
/// See [`JARS_X`].
const JARS_Y: i32 = 20;

/// The stack of books it is all written in.
const BOOKS_X: i32 = 63;
/// See [`BOOKS_X`].
const BOOKS_Y: i32 = 21;

/// The hourglass, which measures nothing this screen knows about and is on the
/// bench because an alchemist's bench has one.
const HOURGLASS_X: i32 = 78;
/// See [`HOURGLASS_X`].
const HOURGLASS_Y: i32 = 14;

/// The string of drying coffee cherries, hung off the worm.
const HERBS_X: i32 = 49;
/// The row everything hanging starts on: directly under the worm's bottom, so
/// it reads as hung from it.
const HANG_Y: i32 = 6;
/// The censer, hung off the worm further along.
const LAMP_X: i32 = 68;

/// The worm condenser's first turn. Every turn is [`COIL_PITCH`] further on.
const COIL_X: i32 = 32;
/// See [`COIL_X`].
const COIL_Y: i32 = 1;
/// Columns between one turn of the worm and the next: the loops share a wall,
/// which is what makes a row of them read as one coiled tube.
const COIL_PITCH: i32 = 4;
/// How many turns there are.
const COIL_TURNS: i32 = 14;
/// The column the worm's last turn ends on.
const COIL_END: i32 = COIL_X + COIL_TURNS * COIL_PITCH;

/// The row the worm's bore runs along, and the run out of it.
const BORE_Y: i32 = COIL_Y + 2;

/// The column the delivery turns down on, and the mouth of every vessel.
///
/// The glassware is a table and the plumbing is not: whatever is under the
/// nozzle has its mouth on this column, so the drip lands in it rather than
/// beside it.
const SPOUT_X: i32 = 104;
/// The row the nozzle's lip is on. Everything below it is either air or glass.
const SPOUT_BOT: i32 = 9;
/// The first row a drip can occupy.
///
/// Two rows under the lip rather than one: a drop drawn immediately below the
/// nozzle's bore is not a drop, it is another two pixels of nozzle.
const DRIP_TOP: i32 = SPOUT_BOT + 2;

/// Where the two carved runes sit, either side of the glassware.
const RUNES: [(i32, i32); 2] = [(90, 20), (114, 20)];

/// The columns bubbles rise up inside the retort, and the row they start on.
const BUBBLE_X: [i32; 3] = [32, 34, 36];
/// See [`BUBBLE_X`].
const BUBBLE_Y: i32 = 16;

/// Where the husks fly when the pestle comes down: one either side of the
/// mortar's rim, thrown clear of it.
const HUSKS: [(i32, i32); 2] = [(6, 16), (21, 16)];

// -- what is under the nozzle -------------------------------------------------

/// One piece of glassware as this bench places it.
///
/// The interior is a *table of rows* rather than a rectangle, which is the one
/// structural difference from the other two scenes and the reason this one can
/// draw round glass at all: a flask's liquid is 3 art pixels wide in the neck
/// and 15 in the belly, and a single `fill_w` could only ever be right about
/// one of those.
#[derive(Clone, Copy)]
struct Glass {
    /// The outline itself.
    grid: &'static [&'static str],
    /// Where its top-left art pixel sits.
    x: i32,
    /// See [`Glass::x`].
    y: i32,
    /// The interior span `(x, width)` of each row liquid can stand in,
    /// **bottom row first** — `rows[0]` is [`FILL_BOT`]. Its length is this
    /// vessel's unit count.
    rows: &'static [(i32, i32)],
    /// A stopper, a sprig, a handle: one sprite blitted over the outline.
    trim: Option<(&'static [&'static str], i32, i32)>,
}

impl Glass {
    /// The row the meniscus sits on when the glass holds `filled` rows.
    const fn surface(filled: i32) -> i32 {
        FILL_BOT - filled + 1
    }

    /// The row a drip stops on: the meniscus, or the floor of an empty glass.
    const fn landing(filled: i32) -> i32 {
        if filled > 0 {
            Self::surface(filled) - 1
        } else {
            FILL_BOT
        }
    }
}

/// Rows of elixir a phial holds, and so each half of the twin.
const PHIAL_UNITS: u16 = 6;
/// Rows the round elixir flask holds — the mug's shape, and this bench's
/// twelve-row-equivalent: every decile of a brew moves it.
const FLASK_UNITS: u16 = 10;
/// Rows the tall tube holds: the highest mouth on the bench.
const TUBE_UNITS: u16 = 12;
/// Rows the demijohn holds. Two under the tube's, because a demijohn is fatter
/// rather than taller.
const DEMIJOHN_UNITS: u16 = 11;

/// How many rows of elixir this scene's `vessel` holds: its volume unit.
pub(crate) const fn volume_units(vessel: Vessel) -> u16 {
    match vessel {
        Vessel::Demitasse | Vessel::Twin => PHIAL_UNITS,
        Vessel::Mug => FLASK_UNITS,
        Vessel::TallGlass => TUBE_UNITS,
        Vessel::Carafe => DEMIJOHN_UNITS,
    }
}

/// What each product is served in, in [`Vessel::ALL`]'s order.
///
/// A `static` rather than a `match` that builds one, for the reason every draw
/// in this crate is one frame: a table this size assembled on a stack is a
/// stack frame the crate lints against.
static GLASSWARE: [(Glass, Option<Glass>); Vessel::ALL.len()] = [
    // Demitasse: one phial, mouth on the spout's column.
    (
        Glass {
            grid: PHIAL,
            x: 101,
            y: 18,
            rows: PHIAL_ROWS,
            trim: None,
        },
        None,
    ),
    // Twin: two phials straddling the spout, filled off the forked delivery
    // drawn in `fork`. They fill together because one nozzle feeds both.
    (
        Glass {
            grid: PHIAL,
            x: 96,
            y: 18,
            rows: PHIAL_ROWS_L,
            trim: None,
        },
        Some(Glass {
            grid: PHIAL,
            x: 106,
            y: 18,
            rows: PHIAL_ROWS_R,
            trim: None,
        }),
    ),
    // Mug: the round elixir flask, which is what this bench makes coffee into.
    (
        Glass {
            grid: FLASK,
            x: 97,
            y: 14,
            rows: FLASK_ROWS,
            trim: None,
        },
        None,
    ),
    // Tall glass: a graduated tube, with a sprig of herb over its rim so a
    // glass of hot water reads as the tea it is about to become.
    (
        Glass {
            grid: TUBE,
            x: 100,
            y: 12,
            rows: TUBE_ROWS,
            trim: Some((SPRIG, 106, 10)),
        },
        None,
    ),
    // Carafe: a demijohn, with a ring handle on its shoulder.
    (
        Glass {
            grid: DEMIJOHN,
            x: 96,
            y: 13,
            rows: DEMIJOHN_ROWS,
            trim: Some((RING, 111, 16)),
        },
        None,
    ),
];

/// What `vessel` is served in.
///
/// A reference into the table rather than a copy of two records: this crate
/// denies [`clippy::large_stack_frames`] and a `Glass` is four pointers and a
/// couple of coordinates, which a by-value pair of them puts on the caller's
/// frame twice over.
fn glassware(vessel: Vessel) -> &'static (Glass, Option<Glass>) {
    &GLASSWARE[vessel.index()]
}

/// Where the celebration's sparks sit, per vessel: either side of the glass,
/// clear of the nozzle, and off each other's row so the pair reads as two
/// sparks rather than as a bar.
const fn sparks_of(vessel: Vessel) -> &'static [(i32, i32)] {
    match vessel {
        Vessel::Demitasse => &[(96, 15), (109, 14)],
        Vessel::Twin => &[(92, 15), (113, 14)],
        Vessel::Mug => &[(93, 12), (112, 11)],
        Vessel::TallGlass => &[(95, 12), (110, 10)],
        Vessel::Carafe => &[(92, 12), (114, 11)],
    }
}

/// Where the wisp comes off the finished elixir, per vessel.
///
/// Beside the nozzle rather than under it — the delivery comes straight down
/// the mouth's own column, so a curl drawn there would rise into the plumbing.
const fn wisp_of(vessel: Vessel) -> (i32, i32) {
    match vessel {
        Vessel::Demitasse => (99, 14),
        Vessel::Twin => (98, 14),
        Vessel::Mug => (99, 10),
        Vessel::TallGlass => (97, 8),
        Vessel::Carafe => (98, 9),
    }
}

// -- the scene ---------------------------------------------------------------

/// Paint the alchemist's bench into `area`.
///
/// `beat` is the brewing screen's four-beat cycle, taken modulo 4 here so a
/// caller can hand over a free-running tick. `vessel` is what the machine said
/// it was making, as a shape; `fill` is read for its [`volume`](Fill::volume)
/// alone, in that vessel's own rows — this bench has one number to show and
/// shows it in one place.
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

    bench(target, canvas);
    wall(target, canvas, phase);
    clutter(target, canvas);
    mortar(target, canvas, beat, phase == Phase::Grinding);
    retort(target, canvas, phase, beat);
    worm(target, canvas, phase == Phase::Pouring, beat);

    let (left, right) = glassware(vessel);
    let right = right.as_ref();
    let filled = i32::from(fill.volume.min(units(left)));
    glasses(target, canvas, left, right, filled);

    if phase == Phase::Pouring {
        delivery(target, canvas, beat, left, right, filled);
    }

    runes(
        target,
        canvas,
        beat,
        matches!(phase, Phase::Pouring | Phase::Finishing),
    );

    if phase == Phase::Finishing {
        sparkle(target, canvas, beat, sparks_of(vessel), wisp_of(vessel));
    }
}

/// How many rows of liquid a glass holds.
fn units(glass: &Glass) -> u16 {
    u16::try_from(glass.rows.len()).unwrap_or(0)
}

/// The benchtop, and the speckled shadow under it.
#[inline(never)]
fn bench<D>(target: &mut D, canvas: Canvas)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.fill(target, 0, BENCH_Y, ART_W, 1);
    let mut x = 1;
    while x < ART_W {
        canvas.fill(target, x, BENCH_Y + 1, 1, 1);
        x += 2;
    }
}

/// What is pinned to the wall: the recipe, and the sigil for the work in hand.
#[inline(never)]
fn wall<D>(target: &mut D, canvas: Canvas, phase: Phase)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, SCROLL, SCROLL_X, SCROLL_Y);
    // The cord runs off the top of the stage, so the plate hangs from a ceiling
    // rather than from nothing.
    canvas.fill(target, CORD_X, 0, 1, SIGIL_Y);
    let sigil = match phase {
        Phase::Grinding => SIGIL_SALT,
        Phase::Heating => SIGIL_FIRE,
        Phase::Pouring => SIGIL_WATER,
        Phase::Finishing => SIGIL_SOL,
    };
    canvas.blit(target, sigil, SIGIL_X, SIGIL_Y);
}

/// What else is in the laboratory: three jars of ingredients, the books the
/// work is written in, an hourglass, and two things hung off the worm.
///
/// None of it animates and none of it means anything — it is there because a
/// bench with one apparatus on it and four feet of clear wood beside it is a
/// diagram, and this is meant to be a place somebody works. The two hanging
/// pieces are doing a second job: the worm runs along the top of the stage and
/// the bench along the bottom, and without something between them the middle of
/// the picture is a white rectangle.
#[inline(never)]
fn clutter<D>(target: &mut D, canvas: Canvas)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, JARS, JARS_X, JARS_Y);
    canvas.blit(target, BOOKS, BOOKS_X, BOOKS_Y);
    canvas.blit(target, HOURGLASS, HOURGLASS_X, HOURGLASS_Y);
    canvas.blit(target, HERBS, HERBS_X, HANG_Y);
    canvas.blit(target, LAMP, LAMP_X, HANG_Y);
}

/// The mortar, the skull beside it, the bottle past it, and the pestle.
///
/// The pestle is one sprite at two heights rather than two poses: a pestle is a
/// rod, and a rod that changed shape as it came down would be a rod nobody
/// could follow. Whole art pixels of travel, always.
#[inline(never)]
fn mortar<D>(target: &mut D, canvas: Canvas, beat: i32, active: bool)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, SKULL, SKULL_X, SKULL_Y);
    canvas.blit(target, BOTTLE, BOTTLE_X, BOTTLE_Y);
    canvas.blit(target, MORTAR, MORTAR_X, MORTAR_Y);

    let up = active && beat % 2 == 1;
    canvas.blit(
        target,
        PESTLE,
        PESTLE_X,
        if up { PESTLE_UP } else { PESTLE_DOWN },
    );

    // The husks only fly on the beat the pestle lands, which is the beat they
    // would have been knocked loose on.
    if active && !up {
        // Two beats of debris rather than one: the pair rises on the second
        // strike, which reads as a puff settling rather than as a blink.
        for (x, y) in HUSKS {
            canvas.blit(target, HUSK, x, y - beat / 2);
        }
    }
}

/// The retort on its tripod: the fire, the glass, the charge in it, and
/// whatever is rising through it.
#[inline(never)]
fn retort<D>(target: &mut D, canvas: Canvas, phase: Phase, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, ATHANOR, ATHANOR_X, ATHANOR_Y);

    // Lit or out — and out is a bed of embers rather than nothing, so the fire
    // has somewhere to have been.
    if matches!(phase, Phase::Heating | Phase::Pouring) {
        let flame = if beat % 2 == 0 { FLAME_A } else { FLAME_B };
        canvas.blit(target, flame, FIRE_X, FIRE_Y);
    } else {
        canvas.fill(target, FIRE_X, FIRE_Y + 2, FIRE_W, 1);
    }

    // The neck goes down before the body, so the shoulder covers its foot.
    canvas.fill(target, NECK_X - 1, NECK_TOP, 1, NECK_BOT - NECK_TOP + 1);
    canvas.fill(target, NECK_X + 1, NECK_TOP, 1, NECK_BOT - NECK_TOP + 1);
    canvas.blit(target, RETORT, RETORT_X, RETORT_Y);

    // The charge: a hard meniscus over a washed body, the same reading the
    // glassware uses, and static because it is what was put in rather than a
    // measurement of anything.
    canvas.fill(target, RETORT_X + 1, CHARGE_Y, 11, 1);
    canvas.wash(target, RETORT_X + 1, CHARGE_Y + 1, 11, 1);
    canvas.wash(target, RETORT_X + 2, CHARGE_Y + 2, 9, 1);

    if phase == Phase::Heating {
        boiling(target, canvas, beat);
    }
}

/// Heating: bubbles off the charge, and vapour climbing the neck.
#[inline(never)]
fn boiling<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    for (index, x) in BUBBLE_X.into_iter().enumerate() {
        let index = i32::try_from(index).unwrap_or(0);
        canvas.blit(target, DOT, x, BUBBLE_Y - (beat + index) % 3);
    }
    // One bead climbing the bore, a row a beat. Two of them filled three of the
    // neck's five rows at once, which drew a black chimney with a slot in it
    // rather than a tube with something moving up it.
    canvas.blit(target, DOT, NECK_X, NECK_BOT - beat % 4);
}

/// The worm condenser, and the run out of it to the nozzle.
///
/// Every turn is [`COIL_LOOP`] at [`COIL_PITCH`] columns, so consecutive loops
/// share a wall and the row of them reads as one coiled tube rather than as a
/// row of boxes. The straight run past the last turn is drawn the way this
/// stack draws every pipe: two walls and a bore between them.
#[inline(never)]
fn worm<D>(target: &mut D, canvas: Canvas, running: bool, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    for turn in 0..COIL_TURNS {
        canvas.blit(target, COIL_LOOP, COIL_X + turn * COIL_PITCH, COIL_Y);
    }
    // The straight run: over the top as far as the spout, then down it.
    canvas.fill(target, COIL_END, BORE_Y - 1, SPOUT_X - COIL_END + 2, 1);
    canvas.fill(target, COIL_END, BORE_Y + 1, SPOUT_X - COIL_END - 1, 1);
    canvas.fill(target, SPOUT_X - 1, BORE_Y + 1, 1, SPOUT_BOT - BORE_Y);
    canvas.fill(target, SPOUT_X + 1, BORE_Y, 1, SPOUT_BOT - BORE_Y + 1);
    // The nozzle flares, so where the tube stops and the fall starts is a shape
    // rather than a guess.
    canvas.fill(target, SPOUT_X - 2, SPOUT_BOT, 1, 1);
    canvas.fill(target, SPOUT_X + 2, SPOUT_BOT, 1, 1);

    if running {
        elixir(target, canvas, beat);
    }
}

/// Brewing: a bead in every turn of the worm and along the run, all stepping
/// together, which is what a flow looks like when the pipe cannot move.
#[inline(never)]
fn elixir<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let step = beat % 3;
    for turn in 0..COIL_TURNS {
        canvas.blit(target, DOT, COIL_X + turn * COIL_PITCH + 1 + step, BORE_Y);
    }
    let mut x = COIL_END + 1 + step;
    while x < SPOUT_X {
        canvas.blit(target, DOT, x, BORE_Y);
        x += 3;
    }
    let mut y = BORE_Y + 1 + step;
    while y <= SPOUT_BOT {
        canvas.blit(target, DOT, SPOUT_X, y);
        y += 3;
    }
}

/// Whatever is under the nozzle, with whatever is in it.
#[inline(never)]
fn glasses<D>(target: &mut D, canvas: Canvas, left: &Glass, right: Option<&Glass>, filled: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    glass(target, canvas, left, filled);
    if let Some(right) = right {
        glass(target, canvas, right, filled);
    }
}

/// One piece of glassware: its outline, its trim, and the elixir in it.
///
/// The meniscus is solid and everything under it is washed, for the reason both
/// other scenes give: the top line is the edge a person measures the level by
/// and has to be as hard as the glass's own walls, while a full vessel drawn
/// solid is a black shape with an outline round it. Here each row is its own
/// span, so the liquid narrows into the neck exactly as the glass does.
#[inline(never)]
fn glass<D>(target: &mut D, canvas: Canvas, glass: &Glass, filled: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, glass.grid, glass.x, glass.y);
    if let Some((grid, x, y)) = glass.trim {
        canvas.blit(target, grid, x, y);
    }
    let filled = filled.min(i32::try_from(glass.rows.len()).unwrap_or(0));
    for (index, (x, w)) in glass
        .rows
        .iter()
        .copied()
        .enumerate()
        .take(usize::try_from(filled).unwrap_or(0))
    {
        let y = FILL_BOT - i32::try_from(index).unwrap_or(0);
        if i32::try_from(index).unwrap_or(0) == filled - 1 {
            canvas.fill(target, x, y, w, 1);
        } else {
            canvas.wash(target, x, y, w, 1);
        }
    }
}

/// Brewing, the half of it that goes in front of the glass: the drip, and the
/// twin's fork.
///
/// The drip stops at the meniscus rather than at the floor, so the fall
/// visibly shortens as the glass fills.
#[inline(never)]
fn delivery<D>(
    target: &mut D,
    canvas: Canvas,
    beat: i32,
    left: &Glass,
    right: Option<&Glass>,
    filled: i32,
) where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let landing = Glass::landing(filled);
    match right {
        None => {
            let _ = left;
            drops(target, canvas, beat, SPOUT_X, DRIP_TOP, landing);
        }
        Some(right) => {
            // One nozzle, two phials: a trunk, a crossbar, and a drop down each
            // phial's own middle. Static across beats — only the drops move,
            // which is what keeps a fork from reading as a flicker.
            let l = left.x + 3;
            let r = right.x + 3;
            canvas.fill(target, SPOUT_X, DRIP_TOP, 1, 1);
            canvas.fill(target, l, DRIP_TOP + 1, r - l + 1, 1);
            drops(target, canvas, beat, l, DRIP_TOP + 2, landing);
            drops(target, canvas, beat, r, DRIP_TOP + 2, landing);
        }
    }
}

/// Two drops falling down one column, half a cycle apart.
#[inline(never)]
fn drops<D>(target: &mut D, canvas: Canvas, beat: i32, x: i32, top: i32, landing: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let span = landing - top;
    if span < 1 {
        return;
    }
    // Two drops half a fall apart, stepping two rows a beat. Half a fall,
    // because two drops one row apart are one long rod — which is exactly what
    // the first cut of this drew.
    let drops = if span >= 4 { 2 } else { 1 };
    for index in 0..drops {
        let y = top + (beat * 2 + index * span / 2) % span;
        if y < landing {
            canvas.blit(target, DRIP, x, y);
        }
    }
}

/// The two runes carved either side of the bench.
///
/// Always there — they are cut into the wood, not conjured — and they twinkle
/// by swapping between two solid forms once the work is running.
#[inline(never)]
fn runes<D>(target: &mut D, canvas: Canvas, beat: i32, alight: bool)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let glyph = if alight && beat % 2 == 1 {
        RUNE_B
    } else {
        RUNE_A
    };
    for (x, y) in RUNES {
        canvas.blit(target, glyph, x, y);
    }
}

/// Enjoy: sparks off the finished elixir, and one curl of steam off the top of
/// it.
///
/// The two sparks alternate *out of phase with each other* — one is a cross
/// while the other is a saltire — because two marks flickering in lockstep read
/// as the picture blinking rather than as two things twinkling.
#[inline(never)]
fn sparkle<D>(target: &mut D, canvas: Canvas, beat: i32, at: &[(i32, i32)], wisp: (i32, i32))
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    for (index, (x, y)) in at.iter().copied().enumerate() {
        let index = i32::try_from(index).unwrap_or(0);
        let star = if (beat + index) % 2 == 0 {
            SPARK_A
        } else {
            SPARK_B
        };
        canvas.blit(target, star, x, y);
    }
    let curl = if beat % 2 == 0 { WISP_A } else { WISP_B };
    canvas.blit(target, curl, wisp.0, wisp.1);
}

// -- sprites -----------------------------------------------------------------

/// The recipe scroll pinned over the bench: two rolled ends and three lines of
/// a hand nobody can read from a kitchen — 15x7 art px.
///
/// Open at the top and bottom on purpose. A parchment with a border round it is
/// a plaque; a parchment is a sheet between two rolls.
#[rustfmt::skip]
const SCROLL: &[&str] = &[
    "##...........##",
    "##.#########.##",
    "##...........##",
    "##.#######...##",
    "##...........##",
    "##.####.####.##",
    "##...........##",
];

/// Salt: the bench is grinding — 7x7 art px.
#[rustfmt::skip]
const SIGIL_SALT: &[&str] = &[
    "..###..",
    ".#...#.",
    "#.....#",
    "#######",
    "#.....#",
    ".#...#.",
    "..###..",
];

/// Fire: the retort is heating — 7x7 art px.
#[rustfmt::skip]
const SIGIL_FIRE: &[&str] = &[
    "...#...",
    "...#...",
    "..#.#..",
    "..#.#..",
    ".#...#.",
    ".#...#.",
    "#######",
];

/// Water: the elixir is running — 7x7 art px.
#[rustfmt::skip]
const SIGIL_WATER: &[&str] = &[
    "#######",
    ".#...#.",
    ".#...#.",
    "..#.#..",
    "..#.#..",
    "...#...",
    "...#...",
];

/// Sol — gold, the Great Work completed: there is coffee — 7x7 art px.
#[rustfmt::skip]
const SIGIL_SOL: &[&str] = &[
    "..###..",
    ".#...#.",
    "#.###.#",
    "#.###.#",
    "#.###.#",
    ".#...#.",
    "..###..",
];

/// The memento mori on the bench. Its sockets and nose are forced paper, so it
/// reads as a skull rather than as a blot — 7x6 art px.
#[rustfmt::skip]
const SKULL: &[&str] = &[
    ".#####.",
    "#######",
    "#oo#oo#",
    "###o###",
    ".#####.",
    ".#.#.#.",
];

/// A stoppered bottle of something, standing by the fire — 4x4 art px.
#[rustfmt::skip]
const BOTTLE: &[&str] = &[
    ".##.",
    "#..#",
    "#--#",
    "####",
];

/// The mortar: a solid lip, thin walls under it, a floor of grounds and a foot
/// — 15x7 art px.
///
/// The lip is one unbroken row and the walls under it are one pixel, which is
/// the arrangement that survived two drafts: a bowl outlined thickly all the
/// way round closes up into a blot at this scale, and a bowl with no lip at all
/// stops reading as a bowl the moment the pestle is inside it. The lip is the
/// silhouette; everything else can be thin.
#[rustfmt::skip]
const MORTAR: &[&str] = &[
    "#############",
    "#...........#",
    "#...........#",
    ".#.........#.",
    ".#---------#.",
    "..#-------#..",
    "..#########..",
    "...#######...",
];

/// The athanor: a brick furnace with an arched mouth for the fire — 15x5 art
/// px.
#[rustfmt::skip]
const ATHANOR: &[&str] = &[
    "###############",
    "####.......####",
    "###.........###",
    "###.........###",
    "###############",
];

/// The pestle, leaning into the bowl. One sprite at two heights, because a rod
/// that changed shape on its way down is a rod nobody can follow — 6x9 art px.
#[rustfmt::skip]
const PESTLE: &[&str] = &[
    "....##",
    "....##",
    "...##.",
    "...##.",
    "..##..",
    "..##..",
    ".####.",
    "######",
    ".####.",
];

/// A husk knocked out of the mortar — 2x1 art px.
#[rustfmt::skip]
const HUSK: &[&str] = &[
    "##",
];

/// The retort: a round-bottomed flask that tapers one pixel a row into its
/// neck, so the silhouette is a curve rather than a dome — 13x11 art px.
#[rustfmt::skip]
const RETORT: &[&str] = &[
    ".....###.....",
    "....#...#....",
    "...#.....#...",
    "..#.......#..",
    ".#.........#.",
    "#...........#",
    "#...........#",
    "#...........#",
    "#...........#",
    ".#.........#.",
    "..#########..",
];

/// The fire under the tripod, first flicker. Its bottom row is the bed of
/// embers, which is why the two frames only differ above it — 7x3 art px.
#[rustfmt::skip]
const FLAME_A: &[&str] = &[
    ".#...#.",
    "###.###",
    "#######",
];

/// The fire under the tripod, second flicker: the tips move inwards, which is
/// what a flame does and a shifted copy of the same tongues does not — 7x3 art
/// px.
#[rustfmt::skip]
const FLAME_B: &[&str] = &[
    "..#.#..",
    ".#####.",
    "#######",
];

/// One turn of the worm condenser. Laid at [`COIL_PITCH`] they share walls, and
/// the row of them reads as a coil — 5x5 art px.
#[rustfmt::skip]
const COIL_LOOP: &[&str] = &[
    ".###.",
    "#...#",
    "#...#",
    "#...#",
    ".###.",
];

/// One art pixel: a bubble, a bead of vapour, a bead of elixir — 1x1 art px.
#[rustfmt::skip]
const DOT: &[&str] = &[
    "#",
];

/// A drop falling out of the nozzle — 1x2 art px.
#[rustfmt::skip]
const DRIP: &[&str] = &[
    "#",
    "#",
];

/// A rune cut into the bench, at rest — 5x5 art px.
#[rustfmt::skip]
const RUNE_A: &[&str] = &[
    "#...#",
    ".#.#.",
    "..#..",
    "..#..",
    "..#..",
];

/// The same rune with its stem struck through. The glyph is unchanged between
/// the two, so the twinkle reads as the rune catching light rather than as two
/// different marks — 5x5 art px.
#[rustfmt::skip]
const RUNE_B: &[&str] = &[
    "#...#",
    ".#.#.",
    "#####",
    "..#..",
    "..#..",
];

/// A spark off the finished elixir — 3x3 art px.
#[rustfmt::skip]
const SPARK_A: &[&str] = &[
    ".#.",
    "###",
    ".#.",
];

/// The same spark, turned — 3x3 art px.
#[rustfmt::skip]
const SPARK_B: &[&str] = &[
    "#.#",
    ".#.",
    "#.#",
];

/// A curl of steam off the finished elixir — 3x4 art px.
#[rustfmt::skip]
const WISP_A: &[&str] = &[
    "..#",
    ".#.",
    "#..",
    ".#.",
];

/// The same curl, leaning the other way — 3x4 art px.
#[rustfmt::skip]
const WISP_B: &[&str] = &[
    "#..",
    ".#.",
    "..#",
    ".#.",
];

/// A sprig of leaf over the tall tube's rim, stem down into the mouth, so a
/// glass of hot water reads as the tea it is about to become — 4x3 art px.
#[rustfmt::skip]
const SPRIG: &[&str] = &[
    ".###",
    "###.",
    "#...",
];

/// A ring handle on the demijohn's shoulder — 3x5 art px.
#[rustfmt::skip]
const RING: &[&str] = &[
    "##.",
    "..#",
    "..#",
    "..#",
    "##.",
];

/// Three jars of ingredients: two stoppered and one open, at three heights.
///
/// Jars rather than the rack of test tubes this started as — three tubes an art
/// pixel wide with an art pixel between them is a picket fence at any distance,
/// and what tells glassware apart at this size is silhouette — 15x6 art px.
#[rustfmt::skip]
const JARS: &[&str] = &[
    ".##....##......",
    "####..####.....",
    "#--#..#--#.####",
    "#--#..#--#.#--#",
    "#--#..#--#.#--#",
    "####..####.####",
];

/// The stack of books the work is written in — 13x5 art px.
#[rustfmt::skip]
const BOOKS: &[&str] = &[
    "..#########..",
    "..#-------#..",
    ".###########.",
    ".#---------#.",
    "#############",
];

/// Coffee cherries drying on a string off the worm — 5x10 art px.
///
/// A string of beads rather than the bunch of herbs this started as: a solid
/// five-by-three bundle at this scale is an ink blot, and three separated beads
/// on a thread read as three things hanging from one thread.
#[rustfmt::skip]
const HERBS: &[&str] = &[
    "..#..",
    ".###.",
    ".###.",
    "..#..",
    ".###.",
    ".###.",
    "..#..",
    ".###.",
    ".###.",
    "..#..",
];

/// A censer on a chain, hung off the worm further along — 7x12 art px.
#[rustfmt::skip]
const LAMP: &[&str] = &[
    "...#...",
    "...#...",
    "..#.#..",
    ".#...#.",
    "#.....#",
    "#-----#",
    "#-----#",
    "#-----#",
    "#-----#",
    ".#---#.",
    "..###..",
    "...#...",
];

/// The hourglass. It measures nothing this screen knows about; it is what an
/// alchemist's bench has on it — 9x12 art px.
#[rustfmt::skip]
const HOURGLASS: &[&str] = &[
    "#########",
    ".#-----#.",
    "..#---#..",
    "...#-#...",
    "....#....",
    "....#....",
    "...#.#...",
    "..#...#..",
    ".#..-..#.",
    "#..---..#",
    "#.-----.#",
    "#########",
];

/// The phial: an espresso's glass, and each half of the twin — 7x8 art px.
#[rustfmt::skip]
const PHIAL: &[&str] = &[
    "##...##",
    ".#...#.",
    ".#...#.",
    "#.....#",
    "#.....#",
    "#.....#",
    ".#...#.",
    "..###..",
];

/// The round elixir flask: what a plain coffee lands in — 15x12 art px.
#[rustfmt::skip]
const FLASK: &[&str] = &[
    "....##...##....",
    ".....#...#.....",
    ".....#...#.....",
    "....#.....#....",
    "...#.......#...",
    "..#.........#..",
    ".#...........#.",
    "#.............#",
    "#.............#",
    "#.............#",
    ".#...........#.",
    "..###########..",
];

/// The tall tube, for hot water — 9x14 art px.
#[rustfmt::skip]
const TUBE: &[&str] = &[
    "##.....##",
    ".#.....#.",
    ".#.....#.",
    ".#.....#.",
    ".#.....#.",
    ".#.....#.",
    ".#.....#.",
    ".#.....#.",
    ".#.....#.",
    ".#.....#.",
    ".#.....#.",
    ".#.....#.",
    ".#.....#.",
    "..#####..",
];

/// The demijohn, for a pot — 17x13 art px.
#[rustfmt::skip]
const DEMIJOHN: &[&str] = &[
    ".....##...##.....",
    "......#...#......",
    ".....#.....#.....",
    "...##.......##...",
    "..#...........#..",
    ".#.............#.",
    "#...............#",
    "#...............#",
    "#...............#",
    "#...............#",
    "#...............#",
    ".#.............#.",
    "..#############..",
];

/// The phial's interior, bottom row first. See [`Glass::rows`].
#[rustfmt::skip]
const PHIAL_ROWS: &[(i32, i32)] = &[
    (103, 3), (102, 5), (102, 5), (102, 5), (103, 3), (103, 3),
];

/// The twin's left phial, five columns further left.
#[rustfmt::skip]
const PHIAL_ROWS_L: &[(i32, i32)] = &[
    (98, 3), (97, 5), (97, 5), (97, 5), (98, 3), (98, 3),
];

/// The twin's right phial, five columns further right.
#[rustfmt::skip]
const PHIAL_ROWS_R: &[(i32, i32)] = &[
    (108, 3), (107, 5), (107, 5), (107, 5), (108, 3), (108, 3),
];

/// The elixir flask's interior: a belly, shoulders, and a neck the last two
/// rows climb into.
#[rustfmt::skip]
const FLASK_ROWS: &[(i32, i32)] = &[
    (99, 11), (98, 13), (98, 13), (98, 13), (99, 11),
    (100, 9), (101, 7), (102, 5), (103, 3), (103, 3),
];

/// The tall tube's interior: twelve identical rows, which is what makes it the
/// finest reading on the bench.
#[rustfmt::skip]
const TUBE_ROWS: &[(i32, i32)] = &[
    (102, 5), (102, 5), (102, 5), (102, 5), (102, 5), (102, 5),
    (102, 5), (102, 5), (102, 5), (102, 5), (102, 5), (102, 5),
];

/// The demijohn's interior.
#[rustfmt::skip]
const DEMIJOHN_ROWS: &[(i32, i32)] = &[
    (98, 13), (97, 15), (97, 15), (97, 15), (97, 15), (97, 15),
    (98, 13), (99, 11), (101, 7), (102, 5), (103, 3),
];

#[cfg(test)]
mod tests {
    use coffee_core::brew::Phase;

    use super::super::check::{dimensions, frame, is_solid, stage};
    use super::super::harness::Recorder;
    use super::*;

    /// Every phase, in the order the work is done.
    const PHASES: [Phase; 4] = [
        Phase::Grinding,
        Phase::Heating,
        Phase::Pouring,
        Phase::Finishing,
    ];

    /// A draw target that keeps the pixels, one character per art pixel.
    ///
    /// [`Recorder`] counts ink and boxes it, which answers "did anything
    /// escape" and cannot answer "is this the same picture" — two frames with
    /// the same amount of ink in the same bounding box are not the same frame.
    /// This one is drawn at scale 1, so one cell *is* one art pixel.
    struct Sheet {
        cells: [[u8; 120]; 28],
    }

    impl Dimensions for Sheet {
        fn bounding_box(&self) -> Rectangle {
            Rectangle::new(Point::zero(), Size::new(120, 28))
        }
    }

    impl DrawTarget for Sheet {
        type Color = embedded_graphics::pixelcolor::BinaryColor;
        type Error = core::convert::Infallible;

        fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
        where
            I: IntoIterator<Item = Pixel<Self::Color>>,
        {
            use embedded_graphics::pixelcolor::BinaryColor;
            for Pixel(point, colour) in pixels {
                if (0..120).contains(&point.x) && (0..28).contains(&point.y) {
                    let mark = if colour == BinaryColor::On {
                        b'#'
                    } else {
                        b' '
                    };
                    let row = usize::try_from(point.y).unwrap();
                    let column = usize::try_from(point.x).unwrap();
                    self.cells[row][column] = mark;
                }
            }
            Ok(())
        }
    }

    /// The scene at one point of its space, as 120x28 characters.
    fn sheet(phase: Phase, beat: u32, vessel: Vessel, volume: u16) -> [[u8; 120]; 28] {
        let mut target = Sheet {
            cells: [[b' '; 120]; 28],
        };
        draw(
            &mut target,
            Rectangle::new(Point::zero(), Size::new(120, 28)),
            phase,
            beat,
            vessel,
            Fill {
                progress: 0,
                volume,
            },
        );
        target.cells
    }

    #[test]
    fn every_sprite_is_the_rectangle_it_was_drawn_as() {
        for (name, sprite, width, height) in [
            ("SCROLL", SCROLL, 15, 7),
            ("SIGIL_SALT", SIGIL_SALT, 7, 7),
            ("SIGIL_FIRE", SIGIL_FIRE, 7, 7),
            ("SIGIL_WATER", SIGIL_WATER, 7, 7),
            ("SIGIL_SOL", SIGIL_SOL, 7, 7),
            ("SKULL", SKULL, 7, 6),
            ("BOTTLE", BOTTLE, 4, 4),
            ("MORTAR", MORTAR, 13, 8),
            ("HERBS", HERBS, 5, 10),
            ("LAMP", LAMP, 7, 12),
            ("ATHANOR", ATHANOR, 15, 5),
            ("PESTLE", PESTLE, 6, 9),
            ("HUSK", HUSK, 2, 1),
            ("RETORT", RETORT, 13, 11),
            ("FLAME_A", FLAME_A, 7, 3),
            ("FLAME_B", FLAME_B, 7, 3),
            ("JARS", JARS, 15, 6),
            ("BOOKS", BOOKS, 13, 5),
            ("HOURGLASS", HOURGLASS, 9, 12),
            ("COIL_LOOP", COIL_LOOP, 5, 5),
            ("DOT", DOT, 1, 1),
            ("DRIP", DRIP, 1, 2),
            ("RUNE_A", RUNE_A, 5, 5),
            ("RUNE_B", RUNE_B, 5, 5),
            ("SPARK_A", SPARK_A, 3, 3),
            ("SPARK_B", SPARK_B, 3, 3),
            ("WISP_A", WISP_A, 3, 4),
            ("WISP_B", WISP_B, 3, 4),
            ("SPRIG", SPRIG, 4, 3),
            ("RING", RING, 3, 5),
            ("PHIAL", PHIAL, 7, 8),
            ("FLASK", FLASK, 15, 12),
            ("TUBE", TUBE, 9, 14),
            ("DEMIJOHN", DEMIJOHN, 17, 13),
        ] {
            dimensions(name, sprite, width, height);
        }
    }

    #[test]
    fn nothing_that_changes_between_beats_is_washed() {
        // The ghosting rule: every sprite this scene swaps for another between
        // beats, or walks across the stage, has to be solid. The washes left
        // are the mortar's stone, the bottle, the retort's charge and the
        // elixir's body — none of which moves with a beat.
        for (name, sprite) in [
            ("PESTLE", PESTLE),
            ("HUSK", HUSK),
            ("FLAME_A", FLAME_A),
            ("FLAME_B", FLAME_B),
            ("DOT", DOT),
            ("DRIP", DRIP),
            ("RUNE_A", RUNE_A),
            ("RUNE_B", RUNE_B),
            ("SPARK_A", SPARK_A),
            ("SPARK_B", SPARK_B),
            ("WISP_A", WISP_A),
            ("WISP_B", WISP_B),
            ("SIGIL_SALT", SIGIL_SALT),
            ("SIGIL_FIRE", SIGIL_FIRE),
            ("SIGIL_WATER", SIGIL_WATER),
            ("SIGIL_SOL", SIGIL_SOL),
        ] {
            is_solid(name, sprite);
        }
    }

    #[test]
    fn every_glass_is_the_shape_its_interior_claims() {
        // The one thing a hand-written row table can get wrong is describing a
        // different glass from the one drawn, so read each span back out of the
        // outline: walls either side, nothing but interior between them, and a
        // bottom row on the bench.
        for vessel in Vessel::ALL {
            let (left, right) = glassware(vessel);
            let right = right.as_ref();
            let name = vessel.name();
            for glass in [Some(left), right].into_iter().flatten() {
                let rows = i32::try_from(glass.grid.len()).unwrap();
                assert_eq!(glass.y + rows - 1, BENCH_Y - 1, "{name}: not on the bench");
                assert_eq!(
                    u16::try_from(glass.rows.len()).unwrap(),
                    volume_units(vessel),
                    "{name}: its table is not its unit count"
                );
                for (index, (x, w)) in glass.rows.iter().copied().enumerate() {
                    let y = FILL_BOT - i32::try_from(index).unwrap();
                    let row = glass.grid[usize::try_from(y - glass.y).unwrap()].as_bytes();
                    let first = usize::try_from(x - glass.x).unwrap();
                    assert_eq!(row[first - 1], b'#', "{name} row {y}: no wall to the left");
                    assert_eq!(
                        row[first + usize::try_from(w).unwrap()],
                        b'#',
                        "{name} row {y}: no wall to the right"
                    );
                    for cell in &row[first..first + usize::try_from(w).unwrap()] {
                        assert_eq!(*cell, b'.', "{name} row {y}: solid where liquid goes");
                    }
                }
                // A full glass still has a mouth over it. Every one of these
                // is open at the top — that is how the drip gets in — so the
                // claim worth making is not that there is a rim but that the
                // meniscus of a full one lands *inside* the outline, with at
                // least one row of air between it and the lip.
                let top = FILL_BOT - i32::try_from(glass.rows.len()).unwrap() + 1;
                assert!(top > glass.y, "{name}: a full glass is over its own lip");
            }
        }
    }

    #[test]
    fn every_mouth_is_under_the_nozzle() {
        // The plumbing is one column and the glassware is a table: a vessel
        // whose mouth was anywhere else is one the bench drips beside. The twin
        // is the exception that proves it — its fork is what puts a drop over
        // each phial's own middle.
        for vessel in Vessel::ALL {
            let (left, right) = glassware(vessel);
            let right = right.as_ref();
            let name = vessel.name();
            match right {
                None => {
                    let (x, w) = left.rows[left.rows.len() - 1];
                    assert!(
                        x <= SPOUT_X && SPOUT_X < x + w,
                        "{name}: its mouth is not under the nozzle"
                    );
                }
                Some(right) => {
                    // Symmetrical about the nozzle, or one phial fills first.
                    assert_eq!(
                        SPOUT_X - (left.x + 3),
                        (right.x + 3) - SPOUT_X,
                        "{name}: the fork is lopsided"
                    );
                }
            }
            // And the glass starts below the nozzle's lip, so the drip has air
            // to fall through rather than starting inside the glass.
            assert!(left.y >= DRIP_TOP, "{name}: stands in the nozzle");
            // Every mouth is *open* on the column the drop comes down. Obvious
            // until it is not: the first elixir flask drawn here had a solid
            // row across its rim, which drew a lidded jar and swallowed the
            // pour without a test noticing.
            for glass in [Some(left), right].into_iter().flatten() {
                let column = if right.is_some() {
                    glass.x + 3
                } else {
                    SPOUT_X
                };
                assert_eq!(
                    glass.grid[0].as_bytes()[usize::try_from(column - glass.x).unwrap()],
                    b'.',
                    "{name}: its mouth is capped"
                );
            }
        }
    }

    #[test]
    fn nothing_leaves_the_stage_at_any_vessel_phase_beat_or_fill() {
        for vessel in Vessel::ALL {
            for phase in PHASES {
                for beat in 0..8u32 {
                    for volume in 0..=volume_units(vessel) {
                        let fill = Fill {
                            progress: 0,
                            volume,
                        };
                        let mut target = Recorder::new(frame());
                        draw(&mut target, stage(), phase, beat, vessel, fill);
                        assert!(
                            target.drawn() > 0,
                            "{vessel:?} {phase:?} beat {beat} fill {fill:?} drew nothing"
                        );
                        assert!(
                            target.stayed_within(stage()),
                            "{vessel:?} {phase:?} beat {beat} fill {fill:?} left the stage: {:?}",
                            target.touched()
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_fill_beyond_the_glass_is_clamped_rather_than_spilt() {
        for vessel in Vessel::ALL {
            let mut full = Recorder::new(frame());
            let mut over = Recorder::new(frame());
            draw(
                &mut full,
                stage(),
                Phase::Finishing,
                0,
                vessel,
                Fill {
                    progress: 0,
                    volume: volume_units(vessel),
                },
            );
            draw(
                &mut over,
                stage(),
                Phase::Finishing,
                0,
                vessel,
                Fill {
                    progress: u16::MAX,
                    volume: u16::MAX,
                },
            );
            assert_eq!(full.drawn(), over.drawn(), "{vessel:?}");
            assert_eq!(full.touched(), over.touched(), "{vessel:?}");
        }
    }

    #[test]
    fn a_beat_past_the_cycle_is_the_same_frame_as_the_beat_itself() {
        for vessel in Vessel::ALL {
            for phase in PHASES {
                for beat in 0..4u32 {
                    let fill = Fill {
                        progress: 0,
                        volume: volume_units(vessel) / 2,
                    };
                    let mut first = Recorder::new(frame());
                    let mut again = Recorder::new(frame());
                    draw(&mut first, stage(), phase, beat, vessel, fill);
                    draw(&mut again, stage(), phase, beat + 4, vessel, fill);
                    assert_eq!(
                        first.drawn(),
                        again.drawn(),
                        "{vessel:?} {phase:?} beat {beat}"
                    );
                    assert_eq!(
                        first.touched(),
                        again.touched(),
                        "{vessel:?} {phase:?} beat {beat}"
                    );
                }
            }
        }
    }

    #[test]
    fn every_phase_draws_a_different_picture() {
        // Four phases have to be four pictures, or the badge underneath is
        // carrying the whole screen. Compared pixel for pixel at one beat and
        // one fill, which is the hardest case: whatever differs here differs
        // without motion.
        let mut seen: Vec<[[u8; 120]; 28]> = Vec::new();
        for phase in PHASES {
            let frame = sheet(phase, 0, Vessel::Mug, 5);
            assert!(!seen.contains(&frame), "{phase:?} draws an earlier phase");
            seen.push(frame);
        }
    }

    /// Print the scene as 120x28 characters, for looking at while it is being
    /// drawn. `cargo test -p coffee-screens alchemist -- --ignored --nocapture`.
    #[test]
    #[ignore = "a drawing aid, not an assertion"]
    fn ascii() {
        for (phase, name) in PHASES.into_iter().zip(["GRIND", "HEAT", "POUR", "ENJOY"]) {
            for beat in 0..4u32 {
                println!("== {name} beat {beat}");
                for row in sheet(phase, beat, Vessel::Mug, 5) {
                    println!("{}", core::str::from_utf8(&row).unwrap());
                }
            }
        }
    }
}
