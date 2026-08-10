//! The bean brigade: the beans make the coffee themselves.
//!
//! Nobody is standing at this machine. A crowd of bean-people — nine art pixels
//! wide, white-bodied, with a black contour, two black dot eyes and the crease
//! a coffee bean actually has — run it, and the four phases are four shifts of
//! their working day. They queue along the counter, climb a ladder to a gantry
//! and dive one per beat into the hopper; the ones who did not jump warm
//! themselves at the boiler's fire like a campfire; one of them stands on the
//! pipe cranking the valve while a bucket brigade tops the boiler up behind it;
//! and when the cup is more than half full **one of them surfaces in it**, arms
//! up, riding the coffee it went into the hopper to become.
//!
//! # How a bean is drawn
//!
//! White interior, one art pixel of black contour, black features — the same
//! construction as [`clawd`](super::clawd) and the machine, because ink on this
//! stage is *edges*. The first draft inverted it (solid black bodies with
//! knocked-out white features) and paid for it twice: three white marks in a
//! black round head is the skull pictogram and has no other reading, and
//! sixteen solid black figures were the highest-contrast marks on a stage whose
//! job is to point at a cup.
//!
//! ```text
//! ..#####..   a narrower crown, so the head reads as a head
//! .#ooooo#.
//! .#o#o#o#.   two eyes, one white pixel apart
//! .#oo#oo#.   the crease, running down between them
//! .#oo#oo#.
//! .#ooooo#.
//! ..#####..
//! ...#.#...   legs
//! ```
//!
//! A white body needs seven columns to hold two eyes that are separated from
//! each other *and* from the walls — five is not enough, which is what sets the
//! sprite at 9x8 and the queue's stride at [`QUEUE_STEP`].
//!
//! Everything else is four levers, all whole-pixel: where the two arm pixels
//! sit (column 0 or 8, over two rows), whether the legs are together or spread,
//! whether the whole sprite is blitted a row higher, and — for the dive — the
//! body upside down. Adjacent beans in a queue are deliberately out of step
//! (`(index + beat) % 2`), because a queue in lockstep reads as one wide object
//! rather than as a crowd.
//!
//! # One wash, and it is the coffee
//!
//! No sprite in this module carries a `+`. The only half-tone field on the
//! stage is the liquid, painted by [`Canvas::wash`](super::Canvas::wash), which
//! is what makes the cup the darkest thing on the glass and therefore the first
//! thing found. The boiler holds water and says so with a **solid waterline**
//! rather than with a shaded belly: a second grey field the size of the cup,
//! sitting a metre from it and never moving, is a decoy gauge — the eye picks
//! it about half the time. `no_sprite_carries_a_half_tone_field` is that rule
//! as a test.
//!
//! The `-` quarter marks are not fields: they are the one-pixel inner edge every
//! box in this gallery carries down its right wall and along its floor, the same
//! hand-applied shading `clawd`'s mug, kettle and grinder use.
//!
//! # What never moves
//!
//! The counter ([`GROUND_Y`]), whatever cup is standing on it, and — in **all
//! four phases** — the trestle at [`TANK_X`], [`TRESTLE_Y`]. The grinder and the
//! boiler are two machines of the same width standing on the same bench, so a
//! phase change is a change of what is on the bench, not a change of world.
//!
//! Every full-size vessel reaches the same rim row, because they all have to
//! stand under one spout; a carafe holds more than a mug by being *wider*, not
//! taller, which is also true of carafes.
//!
//! # What is the caller's
//!
//! The level, and only the level. This scene has no second progress signal (a
//! pipe has one; a crowd does not), so [`Fill::progress`] is nothing to it and
//! [`Fill::volume`] is drawn exactly as handed over, in whichever
//! [`Vessel`]'s rows. Everything that moves — the queues, the dive, the fire,
//! the wheel, the bucket — cycles with the beat and asserts only that the board
//! is still watching. The queues in particular are *loops*: lattices spaced
//! [`QUEUE_GAP`] stepping [`QUEUE_STEP`] a beat, so beat 4 is beat 0 exactly. A
//! queue that really got shorter would be a progress bar in a costume.
//!
//! The one thing derived from the level is the swimmer, and it is derived
//! rather than invented: it surfaces at [`SWIM_NUM`]/[`SWIM_DEN`] of whatever
//! the vessel holds and sinks as the cup fills, so a blind brew — a third,
//! always — never sees it.

use coffee_core::brew::Phase;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;
use epd_ui::ToneColor;

use super::{ART_W, Canvas, Fill, Vessel};

// -- layout, in art pixels ---------------------------------------------------
//
// Placed by eye against sprites of exactly these sizes, like the other scenes'
// anchors: constants rather than arithmetic relating them, because the
// arithmetic that would relate them is arithmetic nobody performed.

/// A bean's sprite width. Seven columns of body plus an arm column each side.
const BEAN_W: i32 = 9;
/// A bean's sprite height.
const BEAN_H: i32 = 8;

/// The countertop, and the speckled row of shadow under it.
pub(crate) const GROUND_Y: i32 = 26;

/// The bottom row of anything standing on the counter.
const COUNTER_TOP: i32 = GROUND_Y - 1;

/// Where a bean standing on the counter starts.
const COUNTER_Y: i32 = COUNTER_TOP - BEAN_H + 1;

/// The lowest row liquid can occupy, in any of the five vessels.
///
/// One number for all of them: a vessel's base row sits on [`COUNTER_TOP`] and
/// the liquid is the row above it, which is what makes a level comparable
/// across a phase change even though the cup around it changed shape.
const FILL_BOT: i32 = COUNTER_TOP - 1;

/// The rim every full-size vessel reaches, so they all fit under one spout.
const RIM_Y: i32 = 14;
/// The espresso cup's rim, which is lower because an espresso cup is smaller.
const SMALL_RIM_Y: i32 = 17;

/// The column the pour comes down, two art pixels wide.
///
/// Inside the fill span of all five vessels — asserted, because a spout that
/// missed one of them would be a scene that only worked for coffee.
const STREAM_X: i32 = 104;
/// How wide the pour is.
const STREAM_W: i32 = 2;
/// The row the pour leaves the spout's mouth on.
const POUR_TOP: i32 = 12;

// -- the gantry, and the two queues on it ------------------------------------

/// The gantry plank's top surface — where the upper queue's feet land.
const PLANK_Y: i32 = 9;
/// The plank's first column, over the ladder.
const PLANK_X: i32 = 44;
/// Where the fixed plank ends and the springboard begins.
const BOARD_X: i32 = 68;
/// One past the springboard's tip: a bean's length of it, and a pixel to stand
/// on.
const BOARD_END: i32 = BOARD_X + BEAN_W + 1;

/// The ladder's two rails.
const LADDER: (i32, i32) = (43, 53);
/// The rows its rungs are on.
const RUNGS: [i32; 3] = [13, 18, 23];
/// Where the bean on the ladder hangs.
const CLIMBER: (i32, i32) = (44, 12);

/// A queue: where its lattice starts, and the columns a bean in it is drawn
/// between.
///
/// The lattice runs past both ends of that window on purpose. Four
/// [`QUEUE_STEP`]s is one [`QUEUE_GAP`], so the lattice at beat 4 is the
/// lattice at beat 0 — but only if there is always another bean waiting off
/// each end to take the place of the one that left.
struct Queue {
    /// The first lattice point, at beat 0.
    from: i32,
    /// How many lattice points to consider.
    count: i32,
    /// The leftmost column a bean is drawn at.
    left: i32,
    /// The rightmost.
    right: i32,
    /// The row the bean's sprite starts on when its legs are down.
    y: i32,
}

/// The queue on the counter, shuffling right towards the ladder.
const FLOOR_QUEUE: Queue = Queue {
    from: -30,
    count: 8,
    left: -9,
    right: 38,
    y: COUNTER_Y,
};

/// The beans still walking in to the fire while the boiler heats. The same
/// lattice, so they wrap the same way; a shorter window, because they are a
/// straggle rather than a queue.
const LATE_QUEUE: Queue = Queue {
    from: -30,
    count: 6,
    left: -9,
    right: 26,
    y: COUNTER_Y,
};

/// The queue up on the gantry, shuffling right towards the board.
const GANTRY_QUEUE: Queue = Queue {
    from: 30,
    count: 5,
    left: 42,
    right: 65,
    y: PLANK_Y - BEAN_H,
};

/// How far apart the beans in a queue stand.
const QUEUE_GAP: i32 = 12;
/// How far a queue shuffles in one beat. Four of these is one [`QUEUE_GAP`],
/// which is why beat 4 is beat 0.
const QUEUE_STEP: i32 = 3;

/// Where the diver is on each of the four beats: crouched on the tip, up,
/// head-down, and two feet above the mouth.
const CROUCH_AT: (i32, i32) = (69, 2);
/// See [`CROUCH_AT`].
const LEAP_AT: (i32, i32) = (73, 1);
/// See [`CROUCH_AT`].
const DIVE_AT: (i32, i32) = (77, 5);
/// See [`CROUCH_AT`].
const SUNK_AT: (i32, i32) = (77, 11);

/// The grinder's top-left. Same columns as the boiler, on the same trestle.
const GRINDER_X: i32 = 68;
/// See [`GRINDER_X`].
const GRINDER_Y: i32 = 12;
/// The burr chamber's floor: where the grounds pile up, and how wide.
const PILE: (i32, i32, i32) = (75, 18, 9);
/// The beans that never made it up the ladder, in a heap on the counter.
const HEAP: [(i32, i32); 2] = [(57, 23), (61, 23)];
/// The bean on the counter cheering the divers on.
const SPOTTER: (i32, i32) = (90, COUNTER_Y);

// -- the bench, and what stands on it ----------------------------------------

