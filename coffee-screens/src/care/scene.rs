//! The maintenance picture: a site crew working on the machine, in paper marks
//! on an inked ground.
//!
//! # A scene drawn the other way up
//!
//! Every pixel-art picture in [`crate::brewing::scenes`] is ink on paper. This
//! one is the negative of that, because the screen under it is
//! ([`crate::care`] fills the glass below the band with [`Tone::Ink`] so that
//! "the machine is not available" is legible from the far side of a room), and
//! the alphabet inverts with it: a mark is `o`, and `#` is what punches the
//! ground back through one. It is the same [`Canvas`] and the same blitter —
//! only the grid is this scene's own, 64x35 at [`SCALE`] 4, which is the left
//! of the care screen's window under its headline, to the pixel.
//!
//! The two washes are not available here and are not missed. A wash inks the
//! device pixels its pattern calls for and leaves the rest, so on an inked
//! ground it paints nothing at all — which means the ghosting rule the brewing
//! scenes have to be careful about ("never a wash on a mark that moves") is
//! enforced here by the ground rather than by a test. The tests below assert
//! it anyway, because a sprite that grew a `+` would fail silently rather than
//! visibly.
//!
//! # What is happening
//!
//! A tower crane holding a kettle of descaler over the machine's insides, its
//! beacon blinking; the kettle fizzing out of its spout; a hard-hatted crab
//! shovelling a heap of limescale; a cone on the floor. The crab is
//! [`crate::brewing::scenes::clawd`]'s mascot at half the size — the
//! same rounded shell, the same two eyes and the same pair of pincers — because
//! the one thing this screen must not read as is a different machine's error
//! page.
//!
//! # What moves
//!
//! Three frames, each held for several ticks, plus a beacon on the tick. The
//! crane, the kettle, the crab's body, the cone and the heap are in the same
//! art pixels in all three: what changes is the column of bubbles leaving the
//! spout and whether the shovel is in the heap or raised out of it. Anchors
//! are constants rather than functions of the frame, which is what lets a
//! windowed refresh redraw the rectangle and land on the same picture.

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;
use epd_ui::{Tone, ToneColor};

use crate::brewing::scenes::Canvas;

// -- the grid ----------------------------------------------------------------

/// Art-pixel columns across the scene.
pub(super) const ART_W: i32 = 64;
/// Art-pixel rows down the scene.
pub(super) const ART_H: i32 = 35;
/// Panel pixels to an art pixel: 64x35 at 4 is 256x140, which is
/// [`super::SCENE_W`] by [`super::BODY_H`] exactly.
pub(super) const SCALE: i32 = 4;

/// How many pictures the scene cycles through.
pub(super) const FRAMES: usize = 3;

/// The grid is the rectangle the screen gives it, at whole scale — so a picture
/// authored against these 64x35 coordinates lands where it was drawn rather
/// than centred in a rectangle with slack.
const _: () = assert!(ART_W * SCALE == super::SCENE_W && ART_H * SCALE == super::BODY_H);

// -- where everything stands -------------------------------------------------
//
// One anchor per object, all of them constants: nothing on this stage moves
// between frames except the bubbles and the shovel, and both of those are
// tables rather than arithmetic. A windowed refresh therefore redraws the same
// picture it drew a tick ago apart from the marks that are meant to differ.

/// The row the floor line is drawn on. Everything standing on the floor has
/// its last row just above it.
const FLOOR_Y: i32 = 32;

/// Left edge of the crane's mast.
const MAST_X: i32 = 5;
/// Width of the mast: its two legs and the gap between them.
const MAST_W: i32 = 4;
/// Top of the mast, under the beacon. Three rows above the jib, which is what
/// makes the thing a tower crane rather than a gantry.
const MAST_Y: i32 = 2;
/// Pitch of the mast's cross ties. Four rather than two: at this scale a tie
/// every other row is a solid column rather than a lattice.
const TIE_STEP: i32 = 4;
/// Top of the jib, which is the row the whole crane hangs its load from.
const JIB_Y: i32 = 5;
/// How far the jib reaches from the left edge of the grid.
const JIB_W: i32 = 32;
/// Thickness of the jib, and of the counterweight's shoulder under it.
const JIB_H: i32 = 2;
/// Width of the counterweight slung off the short end of the jib.
const WEIGHT_W: i32 = 4;
/// The counterweight's depth.
const WEIGHT_H: i32 = 4;
/// Column the hoist rope runs down.
const CABLE_X: i32 = 25;
/// Top of the hook block, where the rope ends.
const HOOK_Y: i32 = 10;

/// Top-left of the kettle, hung from the hook.
const KETTLE_X: i32 = 17;
/// See [`KETTLE_X`].
const KETTLE_Y: i32 = 13;

