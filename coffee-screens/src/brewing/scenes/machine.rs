//! The glass machine: a cutaway of a contraption making the coffee.
//!
//! Left to right, and it is a plumbing diagram as much as a picture: a bean
//! hopper drops into a burr grinder, a chute carries the grounds into a brew
//! chamber with a window in it, a pressure gauge sits on the chamber's roof, a
//! burner sits under it, and a stepped pipe runs from the chamber's right-hand
//! port over the top of the whole scene and down into the cup.
//!
//! # What is under the spout
//!
//! One of [`Vessel`]'s five, from the product code. They all stand on the same
//! saucer with their left wall on the pipe's last cell ([`CUP_X`],
//! [`CUP_BOTTOM`]) — the plumbing is generated and does not move — so what a
//! product changes is the rim: a demitasse's is five rows down from the mug's
//! and a tall glass's four rows up, and the coffee fills however many rows that
//! leaves.
//!
//! The twin is the one that changes the picture rather than the box. Two cups
//! sit side by side with a crossfeed between them, which is this scene's answer
//! to a dual spout: they fill together because a cutaway can *show* them
//! plumbed together, and a level that rises in one and not the other would be a
//! machine nobody makes.
//!
//! # The pipe is the progress bar
//!
//! [`PIPE_INTERIOR`] is every cell of that pipe's bore **in path order**, and
//! the fill is the first *n* of them blacked in. That is the whole point of
//! the scene: a stalled brew is a visibly stalled black front halfway along
//! the counter, not a bar that keeps sliding. The corners are always-solid
//! flanges — joints are metal fittings, only the straight runs show flow —
//! which is why the interior cell list is generated rather than derived from
//! the waypoints at draw time.
//!
//! # What each phase moves
//!
//! Only small, disjoint regions animate, which is what keeps a partial refresh
//! of this stage cheap and each phase identifiable without reading the badge:
//!
//! | phase | what moves |
//! |---|---|
//! | grinding | beans hop, the burr swaps spokes, a ground trickles down the chute |
//! | heating | bubbles rise in the chamber, the burner flickers, the needle climbs |
//! | brewing | drips fall in the chamber, the needle holds high |
//! | enjoy | steam curls off the cup and a flag waves |
//!
//! # Provenance
//!
//! The sprite data below the sentinel line is generated from
//! `scripts/anim/machine.draw.js` by `scripts/sprite_port.mjs` — including the
//! chamber and cup outlines, which that prototype built from a rectangle
//! routine and then punched ports into, and the pipe's interior path. The
//! scene logic above the line is written by hand. Hand-editing either is fine:
//! the generator is provenance rather than a build step, and a rerun only
//! rewrites what is below the line.
//!
//! Both of those boxes have since been painted on by hand: each carries the
//! quarter wash [`super`] describes along its inner bottom and right edges,
//! which the prototypes have no character for because a canvas with 256 greys
//! has no need of one. A rerun of the generator drops them, and warns that it
//! did.

use coffee_core::brew::Phase;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;
use epd_ui::ToneColor;

use super::{Canvas, Fill, Vessel};

// -- layout, in art pixels ---------------------------------------------------

/// How many cells of pipe there are to fill: the scene's progress unit.
///
/// The bore's length, so a caller converting a percentage with
/// [`units_of`](super::units_of) gets a front that moves for roughly every
/// 1.5% of a brew. It is a property of the plumbing and not of the cup, so
/// unlike [`volume_units`] it is the same however small the thing under the
/// spout is.
pub(crate) const PROGRESS_UNITS: u16 = PIPE_INTERIOR.len() as u16;

/// The hopper's top-left.
const HOPPER_X: i32 = 5;
/// See [`HOPPER_X`].
const HOPPER_Y: i32 = 6;

/// The grinder housing's top-left, directly under the hopper's throat.
const GRINDER_X: i32 = 5;
/// See [`GRINDER_X`].
const GRINDER_Y: i32 = 11;
/// The burr, one pixel inside its housing.
const GEAR_X: i32 = GRINDER_X + 1;
/// See [`GEAR_X`].
const GEAR_Y: i32 = GRINDER_Y + 1;

/// The chute from the grinder's right-hand gap into the chamber's port.
const CHUTE_X: i32 = 13;
/// See [`CHUTE_X`].
const CHUTE_Y: i32 = 13;
/// See [`CHUTE_X`].
const CHUTE_W: i32 = 4;
/// See [`CHUTE_X`].
const CHUTE_H: i32 = 3;

/// The brew chamber's top-left.
const CHAMBER_X: i32 = 17;
/// See [`CHAMBER_X`].
const CHAMBER_Y: i32 = 10;
/// See [`CHAMBER_X`]. Nothing draws with it — [`CHAMBER_BOX`] carries its own
/// width — so it lives with the test that checks the pipe leaves the chamber's
/// right-hand wall rather than somewhere near it.
#[cfg(test)]
const CHAMBER_W: i32 = 24;
/// See [`CHAMBER_X`].
const CHAMBER_H: i32 = 14;
/// The top row inside the chamber's window: where a bubble pops.
const CHAMBER_TOP: i32 = CHAMBER_Y + 1;
/// The bottom row inside it: where the grounds sit and a drip lands.
const CHAMBER_FLOOR: i32 = CHAMBER_Y + CHAMBER_H - 2;

/// The pressure gauge, mounted on the chamber's roof.
const GAUGE_X: i32 = 27;
/// See [`GAUGE_X`].
const GAUGE_Y: i32 = 6;
/// The burner under the chamber.
const FLAME_X: i32 = 19;
/// See [`FLAME_X`].
const FLAME_Y: i32 = 24;

