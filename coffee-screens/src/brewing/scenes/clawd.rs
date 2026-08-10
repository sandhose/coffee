//! Clawd the barista: somebody is making this coffee by hand.
//!
//! A crab in a 36x18 sprite, four scenes deep. He cranks a burr grinder while
//! beans hop over the hopper and grounds pile in the drawer; he stands at a
//! stove with two flames under a kettle; he tips a gooseneck over the mug and
//! the pour lands in it; and when it is done he throws both claws up and gets
//! confetti. Whatever is on the counter never moves and never changes size for
//! the length of a brew — it is at the same columns in all four scenes, so the
//! only thing a reader has to track across a phase change is how much coffee is
//! in it.
//!
//! # What is on the counter
//!
//! One of [`Vessel`]'s five, from the product code: a demitasse for an
//! espresso, two of them straddling the pour for a double order, a tall glass
//! with a leaf on it for hot water, a beaked carafe for a pot, and the mug for
//! everything else. They all stand on the same counter and all fill down to the
//! same bottom row ([`FILL_BOT`]); what differs is how many rows that is, which
//! is why [`volume_units`] is a function of the vessel rather than a constant
//! of the scene.
//!
//! Clawd blinks on beat 3 of the three working phases. There is no reason for
//! that beyond the one that matters on a screen somebody watches for thirty
//! seconds: a face that never blinks is a picture of a face.
//!
//! # What is his and what is the caller's
//!
//! The level is [`Fill::volume`] and nothing else — this scene does not know
//! what a percentage is, and at [`Phase::Finishing`] it draws exactly the rows
//! it is given rather than assuming a finished brew filled the cup. That is a
//! deliberate difference from the prototype, which forced a full mug on
//! `enjoy`; see [`super`] for why the number is the caller's. The *vessel* is
//! the caller's too, for the same reason: it is the product code, which only
//! the PROGRESS payload carries.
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

use super::{ART_W, Canvas, Fill, Vessel};

// -- layout, in art pixels ---------------------------------------------------
//
// The anchors every phase shares. They are constants rather than derived from
// each other because they were placed by eye, on the grid, against sprites of
// exactly these sizes — the arithmetic that would relate them is arithmetic
// nobody performed.

/// The row Clawd's 36x18 sprite starts on. Shared by all four phases, so he
/// stands on the same floor throughout.
const CLAWD_Y: i32 = 8;

/// The countertop, and the speckled row of shadow under it.
const GROUND_Y: i32 = 26;

/// The lowest row liquid can occupy, in any of the five vessels.
///
/// One number for all of them, because they all stand on the same counter: a
/// vessel's base is the row above [`GROUND_Y`] and the liquid sits one row
/// inside that. It is what makes a level comparable across a phase change even
/// though the cup around it is a different shape per product.
const FILL_BOT: i32 = GROUND_Y - 2;

/// The column the pour falls down: directly under the gooseneck's tip. Two art
/// pixels wide, so it lands on [`STREAM_X`] and the column after it.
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

// -- what is standing on the counter -----------------------------------------

/// One vessel as Clawd's counter places it.
///
/// A record rather than five sets of constants because the scene wants exactly
/// these five numbers about whatever is in front of it, and the twin wants two
/// of them: everything below — the pour, the splash, the celebration's steam —
/// is written against a [`Cup`] and does not know which product asked for it.
#[derive(Clone, Copy)]
struct Cup {
    /// The box itself.
    grid: &'static [&'static str],
    /// Where its top-left art pixel sits.
    x: i32,
    /// See [`Cup::x`].
    y: i32,
    /// The liquid's left edge — inset one pixel from the interior, so the
    /// silhouette still reads at a full cup.
    fill_x: i32,
    /// The liquid's width, inside those walls.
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

    /// The row a pour into this cup stops on: the surface, or the floor when
    /// there is nothing in it yet.
    const fn landing(self, rows: i32) -> i32 {
        if rows > 0 {
            self.surface(rows) - 1
        } else {
            FILL_BOT
        }
    }
}