/// Top-left of the hazard cone on the floor.
const CONE_X: i32 = 33;
/// See [`CONE_X`].
const CONE_Y: i32 = 26;

/// Top-left of the crab in the hard hat.
const CREW_X: i32 = 39;
/// See [`CREW_X`].
const CREW_Y: i32 = 19;

/// Top-left of the heap of limescale being shifted.
const PILE_X: i32 = 54;
/// See [`PILE_X`].
const PILE_Y: i32 = 28;

/// Top-left of the shovel, whose handle meets the crab's right pincer.
const SHOVEL_X: i32 = 56;
/// See [`SHOVEL_X`].
const SHOVEL_Y: i32 = 25;

// -- the scene ---------------------------------------------------------------

/// Paint the site into `area`.
///
/// `frame` selects which of the [`FRAMES`] pictures is drawn and `beacon` says
/// whether the crane's lamp is lit this tick — two counters rather than one,
/// because a warning beacon that only blinked once every three seconds reads
/// as a screen that has frozen.
#[inline(never)]
pub(super) fn draw<D>(target: &mut D, area: Rectangle, frame: usize, beacon: bool)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let canvas = Canvas::fit_grid(area, ART_W, ART_H);
    let frame = frame % FRAMES;

    canvas.fill_tone(target, 0, FLOOR_Y, ART_W, 1, Tone::Paper);
    crane(target, canvas, beacon);
    canvas.blit(target, KETTLE, KETTLE_X, KETTLE_Y);
    fizz(target, canvas, frame);
    canvas.blit(target, CONE, CONE_X, CONE_Y);
    // The heap first, so the crab's pincer and the shovel's blade are drawn
    // into it rather than behind it.
    canvas.blit(target, PILE, PILE_X, PILE_Y);
    canvas.blit(target, CREW, CREW_X, CREW_Y);
    canvas.blit(target, SHOVEL[frame], SHOVEL_X, SHOVEL_Y);
}

/// The tower crane: mast, jib, counterweight, rope, hook and beacon.
#[inline(never)]
fn crane<D>(target: &mut D, canvas: Canvas, beacon: bool)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let paper = |target: &mut D, x, y, w, h| canvas.fill_tone(target, x, y, w, h, Tone::Paper);

    paper(target, MAST_X, MAST_Y, 1, FLOOR_Y - MAST_Y);
    paper(target, MAST_X + MAST_W - 1, MAST_Y, 1, FLOOR_Y - MAST_Y);
    let mut tie = MAST_Y + TIE_STEP / 2;
    while tie < FLOOR_Y - JIB_H {
        paper(target, MAST_X, tie, MAST_W, 1);
        tie += TIE_STEP;
    }
    // The foot spreads either side of the mast, which is the only thing on this
    // picture saying the crane is standing on the same floor as the crab.
    paper(target, MAST_X - 3, FLOOR_Y - 2, MAST_W + 6, 2);

    paper(target, 0, JIB_Y, JIB_W, JIB_H);
    paper(target, 0, JIB_Y + JIB_H, WEIGHT_W, WEIGHT_H);
    paper(
        target,
        CABLE_X,
        JIB_Y + JIB_H,
        1,
        HOOK_Y - JIB_Y - JIB_H + 1,
    );

    canvas.blit(target, HOOK, CABLE_X - 1, HOOK_Y);
    canvas.blit(
        target,
        if beacon { BEACON_LIT } else { BEACON_DARK },
        MAST_X - 1,
        0,
    );
}

/// The descaler leaving the kettle's spout: three bubbles, rising and drifting.
///
/// A table of positions rather than a stride times the frame, because the
/// bubbles are not all the same size and the one nearest the spout has to stay
/// beside it — a column that simply marched upwards would leave the spout
/// blowing nothing for a third of the cycle.
#[inline(never)]
fn fizz<D>(target: &mut D, canvas: Canvas, frame: usize)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    for (grid, x, y) in BUBBLES[frame] {
        canvas.blit(target, grid, x, y);
    }
}

// -- the sprites -------------------------------------------------------------

/// The crane's warning beacon, lit: the lamp throwing rays — 6x3 art px.
#[rustfmt::skip]
const BEACON_LIT: &[&str] = &[
    "o.oo.o",
    ".oooo.",
    ".o##o.",
];

/// The same beacon between flashes — 6x3 art px.
///
/// The lamp itself is in both, and only the rays flash. A beacon that vanished
/// entirely would read as a mark the render had dropped rather than as a lamp
/// that is dark this second.
#[rustfmt::skip]
const BEACON_DARK: &[&str] = &[
    "......",
    ".oooo.",
    ".o##o.",
];