/// The column every vessel's left wall stands on: where the pipe delivers.
///
/// The plumbing is generated ([`PIPE_INTERIOR`]) and its last cell is at
/// `CUP_X - 1`, so a vessel that stood anywhere else would be a vessel the pipe
/// stops short of. Whatever the product, the spout meets the cup here.
const CUP_X: i32 = 97;
/// The row every vessel's base sits on. See [`CUP_X`] for why these two are
/// shared rather than per-vessel: one anchor moves, and the picture stops being
/// plumbed.
const CUP_BOTTOM: i32 = 23;
/// The lowest row liquid can occupy: inside the base, and above the washed
/// floor the coffee sits on.
const FILL_BOT: i32 = CUP_BOTTOM - 2;
/// The mug's own width and height. Nothing draws with them — [`CUP_BOX`]
/// carries its own — so they live with the test that reads the generated box
/// against the layout it is placed by.
#[cfg(test)]
const CUP_W: i32 = 15;
/// See [`CUP_W`].
#[cfg(test)]
const CUP_H: i32 = 15;
/// The saucer under a vessel, two pixels proud either side.
const CUP_SAUCER_Y: i32 = 24;

/// The flag pole, to the right of the cup.
const FLAG_X: i32 = 114;
/// See [`FLAG_X`].
const FLAG_POLE_Y: i32 = 6;
/// See [`FLAG_X`].
const FLAG_POLE_H: i32 = 8;

/// The countertop everything stands on.
const COUNTER_X: i32 = 3;
/// See [`COUNTER_X`].
const COUNTER_Y: i32 = 26;
/// See [`COUNTER_X`].
const COUNTER_W: i32 = 114;

// -- what is under the spout -------------------------------------------------

/// One vessel as this scene places it.
///
/// The two anchors it does *not* carry are [`CUP_X`] and [`CUP_BOTTOM`]: every
/// vessel's left wall is where the pipe ends and every vessel's base is on the
/// same saucer, so what varies between a demitasse and a carafe is how far up
/// from that base the rim is — and therefore how many rows of coffee fit under
/// it.
#[derive(Clone, Copy)]
struct Cup {
    /// The box itself.
    grid: &'static [&'static str],
    /// Where its top-left art pixel sits.
    x: i32,
    /// See [`Cup::x`].
    y: i32,
    /// The liquid's left edge, inside the wall.
    fill_x: i32,
    /// Its width, wall to wall.
    fill_w: i32,
    /// How many rows of liquid it holds: this vessel's `Fill` unit.
    units: u16,
    /// A handle, or a sprig of tea: one sprite blitted over the box.
    trim: Option<(&'static [&'static str], i32, i32)>,
}

impl Cup {
    /// The row the liquid's meniscus sits on when it is `rows` deep.
    const fn surface(self, rows: i32) -> i32 {
        FILL_BOT - rows + 1
    }

    /// How wide the box is, in art pixels.
    fn width(self) -> i32 {
        i32::try_from(self.grid[0].len()).unwrap_or(0)
    }
}

