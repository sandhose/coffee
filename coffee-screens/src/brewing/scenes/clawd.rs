//! Clawd the barista: somebody is making this coffee by hand.
//!
//! A crab in a 36x18 sprite, four scenes deep. He cranks a burr grinder while
//! beans hop over the hopper and grounds pile in the drawer; he stands at a
//! stove with two flames under a kettle; he tips a gooseneck over the mug and
//! the pour lands in it; and when it is done he throws both claws up and gets
//! confetti. The mug never moves and never changes size — it is at the same
//! twelve columns in all four scenes, so the only thing a reader has to track
//! across a phase change is how much coffee is in it.
//!
//! Clawd blinks on beat 3 of the three working phases. There is no reason for
//! that beyond the one that matters on a screen somebody watches for thirty
//! seconds: a face that never blinks is a picture of a face.
//!
//! # What is his and what is the caller's
//!
//! The mug is [`Fill::volume`] and nothing else — this scene does not know
//! what a percentage is, and at [`Phase::Finishing`] it draws exactly the
//! twelve rows it is given rather than assuming a finished brew filled the
//! cup. That is a deliberate difference from the prototype, which forced a
//! full mug on `enjoy`; see [`super`] for why the number is the caller's.
//!
//! # Provenance
//!
//! The sprite data below the sentinel line is generated from
//! `scripts/anim/clawd.draw.js` by `scripts/sprite_port.mjs` — including
//! Clawd's ten poses, which that prototype pasted together from a claw, a
//! shell, an eye and some legs and which are committed here already composed.
//! The scene logic above the line is written by hand. Hand-editing either is
//! fine: the generator is provenance rather than a build step, and a rerun
//! only rewrites what is below the line.
//!
//! Four of those grids have since been painted on by hand — the mug, both
//! kettles and the grinder carry the quarter wash [`super`] describes on their
//! inner bottom and right edges, which the prototypes have no character for
//! because a canvas with 256 greys has no need of one. A rerun of the
//! generator drops them, and warns that it did.

use coffee_core::brew::Phase;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;
use epd_ui::ToneColor;

use super::{ART_W, Canvas, Fill};

// -- layout, in art pixels ---------------------------------------------------
//
// The anchors every phase shares. They are constants rather than derived from
// each other because they were placed by eye, on the grid, against sprites of
// exactly these sizes — the arithmetic that would relate them is arithmetic
// nobody performed.

/// How many rows of coffee the mug holds: the scene's `Fill` unit.
///
/// Twelve, which is the mug's interior height, so that
/// [`units_of`](super::units_of) moves the level for every decile.
pub(crate) const VOLUME_UNITS: u16 = 12;

/// The row Clawd's 36x18 sprite starts on. Shared by all four phases, so he
/// stands on the same floor throughout.
const CLAWD_Y: i32 = 8;

/// The mug's top-left. Fixed in every phase, on purpose: it is the one thing
/// a reader tracks across a phase change.
const CUP_X: i32 = 86;
/// See [`CUP_X`].
const CUP_Y: i32 = 12;
/// The coffee's left edge — inset one pixel from the mug's wall, so the
/// silhouette still reads at a full cup.
const FILL_X: i32 = CUP_X + 2;
/// The coffee's width, inside those walls.
const FILL_W: i32 = 12;
/// The lowest row coffee can occupy.
const FILL_BOT: i32 = CUP_Y + 12;

/// The countertop, and the speckled row of shadow under it.
const GROUND_Y: i32 = 26;

/// The column the pour falls down: directly under the gooseneck's tip.
const STREAM_X: i32 = 93;

/// The grinder's top-left, and the crank's.
const GRINDER_X: i32 = 52;
/// See [`GRINDER_X`].
const GRINDER_Y: i32 = 11;
/// The crank's hub lands on the grinder's left wall, so the axle never moves
/// between the two crank frames.
const CRANK_X: i32 = 52;
/// See [`CRANK_X`].
const CRANK_Y: i32 = 11;

/// The upright kettle's top-left, on the stove.
const KETTLE_X: i32 = 58;
/// See [`KETTLE_X`].
const KETTLE_Y: i32 = 9;
/// The tilted gooseneck's top-left, in Clawd's grip.
const TILT_X: i32 = 67;
/// See [`TILT_X`].
const TILT_Y: i32 = 8;

