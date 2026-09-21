//! The brewing stage's pixel-art scenes: sprite data, one blitter, and the
//! per-phase arrangements each scene draws.
//!
//! # Why art pixels
//!
//! A scene gets 480x112 of 1-bit e-paper — the top of the brewing screen's
//! stage (see [`super::STAGE_W`] and friends), the rest of which is the two-line
//! caption underneath — and is watched for half a minute from across a kitchen.
//! What reads at that size and that depth is not a finely stroked illustration
//! — the panel has no greys to anti-alias with and a DU refresh has no patience
//! for hairlines — but a coarse bitmap: every *edge* a whole 4x4 block, nothing
//! thinner, nothing that can dither away. So each scene is authored on a
//! **120x28 grid of art pixels**, which at [`SCALE`] 4 is exactly that band,
//! and every visible mark is a sprite through [`Canvas::blit`], a solid run
//! through [`Canvas::fill`] or a shaded one through [`Canvas::wash`] — nothing
//! else in a scene touches the target.
//!
//! The one thing drawn finer than a block is the pseudo-grey those last two can
//! paint an *inside* with, and it is not a shape: the mark it shades still has
//! whole-block edges, which is why it survives the panel it would otherwise
//! have dithered away on. See below.
//!
//! A sprite is `&[&str]`, one string per row, in a five-character alphabet:
//!
//! | char | meaning |
//! |---|---|
//! | `#` | [`Tone::Ink`] |
//! | `o` | [`Tone::Paper`] — a *forced* white that punches out whatever it lands on |
//! | `.` | transparent: the target keeps what it had |
//! | `+` | a half wash: ink on every other *device* pixel |
//! | `-` | a quarter wash: ink on one device pixel in four |
//!
//! The `o` is what makes the scenes composable at all. Clawd's claws overlap
//! his shell and the kettle overlaps his grip; each sprite carries its own
//! white interior, so a later blit occludes an earlier one instead of
//! showing through it, and there is never a need to erase first.
//!
//! # The two washes are the only greys there are
//!
//! The stage animates through 1-bit DU refreshes, so [`Tone::Faint`] and
//! [`Tone::Muted`] are not available to it — a scene has black, white, and
//! whatever it can talk a reader into. `+` and `-` are that: a checker fine
//! enough that at the panel's ~150 DPI, from where a kitchen is watched, a
//! field of it reads as a tone rather than as a pattern. They exist so a large
//! flat area can be *shaded* — coffee under a meniscus, the inside of a box —
//! without the area going solid black and swallowing the drawing round it.
//!
//! They are a paint, not a colour: see [`Canvas::blit`] for the two rules
//! about where a wash may go, both of which are load-bearing and one of which
//! is enforced by a test in each scene.
//!
//! # Nothing is composed at runtime
//!
//! The prototypes these came from built Clawd's ten poses at load time by
//! pasting a claw, a shell, an eye and some legs into a blank grid. That paste
//! happened once, in `scripts/sprite_port.mjs`, and what is committed here is
//! the *result*: ten literal 36x18 grids you can read in the source. The board
//! composes nothing — it looks a pose up and blits it.
//!
//! The arrangement logic in each scene module *is* a hand translation, and it
//! was checked the way a hand translation has to be: both prototypes and both
//! ports were rendered back into 120x28 ASCII over all four phases, all four
//! beats and three fills, and the 96 frames came out character-for-character
//! identical. What the tests below keep watching for afterwards is the
//! property that would break first — that nothing lands outside the rectangle
//! a scene was handed.
//!
//! # Who decides how full the cup is
//!
//! [`Fill`] is a count of whole units in each scene's own scale, and it is a
//! parameter rather than something a scene works out. The prototypes read a
//! percentage and rounded it themselves; here the caller does that conversion
//! ([`units_of`] is the rounding, in one place), because the caller is the only
//! one that knows whether there *is* a percentage — and [`super`]'s whole
//! design rests on never drawing a number the data did not carry.
//!
//! [`Scene`] is where that conversion is written down, once per scene, so the
//! brewing screen can pick a scene without knowing what a pipe or a mug is.
//!
//! # What the coffee is going into
//!
//! A scene draws whatever [`Vessel`] the product code asks for — an espresso
//! goes into a demitasse, two espressi into two demitasses filling together off
//! the machine's dual spout, a pot into a carafe — and the unit count is the
//! *vessel's*, not the scene's, because a seven-row cup and a thirteen-row
//! carafe are different denominators for the same percentage. That is why both
//! [`Scene::measured_fill`] and [`Scene::blind_fill`] are handed one: the
//! honesty rule is unchanged, a measured face converts its percentage and a
//! blind one takes a fixed fraction, but the *number of rows* either lands in
//! is whatever the cup on the counter actually holds.

use coffee_core::brew::{Brew, Phase};
use coffee_core::clock::Uptime;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{PrimitiveStyle, Rectangle};
use epd_ui::{Tone, ToneColor};

pub(crate) mod alchemist;
pub(crate) mod beans;
pub(crate) mod clawd;
pub(crate) mod machine;
pub(crate) mod railway;
pub(crate) mod rocket;

/// Which pixel-art scene a brew is being told through.
///
/// The gallery, as a closed set. Adding one is a module beside the others
/// plus a variant here: [`Scene::ALL`] is what [`Scene::for_brew`] chooses out
/// of and what a harness sweeps, so nothing else has to be told the gallery
/// grew.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scene {
    /// `clawd`: a crab making the coffee by hand.
    Clawd,
    /// `machine`: a cutaway of a contraption making it.
    Machine,
    /// `rocket`: a launch pad fuelling the cup that flies.
    Rocket,
    /// `beans`: a crowd of bean-people running the machine themselves.
    Beans,
    /// `railway`: a steam branch line delivering it to the terminus.
    Railway,
    /// `alchemist`: a laboratory bench transmuting beans into the elixir.
    Alchemist,
}

impl Scene {
    /// Every scene, in the order they were drawn.
    pub const ALL: [Self; 6] = [
        Self::Clawd,
        Self::Machine,
        Self::Rocket,
        Self::Beans,
        Self::Railway,
        Self::Alchemist,
    ];

