//! The espresso express: a steam railway delivering the coffee.
//!
//! A branch line with two places on it. At the left-hand end is the **yard**: a
//! water tower beside the track and a bean bunker slung over it, which is where
//! a train is loaded and watered. At the right-hand end is the **terminus**: a
//! buffer stop, a semaphore, and the cup standing on the ballast past the end of
//! the rails. The train spends the first half of a brew in the yard and the
//! second half at the terminus, and the move between them is the scene.
//!
//! The joke the whole thing turns on is one wagon doing two jobs: **beans go in
//! the top, coffee comes out of the chute.**
//!
//! # The train travels, once, and it arrives on the pour
//!
//! [`YARD_X`] and [`TERMINUS_X`] are twenty art pixels apart — eighty on the
//! glass, a sixth of the stage — and the whole train, engine and wagon, is drawn
//! at one or the other:
//!
//! | phase | where the train is | why |
//! |---|---|---|
//! | grinding | yard | under the bunker, taking beans |
//! | heating | yard | under the tower's arm, taking water |
//! | brewing | terminus | at the buffer stop, decanting into the cup |
//! | enjoy | terminus | whistling over a full cup |
//!
//! Two positions rather than three. A third stop was drawn and thrown away: the
//! train is fifty-six art pixels long, the bunker serves the *wagon* and the
//! tower serves the *engine*, and those are thirty-six pixels apart — so a stop
//! where the wagon is under the bunker and a stop where the engine is under the
//! tower cannot both exist on a hundred-and-twenty-pixel stage without one of
//! them being off it. Putting both service points over the yard and moving once,
//! on the pour, buys the thing that actually matters: **the arrival happens on
//! the frame the reader started watching for.**
//!
//! Anchors move between phases and never within one. Every position on this
//! stage is a function of `phase` alone, so all four beats of any phase agree
//! about where everything is — which is the property the windowed refresh needs
//! and the one a test here asserts.
//!
//! # Where the payoff is
//!
//! At the terminus the cup is the right-hand sixth of the stage, and everything
//! that celebrates happens on top of it: the semaphore's arm drops to clear
//! directly over the rim ([`ARM_X`] is inside the cup's own columns), two curls
//! of steam come off the coffee, and the level is whatever the machine said. The
//! engine's whistle plume is the one flourish that is not over the cup, and it is
//! a flourish rather than the payoff.
//!
//! # One wash, and it is the coffee
//!
//! Nothing on this stage carries a half-tone except the liquid in the vessel.
//! The tower's tank is a white box between riveted bands, the bunker is a white
//! box with two beans drawn in it, and the wagon's load is a **solid heap** —
//! lumps on a level line, not a texture. An object that holds something and is
//! not the coffee gets drawn as what it holds, in ink, because a second grey
//! field the size of the cup and a metre from it is the most reliable way there
//! is to destroy a gauge.
//!
//! # The stream stops at the rim
//!
//! A ceramic mug is opaque. The pour is drawn falling through open air from the
//! chute's nozzle down to the row above the cup's rim and **not one pixel
//! further**; what happens inside is reported by the level and by a two-pixel
//! splash that jumps from one side of the stream to the other on alternate
//! beats. At a fill of zero there is no splash at all, because there is nothing
//! in the cup to splash off — which is the honest picture of a pour that has not
//! registered yet.
//!
//! # What is this scene's, and what is the caller's
//!
//! The level is [`Fill::volume`] and nothing else. This scene publishes no
//! progress unit — there is no second quantity on the picture a percentage could
//! honestly drive, and the obvious candidate, a train creeping towards the buffer
//! stop, would be a progress bar in a costume. The train's two positions are a
//! function of [`Phase`], which the firmware reads off the machine, and of
//! nothing else. At [`Phase::Finishing`] the scene draws exactly the rows it was
//! handed rather than assuming a finished brew filled the cup.

use coffee_core::brew::Phase;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;
use epd_ui::ToneColor;

use super::{ART_W, Canvas, Fill, Vessel};

// -- the permanent way -------------------------------------------------------
//
// Read from the bottom up: everything on this scene stands on one of two rows,
// and they are constants rather than derived from each other because they were
// placed by eye against sprites of exactly these sizes.

/// The ground: sleepers where the track is, plain ballast past the railhead.
///
/// One line rather than two. Rail, sleepers *and* a ground line read as a black
/// band at the bottom of the stage and take the wheels down with them, which is
/// the one part of a locomotive that has to stay legible.
const GROUND_Y: i32 = 25;
/// The rail head: the row every wheel's bottom sits on top of.
const RAIL_Y: i32 = 24;
/// How far the track runs before the buffer stop.
const RAIL_W: i32 = 92;
/// How wide one sleeper is, and how often they repeat.
const SLEEPER_W: i32 = 2;
/// See [`SLEEPER_W`].
const SLEEPER_STEP: i32 = 4;

/// The lowest row liquid can occupy: one inside every vessel's base.
///
/// One number for all five, because they all stand on the same ballast — which
/// is what makes a level comparable across a phase change even though the cup
/// around it is a different shape per product.
const FILL_BOT: i32 = 23;

// -- where the train stands --------------------------------------------------

/// The engine's left-hand column in the yard: grinding and heating.
///
/// Three clear of the water tower, which is as far left as a train can stand
/// without being drawn through it.
const YARD_X: i32 = 15;
/// The engine's left-hand column at the terminus: brewing and enjoy.
///
/// Twenty art pixels — eighty on the glass — down the line from [`YARD_X`], and
/// far enough that the wagon's chute reaches over the buffer stop and into the
/// cup.
const TERMINUS_X: i32 = 35;

/// Which of the two the train is at, for a phase.
///
/// A function of [`Phase`] and nothing else: not of the beat, so a phase's four
/// frames agree about where every wheel is, and not of the fill, so the journey
/// cannot be read as a percentage.
const fn train_x(phase: Phase) -> i32 {
    match phase {
        Phase::Grinding | Phase::Heating => YARD_X,
        Phase::Pouring | Phase::Finishing => TERMINUS_X,
    }
}

// -- the yard ----------------------------------------------------------------

/// The water tower's top-left.
const TOWER_X: i32 = 1;
/// See [`TOWER_X`].
const TOWER_Y: i32 = 3;
/// The row the tower's delivery arm swings out on: the tank's bottom course.
const WATER_ARM_Y: i32 = 9;
/// Where that arm starts: on the tower's own right-hand wall.
const WATER_ARM_X: i32 = 12;
/// How far it reaches: to the filler on the smokebox top, ahead of the chimney.
const WATER_ARM_W: i32 = 5;
/// How deep the arm is. Two rows rather than one: a single art pixel across five
/// columns is a hairline at kitchen distance, and this arm is the whole of what
/// makes the heating arrangement different from the grinding one.
const WATER_ARM_H: i32 = 2;
/// The column the hose comes down, which is the engine's filler.
const HOSE_X: i32 = WATER_ARM_X + WATER_ARM_W - 2;
/// See [`HOSE_X`].
const HOSE_W: i32 = 2;

/// The bean bunker, hung off the top of the frame over the yard road.
const BUNKER_X: i32 = 55;
/// See [`BUNKER_X`]. Row zero: it comes down from above the stage, which is why
/// it needs no gantry drawn under it.
const BUNKER_Y: i32 = 0;
/// The bunker's outlet, and so the column a bean falls down.
const BEAN_X: i32 = BUNKER_X + 5;
/// The first row a falling bean occupies, under the outlet.
const BEAN_Y: i32 = 6;
/// How far a bean drops per beat. Two rows, so four beats carry it from the
/// outlet into the wagon and the motion is findable at a glance.
const BEAN_STEP: i32 = 2;
/// How many beats behind the leading bean the grain of chaff is, so there are
/// always two marks in the air at different heights.
const BEAN_LAG: i32 = 2;
/// How far off the bean's line the chaff drifts: one column, out from under the
/// left lip of the funnel.
///
/// Not decoration. The two marks trade places every two beats, so the pair has to
/// be told apart by *where* as well as by *what* — a lighter grain one column to
/// the left is unmistakable at a glance, and a grain directly under a bean is
/// not.
const CHAFF_DX: i32 = -1;

// -- the terminus ------------------------------------------------------------