/// The three beans hopping over the hopper: column, and the two rows they
/// alternate between.
const HOPS: [(i32, i32, i32); 3] = [(57, 7, 6), (63, 5, 7), (68, 6, 5)];
/// The catch drawer's interior: where the grounds pile up, and how wide.
const PILE: (i32, i32, i32) = (58, 24, 12);
/// The grains that missed the drawer.
const SPILL: [(i32, i32); 3] = [(74, 25), (77, 24), (79, 25)];
/// Where the celebration's confetti beans blink.
const CONFETTI: [(i32, i32); 6] = [(16, 5), (24, 9), (69, 6), (76, 11), (8, 13), (72, 17)];

/// Where Clawd stands in each phase — he shuffles along the counter to
/// whatever he is working on.
const GRIND_X: i32 = 20;
/// See [`GRIND_X`].
const STOVE_X: i32 = 22;
/// See [`GRIND_X`].
const POUR_X: i32 = 33;
/// See [`GRIND_X`].
const CELEB_X: i32 = 30;

// -- the scene ---------------------------------------------------------------

/// Paint Clawd's scene into `area`.
///
/// `beat` is the brewing screen's own four-beat cycle, taken modulo 4 here so
/// a caller can hand over a free-running tick. `fill` is read for its
/// [`volume`](Fill::volume) alone, in [`VOLUME_UNITS`].
#[inline(never)]
pub(crate) fn draw<D>(target: &mut D, area: Rectangle, phase: Phase, beat: u32, fill: Fill)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let canvas = Canvas::fit(area);
    let beat = i32::try_from(beat % 4).unwrap_or(0);
    // The blink is one beat of four, and it is the last one: the eyes close
    // just as the cycle turns over, which is where a person would blink.
    let blink = beat == 3;

    counter(target, canvas);

    // The mug, then the coffee in it. Both before the phase, so the props of
    // whichever phase it is — a kettle, a stream — land in front of them.
    let rows = i32::from(fill.volume.min(VOLUME_UNITS));
    let surface = FILL_BOT - rows + 1;
    canvas.blit(target, CUP, CUP_X, CUP_Y);
    if rows > 0 {
        coffee(target, canvas, surface, rows);
    }

    match phase {
        Phase::Grinding => grinding(target, canvas, beat, blink),
        Phase::Heating => heating(target, canvas, beat, blink),
        Phase::Pouring => pouring(target, canvas, beat, blink, rows, surface),
        Phase::Finishing => enjoying(target, canvas, beat),
    }
}

/// The coffee in the mug: a solid meniscus with a washed body under it.
///
/// The line on top is what carries the reading — it is the edge whose height a
/// person actually measures, and it has to be as hard as the mug's own walls
/// to do that. Everything below it is [`Canvas::wash`](super::Canvas::wash),
/// because a solid mug at a full fill is a black rectangle with a cup drawn
/// round it: the wash keeps the level unambiguous while letting the mug still
/// read as a mug. It moves only when the volume does, which is the one kind of
/// movement a wash is allowed (see [`Canvas::blit`](super::Canvas::blit)).
#[inline(never)]
fn coffee<D>(target: &mut D, canvas: Canvas, surface: i32, rows: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.fill(target, FILL_X, surface, FILL_W, 1);
    canvas.wash(target, FILL_X, surface + 1, FILL_W, rows - 1);
}

/// The countertop: a solid line with a dashed shadow under it.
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

/// Grinding: the crank swings, beans hop, grounds pile up.
#[inline(never)]
fn grinding<D>(target: &mut D, canvas: Canvas, beat: i32, blink: bool)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let up = beat % 2 == 0;
    canvas.blit(target, GRINDER, GRINDER_X, GRINDER_Y);

    for (index, (x, high, low)) in HOPS.into_iter().enumerate() {
        let index = i32::try_from(index).unwrap_or(0);
        let y = if (beat + index) % 2 == 0 { high } else { low };
        canvas.blit(target, BEAN, x, y);
    }

    grounds(target, canvas, beat);

    // Clawd first and the crank over him, so the knob reads as held in his
    // claw rather than as floating beside it.
    let pose = if blink {
        CLAWD_CRANK_UP_BLINK
    } else if up {
        CLAWD_CRANK_UP
    } else {
        CLAWD_CRANK_DOWN
    };
    canvas.blit(target, pose, GRIND_X, CLAWD_Y);
    canvas.blit(
        target,
        if up { CRANK_UP } else { CRANK_DOWN },
        CRANK_X,
        CRANK_Y,
    );
}