/// What each product is served in, and where it stands, in [`Vessel::ALL`]'s
/// order.
///
/// A `static` rather than a `match` that builds one: a table this size assembled
/// on the stack is a stack frame the crate lints against, and a table in flash
/// is a pointer and an index.
///
/// The second cup is the twin's, and it is the whole of what "two espressi"
/// changes about this scene: same rim row, same depth, and a pour that forks
/// between them (see [`pour_stream`]).
static CUPS: [(Cup, Option<Cup>); Vessel::ALL.len()] = [
    // Demitasse.
    (
        Cup {
            grid: CUP_SMALL,
            x: 91,
            y: 17,
            fill_x: 92,
            fill_w: 4,
            units: DEMITASSE_UNITS,
            trim: Some((HANDLE_SMALL, 96, 19)),
        },
        None,
    ),
    // Twin: two of the same cup, straddling the stream. The gap between them
    // is exactly the two columns the pour comes down, which is what lets the
    // fork be symmetrical — and the pair starts one column clear of the
    // kettle's belly, so nothing is drawn through anything.
    (
        Cup {
            grid: CUP_SMALL,
            x: 87,
            y: 17,
            fill_x: 88,
            fill_w: 4,
            units: DEMITASSE_UNITS,
            trim: None,
        },
        Some(Cup {
            grid: CUP_SMALL,
            x: 95,
            y: 17,
            fill_x: 96,
            fill_w: 4,
            units: DEMITASSE_UNITS,
            trim: None,
        }),
    ),
    // Mug.
    (
        Cup {
            grid: CUP,
            x: 86,
            y: 12,
            fill_x: 88,
            fill_w: 12,
            units: MUG_UNITS,
            trim: None,
        },
        None,
    ),
    // Tall glass.
    (
        Cup {
            grid: TALL_GLASS,
            x: 89,
            y: 9,
            fill_x: 91,
            fill_w: 5,
            units: TALL_UNITS,
            trim: None,
        },
        None,
    ),
    // Carafe.
    (
        Cup {
            grid: CARAFE,
            x: 87,
            y: 9,
            fill_x: 89,
            fill_w: 13,
            units: TALL_UNITS,
            trim: None,
        },
        None,
    ),
];

/// Rows of liquid in an espresso cup, and so in each half of the twin.
const DEMITASSE_UNITS: u16 = 7;
/// Rows of liquid in the mug.
const MUG_UNITS: u16 = 12;
/// Rows of liquid in the tall glass, and in the carafe: both stand two rows
/// clear of the kettle's spout and reach the same counter.
const TALL_UNITS: u16 = 13;

/// What `vessel` is served in.
fn cups(vessel: Vessel) -> (Cup, Option<Cup>) {
    CUPS[vessel.index()]
}

/// How many rows of liquid this scene's `vessel` holds: its `Fill` unit.
///
/// The mug's twelve is the one to read the others against — it is the interior
/// height that makes [`units_of`](super::units_of) move the level for every
/// decile, and a demitasse is genuinely coarser than that because a demitasse
/// is genuinely smaller.
pub(crate) const fn volume_units(vessel: Vessel) -> u16 {
    match vessel {
        Vessel::Demitasse | Vessel::Twin => DEMITASSE_UNITS,
        Vessel::Mug => MUG_UNITS,
        Vessel::TallGlass | Vessel::Carafe => TALL_UNITS,
    }
}

/// Where the twin's pour forks, and where each arm lands.
///
/// `(row, left column, right column)`, mirrored about the stream: the trunk
/// comes down [`STREAM_X`] to the row above the first of these, two short arms
/// step outwards, and then a drop falls into each cup. Static across beats —
/// only the dashes travelling down the trunk and the drops move — which is
/// what keeps a fork from reading as a flicker.
const FORK_ARMS: [(i32, i32, i32); 2] = [(15, 91, 95), (16, 89, 97)];
/// The column the left cup's drop comes down. See [`FORK_ARMS`].
const FORK_DROP_L: i32 = 89;
/// The column the right cup's drop comes down. See [`FORK_ARMS`].
const FORK_DROP_R: i32 = 98;
/// How wide a fork's drop is: half the trunk, because half the pour is going
/// down it.
const FORK_DROP_W: i32 = 1;

/// A splash off the surface: how far out a drop throws, and how far up.
///
/// Read outwards from the *edges* of whatever is pouring — one column beyond it
/// at the surface, three beyond that a row higher — so a fork's one-wide drops
/// splash symmetrically about themselves rather than about the trunk they came
/// from. Tight enough to fit inside a demitasse, and anything that lands
/// outside the cup it is splashing in is dropped rather than drawn on the
/// counter, which is how one table serves a 4-wide espresso and a 13-wide
/// carafe.
const SPLASH: [(i32, i32); 2] = [(1, 0), (3, -1)];