    /// How many there are — the modulus [`Scene::for_brew`] picks with.
    pub const COUNT: u64 = Self::ALL.len() as u64;

    /// Which scene a brew that started at `since` is told through.
    ///
    /// The millisecond the brew was first seen on, modulo the gallery. Three
    /// properties, and they are the whole reason it is arithmetic on a
    /// timestamp rather than a counter somewhere:
    ///
    /// - **Stable for the brew.** `since` is fixed for as long as a brew
    ///   exists ([`Brew::Active`] carries it unchanged and [`Brew::Done`]
    ///   keeps it), so every frame of one coffee is the same scene — including
    ///   the celebration, and including a frame the panel redraws whole after
    ///   a hundred windowed ones.
    /// - **Different between brews.** The last digit of a millisecond clock
    ///   nobody is synchronised to is as good as a die roll, so which of the
    ///   gallery somebody gets is a small surprise per coffee.
    /// - **No stored state.** Nothing has to be persisted, seeded or reset;
    ///   the board can reboot mid-brew and land on the same scene.
    ///
    /// Indexing [`Scene::ALL`] rather than matching, so a new variant is in
    /// the rotation the moment it is in the array.
    #[must_use]
    pub const fn for_brew(since: Uptime) -> Self {
        Self::ALL[(since.as_millis() % Self::COUNT) as usize]
    }

    /// Which scene a whole [`Brew`] is told through.
    ///
    /// [`Brew::Idle`] has no start instant and is not drawn by this screen
    /// anyway (the display task leaves on the first idle sample); it lands on
    /// the first scene rather than on a panic.
    #[must_use]
    pub const fn of(brew: Brew) -> Self {
        match brew.started() {
            Some(since) => Self::for_brew(since),
            None => Self::ALL[0],
        }
    }

    /// Where this scene sits in [`Scene::ALL`].
    ///
    /// What a content hash folds in, and what a fixture picks a `since` for.
    #[must_use]
    pub const fn index(self) -> u64 {
        match self {
            Self::Clawd => 0,
            Self::Machine => 1,
            Self::Rocket => 2,
            Self::Beans => 3,
            Self::Railway => 4,
            Self::Alchemist => 5,
        }
    }

    /// A short name, for a filename or a test's failure message.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Clawd => "clawd",
            Self::Machine => "machine",
            Self::Rocket => "rocket",
            Self::Beans => "beans",
            Self::Railway => "railway",
            Self::Alchemist => "alchemist",
        }
    }

    /// Paint this scene into `area`.
    ///
    /// Static dispatch over one function per scene, all with the identical
    /// signature, which is the whole interface a scene has: no trait, no
    /// vtable, and one place where a new scene is wired in.
    pub(crate) fn draw<D>(
        self,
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
        match self {
            Self::Clawd => clawd::draw(target, area, phase, beat, vessel, fill),
            Self::Machine => machine::draw(target, area, phase, beat, vessel, fill),
            Self::Rocket => rocket::draw(target, area, phase, beat, vessel, fill),
            Self::Beans => beans::draw(target, area, phase, beat, vessel, fill),
            Self::Railway => railway::draw(target, area, phase, beat, vessel, fill),
            Self::Alchemist => alchemist::draw(target, area, phase, beat, vessel, fill),
        }
    }

    /// This scene's fill for a brew that carries a percentage.
    ///
    /// The per-scene half of [`units_of`]: each scene publishes what its units
    /// are — for `volume`, by way of whichever [`Vessel`] is on the counter —
    /// and this is the only place a percentage meets them. Clawd reads
    /// [`Fill::volume`] alone, so his progress stays zero rather than being
    /// handed a number he would ignore.
    pub(crate) const fn measured_fill(self, vessel: Vessel, percent: u8) -> Fill {
        match self {
            Self::Clawd => Fill {
                progress: 0,
                volume: units_of(percent, clawd::volume_units(vessel)),
            },
            Self::Machine => Fill {
                progress: units_of(percent, machine::PROGRESS_UNITS),
                volume: units_of(percent, machine::volume_units(vessel)),
            },
            Self::Rocket => Fill {
                progress: units_of(percent, rocket::PROGRESS_UNITS),
                volume: units_of(percent, rocket::volume_units(vessel)),
            },
            Self::Beans => Fill {
                progress: 0,
                volume: units_of(percent, beans::volume_units(vessel)),
            },
            Self::Railway => Fill {
                progress: 0,
                volume: units_of(percent, railway::volume_units(vessel)),
            },
            Self::Alchemist => Fill {
                progress: 0,
                volume: units_of(percent, alchemist::volume_units(vessel)),
            },
        }
    }

    /// This scene's fill for a brew that carries no percentage at all.
    ///
    /// **A constant for a given vessel, and required to stay one.** [`super`]'s
    /// honesty rule is that the face drawn for a brew with no PROGRESS payload
    /// must not invent the number it does not have: the cup holds the same
    /// [`BLIND_DENOMINATOR`]th of itself at the first second and at the
    /// fortieth, and the pipe's front sits where it sat. Everything that moves
    /// on that face — a crank, a flame, a dashed pour — cycles with the beat
    /// and asserts only that the board is still watching. A fill derived from
    /// the elapsed time would be a progress bar in a costume.
    ///
    /// The vessel argument is not an exception to that: it comes from the
    /// product code, which is a *fact about the brew* rather than a function of
    /// how long it has been running, and a blind brew has no product code at
    /// all (see [`super::stage_of`]) — so in practice this is the mug, a third
    /// full, every time.
    pub(crate) const fn blind_fill(self, vessel: Vessel) -> Fill {
        match self {
            Self::Clawd => Fill {
                progress: 0,
                volume: clawd::volume_units(vessel) / BLIND_DENOMINATOR,
            },
            Self::Machine => Fill {
                progress: machine::PROGRESS_UNITS / BLIND_DENOMINATOR,
                volume: machine::volume_units(vessel) / BLIND_DENOMINATOR,
            },
            Self::Rocket => Fill {
                progress: rocket::PROGRESS_UNITS / BLIND_DENOMINATOR,
                volume: rocket::volume_units(vessel) / BLIND_DENOMINATOR,
            },
            Self::Beans => Fill {
                progress: 0,
                volume: beans::volume_units(vessel) / BLIND_DENOMINATOR,
            },
            Self::Railway => Fill {
                progress: 0,
                volume: railway::volume_units(vessel) / BLIND_DENOMINATOR,
            },
            Self::Alchemist => Fill {
                progress: 0,
                volume: alchemist::volume_units(vessel) / BLIND_DENOMINATOR,
            },
        }
    }
}

