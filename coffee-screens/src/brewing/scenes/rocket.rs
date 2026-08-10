//! T-minus espresso: the coffee is a launch, and the rocket is the cup.
//!
//! Left to right it is a pad seen from the side. A bean hopper feeds a grinder,
//! a transfer line carries the grounds up into a propellant sphere on its
//! stand, a burner sits under the sphere, and a fuel line runs the length of
//! the deck into the vehicle standing at the pad. A gantry with a countdown
//! ladder and a payload crane stands beyond it, and a low moon hangs over the
//! far end of the deck.
//!
//! # The rocket is the cup
//!
//! There is exactly one vessel in this scene and it is the thing that flies:
//! whichever of [`Vessel`]'s five the product code asks for, drawn as a
//! launch vehicle with a handle on it. The tank *is* the cup, the fuel *is*
//! the coffee, and [`Fill::volume`] is the level in it — so the honest number
//! is on the biggest shape on the stage rather than tucked into a corner. A
//! demitasse is a stubby sounding rocket, a carafe is a fat booster, the tall
//! glass is a needle-nosed one with a sprig taped to it, and the twin is two
//! vehicles on one crossfeed, which is what a dual spout looks like if you
//! have ever seen a heavy launcher light three cores at once.
//!
//! Every one of them stands on the same deck row ([`BASE_Y`]) with its tank
//! floor on the same line ([`FILL_BOT`]), so a phase change never moves the
//! level a reader is tracking — only the coffee does.
//!
//! # The ladder is the count
//!
//! [`Fill::progress`] lights the gantry's [`LAMP_Y`] lamps from the bottom up:
//! six discrete rungs rather than a bar, because a *count* is a sequence of
//! things that have happened and a bar is a claim about a fraction. A stalled
//! brew is a ladder that stops climbing, which is the same honesty the pipe in
//! `machine` buys with its advancing front. Each rung is five art pixels by two
//! with a clear row over it, because a one-row mark inside a tower is a mark
//! nobody finds from across a kitchen.
//!
//! # What each phase moves
//!
//! | phase | what moves |
//! |---|---|
//! | grinding | beans hop in the hopper, the burr swaps spokes, a ground walks the transfer line, the crane lifts the payload |
//! | heating | the burner flickers, bubbles climb the sphere, the vehicle vents boil-off |
//! | brewing | fuel dashes march the length of the deck and the tank fills |
//! | enjoy | **liftoff**: the vehicle sits [`RISE`] rows up — a third of the stage, clear over the gantry — on a plume, with smoke either side and the deck visible between them, the arm swung back, the blockhouse dish tipped over to track it, and beans twinkling among the stars |
//!
//! Nothing else changes between beats, which is what keeps the partial refresh
//! of this stage cheap — and everything that does change is solid, because a
//! wash that lands on different pixels each second is exactly the DU residue
//! [`Canvas::blit`](super::Canvas::blit) warns about.
//!
//! # One wash, and it is the coffee
//!
//! Every sprite in this module is solid ink and white. The single call to
//! [`Canvas::wash`](super::Canvas::wash) in it is the coffee under its
//! meniscus, which makes the tank the only half-tone field on the stage and
//! therefore the only thing a reader's eye can land on first. The propellant
//! sphere, the moon and the blockhouse hold things too, and each of them says
//! so with an outline and a solid mark — a band, two craters, a slit — rather
//! than with the fill texture. Three greys of identical texture on one stage is
//! three candidates for "which of these is the number", and the tank loses that
//! competition roughly half the time. `the_coffee_is_the_only_wash_on_the_stage`
//! is that rule as arithmetic: it counts the grey art pixels in the drawn frame
//! and requires them to be exactly the coffee.

use coffee_core::brew::Phase;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;
use epd_ui::ToneColor;

use super::{Canvas, Fill, Vessel};

// -- layout, in art pixels ---------------------------------------------------

/// How many lamps there are on the countdown ladder: the scene's progress unit.
///
/// Six, one per [`LAMP_Y`] — a count rather than a bar, so each unit is a light
/// that has come on rather than a fraction of a rectangle. Six rather than the
/// eight this started with because a rung has to be two art pixels tall with a
/// clear row over it to be findable past arm's length, and six of those with
/// their gaps is what a gantry holds.
pub(crate) const PROGRESS_UNITS: u16 = LAMP_Y.len() as u16;

/// The deck line everything stands on.
const PAD_Y: i32 = 26;
/// See [`PAD_Y`].
const PAD_X: i32 = 2;
/// See [`PAD_Y`].
const PAD_W: i32 = 116;

/// The bean hopper's top-left.
const HOPPER_X: i32 = 3;
/// See [`HOPPER_X`].
const HOPPER_Y: i32 = 9;
/// The chute from the hopper's throat into the grinder's inlet: its two walls.
const CHUTE_X: i32 = 5;
/// See [`CHUTE_X`].
const CHUTE_Y: i32 = 15;
/// See [`CHUTE_X`].
const CHUTE_H: i32 = 2;

/// The grinder housing's top-left, under the chute.
const GRINDER_X: i32 = 3;
/// See [`GRINDER_X`].
const GRINDER_Y: i32 = 17;
/// The burr, inside the housing and low in it.
const BURR_X: i32 = GRINDER_X + 1;
/// See [`BURR_X`].
const BURR_Y: i32 = GRINDER_Y + 3;

/// The transfer line's bore: grinder port to the sphere's flank.
const TRANSFER_Y: i32 = 19;
/// See [`TRANSFER_Y`].
const TRANSFER_X0: i32 = 12;
/// See [`TRANSFER_Y`].
const TRANSFER_X1: i32 = 23;

/// The propellant sphere's top-left.
const SPHERE_X: i32 = 22;
/// See [`SPHERE_X`].
const SPHERE_Y: i32 = 10;
/// The stand's two legs, and the beam across them.
const LEG_L: i32 = 25;
/// See [`LEG_L`].
const LEG_R: i32 = 31;
/// See [`LEG_L`].
const LEG_Y: i32 = 21;
/// The burner between the legs.
const BURNER_X: i32 = 26;
/// See [`BURNER_X`].
const BURNER_Y: i32 = 24;
/// The columns bubbles climb inside the sphere.
const BUBBLE_X: [i32; 3] = [26, 29, 32];
/// The row a bubble starts on, before it climbs two rows a beat.
const BUBBLE_Y: i32 = 18;

/// The hose's bore: the deck-level run from the stand to the gantry's foot.
const FUEL_Y: i32 = 22;
/// See [`FUEL_Y`].
const FUEL_X0: i32 = 32;
/// See [`FUEL_Y`].
const FUEL_X1: i32 = TOWER_X - 1;