/// Where the celebration's steam rises, per vessel.
///
/// Placed against each rim rather than derived from it: a wisp is five rows
/// tall and wants to start clear of the cup, and three of them over a carafe
/// reads differently from two over an espresso.
const fn steam_of(vessel: Vessel) -> &'static [(i32, i32)] {
    match vessel {
        Vessel::Mug => &[(88, 7), (93, 6), (98, 7)],
        Vessel::Demitasse => &[(90, 12), (94, 11)],
        Vessel::Twin => &[(87, 12), (96, 12)],
        Vessel::TallGlass => &[(90, 6), (94, 5)],
        Vessel::Carafe => &[(89, 4), (94, 3), (99, 4)],
    }
}

// -- the scene ---------------------------------------------------------------

/// Paint Clawd's scene into `area`.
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
    // The blink is one beat of four, and it is the last one: the eyes close
    // just as the cycle turns over, which is where a person would blink.
    let blink = beat == 3;

    counter(target, canvas);

    let (left, right) = cups(vessel);
    let rows = i32::from(fill.volume.min(left.units));

    // Clawd and his kettle go down *before* the cups, and the cups are opaque:
    // what is on the counter is in front of what is being held over it. That
    // ordering is what lets the twin's left cup stand where the kettle's belly
    // hangs — the pair has to straddle the stream to be poured into evenly, and
    // there is nowhere else on this counter for it to straddle it from. For
    // every other vessel the two never meet, so the order costs nothing.
    if phase == Phase::Pouring {
        pour_pose(target, canvas, beat, blink);
    }

    vessels(target, canvas, left, right, rows);

    match phase {
        Phase::Grinding => grinding(target, canvas, beat, blink),
        Phase::Heating => heating(target, canvas, beat, blink),
        Phase::Pouring => pour_stream(target, canvas, beat, left, right, rows),
        Phase::Finishing => enjoying(target, canvas, beat, steam_of(vessel)),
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
/// The line on top of that liquid is what carries the reading — it is the edge
/// whose height a person actually measures, and it has to be as hard as the
/// cup's own walls to do that. Everything below it is
/// [`Canvas::wash`](super::Canvas::wash), because a solid mug at a full fill is
/// a black rectangle with a cup drawn round it: the wash keeps the level
/// unambiguous while letting the mug still read as a mug. It moves only when
/// the volume does, which is the one kind of movement a wash is allowed (see
/// [`Canvas::blit`](super::Canvas::blit)).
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

/// Pouring, the half of it that goes behind the cups: Clawd and the kettle in
/// his grip.
///
/// Clawd goes down first so the kettle sits in front of his grip.
#[inline(never)]
fn pour_pose<D>(target: &mut D, canvas: Canvas, beat: i32, blink: bool)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let pose = if blink {
        CLAWD_POUR_BLINK
    } else if beat % 2 == 0 {
        CLAWD_POUR_A
    } else {
        CLAWD_POUR_B
    };
    canvas.blit(target, pose, POUR_X, CLAWD_Y);
    canvas.blit(target, KETTLE_TILT, TILT_X, TILT_Y);
}

/// Pouring, the half of it that goes in front: the stream, and where it lands.
///
/// The stream stops at the liquid's surface rather than running to the bottom
/// of the cup, so the pour visibly shortens as the cup fills.
///
/// Two cups get a fork rather than two pours: the trunk comes down
/// [`STREAM_X`] as usual, [`FORK_ARMS`] steps outwards in two solid pairs, and
/// a drop falls into each cup. Both drops carry the same dash rhythm as the
/// trunk they came out of — one pour, split — which is the honest picture of a
/// dual spout: the two cups are filling *together*, off one stream, and the
/// level in them is one number.
#[inline(never)]
fn pour_stream<D>(
    target: &mut D,
    canvas: Canvas,
    beat: i32,
    left: Cup,
    right: Option<Cup>,
    rows: i32,
) where
    D: DrawTarget,
    D::Color: ToneColor,
{
    // Two on, two off, shifted two rows a beat: the dashes travel down the
    // stream and are back where they started every second beat. The phase is
    // computed once, here, so every run of this pour — trunk or fork — is
    // dashed on the same lattice.
    let top = TILT_Y + 3;
    let phase = (if beat % 2 == 0 { 0 } else { 2 } - top).rem_euclid(4);

    let Some(right) = right else {
        let stop = left.landing(rows);
        stream(target, canvas, STREAM_X, 2, top, stop, phase);
        splash(target, canvas, beat, left, STREAM_X, 2, stop);
        return;
    };

    stream(target, canvas, STREAM_X, 2, top, FORK_ARMS[0].0 - 1, phase);
    for (row, west, east) in FORK_ARMS {
        canvas.fill(target, west, row, 2, 1);
        canvas.fill(target, east, row, 2, 1);
    }
    fork_drop(target, canvas, beat, left, FORK_DROP_L, rows, phase);
    fork_drop(target, canvas, beat, right, FORK_DROP_R, rows, phase);
}