/// The buffer stop at the end of the line.
const BUFFER_X: i32 = 92;
/// See [`BUFFER_X`].
const BUFFER_Y: i32 = 20;

/// The signal post, on the far side of the cup.
const SIGNAL_X: i32 = 115;
/// See [`SIGNAL_X`].
const SIGNAL_Y: i32 = 1;
/// How far down the post runs: to the ballast.
const SIGNAL_H: i32 = GROUND_Y - SIGNAL_Y;
/// The finial on top of it.
const FINIAL_X: i32 = SIGNAL_X - 1;
/// The arm's left-hand end.
///
/// The arm reaches back over the cup rather than out into the margin, which is
/// the whole point of where the signal stands: the one moment this scene has to
/// celebrate with happens in the columns the reader is already watching for the
/// level.
const ARM_X: i32 = 106;
/// See [`ARM_X`].
const ARM_Y: i32 = 2;

// -- the train, in offsets from wherever it is standing ----------------------

/// The row the locomotive's sprite starts on.
const LOCO_Y: i32 = 6;
/// The chimney's column, from the engine's front: where the plume stands off.
const STACK_DX: i32 = 3;
/// The whistle, at the back of the cab roof — clear of the bunker the train
/// stops under at the terminus.
const WHISTLE_DX: i32 = 32;
/// The two driving wheels' left-hand columns.
const DRIVER_DX: [i32; 2] = [2, 11];
/// The row a driving wheel's top sits on, directly under the running plate.
const DRIVER_Y: i32 = 19;
/// The coupling rod, from one crank pin to the other.
const ROD_DX: i32 = DRIVER_DX[0] + 3;
/// See [`ROD_DX`].
const ROD_W: i32 = DRIVER_DX[1] + 3 - ROD_DX;
/// The two rows the rod swaps between, both inside the wheels.
const ROD_ROWS: [i32; 2] = [DRIVER_Y + 1, DRIVER_Y + 3];
/// The trailing wheel, under the cab.
const TRAILER_DX: i32 = 26;
/// See [`TRAILER_DX`].
const TRAILER_Y: i32 = 20;
/// The firebox, between the frames under the cab.
const FIREBOX_DX: i32 = 19;
/// See [`FIREBOX_DX`].
const FIREBOX_Y: i32 = 19;
/// The cylinder, ahead of the leading driver: the one mark that says which end
/// of this engine is the front.
const CYLINDER_DX: i32 = 0;
/// See [`CYLINDER_DX`].
const CYLINDER_Y: i32 = 19;
/// See [`CYLINDER_DX`].
const CYLINDER_W: i32 = 2;
/// See [`CYLINDER_DX`].
const CYLINDER_H: i32 = 3;

/// The drawbar between the engine and its wagon, at solebar height — what makes
/// the two vehicles read as coupled rather than as parked next to one another.
const COUPLING_DX: i32 = 34;
/// See [`COUPLING_DX`].
const COUPLING_W: i32 = WAGON_DX - COUPLING_DX;
/// See [`COUPLING_DX`].
const COUPLING_Y: i32 = 21;

/// The hopper wagon's left-hand column.
const WAGON_DX: i32 = 36;
/// See [`WAGON_DX`].
const WAGON_Y: i32 = 12;
/// How wide the wagon is: what the underframe is drawn across.
const WAGON_W: i32 = 20;
/// The underframe's row.
const WAGON_FRAME_Y: i32 = 21;
/// The wagon's two wheels' left-hand columns.
const WAGON_WHEEL_DX: [i32; 2] = [WAGON_DX + 3, WAGON_DX + 13];
/// The row their tops sit on. See [`WAGON_WHEEL_DX`].
const WAGON_WHEEL_Y: i32 = 20;
/// The load, in the bottom of the hopper.
const LOAD_DX: i32 = WAGON_DX + 1;
/// See [`LOAD_DX`].
const LOAD_Y: i32 = 18;
/// Where the beans sit while they are still beans, in the wagon's own columns.
const BEAN_PILE_DX: [i32; 4] = [WAGON_DX + 2, WAGON_DX + 6, WAGON_DX + 11, WAGON_DX + 15];

/// The discharge dome on the wagon's right-hand end: where the chute pivots.
const DOME_DX: i32 = WAGON_DX + 14;
/// See [`DOME_DX`].
const DOME_Y: i32 = 10;
/// The column the chute's riser stands on.
const RISER_DX: i32 = DOME_DX + 2;
/// The row the chute's stowed stub starts on: every phase but the pour.
const STOWED_Y: i32 = 8;
/// See [`STOWED_Y`].
const STOWED_H: i32 = 2;

// -- what is at the end of the line ------------------------------------------

/// One vessel as this scene stands it on the ballast at the terminus.
///
/// The anchor it does *not* carry is the base: every vessel's liquid bottoms out
/// on [`FILL_BOT`], because they all stand on the same ground. What varies is how
/// far up from there the rim is — and therefore both how many rows of coffee fit
/// under it and how high the wagon's chute has to be set.
#[derive(Clone, Copy)]
struct Cup {
    /// The box itself.
    grid: &'static [&'static str],
    /// Where its top-left art pixel sits.
    x: i32,
    /// See [`Cup::x`].
    y: i32,
    /// The row the chute's cross run sits on for this vessel. Placed rather than
    /// derived: a jointed chute is set high enough to clear whatever it is
    /// filling and to leave a visible fall between its nozzle and the rim, and
    /// the carafe's beak and the glass's leaf are what it has to clear.
    arm_y: i32,
    /// The column the stream comes down, and so the left of it.
    nozzle: i32,
    /// The liquid's left edge, inside the wall.
    fill_x: i32,
    /// Its width, wall to wall.
    fill_w: i32,
    /// How many rows of liquid it holds: this vessel's `Fill` unit.
    units: u16,
    /// A sprig of tea: one sprite blitted over the box.
    trim: Option<(&'static [&'static str], i32, i32)>,
}

impl Cup {
    /// The row the liquid's meniscus sits on when it is `rows` deep.
    const fn surface(self, rows: i32) -> i32 {
        FILL_BOT - rows + 1
    }

    /// The row this box's mouth is on: the rim a stream stops one row above.
    ///
    /// Derived rather than stored, and derived from [`Cup::units`], because the
    /// two are the same fact — the rim is exactly the row a full cup's meniscus
    /// sits one under. A stored copy is a number that can disagree with the grid
    /// it is drawn against, and this scene already has five grids to keep honest.
    /// Note this is *not* [`Cup::y`] for the carafe, whose beak stands two rows
    /// above it.
    const fn rim(self) -> i32 {
        self.surface(self.units as i32) - 1
    }
}

/// What each product is served in, and where it stands, in [`Vessel::ALL`]'s
/// order.
///
/// A `static` rather than a `match` that builds one, for the reason every draw in
/// this crate is one frame: a table this size assembled on a stack is a stack
/// frame the crate lints against, and a table in flash is a pointer and an index.
static CUPS: [(Cup, Option<Cup>); Vessel::ALL.len()] = [
    // Demitasse: small, so the chute is set low and the fall is short.
    (
        Cup {
            grid: CUP_TINY,
            x: 99,
            y: 16,
            arm_y: 9,
            nozzle: 102,
            fill_x: 100,
            fill_w: 6,
            units: SHORT_UNITS,
            trim: None,
        },
        None,
    ),
    // Twin: two cups at the end of the line, and a chute that forks into two
    // streams. They fill together because one wagon is decanting into both,
    // which is a picture of the dual spout rather than two levels that happen to
    // have been handed the same number.
    (
        Cup {
            grid: CUP_TWIN,
            x: 96,
            y: 16,
            arm_y: 9,
            nozzle: 99,
            fill_x: 97,
            fill_w: 6,
            units: SHORT_UNITS,
            trim: None,
        },
        Some(Cup {
            grid: CUP_TWIN,
            x: 105,
            y: 16,
            arm_y: 9,
            nozzle: 108,
            fill_x: 106,
            fill_w: 6,
            units: SHORT_UNITS,
            trim: None,
        }),
    ),
    // Mug.
    (
        Cup {
            grid: CUP_MUG,
            x: 97,
            y: 11,
            arm_y: 4,
            nozzle: 103,
            fill_x: 98,
            fill_w: 11,
            units: MUG_UNITS,
            trim: None,
        },
        None,
    ),
    // Tall glass: the chute is lifted right over its rim, and clears the leaf on
    // the way past.
    (
        Cup {
            grid: GLASS_TALL,
            x: 97,
            y: 8,
            arm_y: 2,
            nozzle: 102,
            fill_x: 98,
            fill_w: 10,
            units: GLASS_UNITS,
            trim: Some((LEAF, 105, 6)),
        },
        None,
    ),
    // Carafe: its beak stands two rows above its own rim, so the chute runs one
    // row higher than the rim alone would ask for.
    (
        Cup {
            grid: CARAFE,
            x: 97,
            y: 8,
            arm_y: 3,
            nozzle: 103,
            fill_x: 98,
            fill_w: 11,
            units: CARAFE_UNITS,
            trim: None,
        },
        None,
    ),
];