/// The swing arm's bore: gantry to the vehicle's flank, high off the deck.
///
/// Low enough to be inside the shortest vehicle's tank and high enough to look
/// like the arm it is. What runs between the hose's end and this is inside the
/// gantry, where a lattice is exactly the thing that hides a riser.
const ARM_Y: i32 = 17;
/// See [`ARM_Y`].
const ARM_X0: i32 = TOWER_X + 9;
/// The last cell of the arm, on the transparent margin outside the tank wall.
const ARM_X1: i32 = ROCKET_X + 1;

/// The column every vehicle's grid starts on: where the arm reaches.
const ROCKET_X: i32 = 64;
/// The row every vehicle's last grid row sits on, on the deck.
const BASE_Y: i32 = 25;
/// The lowest row liquid can occupy: the tank floor, in every vehicle.
const FILL_BOT: i32 = 22;
/// How far the vehicle sits off the deck once it has flown.
///
/// Eight rows — a third of the stage's height, and the number every vehicle in
/// [`ROCKETS`] was cut down to fit: the tallest is eighteen rows, so its nose
/// lands on row zero and the deck is visible under all of it. Three rows, which
/// is where this started, is a rocket that has caught fire rather than one that
/// has left.
///
/// It is a *step*, not an animation: within [`Phase::Finishing`] the vehicle is
/// at exactly this offset on every beat, because the coffee inside it is washed
/// and a wash may not move with the beat.
const RISE: i32 = 8;
/// The plume's width, centred under whatever is flying.
const PLUME_W: i32 = 7;
/// The row the plume lights on: directly under a risen vehicle's nozzle. It
/// burns down to where the smoke starts and no further — the deck between the
/// two smoke clouds stays visible, which is what altitude looks like.
const PLUME_Y: i32 = BASE_Y - RISE + 1;
/// The row the smoke rolls along: three deep, ending on the deck line.
const SMOKE_Y: i32 = PAD_Y - 3;
/// How far inside a vehicle's own footprint the smoke rolls: it billows from
/// under the fins rather than standing politely beside them.
const SMOKE_IN: i32 = 3;

/// The twin's second vehicle, three columns clear of the first: a bore and
/// its two walls.
const TWIN_RIGHT_X: i32 = ROCKET_X + 10;
/// The crossfeed's left column.
const CROSSFEED_X: i32 = ROCKET_X + 9;
/// The row its bore runs along — low in both tanks, where a line joining two
/// vehicles belongs.
const CROSSFEED_Y: i32 = 21;

/// The gantry's top-left.
const TOWER_X: i32 = 48;
/// See [`TOWER_X`].
const TOWER_Y: i32 = 6;
/// The countdown ladder's left column, inside the gantry.
const LAMP_X: i32 = TOWER_X + 2;
/// How wide a lit lamp is.
const LAMP_W: i32 = 5;
/// How tall one is. Two, with a clear row over it: a one-row rung on a
/// twenty-row tower is a mark nobody finds from across a kitchen.
const LAMP_H: i32 = 2;
/// The top row of each lamp, **in the order they light**: bottom first.
const LAMP_Y: [i32; 6] = [22, 19, 16, 13, 10, 7];

/// The payload crane's boom, off the gantry's shoulder and away from the pad.
const BOOM_X: i32 = 44;
/// See [`BOOM_X`].
const BOOM_Y: i32 = 7;
/// The hoist cable's column, and the crate's centre.
const HOIST_X: i32 = 45;
/// Where the crate hangs on each of the four beats: it is being loaded.
const HOIST_Y: [i32; 4] = [18, 15, 13, 10];

/// The blockhouse at the far end of the deck, and its dish.
const BLOCK_X: i32 = 89;
/// See [`BLOCK_X`].
const BLOCK_Y: i32 = 21;
/// See [`BLOCK_X`].
const DISH_X: i32 = 93;
/// See [`BLOCK_X`].
const DISH_Y: i32 = 17;

/// The moon's top-left, low over the far end of the deck.
const MOON_X: i32 = 102;
/// See [`MOON_X`].
const MOON_Y: i32 = 9;

/// The stars that are out whatever the machine is doing.
/// Nothing here may sit in a column a vehicle passes through: the tanks are
/// transparent, and a star behind the coffee is a star in the coffee.
const STARS: [(i32, i32); 8] = [
    (13, 1),
    (20, 4),
    (31, 1),
    (41, 5),
    (57, 2),
    (88, 3),
    (97, 1),
    (110, 4),
];

/// The beans thrown into the sky at liftoff, twinkling with the stars.
const CONFETTI: [(i32, i32); 6] = [(17, 3), (28, 6), (37, 9), (45, 2), (59, 6), (94, 7)];

// -- what is standing on the pad ---------------------------------------------

/// One vehicle as this scene places it.
///
/// The two anchors it does *not* carry are [`ROCKET_X`] and [`FILL_BOT`]:
/// every vehicle's left wall is where the hose reaches and every tank floor is
/// on the same line, so what varies between a demitasse and a carafe is how
/// far up from that floor the shoulder is — and therefore how many rows of
/// coffee fit under it.
#[derive(Clone, Copy)]
struct Rocket {
    /// The vehicle itself.
    grid: &'static [&'static str],
    /// Where its top-left art pixel sits when it is on the deck.
    x: i32,
    /// See [`Rocket::x`].
    y: i32,
    /// The liquid's left edge, inside the wall.
    fill_x: i32,
    /// Its width, wall to wall.
    fill_w: i32,
    /// How many rows of coffee the tank holds: this vessel's `Fill` unit.
    units: u16,
    /// A handle, a ring or a sprig: one sprite blitted over the body.
    trim: Option<(&'static [&'static str], i32, i32)>,
}

impl Rocket {
    /// The row the coffee's meniscus sits on when it is `rows` deep and the
    /// vehicle is `lift` rows off the deck.
    const fn surface(self, rows: i32, lift: i32) -> i32 {
        FILL_BOT - lift - rows + 1
    }

    /// How wide the vehicle is, in art pixels.
    fn width(self) -> i32 {
        i32::try_from(self.grid[0].len()).unwrap_or(0)
    }

    /// Where its plume comes out: centred on the nozzle.
    fn plume_x(self) -> i32 {
        self.x + (self.width() - PLUME_W) / 2
    }
}