/// One half of a fork: the drop down `x` into `cup`, and its splash.
#[inline(never)]
fn fork_drop<D>(target: &mut D, canvas: Canvas, beat: i32, cup: Cup, x: i32, rows: i32, phase: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let stop = cup.landing(rows);
    stream(target, canvas, x, FORK_DROP_W, cup.y + 1, stop, phase);
    splash(target, canvas, beat, cup, x, FORK_DROP_W, stop);
}

/// A dashed run of pour `w` wide down `x`, from `from` to `to`.
///
/// `phase` is the whole pour's, computed once by the caller from the row the
/// pour started at, so an arm of a fork continues the rhythm of the trunk it
/// left instead of restarting it.
#[inline(never)]
fn stream<D>(target: &mut D, canvas: Canvas, x: i32, w: i32, from: i32, to: i32, phase: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let mut y = from;
    while y <= to {
        if (y + phase) % 4 < 2 {
            canvas.fill(target, x, y, w, 1);
        }
        y += 1;
    }
}

/// A splash off the surface, on the beats the dashes are landing.
///
/// Clipped to the cup it is splashing in: [`SPLASH`]'s outer pair falls outside
/// a demitasse, and a drop drawn on the counter beside the cup would read as a
/// spill rather than as a splash.
#[inline(never)]
fn splash<D>(target: &mut D, canvas: Canvas, beat: i32, cup: Cup, x: i32, w: i32, stop: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    if beat % 2 == 0 || stop < cup.y {
        return;
    }
    for (out, dy) in SPLASH {
        for at in [x - out, x + w - 1 + out] {
            if at >= cup.fill_x && at < cup.fill_x + cup.fill_w {
                canvas.fill(target, at, stop + dy, 1, 1);
            }
        }
    }
}

/// Enjoy: steam off whatever was filled, confetti, and a one-pixel hop.
#[inline(never)]
fn enjoying<D>(target: &mut D, canvas: Canvas, beat: i32, steam: &[(i32, i32)])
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
    // Alternating wisps, so a row of them does not read as one wide plume.
    for (index, (x, y)) in steam.iter().copied().enumerate() {
        canvas.blit(target, if index % 2 == 0 { a } else { b }, x, y);
    }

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

// ---- the other four vessels, drawn by hand ----------------------------------
//
// Above the sentinel on purpose. The prototypes only ever made one drink, so
// they only ever drew the mug; these four have no line in `clawd.draw.js` to be
// regenerated from, and a rerun of the port would delete them if they sat with
// the grids that do. They follow the mug's conventions exactly — an `o`
// interior so the box is opaque, a quarter wash down the inside of the right
// wall to give it a far edge, and a base row inset one pixel either side — so
// that a reader who has learnt to read the mug has learnt to read all five.

/// A demitasse: the espresso cup, and half of the twin. Interior cols 1..=4,
/// rows 1..=7 — seven fillable rows — 6x9 art px.
///
/// Narrow on purpose, and narrow enough that two of them stand between the
/// kettle's belly and the right edge of the stage without either one being
/// drawn through: an espresso cup is small, and the twin has to fit a pair of
/// them either side of the pour.
#[rustfmt::skip]
const CUP_SMALL: &[&str] = &[
    "######",
    "#ooo-#",
    "#ooo-#",
    "#ooo-#",
    "#ooo-#",
    "#ooo-#",
    "#ooo-#",
    "#ooo-#",
    ".####.",
];

/// The demitasse's handle, hung on its right wall. Its first column lands *on*
/// that wall, so the two read as one object — 3x5 art px.
#[rustfmt::skip]
const HANDLE_SMALL: &[&str] = &[
    "###",
    "..#",
    "..#",
    "..#",
    "###",
];