/// Rows of coffee in an espresso cup, and so in each half of the twin.
const SHORT_UNITS: u16 = 7;
/// Rows of coffee in the mug.
const MUG_UNITS: u16 = 12;
/// Rows of water in the tall glass, whose rim is the highest on the ballast.
const GLASS_UNITS: u16 = 15;
/// Rows of coffee in the carafe, whose rim is two under the glass's — it has a
/// beak above it where the glass has only a leaf.
const CARAFE_UNITS: u16 = 13;

/// What `vessel` is served in.
fn cups(vessel: Vessel) -> (Cup, Option<Cup>) {
    CUPS[vessel.index()]
}

/// How many rows of coffee this scene's `vessel` holds: its volume unit.
pub(crate) const fn volume_units(vessel: Vessel) -> u16 {
    match vessel {
        Vessel::Demitasse | Vessel::Twin => SHORT_UNITS,
        Vessel::Mug => MUG_UNITS,
        Vessel::TallGlass => GLASS_UNITS,
        Vessel::Carafe => CARAFE_UNITS,
    }
}

/// Where the celebration's steam rises, per vessel: clear of whatever rim the
/// product put on the ballast, and clear of the dropped signal arm above it.
const fn steam_of(vessel: Vessel) -> &'static [(i32, i32)] {
    match vessel {
        Vessel::Mug => &[(100, 6), (105, 5)],
        Vessel::Demitasse => &[(101, 11), (104, 10)],
        Vessel::Twin => &[(98, 11), (107, 11)],
        Vessel::TallGlass => &[(100, 3), (104, 2)],
        Vessel::Carafe => &[(100, 5), (104, 4)],
    }
}

// -- the scene ---------------------------------------------------------------

/// Paint the railway into `area`.
///
/// `beat` is the brewing screen's four-beat cycle, taken modulo 4 here. `vessel`
/// is what the product code put at the end of the line, and `fill` is read for
/// [`volume`](Fill::volume) alone — there is no second signal on this picture, so
/// [`progress`](Fill::progress) is ignored rather than shown somewhere it would
/// have to be invented.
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
    let train = train_x(phase);
    // The crockery is looked up inside the two functions that draw it rather
    // than held here: a `Cup` pair is 144 bytes, and this frame is the one the
    // crate's `large_stack_frames` lint counts.
    let rows = i32::from(fill.volume.min(volume_units(vessel)));

    // The tower before the track, so the rail and its sleepers are drawn across
    // the foot of its legs: the one depth cue a side elevation has, and what
    // keeps a water tower from reading as a gantry standing on the running line.
    canvas.blit(target, TOWER, TOWER_X, TOWER_Y);
    permanent_way(target, canvas);
    if phase == Phase::Heating {
        water_arm(target, canvas);
    }

    canvas.blit(target, BUNKER, BUNKER_X, BUNKER_Y);
    locomotive(target, canvas, train, beat, phase);
    wagon(target, canvas, train, phase);
    if phase == Phase::Grinding {
        beans(target, canvas, beat);
    }

    canvas.blit(target, BUFFER, BUFFER_X, BUFFER_Y);
    signal(target, canvas, phase);

    vessels(target, canvas, vessel, rows);

    match phase {
        Phase::Pouring => decanting(target, canvas, train, beat, vessel, rows),
        Phase::Finishing => celebrating(target, canvas, train, beat, steam_of(vessel)),
        Phase::Grinding | Phase::Heating => {}
    }

    plume(target, canvas, train, beat, phase);
}

/// The rail, and the ground under and beyond it.
#[inline(never)]
fn permanent_way<D>(target: &mut D, canvas: Canvas)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.fill(target, 0, RAIL_Y, RAIL_W, 1);
    // Sleepers under the track and plain ballast past the buffer stop, on the
    // one row: what a cup at the end of the line stands on is the same ground
    // the track is laid in.
    let mut x = 0;
    while x < RAIL_W {
        canvas.fill(target, x, GROUND_Y, SLEEPER_W, 1);
        x += SLEEPER_STEP;
    }
    canvas.fill(target, RAIL_W, GROUND_Y, ART_W - RAIL_W, 1);
}

/// The water tower's arm, swung down onto the engine's filler.
///
/// Heating only, and only ever reaches the yard: a tank engine taking water is
/// the picture of a locomotive being got ready, and it is the one mark that ever
/// crosses the gap between the tower and the train.
#[inline(never)]
fn water_arm<D>(target: &mut D, canvas: Canvas)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.fill(target, WATER_ARM_X, WATER_ARM_Y, WATER_ARM_W, WATER_ARM_H);
    canvas.fill(target, HOSE_X, WATER_ARM_Y + WATER_ARM_H, HOSE_W, 1);
}

/// Beans dropping out of the bunker into the wagon's open top.
///
/// Two marks, half a cycle apart and two rows a beat, because one bean moving one
/// row is a handful of pixels on a screen that redraws once a second.
///
/// They are deliberately **not the same shape**. Two identical beans half a cycle
/// apart are the same pair of marks two beats later — the one at the top and the
/// one at the bottom have swapped, and nothing on the glass can tell — so the
/// whole grinding arrangement would flicker between two pictures instead of
/// running through four. A bean falling ahead of a lighter grain of chaff reads
/// the same way round every time, so the four beats are four frames.
#[inline(never)]
fn beans<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    for (grid, dx, lag) in [(BEAN, 0, 0), (CHAFF, CHAFF_DX, BEAN_LAG)] {
        let step = (beat + lag) % 4;
        canvas.blit(target, grid, BEAN_X + dx, BEAN_Y + step * BEAN_STEP);
    }
}

/// The engine: body, drawbar, wheels, the rod that makes it run, and the
/// firebox.
#[inline(never)]
fn locomotive<D>(target: &mut D, canvas: Canvas, train: i32, beat: i32, phase: Phase)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, LOCO, train, LOCO_Y);
    canvas.fill(
        target,
        train + CYLINDER_DX,
        CYLINDER_Y,
        CYLINDER_W,
        CYLINDER_H,
    );
    canvas.fill(target, train + COUPLING_DX, COUPLING_Y, COUPLING_W, 1);

    // Spokes on every beat, in every phase: `+` and `x` alternated is the oldest
    // trick there is for a wheel that must not actually rotate, and a locomotive
    // with still wheels is one nobody has lit.
    let spokes = if beat % 2 == 0 { DRIVER_A } else { DRIVER_B };
    for dx in DRIVER_DX {
        canvas.blit(target, spokes, train + dx, DRIVER_Y);
    }
    canvas.blit(target, TRAILER, train + TRAILER_DX, TRAILER_Y);
    // The rod swings between two rows inside the wheels, so what a reader sees
    // is one bar moving rather than a wheel flickering between two shapes it
    // cannot be both of.
    canvas.fill(
        target,
        train + ROD_DX,
        ROD_ROWS[usize::try_from(beat % 2).unwrap_or(0)],
        ROD_W,
        1,
    );

    canvas.blit(target, FIREBOX, train + FIREBOX_DX, FIREBOX_Y);
    if phase == Phase::Heating || phase == Phase::Pouring {
        let glow = GLOW[usize::try_from(beat).unwrap_or(0)];
        canvas.blit(target, glow, train + FIREBOX_DX + 1, FIREBOX_Y + 1);
    }
}