/// What each product flies in, and where it stands, in [`Vessel::ALL`]'s order.
///
/// A `static` rather than a `match` that builds one, for the reason every draw
/// in this crate is one frame: a table this size assembled on a stack is a
/// stack frame the crate lints against, and a table in flash is a pointer and
/// an index.
static ROCKETS: [(Rocket, Option<Rocket>); Vessel::ALL.len()] = [
    // Demitasse: a stubby sounding rocket.
    (
        Rocket {
            grid: ROCKET_SHORT,
            x: ROCKET_X,
            y: 12,
            fill_x: ROCKET_X + 3,
            fill_w: 5,
            units: SHORT_UNITS,
            trim: Some((HANDLE_TINY, ROCKET_X + 8, 17)),
        },
        None,
    ),
    // Twin: two cores on one crossfeed, which is both what a dual spout does
    // and what a heavy launcher does. They fill together because they are
    // plumbed together.
    (
        Rocket {
            grid: ROCKET_TWIN_L,
            x: ROCKET_X,
            y: 12,
            fill_x: ROCKET_X + 3,
            fill_w: 5,
            units: SHORT_UNITS,
            trim: None,
        },
        Some(Rocket {
            grid: ROCKET_TWIN_R,
            x: TWIN_RIGHT_X,
            y: 12,
            fill_x: TWIN_RIGHT_X + 3,
            fill_w: 5,
            units: SHORT_UNITS,
            trim: None,
        }),
    ),
    // Mug: the daily driver, with a handle on it in case anyone forgot what
    // this is really about.
    (
        Rocket {
            grid: ROCKET_MUG,
            x: ROCKET_X,
            y: 8,
            fill_x: ROCKET_X + 3,
            fill_w: 7,
            units: MUG_UNITS,
            trim: Some((HANDLE_RING, ROCKET_X + 10, 15)),
        },
        None,
    ),
    // Tall glass: a needle-nosed one, with a sprig taped to the flank so a
    // glass of hot water reads as the tea it is about to become.
    (
        Rocket {
            grid: ROCKET_TALL,
            x: ROCKET_X,
            y: 8,
            fill_x: ROCKET_X + 3,
            fill_w: 5,
            units: TALL_UNITS,
            trim: Some((SPRIG, ROCKET_X + 8, 13)),
        },
        None,
    ),
    // Carafe: the heavy, wide enough to need its own ring handle.
    (
        Rocket {
            grid: ROCKET_HEAVY,
            x: ROCKET_X,
            y: 8,
            fill_x: ROCKET_X + 3,
            fill_w: 9,
            units: HEAVY_UNITS,
            trim: Some((HANDLE_RING, ROCKET_X + 12, 15)),
        },
        None,
    ),
];

/// Rows of coffee in a demitasse's tank, and so in each half of the twin.
const SHORT_UNITS: u16 = 7;
/// Rows of coffee in the mug's tank.
const MUG_UNITS: u16 = 11;
/// Rows of water in the tall glass's: the slimmest tank, and the deepest,
/// because a blunt two-row nose leaves it the most room under the shoulder.
const TALL_UNITS: u16 = 12;
/// Rows of coffee in the heavy's, which holds the most by being *wide* — nine
/// columns to the mug's seven — rather than by being deep.
const HEAVY_UNITS: u16 = 11;

/// What `vessel` flies in.
fn rockets(vessel: Vessel) -> (Rocket, Option<Rocket>) {
    ROCKETS[vessel.index()]
}

/// How many rows of coffee this scene's `vessel` holds: its volume unit.
pub(crate) const fn volume_units(vessel: Vessel) -> u16 {
    match vessel {
        Vessel::Demitasse | Vessel::Twin => SHORT_UNITS,
        Vessel::Mug => MUG_UNITS,
        Vessel::TallGlass => TALL_UNITS,
        Vessel::Carafe => HEAVY_UNITS,
    }
}

// -- the scene ---------------------------------------------------------------

/// Paint the launch pad into `area`.
///
/// `beat` is the brewing screen's four-beat cycle, taken modulo 4 here. `fill`
/// is read for both of its numbers: [`progress`](Fill::progress) lights the
/// gantry's countdown ladder in [`PROGRESS_UNITS`], and
/// [`volume`](Fill::volume) is the coffee in whichever vehicle is on the pad,
/// in that vehicle's own [`volume_units`].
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
    let flying = phase == Phase::Finishing;

    sky(target, canvas, beat, flying);
    canvas.fill(target, PAD_X, PAD_Y, PAD_W, 1);

    blockhouse(target, canvas, flying);
    hopper(target, canvas, beat, phase == Phase::Grinding);
    grinder(target, canvas, beat, phase == Phase::Grinding);
    plant(target, canvas, beat, phase);
    hose(target, canvas, beat, phase);
    gantry(target, canvas, beat, phase, fill.progress);

    pad(target, canvas, vessel, fill.volume, beat, phase);
}

/// The stars, the moon, and the beans thrown up at liftoff.
///
/// Drawn first, so that anything standing on the pad occludes them — the
/// vehicles' interiors are transparent, which is why nothing up here is
/// allowed to sit in the columns one might fly through.
#[inline(never)]
fn sky<D>(target: &mut D, canvas: Canvas, beat: i32, flying: bool)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, MOON, MOON_X, MOON_Y);
    for (index, (x, y)) in STARS.iter().copied().enumerate() {
        let twinkle = flying && (beat + i32::try_from(index).unwrap_or(0)) % 2 == 0;
        canvas.blit(target, if twinkle { STAR_B } else { STAR_A }, x, y);
    }
    if flying {
        for (index, (x, y)) in CONFETTI.iter().copied().enumerate() {
            if (beat + i32::try_from(index).unwrap_or(0)) % 4 != 3 {
                canvas.blit(target, BEAN, x, y);
            }
        }
    }
}

/// The hopper, the beans bouncing in it, and the ground stepping down the chute.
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

    canvas.fill(target, CHUTE_X, CHUTE_Y, 1, CHUTE_H);
    canvas.fill(target, CHUTE_X + 4, CHUTE_Y, 1, CHUTE_H);
    if active {
        canvas.blit(target, DOT, CHUTE_X + 2, CHUTE_Y + beat % 2);
    }
}

/// The grinder, the burr turning in it, and the ground walking the transfer
/// line into the sphere.
///
/// Two burr frames alternated: the oldest trick there is for a wheel that must
/// not actually rotate.
#[inline(never)]
fn grinder<D>(target: &mut D, canvas: Canvas, beat: i32, active: bool)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, GRINDER_BOX, GRINDER_X, GRINDER_Y);
    let burr = if active && beat % 2 != 0 {
        BURR_B
    } else {
        BURR_A
    };
    canvas.blit(target, burr, BURR_X, BURR_Y);

    let run = TRANSFER_X1 - TRANSFER_X0 + 1;
    canvas.fill(target, TRANSFER_X0, TRANSFER_Y - 1, run, 1);
    canvas.fill(target, TRANSFER_X0, TRANSFER_Y + 1, run, 1);
    if active {
        canvas.blit(target, DOT, TRANSFER_X0 + 1 + beat * 2, TRANSFER_Y);
    }
}

/// The propellant sphere on its stand, the burner under it, and whatever is
/// going on inside.
#[inline(never)]
fn plant<D>(target: &mut D, canvas: Canvas, beat: i32, phase: Phase)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, SPHERE, SPHERE_X, SPHERE_Y);
    canvas.fill(target, LEG_L, LEG_Y, LEG_R - LEG_L + 1, 1);
    canvas.fill(target, LEG_L, LEG_Y, 1, PAD_Y - LEG_Y);
    canvas.fill(target, LEG_R, LEG_Y, 1, PAD_Y - LEG_Y);

    if phase == Phase::Heating {
        let flame = if beat % 2 == 0 { FLAME_A } else { FLAME_B };
        canvas.blit(target, flame, BURNER_X, BURNER_Y);
        for (index, x) in BUBBLE_X.iter().copied().enumerate() {
            let climb = (beat + i32::try_from(index).unwrap_or(0)) % 4;
            canvas.blit(target, DOT, x, BUBBLE_Y - climb * 2);
        }
    }
}