/// The hook block at the end of the rope — 4x3 art px.
#[rustfmt::skip]
const HOOK: &[&str] = &[
    "oooo",
    "o##o",
    "oooo",
];

/// The kettle of descaler: lid and knob at the top for the hook to take, a
/// spout on the left for the fizz to leave by, a handle on the right — 18x16
/// art px.
#[rustfmt::skip]
const KETTLE: &[&str] = &[
    ".......oooo.......",
    "......oooooo......",
    "...oooooooooooo...",
    "..oooooooooooooo..",
    ".oo############ooo",
    "ooo############o#o",
    "ooo############o#o",
    ".oo############o#o",
    "..o############ooo",
    "..o############o..",
    "..o############o..",
    "..o############o..",
    "..o############o..",
    "..o############o..",
    "..oooooooooooooo..",
    "...oo......oo.....",
];

/// A bubble with a hole in it — 4x4 art px.
#[rustfmt::skip]
const BUBBLE_BIG: &[&str] = &[
    ".oo.",
    "o##o",
    "o##o",
    ".oo.",
];

/// A bubble too small to have a hole — 2x2 art px.
#[rustfmt::skip]
const BUBBLE_SMALL: &[&str] = &[
    "oo",
    "oo",
];

/// Where the three bubbles are in each frame.
///
/// They rise and drift left, away from the kettle and clear of the mast. The
/// one at the spout is always the small solid mark and the one above it the
/// ringed one: a ring drawn against the spout reads as part of the kettle, and
/// the trail has to start as something that has plainly just left it.
const BUBBLES: [[(&[&str], i32, i32); 3]; FRAMES] = [
    [
        (BUBBLE_SMALL, 14, 18),
        (BUBBLE_BIG, 12, 14),
        (BUBBLE_SMALL, 12, 10),
    ],
    [
        (BUBBLE_SMALL, 13, 16),
        (BUBBLE_BIG, 11, 12),
        (BUBBLE_SMALL, 11, 8),
    ],
    [
        (BUBBLE_SMALL, 12, 14),
        (BUBBLE_BIG, 10, 10),
        (BUBBLE_SMALL, 10, 7),
    ],
];

/// A hazard cone — 6x6 art px.
#[rustfmt::skip]
const CONE: &[&str] = &[
    "..oo..",
    "..oo..",
    ".oooo.",
    ".o##o.",
    "oooooo",
    "oooooo",
];

/// The heap of limescale the crab is shifting — 10x4 art px.
#[rustfmt::skip]
const PILE: &[&str] = &[
    "....oo....",
    "...oooo.oo",
    ".ooooooooo",
    "oooooooooo",
];

/// The crew: Clawd's shell, eyes and pincers under a hard hat — 18x13 art px.
///
/// Half the mascot's usual 36x18, drawn again at this size rather than reduced
/// from it: what has to survive is the silhouette — brim, dome, two eyes, a
/// pincer out each side — and that is not what a halved grid keeps.
#[rustfmt::skip]
const CREW: &[&str] = &[
    ".......oooo.......",
    ".....oooooooo.....",
    "..oooooooooooooo..",
    "....oooooooooo....",
    "...o##########o...",
    "...o##oo##oo##o...",
    "...o##oo##oo##o...",
    "oo.o##########o.oo",
    "oooo##########oooo",
    "oo.o##########o.oo",
    "...oooooooooooo...",
    ".....o.oo.oo.o....",
    "....o..o...o..o...",
];

/// The shovel, blade down in the heap — 7x7 art px.
#[rustfmt::skip]
const SHOVEL_DOWN: &[&str] = &[
    "oo.....",
    ".oo....",
    "..oo...",
    "...oo..",
    "..ooooo",
    ".oooooo",
    ".oooooo",
];

/// The shovel, lifted clear with a load on it — 7x7 art px.
#[rustfmt::skip]
const SHOVEL_UP: &[&str] = &[
    "...oooo",
    "..ooooo",
    "..ooooo",
    "..oo...",
    ".oo....",
    "oo.....",
    "oo.....",
];

/// Which shovel each frame draws: dig, lift, dig.
///
/// Two sprites over three frames rather than three over three. A shovel is a
/// thing that goes down and comes up, and a third pose between them would be
/// read as a third *action* — the tables either side of it, the bubbles and the
/// beacon, are what carry the cycle's length.
const SHOVEL: [&[&str]; FRAMES] = [SHOVEL_DOWN, SHOVEL_UP, SHOVEL_DOWN];

#[cfg(test)]
mod tests {
    use embedded_graphics::prelude::*;
    use embedded_graphics::primitives::Rectangle;