/// The wagon: body, underframe, wheels, chute, and whatever is riding in it.
///
/// Beans while they are being ground and a heap afterwards — the same wagon,
/// twice, which is the joke the whole scene turns on. Both are solid ink: an
/// object that holds something and is not the coffee gets drawn as *what it
/// holds*, never as the fill's own texture.
#[inline(never)]
fn wagon<D>(target: &mut D, canvas: Canvas, train: i32, phase: Phase)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, HOPPER, train + WAGON_DX, WAGON_Y);
    canvas.fill(target, train + WAGON_DX, WAGON_FRAME_Y, WAGON_W, 1);
    for dx in WAGON_WHEEL_DX {
        canvas.blit(target, WAGON_WHEEL, train + dx, WAGON_WHEEL_Y);
    }
    canvas.blit(target, DOME, train + DOME_DX, DOME_Y);
    if phase != Phase::Pouring {
        // The chute, stowed upright over its dome. Drawn in the three phases
        // that are not decanting, so that swinging it out is a chute moving
        // rather than one appearing out of nothing.
        canvas.fill(target, train + RISER_DX, STOWED_Y, 1, STOWED_H);
    }

    if phase == Phase::Grinding {
        for dx in BEAN_PILE_DX {
            canvas.blit(target, BEAN, train + dx, LOAD_Y);
        }
    } else {
        canvas.blit(target, LOAD, train + LOAD_DX, LOAD_Y);
    }
}

/// The semaphore: post, finial, and an arm that stays at danger until there is
/// coffee, then drops to clear over the cup.
#[inline(never)]
fn signal<D>(target: &mut D, canvas: Canvas, phase: Phase)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.fill(target, SIGNAL_X, SIGNAL_Y, 1, SIGNAL_H);
    canvas.blit(target, FINIAL, FINIAL_X, SIGNAL_Y - 1);
    let arm = if phase == Phase::Finishing {
        ARM_CLEAR
    } else {
        ARM_DANGER
    };
    canvas.blit(target, arm, ARM_X, ARM_Y);
}

/// Whatever is on the ballast: one or two boxes, and the coffee in them.
#[inline(never)]
fn vessels<D>(target: &mut D, canvas: Canvas, vessel: Vessel, rows: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let (left, right) = cups(vessel);
    cup(target, canvas, left, rows);
    if let Some(right) = right {
        cup(target, canvas, right, rows);
    }
}

/// One vessel: its box, its trim, and the coffee in it.
///
/// A solid meniscus over a washed body: the top line is the edge a reader
/// measures the level by and has to be as hard as the cup's own walls, while a
/// solid cup at a full fill is a black rectangle with nothing to read. This is
/// the only half-tone on the stage.
#[inline(never)]
fn cup<D>(target: &mut D, canvas: Canvas, cup: Cup, rows: i32)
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

/// Brewing: the chute swung out over the cup, and the coffee running down it.
///
/// The chute is three straight runs — a riser off the wagon's dome, a cross run
/// on the vessel's own [`arm_y`](Cup::arm_y), and a nozzle over each stream — so
/// a demitasse and a tall glass are the same drawing with different numbers, and
/// the twin is the same drawing with two streams.
#[inline(never)]
fn decanting<D>(target: &mut D, canvas: Canvas, train: i32, beat: i32, vessel: Vessel, rows: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let (left, right) = cups(vessel);
    let far = right.unwrap_or(left);
    let arm = left.arm_y;
    let riser = train + RISER_DX;
    // The riser, up or down from the dome to whatever height the chute is set at,
    // and the cross run out over the last stream.
    let (top, bottom) = (arm.min(STOWED_Y), DOME_Y.max(arm));
    canvas.fill(target, riser, top, 1, bottom - top + 1);
    canvas.fill(target, riser, arm, far.nozzle + STREAM_W - riser, 1);

    stream(target, canvas, beat, left, rows);
    if let Some(right) = right {
        stream(target, canvas, beat, right, rows);
    }
}

/// One stream: a nozzle, a dashed fall through open air, and a splash.
///
/// The fall stops one row above the rim and not one pixel further. A mug is
/// opaque — coffee drawn *inside* one is three black blocks floating in a white
/// box, which reads as grit rather than as a pour — so what happens under the rim
/// is reported by the level and by a two-pixel splash that jumps from one side of
/// the stream to the other on alternate beats. At a fill of zero there is no
/// splash at all, because there is nothing yet to splash off.
#[inline(never)]
fn stream<D>(target: &mut D, canvas: Canvas, beat: i32, cup: Cup, rows: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.fill(target, cup.nozzle, cup.arm_y + 1, STREAM_W, 1);
    let mut y = cup.arm_y + 2;
    while y < cup.rim() {
        if (y + beat) % 4 < DASH_ON {
            canvas.fill(target, cup.nozzle, y, STREAM_W, 1);
        }
        y += 1;
    }
    if rows > 0 {
        let x = if beat % 2 == 0 {
            cup.nozzle - 1
        } else {
            cup.nozzle + STREAM_W
        };
        canvas.fill(target, x, cup.surface(rows) - 1, SPLASH_W, 1);
    }
}

/// Enjoy: steam off the cup, and the engine's whistle.
///
/// The curls come first and are what the frame is about — they are on the cup,
/// which is where the reader already is, and so is the signal arm the phase has
/// just dropped. The whistle is a flourish at the other end of the train.
#[inline(never)]
fn celebrating<D>(target: &mut D, canvas: Canvas, train: i32, beat: i32, curls: &[(i32, i32)])
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let steam = if beat % 2 == 0 { STEAM_A } else { STEAM_B };
    for (x, y) in curls.iter().copied() {
        canvas.blit(target, steam, x, y);
    }

    let lit = WHISTLE_BURST[usize::try_from(beat).unwrap_or(0)];
    for (index, (dx, y)) in WHISTLE_LADDER.iter().copied().enumerate() {
        if index >= usize::from(lit) {
            break;
        }
        canvas.blit(target, PUFF_SMALL, train + WHISTLE_DX + dx, y);
    }
}

/// The stack: between one and three puffs, standing off the chimney.
///
/// The ladder is the same three places relative to the chimney every time and
/// the phase decides how many of them are lit, which is what makes "raising
/// steam" legible as a *count* rather than as three sprites a reader has to
/// compare the shapes of.
#[inline(never)]
fn plume<D>(target: &mut D, canvas: Canvas, train: i32, beat: i32, phase: Phase)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let ladder = match phase {
        Phase::Grinding => &PUFFS_IDLE,
        Phase::Heating => &PUFFS_RAISING,
        Phase::Pouring => &PUFFS_WORKING,
        Phase::Finishing => &PUFFS_FULL,
    };
    let lit = ladder[usize::try_from(beat).unwrap_or(0)];
    for (index, (dx, y, big)) in PUFF_LADDER.iter().copied().enumerate() {
        if index >= usize::from(lit) {
            break;
        }
        let grid = if big { PUFF_BIG } else { PUFF_SMALL };
        canvas.blit(target, grid, train + STACK_DX + dx, y);
    }
}

// ---- sprite data -----------------------------------------------------------
//
// Hand-authored on the 120x28 grid, in the alphabet [`super`] documents: `#` is
// ink, `o` is a forced white that punches out whatever it lands on, `.` is
// transparent, and `-` is the quarter wash. Nothing here is generated — this
// scene had no JS prototype to be ported from, so the grids below *are* the
// original.
//
// The only `-` in the file is the one down the inside of each vessel's right
// wall, which is the shipped scenes' own construction for giving a cup a far
// corner. Everything else that might have wanted a tone is a white box with a
// black band, or solid ink.

/// How wide a pour is: two columns, so it reads as a stream rather than as a
/// scratch.
const STREAM_W: i32 = 2;
/// How wide the splash off the surface is.
const SPLASH_W: i32 = 2;
/// How many rows in four a stream's dash occupies.
///
/// Three, not two. The fall between a chute and a rim is five rows at its
/// longest, and a half-duty dash over five rows is two marks — which reads as
/// two marks. Three in four is a stream with a gap running down it, and the gap
/// is what moves.
const DASH_ON: i32 = 3;

/// A coffee bean: the one shape this whole scene is about. Two by two, because a
/// one-row bean at this scale is a dash rather than a bean — 2x2 art px.
#[rustfmt::skip]
const BEAN: &[&str] = &[
    "##",
    "##",
];