/// The hose along the deck and the swing arm into the vehicle's flank, with
/// the fuel running through both.
///
/// At liftoff the arm has swung back against the gantry and the vehicle is
/// connected to nothing: an umbilical that stayed behind is the difference
/// between something that has flown and something merely drawn higher up.
#[inline(never)]
fn hose<D>(target: &mut D, canvas: Canvas, beat: i32, phase: Phase)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let run = FUEL_X1 - FUEL_X0 + 1;
    canvas.fill(target, FUEL_X0, FUEL_Y - 1, run, 1);
    canvas.fill(target, FUEL_X0, FUEL_Y + 1, run, 1);

    if phase == Phase::Finishing {
        // Swung back: a stub off the gantry with the hose hanging from it.
        canvas.fill(target, ARM_X0, ARM_Y - 1, 2, 1);
        canvas.fill(target, ARM_X0, ARM_Y + 1, 2, 1);
        canvas.fill(target, ARM_X0 + 1, ARM_Y, 1, 4);
        return;
    }

    let reach = ARM_X1 - ARM_X0 + 1;
    canvas.fill(target, ARM_X0, ARM_Y - 1, reach, 1);
    canvas.fill(target, ARM_X0, ARM_Y + 1, reach, 1);

    if phase == Phase::Pouring {
        let mut x = FUEL_X0 + 1 + beat;
        while x <= FUEL_X1 {
            canvas.blit(target, DOT, x, FUEL_Y);
            x += 4;
        }
        canvas.blit(target, DOT, ARM_X0 + beat, ARM_Y);
    }
}

/// The blockhouse at the far end of the deck, with its dish looking up.
///
/// Static in every phase and on every beat, which is why it may carry a wash:
/// somebody has to be watching this, and a low roof closes the composition
/// without competing with the thing on the pad.
#[inline(never)]
fn blockhouse<D>(target: &mut D, canvas: Canvas, tracking: bool)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, BLOCK, BLOCK_X, BLOCK_Y);
    canvas.fill(target, DISH_X + 2, DISH_Y + 1, 1, BLOCK_Y - DISH_Y - 1);
    canvas.blit(
        target,
        if tracking { DISH_UP } else { DISH },
        DISH_X,
        DISH_Y,
    );
    if tracking {
        // Two ticks off the dish's mouth, aimed where the vehicle went. The
        // far end of the deck is static in three phases out of four; this is
        // the one thing it does, and it does it in the phase everything else
        // is celebrating.
        canvas.blit(target, DOT, DISH_X - 2, DISH_Y - 2);
        canvas.blit(target, DOT, DISH_X - 4, DISH_Y - 4);
    }
}

/// The gantry: its tower, its countdown ladder, and the payload crane.
#[inline(never)]
fn gantry<D>(target: &mut D, canvas: Canvas, beat: i32, phase: Phase, lit: u16)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, TOWER, TOWER_X, TOWER_Y);
    let lit = usize::from(lit.min(PROGRESS_UNITS));
    for (index, y) in LAMP_Y.iter().copied().enumerate() {
        if index < lit {
            canvas.fill(target, LAMP_X, y, LAMP_W, LAMP_H);
        } else {
            canvas.fill(target, LAMP_X + LAMP_W / 2, y, 1, LAMP_H);
        }
    }

    canvas.fill(target, BOOM_X, BOOM_Y, TOWER_X - BOOM_X, 1);
    canvas.fill(target, HOIST_X, BOOM_Y + 1, 1, 2);
    if phase == Phase::Grinding {
        let hang = HOIST_Y[usize::try_from(beat).unwrap_or(0)];
        canvas.fill(target, HOIST_X, BOOM_Y + 1, 1, hang - BOOM_Y - 1);
        canvas.blit(target, CRATE, HOIST_X - 1, hang);
    }
}

/// Whatever is on the pad, and whatever the phase is doing to it.
///
/// Four frames rather than one, and it is this crate's stack discipline rather
/// than a preference: a vehicle is sixty-four bytes, the twin is two of them,
/// and a function holding more than one pair at a time is a stack frame the
/// crate keeps a lint on. Each of these looks its own pair up and lets it go.
#[inline(never)]
fn pad<D>(target: &mut D, canvas: Canvas, vessel: Vessel, volume: u16, beat: i32, phase: Phase)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let lift = if phase == Phase::Finishing { RISE } else { 0 };
    vehicles(target, canvas, vessel, volume, lift);
    match phase {
        Phase::Heating => venting(target, canvas, vessel, beat),
        Phase::Finishing => {
            plumes(target, canvas, vessel, beat);
            exhaust(target, canvas, vessel, beat);
        }
        Phase::Grinding | Phase::Pouring => {}
    }
}

/// One vehicle, or two on a crossfeed, `lift` rows off the deck.
#[inline(never)]
fn vehicles<D>(target: &mut D, canvas: Canvas, vessel: Vessel, volume: u16, lift: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let (left, right) = rockets(vessel);
    let rows = i32::from(volume.min(left.units));
    vehicle(target, canvas, left, rows, lift);
    if let Some(right) = right {
        crossfeed(target, canvas, left, rows, lift);
        vehicle(target, canvas, right, rows, lift);
    }
}

/// Boil-off curling off the shoulder of whatever stands furthest from the
/// gantry.
///
/// On the vehicle rather than at the plant on purpose: heating is the phase
/// whose other marks — one burner and three bubbles — are the smallest on the
/// stage and the furthest from where a reader is already looking.
#[inline(never)]
fn venting<D>(target: &mut D, canvas: Canvas, vessel: Vessel, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let (left, right) = rockets(vessel);
    let far = right.unwrap_or(left);
    let vent = if beat % 2 == 0 { VENT_A } else { VENT_B };
    canvas.blit(target, vent, far.x + far.width() - 3, far.y - 2);
    canvas.blit(target, vent, far.x + far.width() - 1, far.y + 3);
}

/// The plume under everything that has flown.
#[inline(never)]
fn plumes<D>(target: &mut D, canvas: Canvas, vessel: Vessel, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let (left, right) = rockets(vessel);
    let plume = if beat % 2 == 0 { PLUME_A } else { PLUME_B };
    canvas.blit(target, plume, left.plume_x(), PLUME_Y);
    if let Some(right) = right {
        canvas.blit(target, plume, right.plume_x(), PLUME_Y);
    }
}