/// What each product is served in, and where it stands, in [`Vessel::ALL`]'s
/// order.
///
/// A `static` rather than a `match` that builds one, for the reason every draw
/// in this crate is one frame: a table this size assembled on a stack is a
/// stack frame the crate lints against, and a table in flash is a pointer and
/// an index.
static CUPS: [(Cup, Option<Cup>); Vessel::ALL.len()] = [
    // Demitasse.
    (
        Cup {
            grid: CUP_TINY,
            x: CUP_X,
            y: 14,
            fill_x: CUP_X + 1,
            fill_w: 9,
            units: SHORT_UNITS,
            trim: Some((HANDLE_TINY, CUP_X + 10, 17)),
        },
        None,
    ),
    // Twin: the dual spout, drawn the way a cutaway can draw it — two cups on
    // one crossfeed. They fill together because they are *plumbed* together,
    // which is a picture of the fact rather than a coincidence of two levels
    // that happen to be handed the same number.
    (
        Cup {
            grid: CUP_TWIN_L,
            x: CUP_X,
            y: 14,
            fill_x: CUP_X + 1,
            fill_w: 7,
            units: SHORT_UNITS,
            trim: None,
        },
        Some(Cup {
            grid: CUP_TWIN_R,
            x: TWIN_RIGHT_X,
            y: 14,
            fill_x: TWIN_RIGHT_X + 1,
            fill_w: 7,
            units: SHORT_UNITS,
            trim: None,
        }),
    ),
    // Mug.
    (
        Cup {
            grid: CUP_BOX,
            x: CUP_X,
            y: 9,
            fill_x: CUP_X + 1,
            fill_w: 13,
            units: MUG_UNITS,
            trim: Some((CUP_HANDLE, CUP_X + 14, 13)),
        },
        None,
    ),
    // Tall glass.
    (
        Cup {
            grid: GLASS_TALL,
            x: CUP_X,
            y: 5,
            fill_x: CUP_X + 1,
            fill_w: 9,
            units: GLASS_UNITS,
            trim: Some((LEAF, CUP_X + 8, 3)),
        },
        None,
    ),
    // Carafe.
    (
        Cup {
            grid: CARAFE,
            x: CUP_X,
            y: 5,
            fill_x: CUP_X + 1,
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
/// Rows of water in the tall glass, whose rim is the highest on the counter.
const GLASS_UNITS: u16 = 16;
/// Rows of coffee in the carafe, whose rim is two under the glass's — it has a
/// beak above it where the glass has only a leaf.
const CARAFE_UNITS: u16 = 14;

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

/// The twin's second cup, three columns clear of the first.
///
/// Three, because that is a bore and two walls: the gap is exactly what the
/// crossfeed needs and nothing more, so the pair still reads as a pair.
const TWIN_RIGHT_X: i32 = CUP_X + 12;
/// The crossfeed's left column: the first of the three between the cups.
const CROSSFEED_X: i32 = CUP_X + 9;
/// The row its bore runs along — low in both cups, where a tube joining two
/// vessels belongs, and far enough down that it is under the coffee for all but
/// the first row of the fill.
const CROSSFEED_Y: i32 = 20;

/// Where the celebration's steam rises, per vessel: three rows over the rim,
/// wherever the rim is.
const fn steam_of(vessel: Vessel) -> &'static [(i32, i32)] {
    match vessel {
        Vessel::Mug => &[(CUP_X + 3, 6), (CUP_X + 8, 6)],
        Vessel::Demitasse => &[(CUP_X + 3, 11), (CUP_X + 7, 11)],
        // The right cup's wisp is short of its middle, which is where the
        // flag's pole comes down.
        Vessel::Twin => &[(CUP_X + 3, 11), (TWIN_RIGHT_X + 2, 11)],
        Vessel::TallGlass => &[(CUP_X + 2, 2), (CUP_X + 6, 2)],
        Vessel::Carafe => &[(CUP_X + 4, 4), (CUP_X + 9, 4)],
    }
}

// -- the scene ---------------------------------------------------------------

/// Paint the machine into `area`.
///
/// `beat` is the brewing screen's four-beat cycle, taken modulo 4 here. `fill`
/// is read for both of its numbers: [`progress`](Fill::progress) fills the
/// pipe in [`PROGRESS_UNITS`], [`volume`](Fill::volume) fills whatever
/// `vessel` is under the spout, in that vessel's own
/// [`volume_units`]. They are separate because they are separate facts — a
/// brew can be 80% through its cycle with rather less than 80% of the liquid
/// delivered — and this scene has a place to show each.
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

    canvas.fill(target, COUNTER_X, COUNTER_Y, COUNTER_W, 1);

    hopper(target, canvas, beat, phase == Phase::Grinding);
    grinder(target, canvas, beat, phase == Phase::Grinding);
    canvas.fill(target, CHUTE_X, CHUTE_Y, CHUTE_W, CHUTE_H);
    if phase == Phase::Grinding {
        // One ground stepping down the chute over three of the four beats.
        canvas.blit(target, DOT, CHUTE_X + 1, CHUTE_Y + beat % 3);
    }

    // The pipe goes down before the chamber, so the chamber's wall covers the
    // stub where the bore leaves it.
    pipe(target, canvas, fill.progress);

    canvas.blit(target, CHAMBER_BOX, CHAMBER_X, CHAMBER_Y);
    for (x, y) in GROUNDS_DOTS.iter().copied() {
        canvas.blit(target, DOT, x, y);
    }
    match phase {
        Phase::Heating => heating(target, canvas, beat),
        Phase::Pouring => pouring(target, canvas, beat),
        Phase::Grinding | Phase::Finishing => {}
    }

    let dial = match phase {
        Phase::Grinding => GAUGE_GRINDING,
        Phase::Heating => GAUGE_HEATING,
        Phase::Pouring => GAUGE_BREWING,
        Phase::Finishing => GAUGE_ENJOY,
    };
    canvas.blit(
        target,
        dial[usize::try_from(beat).unwrap_or(0)],
        GAUGE_X,
        GAUGE_Y,
    );

    vessels(target, canvas, vessel, fill.volume);

    if phase == Phase::Finishing {
        celebrating(target, canvas, beat, steam_of(vessel));
    }
}

/// The hopper, and the four beans bouncing in it.
///
/// Each bean indexes the bounce table at its own offset, so two of the four
/// are up at any beat: four beans rising together would read as the hopper
/// moving rather than as the beans moving.
#[inline(never)]
fn hopper<D>(target: &mut D, canvas: Canvas, beat: i32, active: bool)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, HOPPER, HOPPER_X, HOPPER_Y);
    for (index, (x, y)) in BEAN_POS.iter().copied().enumerate() {
        let index = i32::try_from(index).unwrap_or(0);
        let hop = if active {
            BEAN_BOUNCE[usize::try_from((beat + index) % 4).unwrap_or(0)]
        } else {
            0
        };
        canvas.blit(target, BEAN, HOPPER_X + x, HOPPER_Y + y + hop);
    }
}

/// The grinder housing, and the burr turning inside it.
///
/// Two frames, `+` spokes and `x` spokes, alternated: the oldest trick there
/// is for a wheel that must not actually rotate.
#[inline(never)]
fn grinder<D>(target: &mut D, canvas: Canvas, beat: i32, active: bool)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, GRINDER_BOX, GRINDER_X, GRINDER_Y);
    let burr = if active && beat % 2 != 0 {
        GEAR_B
    } else {
        GEAR_A
    };
    canvas.blit(target, burr, GEAR_X, GEAR_Y);
}

/// The plumbing: walls and corner flanges, then the bore filled to `filled`
/// cells.
///
/// Three functions rather than one because each is its own stack frame, which
/// is the discipline [`epd_ui`] asks of everything that draws in a loop and
/// which this crate keeps a lint on.
#[inline(never)]
fn pipe<D>(target: &mut D, canvas: Canvas, filled: u16)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    walls(target, canvas);
    flanges(target, canvas);
    bore(target, canvas, filled);
}