/// The grounds: a dashed pile in the catch drawer, and the grains that missed
/// it.
///
/// Its own frame rather than part of [`grinding`], which is the discipline
/// [`epd_ui`] asks of everything that draws in a loop and which this crate
/// keeps a lint on.
#[inline(never)]
fn grounds<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    // The pile is a dashed row whose gaps shift a pixel a beat, which is what
    // makes grounds accumulating look like grounds accumulating.
    let (pile_x, pile_y, pile_w) = PILE;
    for index in 0..pile_w {
        if (index + beat) % 3 != 0 {
            canvas.fill(target, pile_x + index, pile_y, 1, 1);
        }
    }
    for (index, (x, y)) in SPILL.into_iter().enumerate() {
        let index = i32::try_from(index).unwrap_or(0);
        if (index + beat) % 3 != 0 {
            canvas.fill(target, x, y, 1, 1);
        }
    }
}

/// Heating: two flames under the kettle and two wisps off its spout.
///
/// The flames swap frames *out of phase with each other* — one shows `A` while
/// the other shows `B` — because two flames flickering in lockstep read as one
/// wide flame.
#[inline(never)]
fn heating<D>(target: &mut D, canvas: Canvas, beat: i32, blink: bool)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, KETTLE, KETTLE_X, KETTLE_Y);

    let even = beat % 2 == 0;
    let (first, second) = if even {
        (FLAME_A, FLAME_B)
    } else {
        (FLAME_B, FLAME_A)
    };
    canvas.blit(target, first, 60, 22);
    canvas.blit(target, second, 67, 22);

    let (low, high) = if even {
        (STEAM_A, STEAM_B)
    } else {
        (STEAM_B, STEAM_A)
    };
    canvas.blit(target, low, 73, 9);
    canvas.blit(target, high, 76, 5);

    canvas.blit(
        target,
        if blink { CLAWD_BLINK } else { CLAWD_IDLE },
        STOVE_X,
        CLAWD_Y,
    );
}

/// Pouring: the gooseneck over the mug, and a dashed stream into it.
///
/// The stream stops at the coffee's surface rather than running to the bottom
/// of the mug, so the pour visibly shortens as the cup fills.
#[inline(never)]
fn pouring<D>(target: &mut D, canvas: Canvas, beat: i32, blink: bool, rows: i32, surface: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    // Clawd goes down first so the kettle sits in front of his grip.
    let pose = if blink {
        CLAWD_POUR_BLINK
    } else if beat % 2 == 0 {
        CLAWD_POUR_A
    } else {
        CLAWD_POUR_B
    };
    canvas.blit(target, pose, POUR_X, CLAWD_Y);
    canvas.blit(target, KETTLE_TILT, TILT_X, TILT_Y);

    // Two on, two off, shifted two rows a beat: the dashes travel down the
    // stream and are back where they started every second beat.
    let top = TILT_Y + 3;
    let stop = if rows > 0 { surface - 1 } else { FILL_BOT };
    let offset = if beat % 2 == 0 { 0 } else { 2 };
    let mut y = top;
    while y <= stop {
        if (y - top + offset) % 4 < 2 {
            canvas.fill(target, STREAM_X, y, 2, 1);
        }
        y += 1;
    }

    // A splash off the surface, on the beats the dashes are landing.
    if beat % 2 == 1 && stop >= top {
        for (dx, dy) in [(-3, 0), (4, 0), (-5, -1), (6, -1)] {
            canvas.fill(target, STREAM_X + dx, stop + dy, 1, 1);
        }
    }
}

/// Enjoy: steam off the mug, confetti, and a one-pixel hop.
#[inline(never)]
fn enjoying<D>(target: &mut D, canvas: Canvas, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let even = beat % 2 == 0;
    let (a, b) = if even {
        (STEAM_A, STEAM_B)
    } else {
        (STEAM_B, STEAM_A)
    };
    canvas.blit(target, a, 88, 7);
    canvas.blit(target, b, 93, 6);
    canvas.blit(target, a, 98, 7);

    // The hop is the whole sprite moved one art pixel, not a new pose: at this
    // scale one pixel of vertical travel is four on the glass, which is plenty.
    canvas.blit(
        target,
        if even { CLAWD_CELEB_A } else { CLAWD_CELEB_B },
        CELEB_X,
        CLAWD_Y + i32::from(!even),
    );

    for (index, (x, y)) in CONFETTI.into_iter().enumerate() {
        let index = i32::try_from(index).unwrap_or(0);
        if (index + beat) % 3 != 2 {
            canvas.blit(target, BEAN, x, y);
        }
    }
}

// ---- generated sprite data (scripts/sprite_port.mjs) ----