/// The smoke rolling out either side of the pad, from under the fins.
#[inline(never)]
fn exhaust<D>(target: &mut D, canvas: Canvas, vessel: Vessel, beat: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let (left, right) = rockets(vessel);
    let far = right.unwrap_or(left);
    let smoke = if beat % 2 == 0 { SMOKE_A } else { SMOKE_B };
    canvas.blit(target, smoke, left.x - SMOKE_IN, SMOKE_Y);
    canvas.blit(target, smoke, far.x + far.width() - SMOKE_IN, SMOKE_Y);
}

/// One vehicle: its body, its trim, and the coffee in its tank.
///
/// A solid meniscus over a washed body: the top line is the edge a reader
/// measures the level by and has to be as hard as the tank's own walls, while
/// a solid tank at a full fill is a black rectangle with fins.
#[inline(never)]
fn vehicle<D>(target: &mut D, canvas: Canvas, rocket: Rocket, rows: i32, lift: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    canvas.blit(target, rocket.grid, rocket.x, rocket.y - lift);
    if let Some((grid, x, y)) = rocket.trim {
        canvas.blit(target, grid, x, y - lift);
    }
    if rows > 0 {
        let surface = rocket.surface(rows, lift);
        // Wall to wall, over the tank's own walls: the top of the fill is the
        // line a reader measures by, so it is one unbroken run of ink rather
        // than whichever row the checker happens to start on.
        canvas.fill(target, rocket.fill_x - 1, surface, rocket.fill_w + 2, 1);
        canvas.wash(target, rocket.fill_x, surface + 1, rocket.fill_w, rows - 1);
    }
}

/// The line the twin's two cores share: a wall over it, a wall under it, and a
/// bore that goes black once the level is above it.
///
/// Solid rather than washed, because it is a fitting rather than a body of
/// liquid — and because it changes with the fill, which is the one thing a
/// wash may not do on a stage refreshed this often.
#[inline(never)]
fn crossfeed<D>(target: &mut D, canvas: Canvas, left: Rocket, rows: i32, lift: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let y = CROSSFEED_Y - lift;
    canvas.fill(target, CROSSFEED_X, y - 1, 3, 1);
    canvas.fill(target, CROSSFEED_X, y + 1, 3, 1);
    if rows > 0 && left.surface(rows, lift) <= y {
        canvas.fill(target, CROSSFEED_X - 1, y, 5, 1);
    }
}

// ---- sprites ----------------------------------------------------------------
//
// Authored on the 120x28 grid these are placed on, in the alphabet the module
// above documents. The three washes here — the sphere's body, the moon's face
// and the blockhouse's dome — are on the only three sprites in the scene that
// are neither swapped between beats nor moved between phases.

/// The bean hopper, tapering to a throat over the chute — 9x6 art px.
#[rustfmt::skip]
const HOPPER: &[&str] = &[
    "#########",
    "#.......#",
    "#.......#",
    ".#.....#.",
    "..#...#..",
    "...###...",
];

/// A bean: in the hopper, and in the sky at liftoff — 2x1 art px.
#[rustfmt::skip]
const BEAN: &[&str] = &[
    "##",
];

/// The grinder housing. The gap in its roof is the chute, the gap in its right
/// wall the transfer line's port — 9x9 art px.
#[rustfmt::skip]
const GRINDER_BOX: &[&str] = &[
    "###...###",
    "#.......#",
    "#........",
    "#.......#",
    "#.......#",
    "#.......#",
    "#.......#",
    "#.......#",
    "#########",
];

/// The burr, `+` spokes — 7x5 art px.
#[rustfmt::skip]
const BURR_A: &[&str] = &[
    "..###..",
    ".#.#.#.",
    "#######",
    ".#.#.#.",
    "..###..",
];

/// The burr, `x` spokes. Alternating the two reads as rotation — 7x5 art px.
#[rustfmt::skip]
const BURR_B: &[&str] = &[
    "#.....#",
    ".#...#.",
    "..#.#..",
    ".#...#.",
    "#.....#",
];

/// The propellant sphere, washed inside so it reads as a vessel with something
/// in it rather than a hole — 13x11 art px.
#[rustfmt::skip]
const SPHERE: &[&str] = &[
    "....#####....",
    "..##.....##..",
    ".#.........#.",
    "#...........#",
    "#...........#",
    "#############",
    "#...........#",
    "#...........#",
    ".#.........#.",
    "..##.....##..",
    "....#####....",
];

/// The burner under the sphere, first flicker frame — 5x2 art px.
#[rustfmt::skip]
const FLAME_A: &[&str] = &[
    "#.#.#",
    "#####",
];

/// The burner under the sphere, second flicker frame — 5x2 art px.
#[rustfmt::skip]
const FLAME_B: &[&str] = &[
    ".#.#.",
    "#####",
];

/// The gantry: a laced head over five bays of ladder, with the countdown
/// lamps drawn into the bays rather than into the grid — 9x22 art px.
#[rustfmt::skip]
const TOWER: &[&str] = &[
    "#########",
    "#.......#",
    "#.......#",
    "#.......#",
    "#.......#",
    "#.......#",
    "#########",
    "#.......#",
    "#.......#",
    "#.......#",
    "#.......#",
    "#.......#",
    "#########",
    "#.......#",
    "#.......#",
    "#.......#",
    "#.......#",
    "#.......#",
    "#.......#",
    "#########",
];

/// The payload crate on the crane's hook — 3x3 art px.
#[rustfmt::skip]
const CRATE: &[&str] = &[
    "###",
    "#.#",
    "###",
];

/// A star, resting — 3x3 art px.
#[rustfmt::skip]
const STAR_A: &[&str] = &[
    ".#.",
    "###",
    ".#.",
];

/// A star, twinkling. Only ever swapped for [`STAR_A`] at liftoff — 3x3 art px.
#[rustfmt::skip]
const STAR_B: &[&str] = &[
    "#.#",
    ".#.",
    "#.#",
];

/// The moon, low over the far end of the deck: a washed face with three solid
/// craters in it — 15x15 art px.
#[rustfmt::skip]
const MOON: &[&str] = &[
    "....#######....",
    "..##.......##..",
    ".##.........##.",
    ".#...........#.",
    "#....###......#",
    "#...#####.....#",
    "#....###......#",
    "#.............#",
    "#.........##..#",
    "#........####.#",
    "#.........##..#",
    ".#...........#.",
    ".##.........##.",
    "..##.......##..",
    "....#######....",
];

/// One art pixel: a bean's worth of grounds, a bubble, a dash of fuel, an
/// unlit lamp — 1x1 art px.
#[rustfmt::skip]
const DOT: &[&str] = &[
    "#",
];

/// The demitasse's vehicle: stubby, seven rows of tank — 9x14 art px.
#[rustfmt::skip]
const ROCKET_SHORT: &[&str] = &[
    ".....#.....",
    "....###....",
    "...#####...",
    "..#######..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#######..",
    ".##.###.##.",
    "##...#...##",
];