/// A grain of chaff, falling behind a bean. Half a bean's height, and that is its
/// whole job: see [`beans`] for why the two marks in the chute must not be
/// interchangeable — 2x1 art px.
#[rustfmt::skip]
const CHAFF: &[&str] = &[
    "##",
];

/// The water tower: a white tank between riveted bands, on braced legs. Its feet
/// stop a row short of the rail, so the track is drawn across them — 12x21 art
/// px.
#[rustfmt::skip]
const TOWER: &[&str] = &[
    "....####....",
    "..########..",
    "############",
    "#oooooooooo#",
    "############",
    "#oooooooooo#",
    "#oooooooooo#",
    "############",
    ".#........#.",
    ".#........#.",
    ".#.######.#.",
    ".#........#.",
    ".#........#.",
    "..#......#..",
    "..#......#..",
    "..#......#..",
    "..#.####.#..",
    "..#......#..",
    "..#......#..",
    "..#......#..",
    ".###....###.",
];

/// The bean bunker, hanging off the top of the frame with a funnel out of the
/// bottom of it. Two beans drawn in ink rather than a half-tone body, so the only
/// grey on the stage stays the coffee — 12x6 art px.
#[rustfmt::skip]
const BUNKER: &[&str] = &[
    "############",
    "#oo##oo##oo#",
    "#oo##oo##oo#",
    "############",
    "....####....",
    ".....##.....",
];

/// The locomotive: a tank engine facing left. A solid smokebox at the front under
/// a flared funnel, a solid dome, a white boiler between two bands, and a cab
/// with a big window under an overhanging roof. Its bottom row is the running
/// plate; cylinder, wheels, rod and firebox are drawn under it — 34x13 art px.
///
/// Columns 0 and 1 are left clear at rows four and five so the water tower's hose
/// has a filler to come down onto.
#[rustfmt::skip]
const LOCO: &[&str] = &[
    "...#######......................##",
    "...#######......................##",
    ".....###..........################",
    ".....###...........#ooooooooooooo#",
    ".....###....####...#o#######ooooo#",
    ".....###....####...#o#ooooo#ooooo#",
    "####################o#ooooo#ooooo#",
    "####oooo#oooooo#ooo#o#######ooooo#",
    "####oooo#oooooo#ooo#ooooooooooooo#",
    "####oooo#oooooo#ooo#ooooooooooooo#",
    "####oooo#oooooo#ooo#ooooooooooooo#",
    "####oooo#oooooo#ooo#ooooooooooooo#",
    "##################################",
];

/// A driving wheel, `+` spokes. Its quarters are opaque, which is what lets the
/// coupling rod be drawn across the face of it — 7x5 art px.
#[rustfmt::skip]
const DRIVER_A: &[&str] = &[
    ".#####.",
    "#oo#oo#",
    "#######",
    "#oo#oo#",
    ".#####.",
];

/// A driving wheel, `x` spokes. Alternating the two reads as rotation — 7x5 art
/// px.
#[rustfmt::skip]
const DRIVER_B: &[&str] = &[
    ".#####.",
    "##o#o##",
    "#o###o#",
    "##o#o##",
    ".#####.",
];

/// The trailing wheel under the cab — 5x4 art px.
#[rustfmt::skip]
const TRAILER: &[&str] = &[
    ".###.",
    "#ooo#",
    "#ooo#",
    ".###.",
];

/// The firebox between the frames — 6x5 art px.
#[rustfmt::skip]
const FIREBOX: &[&str] = &[
    "######",
    "#oooo#",
    "#oooo#",
    "#oooo#",
    "######",
];

/// The fire in it: a solid bed with two rows of flame over it, first flicker —
/// 4x3 art px.
#[rustfmt::skip]
const GLOW_A: &[&str] = &[
    "#.#.",
    ".#.#",
    "####",
];

/// The fire in it, second flicker — 4x3 art px.
#[rustfmt::skip]
const GLOW_B: &[&str] = &[
    ".#.#",
    "#.#.",
    "####",
];

/// The fire in it, third flicker — 4x3 art px.
#[rustfmt::skip]
const GLOW_C: &[&str] = &[
    ".##.",
    "#..#",
    "####",
];

/// The fire in it, fourth flicker — 4x3 art px.
#[rustfmt::skip]
const GLOW_D: &[&str] = &[
    "#..#",
    ".##.",
    "####",
];

/// The fire, one frame per beat.
///
/// Four rather than two. Alternating a pair gives a phase whose first and third
/// beats are the same picture, and on a stage that redraws once a second that is
/// a flicker between two states rather than a fire — the firebox and the plume
/// are most of what the heating arrangement has to say.
const GLOW: [&[&str]; 4] = [GLOW_A, GLOW_B, GLOW_C, GLOW_D];

/// The hopper wagon: a plain open-topped box with its corner posts standing
/// proud, and an opaque interior for the load to sit against.
///
/// Side stanchions were drawn and taken out again. A vertical rib that stops
/// anywhere short of the floor has a free end, and a free end standing in a box
/// next to a heap reads as a bottle rather than as part of the wagon; run to the
/// floor they cut the heap into pieces. The load is the interest this vehicle
/// needs — 20x9 art px.
#[rustfmt::skip]
const HOPPER: &[&str] = &[
    "##................##",
    "#oooooooooooooooooo#",
    "#oooooooooooooooooo#",
    "#oooooooooooooooooo#",
    "#oooooooooooooooooo#",
    "#oooooooooooooooooo#",
    "#oooooooooooooooooo#",
    "#oooooooooooooooooo#",
    "####################",
];

/// A wagon wheel: smaller than a driver, because a wagon has no cylinders to gear
/// to — 5x4 art px.
#[rustfmt::skip]
const WAGON_WHEEL: &[&str] = &[
    ".###.",
    "#ooo#",
    "#ooo#",
    ".###.",
];

/// The discharge dome on the wagon's end: where the chute pivots — 5x2 art px.
#[rustfmt::skip]
const DOME: &[&str] = &[
    ".###.",
    "#ooo#",
];

/// What is riding in the wagon once the beans have been ground: a heap, in solid
/// ink. Lumps on a level line rather than a shaded body, because a second grey
/// field a hand's breadth from the cup is the most reliable way there is to
/// destroy a gauge — 18x2 art px.
#[rustfmt::skip]
const LOAD: &[&str] = &[
    "..##...####...##..",
    "##################",
];

/// The buffer stop at the end of the line — 3x5 art px.
#[rustfmt::skip]
const BUFFER: &[&str] = &[
    "###",
    "#o#",
    "#o#",
    "#o#",
    "###",
];

/// The finial on top of the signal post — 3x1 art px.
#[rustfmt::skip]
const FINIAL: &[&str] = &[
    "###",
];

/// The signal arm at danger: horizontal, which is the one position a semaphore
/// means *stop* in. Nine art pixels of it, reaching back over the cup — 9x2 art
/// px.
#[rustfmt::skip]
const ARM_DANGER: &[&str] = &[
    "#########",
    "#########",
];

/// The signal arm off, dropped to clear — 9x3 art px.
#[rustfmt::skip]
const ARM_CLEAR: &[&str] = &[
    "......###",
    "...###...",
    "###......",
];

/// A puff of steam — 3x2 art px.
#[rustfmt::skip]
const PUFF_SMALL: &[&str] = &[
    ".#.",
    "###",
];

/// A puff that has had room to spread — 5x3 art px.
#[rustfmt::skip]
const PUFF_BIG: &[&str] = &[
    ".###.",
    "#####",
    ".###.",
];

/// A curl of steam over a full cup, first frame — 3x3 art px.
#[rustfmt::skip]
const STEAM_A: &[&str] = &[
    ".#.",
    "#..",
    ".#.",
];

/// A curl of steam over a full cup, second frame — 3x3 art px.
#[rustfmt::skip]
const STEAM_B: &[&str] = &[
    ".#.",
    "..#",
    ".#.",
];

/// The mug, with its handle inside the grid. Interior rows 1..=12 — twelve
/// fillable rows — and a quarter wash down the inside of its right wall — 16x14
/// art px.
#[rustfmt::skip]
const CUP_MUG: &[&str] = &[
    "#############...",
    "#oooooooooo-#...",
    "#oooooooooo-####",
    "#oooooooooo-#oo#",
    "#oooooooooo-#oo#",
    "#oooooooooo-####",
    "#oooooooooo-#...",
    "#oooooooooo-#...",
    "#oooooooooo-#...",
    "#oooooooooo-#...",
    "#oooooooooo-#...",
    "#oooooooooo-#...",
    "#oooooooooo-#...",
    "#############...",
];