/// Clawd at rest: eyes open, both claws down — 36x18 art px.
#[rustfmt::skip]
pub(crate) const CLAWD_IDLE: &[&str] = &[
    "..............##....##..............",
    ".............#o##..#o##.............",
    ".............####..####.............",
    "..............##....##..............",
    "..............##....##..............",
    "..............##....##..............",
    "..######.....##########.....######..",
    ".#oooooo#...#oooooooooo#...#oooooo#.",
    "#oooooooo#.#oooooooooooo#.#oooooooo#",
    "#oooooooo#.#oooooooooooo#.#oooooooo#",
    ".###ooooo#.#oooooooooooo#.#ooooo###.",
    "...#ooooo###ooo#oooo#ooo###ooooo#...",
    ".###ooooo#.#oooo####oooo#.#ooooo###.",
    "#oooooooo#.#oooooooooooo#.#oooooooo#",
    ".#oooooo#...#oooooooooo#...#oooooo#.",
    "..######....############....######..",
    "............#.#.#..#.#.#............",
    "...........#..#.#..#.#..#...........",
];

/// [`CLAWD_IDLE`] with the eyes shut — 36x18 art px.
#[rustfmt::skip]
pub(crate) const CLAWD_BLINK: &[&str] = &[
    "....................................",
    "....................................",
    ".............####..####.............",
    "..............##....##..............",
    "..............##....##..............",
    "..............##....##..............",
    "..######.....##########.....######..",
    ".#oooooo#...#oooooooooo#...#oooooo#.",
    "#oooooooo#.#oooooooooooo#.#oooooooo#",
    "#oooooooo#.#oooooooooooo#.#oooooooo#",
    ".###ooooo#.#oooooooooooo#.#ooooo###.",
    "...#ooooo###ooo#oooo#ooo###ooooo#...",
    ".###ooooo#.#oooo####oooo#.#ooooo###.",
    "#oooooooo#.#oooooooooooo#.#oooooooo#",
    ".#oooooo#...#oooooooooo#...#oooooo#.",
    "..######....############....######..",
    "............#.#.#..#.#.#............",
    "...........#..#.#..#.#..#...........",
];

/// Right claw raised 3 px, on the crank's up-beat — 36x18 art px.
#[rustfmt::skip]
pub(crate) const CLAWD_CRANK_UP: &[&str] = &[
    "..............##....##..............",
    ".............#o##..#o##.............",
    ".............####..####.............",
    "..............##....##......######..",
    "..............##....##.....#oooooo#.",
    "..............##....##....#oooooooo#",
    "..######.....##########...#oooooooo#",
    ".#oooooo#...#oooooooooo#..#ooooo###.",
    "#oooooooo#.#oooooooooooo###ooooo#...",
    "#oooooooo#.#oooooooooooo#.#ooooo###.",
    ".###ooooo#.#oooooooooooo#.#oooooooo#",
    "...#ooooo###ooo#oooo#ooo#..#oooooo#.",
    ".###ooooo#.#oooo####oooo#...######..",
    "#oooooooo#.#oooooooooooo#...........",
    ".#oooooo#...#oooooooooo#............",
    "..######....############............",
    "............#.#.#..#.#.#............",
    "...........#..#.#..#.#..#...........",
];

/// Right claw dropped 2 px, on the crank's down-beat — 36x18 art px.
#[rustfmt::skip]
pub(crate) const CLAWD_CRANK_DOWN: &[&str] = &[
    "..............##....##..............",
    ".............#o##..#o##.............",
    ".............####..####.............",
    "..............##....##..............",
    "..............##....##..............",
    "..............##....##..............",
    "..######.....##########.............",
    ".#oooooo#...#oooooooooo#............",
    "#oooooooo#.#oooooooooooo#...######..",
    "#oooooooo#.#oooooooooooo#..#oooooo#.",
    ".###ooooo#.#oooooooooooo#.#oooooooo#",
    "...#ooooo###ooo#oooo#ooo#.#oooooooo#",
    ".###ooooo#.#oooo####oooo#.#ooooo###.",
    "#oooooooo#.#oooooooooooo###ooooo#...",
    ".#oooooo#...#oooooooooo#..#ooooo###.",
    "..######....############..#oooooooo#",
    "............#.#.#..#.#.#...#oooooo#.",
    "...........#..#.#..#.#..#...######..",
];