/// The boiler's top-left, and the column the trestle under it starts at.
const TANK_X: i32 = 68;
/// See [`TANK_X`].
const TANK_Y: i32 = 4;
/// The trestle, drawn in every phase — the one piece of geometry that is
/// identical in all four, so a phase change is a change of what is on the
/// bench rather than a change of world.
const TRESTLE_Y: i32 = 20;
/// Where the fire sits, between the trestle's legs and clear of both, so that
/// no bean is ever standing in flames.
const FIRE_AT: (i32, i32) = (75, 21);
/// Steam off the boiler's lid while it heats.
///
/// One wisp, over the middle of the lid. Two of them — at either end, or
/// overlapping — came back as a pair of horns growing out of the boiler; there
/// is only room for four rows above the lid and one plume is what fits in it.
const LID_STEAM: [(i32, i32); 1] = [(77, 0)];

/// The pipe out of the boiler: its top row, and the columns it spans.
const PIPE_Y: i32 = 8;
/// See [`PIPE_Y`].
const PIPE_X0: i32 = 90;
/// See [`PIPE_Y`].
const PIPE_X1: i32 = 107;
/// The valve wheel, standing on the pipe.
const WHEEL_AT: (i32, i32) = (101, 3);
/// The spout at the pipe's end. Its mouth opens on [`STREAM_X`].
const SPOUT_AT: (i32, i32) = (102, 8);
/// The bean cranking the valve, standing on the pipe.
const CRANK_AT: (i32, i32) = (92, PIPE_Y - BEAN_H);

// -- who is where, per phase -------------------------------------------------

/// The bean with its hands nearest the fire, reaching from the near side.
const WARMER: (i32, i32) = (61, COUNTER_Y);
/// The bean on the far side of it, reaching back the other way.
const FAR_WARMER: (i32, i32) = (89, COUNTER_Y);
/// The bean who sat down.
const SITTER: (i32, i32) = (48, COUNTER_TOP - SIT_H + 1);
/// The bean still too cold to sit down, at the back.
const SHIVERER: (i32, i32) = (36, COUNTER_Y);

/// The bucket brigade: a chain of three, boiler-wards.
const BRIGADE: [(i32, i32); 3] = [(20, COUNTER_Y), (38, COUNTER_Y), (56, COUNTER_Y)];
/// The bucket's four positions, one per beat: up out of one pair of hands and
/// down into the next, in the gaps between the beans rather than on top of one
/// of them — a bucket drawn over a bean is a bucket nobody can see.
const BUCKET_ARC: [(i32, i32); 4] = [(30, 20), (33, 17), (48, 20), (51, 17)];
/// The bean standing by the cup during the pour, cheering and helping nothing.
const ONLOOKER: (i32, i32) = (90, COUNTER_Y);

/// The bean sat on the pipe with its legs over the side when it is all over,
/// a column clear of the valve so the two do not weld together.
const SUMMIT: (i32, i32) = (90, PIPE_Y - SIT_H + 1);
/// The bean that has not stopped cheering.
const CHEERER: (i32, i32) = (46, COUNTER_Y);
/// The two beans waving, out of phase with each other.
const WAVERS: [(i32, i32); 2] = [(30, COUNTER_Y), (60, COUNTER_Y)];
/// The flag-bearer.
const BEARER: (i32, i32) = (14, COUNTER_Y);
/// The pole's column, and the rows it spans.
const POLE: (i32, i32, i32) = (22, 11, COUNTER_Y);
/// The pennant's top-left, on the pole.
const PENNANT_AT: (i32, i32) = (23, 11);
/// The bean asleep beside the cup — upright, eyes shut, exactly the standing
/// silhouette so it still reads as one of the crowd.
const SLEEPER: (i32, i32) = (88, COUNTER_Y);
/// Where its `Z` floats.
const ZED_AT: (i32, i32) = (92, 12);
/// Where the celebration's bean-shaped confetti blinks.
const CONFETTI: [(i32, i32); 8] = [
    (8, 3),
    (20, 7),
    (34, 2),
    (50, 5),
    (12, 13),
    (40, 12),
    (60, 9),
    (64, 15),
];

/// Steam over whatever was filled, per vessel.
///
/// Rising past the *end* of the plumbing rather than out of the middle of it:
/// the pipe runs across the top of this cup, and wisps drawn under it came out
/// as scribbles with a pipe through them.
const fn steam_of(vessel: Vessel) -> &'static [(i32, i32)] {
    match vessel {
        Vessel::Demitasse => &[(110, 12), (114, 8)],
        Vessel::Twin => &[(92, 12), (114, 11)],
        Vessel::Mug => &[(108, 9), (112, 6)],
        Vessel::TallGlass => &[(108, 9), (112, 6)],
        Vessel::Carafe => &[(108, 9), (112, 6)],
    }
}

// -- what is standing on the counter -----------------------------------------

/// One vessel as this counter places it.
///
/// The same record [`clawd`](super::clawd) keeps, for the same reason: the
/// pour, the splash, the swimmer and the celebration's steam are written
/// against a [`Cup`] and never learn which product asked for it.
#[derive(Clone, Copy)]
struct Cup {
    /// The box itself.
    grid: &'static [&'static str],
    /// Where its top-left art pixel sits.
    x: i32,
    /// See [`Cup::x`].
    y: i32,
    /// The liquid's left edge, inset inside the walls.
    fill_x: i32,
    /// The liquid's width.
    fill_w: i32,
    /// How many rows of liquid it holds: this vessel's `Fill` unit.
    units: u16,
    /// A handle, a leaf: one sprite blitted over the box.
    trim: Option<(&'static [&'static str], i32, i32)>,
}

impl Cup {
    /// The row the liquid's meniscus sits on when it is `rows` deep.
    const fn surface(self, rows: i32) -> i32 {
        FILL_BOT - rows + 1
    }

    /// The row a pour into this cup stops on: the surface, or the **rim** when
    /// there is nothing in it yet.
    ///
    /// An empty cup gets no pour drawn inside it. Falling all the way to the
    /// floor put three detached blocks of dash in a clean white mug — grit in
    /// the crockery, which is the worst-looking pixel this gallery has
    /// produced and the one every other scene has now deleted. The cup's own
    /// top row is solid ink from wall to wall in all four vessels, so stopping
    /// *on* it lands the pour against the rim and adds nothing below it.
    const fn landing(self, rows: i32) -> i32 {
        if rows > 0 {
            self.surface(rows) - 1
        } else {
            self.y
        }
    }
}

/// Rows of liquid in an espresso cup, and so in each half of the twin.
const DEMITASSE_UNITS: u16 = 7;
/// Rows of liquid in everything full-size: they all reach [`RIM_Y`].
const FULL_UNITS: u16 = 10;

/// What each product is served in, and where it stands, in [`Vessel::ALL`]'s
/// order.
///
/// A `static` rather than a `match` that builds one: a table this size
/// assembled on the stack is a stack frame the crate lints against.
static CUPS: [(Cup, Option<Cup>); Vessel::ALL.len()] = [
    // Demitasse: a small cup with its handle out to the right.
    (
        Cup {
            grid: CUP_SMALL,
            x: 102,
            y: SMALL_RIM_Y,
            fill_x: 103,
            fill_w: 5,
            units: DEMITASSE_UNITS,
            trim: Some((HANDLE_SMALL, 109, 19)),
        },
        None,
    ),
    // Twin: two of the same cup straddling the pour. The gap between them is
    // exactly the two columns the trunk comes down, which is what lets the
    // fork be symmetrical.
    (
        Cup {
            grid: CUP_SMALL,
            x: 96,
            y: SMALL_RIM_Y,
            fill_x: 97,
            fill_w: 5,
            units: DEMITASSE_UNITS,
            trim: None,
        },
        Some(Cup {
            grid: CUP_SMALL,
            x: 106,
            y: SMALL_RIM_Y,
            fill_x: 107,
            fill_w: 5,
            units: DEMITASSE_UNITS,
            trim: None,
        }),
    ),
    // Mug.
    (
        Cup {
            grid: MUG,
            x: 99,
            y: RIM_Y,
            fill_x: 100,
            fill_w: 11,
            units: FULL_UNITS,
            trim: None,
        },
        None,
    ),
    // Tall glass, with a leaf on the rim.
    (
        Cup {
            grid: TALL_GLASS,
            x: 101,
            y: RIM_Y,
            fill_x: 102,
            fill_w: 5,
            units: FULL_UNITS,
            trim: None,
        },
        None,
    ),
    // Carafe: the same rim and twice the width, which is how a jug holds more.
    (
        Cup {
            grid: CARAFE,
            x: 99,
            y: RIM_Y,
            fill_x: 100,
            fill_w: 15,
            units: FULL_UNITS,
            trim: None,
        },
        None,
    ),
];

/// What `vessel` is served in.
fn cups(vessel: Vessel) -> (Cup, Option<Cup>) {
    CUPS[vessel.index()]
}

/// How many rows of liquid this scene's `vessel` holds: its `Fill` unit.
pub(crate) const fn volume_units(vessel: Vessel) -> u16 {
    match vessel {
        Vessel::Demitasse | Vessel::Twin => DEMITASSE_UNITS,
        Vessel::Mug | Vessel::TallGlass | Vessel::Carafe => FULL_UNITS,
    }
}

/// Where the twin's pour forks, and where each arm lands.
///
/// `(row, left column, right column)`, mirrored about the stream: the trunk
/// comes down [`STREAM_X`] to the row above the first of these, two short arms
/// step outwards, and a drop falls into each cup.
const FORK_ARMS: [(i32, i32, i32); 2] = [(14, 102, 106), (15, 100, 108)];
/// The column the left cup's drop comes down.
const FORK_DROP_L: i32 = 99;
/// The column the right cup's drop comes down.
const FORK_DROP_R: i32 = 110;
/// How wide a fork's drop is: half the trunk, because half the pour goes down
/// it.
const FORK_DROP_W: i32 = 1;