/// What the coffee is running into: the cup a scene draws on its counter.
///
/// A closed set of *shapes*, not a copy of the product table. Twelve product
/// codes come off the machine and five silhouettes tell them apart at kitchen
/// distance, which is the resolution this is worth: what a reader gets from the
/// glass is "that is an espresso, not a pot", and the caption underneath spells
/// the rest out in words.
///
/// The mapping is [`vessel_of`]; each scene draws all five in its own style and
/// at its own scale, and publishes what each one holds through its
/// `volume_units`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Vessel {
    /// A small espresso cup: ristretto, espresso, doppio.
    ///
    /// The doppio is here rather than in a variant of its own on purpose. Two
    /// passes of grind-and-pour go into *one* cup, so there is nothing extra to
    /// draw — what makes a doppio look like a doppio is the data, whose
    /// per-shot percentage restarts halfway through and takes the level back
    /// down with it.
    Demitasse,
    /// Two demitasses side by side, filling together off the dual spout: the
    /// twin products, `2 Ristretti` through `2 coffee special`.
    Twin,
    /// The ordinary mug: `Coffee`, `1 coffee special`, and everything this
    /// firmware has no code for.
    Mug,
    /// A tall glass for hot water — a portion, or the green-tea one.
    TallGlass,
    /// A jug with a handle and a spout: `Pot`.
    Carafe,
}

impl Vessel {
    /// Every vessel, in the order they were drawn.
    pub const ALL: [Self; 5] = [
        Self::Demitasse,
        Self::Twin,
        Self::Mug,
        Self::TallGlass,
        Self::Carafe,
    ];

    /// A short name, for a filename or a test's failure message.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Demitasse => "demitasse",
            Self::Twin => "twin",
            Self::Mug => "mug",
            Self::TallGlass => "tall-glass",
            Self::Carafe => "carafe",
        }
    }

    /// Where this vessel sits in [`Vessel::ALL`].
    ///
    /// What each scene indexes its table of crockery with — the tables live in
    /// `static`s rather than in a `match` that builds one, so a scene picking a
    /// cup reads a pointer out of flash instead of assembling a record on a
    /// stack this crate keeps a lint on.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Demitasse => 0,
            Self::Twin => 1,
            Self::Mug => 2,
            Self::TallGlass => 3,
            Self::Carafe => 4,
        }
    }
}

/// Which vessel a product code is served in.
///
/// The codes are the EF562 table's — the same space
/// [`product_name_ef562`](jura_protocol::stats::product_name_ef562) names, and
/// the same one the dashboard's ticker counts in — so this table and that one
/// can be read side by side.
///
/// Everything unlisted, and every brew with no product code at all, gets the
/// [`Mug`](Vessel::Mug). That is the honest default twice over: a brew tracked
/// off the status bits has no idea what is being made, and a code this firmware
/// has never seen is far more likely to be some kind of coffee than to be a
/// pot of it.
#[must_use]
pub const fn vessel_of(product: Option<u8>) -> Vessel {
    match product {
        // Ristretto, Espresso, Espresso Doppio.
        Some(0x01 | 0x02 | 0x30) => Vessel::Demitasse,
        // 2 Ristretti, 2 Espressi, 2 Coffee, 2 coffee special.
        Some(0x11 | 0x12 | 0x13 | 0x3f) => Vessel::Twin,
        // Hotwater Portion, and the green-tea one.
        Some(0x0d | 0x2d) => Vessel::TallGlass,
        // Pot.
        Some(0x0c) => Vessel::Carafe,
        // Coffee, 1 coffee special, everything unnamed, and no code at all.
        _ => Vessel::Mug,
    }
}

/// How full a blind face's scene is: one [`BLIND_DENOMINATOR`]th, always.
///
/// A third. Enough coffee that the scene reads as a coffee being made rather
/// than as a machine standing idle, and far enough from both ends that nobody
/// mistakes a level that never moves for a reading. See [`Scene::blind_fill`].
const BLIND_DENOMINATOR: u16 = 3;

/// Art-pixel columns across a scene.
pub(crate) const ART_W: i32 = 120;
/// Art-pixel rows down a scene.
pub(crate) const ART_H: i32 = 28;
/// Panel pixels to an art pixel on a full-size stage: 120x28 at 4 is 480x112.
pub(crate) const SCALE: i32 = 4;

/// How full a scene is, in whole units of that scene's own scale.
///
/// Two numbers because the machine draws two progress signals — the pipe it
/// fills cell by cell and the cup it fills row by row — and they are not the
/// same quantity: one is how far the brew has got, the other is how much
/// liquid has arrived. Clawd has one mug and reads `volume` alone.
///
/// Each scene publishes what its units are (`PROGRESS_UNITS` for the pipe,
/// `volume_units` for whichever [`Vessel`] is standing on the counter);
/// [`units_of`] turns a percentage into them. Anything larger than a vessel's
/// unit count is clamped rather than drawn, so an over-eager caller cannot
/// push coffee through the side of the mug.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct Fill {
    /// How far along the brew is, in a scene's `PROGRESS_UNITS`.
    pub(crate) progress: u16,
    /// How much is in the cup, in the vessel's own rows.
    pub(crate) volume: u16,
}

/// `round(percent / 100 * units)` — the conversion the prototypes did inline.
///
/// Rounded rather than truncated so that every decile moves a 12-row mug by at
/// least one art pixel, which is the whole reason the mug has twelve rows.
pub(crate) const fn units_of(percent: u8, units: u16) -> u16 {
    let percent = if percent > 100 { 100 } else { percent };
    ((percent as u32 * units as u32 + 50) / 100) as u16
}