/// [`CLAWD_CRANK_UP`] with the eyes shut — 36x18 art px.
#[rustfmt::skip]
pub(crate) const CLAWD_CRANK_UP_BLINK: &[&str] = &[
    "....................................",
    "....................................",
    ".............####..####.............",
    "..............##....##......######..",
    "..............##....##.....#oooooo#.",
    "..............##....##....#oooooooo#",
    "..######.....##########...#oooooooo#",
    ".#oooooo#...#oooooooooo#..#ooooo###.",
    "#oooooooo#.#oooooooooooo###ooooo#...",
    "#oooooooo#.#oooooooooooo#.#ooooo###.",
    ".###ooooo#.#oooooooooooo#.#oooooooo#",
    "...#ooooo###ooo#oooo#ooo#..#oooooo#.",
    ".###ooooo#.#oooo####oooo#...######..",
    "#oooooooo#.#oooooooooooo#...........",
    ".#oooooo#...#oooooooooo#............",
    "..######....############............",
    "............#.#.#..#.#.#............",
    "...........#..#.#..#.#..#...........",
];

/// Pouring, right claw up 1 px — 36x18 art px.
#[rustfmt::skip]
pub(crate) const CLAWD_POUR_A: &[&str] = &[
    "..............##....##..............",
    ".............#o##..#o##.............",
    ".............####..####.............",
    "..............##....##..............",
    "..............##....##..............",
    "..............##....##......######..",
    "..######.....##########....#oooooo#.",
    ".#oooooo#...#oooooooooo#..#oooooooo#",
    "#oooooooo#.#oooooooooooo#.#oooooooo#",
    "#oooooooo#.#oooooooooooo#.#ooooo###.",
    ".###ooooo#.#oooooooooooo###ooooo#...",
    "...#ooooo###ooo#oooo#ooo#.#ooooo###.",
    ".###ooooo#.#oooo####oooo#.#oooooooo#",
    "#oooooooo#.#oooooooooooo#..#oooooo#.",
    ".#oooooo#...#oooooooooo#....######..",
    "..######....############............",
    "............#.#.#..#.#.#............",
    "...........#..#.#..#.#..#...........",
];

/// Pouring, both claws up — the kettle's other beat — 36x18 art px.
#[rustfmt::skip]
pub(crate) const CLAWD_POUR_B: &[&str] = &[
    "..............##....##..............",
    ".............#o##..#o##.............",
    ".............####..####.............",
    "..............##....##..............",
    "..............##....##......######..",
    "..######......##....##.....#oooooo#.",
    ".#oooooo#....##########...#oooooooo#",
    "#oooooooo#..#oooooooooo#..#oooooooo#",
    "#oooooooo#.#oooooooooooo#.#ooooo###.",
    ".###ooooo#.#oooooooooooo###ooooo#...",
    "...#ooooo###oooooooooooo#.#ooooo###.",
    ".###ooooo#.#ooo#oooo#ooo#.#oooooooo#",
    "#oooooooo#.#oooo####oooo#..#oooooo#.",
    ".#oooooo#..#oooooooooooo#...######..",
    "..######....#oooooooooo#............",
    "............############............",
    "............#.#.#..#.#.#............",
    "...........#..#.#..#.#..#...........",
];

/// [`CLAWD_POUR_A`] with the eyes shut — 36x18 art px.
#[rustfmt::skip]
pub(crate) const CLAWD_POUR_BLINK: &[&str] = &[
    "....................................",
    "....................................",
    ".............####..####.............",
    "..............##....##..............",
    "..............##....##..............",
    "..............##....##......######..",
    "..######.....##########....#oooooo#.",
    ".#oooooo#...#oooooooooo#..#oooooooo#",
    "#oooooooo#.#oooooooooooo#.#oooooooo#",
    "#oooooooo#.#oooooooooooo#.#ooooo###.",
    ".###ooooo#.#oooooooooooo###ooooo#...",
    "...#ooooo###ooo#oooo#ooo#.#ooooo###.",
    ".###ooooo#.#oooo####oooo#.#oooooooo#",
    "#oooooooo#.#oooooooooooo#..#oooooo#.",
    ".#oooooo#...#oooooooooo#....######..",
    "..######....############............",
    "............#.#.#..#.#.#............",
    "...........#..#.#..#.#..#...........",
];