/// A wall either side of every straight run of the path.
#[inline(never)]
fn walls<D>(target: &mut D, canvas: Canvas)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    for index in 1..PIPE_WAYPOINTS.len() {
        let ((x0, y0), (x1, y1)) = (PIPE_WAYPOINTS[index - 1], PIPE_WAYPOINTS[index]);
        if y0 == y1 {
            let (low, high) = (x0.min(x1), x0.max(x1));
            canvas.fill(target, low, y0 - 1, high - low + 1, 1);
            canvas.fill(target, low, y0 + 1, high - low + 1, 1);
        } else {
            let (low, high) = (y0.min(y1), y0.max(y1));
            canvas.fill(target, x0 - 1, low, 1, high - low + 1);
            canvas.fill(target, x0 + 1, low, 1, high - low + 1);
        }
    }
}

/// A solid fitting at every bend, which is why the fill can be a flat list of
/// cells rather than something that has to reason about corners.
#[inline(never)]
fn flanges<D>(target: &mut D, canvas: Canvas)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let bends = PIPE_WAYPOINTS.len().saturating_sub(1);
    for (x, y) in PIPE_WAYPOINTS[1..bends].iter().copied() {
        canvas.fill(target, x - 1, y - 1, 3, 3);
    }
}

/// The bore, black from the chamber to wherever the brew has got to.
#[inline(never)]
fn bore<D>(target: &mut D, canvas: Canvas, filled: u16)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let filled = usize::from(filled.min(PROGRESS_UNITS));
    for (x, y) in PIPE_INTERIOR[..filled].iter().copied() {
        canvas.blit(target, DOT, x, y);
    }
}

/// Heating: bubbles climbing the chamber, and the burner flickering.
#[inline(never)]
fn heating<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    for (index, x) in BUBBLE_X.iter().copied().enumerate() {
        let index = i32::try_from(index).unwrap_or(0);
        let travel = (beat + index * 2) % 4;
        let y = CHAMBER_FLOOR - 1 - travel * 3;
        if y >= CHAMBER_TOP {
            canvas.blit(target, DOT, x, y);
        }
    }
    let flame = if beat % 2 == 0 { FLAME_A } else { FLAME_B };
    canvas.blit(target, flame, FLAME_X, FLAME_Y);
}

/// Brewing: drips falling through the chamber window.
#[inline(never)]
fn pouring<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    for (index, x) in DRIP_X.iter().copied().enumerate() {
        let index = i32::try_from(index).unwrap_or(0);
        let travel = (beat + index * 2) % 4;
        let y = CHAMBER_TOP + 1 + travel * 2;
        if y <= CHAMBER_FLOOR - 2 {
            canvas.blit(target, DRIP, x, y);
        }
    }
}

/// Whatever is under the spout: one saucer, one or two boxes, and the coffee.
#[inline(never)]
fn vessels<D>(target: &mut D, canvas: Canvas, vessel: Vessel, volume: u16)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let (left, right) = cups(vessel);
    let rows = i32::from(volume.min(left.units));

    // One saucer under the lot, two pixels proud of the outermost walls — so a
    // pair of cups shares a tray rather than balancing on two of them.
    let far = right.unwrap_or(left);
    let span = far.x + far.width() - left.x;
    canvas.fill(target, left.x - 2, CUP_SAUCER_Y, span + 4, 1);

    cup(target, canvas, left, rows);
    if let Some(right) = right {
        crossfeed(target, canvas, left, rows);
        cup(target, canvas, right, rows);
    }
}

/// One vessel: its box, its trim, and the coffee in it.
///
/// A solid meniscus over a washed body: the top line is the edge a reader
/// measures the level by and has to be as hard as the cup's own walls, while a
/// solid cup at a full fill is a black rectangle with a handle. See
/// [`Canvas::wash`](super::Canvas::wash).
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

/// The tube the twin's two cups share: a wall over it, a wall under it, and a
/// bore that goes black once the level is above it.
///
/// Solid rather than washed, because it is a fitting rather than a body of
/// liquid — and because it changes with the fill, which is the one thing a wash
/// may not do on a stage refreshed this often (see
/// [`Canvas::blit`](super::Canvas::blit)).
#[inline(never)]
fn crossfeed<D>(target: &mut D, canvas: Canvas, left: Cup, rows: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.fill(target, CROSSFEED_X, CROSSFEED_Y - 1, 3, 1);
    canvas.fill(target, CROSSFEED_X, CROSSFEED_Y + 1, 3, 1);
    if rows > 0 && left.surface(rows) <= CROSSFEED_Y {
        // A column wider either side than the tube, so the run of coffee is
        // continuous through the two ports rather than stopping at each wall.
        canvas.fill(target, CROSSFEED_X - 1, CROSSFEED_Y, 5, 1);
    }
}

/// Enjoy: a curl of steam over each vessel and a flag on a pole.
#[inline(never)]
fn celebrating<D>(target: &mut D, canvas: Canvas, beat: i32, curls: &[(i32, i32)])
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let steam = if beat % 2 == 0 { STEAM_A } else { STEAM_B };
    for (x, y) in curls.iter().copied() {
        canvas.blit(target, steam, x, y);
    }

    canvas.fill(target, FLAG_X, FLAG_POLE_Y, 1, FLAG_POLE_H);
    let flag = if beat % 2 == 0 { FLAG_A } else { FLAG_B };
    canvas.blit(target, flag, FLAG_X + 1, FLAG_POLE_Y);
}