/// Where a scene's art pixels land on the glass, and how big they are.
///
/// One of these is built per draw from the rectangle the scene was given, and
/// every sprite position in a scene is stated in art pixels against it. Two
/// consequences worth having: a scene's source reads in the same coordinates
/// its sprites were authored in, and the stage can move or shrink without a
/// single number inside a scene changing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Canvas {
    /// Where art pixel `(0, 0)` sits in the target's own coordinates.
    origin: Point,
    /// The side of one art pixel, in target pixels. Zero when the area is too
    /// small to hold the grid at all, which draws nothing.
    ///
    /// Narrow types here and below so that the whole struct is three words.
    /// Every scene passes one of these into a dozen `#[inline(never)]`
    /// functions, and this crate denies `clippy::large_stack_frames` at
    /// 1024 bytes: four more bytes in this struct is four more in each of those
    /// frames, and two of the scenes sit within sixteen of the ceiling.
    scale: i16,
    /// Art-pixel columns this canvas clips at.
    columns: u8,
    /// Art-pixel rows this canvas clips at.
    rows: u8,
}

impl Canvas {
    /// The largest whole-pixel [`ART_W`] x [`ART_H`] grid that fits in `area`,
    /// centred in it.
    ///
    /// Whole, because a half-pixel art grid is exactly the hairline the coarse
    /// grid exists to avoid; centred, because a scene that fits with room to
    /// spare should sit in the middle of the room rather than in a corner of
    /// it. On the stage this comes out at [`SCALE`] with nothing left over.
    pub(crate) fn fit(area: Rectangle) -> Self {
        Self::fit_grid(area, ART_W, ART_H)
    }

    /// The same, for an art grid of some other shape.
    ///
    /// The brewing stage is not the only rectangle on this panel worth drawing
    /// art pixels into — [`crate::care`]'s scene gets the left of its own
    /// window — and a grid's aspect ratio decides the scale, so a canvas over a
    /// different rectangle has to be told the grid it is holding.
    ///
    /// A grid wider or taller than 255 art pixels draws nothing: the fields are
    /// narrow (see [`Canvas::scale`]) and a silent clip would be worse than an
    /// empty one.
    pub(crate) fn fit_grid(area: Rectangle, columns: i32, rows: i32) -> Self {
        let (Ok(columns), Ok(rows)) = (u8::try_from(columns), u8::try_from(rows)) else {
            return Self {
                origin: area.top_left,
                scale: 0,
                columns: 0,
                rows: 0,
            };
        };
        let width = i32::try_from(area.size.width).unwrap_or(0);
        let height = i32::try_from(area.size.height).unwrap_or(0);
        let scale = (width / i32::from(columns))
            .min(height / i32::from(rows))
            .max(0);
        let scale = i16::try_from(scale).unwrap_or(i16::MAX);
        Self {
            origin: Point::new(
                area.top_left.x + (width - i32::from(columns) * i32::from(scale)) / 2,
                area.top_left.y + (height - i32::from(rows) * i32::from(scale)) / 2,
            ),
            scale,
            columns,
            rows,
        }
    }

    /// The side of one art pixel, in target pixels.
    const fn side(self) -> i32 {
        self.scale as i32
    }

    /// The target-space rectangle the art grid occupies.
    pub(crate) fn bounds(self) -> Rectangle {
        Rectangle::new(
            self.origin,
            Size::new(
                u32::try_from(i32::from(self.columns) * self.side()).unwrap_or(0),
                u32::try_from(i32::from(self.rows) * self.side()).unwrap_or(0),
            ),
        )
    }

    /// Where art pixel `(x, y)` sits in the target's own coordinates.
    pub(crate) fn at(self, x: i32, y: i32) -> Point {
        self.origin + Point::new(x * self.side(), y * self.side())
    }

    /// Paint `grid` with its top-left art pixel at `(x, y)`, clipped to the
    /// grid.
    ///
    /// Clipped the way the prototypes clipped — per art pixel, against the
    /// 120x28 canvas — rather than by refusing the whole sprite: a bean that
    /// hops half off the top of the scene should lose its top row, not vanish.
    ///
    /// # Where a wash may go
    ///
    /// `+` and `-` ([`Wash`]) are resolved at *device* resolution — a `+` cell
    /// at [`SCALE`] 4 is eight of its sixteen panel pixels, not a lighter
    /// square — and two rules govern them. Neither is a matter of taste.
    ///
    /// **Only large, still fills.** Never a one-pixel feature, never an
    /// outline, and never anything that is swapped or moved between beats. Two
    /// reasons, and they compound. A wash on a mark that is only a cell or two
    /// across is not a tone, it is a mark with holes in it — at 25% a single
    /// `-` cell is four lit panel pixels, which reads as dirt. And the stage
    /// repaints through DU, which drives pixels between the two rails without
    /// clearing what was there: a fine pattern that lands on different pixels
    /// each second accumulates exactly the residue the firmware's every-40th
    /// full refresh (`WINDOWS_PER_FULL`, in `firmware/src/display.rs`) exists
    /// to flush, and it accumulates it fastest at the highest spatial frequency
    /// on the screen. Steam, flames, beans, confetti, gears, cranks, drips and
    /// the pipe's advancing front are therefore solid, always — and each
    /// scene's tests assert exactly that over the sprites it swaps.
    ///
    /// **The pattern is anchored to the target, not to the cell.** [`Wash`]
    /// keys off the parity of a device pixel's own coordinates, so abutting
    /// washed cells continue one another's checker instead of restarting it —
    /// no seams along cell boundaries, and no beat frequency between the
    /// pattern's period and the art grid's. The stage's window sits at an even
    /// offset from the frame's origin
    /// ([`STAGE_Y`](crate::brewing::STAGE_Y) is a multiple of 8), so a scene
    /// painted through the partial window lands on the same pixels as the same
    /// scene painted whole; `coffee-preview`'s render suite asserts that
    /// equality frame by frame.
    pub(crate) fn blit<D>(self, target: &mut D, grid: &[&str], x: i32, y: i32)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        cells(target, grid, self.at(x, y), self.side(), Some(self.bounds()));
    }

    /// Wash `w` by `h` art pixels from `(x, y)` at half density, clipped to
    /// the grid.
    ///
    /// [`Canvas::fill`]'s grey twin, and it exists because the thing most
    /// worth shading in these scenes — the coffee — is a rectangle whose
    /// height is a number rather than a shape in a sprite. Everything
    /// [`Canvas::blit`] says about where a wash may go applies here word for
    /// word.
    #[inline(never)]
    pub(crate) fn wash<D>(self, target: &mut D, x: i32, y: i32, w: i32, h: i32)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(i32::from(self.columns));
        let y1 = (y + h).min(i32::from(self.rows));
        if x1 <= x0 || y1 <= y0 || self.scale <= 0 {
            return;
        }
        dither(
            target,
            Rectangle::new(
                self.at(x0, y0),
                Size::new(
                    u32::try_from((x1 - x0) * self.side()).unwrap_or(0),
                    u32::try_from((y1 - y0) * self.side()).unwrap_or(0),
                ),
            ),
            Wash::Half,
        );
    }

    /// Fill `w` by `h` art pixels of [`Tone::Ink`] from `(x, y)`, clipped to
    /// the grid.
    ///
    /// The prototypes' `fillBlock()`, which built a sprite of `#` rows and blit
    /// it. Here it is one rectangle: same pixels, one draw call, and no grid to
    /// build on a stack this crate keeps a lint on.
    #[inline(never)]
    pub(crate) fn fill<D>(self, target: &mut D, x: i32, y: i32, w: i32, h: i32)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        self.fill_tone(target, x, y, w, h, Tone::Ink);
    }

    /// [`Canvas::fill`] in a tone the caller picks.
    ///
    /// A scene drawn on an inked ground ([`crate::care`]'s) makes its marks in
    /// [`Tone::Paper`], so the one tone [`Canvas::fill`] can paint is the one
    /// tone it cannot see.
    #[inline(never)]
    pub(crate) fn fill_tone<D>(
        self,
        target: &mut D,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        tone: Tone,
    ) where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(i32::from(self.columns));
        let y1 = (y + h).min(i32::from(self.rows));
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let _ = Rectangle::new(
            self.at(x0, y0),
            Size::new(
                u32::try_from((x1 - x0) * self.side()).unwrap_or(0),
                u32::try_from((y1 - y0) * self.side()).unwrap_or(0),
            ),
        )
        .into_styled(PrimitiveStyle::with_fill(tone.color()))
        .draw(target);
    }
}