/// Celebrating: happy eyes, both claws thrown high — 36x18 art px.
#[rustfmt::skip]
pub(crate) const CLAWD_CELEB_A: &[&str] = &[
    "..............##....##..............",
    "..######.....#..#..#..#.....######..",
    ".#oooooo#..................#oooooo#.",
    "#oooooooo#....##....##....#oooooooo#",
    "#oooooooo#....##....##....#oooooooo#",
    ".###ooooo#....##....##....#ooooo###.",
    "...#ooooo#...##########...#ooooo#...",
    ".###ooooo##.#oooooooooo#.##ooooo###.",
    "#oooooooo#.#oooooooooooo#.#oooooooo#",
    ".#oooooo#..#oooooooooooo#..#oooooo#.",
    "..######...#oooooooooooo#...######..",
    "...........#ooo#oooo#ooo#...........",
    "...........#oooo####oooo#...........",
    "...........#oooooooooooo#...........",
    "............#oooooooooo#............",
    "............############............",
    "............#.#.#..#.#.#............",
    "...........#..#.#..#.#..#...........",
];

/// Celebrating, claws lower — the hop's other beat — 36x18 art px.
#[rustfmt::skip]
pub(crate) const CLAWD_CELEB_B: &[&str] = &[
    "..............##....##..............",
    ".............#..#..#..#.............",
    "....................................",
    "..######......##....##......######..",
    ".#oooooo#.....##....##.....#oooooo#.",
    "#oooooooo#....##....##....#oooooooo#",
    "#oooooooo#...##########...#oooooooo#",
    ".###ooooo#..#oooooooooo#..#ooooo###.",
    "...#ooooo###oooooooooooo###ooooo#...",
    ".###ooooo#.#oooooooooooo#.#ooooo###.",
    "#oooooooo#.#oooooooooooo#.#oooooooo#",
    ".#oooooo#..#ooo#oooo#ooo#..#oooooo#.",
    "..######...#oooo####oooo#...######..",
    "...........#oooooooooooo#...........",
    "............#oooooooooo#............",
    "............############............",
    "............#.#.#..#.#.#............",
    "...........#..#.#..#.#..#...........",
];

/// The mug. Interior cols 1..=14, rows 1..=12 — twelve fillable rows — with a quarter
/// wash down the inside of its right wall — 19x14 art px.
#[rustfmt::skip]
pub(crate) const CUP: &[&str] = &[
    "################...",
    "#ooooooooooooo-#...",
    "#ooooooooooooo-####",
    "#ooooooooooooo-#oo#",
    "#ooooooooooooo-#oo#",
    "#ooooooooooooo-#oo#",
    "#ooooooooooooo-####",
    "#ooooooooooooo-#...",
    "#ooooooooooooo-#...",
    "#ooooooooooooo-#...",
    "#ooooooooooooo-#...",
    "#ooooooooooooo-#...",
    "#ooooooooooooo-#...",
    ".##############....",
];

/// The upright kettle, spout up-right. Stove phase. Its body's inner bottom and right
/// edges carry a quarter wash, which is what gives it a belly — 20x13 art px.
#[rustfmt::skip]
pub(crate) const KETTLE: &[&str] = &[
    "....######..........",
    "...#oooooo#.........",
    "..#oooooooo#........",
    "..############......",
    ".#ooooooooo-#.......",
    "#ooooooooooo-#..####",
    "#ooooooooooo-#.##oo#",
    "#ooooooooooo-###ooo#",
    "#oooooooooooooooo-#.",
    "#ooooooooooooo-###..",
    "#--------------#....",
    ".##############.....",
    "..############......",
];

/// The gooseneck kettle, tilted: the neck arcs right and turns down. Washed along the
/// inside of its bottom and right, like [`KETTLE`] — 30x14 art px.
#[rustfmt::skip]
pub(crate) const KETTLE_TILT: &[&str] = &[
    "..............############....",
    "............##...........##...",
    "...........##.............##..",
    ".....###...##.................",
    "....#####..##.................",
    "...#############..............",
    "..#oooooooooooo-#.............",
    ".#oooooooooooooo-#............",
    "#oooooooooooooooo-#...........",
    "#oooooooooooooooo-#...........",
    "#oooooooooooooooo-#...........",
    ".#---------------#............",
    "..###############.............",
    "....###########...............",
];

/// The hand grinder: hopper, funnel, burr collar, body, catch drawer. Its body's
/// inner bottom and right edges carry a quarter wash, so the box has a corner
/// rather than being a white rectangle — 22x15 art px.
#[rustfmt::skip]
pub(crate) const GRINDER: &[&str] = &[
    "....################..",
    "....#oooooooooooooo#..",
    ".....#oooooooooooo#...",
    "......#oooooooooo#....",
    ".......##########.....",
    "......############....",
    "......#oooooooooo#....",
    "......#ooooooooo-#....",
    "......#ooooooooo-#....",
    "......#ooooooooo-#....",
    "......#ooooooooo-#....",
    "......#----------#....",
    ".....##############...",
    ".....#oooooooooooo#...",
    "....################..",
];