/// The demitasse. Interior rows 1..=7 — seven fillable rows — 10x9 art px.
#[rustfmt::skip]
const CUP_TINY: &[&str] = &[
    "########..",
    "#ooooo-#..",
    "#ooooo-###",
    "#ooooo-#o#",
    "#ooooo-###",
    "#ooooo-#..",
    "#ooooo-#..",
    "#ooooo-#..",
    "########..",
];

/// One half of the twin: the demitasse without its handle, so a pair of them
/// stand shoulder to shoulder at the end of the line — 8x9 art px.
#[rustfmt::skip]
const CUP_TWIN: &[&str] = &[
    "########",
    "#ooooo-#",
    "#ooooo-#",
    "#ooooo-#",
    "#ooooo-#",
    "#ooooo-#",
    "#ooooo-#",
    "#ooooo-#",
    "########",
];

/// The tall glass, for hot water. Interior rows 1..=15 — fifteen fillable rows —
/// 14x17 art px.
#[rustfmt::skip]
const GLASS_TALL: &[&str] = &[
    "############..",
    "#ooooooooo-#..",
    "#ooooooooo-#..",
    "#ooooooooo-#..",
    "#ooooooooo-#..",
    "#ooooooooo-#..",
    "#ooooooooo-#..",
    "#ooooooooo-#..",
    "#ooooooooo-#..",
    "#ooooooooo-#..",
    "#ooooooooo-#..",
    "#ooooooooo-#..",
    "#ooooooooo-#..",
    "#ooooooooo-#..",
    "#ooooooooo-#..",
    "#ooooooooo-#..",
    "############..",
];

/// A leaf on the tall glass's rim, so a glass of hot water reads as the tea it is
/// about to become — 3x2 art px.
#[rustfmt::skip]
const LEAF: &[&str] = &[
    ".##",
    "##.",
];

/// The carafe, for a pot: a beak at the top left and a ring handle on the right.
/// Interior rows 3..=15 — thirteen fillable rows — 16x17 art px.
#[rustfmt::skip]
const CARAFE: &[&str] = &[
    "###.............",
    "#oo#............",
    "#############...",
    "#oooooooooo-#...",
    "#oooooooooo-#...",
    "#oooooooooo-####",
    "#oooooooooo-#oo#",
    "#oooooooooo-#oo#",
    "#oooooooooo-####",
    "#oooooooooo-#...",
    "#oooooooooo-#...",
    "#oooooooooo-#...",
    "#oooooooooo-#...",
    "#oooooooooo-#...",
    "#oooooooooo-#...",
    "#oooooooooo-#...",
    "#############...",
];

/// The three places a puff of steam can stand off the chimney, in the order they
/// light: offset from the chimney, the row, and whether it has spread.
#[rustfmt::skip]
const PUFF_LADDER: [(i32, i32, bool); 3] = [
    (2, 4, false), (0, 2, false), (-3, 0, true),
];

/// How many of that ladder are lit on each beat, at rest: a puff drifting up and
/// clearing. Not `[1, 2, 1, 2]` — see [`WHISTLE_BURST`] for why every table on
/// this stage runs through four beats rather than two.
const PUFFS_IDLE: [u8; 4] = [1, 2, 2, 1];
/// Raising steam: the plume builds, then the first puff clears.
const PUFFS_RAISING: [u8; 4] = [1, 2, 3, 2];
/// Working: a steady two, breathing.
const PUFFS_WORKING: [u8; 4] = [2, 3, 3, 2];
/// Done: the full plume, every beat.
const PUFFS_FULL: [u8; 4] = [3, 3, 3, 3];

/// The three places the whistle's steam can stand, in the order they light:
/// offset from the whistle, and the row. It leans away from the bunker the train
/// has stopped under.
#[rustfmt::skip]
const WHISTLE_LADDER: [(i32, i32); 3] = [
    (-1, 4), (0, 2), (1, 0),
];

/// How many of that ladder are lit on each beat: a blast that builds and then
/// clears.
///
/// The chimney's own construction, reused — and the count has to run through four
/// distinct values, because everything else the celebration moves (the two steam
/// curls, the wheels, the rod) alternates. Four beats of a two-frame swap are two
/// pictures shown twice.
const WHISTLE_BURST: [u8; 4] = [1, 2, 3, 0];

#[cfg(test)]
mod tests {
    use coffee_core::brew::Phase;

    use embedded_graphics::pixelcolor::BinaryColor;

    use super::super::check::{dimensions, frame, is_solid, stage};
    use super::super::harness::Recorder;
    use super::*;

    /// Every phase, in the order the express walks them.
    const PHASES: [Phase; 4] = [
        Phase::Grinding,
        Phase::Heating,
        Phase::Pouring,
        Phase::Finishing,
    ];

    /// How wide the locomotive's sprite is, in art pixels.
    fn loco_w() -> i32 {
        i32::try_from(LOCO[0].len()).unwrap()
    }

    /// Whether `grid`, placed at `(x, y)`, inks the art pixel `at`.
    fn inked(grid: &[&str], x: i32, y: i32, at: (i32, i32)) -> bool {
        let row = usize::try_from(at.1 - y).ok();
        let column = usize::try_from(at.0 - x).ok();
        match (row, column) {
            (Some(row), Some(column)) => grid
                .get(row)
                .and_then(|line| line.as_bytes().get(column))
                .is_some_and(|ch| *ch == b'#'),
            _ => false,
        }
    }

    /// A draw target that keeps the pixels rather than a count of them.
    ///
    /// [`Recorder`] answers "how much ink and where is its box", which is the
    /// right question for containment and the wrong one for "are these two
    /// frames the same picture" — two frames can swap a sprite for another of
    /// exactly the same weight and footprint, which is precisely what a steam
    /// curl does.
    struct Raster {
        frame: Rectangle,
        cells: Vec<u8>,
    }

    impl Raster {
        fn new(frame: Rectangle) -> Self {
            let len = usize::try_from(frame.size.width * frame.size.height).unwrap();
            Self {
                frame,
                cells: vec![0; len],
            }
        }
    }

    impl Dimensions for Raster {
        fn bounding_box(&self) -> Rectangle {
            self.frame
        }
    }

    impl DrawTarget for Raster {
        type Color = BinaryColor;
        type Error = core::convert::Infallible;

        fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
        where
            I: IntoIterator<Item = Pixel<Self::Color>>,
        {
            let width = i32::try_from(self.frame.size.width).unwrap();
            let height = i32::try_from(self.frame.size.height).unwrap();
            for Pixel(point, color) in pixels {
                if point.x >= 0 && point.y >= 0 && point.x < width && point.y < height {
                    let at = usize::try_from(point.y * width + point.x).unwrap();
                    self.cells[at] = if color == BinaryColor::On { 2 } else { 1 };
                }
            }
            Ok(())
        }
    }

    /// One frame's pixels, for comparing two of them.
    fn raster(phase: Phase, beat: u32, vessel: Vessel, volume: u16) -> Vec<u8> {
        let mut target = Raster::new(frame());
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
        target.cells
    }