/// The twin's left core: [`ROCKET_SHORT`] with a port in its right wall for the
/// crossfeed — 9x14 art px.
#[rustfmt::skip]
const ROCKET_TWIN_L: &[&str] = &[
    ".....#.....",
    "....###....",
    "...#####...",
    "..#######..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#........",
    "..#.....#..",
    "..#######..",
    ".##.###.##.",
    "##...#...##",
];

/// The twin's right core: the port on the other side — 9x14 art px.
#[rustfmt::skip]
const ROCKET_TWIN_R: &[&str] = &[
    ".....#.....",
    "....###....",
    "...#####...",
    "..#######..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "........#..",
    "..#.....#..",
    "..#######..",
    ".##.###.##.",
    "##...#...##",
];

/// The mug's vehicle: twelve rows of tank, and a handle — 11x20 art px.
#[rustfmt::skip]
const ROCKET_MUG: &[&str] = &[
    "......#......",
    ".....###.....",
    "...#######...",
    "..#########..",
    "..#.......#..",
    "..#.......#..",
    "..#.......#..",
    "..#.......#..",
    "..#.......#..",
    "..#.......#..",
    "..#.......#..",
    "..#.......#..",
    "..#.......#..",
    "..#.......#..",
    "..#.......#..",
    "..#########..",
    ".##.#####.##.",
    "##...###...##",
];

/// The tall glass's: needle-nosed, fifteen rows of tank — 9x23 art px.
#[rustfmt::skip]
const ROCKET_TALL: &[&str] = &[
    ".....#.....",
    "...#####...",
    "..#######..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#.....#..",
    "..#######..",
    ".##.###.##.",
    "##...#...##",
];

/// The carafe's: the heavy, fourteen rows of a wider tank — 13x23 art px.
#[rustfmt::skip]
const ROCKET_HEAVY: &[&str] = &[
    "......###......",
    "....#######....",
    "..###########..",
    "..###########..",
    "..#.........#..",
    "..#.........#..",
    "..#.........#..",
    "..#.........#..",
    "..#.........#..",
    "..#.........#..",
    "..#.........#..",
    "..#.........#..",
    "..#.........#..",
    "..#.........#..",
    "..#.........#..",
    "..###########..",
    ".##..#####..##.",
    "##....###....##",
];

/// The mug's and the heavy's ring handle — 4x5 art px.
#[rustfmt::skip]
const HANDLE_RING: &[&str] = &[
    ".##.",
    "#..#",
    "#..#",
    "#..#",
    ".##.",
];

/// The demitasse's handle, hung on its flank — 3x5 art px.
#[rustfmt::skip]
const HANDLE_TINY: &[&str] = &[
    "###",
    "..#",
    "..#",
    "..#",
    "###",
];

/// A sprig taped to the tall one's flank — 3x2 art px.
#[rustfmt::skip]
const SPRIG: &[&str] = &[
    ".##",
    "##.",
];

/// The plume under a vehicle that has flown, first frame — 5x3 art px.
#[rustfmt::skip]
const PLUME_A: &[&str] = &[
    "..###..",
    ".#####.",
    "#######",
    ".#.#.#.",
    "#.#.#.#",
];

/// The plume, second frame — 5x3 art px.
#[rustfmt::skip]
const PLUME_B: &[&str] = &[
    "..###..",
    ".#####.",
    "#######",
    "#.#.#.#",
    ".#.#.#.",
];

/// Boil-off curling off a chilled-down vehicle, first frame — 3x3 art px.
#[rustfmt::skip]
const VENT_A: &[&str] = &[
    ".#.",
    "#..",
    ".#.",
];

/// Boil-off, second frame — 3x3 art px.
#[rustfmt::skip]
const VENT_B: &[&str] = &[
    ".#.",
    "..#",
    ".#.",
];

/// Smoke rolling off the deck, first frame — 6x2 art px.
#[rustfmt::skip]
const SMOKE_A: &[&str] = &[
    ".##.##.",
    "##.####",
    "#######",
];

/// Smoke rolling off the deck, second frame — 6x2 art px.
#[rustfmt::skip]
const SMOKE_B: &[&str] = &[
    "##.##..",
    "####.##",
    "#######",
];

/// The blockhouse: a low washed dome with a slit to watch through — 11x5 art
/// px.
#[rustfmt::skip]
const BLOCK: &[&str] = &[
    "...#####...",
    ".##.....##.",
    "#.........#",
    "#.#####...#",
    "###########",
];

/// The dish on its mast, looking up the way everything else here does — 5x2
/// art px.
#[rustfmt::skip]
const DISH: &[&str] = &[
    "#...#",
    ".###.",
];

/// The same dish, tipped over to follow something that has left the pad. The
/// one job the far end of the deck has, and it only has it for one phase — 5x2
/// art px.
#[rustfmt::skip]
const DISH_UP: &[&str] = &[
    "##...",
    "#.#..",
];

/// Where the four beans sit, relative to the hopper.
#[rustfmt::skip]
const BEAN_POS: [(i32, i32); 4] = [
    (1, 1), (4, 1), (2, 2), (5, 2),
];

/// How far a bean is lifted on each of the four beats.
const BEAN_BOUNCE: [i32; 4] = [0, -1, -1, 0];

#[cfg(test)]
mod tests {
    use coffee_core::brew::Phase;

    use embedded_graphics::prelude::*;
    use embedded_graphics::primitives::Rectangle;

    use super::super::check::{dimensions, frame, is_solid, stage};
    use super::super::harness::Recorder;
    use super::super::{ART_H, ART_W, SCALE};
    use super::*;

    /// Every phase, in the order the pad walks them.
    const PHASES: [Phase; 4] = [
        Phase::Grinding,
        Phase::Heating,
        Phase::Pouring,
        Phase::Finishing,
    ];

    #[test]
    fn every_sprite_is_the_rectangle_it_was_drawn_as() {
        for (name, sprite, width, height) in [
            ("HOPPER", HOPPER, 9, 6),
            ("BEAN", BEAN, 2, 1),
            ("GRINDER_BOX", GRINDER_BOX, 9, 9),
            ("BURR_A", BURR_A, 7, 5),
            ("BURR_B", BURR_B, 7, 5),
            ("SPHERE", SPHERE, 13, 11),
            ("FLAME_A", FLAME_A, 5, 2),
            ("FLAME_B", FLAME_B, 5, 2),
            ("TOWER", TOWER, 9, 20),
            ("CRATE", CRATE, 3, 3),
            ("STAR_A", STAR_A, 3, 3),
            ("STAR_B", STAR_B, 3, 3),
            ("MOON", MOON, 15, 15),
            ("BLOCK", BLOCK, 11, 5),
            ("DISH", DISH, 5, 2),
            ("DISH_UP", DISH_UP, 5, 2),
            ("DOT", DOT, 1, 1),
            ("ROCKET_SHORT", ROCKET_SHORT, 11, 14),
            ("ROCKET_TWIN_L", ROCKET_TWIN_L, 11, 14),
            ("ROCKET_TWIN_R", ROCKET_TWIN_R, 11, 14),
            ("ROCKET_MUG", ROCKET_MUG, 13, 18),
            ("ROCKET_TALL", ROCKET_TALL, 11, 18),
            ("ROCKET_HEAVY", ROCKET_HEAVY, 15, 18),
            ("HANDLE_RING", HANDLE_RING, 4, 5),
            ("HANDLE_TINY", HANDLE_TINY, 3, 5),
            ("SPRIG", SPRIG, 3, 2),
            ("PLUME_A", PLUME_A, 7, 5),
            ("PLUME_B", PLUME_B, 7, 5),
            ("VENT_A", VENT_A, 3, 3),
            ("VENT_B", VENT_B, 3, 3),
            ("SMOKE_A", SMOKE_A, 7, 3),
            ("SMOKE_B", SMOKE_B, 7, 3),
        ] {
            dimensions(name, sprite, width, height);
        }
    }