/// A splash off the surface: how far out a drop throws, how far up, and which
/// side of the stream it lands on.
///
/// Read outwards from the *edges* of whatever is pouring, and clipped to the
/// cup it is splashing in, so one table serves a 5-wide espresso and a 15-wide
/// carafe.
///
/// **Every drop touches the stream, and the two of them go opposite ways.**
/// The first cut threw a pair of drops level and symmetric about the stream:
/// two dots either side of a 2-wide bar, over a wider bar on the row below, is
/// two eyes and a nose over a mouth, and the half-full mug grew a face — the
/// one thing a gauge may not do. Pulling the drops in only moved the face, and
/// breaking the pair up left one drop still standing clear of the stream at
/// the same height, which is a pair of unequal eyes.
///
/// So the drops are not detached at all. Each widens the stream by one column
/// on the row it is thrown on — the landing row one way, the row above it the
/// other — which reads as the pour kicking sideways as it hits, and cannot
/// read as anything else: there is no isolated mark to pair with, and nothing
/// symmetric left. [`splash`] mirrors the whole arrangement on the other
/// pouring beat, so it still sputters both ways over a cycle.
const SPLASH: [(i32, i32, i32); 2] = [(1, 0, -1), (1, -1, 1)];

// -- the bean in the cup -----------------------------------------------------

/// The fraction of a vessel at which a bean surfaces in it: three fifths.
///
/// Derived from [`Fill::volume`] and nothing else, so it is a *reading* rather
/// than an invention — and comfortably above the third a blind brew is drawn
/// at, so a brew with no percentage never sees one.
const SWIM_NUM: i32 = 3;
/// See [`SWIM_NUM`].
const SWIM_DEN: i32 = 5;
/// How tall a swimmer is.
const SWIM_H: i32 = 5;
/// The highest row a swimmer may be drawn on.
///
/// The plumbing ends at row 11; a bean that floated up into it would be a bean
/// drawn through a spout. Above three fifths the swimmer stops rising and the
/// coffee comes up around it instead, which is the correct picture anyway.
const SWIM_TOP: i32 = 12;

// -- the scene ---------------------------------------------------------------

/// Paint the bean brigade into `area`.
///
/// `beat` is the brewing screen's own four-beat cycle, taken modulo 4 here so
/// a caller can hand over a free-running tick. `vessel` is what the machine
/// said it was making, as a shape; `fill` is read for its
/// [`volume`](Fill::volume) alone, in that vessel's own rows.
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

    let (left, right) = cups(vessel);
    let rows = i32::from(fill.volume.min(left.units));

    machinery(target, canvas, phase, beat);
    vessels(target, canvas, left, right, rows);

    match phase {
        Phase::Grinding => grinding(target, canvas, beat),
        Phase::Heating => heating(target, canvas, beat),
        Phase::Pouring => pouring(target, canvas, beat, left, right, rows),
        Phase::Finishing => enjoying(target, canvas, beat, steam_of(vessel)),
    }

    // Last of all, so the pour goes down behind it: whoever went into the
    // hopper, up to their chest in the result.
    swimmers(target, canvas, left, right, rows);
}

/// Whichever machine this phase is about, on the trestle they share.
///
/// The crockery is opaque and goes down after, because what stands on the
/// counter is in front of what is plumbed over it — that is what lets a
/// carafe's rim pass under the spout instead of being drawn through by it.
#[inline(never)]
fn machinery<D>(target: &mut D, canvas: Canvas, phase: Phase, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, TRESTLE, TANK_X, TRESTLE_Y);
    if phase == Phase::Grinding {
        grinder(target, canvas, beat);
        return;
    }
    canvas.blit(target, TANK, TANK_X, TANK_Y);
    if phase == Phase::Heating {
        fire(target, canvas, beat);
    }
    // The valve only turns while something is coming out of it: a wheel
    // spinning over a cup nothing is running into would be the one dishonest
    // thing on the stage.
    let turning = phase == Phase::Pouring && beat % 2 == 1;
    plumbing(target, canvas, if turning { WHEEL_B } else { WHEEL_A });
}

/// The countertop: a solid line with a dashed shadow under it.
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
}

/// Whatever is on the counter, with whatever is in it.
#[inline(never)]
fn vessels<D>(target: &mut D, canvas: Canvas, left: Cup, right: Option<Cup>, rows: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    vessel(target, canvas, left, rows);
    if let Some(right) = right {
        vessel(target, canvas, right, rows);
    }
}

/// One vessel: its box, its trim, and the liquid in it.
///
/// The line on top of the liquid is what carries the reading — it is the edge
/// whose height a person measures — so it is solid, and everything under it is
/// [`Canvas::wash`](super::Canvas::wash), the only half-tone on the stage. It
/// moves only when the volume does.
#[inline(never)]
fn vessel<D>(target: &mut D, canvas: Canvas, cup: Cup, rows: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, cup.grid, cup.x, cup.y);
    if let Some((grid, x, y)) = cup.trim {
        canvas.blit(target, grid, x, y);
    }
    if rows > 0 {
        let surface = cup.surface(rows);
        canvas.fill(target, cup.fill_x, surface, cup.fill_w, 1);
        canvas.wash(target, cup.fill_x, surface + 1, cup.fill_w, rows - 1);
    }
}

/// The bean in the cup, if the cup is full enough to hold one.
#[inline(never)]
fn swimmers<D>(target: &mut D, canvas: Canvas, left: Cup, right: Option<Cup>, rows: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    swimmer(target, canvas, left, rows);
    if let Some(right) = right {
        swimmer(target, canvas, right, rows);
    }
}

/// One bean, surfaced in one cup.
///
/// The gag the whole scene is built to earn: the bean that dived into the
/// hopper comes back up in the drink. It is placed against the *meniscus* —
/// bottom row one above the surface, so the line the reader measures stays
/// unbroken.
///
/// Two sprites, chosen by how much liquid there is to surface in: [`SWIM`],
/// the bean with its arms up, wherever the fill is wide enough to leave paper
/// between its arms and the cup wall, and [`SWIM_SMALL`], the bean on its own,
/// in the four vessels whose liquid is five columns across. Both are five rows
/// tall and both sit on the same row, so the reading — *something surfaced* —
/// does not change with the crockery.
///
/// Past [`SWIM_TOP`] it stops rising and the coffee closes over it instead,
/// which keeps it clear of the plumbing and is the funnier picture.
#[inline(never)]
fn swimmer<D>(target: &mut D, canvas: Canvas, cup: Cup, rows: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    if rows * SWIM_DEN < i32::from(cup.units) * SWIM_NUM {
        return;
    }
    let grid = if cup.fill_w >= SWIM_W {
        SWIM
    } else {
        SWIM_SMALL
    };
    let width = if cup.fill_w >= SWIM_W { SWIM_W } else { DIP_W };
    canvas.blit(
        target,
        grid,
        cup.fill_x + (cup.fill_w - width) / 2,
        (cup.surface(rows) - SWIM_H).max(SWIM_TOP),
    );
}

// -- grinding ----------------------------------------------------------------

/// The grinder, and the grounds collecting in its chamber.
#[inline(never)]
fn grinder<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, GRINDER, GRINDER_X, GRINDER_Y);

    // A dashed row whose gaps shift a pixel a beat, which is what makes
    // grounds accumulating look like grounds accumulating without any of it
    // being a number.
    let (pile_x, pile_y, pile_w) = PILE;
    for index in 0..pile_w {
        if (index + beat) % 3 != 0 {
            canvas.fill(target, pile_x + index, pile_y, 1, 1);
        }
    }
}

/// Grinding: two queues, a ladder between them, and one bean per beat going in.
#[inline(never)]
fn grinding<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    gantry(target, canvas, beat);
    walkers(target, canvas, beat, &FLOOR_QUEUE);
    walkers(target, canvas, beat, &GANTRY_QUEUE);

    // On the ladder, climbing in place: the two poses differ by their legs and
    // by a row of height, which is the whole of a climb at this size.
    let up = beat % 2 == 0;
    canvas.blit(
        target,
        if up { LEAP } else { CHEER },
        CLIMBER.0,
        CLIMBER.1 - i32::from(up),
    );

    diver(target, canvas, beat);

    for (x, y) in HEAP {
        canvas.blit(target, MITE, x, y);
    }

    // Somebody has to watch.
    canvas.blit(
        target,
        if beat % 2 == 0 { WAVE_A } else { WAVE_B },
        SPOTTER.0,
        SPOTTER.1,
    );
}

/// The gantry: a ladder off the counter, a plank along the top, and the
/// springboard cantilevered off its end over the hopper.
///
/// The board flexes one art pixel while somebody is crouched on it, which is
/// the only reason a springboard is worth drawing rather than a shelf.
#[inline(never)]
fn gantry<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.fill(target, PLANK_X, PLANK_Y, BOARD_X - PLANK_X, 2);
    canvas.fill(
        target,
        BOARD_X,
        PLANK_Y + board_flex(beat),
        BOARD_END - BOARD_X,
        2,
    );

    let (near, far) = LADDER;
    for rail in [near, far] {
        canvas.fill(target, rail, PLANK_Y + 2, 1, COUNTER_TOP - PLANK_Y - 1);
    }
    for rung in RUNGS {
        canvas.fill(target, near + 1, rung, far - near - 1, 1);
    }
}

/// How far the springboard is pushed down this beat.
const fn board_flex(beat: i32) -> i32 {
    if beat == 0 { 1 } else { 0 }
}

/// One queue of beans shuffling right along its own floor.
///
/// Spaced [`QUEUE_GAP`] and stepping [`QUEUE_STEP`] a beat, four of which is
/// one gap — so beat 4 is beat 0 exactly, with no pop at the wrap and no claim
/// about how far along the brew is.
#[inline(never)]
fn walkers<D>(target: &mut D, canvas: Canvas, beat: i32, queue: &Queue)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    for index in 0..queue.count {
        let x = queue.from + index * QUEUE_GAP - beat * QUEUE_STEP;
        if x < queue.left || x > queue.right {
            continue;
        }
        // Out of step with its neighbour: a queue in lockstep reads as one
        // wide object. The spread-leg frame is blitted a row higher, so the
        // whole crowd bounces.
        let airborne = (index + beat) % 2 == 0;
        canvas.blit(
            target,
            if airborne { WALK_B } else { WALK_A },
            x,
            queue.y - i32::from(airborne),
        );
    }
}