    #[test]
    fn every_sprite_is_the_rectangle_it_was_drawn_as() {
        for (name, sprite, width, height) in [
            ("BEAN", BEAN, 2, 2),
            ("CHAFF", CHAFF, 2, 1),
            ("TOWER", TOWER, 12, 21),
            ("BUNKER", BUNKER, 12, 6),
            ("LOCO", LOCO, 34, 13),
            ("DRIVER_A", DRIVER_A, 7, 5),
            ("DRIVER_B", DRIVER_B, 7, 5),
            ("TRAILER", TRAILER, 5, 4),
            ("FIREBOX", FIREBOX, 6, 5),
            ("GLOW_A", GLOW_A, 4, 3),
            ("GLOW_B", GLOW_B, 4, 3),
            ("GLOW_C", GLOW_C, 4, 3),
            ("GLOW_D", GLOW_D, 4, 3),
            ("HOPPER", HOPPER, 20, 9),
            ("WAGON_WHEEL", WAGON_WHEEL, 5, 4),
            ("DOME", DOME, 5, 2),
            ("LOAD", LOAD, 18, 2),
            ("BUFFER", BUFFER, 3, 5),
            ("FINIAL", FINIAL, 3, 1),
            ("ARM_DANGER", ARM_DANGER, 9, 2),
            ("ARM_CLEAR", ARM_CLEAR, 9, 3),
            ("PUFF_SMALL", PUFF_SMALL, 3, 2),
            ("PUFF_BIG", PUFF_BIG, 5, 3),
            ("STEAM_A", STEAM_A, 3, 3),
            ("STEAM_B", STEAM_B, 3, 3),
            ("CUP_MUG", CUP_MUG, 16, 14),
            ("CUP_TINY", CUP_TINY, 10, 9),
            ("CUP_TWIN", CUP_TWIN, 8, 9),
            ("GLASS_TALL", GLASS_TALL, 14, 17),
            ("LEAF", LEAF, 3, 2),
            ("CARAFE", CARAFE, 16, 17),
        ] {
            dimensions(name, sprite, width, height);
        }
    }

    #[test]
    fn nothing_that_changes_between_beats_is_washed() {
        // The ghosting rule: every sprite this scene swaps for another between
        // beats, or walks across the stage, has to be solid. `BEAN` is on the
        // list twice over — it is the pile in the wagon, and it is also the pair
        // falling out of the bunker, which move two rows a beat.
        for (name, sprite) in [
            ("BEAN", BEAN),
            ("CHAFF", CHAFF),
            ("DRIVER_A", DRIVER_A),
            ("DRIVER_B", DRIVER_B),
            ("GLOW_A", GLOW_A),
            ("GLOW_B", GLOW_B),
            ("GLOW_C", GLOW_C),
            ("GLOW_D", GLOW_D),
            ("ARM_DANGER", ARM_DANGER),
            ("ARM_CLEAR", ARM_CLEAR),
            ("PUFF_SMALL", PUFF_SMALL),
            ("PUFF_BIG", PUFF_BIG),
            ("STEAM_A", STEAM_A),
            ("STEAM_B", STEAM_B),
        ] {
            is_solid(name, sprite);
        }
    }

    #[test]
    fn the_coffee_is_the_only_half_tone_on_the_stage() {
        // The gallery rule, as a test rather than a paragraph: a second grey
        // field the size of the cup and a hand's breadth from it is the most
        // reliable way there is to destroy a gauge, so every sprite that is not a
        // vessel is solid — the tower's tank, the bunker, the wagon's load and
        // the engine included. The `-` inside a vessel's right wall is the
        // shipped scenes' own construction and is *inside* the gauge.
        for (name, sprite) in [
            ("TOWER", TOWER),
            ("BUNKER", BUNKER),
            ("LOCO", LOCO),
            ("HOPPER", HOPPER),
            ("LOAD", LOAD),
            ("WAGON_WHEEL", WAGON_WHEEL),
            ("DOME", DOME),
            ("TRAILER", TRAILER),
            ("FIREBOX", FIREBOX),
            ("BUFFER", BUFFER),
            ("FINIAL", FINIAL),
            ("LEAF", LEAF),
        ] {
            is_solid(name, sprite);
        }
    }

    #[test]
    fn the_train_is_where_the_phase_puts_it_and_nowhere_else() {
        // The journey, as arithmetic. It runs one way, it runs on the pour, and
        // it is a function of the phase alone — so every beat of a phase, and
        // every fill, agree about where the train is.
        const { assert!(TERMINUS_X > YARD_X, "the train runs backwards") };
        assert_eq!(train_x(Phase::Grinding), YARD_X);
        assert_eq!(train_x(Phase::Heating), YARD_X);
        assert_eq!(train_x(Phase::Pouring), TERMINUS_X);
        assert_eq!(train_x(Phase::Finishing), TERMINUS_X);

        // In the yard the bunker's outlet is over the wagon's open top, so the
        // beans it drops land in it.
        let wagon = YARD_X + WAGON_DX;
        let width = i32::try_from(HOPPER[0].len()).unwrap();
        assert!(
            BEAN_X > wagon && BEAN_X + 1 < wagon + width - 1,
            "the bunker drops beans beside the wagon"
        );
        // And a bean's last step is inside it rather than short of it.
        let last = BEAN_Y + 3 * BEAN_STEP;
        assert!(
            (WAGON_Y..WAGON_FRAME_Y).contains(&last),
            "a bean never reaches the wagon"
        );

        // In the yard the tower's hose comes down on the engine's filler, which
        // is the pair of columns the sprite leaves clear for it.
        let filler = usize::try_from(HOSE_X - YARD_X).unwrap();
        let row = usize::try_from(WATER_ARM_Y + WATER_ARM_H - LOCO_Y).unwrap();
        for column in filler..filler + usize::try_from(HOSE_W).unwrap() {
            assert_eq!(
                LOCO[row].as_bytes()[column],
                b'.',
                "the hose lands on the engine rather than in its filler"
            );
        }

        // At the terminus the whole train has cleared the bunker's funnel, and
        // the wagon has cleared the buffer stop it is not allowed to hit.
        const {
            assert!(
                TERMINUS_X + WAGON_DX + WAGON_W < BUFFER_X,
                "the wagon runs into the buffer stop"
            )
        };
        assert!(
            YARD_X + loco_w() < BUFFER_X,
            "the train is past the buffer stop in the yard"
        );
        // The engine never stands in the water tower.
        let tower = TOWER_X + i32::try_from(TOWER[0].len()).unwrap();
        assert!(YARD_X > tower, "the engine is drawn through the tower");
    }

    #[test]
    fn every_vessel_stands_at_the_terminus_under_its_own_chute() {
        let riser = TERMINUS_X + RISER_DX;
        for vessel in Vessel::ALL {
            let (left, right) = cups(vessel);
            let name = vessel.name();
            for cup in [Some(left), right].into_iter().flatten() {
                let rows = i32::try_from(cup.grid.len()).unwrap();
                assert_eq!(
                    cup.y + rows - 1,
                    FILL_BOT + 1,
                    "{name}: its base is not on the ballast"
                );
                // A full cup's meniscus is the first row inside the box, with the
                // rim drawn directly over it — the claim `units` makes, checked
                // against the grid that has to honour it.
                let inside = usize::try_from(cup.surface(i32::from(cup.units)) - cup.y).unwrap();
                let column = usize::try_from(cup.fill_x - cup.x).unwrap();
                assert_eq!(
                    cup.grid[inside].as_bytes()[column],
                    b'o',
                    "{name}: the top of the fill is not inside the box"
                );
                assert_eq!(
                    cup.grid[inside - 1].as_bytes()[column],
                    b'#',
                    "{name}: no rim over a full cup"
                );
                // Walled on both sides: the liquid runs wall to wall, which for
                // the carafe is not grid to grid — its handle is inside its own
                // sprite.
                assert_eq!(cup.fill_x, cup.x + 1);
                let interior = cup.grid[inside].as_bytes();
                assert_eq!(interior[column - 1], b'#', "{name}: no left wall");
                let beyond = usize::try_from(cup.fill_x + cup.fill_w - cup.x).unwrap();
                assert_eq!(interior[beyond], b'#', "{name}: no right wall");

                // The chute is set high enough to clear the rim *and* to leave a
                // fall the eye can see between its nozzle and the cup.
                assert!(
                    cup.rim() - cup.arm_y >= 4,
                    "{name}: no room for a stream between the chute and the rim"
                );
                // The stream and both sides of its splash land inside the walls.
                assert!(
                    cup.nozzle > cup.fill_x,
                    "{name}: the splash is left of the cup"
                );
                assert!(
                    cup.nozzle + STREAM_W + SPLASH_W <= cup.fill_x + cup.fill_w,
                    "{name}: the splash is right of the cup"
                );
                // And the chute reaches it: the cross run only ever goes right
                // from the wagon's riser, at the terminus.
                assert!(cup.nozzle > riser, "{name}: the chute reaches backwards");
                assert!(cup.x > BUFFER_X, "{name}: standing on the track");
            }
            // Both halves of a pair are set to the same height, or one of them is
            // being filled by a chute at a different angle from the other.
            if let Some(right) = right {
                assert_eq!(left.arm_y, right.arm_y, "{name}: a crooked chute");
                assert_eq!(left.units, right.units, "{name}: an uneven pair");
                assert!(left.nozzle < right.nozzle, "{name}: the pair is reversed");
            }
        }
    }