    /// Every sprite in the scene, so a new one cannot be added without the
    /// wash rule below getting a look at it.
    const SPRITES: [(&str, &[&str]); 32] = [
        ("HOPPER", HOPPER),
        ("BEAN", BEAN),
        ("GRINDER_BOX", GRINDER_BOX),
        ("BURR_A", BURR_A),
        ("BURR_B", BURR_B),
        ("SPHERE", SPHERE),
        ("FLAME_A", FLAME_A),
        ("FLAME_B", FLAME_B),
        ("TOWER", TOWER),
        ("CRATE", CRATE),
        ("STAR_A", STAR_A),
        ("STAR_B", STAR_B),
        ("MOON", MOON),
        ("DOT", DOT),
        ("ROCKET_SHORT", ROCKET_SHORT),
        ("ROCKET_TWIN_L", ROCKET_TWIN_L),
        ("ROCKET_TWIN_R", ROCKET_TWIN_R),
        ("ROCKET_MUG", ROCKET_MUG),
        ("ROCKET_TALL", ROCKET_TALL),
        ("ROCKET_HEAVY", ROCKET_HEAVY),
        ("HANDLE_RING", HANDLE_RING),
        ("HANDLE_TINY", HANDLE_TINY),
        ("SPRIG", SPRIG),
        ("PLUME_A", PLUME_A),
        ("PLUME_B", PLUME_B),
        ("VENT_A", VENT_A),
        ("VENT_B", VENT_B),
        ("SMOKE_A", SMOKE_A),
        ("SMOKE_B", SMOKE_B),
        ("BLOCK", BLOCK),
        ("DISH", DISH),
        ("DISH_UP", DISH_UP),
    ];

    /// A draw target that counts ink per art-pixel block.
    ///
    /// What it exists to answer is the one question a pixel count cannot: is
    /// anything on this stage a *half-tone*. A solid mark fills its whole 4x4
    /// block; a wash fills exactly half of one. So a block that is neither
    /// empty nor full is a washed block, and counting those counts the greys.
    struct Blocks {
        origin: Point,
        counts: [u8; (ART_W * ART_H) as usize],
    }

    impl Blocks {
        fn new() -> Self {
            Self {
                origin: stage().top_left,
                counts: [0; (ART_W * ART_H) as usize],
            }
        }

        /// How many art pixels came out grey.
        fn washed(&self) -> usize {
            self.counts
                .iter()
                .filter(|&&count| count > 0 && count < (SCALE * SCALE) as u8)
                .count()
        }
    }

    impl Dimensions for Blocks {
        fn bounding_box(&self) -> Rectangle {
            frame()
        }
    }

    impl DrawTarget for Blocks {
        type Color = embedded_graphics::pixelcolor::BinaryColor;
        type Error = core::convert::Infallible;

        fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
        where
            I: IntoIterator<Item = Pixel<Self::Color>>,
        {
            for Pixel(point, _) in pixels {
                let x = (point.x - self.origin.x) / SCALE;
                let y = (point.y - self.origin.y) / SCALE;
                assert!((0..ART_W).contains(&x) && (0..ART_H).contains(&y));
                self.counts[usize::try_from(y * ART_W + x).unwrap()] += 1;
            }
            Ok(())
        }
    }

    #[test]
    fn the_coffee_is_the_only_wash_on_the_stage() {
        // The gallery's rule, as a test rather than a paragraph: one half-tone
        // field per stage, and it is the drink — so the eye lands on the gauge
        // instead of choosing between three greys of identical texture.
        //
        // Two halves. Every sprite is solid, which is where a decorative wash
        // would be written; and the *drawn stage* has grey art pixels only
        // where the coffee is, counted exactly.
        for (name, sprite) in SPRITES {
            is_solid(name, sprite);
        }

        for vessel in Vessel::ALL {
            for phase in PHASES {
                for beat in 0..4u32 {
                    let mut empty = Blocks::new();
                    draw(&mut empty, stage(), phase, beat, vessel, Fill::default());
                    assert_eq!(
                        empty.washed(),
                        0,
                        "{vessel:?} {phase:?} beat {beat}: a grey that is not coffee"
                    );

                    // And with the tank full, the grey is exactly the coffee
                    // under its meniscus — one row less than the fill, over
                    // however many columns that vehicle's tank is wide, once
                    // per core.
                    let (left, right) = rockets(vessel);
                    let cores = 1 + usize::from(right.is_some());
                    let body = usize::from(left.units - 1) * usize::try_from(left.fill_w).unwrap();
                    let mut full = Blocks::new();
                    draw(
                        &mut full,
                        stage(),
                        phase,
                        beat,
                        vessel,
                        Fill {
                            progress: PROGRESS_UNITS,
                            volume: volume_units(vessel),
                        },
                    );
                    assert_eq!(
                        full.washed(),
                        cores * body,
                        "{vessel:?} {phase:?} beat {beat}: the grey is not the coffee"
                    );
                }
            }
        }
    }

    #[test]
    fn nothing_that_changes_between_beats_is_washed() {
        // The ghosting rule. Everything this scene swaps for another between
        // beats, walks across the stage, or lifts three rows off the deck at
        // the celebration — the vehicles are on the list because they move,
        // even though they only move once.
        for (name, sprite) in [
            ("BEAN", BEAN),
            ("BURR_A", BURR_A),
            ("BURR_B", BURR_B),
            ("FLAME_A", FLAME_A),
            ("FLAME_B", FLAME_B),
            ("CRATE", CRATE),
            ("STAR_A", STAR_A),
            ("STAR_B", STAR_B),
            ("DOT", DOT),
            ("PLUME_A", PLUME_A),
            ("PLUME_B", PLUME_B),
            ("VENT_A", VENT_A),
            ("VENT_B", VENT_B),
            ("SMOKE_A", SMOKE_A),
            ("SMOKE_B", SMOKE_B),
            ("ROCKET_SHORT", ROCKET_SHORT),
            ("ROCKET_TWIN_L", ROCKET_TWIN_L),
            ("ROCKET_TWIN_R", ROCKET_TWIN_R),
            ("ROCKET_MUG", ROCKET_MUG),
            ("ROCKET_TALL", ROCKET_TALL),
            ("ROCKET_HEAVY", ROCKET_HEAVY),
            ("HANDLE_RING", HANDLE_RING),
            ("HANDLE_TINY", HANDLE_TINY),
            ("SPRIG", SPRIG),
        ] {
            is_solid(name, sprite);
        }
    }