/// The crank, arm up. Shares its hub rows with [`CRANK_DOWN`] — 9x14 art px.
#[rustfmt::skip]
pub(crate) const CRANK_UP: &[&str] = &[
    "####.....",
    "#oo#.....",
    "#oo#.....",
    "####.....",
    "..##.....",
    "....##...",
    "......###",
    "......###",
    ".........",
    ".........",
    ".........",
    ".........",
    ".........",
    ".........",
];

/// The crank, arm down. See [`CRANK_UP`] — 9x14 art px.
#[rustfmt::skip]
pub(crate) const CRANK_DOWN: &[&str] = &[
    ".........",
    ".........",
    ".........",
    ".........",
    ".........",
    ".........",
    "......###",
    "......###",
    "....##...",
    "..##.....",
    "####.....",
    "#oo#.....",
    "#oo#.....",
    "####.....",
];

/// A steam wisp, first frame — 5x5 art px.
#[rustfmt::skip]
pub(crate) const STEAM_A: &[&str] = &[
    "..#..",
    ".#...",
    "..#..",
    "...#.",
    "..#..",
];

/// A steam wisp, second frame — 5x5 art px.
#[rustfmt::skip]
pub(crate) const STEAM_B: &[&str] = &[
    ".#...",
    "..#..",
    "...#.",
    "..#..",
    ".#...",
];

/// A flame, first frame — 7x4 art px.
#[rustfmt::skip]
pub(crate) const FLAME_A: &[&str] = &[
    "...#...",
    "..#o#..",
    ".#ooo#.",
    ".#####.",
];

/// A flame, second frame — 7x4 art px.
#[rustfmt::skip]
pub(crate) const FLAME_B: &[&str] = &[
    "..#....",
    "...#o#.",
    ".#ooo#.",
    ".#####.",
];