/// One bean's dive, over the four beats: crouch, leap, dive, gone.
#[inline(never)]
fn diver<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    match beat {
        0 => canvas.blit(target, CROUCH, CROUCH_AT.0, CROUCH_AT.1 + board_flex(beat)),
        1 => canvas.blit(target, LEAP, LEAP_AT.0, LEAP_AT.1),
        2 => canvas.blit(target, DIVE, DIVE_AT.0, DIVE_AT.1),
        _ => canvas.blit(target, SUNK, SUNK_AT.0, SUNK_AT.1),
    }
}

// -- heating -----------------------------------------------------------------

/// The fire under the boiler: one mass with three tongues, in two frames.
///
/// One sprite rather than three flames side by side. Three separate flames
/// between two solid trestle legs filled the whole underside with ink and came
/// back reading as a black bar with two white slits in it; a single fire with
/// a jagged top and a column of paper either side of it reads as a fire — and
/// it sits inside the legs, clear of every column a bean ever stands in.
#[inline(never)]
fn fire<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(
        target,
        if beat % 2 == 0 { FIRE_A } else { FIRE_B },
        FIRE_AT.0,
        FIRE_AT.1,
    );
}

/// Heating: the beans who did not jump, warming themselves at the boiler.
#[inline(never)]
fn heating<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let even = beat % 2 == 0;

    // Two of them with their hands over it, one either side, and out of phase
    // with each other: hands rubbing in lockstep read as one gesture.
    canvas.blit(
        target,
        if even { WARM_R_A } else { WARM_R_B },
        WARMER.0,
        WARMER.1,
    );
    canvas.blit(
        target,
        if even { WARM_L_B } else { WARM_L_A },
        FAR_WARMER.0,
        FAR_WARMER.1,
    );
    // One sat down, and one at the back still too cold to: arms out, arms up,
    // arms out — which is what a bean does about that.
    canvas.blit(target, SIT, SITTER.0, SITTER.1);
    canvas.blit(
        target,
        if even { STAND } else { CHEER },
        SHIVERER.0,
        SHIVERER.1,
    );

    walkers(target, canvas, beat, &LATE_QUEUE);
    wisps(target, canvas, beat, &LID_STEAM);
}

/// A row of steam, alternating frames so it does not read as one wide plume.
#[inline(never)]
fn wisps<D>(target: &mut D, canvas: Canvas, beat: i32, at: &[(i32, i32)])
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    for (index, (x, y)) in at.iter().copied().enumerate() {
        let index = i32::try_from(index).unwrap_or(0);
        canvas.blit(
            target,
            if (index + beat) % 2 == 0 {
                STEAM_A
            } else {
                STEAM_B
            },
            x,
            y,
        );
    }
}

// -- pouring -----------------------------------------------------------------

/// The pipe out of the boiler, the valve on top of it and the spout at its end.
#[inline(never)]
fn plumbing<D>(target: &mut D, canvas: Canvas, wheel: &[&str])
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.fill(target, PIPE_X0, PIPE_Y, PIPE_X1 - PIPE_X0, 1);
    canvas.fill(target, PIPE_X0, PIPE_Y + 2, SPOUT_AT.0 - PIPE_X0, 1);
    canvas.blit(target, wheel, WHEEL_AT.0, WHEEL_AT.1);
    canvas.blit(target, SPOUT, SPOUT_AT.0, SPOUT_AT.1);
}

/// Pouring: the bean on the valve, the brigade behind it, and the pour.
#[inline(never)]
fn pouring<D>(target: &mut D, canvas: Canvas, beat: i32, left: Cup, right: Option<Cup>, rows: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(
        target,
        if beat % 2 == 0 { TURN_A } else { TURN_B },
        CRANK_AT.0,
        CRANK_AT.1,
    );

    brigade(target, canvas, beat);

    canvas.blit(
        target,
        CHEER,
        ONLOOKER.0,
        ONLOOKER.1 - i32::from(beat % 2 == 0),
    );

    pour(target, canvas, beat, left, right, rows);
}

/// The bucket brigade: a chain of beans and one bucket, topping the boiler up.
///
/// The bucket moves one gap along the chain each beat and hops a row as it
/// goes, and each bean has its arms up for the two beats the bucket is within
/// reach of it.
#[inline(never)]
fn brigade<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    for (who, (x, y)) in BRIGADE.into_iter().enumerate() {
        let who = i32::try_from(who).unwrap_or(0);
        let reaching = beat == who || beat == who + 1;
        canvas.blit(target, if reaching { CHEER } else { STAND }, x, y);
    }
    let index = usize::try_from(beat).unwrap_or(0) % BUCKET_ARC.len();
    let (x, y) = BUCKET_ARC[index];
    canvas.blit(target, BUCKET, x, y);
}

/// The pour, and where it lands.
///
/// The stream stops at the liquid's surface rather than at the bottom of the
/// cup, so it visibly shortens as the cup fills. Two cups get a fork rather
/// than two pours: one stream, split, because the dual spout fills them
/// together and the level in them is one number.
#[inline(never)]
fn pour<D>(target: &mut D, canvas: Canvas, beat: i32, left: Cup, right: Option<Cup>, rows: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    // Three rows on and one off, shifted two rows a beat: the dashes travel
    // down the stream and are back where they started every second beat.
    // Computed once so every run of this pour is dashed on the same lattice.
    let phase = (if beat % 2 == 0 { 0 } else { 2 } - POUR_TOP).rem_euclid(4);

    let Some(right) = right else {
        let stop = left.landing(rows);
        stream(target, canvas, STREAM_X, STREAM_W, POUR_TOP, stop, phase);
        splash(target, canvas, beat, left, STREAM_X, STREAM_W, rows);
        return;
    };

    stream(
        target,
        canvas,
        STREAM_X,
        STREAM_W,
        POUR_TOP,
        FORK_ARMS[0].0 - 1,
        phase,
    );
    for (row, west, east) in FORK_ARMS {
        canvas.fill(target, west, row, 2, 1);
        canvas.fill(target, east, row, 2, 1);
    }
    fork_drop(target, canvas, beat, left, FORK_DROP_L, rows, phase);
    fork_drop(target, canvas, beat, right, FORK_DROP_R, rows, phase);
}

/// One half of a fork: the drop into `cup`, and its splash.
#[inline(never)]
fn fork_drop<D>(target: &mut D, canvas: Canvas, beat: i32, cup: Cup, x: i32, rows: i32, phase: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let stop = cup.landing(rows);
    stream(target, canvas, x, FORK_DROP_W, cup.y + 1, stop, phase);
    splash(target, canvas, beat, cup, x, FORK_DROP_W, rows);
}

/// A dashed run of pour `w` wide down `x`, from `from` to `to`.
///
/// Three rows on and one off rather than two and two: this spout is only a few
/// rows above the rim, and at half duty a short pour reads as a dotted line
/// rather than as water.
#[inline(never)]
fn stream<D>(target: &mut D, canvas: Canvas, x: i32, w: i32, from: i32, to: i32, phase: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let mut y = from;
    while y <= to {
        if (y + phase) % 4 < 3 {
            canvas.fill(target, x, y, w, 1);
        }
        y += 1;
    }
}

/// A splash off the surface, on the beats the dashes are landing.
///
/// Clipped to the cup it is splashing in: a drop drawn on the counter beside
/// the cup would read as a spill rather than as a splash. Nothing splashes in
/// an empty cup, because nothing has landed in one.
///
/// The arrangement mirrors on the second of the two pouring beats, which is
/// what keeps a deliberately lopsided splash (see [`SPLASH`]) from reading as
/// a permanent lean.
#[inline(never)]
fn splash<D>(target: &mut D, canvas: Canvas, beat: i32, cup: Cup, x: i32, w: i32, rows: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    if rows <= 0 || beat % 2 == 0 {
        return;
    }
    let stop = cup.landing(rows);
    let mirror = beat % 4 == 3;
    for (out, dy, side) in SPLASH {
        let side = if mirror { -side } else { side };
        let at = if side < 0 { x - out } else { x + w - 1 + out };
        if at >= cup.fill_x && at < cup.fill_x + cup.fill_w {
            canvas.fill(target, at, stop + dy, 1, 1);
        }
    }
}

// -- enjoy -------------------------------------------------------------------

/// Enjoy: the survivors, a flag, a sleeper and some confetti.
#[inline(never)]
fn enjoying<D>(target: &mut D, canvas: Canvas, beat: i32, steam: &[(i32, i32)])
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let even = beat % 2 == 0;

    wisps(target, canvas, beat, steam);

    // Whoever got up onto the pipe is staying there.
    canvas.blit(target, SIT, SUMMIT.0, SUMMIT.1);
    canvas.blit(target, CHEER, CHEERER.0, CHEERER.1 - i32::from(even));
    for (index, (x, y)) in WAVERS.into_iter().enumerate() {
        let index = i32::try_from(index).unwrap_or(0);
        canvas.blit(
            target,
            if (index + beat) % 2 == 0 {
                WAVE_A
            } else {
                WAVE_B
            },
            x,
            y,
        );
    }

    flag(target, canvas, even);
    sleeper(target, canvas, beat);
    confetti(target, canvas, beat);
}

/// The flag: a bean with one arm up, a pole in it, and a pennant that flaps.
#[inline(never)]
fn flag<D>(target: &mut D, canvas: Canvas, even: bool)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, WAVE_A, BEARER.0, BEARER.1);
    let (pole_x, pole_top, pole_bot) = POLE;
    canvas.fill(target, pole_x, pole_top, 1, pole_bot - pole_top);
    canvas.blit(
        target,
        if even { PENNANT_A } else { PENNANT_B },
        PENNANT_AT.0,
        PENNANT_AT.1,
    );
}

/// The one bean who has had enough of all this, and its `Z`.
///
/// Standing, with its eyes shut — the same silhouette as the rest of the crowd,
/// so it still reads as one of them. Lying down, it was a rounded box with a
/// bar through it and said neither "bean" nor "asleep".
#[inline(never)]
fn sleeper<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, SLEEP, SLEEPER.0, SLEEPER.1);
    // Three beats in four, rising a row each time: a `Z` that hangs there for
    // the whole cycle is a label rather than a snore.
    if beat % 4 != 3 {
        canvas.blit(target, ZED_MARK, ZED_AT.0, ZED_AT.1 - beat);
    }
}

