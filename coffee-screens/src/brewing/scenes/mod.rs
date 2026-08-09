//! The brewing stage's pixel-art scenes: sprite data, one blitter, and the
//! per-phase arrangements each scene draws.
//!
//! # Why art pixels
//!
//! The stage is 480x112 of 1-bit e-paper (see [`super::STAGE_W`] and friends),
//! watched for half a minute from across a kitchen. What reads at that size and
//! that depth is not a finely stroked illustration — the panel has no greys to
//! anti-alias with and a DU refresh has no patience for hairlines — but a
//! coarse bitmap: every mark a whole 4x4 block, nothing thinner, nothing that
//! can dither away. So each scene is authored on a **120x28 grid of art
//! pixels**, which at [`SCALE`] 4 is exactly the stage, and every visible mark
//! is either a sprite through [`blit`] or a solid run through
//! [`Canvas::fill`] — nothing else in a scene touches the target.
//!
//! A sprite is `&[&str]`, one string per row, in a three-character alphabet:
//!
//! | char | meaning |
//! |---|---|
//! | `#` | [`Tone::Ink`] |
//! | `o` | [`Tone::Paper`] — a *forced* white that punches out whatever it lands on |
//! | `.` | transparent: the target keeps what it had |
//!
//! The `o` is what makes the scenes composable at all. Clawd's claws overlap
//! his shell and the kettle overlaps his grip; each sprite carries its own
//! white interior, so a later blit occludes an earlier one instead of
//! showing through it, and there is never a need to erase first.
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

// The scenes are drawn by nothing yet: this commit lands the sprites, the
// blitter and their tests, and the next one gives the brewing stage a way to
// choose between them. Every item below is exercised by the tests in these
// modules in the meantime.
#![allow(
    dead_code,
    reason = "the brewing screen picks a scene up in the next commit; until \
    then these are reachable only from this module's own tests"
)]

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{PrimitiveStyle, Rectangle};
use epd_ui::{Tone, ToneColor};

pub(crate) mod clawd;
pub(crate) mod machine;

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
/// Each scene publishes what its units are (`PROGRESS_UNITS`, `VOLUME_UNITS`);
/// [`units_of`] turns a percentage into them. Anything larger than a scene's
/// unit count is clamped rather than drawn, so an over-eager caller cannot
/// push coffee through the side of the mug.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct Fill {
    /// How far along the brew is, in a scene's `PROGRESS_UNITS`.
    pub(crate) progress: u16,
    /// How much is in the cup, in a scene's `VOLUME_UNITS`.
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
    scale: i32,
}

impl Canvas {
    /// The largest whole-pixel grid that fits in `area`, centred in it.
    ///
    /// Whole, because a half-pixel art grid is exactly the hairline the coarse
    /// grid exists to avoid; centred, because a scene that fits with room to
    /// spare should sit in the middle of the room rather than in a corner of
    /// it. On the stage this comes out at [`SCALE`] with nothing left over.
    pub(crate) fn fit(area: Rectangle) -> Self {
        let width = i32::try_from(area.size.width).unwrap_or(0);
        let height = i32::try_from(area.size.height).unwrap_or(0);
        let scale = (width / ART_W).min(height / ART_H).max(0);
        Self {
            origin: Point::new(
                area.top_left.x + (width - ART_W * scale) / 2,
                area.top_left.y + (height - ART_H * scale) / 2,
            ),
            scale,
        }
    }

    /// The target-space rectangle the art grid occupies.
    pub(crate) fn bounds(self) -> Rectangle {
        Rectangle::new(
            self.origin,
            Size::new(
                u32::try_from(ART_W * self.scale).unwrap_or(0),
                u32::try_from(ART_H * self.scale).unwrap_or(0),
            ),
        )
    }

    /// Where art pixel `(x, y)` sits in the target's own coordinates.
    pub(crate) fn at(self, x: i32, y: i32) -> Point {
        self.origin + Point::new(x * self.scale, y * self.scale)
    }

    /// Paint `grid` with its top-left art pixel at `(x, y)`, clipped to the
    /// grid.
    ///
    /// Clipped the way the prototypes clipped — per art pixel, against the
    /// 120x28 canvas — rather than by refusing the whole sprite: a bean that
    /// hops half off the top of the scene should lose its top row, not vanish.
    pub(crate) fn blit<D>(self, target: &mut D, grid: &[&str], x: i32, y: i32)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        cells(target, grid, self.at(x, y), self.scale, Some(self.bounds()));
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
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(ART_W);
        let y1 = (y + h).min(ART_H);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let _ = Rectangle::new(
            self.at(x0, y0),
            Size::new(
                u32::try_from((x1 - x0) * self.scale).unwrap_or(0),
                u32::try_from((y1 - y0) * self.scale).unwrap_or(0),
            ),
        )
        .into_styled(PrimitiveStyle::with_fill(Tone::Ink.color()))
        .draw(target);
    }
}

/// Paint one sprite grid, its top-left art pixel at `at`, every art pixel a
/// `scale`-square block.
///
/// `at` is in the target's own coordinates and nothing is clipped — for the
/// art-grid coordinates and the clipping the scenes actually use, go through
/// [`Canvas::blit`].
pub(crate) fn blit<D>(target: &mut D, grid: &[&str], at: Point, scale: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    cells(target, grid, at, scale, None);
}

/// [`blit`], dropping every art pixel whose block is not wholly inside `keep`.
pub(crate) fn blit_clipped<D>(target: &mut D, grid: &[&str], at: Point, scale: i32, keep: Rectangle)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    cells(target, grid, at, scale, Some(keep));
}

/// The blitter both of the above are: one square per non-transparent
/// character, in the idiom the rest of this crate draws its own marks with.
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
            let tone = match ch {
                '#' => Tone::Ink,
                'o' => Tone::Paper,
                _ => continue,
            };
            let corner = Point::new(at.x + i32::try_from(column).unwrap_or(0) * scale, y);
            let far = corner + Point::new(scale - 1, scale - 1);
            if keep.is_some_and(|keep| !keep.contains(corner) || !keep.contains(far)) {
                continue;
            }
            let _ = Rectangle::new(corner, size)
                .into_styled(PrimitiveStyle::with_fill(tone.color()))
                .draw(target);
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
    //! Assertions the two scene modules share.

    use embedded_graphics::prelude::*;
    use embedded_graphics::primitives::Rectangle;

    /// The frame a scene is tested against: a whole panel, so that a scene
    /// escaping its stage has room to be seen doing it.
    pub(crate) fn frame() -> Rectangle {
        Rectangle::new(Point::zero(), Size::new(480, 280))
    }

    /// Where the stage sits in that frame — [`crate::brewing`]'s own consts.
    pub(crate) fn stage() -> Rectangle {
        Rectangle::new(
            Point::new(0, i32::from(crate::brewing::STAGE_Y)),
            Size::new(
                u32::from(crate::brewing::STAGE_W),
                u32::from(crate::brewing::STAGE_H),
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
                    matches!(ch, '#' | 'o' | '.'),
                    "{name}: row {index} has {ch:?}, which is not one of '#', 'o', '.'"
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
    use super::{ART_H, ART_W, Canvas, SCALE, blit, blit_clipped, units_of};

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
        blit_clipped(&mut target, &["###"], Point::new(0, 0), SCALE, keep);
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