    #[test]
    fn every_vehicle_stands_where_the_hose_reaches() {
        for vessel in Vessel::ALL {
            let (left, right) = rockets(vessel);
            let name = vessel.name();
            assert_eq!(left.x, ROCKET_X, "{name}: not where the hose reaches");
            for rocket in [Some(left), right].into_iter().flatten() {
                let rows = i32::try_from(rocket.grid.len()).unwrap();
                assert_eq!(rocket.y + rows - 1, BASE_Y, "{name}: not on the deck");
                // A full tank's meniscus is the first row inside the body,
                // with the shoulder directly over it — which is the claim
                // `units` makes, checked against the grid that has to honour
                // it rather than restated as a second number.
                let inside =
                    usize::try_from(rocket.surface(i32::from(rocket.units), 0) - rocket.y).unwrap();
                let column = usize::try_from(rocket.fill_x - rocket.x).unwrap();
                assert_eq!(
                    rocket.grid[inside].as_bytes()[column],
                    b'.',
                    "{name}: the top of the fill is not inside the body"
                );
                assert_eq!(
                    rocket.grid[inside - 1].as_bytes()[column],
                    b'#',
                    "{name}: no shoulder over a full tank"
                );
                // And it is walled on both sides: the coffee runs wall to wall.
                let interior = rocket.grid[inside].as_bytes();
                assert_eq!(
                    interior[column - 1],
                    b'#',
                    "{name}: no wall left of the fill"
                );
                let beyond = usize::try_from(rocket.fill_x + rocket.fill_w - rocket.x).unwrap();
                assert_eq!(interior[beyond], b'#', "{name}: no wall right of the fill");
                // The tank floor is the same line in every vehicle, so a phase
                // change never moves the level a reader is tracking.
                let floor = usize::try_from(FILL_BOT + 1 - rocket.y).unwrap();
                assert_eq!(
                    rocket.grid[floor].as_bytes()[column],
                    b'#',
                    "{name}: no floor under the coffee"
                );
                // Nothing may be so tall that flying takes it off the stage.
                assert!(rocket.y >= RISE, "{name}: flies off the top");
                // The deck beyond the pad belongs to the blockhouse.
                assert!(
                    rocket.x + rocket.width() < BLOCK_X,
                    "{name}: stands in the blockhouse"
                );
            }
        }
    }

    #[test]
    fn the_crossfeed_joins_the_twins_two_cores() {
        let (left, right) = rockets(Vessel::Twin);
        let right = right.expect("the twin is two cores");
        // Wall to wall: a bore and its two fittings, so the pair reads as
        // one vehicle with a waist rather than two that happen to agree.
        assert_eq!(left.fill_x + left.fill_w + 1, CROSSFEED_X);
        assert_eq!(CROSSFEED_X + 3, right.fill_x - 1);
        let row = usize::try_from(CROSSFEED_Y - left.y).unwrap();
        let out = usize::try_from(left.fill_x + left.fill_w - left.x).unwrap();
        assert_eq!(
            left.grid[row].as_bytes()[out],
            b'.',
            "no port out of the left core"
        );
        let into = usize::try_from(right.fill_x - 1 - right.x).unwrap();
        assert_eq!(
            right.grid[row].as_bytes()[into],
            b'.',
            "no port into the right core"
        );
        // Low enough to be under the coffee for all but the first row of it.
        assert!(left.surface(2, 0) <= CROSSFEED_Y);
    }

    #[test]
    fn the_arm_meets_the_wall_it_is_pointed_at() {
        // The bore's last cell is the column the grid starts on, which in
        // every vehicle is the transparent margin outside its left wall — so
        // the hose ends *against* the tank rather than inside it or short of
        // it.
        for vessel in Vessel::ALL {
            let rocket = rockets(vessel).0;
            let name = vessel.name();
            let row = usize::try_from(ARM_Y - rocket.y).unwrap();
            let last = usize::try_from(ARM_X1 - rocket.x).unwrap();
            assert_eq!(
                rocket.grid[row].as_bytes()[last],
                b'.',
                "{name}: the arm lands on the body"
            );
            assert_eq!(
                rocket.grid[row].as_bytes()[last + 1],
                b'#',
                "{name}: no wall for the arm to meet"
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
    fn a_fill_beyond_the_vehicle_is_clamped_rather_than_spilt() {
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
                    progress: PROGRESS_UNITS,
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
    fn each_lamp_is_one_more_light_on_the_ladder() {
        // Nothing else in the heating scene moves with `progress`, so each
        // extra lamp is exactly one bar of ink in place of one pip.
        let cell = u32::try_from(SCALE * SCALE).unwrap();
        let step = cell * u32::try_from((LAMP_W - 1) * LAMP_H).unwrap();
        let mut last = None;
        for progress in 0..=PROGRESS_UNITS {
            let mut target = Recorder::new(frame());
            draw(
                &mut target,
                stage(),
                Phase::Heating,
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
                    previous + step,
                    "lamp {progress} is not one light"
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

    #[test]
    fn liftoff_is_the_whole_vehicle_moved_by_exactly_one_step() {
        // The celebration is a step, not an animation: a flying vehicle is its
        // standing self `RISE` rows up on every beat of it, which is what lets
        // the coffee inside it stay washed while it moves.
        for vessel in Vessel::ALL {
            let (left, right) = rockets(vessel);
            for rocket in [Some(left), right].into_iter().flatten() {
                for rows in 1..=i32::from(rocket.units) {
                    assert_eq!(
                        rocket.surface(rows, RISE),
                        rocket.surface(rows, 0) - RISE,
                        "{vessel:?}"
                    );
                }
                assert!(rocket.y >= RISE, "{vessel:?} flies off the top");
            }
        }
        // The plume lights at the nozzle of a risen vehicle and stops short
        // of the deck; the smoke picks up from there and runs to the deck
        // line. The clear rows between the two are what altitude looks like,
        // and they are why eight rows reads as a launch where three read as a
        // fire.
        assert_eq!(PLUME_Y, BASE_Y - RISE + 1, "the plume misses the nozzle");
        assert_eq!(
            PLUME_Y + i32::try_from(PLUME_A.len()).unwrap(),
            SMOKE_Y,
            "the plume and the smoke do not meet"
        );
        assert_eq!(
            SMOKE_Y + i32::try_from(SMOKE_A.len()).unwrap(),
            PAD_Y,
            "the smoke does not reach the deck"
        );
    }
}