/// Bean-shaped confetti, blinking on a three-cycle so it never all goes at
/// once.
#[inline(never)]
fn confetti<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    for (index, (x, y)) in CONFETTI.into_iter().enumerate() {
        let index = i32::try_from(index).unwrap_or(0);
        if (index + beat) % 3 != 2 {
            canvas.blit(target, MITE, x, y);
        }
    }
}

// ---- the beans -------------------------------------------------------------
//
// Nine columns and eight rows: a seven-wide white body on columns 1..=7 inside
// a black contour, two black eyes on columns 3 and 5, the crease down column 4,
// one arm pixel at column 0 or 8 over two rows, and the legs on the last row.
// Every standing pose is that grid with the arm pixels somewhere else, which is
// what keeps a crowd of them looking like one species.

/// Walking, legs together, right arm forward — 9x8 art px.
#[rustfmt::skip]
pub(crate) const WALK_A: &[&str] = &[
    "..#####..",
    ".#ooooo#.",
    ".#o#o#o##",
    ".#oo#oo##",
    "##oo#oo#.",
    "##ooooo#.",
    "..#####..",
    "...#.#...",
];

/// Walking, legs spread, arms swapped. Blitted one row higher than
/// [`WALK_A`], which is the bounce — 9x8 art px.
#[rustfmt::skip]
pub(crate) const WALK_B: &[&str] = &[
    "..#####..",
    ".#ooooo#.",
    "##o#o#o#.",
    "##oo#oo#.",
    ".#oo#oo##",
    ".#ooooo##",
    "..#####..",
    "..#...#..",
];

/// Standing, arms out at its sides — the neutral pose — 9x8 art px.
#[rustfmt::skip]
pub(crate) const STAND: &[&str] = &[
    "..#####..",
    ".#ooooo#.",
    ".#o#o#o#.",
    "##oo#oo##",
    "##oo#oo##",
    ".#ooooo#.",
    "..#####..",
    "...#.#...",
];

/// Both arms thrown up: catching, throwing, climbing, celebrating — 9x8 art px.
#[rustfmt::skip]
pub(crate) const CHEER: &[&str] = &[
    "#.#####.#",
    "##ooooo##",
    ".#o#o#o#.",
    ".#oo#oo#.",
    ".#oo#oo#.",
    ".#ooooo#.",
    "..#####..",
    "...#.#...",
];

/// [`CHEER`] with its legs tucked: airborne, or reaching for the next rung —
/// 9x7 art px.
#[rustfmt::skip]
pub(crate) const LEAP: &[&str] = &[
    "#.#####.#",
    "##ooooo##",
    ".#o#o#o#.",
    ".#oo#oo#.",
    ".#oo#oo#.",
    ".#ooooo#.",
    "..#####..",
];

/// Crouched at the end of the board, one arm swept back, feet planted wide.
/// A row shorter than a standing bean, which is what makes it a crouch — 9x7
/// art px.
#[rustfmt::skip]
pub(crate) const CROUCH: &[&str] = &[
    "..#####..",
    ".#ooooo#.",
    ".#o#o#o#.",
    "##oo#oo#.",
    "##ooooo#.",
    "..#####..",
    "..#...#..",
];

/// Head-down into the hopper: the body upside down, arms pointing the way it is
/// going — 9x7 art px.
#[rustfmt::skip]
pub(crate) const DIVE: &[&str] = &[
    "...#.#...",
    "..#####..",
    ".#ooooo#.",
    ".#oo#oo#.",
    ".#o#o#o#.",
    "##ooooo##",
    "#.#####.#",
];

/// Gone: two feet above the hopper's mouth, the shins under them, and the dust
/// of an entry either side — 9x3 art px.
#[rustfmt::skip]
pub(crate) const SUNK: &[&str] = &[
    "..##.##..",
    "...#.#...",
    "#..#.#..#",
];

/// One arm up, waving — 9x8 art px.
#[rustfmt::skip]
pub(crate) const WAVE_A: &[&str] = &[
    "..#####.#",
    ".#ooooo##",
    ".#o#o#o#.",
    "##oo#oo#.",
    "##oo#oo#.",
    ".#ooooo#.",
    "..#####..",
    "...#.#...",
];

/// The wave's other beat: the hand comes down a row — 9x8 art px.
#[rustfmt::skip]
pub(crate) const WAVE_B: &[&str] = &[
    "..#####..",
    ".#ooooo##",
    ".#o#o#o##",
    "##oo#oo#.",
    "##oo#oo#.",
    ".#ooooo#.",
    "..#####..",
    "...#.#...",
];

/// Cranking the valve, hand high on the wheel — 9x8 art px.
#[rustfmt::skip]
pub(crate) const TURN_A: &[&str] = &[
    "..#####..",
    ".#ooooo#.",
    ".#o#o#o#.",
    ".#oo#oo##",
    ".#oo#oo##",
    ".#ooooo#.",
    "..#####..",
    "...#.#...",
];

/// Cranking the valve, hand come round to the bottom — 9x8 art px.
#[rustfmt::skip]
pub(crate) const TURN_B: &[&str] = &[
    "..#####..",
    ".#ooooo#.",
    ".#o#o#o#.",
    ".#oo#oo#.",
    ".#oo#oo#.",
    ".#ooooo##",
    "..#####.#",
    "...#.#...",
];

/// Fast asleep on its feet: the standing silhouette with its eyes shut — 9x8
/// art px.
#[rustfmt::skip]
pub(crate) const SLEEP: &[&str] = &[
    "..#####..",
    ".#ooooo#.",
    ".#o###o#.",
    ".#oo#oo#.",
    ".#oo#oo#.",
    ".#ooooo#.",
    "..#####..",
    "...#.#...",
];

/// Warming its hands at the fire, arms out to the right — 10x8 art px.
///
/// Three pixels of arm, not five. An earlier draft reached half a counter and
/// the row of them came back looking like beans wired together.
#[rustfmt::skip]
pub(crate) const WARM_R_A: &[&str] = &[
    ".#####....",
    "#ooooo#...",
    "#o#o#o#...",
    "#oo#oo####",
    "#oo#oo#...",
    "#ooooo#...",
    ".#####....",
    "..#.#.....",
];

/// [`WARM_R_A`] with the arms a row lower: a bean rubbing its hands — 10x8 art
/// px.
#[rustfmt::skip]
pub(crate) const WARM_R_B: &[&str] = &[
    ".#####....",
    "#ooooo#...",
    "#o#o#o#...",
    "#oo#oo#...",
    "#oo#oo####",
    "#ooooo#...",
    ".#####....",
    "..#.#.....",
];

/// Warming its hands from the far side, arms out to the left — 10x8 art px.
#[rustfmt::skip]
pub(crate) const WARM_L_A: &[&str] = &[
    "....#####.",
    "...#ooooo#",
    "...#o#o#o#",
    "####oo#oo#",
    "...#oo#oo#",
    "...#ooooo#",
    "....#####.",
    ".....#.#..",
];

/// [`WARM_L_A`] with the arms a row lower — 10x8 art px.
#[rustfmt::skip]
pub(crate) const WARM_L_B: &[&str] = &[
    "....#####.",
    "...#ooooo#",
    "...#o#o#o#",
    "...#oo#oo#",
    "####oo#oo#",
    "...#ooooo#",
    "....#####.",
    ".....#.#..",
];

/// How tall [`SIT`] is: a row shorter than standing, with its legs out front.
const SIT_H: i32 = 7;

/// Sat down with its legs out in front — 10x7 art px.
#[rustfmt::skip]
pub(crate) const SIT: &[&str] = &[
    ".#####....",
    "#ooooo#...",
    "#o#o#o#...",
    "#oo#oo#...",
    "#oo#oo#...",
    ".#####....",
    "..#######.",
];

/// How wide the swimmer is in a cup that can hold one.
const SWIM_W: i32 = 9;
/// How wide the swimmer is in a cup that cannot: exactly the liquid, which is
/// five art pixels in every narrow vessel this counter serves.
const DIP_W: i32 = 5;

/// Surfaced in the coffee, arms up: the bean that went into the hopper — 9x5
/// art px.
///
/// Its bottom row is solid, so it sits *on* the meniscus rather than punching a
/// hole in the one line the reader is measuring.
///
/// The gaps between the hands and the crown are **paper, not holes**. The
/// pour comes down behind this sprite, and in the carafe the trunk lands in
/// exactly that column: left transparent, the stream filled the gap in and
/// welded the left hand to the head. A swimmer is opaque over its whole
/// bounding box for the same reason a sprite is drawn last.
#[rustfmt::skip]
pub(crate) const SWIM: &[&str] = &[
    "#o#####o#",
    "##ooooo##",
    ".#o#o#o#.",
    ".#oo#oo#.",
    ".#######.",
];

/// The same bean in a cup too narrow to hold a swimmer: the bean itself,
/// surfaced, without the arms — 5x5 art px.
///
/// Five columns of liquid is the whole of an espresso cup, a twin's half, a
/// tall glass. Seven is the module's floor for a *face* — two eyes that are
/// clear of each other and of the walls — and nine for a face with hands, so
/// neither is on offer here, and the draft that tried anyway (a 3x5 head with
/// one white pixel in it, with the pour filling the gap between its hands)
/// arrived as a solid black lump capping four of the six vessels with ink.
///
/// So this is not a smaller bean *person*: it is the bean, white body, one
/// pixel of contour, and the crease a coffee bean actually has running down
/// it. It is the same object the crowd is made of and the same object the
/// counter's loose grains ([`MITE`]) are, one size up — and at five columns
/// that reads, where a face does not. Fully opaque, and its bottom row is the
/// rounded end that sits on the meniscus.
#[rustfmt::skip]
pub(crate) const SWIM_SMALL: &[&str] = &[
    ".###.",
    "#ooo#",
    ".#o#.",
    "#ooo#",
    ".###.",
];

/// The sleeper's `Z` — 4x4 art px.
#[rustfmt::skip]
pub(crate) const ZED_MARK: &[&str] = &[
    "####",
    "..#.",
    ".#..",
    "####",
];