// ---- the other four vessels, drawn by hand ----------------------------------
//
// Above the sentinel on purpose: the prototype only ever made one drink, so
// these have no line in `machine.draw.js` to be regenerated from and a rerun of
// the port would delete them if they sat with the grids that do. They follow
// [`CUP_BOX`]'s conventions exactly — an outline, a transparent interior, and
// the quarter wash down the inner right edge and along the floor that gives the
// glass a far corner — so all five read as the same contraption's crockery.

/// The demitasse: an espresso cup, five rows shorter than the mug and four
/// narrower. Interior rows 1..=7 — seven fillable rows — 11x10 art px.
#[rustfmt::skip]
const CUP_TINY: &[&str] = &[
    "###########",
    "#........-#",
    "#........-#",
    "#........-#",
    "#........-#",
    "#........-#",
    "#........-#",
    "#........-#",
    "#---------#",
    "###########",
];

/// The demitasse's handle, hung on its right wall — 3x5 art px.
#[rustfmt::skip]
const HANDLE_TINY: &[&str] = &[
    "###",
    "..#",
    "..#",
    "..#",
    "###",
];

/// The twin's left cup. The gap in its right wall is the crossfeed's port, and
/// it is why the pair fills as one — 9x10 art px.
#[rustfmt::skip]
const CUP_TWIN_L: &[&str] = &[
    "#########",
    "#......-#",
    "#......-#",
    "#......-#",
    "#......-#",
    "#......-#",
    "#......-.",
    "#......-#",
    "#-------#",
    "#########",
];

/// The twin's right cup: [`CUP_TWIN_L`] with its port on the other side — 9x10
/// art px.
#[rustfmt::skip]
const CUP_TWIN_R: &[&str] = &[
    "#########",
    "#......-#",
    "#......-#",
    "#......-#",
    "#......-#",
    "#......-#",
    ".......-#",
    "#......-#",
    "#-------#",
    "#########",
];

/// The tall glass, for hot water: four rows over the mug and four columns
/// under it. Interior rows 1..=16 — sixteen fillable rows — 11x19 art px.
#[rustfmt::skip]
const GLASS_TALL: &[&str] = &[
    "###########",
    "#........-#",
    "#........-#",
    "#........-#",
    "#........-#",
    "#........-#",
    "#........-#",
    "#........-#",
    "#........-#",
    "#........-#",
    "#........-#",
    "#........-#",
    "#........-#",
    "#........-#",
    "#........-#",
    "#........-#",
    "#........-#",
    "#---------#",
    "###########",
];

/// A leaf on the tall glass's rim, so a glass of hot water reads as the tea it
/// is about to become — 3x2 art px.
#[rustfmt::skip]
const LEAF: &[&str] = &[
    ".##",
    "##.",
];

/// The carafe, for a pot: a beak at the top left and a ring handle on the
/// right, both inside the grid so nothing of it reaches the flag pole.
/// Interior rows 3..=16 — fourteen fillable rows — 16x19 art px.
#[rustfmt::skip]
const CARAFE: &[&str] = &[
    "###.............",
    "#..#............",
    "#############...",
    "#..........-#...",
    "#..........-#...",
    "#..........-#...",
    "#..........-####",
    "#..........-#..#",
    "#..........-#..#",
    "#..........-#..#",
    "#..........-####",
    "#..........-#...",
    "#..........-#...",
    "#..........-#...",
    "#..........-#...",
    "#..........-#...",
    "#..........-#...",
    "#-----------#...",
    "#############...",
];

// ---- generated sprite data (scripts/sprite_port.mjs) ----

/// The bean hopper's tapered outline — 9x5 art px.
#[rustfmt::skip]
pub(crate) const HOPPER: &[&str] = &[
    "#########",
    "#.......#",
    ".#.....#.",
    "..#...#..",
    "...#.#...",
];

/// A bean in the hopper — 2x1 art px.
#[rustfmt::skip]
pub(crate) const BEAN: &[&str] = &[
    "##",
];

/// The grinder housing. Right-edge gap on row 3 is the chute exit — 9x7 art px.
#[rustfmt::skip]
pub(crate) const GRINDER_BOX: &[&str] = &[
    "####.####",
    "#.......#",
    "#.......#",
    "#........",
    "#.......#",
    "#.......#",
    "#########",
];

/// The burr, `+` spokes — 7x5 art px.
#[rustfmt::skip]
pub(crate) const GEAR_A: &[&str] = &[
    "..###..",
    ".#.#.#.",
    "#######",
    ".#.#.#.",
    "..###..",
];

/// The burr, `x` spokes. Alternating the two reads as rotation — 7x5 art px.
#[rustfmt::skip]
pub(crate) const GEAR_B: &[&str] = &[
    "#.....#",
    ".#...#.",
    "..#.#..",
    ".#...#.",
    "#.....#",
];

/// The pressure dial, needle down-left — 5x5 art px.
#[rustfmt::skip]
pub(crate) const GAUGE_LOW: &[&str] = &[
    ".###.",
    "##..#",
    "#.#.#",
    "#...#",
    ".###.",
];

/// The pressure dial, needle up — 5x5 art px.
#[rustfmt::skip]
pub(crate) const GAUGE_MID: &[&str] = &[
    ".###.",
    "#.#.#",
    "#.#.#",
    "#...#",
    ".###.",
];

/// The pressure dial, needle up-right — 5x5 art px.
#[rustfmt::skip]
pub(crate) const GAUGE_HIGH: &[&str] = &[
    ".###.",
    "#..##",
    "#.#.#",
    "#...#",
    ".###.",
];