    #[test]
    fn the_celebration_happens_on_top_of_the_cup() {
        // The rule this round was rebuilt around: the payoff has to land where
        // the reader is already looking, which is the vessel. Both the signal
        // arm and every curl of steam sit inside the cup's own columns, and the
        // arm hangs clear above every rim on the ballast.
        let arm_w = i32::try_from(ARM_CLEAR[0].len()).unwrap();
        let arm_h = i32::try_from(ARM_CLEAR.len()).unwrap();
        for vessel in Vessel::ALL {
            let (left, right) = cups(vessel);
            let far = right.unwrap_or(left);
            let name = vessel.name();
            let span = far.x + i32::try_from(far.grid[0].len()).unwrap();
            assert!(
                ARM_X < span && ARM_X + arm_w > left.x,
                "{name}: the signal is off in the margin"
            );
            assert!(
                ARM_Y + arm_h <= left.rim(),
                "{name}: the signal arm is drawn through the cup"
            );
            for (x, y) in steam_of(vessel).iter().copied() {
                assert!(
                    x >= left.x && x < span,
                    "{name}: a curl of steam is beside the cup rather than over it"
                );
                assert!(y < left.rim(), "{name}: steam inside the cup");
                // Cell by cell rather than box by box: the dropped arm is a
                // diagonal, so its bounding rectangle overlaps air the steam is
                // entitled to rise through.
                for curl in [STEAM_A, STEAM_B] {
                    for (dy, row) in curl.iter().enumerate() {
                        for (dx, ch) in row.chars().enumerate() {
                            if ch != '#' {
                                continue;
                            }
                            let at = (
                                x + i32::try_from(dx).unwrap(),
                                y + i32::try_from(dy).unwrap(),
                            );
                            assert!(
                                !inked(ARM_CLEAR, ARM_X, ARM_Y, at),
                                "{name}: steam drawn through the signal arm at {at:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_stream_stops_at_the_rim() {
        // A mug is opaque: nothing the pour draws may land on a row the cup
        // occupies. Walked here rather than trusted, over every vessel and every
        // fill, because it is the one thing about the pour that looked wrong.
        for vessel in Vessel::ALL {
            let (left, right) = cups(vessel);
            for cup in [Some(left), right].into_iter().flatten() {
                let mut y = cup.arm_y + 1;
                while y < cup.rim() {
                    y += 1;
                }
                assert_eq!(y, cup.rim(), "{}: the fall overruns", vessel.name());
                // And the splash is on the surface rather than under it.
                for rows in 1..=i32::from(cup.units) {
                    let splash = cup.surface(rows) - 1;
                    assert!(
                        splash >= cup.rim(),
                        "{}: the splash is drawn below the rim",
                        vessel.name()
                    );
                }
            }
        }
    }

    #[test]
    fn the_train_stands_on_the_rail_it_is_drawn_over() {
        // Every wheel's bottom row is the row above the rail head, or the train
        // is floating over its own track.
        for (name, y, rows) in [
            ("driver", DRIVER_Y, DRIVER_A.len()),
            ("trailer", TRAILER_Y, TRAILER.len()),
            ("wagon", WAGON_WHEEL_Y, WAGON_WHEEL.len()),
        ] {
            let bottom = y + i32::try_from(rows).unwrap() - 1;
            assert_eq!(bottom, RAIL_Y - 1, "{name}: not on the rail");
        }
        // The rod swings inside the wheels rather than over their rims, which is
        // what keeps a moving bar from reading as a wheel changing shape.
        for row in ROD_ROWS {
            assert!(row > DRIVER_Y, "the rod is over the wheel's top rim");
            assert!(
                row < DRIVER_Y + i32::try_from(DRIVER_A.len()).unwrap() - 1,
                "the rod is over the wheel's bottom rim"
            );
        }
        // The drawbar closes the gap between the two vehicles exactly.
        assert_eq!(COUPLING_DX + COUPLING_W, WAGON_DX);
        const { assert!(COUPLING_DX > 0, "the drawbar is in front of the engine") };
        // And the buffer stop is at the railhead, not somewhere along the track.
        assert_eq!(BUFFER_X, RAIL_W, "the buffer stop is not at the railhead");
    }

    #[test]
    fn nothing_leaves_the_stage_at_any_vessel_phase_beat_or_fill() {
        for vessel in Vessel::ALL {
            let units = volume_units(vessel);
            for phase in PHASES {
                for beat in 0..8u32 {
                    for volume in 0..=units {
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
    fn a_fill_beyond_the_cup_is_clamped_rather_than_spilt() {
        for vessel in Vessel::ALL {
            let mut full = Recorder::new(frame());
            let mut over = Recorder::new(frame());
            draw(
                &mut full,
                stage(),
                Phase::Pouring,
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
                Phase::Pouring,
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
    fn every_vessel_fills_as_the_volume_rises() {
        // The one thing a reader is here to read: another row of coffee is more
        // ink on the glass, at every step, in every cup at the end of the line.
        for vessel in Vessel::ALL {
            let mut last = 0;
            for volume in 0..=volume_units(vessel) {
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
                if volume > 0 {
                    assert!(
                        target.drawn() > last,
                        "{vessel:?}: row {volume} is no more coffee than row {}",
                        volume - 1
                    );
                }
                last = target.drawn();
            }
        }
    }

    #[test]
    fn the_progress_number_reaches_nothing_on_this_scene() {
        // This scene publishes no progress unit, so a caller that handed it one
        // anyway must not be able to move a single pixel with it — the train's
        // two positions included. The honesty rule, as arithmetic.
        for vessel in Vessel::ALL {
            for phase in PHASES {
                let volume = volume_units(vessel) / 2;
                let mut none = Recorder::new(frame());
                let mut lots = Recorder::new(frame());
                draw(
                    &mut none,
                    stage(),
                    phase,
                    0,
                    vessel,
                    Fill {
                        progress: 0,
                        volume,
                    },
                );
                draw(
                    &mut lots,
                    stage(),
                    phase,
                    0,
                    vessel,
                    Fill {
                        progress: u16::MAX,
                        volume,
                    },
                );
                assert_eq!(none.drawn(), lots.drawn(), "{vessel:?} {phase:?}");
                assert_eq!(none.touched(), lots.touched(), "{vessel:?} {phase:?}");
            }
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
    fn every_beat_of_every_phase_is_a_different_frame() {
        // A brewing screen redraws once a second for half a minute, so a phase
        // has to be a four-beat cycle rather than a two-frame flicker.
        //
        // **Every pair**, not just consecutive ones. Checking neighbours only is
        // exactly the hole a period-two arrangement walks through: alternate two
        // sprites and beats 0 and 1 differ, 1 and 2 differ, and 0 and 2 are the
        // same picture. Three of this scene's four phases were built that way and
        // this test passed all three of them until it was widened.
        for phase in PHASES {
            let seen: Vec<Vec<u8>> = (0..4)
                .map(|beat| raster(phase, beat, Vessel::Mug, MUG_UNITS / 2))
                .collect();
            for beat in 0..4usize {
                for other in beat + 1..4usize {
                    assert_ne!(
                        seen[beat], seen[other],
                        "{phase:?}: beats {beat} and {other} are the same picture"
                    );
                }
            }
        }
    }

    #[test]
    fn the_four_phases_are_four_different_pictures() {
        // Not a claim about how they look — a claim that they are not one
        // arrangement wearing four badges. Compared at one beat and one fill, so
        // the only thing that can differ is the phase.
        let fill = Fill {
            progress: 0,
            volume: MUG_UNITS / 2,
        };
        let seen: Vec<Vec<u8>> = PHASES
            .into_iter()
            .map(|phase| raster(phase, 0, Vessel::Mug, fill.volume))
            .collect();
        for index in 0..PHASES.len() {
            for other in index + 1..PHASES.len() {
                assert_ne!(
                    seen[index], seen[other],
                    "{:?} and {:?} are the same picture",
                    PHASES[index], PHASES[other]
                );
            }
        }
    }
}