/// A loose bean: confetti, a grain in a heap on the counter — 3x3 art px.
#[rustfmt::skip]
pub(crate) const MITE: &[&str] = &[
    ".#.",
    "#o#",
    ".#.",
];

// ---- the machinery ---------------------------------------------------------

/// The grinder: a funnel wide enough to dive into with walls thick enough to
/// read, a burr collar and a chamber the grounds land in. Its inner right edge
/// carries the quarter mark every box in this gallery has — 24x8 art px.
///
/// It hangs a row clear of the gantry above it: drawn flush, the plank's two
/// rows and the hopper's lip welded into one four-row bar and the funnel
/// stopped reading as a funnel. Its mouth is two rows of *vertical* wall under
/// the lip before the taper starts, because a pure 45-degree cone at this size
/// is two diagonal whiskers with a hole between them and reads as neither a
/// bin nor a funnel.
#[rustfmt::skip]
pub(crate) const GRINDER: &[&str] = &[
    "..####............####..",
    "..##................##..",
    "..##................##..",
    "...##..............##...",
    ".....##..........##.....",
    "......############......",
    "......#ooooooooo-#......",
    ".....##############.....",
];

/// The boiler: a lid, a body, a pressure gauge, and a **solid waterline** with
/// clean paper under it — 24x16 art px.
///
/// The water was a half-tone field for one draft and it was a decoy gauge: the
/// same texture and the same size class as the cup, a metre away from it,
/// never moving. A line says the same thing and leaves the coffee as the only
/// grey on the stage.
#[rustfmt::skip]
pub(crate) const TANK: &[&str] = &[
    "........########........",
    "......############......",
    "..####################..",
    "..#ooooooooooooooooo-#..",
    "..#ooooooooooooooooo-#..",
    "..#oo####ooooooooooo-#..",
    "..#oo#o##ooooooooooo-#..",
    "..#oo####ooooooooooo-#..",
    "..#ooooooooooooooooo-#..",
    "..##################-#..",
    "..#ooooooooooooooooo-#..",
    "..#ooooooooooooooooo-#..",
    "..#ooooooooooooooooo-#..",
    "..#ooooooooooooooooo-#..",
    "..#------------------#..",
    "..####################..",
];

/// The trestle both machines stand on, legs either side of the fire — 24x6 art
/// px.
#[rustfmt::skip]
pub(crate) const TRESTLE: &[&str] = &[
    "...###............###...",
    "...###............###...",
    "...###............###...",
    "...###............###...",
    "...###............###...",
    "..#####..........#####..",
];

/// The spout at the end of the pipe: an elbow and two prongs with the mouth
/// between them — 6x4 art px.
#[rustfmt::skip]
pub(crate) const SPOUT: &[&str] = &[
    "######",
    "#oooo#",
    "##oo##",
    ".#..#.",
];

/// The valve's handwheel: a disc with a hub, notch at the top — 5x5 art px.
#[rustfmt::skip]
pub(crate) const WHEEL_A: &[&str] = &[
    ".#o#.",
    "#####",
    "##o##",
    "#####",
    ".###.",
];

/// The same disc, turned far enough to carry the notch round to the bottom —
/// 5x5 art px.
#[rustfmt::skip]
pub(crate) const WHEEL_B: &[&str] = &[
    ".###.",
    "#####",
    "##o##",
    "#####",
    ".#o#.",
];

/// A bucket, on its way to the boiler — 5x4 art px.
#[rustfmt::skip]
pub(crate) const BUCKET: &[&str] = &[
    "#...#",
    "#####",
    "#ooo#",
    ".###.",
];

/// The pennant, flying — 5x3 art px.
#[rustfmt::skip]
pub(crate) const PENNANT_A: &[&str] = &[
    "#####",
    "####.",
    "##...",
];

/// The pennant, flapped over — 5x3 art px.
#[rustfmt::skip]
pub(crate) const PENNANT_B: &[&str] = &[
    "###..",
    "#####",
    "###..",
];

/// The fire under the boiler, first frame — 10x5 art px.
#[rustfmt::skip]
pub(crate) const FIRE_A: &[&str] = &[
    "..#....#..",
    ".###..###.",
    ".########.",
    "##########",
    "##########",
];

/// The fire a beat later: the tongues have moved — 10x5 art px.
#[rustfmt::skip]
pub(crate) const FIRE_B: &[&str] = &[
    "#....#..#.",
    "###..###.#",
    ".########.",
    "##########",
    "##########",
];

/// A steam wisp, first frame — 3x5 art px.
///
/// A two-wide column that steps sideways, not a one-wide diagonal: the diagonal
/// read as a lightning bolt and the chunky zig-zag that replaced it read as an
/// arrowhead.
#[rustfmt::skip]
pub(crate) const STEAM_A: &[&str] = &[
    ".##",
    ".##",
    "##.",
    "##.",
    ".##",
];

/// A steam wisp, second frame — 3x5 art px.
#[rustfmt::skip]
pub(crate) const STEAM_B: &[&str] = &[
    "##.",
    "##.",
    ".##",
    ".##",
    "##.",
];

// ---- the crockery ----------------------------------------------------------
//
// Five silhouettes on one counter, all of them reaching the same base row, all
// of them with an `o` interior so a later sprite cannot show through, and all
// of them with the quarter mark down the inside of the right wall so an empty
// one still has a far edge.

/// The espresso cup, and each half of the twin. Interior rows 1..=7 — seven
/// fillable rows — 8x9 art px.
#[rustfmt::skip]
pub(crate) const CUP_SMALL: &[&str] = &[
    "########",
    "#ooooo-#",
    "#ooooo-#",
    "#ooooo-#",
    "#ooooo-#",
    "#ooooo-#",
    "#ooooo-#",
    "#ooooo-#",
    ".######.",
];

/// The demitasse's handle, hung on its right wall — 3x5 art px.
#[rustfmt::skip]
pub(crate) const HANDLE_SMALL: &[&str] = &[
    "###",
    "..#",
    "..#",
    "..#",
    "###",
];

/// The mug. Interior rows 1..=10 — ten fillable rows — 17x12 art px.
#[rustfmt::skip]
pub(crate) const MUG: &[&str] = &[
    "##############...",
    "#ooooooooooo-#...",
    "#ooooooooooo-####",
    "#ooooooooooo-#oo#",
    "#ooooooooooo-#oo#",
    "#ooooooooooo-####",
    "#ooooooooooo-#...",
    "#ooooooooooo-#...",
    "#ooooooooooo-#...",
    "#ooooooooooo-#...",
    "#ooooooooooo-#...",
    ".############....",
];

/// The tall glass, for hot water and green tea, with a leaf on the rim.
/// Interior rows 1..=10 — ten fillable rows — 11x12 art px.
#[rustfmt::skip]
pub(crate) const TALL_GLASS: &[&str] = &[
    "########.##",
    "#ooooo-###.",
    "#ooooo-#...",
    "#ooooo-#...",
    "#ooooo-#...",
    "#ooooo-#...",
    "#ooooo-#...",
    "#ooooo-#...",
    "#ooooo-#...",
    "#ooooo-#...",
    "#ooooo-#...",
    ".######....",
];