    use super::{
        ART_H, ART_W, BEACON_DARK, BEACON_LIT, BUBBLE_BIG, BUBBLE_SMALL, BUBBLES, CONE, CREW,
        FRAMES, HOOK, KETTLE, PILE, SCALE, SHOVEL_DOWN, SHOVEL_UP, draw,
    };
    use crate::brewing::scenes::check;
    use crate::brewing::scenes::harness::Recorder;
    use crate::view::CARE_FRAMES;

    /// Every sprite, with the rectangle it is meant to be.
    const SPRITES: [(&str, &[&str], usize, usize); 10] = [
        ("BEACON_LIT", BEACON_LIT, 6, 3),
        ("BEACON_DARK", BEACON_DARK, 6, 3),
        ("HOOK", HOOK, 4, 3),
        ("KETTLE", KETTLE, 18, 16),
        ("BUBBLE_BIG", BUBBLE_BIG, 4, 4),
        ("BUBBLE_SMALL", BUBBLE_SMALL, 2, 2),
        ("CONE", CONE, 6, 6),
        ("PILE", PILE, 10, 4),
        ("CREW", CREW, 18, 13),
        ("SHOVEL_DOWN", SHOVEL_DOWN, 7, 7),
    ];

    /// The rectangle the care screen hands this scene, in a whole frame.
    fn area() -> Rectangle {
        Rectangle::new(
            Point::new(0, i32::from(crate::care::STAGE_Y) + crate::care::HEADLINE_H),
            Size::new(
                u32::try_from(ART_W * SCALE).unwrap_or(0),
                u32::try_from(ART_H * SCALE).unwrap_or(0),
            ),
        )
    }

    #[test]
    fn every_sprite_is_the_rectangle_it_was_drawn_as() {
        for (name, grid, width, height) in SPRITES {
            check::dimensions(name, grid, width, height);
        }
        check::dimensions("SHOVEL_UP", SHOVEL_UP, 7, 7);
    }

    /// No sprite carries a wash.
    ///
    /// On this scene's inked ground a wash paints nothing — see the module docs
    /// — so a `+` or a `-` is a mark that would simply not appear.
    #[test]
    fn every_sprite_is_solid() {
        for (name, grid, _, _) in SPRITES {
            check::is_solid(name, grid);
        }
        check::is_solid("SHOVEL_UP", SHOVEL_UP);
    }

    /// The scene's cycle and the view's are the same cycle.
    #[test]
    fn the_frame_tables_cover_the_views_cycle() {
        assert_eq!(FRAMES as u32, CARE_FRAMES);
        assert_eq!(BUBBLES.len(), FRAMES);
        assert_eq!(super::SHOVEL.len(), FRAMES);
    }

    /// Nothing the scene draws, on any frame, lands outside the rectangle it
    /// was handed.
    #[test]
    fn every_frame_stays_inside_its_rectangle() {
        for frame in 0..FRAMES {
            for beacon in [true, false] {
                let mut target = Recorder::new(check::frame());
                draw(&mut target, area(), frame, beacon);
                assert!(target.drawn() > 0, "frame {frame} drew nothing");
                assert!(
                    target.stayed_within(area()),
                    "frame {frame} (beacon {beacon}) escaped its rectangle"
                );
            }
        }
    }

    /// Every frame is a different picture, and so are the beacon's two states.
    ///
    /// Compared pixel for pixel rather than by weight: the first and last
    /// frames of the cycle happen to place the same number of marks (a big
    /// bubble leaves the trail as a small one joins it), so a count would call
    /// them equal and an animation that had stopped moving would pass.
    #[test]
    fn every_frame_is_its_own_picture() {
        let mut pictures = Vec::new();
        for frame in 0..FRAMES {
            for beacon in [true, false] {
                pictures.push(((frame, beacon), raster(frame, beacon)));
            }
        }
        for (index, (left, picture)) in pictures.iter().enumerate() {
            for (right, other) in &pictures[index + 1..] {
                assert_ne!(picture, other, "{left:?} and {right:?} are one picture");
            }
        }
    }

    /// One frame's pixels, for comparing two of them.
    fn raster(frame: usize, beacon: bool) -> Vec<u8> {
        let mut target = Raster::new(check::frame());
        draw(&mut target, area(), frame, beacon);
        target.cells
    }

    /// A draw target that keeps the pixels rather than a count of them.
    ///
    /// [`Recorder`] answers "how much ink and where is its box", which cannot
    /// tell two arrangements of the same marks apart.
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
        type Color = embedded_graphics::pixelcolor::BinaryColor;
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
                    self.cells[at] =
                        u8::from(color == embedded_graphics::pixelcolor::BinaryColor::On) + 1;
                }
            }
            Ok(())
        }
    }
}