/// A coffee bean: a hopping one, a spilt one, a confetti one — 4x3 art px.
#[rustfmt::skip]
pub(crate) const BEAN: &[&str] = &[
    ".##.",
    "####",
    ".##.",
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
        // Clawd's ten poses are all one size, because they are one sprite with
        // different parts pasted in — if a pose were a different shape, the
        // paste that made it went wrong.
        for (name, pose) in [
            ("CLAWD_IDLE", CLAWD_IDLE),
            ("CLAWD_BLINK", CLAWD_BLINK),
            ("CLAWD_CRANK_UP", CLAWD_CRANK_UP),
            ("CLAWD_CRANK_DOWN", CLAWD_CRANK_DOWN),
            ("CLAWD_CRANK_UP_BLINK", CLAWD_CRANK_UP_BLINK),
            ("CLAWD_POUR_A", CLAWD_POUR_A),
            ("CLAWD_POUR_B", CLAWD_POUR_B),
            ("CLAWD_POUR_BLINK", CLAWD_POUR_BLINK),
            ("CLAWD_CELEB_A", CLAWD_CELEB_A),
            ("CLAWD_CELEB_B", CLAWD_CELEB_B),
        ] {
            dimensions(name, pose, 36, 18);
        }

        for (name, prop, width, height) in [
            ("CUP", CUP, 19, 14),
            ("KETTLE", KETTLE, 20, 13),
            ("KETTLE_TILT", KETTLE_TILT, 30, 14),
            ("GRINDER", GRINDER, 22, 15),
            ("CRANK_UP", CRANK_UP, 9, 14),
            ("CRANK_DOWN", CRANK_DOWN, 9, 14),
            ("STEAM_A", STEAM_A, 5, 5),
            ("STEAM_B", STEAM_B, 5, 5),
            ("FLAME_A", FLAME_A, 7, 4),
            ("FLAME_B", FLAME_B, 7, 4),
            ("BEAN", BEAN, 4, 3),
        ] {
            dimensions(name, prop, width, height);
        }
    }

    #[test]
    fn nothing_that_changes_between_beats_is_washed() {
        // The ghosting rule. Everything this scene swaps or moves from one
        // beat to the next, including all ten of Clawd's poses: a `+` or a `-`
        // on any of them is a checker landing on new pixels every second, on a
        // stage that is only fully refreshed every fortieth tick.
        for (name, sprite) in [
            ("CLAWD_IDLE", CLAWD_IDLE),
            ("CLAWD_BLINK", CLAWD_BLINK),
            ("CLAWD_CRANK_UP", CLAWD_CRANK_UP),
            ("CLAWD_CRANK_DOWN", CLAWD_CRANK_DOWN),
            ("CLAWD_CRANK_UP_BLINK", CLAWD_CRANK_UP_BLINK),
            ("CLAWD_POUR_A", CLAWD_POUR_A),
            ("CLAWD_POUR_B", CLAWD_POUR_B),
            ("CLAWD_POUR_BLINK", CLAWD_POUR_BLINK),
            ("CLAWD_CELEB_A", CLAWD_CELEB_A),
            ("CLAWD_CELEB_B", CLAWD_CELEB_B),
            ("CRANK_UP", CRANK_UP),
            ("CRANK_DOWN", CRANK_DOWN),
            ("STEAM_A", STEAM_A),
            ("STEAM_B", STEAM_B),
            ("FLAME_A", FLAME_A),
            ("FLAME_B", FLAME_B),
            ("BEAN", BEAN),
        ] {
            is_solid(name, sprite);
        }
    }

    #[test]
    fn the_mug_holds_exactly_its_fill_units() {
        // Twelve interior rows, which is what `VOLUME_UNITS` claims and what
        // `FILL_BOT` is placed against.
        dimensions("CUP", CUP, 19, 14);
        assert_eq!(FILL_BOT - CUP_Y, i32::from(VOLUME_UNITS));
        // The mug's interior is sprite columns 1..=14; the coffee is inset one
        // further either side, so a full mug still has a wall drawn around it.
        assert_eq!(FILL_X, CUP_X + 2);
        assert_eq!(FILL_X + FILL_W, CUP_X + 14);
    }

    #[test]
    fn nothing_leaves_the_stage_at_any_phase_beat_or_fill() {
        for phase in PHASES {
            for beat in 0..8u32 {
                for volume in 0..=VOLUME_UNITS {
                    let mut target = Recorder::new(frame());
                    let fill = Fill {
                        progress: 0,
                        volume,
                    };
                    draw(&mut target, stage(), phase, beat, fill);
                    assert!(
                        target.drawn() > 0,
                        "{phase:?} beat {beat} fill {volume} drew nothing"
                    );
                    assert!(
                        target.stayed_within(stage()),
                        "{phase:?} beat {beat} fill {volume} left the stage: {:?}",
                        target.touched()
                    );
                }
            }
        }
    }

    #[test]
    fn a_fill_beyond_the_mug_is_clamped_rather_than_spilt() {
        let mut full = Recorder::new(frame());
        let mut over = Recorder::new(frame());
        let fill = Fill {
            progress: 0,
            volume: VOLUME_UNITS,
        };
        draw(&mut full, stage(), Phase::Finishing, 0, fill);
        draw(
            &mut over,
            stage(),
            Phase::Finishing,
            0,
            Fill {
                volume: u16::MAX,
                ..fill
            },
        );
        assert_eq!(full.drawn(), over.drawn());
        assert_eq!(full.touched(), over.touched());
    }

    #[test]
    fn the_mug_fills_as_the_volume_rises() {
        // On the finishing scene nothing else moves with the fill — no stream
        // to shorten — so every extra row is exactly one row more ink. The
        // first row is the solid meniscus and every row after it is the half
        // wash the meniscus was promoted from, which is what makes the level
        // both readable and strictly monotonic.
        let row = u32::try_from(FILL_W * SCALE * SCALE).unwrap();
        let mut last = None;
        for volume in 0..=VOLUME_UNITS {
            let mut target = Recorder::new(frame());
            draw(
                &mut target,
                stage(),
                Phase::Finishing,
                0,
                Fill {
                    progress: 0,
                    volume,
                },
            );
            if let Some(previous) = last {
                let step = if volume == 1 { row } else { row / 2 };
                assert_eq!(target.drawn(), previous + step, "row {volume} is not a row");
            }
            last = Some(target.drawn());
        }
    }

    #[test]
    fn a_beat_past_the_cycle_is_the_same_frame_as_the_beat_itself() {
        for phase in PHASES {
            for beat in 0..4u32 {
                let mut first = Recorder::new(frame());
                let mut again = Recorder::new(frame());
                let fill = Fill {
                    progress: 0,
                    volume: 6,
                };
                draw(&mut first, stage(), phase, beat, fill);
                draw(&mut again, stage(), phase, beat + 4, fill);
                assert_eq!(first.drawn(), again.drawn(), "{phase:?} beat {beat}");
                assert_eq!(first.touched(), again.touched(), "{phase:?} beat {beat}");
            }
        }
    }
}