/// The tall glass, for hot water and green tea: the mug's height and half its
/// width, with a leaf on the rim so a glass of hot water is not just a glass.
/// Interior cols 1..=7, rows 3..=15 — thirteen fillable rows — 11x17 art px.
#[rustfmt::skip]
const TALL_GLASS: &[&str] = &[
    ".........##",
    "........##.",
    "#########..",
    "#oooooo-#..",
    "#oooooo-#..",
    "#oooooo-#..",
    "#oooooo-#..",
    "#oooooo-#..",
    "#oooooo-#..",
    "#oooooo-#..",
    "#oooooo-#..",
    "#oooooo-#..",
    "#oooooo-#..",
    "#oooooo-#..",
    "#oooooo-#..",
    "#oooooo-#..",
    ".#######...",
];

/// The carafe, for a pot: a wide jug with a beak at the top left and a ring
/// handle on the right, so its silhouette is a pot's rather than a big mug's.
/// Interior cols 1..=15, rows 3..=15 — thirteen fillable rows — 20x17 art px.
#[rustfmt::skip]
const CARAFE: &[&str] = &[
    "###.................",
    "#oo#................",
    "#################...",
    "#oooooooooooooo-#...",
    "#oooooooooooooo-#...",
    "#oooooooooooooo-#...",
    "#oooooooooooooo-####",
    "#oooooooooooooo-#oo#",
    "#oooooooooooooo-#oo#",
    "#oooooooooooooo-#oo#",
    "#oooooooooooooo-####",
    "#oooooooooooooo-#...",
    "#oooooooooooooo-#...",
    "#oooooooooooooo-#...",
    "#oooooooooooooo-#...",
    "#oooooooooooooo-#...",
    ".###############....",
];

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
            ("CUP_SMALL", CUP_SMALL, 6, 9),
            ("HANDLE_SMALL", HANDLE_SMALL, 3, 5),
            ("TALL_GLASS", TALL_GLASS, 11, 17),
            ("CARAFE", CARAFE, 20, 17),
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
    fn every_vessel_holds_exactly_its_fill_units() {
        // A cup's rows are the distance from its rim to the shared bottom row,
        // and its liquid is inset one column inside its interior, so a full cup
        // still has a wall drawn around it. Checked against the sprites rather
        // than restated: a grid edited without its geometry is the mistake
        // here.
        for vessel in Vessel::ALL {
            let (left, right) = cups(vessel);
            for cup in [Some(left), right].into_iter().flatten() {
                let name = vessel.name();
                let rows = i32::try_from(cup.grid.len()).unwrap();
                let width = i32::try_from(cup.grid[0].len()).unwrap();
                // The base row sits on the counter, one row under the lowest
                // row of liquid.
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
                // The rim is above the top of the liquid, always.
                assert!(
                    cup.surface(i32::from(cup.units)) > cup.y,
                    "{name}: overfull"
                );
            }
        }
        // The mug is still exactly what it was: twelve rows, twelve columns,
        // two in from its left wall.
        let (mug, twin) = (cups(Vessel::Mug).0, cups(Vessel::Twin));
        assert_eq!(
            (mug.x, mug.y, mug.fill_x, mug.fill_w, mug.units),
            (86, 12, 88, 12, 12)
        );
        // And the twin's two cups are one pair: same rim, same depth.
        let right = twin.1.expect("the twin is two cups");
        assert_eq!(twin.0.y, right.y);
        assert_eq!(twin.0.units, right.units);
    }

    #[test]
    fn the_forks_two_arms_land_in_the_two_cups() {
        // The pour splits between the twin's cups rather than favouring one, so
        // each drop has to come down inside the liquid it is filling — and the
        // whole figure has to be symmetrical about the stream, or the machine
        // looks like it is pouring one cup and dribbling on the other.
        let (left, right) = cups(Vessel::Twin);
        let right = right.expect("the twin is two cups");
        for (cup, x) in [(left, FORK_DROP_L), (right, FORK_DROP_R)] {
            assert!(x >= cup.fill_x && x + FORK_DROP_W <= cup.fill_x + cup.fill_w);
        }
        // Mirrored about the two columns the trunk comes down.
        let axis = STREAM_X * 2 + 1;
        assert_eq!(FORK_DROP_L + FORK_DROP_R, axis);
        for (_, west, east) in FORK_ARMS {
            assert_eq!(west + east + 1, axis);
        }
        // And the gap the cups leave for it is exactly the trunk's width.
        assert_eq!(
            left.x + i32::try_from(left.grid[0].len()).unwrap(),
            STREAM_X
        );
        assert_eq!(right.x, STREAM_X + 2);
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
        // On the finishing scene nothing else moves with the fill — no stream
        // to shorten — so every extra row is exactly one row more ink, times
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
}