/// The carafe, for a pot: the mug's rim and twice its width, with a ring handle
/// big enough to read as a jug's. Interior rows 1..=10 — ten fillable rows —
/// 20x12 art px.
#[rustfmt::skip]
pub(crate) const CARAFE: &[&str] = &[
    "##################..",
    "#ooooooooooooooo-#..",
    "#ooooooooooooooo-###",
    "#ooooooooooooooo-#o#",
    "#ooooooooooooooo-#o#",
    "#ooooooooooooooo-#o#",
    "#ooooooooooooooo-###",
    "#ooooooooooooooo-#..",
    "#ooooooooooooooo-#..",
    "#ooooooooooooooo-#..",
    "#ooooooooooooooo-#..",
    ".################...",
];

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

    /// Every bean pose that carries a face.
    const FACES: [(&str, &[&str]); 14] = [
        ("WALK_A", WALK_A),
        ("WALK_B", WALK_B),
        ("STAND", STAND),
        ("CHEER", CHEER),
        ("LEAP", LEAP),
        ("CROUCH", CROUCH),
        ("DIVE", DIVE),
        ("WAVE_A", WAVE_A),
        ("WAVE_B", WAVE_B),
        ("TURN_A", TURN_A),
        ("TURN_B", TURN_B),
        ("WARM_R_A", WARM_R_A),
        ("WARM_L_A", WARM_L_A),
        ("SWIM", SWIM),
    ];

    /// Every sprite in the module, for the rules that apply to all of them.
    const SPRITES: [(&str, &[&str]); 34] = [
        ("WALK_A", WALK_A),
        ("WALK_B", WALK_B),
        ("STAND", STAND),
        ("CHEER", CHEER),
        ("LEAP", LEAP),
        ("CROUCH", CROUCH),
        ("DIVE", DIVE),
        ("SUNK", SUNK),
        ("WAVE_A", WAVE_A),
        ("WAVE_B", WAVE_B),
        ("TURN_A", TURN_A),
        ("TURN_B", TURN_B),
        ("SLEEP", SLEEP),
        ("WARM_R_A", WARM_R_A),
        ("WARM_R_B", WARM_R_B),
        ("WARM_L_A", WARM_L_A),
        ("WARM_L_B", WARM_L_B),
        ("SIT", SIT),
        ("SWIM", SWIM),
        ("SWIM_SMALL", SWIM_SMALL),
        ("ZED_MARK", ZED_MARK),
        ("MITE", MITE),
        ("GRINDER", GRINDER),
        ("TANK", TANK),
        ("TRESTLE", TRESTLE),
        ("SPOUT", SPOUT),
        ("WHEEL_A", WHEEL_A),
        ("WHEEL_B", WHEEL_B),
        ("BUCKET", BUCKET),
        ("PENNANT_A", PENNANT_A),
        ("PENNANT_B", PENNANT_B),
        ("FIRE_A", FIRE_A),
        ("FIRE_B", FIRE_B),
        ("STEAM_A", STEAM_A),
    ];

    /// Everything this scene swaps or moves between beats.
    const SWAPPED: [(&str, &[&str]); 24] = [
        ("WALK_A", WALK_A),
        ("WALK_B", WALK_B),
        ("STAND", STAND),
        ("CHEER", CHEER),
        ("LEAP", LEAP),
        ("CROUCH", CROUCH),
        ("DIVE", DIVE),
        ("SUNK", SUNK),
        ("WAVE_A", WAVE_A),
        ("WAVE_B", WAVE_B),
        ("TURN_A", TURN_A),
        ("TURN_B", TURN_B),
        ("WARM_R_A", WARM_R_A),
        ("WARM_R_B", WARM_R_B),
        ("WARM_L_A", WARM_L_A),
        ("WARM_L_B", WARM_L_B),
        ("SIT", SIT),
        ("ZED_MARK", ZED_MARK),
        ("MITE", MITE),
        ("WHEEL_A", WHEEL_A),
        ("WHEEL_B", WHEEL_B),
        ("BUCKET", BUCKET),
        ("PENNANT_A", PENNANT_A),
        ("PENNANT_B", PENNANT_B),
    ];

    #[test]
    fn every_sprite_is_the_rectangle_it_was_drawn_as() {
        // The crowd is one species: every standing pose is the same grid with
        // its arm pixels somewhere else, so a pose that came out a different
        // size is a pose that was drawn rather than posed.
        for (name, pose) in [
            ("WALK_A", WALK_A),
            ("WALK_B", WALK_B),
            ("STAND", STAND),
            ("CHEER", CHEER),
            ("WAVE_A", WAVE_A),
            ("WAVE_B", WAVE_B),
            ("TURN_A", TURN_A),
            ("TURN_B", TURN_B),
            ("SLEEP", SLEEP),
        ] {
            dimensions(
                name,
                pose,
                usize::try_from(BEAN_W).unwrap(),
                usize::try_from(BEAN_H).unwrap(),
            );
        }

        for (name, grid, width, height) in [
            ("LEAP", LEAP, 9, 7),
            ("CROUCH", CROUCH, 9, 7),
            ("DIVE", DIVE, 9, 7),
            ("SUNK", SUNK, 9, 3),
            ("WARM_R_A", WARM_R_A, 10, 8),
            ("WARM_R_B", WARM_R_B, 10, 8),
            ("WARM_L_A", WARM_L_A, 10, 8),
            ("WARM_L_B", WARM_L_B, 10, 8),
            ("SIT", SIT, 10, usize::try_from(SIT_H).unwrap()),
            (
                "SWIM",
                SWIM,
                usize::try_from(SWIM_W).unwrap(),
                usize::try_from(SWIM_H).unwrap(),
            ),
            (
                "SWIM_SMALL",
                SWIM_SMALL,
                usize::try_from(DIP_W).unwrap(),
                usize::try_from(SWIM_H).unwrap(),
            ),
            ("ZED_MARK", ZED_MARK, 4, 4),
            ("MITE", MITE, 3, 3),
            ("GRINDER", GRINDER, 24, 8),
            ("TANK", TANK, 24, 16),
            ("TRESTLE", TRESTLE, 24, 6),
            ("SPOUT", SPOUT, 6, 4),
            ("WHEEL_A", WHEEL_A, 5, 5),
            ("WHEEL_B", WHEEL_B, 5, 5),
            ("BUCKET", BUCKET, 5, 4),
            ("PENNANT_A", PENNANT_A, 5, 3),
            ("PENNANT_B", PENNANT_B, 5, 3),
            ("FIRE_A", FIRE_A, 10, 5),
            ("FIRE_B", FIRE_B, 10, 5),
            ("STEAM_A", STEAM_A, 3, 5),
            ("STEAM_B", STEAM_B, 3, 5),
            ("CUP_SMALL", CUP_SMALL, 8, 9),
            ("HANDLE_SMALL", HANDLE_SMALL, 3, 5),
            ("MUG", MUG, 17, 12),
            ("TALL_GLASS", TALL_GLASS, 11, 12),
            ("CARAFE", CARAFE, 20, 12),
        ] {
            dimensions(name, grid, width, height);
        }
    }

    #[test]
    fn nothing_that_changes_between_beats_is_washed() {
        // The ghosting rule, as a test rather than a paragraph: a `+` or a `-`
        // on a sprite that is swapped between beats is a checker landing on
        // new device pixels every second, on a stage that is only fully
        // refreshed every fortieth tick.
        for (name, sprite) in SWAPPED {
            is_solid(name, sprite);
        }
        for (name, sprite) in [
            ("FIRE_A", FIRE_A),
            ("FIRE_B", FIRE_B),
            ("STEAM_A", STEAM_A),
            ("STEAM_B", STEAM_B),
            ("SWIM", SWIM),
            ("SWIM_SMALL", SWIM_SMALL),
        ] {
            is_solid(name, sprite);
        }
    }

    #[test]
    fn no_sprite_carries_a_half_tone_field() {
        // The gallery rule the shipped scenes keep and this one nearly broke:
        // the coffee is the only half-tone on the stage. `+` is the checker
        // `Canvas::wash` paints the liquid with, and nothing else on this
        // stage may hold one — a second grey field the size of the cup is a
        // decoy gauge, and the eye picks it about half the time.
        //
        // `-` is exempt by construction: it is the one-pixel inner edge every
        // box in this gallery carries, not a field.
        for (name, sprite) in SPRITES {
            for (index, row) in sprite.iter().enumerate() {
                assert!(
                    !row.contains('+'),
                    "{name}: row {index} carries a half-tone field, and the \
                     coffee is the only thing on this stage that may"
                );
            }
        }
        // And the cups, whose `-` right wall is the sanctioned exception.
        for (name, cup) in [
            ("CUP_SMALL", CUP_SMALL),
            ("MUG", MUG),
            ("TALL_GLASS", TALL_GLASS),
            ("CARAFE", CARAFE),
        ] {
            for row in cup {
                assert!(!row.contains('+'), "{name} carries a half-tone field");
            }
        }
    }

    #[test]
    fn every_bean_is_a_white_body_with_a_black_face() {
        // The house construction, and the failure this scene shipped a draft
        // of: inverted — a solid black body with knocked-out white features —
        // three white marks in a round head is the skull pictogram and has no
        // other reading, and sixteen solid black figures out-shout the cup.
        //
        // So: an interior of paper, one row of two black eyes, and a crease
        // touching it.
        for (name, pose) in FACES {
            // Matched as substrings rather than at a fixed column, because
            // the reaching poses hang their arm off a body that starts one
            // column further left.
            let eyes: Vec<usize> = pose
                .iter()
                .enumerate()
                .filter(|(_, row)| row.contains("#o#o#o#"))
                .map(|(index, _)| index)
                .collect();
            assert_eq!(eyes.len(), 1, "{name}: not exactly one pair of eyes");
            let eye = eyes[0];
            assert!(eye > 0, "{name}: no crown over the eyes");
            assert!(eye + 1 < pose.len(), "{name}: nothing under the eyes");
            let crease = |index: usize| pose[index].contains("#oo#oo#");
            assert!(
                crease(eye + 1) || crease(eye - 1),
                "{name}: the crease came away from the face"
            );
            // And the body is paper inside ink, not the other way round.
            assert!(
                pose.iter().any(|row| row.contains("#ooooo#")),
                "{name}: no clean paper interior — is it inverted?"
            );
        }
    }

    #[test]
    fn every_vessel_holds_exactly_its_fill_units() {
        for vessel in Vessel::ALL {
            let (left, right) = cups(vessel);
            for cup in [Some(left), right].into_iter().flatten() {
                let name = vessel.name();
                let rows = i32::try_from(cup.grid.len()).unwrap();
                let width = i32::try_from(cup.grid[0].len()).unwrap();
                assert_eq!(
                    cup.y + rows - 1,
                    COUNTER_TOP,
                    "{name}: not standing on the counter"
                );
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
                assert_eq!(cup.units, volume_units(vessel), "{name}: two denominators");
                // And every one of them clears the plumbing overhead, which is
                // the constraint that set the rim row in the first place.
                assert!(
                    cup.y > SPOUT_AT.1 + 3,
                    "{name}: the spout is drawn through the rim"
                );
            }
        }
    }

    #[test]
    fn the_spout_pours_into_every_vessel() {
        // The anchor that ties the scene together: one spout, five cups, and
        // the pour has to land inside all of them or the scene only works for
        // coffee.
        for vessel in Vessel::ALL {
            let (left, right) = cups(vessel);
            let name = vessel.name();
            let Some(right) = right else {
                assert!(
                    STREAM_X >= left.fill_x && STREAM_X + STREAM_W <= left.fill_x + left.fill_w,
                    "{name}: the spout misses the cup"
                );
                continue;
            };
            // The twin straddles it instead: the gap between the two cups is
            // exactly the trunk, and each arm of the fork lands in its own cup.
            let width = i32::try_from(left.grid[0].len()).unwrap();
            assert_eq!(left.x + width, STREAM_X, "{name}: the gap is not the trunk");
            assert_eq!(
                right.x,
                STREAM_X + STREAM_W,
                "{name}: the gap is off-centre"
            );
            let axis = STREAM_X * 2 + 1;
            assert_eq!(FORK_DROP_L + FORK_DROP_R, axis);
            for (_, west, east) in FORK_ARMS {
                assert_eq!(west + east + 1, axis);
            }
            for (cup, x) in [(left, FORK_DROP_L), (right, FORK_DROP_R)] {
                assert!(x >= cup.fill_x && x + FORK_DROP_W <= cup.fill_x + cup.fill_w);
            }
        }
    }

    #[test]
    fn an_empty_cup_is_never_poured_into() {
        // The worst pixel of round 2: with nothing in the cup the stream fell
        // to the floor, and three detached blocks of dash floated inside a
        // clean white mug — grit in the crockery. The fall now terminates on
        // the rim, and every vessel's top row is solid ink clear across its
        // liquid, so that last row of pour lands on the cup's own line and
        // nothing whatever is drawn below it.
        for vessel in Vessel::ALL {
            let (left, right) = cups(vessel);
            let name = vessel.name();
            for cup in [Some(left), right].into_iter().flatten() {
                assert_eq!(
                    cup.landing(0),
                    cup.y,
                    "{name}: the pour enters an empty cup"
                );
                assert!(
                    cup.landing(1) > cup.y,
                    "{name}: a cup with something in it is not poured into"
                );
                let rim = cup.grid[0].as_bytes();
                for column in cup.fill_x..cup.fill_x + cup.fill_w {
                    let index = usize::try_from(column - cup.x).unwrap();
                    assert_eq!(
                        rim[index], b'#',
                        "{name}: the rim is not solid over the liquid, so a pour \
                         that stops on it would show through"
                    );
                }
            }
        }
    }

    #[test]
    fn no_drop_of_a_splash_ever_stands_clear_of_the_stream() {
        // The mug grew a face at half fill: a drop either side of the 2-wide
        // stream, level with each other, over a wider bar on the row below —
        // two eyes and a nose over a mouth, in the middle of the gauge. Any
        // mark beside the stream and clear of it is an eye, and a second one
        // is the pair. So every drop touches the stream on the row it lands
        // on, the two of them go opposite ways, and they are on different
        // rows: nothing isolated, nothing symmetric.
        for (out, _, side) in SPLASH {
            assert_eq!(out, 1, "a drop thrown clear of the stream is an eye");
            assert!(side == 1 || side == -1, "a drop has to pick a side");
        }
        let [(_, first_row, first_side), (_, second_row, second_side)] = SPLASH;
        assert_ne!(
            first_side, second_side,
            "two drops the same way is a lean, and mirrored is a pair"
        );
        assert_ne!(
            first_row, second_row,
            "two drops on one row is a pair of eyes"
        );
    }

    #[test]
    fn the_pour_cannot_show_through_the_bean_it_falls_behind() {
        // The swimmer goes down last so the pour passes behind it, which is
        // only true where the sprite is opaque. Round 2's small swimmer left
        // the gap between its hands transparent, the stream filled it in, and
        // a bean with its arms up arrived as a solid black lump capping the
        // cup. So: in every vessel, every column the pour comes down that
        // crosses the swimmer is a column with no hole in it.
        for vessel in Vessel::ALL {
            let (left, right) = cups(vessel);
            let name = vessel.name();
            let runs = match right {
                None => vec![(left, STREAM_X, STREAM_W)],
                Some(right) => vec![
                    (left, FORK_DROP_L, FORK_DROP_W),
                    (right, FORK_DROP_R, FORK_DROP_W),
                ],
            };
            for (cup, x, w) in runs {
                let wide = cup.fill_w >= SWIM_W;
                let (grid, width) = if wide {
                    (SWIM, SWIM_W)
                } else {
                    (SWIM_SMALL, DIP_W)
                };
                let at = cup.fill_x + (cup.fill_w - width) / 2;
                for column in x..x + w {
                    if column < at || column >= at + width {
                        continue;
                    }
                    let index = usize::try_from(column - at).unwrap();
                    for (row, line) in grid.iter().enumerate() {
                        assert_ne!(
                            line.as_bytes()[index],
                            b'.',
                            "{name}: the pour comes down column {column}, and the \
                             swimmer has a hole in it at row {row}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_small_swimmer_is_more_paper_than_ink() {
        // The rule the round-2 sprite broke, and the reason it broke it: at
        // 3x5 there is no room for a body, so it came out a black lump with
        // one white pixel knocked out of it — the skull polarity this scene
        // spent round 2 removing from the crowd, back at one third scale, in
        // four of the six vessels. Five columns is what the liquid actually
        // is in all four of them, and five columns hold a bean.
        let cells = SWIM_SMALL.len() * SWIM_SMALL[0].len();
        let ink = SWIM_SMALL
            .iter()
            .flat_map(|row| row.chars())
            .filter(|&cell| cell == '#')
            .count();
        assert!(
            ink * 2 <= cells,
            "SWIM_SMALL is {ink} ink of {cells}: it is a lump again"
        );
        assert_eq!(
            i32::try_from(SWIM_SMALL[0].len()).unwrap(),
            DIP_W,
            "the small swimmer is not the width it is placed at"
        );
        // And it is a white body with black features, like every other bean
        // on this stage: a clean paper interior, and the features inside it.
        assert!(
            SWIM_SMALL.iter().any(|row| row.contains("ooo")),
            "SWIM_SMALL has no clean paper interior — is it inverted?"
        );
    }

    #[test]
    fn the_bean_surfaces_in_every_cup_with_paper_round_it() {
        // The scene's payoff, and it happens inside the gauge — which is the
        // only place on this stage a reader is guaranteed to be looking. It
        // has to fit every vessel with a column of paper between its arms and
        // the wall, or the silhouette welds itself to the cup.
        for vessel in Vessel::ALL {
            let (left, right) = cups(vessel);
            let name = vessel.name();
            for cup in [Some(left), right].into_iter().flatten() {
                let width = if cup.fill_w >= SWIM_W { SWIM_W } else { DIP_W };
                let x = cup.fill_x + (cup.fill_w - width) / 2;
                assert!(
                    x > cup.fill_x - 1 && x + width <= cup.fill_x + cup.fill_w,
                    "{name}: the swimmer does not fit the cup"
                );
                assert!(
                    x > cup.x && x + width <= cup.x + i32::try_from(cup.grid[0].len()).unwrap(),
                    "{name}: the swimmer is not clear of the walls"
                );
                // It shows up in the top two fifths of the cup and nowhere
                // below, so it is a reading rather than a decoration.
                let shows = |rows: i32| rows * SWIM_DEN >= i32::from(cup.units) * SWIM_NUM;
                assert!(!shows(0), "{name}: a swimmer in an empty cup");
                assert!(shows(i32::from(cup.units)), "{name}: never surfaces");
                // A blind brew is a third of the cup, always — and must never
                // see one, or a constant face would be reading as an event.
                assert!(
                    !shows(i32::from(cup.units) / 3),
                    "{name}: a blind brew surfaces a bean"
                );
            }
        }
    }

    #[test]
    fn the_queues_wrap_without_a_pop() {
        // The honesty property, as arithmetic: four steps is one gap, so the
        // lattice at beat 4 is the lattice at beat 0 — and a queue is a loop
        // rather than a count of how far along the brew is. Every queue also
        // has to run past both ends of what it draws, or the wrap pops at the
        // edges even though the lattice does not.
        assert_eq!(QUEUE_GAP, QUEUE_STEP * 4);
        for queue in [&FLOOR_QUEUE, &LATE_QUEUE, &GANTRY_QUEUE] {
            assert!(queue.from < queue.left - QUEUE_GAP + QUEUE_STEP);
            assert!(queue.from + (queue.count - 1) * QUEUE_GAP > queue.right);
            // And every beat shows the same number of them, or the crowd
            // visibly gains and loses a member on the turn.
            let seen = |beat: i32| {
                (0..queue.count)
                    .filter(|index| {
                        let x = queue.from + index * QUEUE_GAP - beat * QUEUE_STEP;
                        x >= queue.left && x <= queue.right
                    })
                    .count()
            };
            for beat in 1..4 {
                assert_eq!(seen(beat), seen(0), "beat {beat} is short of beans");
            }
        }
    }

    #[test]
    fn the_bench_is_the_same_bench_in_every_phase() {
        // One piece of geometry identical in all four phases, so a phase
        // change is a change of what is on the bench rather than a change of
        // world: the trestle, and the two machines that stand on it share its
        // columns and its top row.
        assert_eq!(GRINDER_X, TANK_X);
        assert_eq!(GRINDER[0].len(), TANK[0].len());
        assert_eq!(TRESTLE[0].len(), TANK[0].len());
        let grinder_bottom = GRINDER_Y + i32::try_from(GRINDER.len()).unwrap();
        let tank_bottom = TANK_Y + i32::try_from(TANK.len()).unwrap();
        assert_eq!(grinder_bottom, TRESTLE_Y, "the grinder is off its bench");
        assert_eq!(tank_bottom, TRESTLE_Y, "the boiler is off its bench");
    }

    #[test]
    fn no_bean_ever_stands_in_the_fire() {
        // The fire lives between the trestle's legs, and every bean that warms
        // itself at it stands outside that span.
        let (fire_x, _) = FIRE_AT;
        let fire = fire_x..fire_x + i32::try_from(FIRE_A[0].len()).unwrap();
        for (name, (x, _), width) in [
            ("warmer", WARMER, 10),
            ("far warmer", FAR_WARMER, 10),
            ("sitter", SITTER, 10),
            ("shiverer", SHIVERER, BEAN_W),
        ] {
            assert!(
                x + width <= fire.start || x >= fire.end,
                "{name} is standing in the fire"
            );
        }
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
                    let mut first = Recorder::new(frame());
                    let mut again = Recorder::new(frame());
                    let fill = Fill {
                        progress: 0,
                        volume: volume_units(vessel) / 2,
                    };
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
        // On the celebration nothing else moves with the fill except the
        // swimmer, so every extra row is exactly one row more ink — a solid
        // meniscus first, then the half wash it was promoted from — for as
        // long as the cup is below the row the bean surfaces on.
        for vessel in Vessel::ALL {
            let (left, right) = cups(vessel);
            let count = 1 + u32::from(right.is_some());
            let row = u32::try_from(left.fill_w * SCALE * SCALE).unwrap() * count;
            let mut last = None;
            for volume in 0..=left.units {
                let surfaced = i32::from(volume) * SWIM_DEN >= i32::from(left.units) * SWIM_NUM;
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
                if let Some(previous) = last
                    && !surfaced
                {
                    let step = if volume == 1 { row } else { row / 2 };
                    assert_eq!(
                        target.drawn(),
                        previous + step,
                        "{vessel:?} row {volume} is not a row"
                    );
                }
                last = Some(target.drawn());
            }
            // And the level still strictly rises across the swimmer's arrival.
            let ink = |volume: u16| {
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
                target.drawn()
            };
            for volume in 1..=left.units {
                assert!(
                    ink(volume) > ink(volume - 1),
                    "{vessel:?}: row {volume} did not add ink"
                );
            }
        }
    }
}