/// The burner under the chamber, first flicker frame — 19x2 art px.
#[rustfmt::skip]
pub(crate) const FLAME_A: &[&str] = &[
    "....#.........#....",
    "...###...#...###...",
];

/// The burner under the chamber, second flicker frame — 19x2 art px.
#[rustfmt::skip]
pub(crate) const FLAME_B: &[&str] = &[
    "..........#........",
    "...#.....###...#...",
];

/// A steam curl over the cup, first frame — 3x3 art px.
#[rustfmt::skip]
pub(crate) const STEAM_A: &[&str] = &[
    ".#.",
    "#..",
    ".#.",
];

/// A steam curl over the cup, second frame — 3x3 art px.
#[rustfmt::skip]
pub(crate) const STEAM_B: &[&str] = &[
    ".#.",
    "..#",
    ".#.",
];

/// The finish flag, first taper — 4x3 art px.
#[rustfmt::skip]
pub(crate) const FLAG_A: &[&str] = &[
    "####",
    "###.",
    "##..",
];

/// The finish flag, second taper — 4x3 art px.
#[rustfmt::skip]
pub(crate) const FLAG_B: &[&str] = &[
    "##..",
    "###.",
    "####",
];

/// The cup's ring handle — 4x7 art px.
#[rustfmt::skip]
pub(crate) const CUP_HANDLE: &[&str] = &[
    ".##.",
    "#..#",
    "#..#",
    "#..#",
    "#..#",
    "#..#",
    ".##.",
];

/// One art pixel: a ground, a bubble, a trickle, a filled pipe cell — 1x1 art px.
#[rustfmt::skip]
pub(crate) const DOT: &[&str] = &[
    "#",
];

/// A drip falling through the chamber window — 1x2 art px.
#[rustfmt::skip]
pub(crate) const DRIP: &[&str] = &[
    "#",
    "#",
];

/// The brew chamber's window. Left-edge gap rows 3..=5 is the chute intake, right-edge
/// gap row 6 the pipe exit; the inner bottom and right edges carry a quarter wash, so
/// the glass has a far corner to it — 24x14 art px.
#[rustfmt::skip]
pub(crate) const CHAMBER_BOX: &[&str] = &[
    "########################",
    "#.....................-#",
    "#.....................-#",
    "......................-#",
    "......................-#",
    "......................-#",
    "#.....................-.",
    "#.....................-#",
    "#.....................-#",
    "#.....................-#",
    "#.....................-#",
    "#.....................-#",
    "#----------------------#",
    "########################",
];

/// The cup's outline. Its inner bottom and right edges carry a quarter wash: the
/// shaded base is what the coffee sits on, so a poured cup is not floating — 15x15 art
/// px.
#[rustfmt::skip]
pub(crate) const CUP_BOX: &[&str] = &[
    "###############",
    "#............-#",
    "#............-#",
    "#............-#",
    "#............-#",
    "#............-#",
    "#............-#",
    "#............-#",
    "#............-#",
    "#............-#",
    "#............-#",
    "#............-#",
    "#............-#",
    "#-------------#",
    "###############",
];

/// The dial through grinding: resting, all four beats.
pub(crate) const GAUGE_GRINDING: [&[&str]; 4] = [GAUGE_LOW, GAUGE_LOW, GAUGE_LOW, GAUGE_LOW];

/// The dial through heating: the needle climbs over the four beats.
pub(crate) const GAUGE_HEATING: [&[&str]; 4] = [GAUGE_LOW, GAUGE_MID, GAUGE_MID, GAUGE_HIGH];

/// The dial through brewing: pinned high, all four beats.
pub(crate) const GAUGE_BREWING: [&[&str]; 4] = [GAUGE_HIGH, GAUGE_HIGH, GAUGE_HIGH, GAUGE_HIGH];

/// The dial once the coffee is poured: back to resting.
pub(crate) const GAUGE_ENJOY: [&[&str]; 4] = [GAUGE_LOW, GAUGE_LOW, GAUGE_LOW, GAUGE_LOW];

/// Where the four hopper beans sit, relative to the hopper.
#[rustfmt::skip]
pub(crate) const BEAN_POS: &[(i32, i32)] = &[
    (1, 1), (5, 1), (2, 2), (5, 2),
];

/// How far a bean is lifted on each of the four beats.
pub(crate) const BEAN_BOUNCE: &[i32] = &[0, -1, -1, 0];

/// The static pile of grounds on the chamber floor.
#[rustfmt::skip]
pub(crate) const GROUNDS_DOTS: &[(i32, i32)] = &[
    (20, 21), (23, 22), (26, 21), (29, 22), (32, 21), (35, 22), (37, 21),
];

/// The columns the heating phase's bubbles rise up.
pub(crate) const BUBBLE_X: &[i32] = &[23, 28, 34];

/// The columns the brewing phase's drips fall down.
pub(crate) const DRIP_X: &[i32] = &[25, 33];

/// The pipe's Manhattan path: chamber exit, rise, long run over the gauge, descent, run
/// into the cup. The walls and the corner flanges are drawn from these.
#[rustfmt::skip]
pub(crate) const PIPE_WAYPOINTS: &[(i32, i32)] = &[
    (42, 16), (46, 16), (46, 12), (91, 12), (91, 16), (96, 16),
];