/// What one character of a sprite paints: a flat tone, or a pseudo-grey.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Paint {
    /// `#` and `o`: the whole cell, one colour.
    Flat(Tone),
    /// `+` and `-`: a pattern resolved below the cell.
    Wash(Wash),
}

/// A pseudo-grey: which of a cell's device pixels take ink.
///
/// Two densities, because two is what the scenes turned out to need and every
/// extra one is another pattern a reader has to tell apart from a texture. See
/// [`Canvas::blit`] for the rules about where either may be used.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Wash {
    /// Every other device pixel — a 50% checker, the darker of the two.
    Half,
    /// One device pixel in every 2x2 — 25%, a speckle rather than a tone.
    Quarter,
}

impl Wash {
    /// Whether the device pixel at `at` takes ink.
    ///
    /// Keyed on `at`'s own parity — the *target's* coordinates, not the cell's
    /// — which is the anchoring rule in [`Canvas::blit`] expressed as one
    /// expression: neighbouring washed cells continue the same lattice, so a
    /// field of them has no seams and no beat against the art grid.
    const fn inked(self, at: Point) -> bool {
        match self {
            Self::Half => (at.x + at.y) % 2 == 0,
            Self::Quarter => at.x % 2 == 0 && at.y % 2 == 0,
        }
    }
}

/// Ink the device pixels of `area` that `wash` calls for, leaving the rest.
///
/// A tint rather than a fill: the pixels the pattern skips keep whatever they
/// had, exactly as a `.` does, so a wash shades what is under it instead of
/// punching a hole in it. Per pixel rather than per run, which is the honest
/// cost of resolving the pattern below the art grid — paid on a host renderer
/// and on a path the board walks once a second.
#[inline(never)]
fn dither<D>(target: &mut D, area: Rectangle, wash: Wash)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let Some(far) = area.bottom_right() else {
        return;
    };
    let ink = Tone::Ink.color();
    let near = area.top_left;
    let _ = target.draw_iter((near.y..=far.y).flat_map(move |y| {
        (near.x..=far.x).filter_map(move |x| {
            let at = Point::new(x, y);
            wash.inked(at).then_some(Pixel(at, ink))
        })
    }));
}