/// Every interior cell of that path, **in path order** — the progress bar *is* the
/// plumbing, so filling the first `n` of these is the whole of the fill.
#[rustfmt::skip]
pub(crate) const PIPE_INTERIOR: &[(i32, i32)] = &[
    (42, 16), (43, 16), (44, 16), (45, 16), (46, 16), (46, 15), (46, 14), (46, 13),
    (46, 12), (47, 12), (48, 12), (49, 12), (50, 12), (51, 12), (52, 12), (53, 12),
    (54, 12), (55, 12), (56, 12), (57, 12), (58, 12), (59, 12), (60, 12), (61, 12),
    (62, 12), (63, 12), (64, 12), (65, 12), (66, 12), (67, 12), (68, 12), (69, 12),
    (70, 12), (71, 12), (72, 12), (73, 12), (74, 12), (75, 12), (76, 12), (77, 12),
    (78, 12), (79, 12), (80, 12), (81, 12), (82, 12), (83, 12), (84, 12), (85, 12),
    (86, 12), (87, 12), (88, 12), (89, 12), (90, 12), (91, 12), (91, 13), (91, 14),
    (91, 15), (91, 16), (92, 16), (93, 16), (94, 16), (95, 16), (96, 16),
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

    #[test]
    fn every_sprite_is_the_rectangle_it_was_drawn_as() {
        for (name, sprite, width, height) in [
            ("HOPPER", HOPPER, 9, 5),
            ("BEAN", BEAN, 2, 1),
            ("GRINDER_BOX", GRINDER_BOX, 9, 7),
            ("GEAR_A", GEAR_A, 7, 5),
            ("GEAR_B", GEAR_B, 7, 5),
            ("GAUGE_LOW", GAUGE_LOW, 5, 5),
            ("GAUGE_MID", GAUGE_MID, 5, 5),
            ("GAUGE_HIGH", GAUGE_HIGH, 5, 5),
            ("FLAME_A", FLAME_A, 19, 2),
            ("FLAME_B", FLAME_B, 19, 2),
            ("STEAM_A", STEAM_A, 3, 3),
            ("STEAM_B", STEAM_B, 3, 3),
            ("FLAG_A", FLAG_A, 4, 3),
            ("FLAG_B", FLAG_B, 4, 3),
            ("CUP_HANDLE", CUP_HANDLE, 4, 7),
            ("DOT", DOT, 1, 1),
            ("DRIP", DRIP, 1, 2),
            ("CUP_TINY", CUP_TINY, 11, 10),
            ("HANDLE_TINY", HANDLE_TINY, 3, 5),
            ("CUP_TWIN_L", CUP_TWIN_L, 9, 10),
            ("CUP_TWIN_R", CUP_TWIN_R, 9, 10),
            ("GLASS_TALL", GLASS_TALL, 11, 19),
            ("LEAF", LEAF, 3, 2),
            ("CARAFE", CARAFE, 16, 19),
        ] {
            dimensions(name, sprite, width, height);
        }
    }

    #[test]
    fn nothing_that_changes_between_beats_is_washed() {
        // The ghosting rule: every sprite this scene swaps for another between
        // beats, or walks across the stage, has to be solid. `DOT` is on the
        // list twice over — it is the bubbles and the drips, and it is also
        // the pipe's advancing front, which is the one mark on this stage that
        // most needs its edge.
        for (name, sprite) in [
            ("GEAR_A", GEAR_A),
            ("GEAR_B", GEAR_B),
            ("GAUGE_LOW", GAUGE_LOW),
            ("GAUGE_MID", GAUGE_MID),
            ("GAUGE_HIGH", GAUGE_HIGH),
            ("FLAME_A", FLAME_A),
            ("FLAME_B", FLAME_B),
            ("STEAM_A", STEAM_A),
            ("STEAM_B", STEAM_B),
            ("FLAG_A", FLAG_A),
            ("FLAG_B", FLAG_B),
            ("BEAN", BEAN),
            ("DOT", DOT),
            ("DRIP", DRIP),
        ] {
            is_solid(name, sprite);
        }
    }

    #[test]
    fn the_two_generated_boxes_match_the_layout_they_are_placed_by() {
        // These two are built by the generator rather than authored, so the
        // thing worth asserting is that they are the size this module places
        // them at — a chamber a pixel wider would put its pipe port off the
        // end of the pipe.
        dimensions(
            "CHAMBER_BOX",
            CHAMBER_BOX,
            usize::try_from(CHAMBER_W).unwrap(),
            usize::try_from(CHAMBER_H).unwrap(),
        );
        dimensions(
            "CUP_BOX",
            CUP_BOX,
            usize::try_from(CUP_W).unwrap(),
            usize::try_from(CUP_H).unwrap(),
        );
    }

    #[test]
    fn every_vessel_stands_where_the_pipe_delivers() {
        // The two anchors the plumbing pins: a left wall on the pipe's last
        // cell and a base on the saucer. A vessel that missed either would be
        // one the machine pours beside.
        for vessel in Vessel::ALL {
            let (left, right) = cups(vessel);
            let name = vessel.name();
            assert_eq!(left.x, CUP_X, "{name}: not under the spout");
            for cup in [Some(left), right].into_iter().flatten() {
                let rows = i32::try_from(cup.grid.len()).unwrap();
                assert_eq!(cup.y + rows - 1, CUP_BOTTOM, "{name}: not on the saucer");
                // A full cup's meniscus is the first row inside the box, with
                // the rim drawn directly over it — which is the claim
                // `units` makes, checked against the grid that has to honour
                // it rather than restated as a second number.
                let inside = usize::try_from(cup.surface(i32::from(cup.units)) - cup.y).unwrap();
                let column = usize::try_from(cup.fill_x - cup.x).unwrap();
                assert_eq!(
                    cup.grid[inside].as_bytes()[column],
                    b'.',
                    "{name}: the top of the fill is not inside the box"
                );
                assert_eq!(
                    cup.grid[inside - 1].as_bytes()[column],
                    b'#',
                    "{name}: no rim over a full cup"
                );
                // And it is walled on both sides: the liquid runs wall to wall,
                // which for the carafe is *not* grid to grid — its handle is
                // inside its sprite.
                assert_eq!(cup.fill_x, cup.x + 1);
                let interior = cup.grid[inside].as_bytes();
                assert_eq!(
                    interior[column - 1],
                    b'#',
                    "{name}: no wall left of the fill"
                );
                let beyond = usize::try_from(cup.fill_x + cup.fill_w - cup.x).unwrap();
                assert_eq!(interior[beyond], b'#', "{name}: no wall right of the fill");
                // The flag pole is drawn over the top of whatever is standing
                // here, so a vessel either stops short of it or stands below
                // it.
                assert!(
                    cup.x + cup.width() <= FLAG_X || cup.y > FLAG_POLE_Y + FLAG_POLE_H - 1,
                    "{name}: stands in the flag pole"
                );
            }
        }
        // The pipe delivers into the left cup's wall, at a row inside it.
        let entry = PIPE_INTERIOR[PIPE_INTERIOR.len() - 1];
        for vessel in Vessel::ALL {
            let cup = cups(vessel).0;
            assert_eq!(
                entry.0 + 1,
                cup.x,
                "{}: the pipe stops short",
                vessel.name()
            );
            assert!(entry.1 > cup.y && entry.1 < CUP_BOTTOM, "{:?}", vessel);
        }
    }

    #[test]
    fn the_crossfeed_joins_the_twins_two_cups() {
        // Three columns of gap: a bore and its two walls, with a port through
        // each cup's wall on the bore's row. The pair fills as one because it
        // is one vessel with a waist.
        let (left, right) = cups(Vessel::Twin);
        let right = right.expect("the twin is two cups");
        assert_eq!(left.x + left.width(), CROSSFEED_X);
        assert_eq!(CROSSFEED_X + 3, right.x);
        // The ports: a gap in the left cup's right wall and the right cup's
        // left wall, both on the bore's row.
        let row = usize::try_from(CROSSFEED_Y - left.y).unwrap();
        let last = left.grid[row].len() - 1;
        assert_eq!(
            left.grid[row].as_bytes()[last],
            b'.',
            "no port out of the left cup"
        );
        assert_eq!(
            right.grid[row].as_bytes()[0],
            b'.',
            "no port into the right cup"
        );
        // And it sits low enough to be under the coffee for all but the first
        // row of it, which is the whole reason to draw a tube rather than a
        // bridge.
        assert!(left.surface(2) <= CROSSFEED_Y);
    }

    #[test]
    fn the_bore_is_the_path_the_waypoints_describe() {
        // The one thing the generated cell list could get wrong is being a
        // different path from the walls this module draws, so walk the
        // waypoints here and compare — a cell at a time, in order.
        let mut walked = Vec::new();
        for pair in PIPE_WAYPOINTS.windows(2) {
            let ((x0, y0), (x1, y1)) = (pair[0], pair[1]);
            if y0 == y1 {
                let step = if x1 > x0 { 1 } else { -1 };
                let mut x = x0;
                while x != x1 {
                    walked.push((x, y0));
                    x += step;
                }
            } else {
                let step = if y1 > y0 { 1 } else { -1 };
                let mut y = y0;
                while y != y1 {
                    walked.push((x0, y));
                    y += step;
                }
            }
        }
        walked.push(PIPE_WAYPOINTS[PIPE_WAYPOINTS.len() - 1]);

        assert_eq!(walked, PIPE_INTERIOR);
        assert_eq!(usize::from(PROGRESS_UNITS), PIPE_INTERIOR.len());
        // It runs from the chamber's port to the cup's rim.
        assert_eq!(walked[0].0, CHAMBER_X + CHAMBER_W + 1);
        assert_eq!(walked[walked.len() - 1].0, CUP_X - 1);
    }

    #[test]
    fn nothing_leaves_the_stage_at_any_vessel_phase_beat_or_fill() {
        for vessel in Vessel::ALL {
            let units = volume_units(vessel);
            for phase in PHASES {
                for beat in 0..8u32 {
                    for volume in 0..=units {
                        let fill = Fill {
                            progress: volume * PROGRESS_UNITS / units,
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
    fn a_fill_beyond_the_plumbing_is_clamped_rather_than_spilt() {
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
                    progress: PROGRESS_UNITS,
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
    fn the_front_advances_one_cell_at_a_time() {
        // Nothing else in the finishing scene moves with `progress`, so each
        // extra cell is exactly one art pixel more ink.
        let cell = u32::try_from(SCALE * SCALE).unwrap();
        let mut last = None;
        for progress in 0..=PROGRESS_UNITS {
            let mut target = Recorder::new(frame());
            draw(
                &mut target,
                stage(),
                Phase::Finishing,
                0,
                Vessel::Mug,
                Fill {
                    progress,
                    volume: 0,
                },
            );
            if let Some(previous) = last {
                assert_eq!(
                    target.drawn(),
                    previous + cell,
                    "cell {progress} is not one cell"
                );
            }
            last = Some(target.drawn());
        }
    }

    #[test]
    fn a_beat_past_the_cycle_is_the_same_frame_as_the_beat_itself() {
        for vessel in Vessel::ALL {
            for phase in PHASES {
                for beat in 0..4u32 {
                    let fill = Fill {
                        progress: PROGRESS_UNITS / 2,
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
}