/// The blitter: one square per non-transparent character, in the idiom the
/// rest of this crate draws its own marks with.
///
/// `at` is in the target's own coordinates and `keep`, when given, drops every
/// art pixel whose block is not wholly inside it. Scenes never call this
/// directly — [`Canvas::blit`] is how they reach it, in the art-grid
/// coordinates their sprites were placed in.
#[inline(never)]
fn cells<D>(target: &mut D, grid: &[&str], at: Point, scale: i32, keep: Option<Rectangle>)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    if scale <= 0 {
        return;
    }
    let size = Size::new(
        u32::try_from(scale).unwrap_or(0),
        u32::try_from(scale).unwrap_or(0),
    );
    for (row, line) in grid.iter().enumerate() {
        let y = at.y + i32::try_from(row).unwrap_or(0) * scale;
        for (column, ch) in line.chars().enumerate() {
            // A cell is either one flat tone or one of the two washes; `.` and
            // anything else is left alone.
            let paint = match ch {
                '#' => Paint::Flat(Tone::Ink),
                'o' => Paint::Flat(Tone::Paper),
                '+' => Paint::Wash(Wash::Half),
                '-' => Paint::Wash(Wash::Quarter),
                _ => continue,
            };
            let corner = Point::new(at.x + i32::try_from(column).unwrap_or(0) * scale, y);
            let far = corner + Point::new(scale - 1, scale - 1);
            if keep.is_some_and(|keep| !keep.contains(corner) || !keep.contains(far)) {
                continue;
            }
            match paint {
                Paint::Flat(tone) => {
                    let _ = Rectangle::new(corner, size)
                        .into_styled(PrimitiveStyle::with_fill(tone.color()))
                        .draw(target);
                }
                Paint::Wash(wash) => dither(target, Rectangle::new(corner, size), wash),
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod harness {
    //! What the scene tests draw into.
    //!
    //! `embedded_graphics`' own `MockDisplay` caps out at 64x64 and panics
    //! rather than reports when a draw leaves it, which is the wrong shape for
    //! the question these tests ask — "does a 480x112 scene ever put a pixel
    //! outside the rectangle it was handed" wants the pixels *counted*, over a
    //! target big enough that escaping is possible in the first place.

    use embedded_graphics::pixelcolor::BinaryColor;
    use embedded_graphics::prelude::*;
    use embedded_graphics::primitives::Rectangle;

    /// A draw target that keeps no pixels, only the box they landed in.
    pub(crate) struct Recorder {
        frame: Rectangle,
        drawn: u32,
        min: Point,
        max: Point,
    }

    impl Recorder {
        /// A recorder over `frame`, which should be comfortably larger than
        /// the area under test so that a scene has somewhere to escape *to*.
        pub(crate) fn new(frame: Rectangle) -> Self {
            Self {
                frame,
                drawn: 0,
                min: Point::new(i32::MAX, i32::MAX),
                max: Point::new(i32::MIN, i32::MIN),
            }
        }

        /// How many pixels were drawn, counting overdraw.
        pub(crate) fn drawn(&self) -> u32 {
            self.drawn
        }

        /// The smallest rectangle covering everything drawn, or `None` if
        /// nothing was.
        pub(crate) fn touched(&self) -> Option<Rectangle> {
            (self.drawn > 0).then(|| Rectangle::with_corners(self.min, self.max))
        }

        /// Whether everything drawn landed inside `area`.
        pub(crate) fn stayed_within(&self, area: Rectangle) -> bool {
            self.touched().is_none_or(|touched| {
                area.contains(touched.top_left)
                    && area.contains(touched.bottom_right().unwrap_or(touched.top_left))
            })
        }
    }

    impl Dimensions for Recorder {
        fn bounding_box(&self) -> Rectangle {
            self.frame
        }
    }

    impl DrawTarget for Recorder {
        type Color = BinaryColor;
        type Error = core::convert::Infallible;

        fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
        where
            I: IntoIterator<Item = Pixel<Self::Color>>,
        {
            for Pixel(point, _) in pixels {
                self.drawn += 1;
                self.min = Point::new(self.min.x.min(point.x), self.min.y.min(point.y));
                self.max = Point::new(self.max.x.max(point.x), self.max.y.max(point.y));
            }
            Ok(())
        }
    }
}

#[cfg(test)]
pub(crate) mod check {
    //! Assertions the scene modules share.

    use embedded_graphics::prelude::*;
    use embedded_graphics::primitives::Rectangle;

    /// The frame a scene is tested against: a whole panel, so that a scene
    /// escaping its stage has room to be seen doing it.
    pub(crate) fn frame() -> Rectangle {
        Rectangle::new(Point::zero(), Size::new(480, 280))
    }

    /// The rectangle a scene is actually handed, in that frame.
    ///
    /// Not the whole of [`crate::brewing`]'s stage: the band at the top of it
    /// that the screen keeps for the picture, the rest being the caption's,
    /// which is what
    /// [`crate::brewing::draw_stage`] passes and therefore the only rectangle
    /// a test asking "does anything escape" should be asking about.
    pub(crate) fn stage() -> Rectangle {
        Rectangle::new(
            Point::new(0, i32::from(crate::brewing::STAGE_Y)),
            Size::new(
                u32::from(crate::brewing::STAGE_W),
                u32::try_from(crate::brewing::SCENE_H).unwrap_or(0),
            ),
        )
    }

    /// Assert `grid` is a rectangle of the expected size in the expected
    /// alphabet, and hand back its dimensions.
    pub(crate) fn dimensions(name: &str, grid: &[&str], width: usize, height: usize) {
        assert!(!grid.is_empty(), "{name}: empty sprite");
        assert_eq!(grid.len(), height, "{name}: wrong row count");
        for (index, row) in grid.iter().enumerate() {
            assert_eq!(row.len(), width, "{name}: row {index} is the wrong width");
            for ch in row.chars() {
                assert!(
                    matches!(ch, '#' | 'o' | '.' | '+' | '-'),
                    "{name}: row {index} has {ch:?}, which is not one of \
                     '#', 'o', '.', '+', '-'"
                );
            }
        }
    }

    /// Assert `grid` is solid — no `+`, no `-`.
    ///
    /// The ghosting rule from [`super::Canvas::blit`], as a test rather than a
    /// paragraph. Each scene passes it every sprite it *swaps* between beats:
    /// a wash is a checker at the panel's own pitch, and a checker that lands
    /// on different pixels each second is the fastest way there is to build up
    /// DU residue on a stage that only gets a full refresh every fortieth
    /// tick. Adding a beat-swapped sprite and forgetting to list it here is
    /// the mistake this cannot catch; adding a wash to one that is listed is
    /// the mistake it catches every time.
    pub(crate) fn is_solid(name: &str, grid: &[&str]) {
        for (index, row) in grid.iter().enumerate() {
            for ch in row.chars() {
                assert!(
                    !matches!(ch, '+' | '-'),
                    "{name}: row {index} has a {ch:?} wash, but {name} is swapped \
                     between beats — see `Canvas::blit`"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use embedded_graphics::mock_display::MockDisplay;
    use embedded_graphics::pixelcolor::BinaryColor;
    use embedded_graphics::prelude::*;
    use embedded_graphics::primitives::Rectangle;

    use super::harness::Recorder;
    use super::{ART_H, ART_W, Canvas, Fill, SCALE, Scene, Vessel, cells, units_of, vessel_of};

    /// [`cells`] with nothing clipped, which is what the free blitter was
    /// before every scene went through a [`Canvas`].
    fn blit<D>(target: &mut D, grid: &[&str], at: Point, scale: i32)
    where
        D: DrawTarget,
        D::Color: epd_ui::ToneColor,
    {
        cells(target, grid, at, scale, None);
    }

    /// A 3x2 sprite with one of each character.
    const SAMPLE: &[&str] = &["#o.", ".o#"];

    #[test]
    fn the_stage_holds_the_grid_exactly() {
        let stage = super::check::stage();
        let canvas = Canvas::fit(stage);
        assert_eq!(canvas.at(0, 0), stage.top_left);
        assert_eq!(canvas.bounds(), stage);
        assert_eq!(canvas.at(1, 1), stage.top_left + Point::new(SCALE, SCALE));
    }

    #[test]
    fn a_smaller_area_shrinks_and_centres_the_grid() {
        let area = Rectangle::new(Point::new(10, 20), Size::new(400, 100));
        let canvas = Canvas::fit(area);
        // 400/120 = 3, 100/28 = 3.
        assert_eq!(canvas.bounds().size, Size::new(360, 84));
        assert_eq!(canvas.at(0, 0), Point::new(10 + 20, 20 + 8));
    }

    #[test]
    fn an_area_too_small_for_the_grid_draws_nothing() {
        let mut target = Recorder::new(super::check::frame());
        let canvas = Canvas::fit(Rectangle::new(Point::zero(), Size::new(50, 10)));
        canvas.blit(&mut target, SAMPLE, 0, 0);
        canvas.fill(&mut target, 0, 0, ART_W, ART_H);
        assert_eq!(target.drawn(), 0);
    }

    #[test]
    fn blit_paints_a_square_per_character_and_skips_the_dots() {
        let mut target = Recorder::new(super::check::frame());
        blit(&mut target, SAMPLE, Point::new(8, 8), SCALE);
        // Four of the six characters are not '.', each a 4x4 block.
        assert_eq!(target.drawn(), 4 * u32::try_from(SCALE * SCALE).unwrap());
        assert_eq!(
            target.touched(),
            Some(Rectangle::with_corners(
                Point::new(8, 8),
                Point::new(8 + 3 * SCALE - 1, 8 + 2 * SCALE - 1),
            ))
        );
    }

    #[test]
    fn a_wash_inks_its_share_of_a_block_and_nothing_else() {
        // Half is eight of a 4x4 block's sixteen pixels and quarter is four,
        // which is the whole claim the two characters make.
        // The last pixel each pattern reaches differs: the checker's lattice
        // runs to the far corner of the block, the sparse one stops a pixel
        // short of it.
        for (grid, share, reach) in [(&["+"] as &[&str], 2, SCALE - 1), (&["-"], 4, SCALE - 2)] {
            let mut target = Recorder::new(super::check::frame());
            blit(&mut target, grid, Point::new(8, 8), SCALE);
            assert_eq!(
                target.drawn(),
                u32::try_from(SCALE * SCALE).unwrap() / share,
                "{grid:?} is not one part in {share}"
            );
            // Still a block: the pattern lives inside the cell it was asked for.
            assert_eq!(
                target.touched(),
                Some(Rectangle::with_corners(
                    Point::new(8, 8),
                    Point::new(8 + reach, 8 + reach),
                ))
            );
        }
    }

    #[test]
    fn a_wash_is_anchored_to_the_target_rather_than_to_the_cell() {
        // Two washed cells side by side, at a scale small enough to read: the
        // checker runs straight through the boundary between them rather than
        // restarting at it, which is what keeps a field of them seamless.
        let mut target = MockDisplay::<BinaryColor>::new();
        blit(&mut target, &["++", "++"], Point::zero(), 2);
        target.assert_pattern(&["# # ", " # #", "# # ", " # #"]);

        // And the sparse one, on the same lattice.
        let mut target = MockDisplay::<BinaryColor>::new();
        blit(&mut target, &["--"], Point::zero(), 2);
        target.assert_pattern(&["# # ", "    "]);

        // Moving the same sprite by one pixel moves the pattern with the
        // target, not with the sprite: a cell's ink depends only on where it
        // landed.
        let mut target = MockDisplay::<BinaryColor>::new();
        blit(&mut target, &["+"], Point::new(1, 0), 2);
        target.assert_pattern(&["  #", " # "]);
    }

    #[test]
    fn a_washed_rectangle_is_the_same_pattern_as_washed_cells() {
        // `Canvas::wash` and a grid of '+' are two spellings of one thing, so
        // the coffee in a mug can be either without a visible seam.
        let stage = super::check::stage();
        let canvas = Canvas::fit(stage);
        let mut washed = Recorder::new(super::check::frame());
        let mut blitted = Recorder::new(super::check::frame());
        canvas.wash(&mut washed, 3, 4, 5, 2);
        canvas.blit(&mut blitted, &["+++++", "+++++"], 3, 4);
        assert_eq!(washed.drawn(), blitted.drawn());
        assert_eq!(washed.touched(), blitted.touched());
        assert!(washed.drawn() > 0);
    }

    #[test]
    fn a_washed_rectangle_is_clipped_to_the_art_grid() {
        let stage = super::check::stage();
        let canvas = Canvas::fit(stage);
        let mut target = Recorder::new(super::check::frame());
        canvas.wash(&mut target, ART_W - 2, ART_H - 2, 10, 10);
        canvas.wash(&mut target, -4, -4, 2, 2);
        assert!(target.stayed_within(stage));
        assert!(target.drawn() > 0);
    }

    #[test]
    fn the_two_tones_are_ink_and_forced_paper() {
        // A `.` leaves the target alone; a `#` and an `o` are two colours, so
        // a sprite is opaque wherever it is not transparent.
        let mut target = MockDisplay::<BinaryColor>::new();
        blit(&mut target, &["#o"], Point::zero(), 1);
        target.assert_pattern(&["#."]);
    }

    #[test]
    fn clipping_drops_the_blocks_that_leave_the_rectangle() {
        let keep = Rectangle::new(Point::zero(), Size::new(8, 8));
        let mut target = Recorder::new(super::check::frame());
        // Placed so that only the leftmost column of blocks is wholly inside.
        cells(&mut target, &["###"], Point::new(0, 0), SCALE, Some(keep));
        assert_eq!(target.drawn(), 2 * u32::try_from(SCALE * SCALE).unwrap());
        assert!(target.stayed_within(keep));
    }

    #[test]
    fn a_canvas_clips_at_the_edges_of_the_art_grid() {
        let stage = super::check::stage();
        let canvas = Canvas::fit(stage);
        let mut target = Recorder::new(super::check::frame());
        // Straddling the top-left corner, and a fill running off the right.
        canvas.blit(&mut target, &["##", "##"], -1, -1);
        canvas.fill(&mut target, ART_W - 2, ART_H - 2, 10, 10);
        assert!(target.stayed_within(stage));
        assert!(target.drawn() > 0);
    }

    #[test]
    fn the_gallery_rotates_with_the_millisecond_a_brew_started_on() {
        use coffee_core::clock::Uptime;

        // Every scene comes up, and each one comes up on its own residue.
        for (index, scene) in Scene::ALL.into_iter().enumerate() {
            let index = index as u64;
            assert_eq!(scene.index(), index, "{scene:?} is not at its own index");
            assert_eq!(Scene::for_brew(Uptime::from_millis(index)), scene);
            // Far from the epoch is not special either: the residue is all
            // that decides, so the same offset from any whole multiple of the
            // gallery lands on the same scene. Written against `COUNT` rather
            // than against a round number of milliseconds, which only divides
            // the gallery while the gallery has a size that divides it.
            let base = 1_000_000 - 1_000_000 % Scene::COUNT;
            assert_eq!(Scene::for_brew(Uptime::from_millis(base + index)), scene);
        }

        // Stable for a brew: the same `since` is the same scene, always.
        let since = Uptime::from_millis(9_876_543);
        assert_eq!(Scene::for_brew(since), Scene::for_brew(since));
    }

    #[test]
    fn a_blind_fill_is_the_same_whatever_is_asked_of_it() {
        // The honesty rule, as arithmetic: `blind_fill` takes nothing about the
        // brew's *progress*, so there is nothing about it that could be
        // encoded. What this checks is the other half — that it is not
        // accidentally zero or full, either of which reads as a claim — and
        // that it holds for every vessel, not just the one a blind brew
        // actually gets.
        for scene in Scene::ALL {
            for vessel in Vessel::ALL {
                let fill = scene.blind_fill(vessel);
                let full = scene.measured_fill(vessel, 100);
                assert!(
                    fill.volume > 0,
                    "{scene:?}/{vessel:?}: a blind cup is empty"
                );
                assert!(
                    fill.volume < full.volume,
                    "{scene:?}/{vessel:?}: a blind cup is full"
                );
                assert!(fill.progress <= full.progress);
            }
        }
    }

    #[test]
    fn a_measured_fill_is_the_percentage_in_each_vessels_own_units() {
        for scene in Scene::ALL {
            for vessel in Vessel::ALL {
                assert_eq!(scene.measured_fill(vessel, 0), Fill::default());
                let full = scene.measured_fill(vessel, 100);
                assert_eq!(full.volume, scene.measured_fill(vessel, u8::MAX).volume);
                // Half a brew is half of what the vessel holds — rounded up,
                // because a cup with an odd number of rows has no half and
                // [`units_of`] rounds rather than truncates.
                let half = scene.measured_fill(vessel, 50);
                assert_eq!(half.volume, full.volume.div_ceil(2), "{scene:?}/{vessel:?}");
            }
            // Every vessel is a different denominator, or one of them is
            // pretending to be a shape it is not.
            let mut seen: [u16; Vessel::ALL.len()] = [0; Vessel::ALL.len()];
            for (index, vessel) in Vessel::ALL.into_iter().enumerate() {
                seen[index] = scene.measured_fill(vessel, 100).volume;
                assert!(seen[index] > 0, "{scene:?}/{vessel:?} holds nothing");
            }
            assert!(
                seen[Vessel::ALL.len() - 1] > seen[0],
                "{scene:?}: a carafe holds no more than a demitasse"
            );
        }
        // Clawd has cups and no second signal; the machine fills its pipe.
        assert_eq!(Scene::Clawd.measured_fill(Vessel::Mug, 100).progress, 0);
        assert!(Scene::Machine.measured_fill(Vessel::Mug, 100).progress > 0);
        // And the pipe is the *brew's* progress, not the cup's: it is the same
        // length whatever is standing under it.
        for vessel in Vessel::ALL {
            assert_eq!(
                Scene::Machine.measured_fill(vessel, 100).progress,
                Scene::Machine.measured_fill(Vessel::Mug, 100).progress
            );
        }
    }

    #[test]
    fn every_vessel_is_at_its_own_index() {
        for (index, vessel) in Vessel::ALL.into_iter().enumerate() {
            assert_eq!(vessel.index(), index, "{vessel:?} is not at its own index");
        }
    }

    #[test]
    fn every_product_code_lands_on_the_vessel_it_is_served_in() {
        // The EF562 table, read as shapes. Written out code by code rather than
        // looped, because the table is the assertion.
        for code in [0x01, 0x02, 0x30] {
            assert_eq!(vessel_of(Some(code)), Vessel::Demitasse, "{code:#04x}");
        }
        for code in [0x11, 0x12, 0x13, 0x3f] {
            assert_eq!(vessel_of(Some(code)), Vessel::Twin, "{code:#04x}");
        }
        for code in [0x0d, 0x2d] {
            assert_eq!(vessel_of(Some(code)), Vessel::TallGlass, "{code:#04x}");
        }
        assert_eq!(vessel_of(Some(0x0c)), Vessel::Carafe);
        // The default, three ways: a named coffee, a code nobody has a name
        // for, and a brew with no code at all.
        for product in [Some(0x03), Some(0x2f), Some(0x77), None] {
            assert_eq!(vessel_of(product), Vessel::Mug, "{product:?}");
        }
    }

    #[test]
    fn a_percentage_rounds_to_whole_units() {
        assert_eq!(units_of(0, 12), 0);
        assert_eq!(units_of(4, 12), 0);
        assert_eq!(units_of(5, 12), 1);
        assert_eq!(units_of(50, 12), 6);
        assert_eq!(units_of(100, 12), 12);
        // Clamped, not extrapolated.
        assert_eq!(units_of(200, 12), 12);
        // Every decile moves a twelve-row mug.
        for decile in 0..10u8 {
            assert!(units_of(decile * 10 + 10, 12) > units_of(decile * 10, 12));
        }
    }
}
