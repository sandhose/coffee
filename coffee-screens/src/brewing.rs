//! The now-brewing screen: the thirty seconds somebody is standing there.
//!
//! Every other screen on this panel is a *report* — what the machine did, what
//! the board is, what the reader saw — and is read by somebody who came to look
//! it up. This one is the opposite in every way that matters: it takes the glass
//! without being asked (like [`super::provisioning`]), it is up for well under a
//! minute, and its reader is not consulting it so much as watching it. That is
//! the whole design brief. A screen watched for thirty seconds has to *move*, or
//! it reads as a photograph of a machine that has stopped.
//!
//! # Two faces, because there are two kinds of brew
//!
//! [`coffee_core::brew`] publishes every quantitative field as an `Option`, and
//! the reason is not defensiveness: a dongle that does not serve the PROGRESS
//! characteristic can say "something is being dispensed" and nothing else. So
//! this screen has two stages, and which one it draws is decided by the data
//! rather than by a setting:
//!
//! - **Measured** — there is a percentage, so there is a [`Gauge`], a
//!   millilitre count when the payload carries one, and a bar that is a real
//!   claim about how far along the coffee is.
//! - **Blind** — there is no percentage, so there is no bar. What goes there
//!   instead is a drawn cup under a dashed pour stream whose dashes move down
//!   the stream once a second, and steam that rises. **Nothing in that drawing
//!   encodes progress**: the liquid sits at a fixed level, the dashes cycle with
//!   a period of four seconds, and the only thing the animation asserts is that
//!   the board is still watching. A spinner that quietly implied a percentage
//!   the firmware does not have would be the one dishonest pixel on this panel.
//!
//! [`Brew::Done`] is a third state rather than a third stage: it keeps whichever
//! face the brew was being drawn with — full gauge or full cup — and swaps the
//! phase badge for `ENJOY`. Which face that is comes from the product code
//! [`Brew::Done`] carries, because a product code is exactly the thing only the
//! PROGRESS payload knows (see [`stage_of`]).
//!
//! # The stage, and why its rectangle is a constant
//!
//! [`STAGE_Y`] and friends carve out the band of glass everything animated lives
//! in. They are consts, and public, because the firmware's display task
//! refreshes *only* that rectangle through the panel's windowed partial path
//! instead of pushing all 480x280 once a second: it allocates one
//! [`PartialFrame`](epd3in7::PartialFrame) over exactly these four numbers and
//! [`draw_window`] fills it. Two rules follow from that and are enforced here
//! rather than there:
//!
//! - [`STAGE_Y`] and [`STAGE_H`] are multiples of 8. The panel addresses its RAM
//!   a byte at a time along the axis the frame's 90-degree rotation maps `y` to,
//!   so a window that starts or ends mid-byte is a window the controller rounds
//!   — silently, and outwards, into pixels the render did not compose.
//! - Nothing outside the stage may move while this screen is up. The product
//!   name is *inside* it for that reason and not because it changes often: a
//!   second brew pressed during the celebration replaces it
//!   ([`coffee_core::brew`]'s tracker allows exactly that), and a headline left
//!   outside the window would then name the previous coffee until something else
//!   forced a full refresh.
//!
//! # Stack discipline
//!
//! One `#[inline(never)]` function per section, as [`epd_ui`]'s docs require of
//! callers and as [`super::provisioning`] and [`super::dashboard`] do.

use core::fmt::Write as _;

use coffee_core::brew::Brew;
use coffee_core::label;
use coffee_l10n::L10n;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{Arc, Line, PrimitiveStyle, Rectangle};
use epd_ui::{Badge, Gauge, HorizontalAlignment, Rule, Theme, Tone, ToneColor, layout};
use heapless::String;
use jura_protocol::stats::product_name_ef562;

use crate::band;
use crate::view::BrewingView;

/// The pixel-art scenes the stage is being given a gallery of.
///
/// Nothing in this module draws one yet: what has landed is the sprite data,
/// the blitter and their tests, and choosing between a scene and the two faces
/// below is the next change. See [`scenes`] for what a scene is and why it is
/// built out of 4x4 blocks.
mod scenes;

// -- geometry ----------------------------------------------------------------
//
// The same 480x280 every other screen is read off, with the same margins — a
// reader who has learnt the furniture of the dashboard has learnt this one's.
// What is different is that one band of it is nailed down in *absolute* frame
// coordinates rather than derived from what the sections above it took: see the
// module docs for why the stage is a constant and not a leftover.
//
// The four stage consts are `u16` where everything else here is `i32`, because
// they are handed to `PartialFrame::new_landscape` unchanged: a window is a
// count of panel pixels, and widening them at the two places this module draws
// with them costs less than a fallible conversion at the one place the driver
// is told where the window is.

/// Inset from the glass to the content, matching [`super::status`]'s.
const MARGIN_X: i32 = 10;
/// Inset under the band, before the first line of the prelude.
const MARGIN_Y: i32 = 6;

/// Left edge of the animated stage. Zero: the stage spans the glass, so that
/// the only thing the partial window has to get right is the vertical extent.
pub const STAGE_X: u16 = 0;
/// Top of the animated stage.
///
/// **A multiple of 8, and required to stay one** — see the module docs. 96
/// leaves the band and two lines of prelude above it.
pub const STAGE_Y: u16 = 96;
/// Width of the animated stage: the whole panel.
pub const STAGE_W: u16 = 480;
/// Height of the animated stage.
///
/// **A multiple of 8, and required to stay one** — see the module docs. 112 is
/// enough for a headline, a gauge and a figures row, or for a cup with steam
/// over it, and leaves a footer's worth of glass underneath.
pub const STAGE_H: u16 = 112;

/// Inset from the stage's own edges to its content, so nothing animated is
/// drawn against the window's boundary.
const STAGE_PAD_Y: i32 = 6;

/// Baseline of the prelude's first line, below the body's top.
const PRELUDE_DY: i32 = 12;
/// Pitch between the prelude's two lines.
const PRELUDE_PITCH: i32 = 17;
/// Baseline of the footer's one line, below the rule it sits under.
const FOOTER_DY: i32 = 26;

/// Baseline of the measured stage's headline, below the stage content's top.
const HEADLINE_DY: i32 = 22;
/// Top of the gauge, below the stage content's top.
const GAUGE_DY: i32 = 34;
/// Track height of that gauge. Thicker than [`Gauge::TRACK_HEIGHT`] because
/// this one is read from where somebody is standing at the machine, not from a
/// column of instruments.
const GAUGE_TRACK: i32 = 14;

/// Top of the badge on the stage's bottom row, below the stage content's top.
const BADGE_DY: i32 = 74;
/// How much of that row the phase badge is assumed to want.
///
/// Fixed rather than measured, because the row's *other* occupants must not
/// move when the phase word changes underneath them: "grinding" and "heating
/// up" are different widths, and a millilitre count that slid sideways every
/// time the machine changed phase would be the most distracting thing on a
/// screen somebody is watching.
const BADGE_ROOM: i32 = 96;
/// Baseline of the figures sharing that row. Lines up with the badge's own
/// label rather than with its box, which is what stops the row reading as two
/// separate things.
const FIGURES_DY: i32 = 85;

/// Top of the cup's rim, below the stage content's top.
const CUP_RIM_DY: i32 = 24;
/// The cup's base, below the stage content's top.
const CUP_BASE_DY: i32 = 58;
/// The saucer, below the stage content's top.
const CUP_SAUCER_DY: i32 = 62;
/// Half the cup's width at the rim, and at the base. A wider mouth than foot is
/// what makes a trapezoid read as a cup rather than as a bucket.
const CUP_RIM_HALF: i32 = 38;
/// See [`CUP_RIM_HALF`].
const CUP_BASE_HALF: i32 = 26;
/// Half the saucer's width. Wider than the cup, as a saucer is.
const CUP_SAUCER_HALF: i32 = 58;
/// Diameter of the circle the handle is the right half of.
const CUP_HANDLE_D: i32 = 26;
/// How far the liquid sits below the rim while a brew is running.
///
/// A fixed level, never a computed one: this face is only ever drawn when there
/// is no percentage to compute from, and a cup that filled up as the seconds
/// passed would be inventing the very number the module docs say it must not.
const CUP_LIQUID_DY: i32 = 16;

/// Width of the pour stream, and of a steam wisp.
const STREAM_W: i32 = 3;
/// See [`STREAM_W`].
const WISP_W: i32 = 2;
/// How far either side of the stream the two steam wisps rise.
const WISP_X: i32 = 26;
/// Length of one dash, and the pitch between two.
///
/// The pitch is four times the per-beat shift below, so the pattern returns to
/// where it started every four ticks — which is exactly the cycle
/// [`BrewingView::beat`] counts, and what keeps the animation from looking like
/// it is counting something.
const DASH_LEN: i32 = 6;
/// See [`DASH_LEN`].
const DASH_PITCH: i32 = 12;
/// How far the dashes move per beat.
const DASH_STEP: i32 = 3;

/// What a product code nobody has a name for is called.
///
/// Not "product 0x2f", which is what the dashboard's ticker prints: the ticker
/// is a log and a reader comparing it against a capture wants the code, whereas
/// this is a headline over a cup that is filling up right now, and the honest
/// word for the thing in it is "coffee".
const UNNAMED: &str = "coffee";

/// The stage's rectangle, in frame coordinates.
///
/// Where [`draw`] puts the stage on the full screen. Its window-local twin is
/// [`window`], which is the same rectangle moved to the origin — and the two
/// being derived from one set of consts is the whole reason a windowed frame
/// and a full one cannot disagree about where a pixel goes.
pub const fn stage() -> Rectangle {
    Rectangle::new(
        Point::new(STAGE_X as i32, STAGE_Y as i32),
        Size::new(STAGE_W as u32, STAGE_H as u32),
    )
}

/// The stage's rectangle, in the partial window's own coordinates.
///
/// [`Point::zero`], because a [`PartialFrame`](epd3in7::PartialFrame) built with
/// `new_landscape(STAGE_X, STAGE_Y, ...)` draws with its origin at the top-left
/// of the window — so window-local `(0, 0)` *is* screen `(STAGE_X, STAGE_Y)`,
/// and the same [`draw_stage`] call lands on the same glass either way.
const fn window() -> Rectangle {
    Rectangle::new(Point::zero(), stage().size)
}

/// Which face the stage wears for a given brew.
///
/// The decision is made from the data alone. [`Brew::Done`] carries no
/// percentage — the payload that would have held one has already cleared — so
/// what stands in for it is the product code, which is the one field only a
/// PROGRESS-driven brew ever has. A brew tracked off the status bits finishes
/// with `product: None` and therefore finishes as a full cup, which is the same
/// face it was being drawn with a second earlier.
#[derive(Clone, Copy)]
enum Stage {
    /// A percentage, and millilitres when the payload carried them.
    Measured {
        percent: u8,
        millilitres: Option<(u16, u16)>,
    },
    /// No number at all. The cup.
    Blind,
}

/// See [`Stage`].
const fn stage_of(brew: Brew) -> Stage {
    match brew {
        Brew::Active {
            percent: Some(percent),
            dispensed_ml,
            target_ml,
            ..
        } => Stage::Measured {
            percent,
            millilitres: match (dispensed_ml, target_ml) {
                (Some(dispensed), Some(target)) => Some((dispensed, target)),
                _ => None,
            },
        },
        // Finished, and it was the payload that said so: a full bar.
        Brew::Done {
            product: Some(_), ..
        } => Stage::Measured {
            percent: 100,
            millilitres: None,
        },
        Brew::Active { .. } | Brew::Done { .. } | Brew::Idle => Stage::Blind,
    }
}

/// Paint the whole screen into `frame`.
///
/// What goes up when this screen is *entered*, and again whenever the panel
/// owes the glass a whole frame — the firmware's window budget, the driver's
/// own ghosting hygiene, or a windowed push that failed. Every repeat frame in
/// between is [`draw_window`], which paints the stage and nothing else.
#[inline(never)]
pub fn draw<D>(frame: &mut D, l10n: &L10n, view: &BrewingView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let _ = frame.clear(Tone::Paper.color());

    let theme = &epd_ui::SERIF;
    let band_h = band::height(theme);
    let (top, rest) = layout::take_top(frame.bounding_box(), band_h);
    band::draw(frame, theme, l10n, top, &view.band);

    let body = layout::inset_xy(rest, MARGIN_X, MARGIN_Y);
    let (prelude, _) = layout::take_top(body, i32::from(STAGE_Y) - band_h - MARGIN_Y);
    draw_prelude(frame, theme, prelude);

    draw_stage(frame, theme, stage(), view);

    let (_, under) = layout::take_top(
        frame.bounding_box(),
        i32::from(STAGE_Y) + i32::from(STAGE_H),
    );
    draw_footer(frame, theme, layout::inset_xy(under, MARGIN_X, 0));
}

/// Paint the stage, and only the stage, into a window-local frame.
///
/// The animation's ordinary frame: the firmware's display task hands this a
/// [`PartialFrame`](epd3in7::PartialFrame) built over [`STAGE_X`] and friends
/// and pushes the result through the panel's windowed partial path, so a tick
/// costs 6.7 KiB of SPI and a DU refresh of one band of glass rather than a
/// whole 480x280 frame.
///
/// It clears to white first, and that is not a formality: a window is *not* a
/// view onto [`draw`]'s frame, it is its own buffer, and the previous tick's
/// dashes are still in it.
///
/// **The invariant that makes this safe to mix with [`draw`]**: both paint
/// through [`draw_stage`], one at [`stage`] and one at [`window`], and those
/// two rectangles are the same four consts read twice — [`stage`] keeping the
/// stage's origin because the frame it draws into is the whole panel,
/// [`window`] dropping it to zero because the buffer it draws into *starts*
/// there. There is no second layout to keep in step, so a frame that arrives
/// windowed and a frame that arrives whole cannot put a pixel in two different
/// places.
#[inline(never)]
pub fn draw_window<D>(frame: &mut D, view: &BrewingView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let _ = frame.clear(Tone::Paper.color());
    draw_stage(frame, &epd_ui::SERIF, window(), view);
}

/// The stage's contents, into whichever of the two targets is being painted.
///
/// Generic over the draw target rather than written twice, in the idiom
/// [`epd_ui`] uses throughout: `D: DrawTarget` with a `ToneColor` bound on its
/// colour, so the same call composes into a 1bpp full frame and into a 1bpp
/// window. `area` is the stage's rectangle *in that target's coordinates*; the
/// padding inside it is applied here so neither caller can pad differently.
#[inline(never)]
fn draw_stage<D>(target: &mut D, theme: &Theme, area: Rectangle, view: &BrewingView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let inner = layout::inset_xy(area, MARGIN_X, STAGE_PAD_Y);
    match stage_of(view.brew) {
        Stage::Measured {
            percent,
            millilitres,
        } => draw_measured(target, theme, inner, view, percent, millilitres),
        Stage::Blind => draw_blind(target, inner, view),
    }
    draw_badge_row(target, theme, inner, view);
}

/// The two lines between the band and the stage: why this screen is up, and
/// what will make it go away.
///
/// The same job [`super::provisioning`]'s honesty line does, and here for the
/// same reason — this is the second of the two screens that take the glass
/// without being asked, and a panel that swaps itself out from under a reader
/// owes them a sentence about it. Both lines are static: they are outside the
/// stage, and nothing outside the stage may move (see the module docs).
#[inline(never)]
fn draw_prelude<D>(frame: &mut D, theme: &Theme, area: Rectangle)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    for (index, (line, tone)) in [
        (
            "The machine is busy - this screen came up on its own.",
            Tone::Ink,
        ),
        (
            "It leaves when the brew does; a press on BOOT sends it away sooner.",
            Tone::Muted,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        epd_ui::text(
            frame,
            theme.caption,
            line,
            Point::new(
                area.top_left.x,
                area.top_left.y + PRELUDE_DY + i32::try_from(index).unwrap_or(0) * PRELUDE_PITCH,
            ),
            HorizontalAlignment::Left,
            tone,
        );
    }
}

/// The stage with a number behind it: the product, a gauge, and the volume.
///
/// The gauge is [`Gauge::untinted`] on purpose. This frame is one bit deep, so
/// the [`Tone::Faint`] tint over the unfilled remainder is paper and the widget
/// would look identical either way — but this same call is mirrored into a
/// partial window, and a widget whose two renderings cannot disagree is one
/// fewer thing to reconcile there.
#[inline(never)]
fn draw_measured<D>(
    frame: &mut D,
    theme: &Theme,
    area: Rectangle,
    view: &BrewingView,
    percent: u8,
    millilitres: Option<(u16, u16)>,
) where
    D: DrawTarget,
    D::Color: ToneColor,
{
    epd_ui::text(
        frame,
        theme.metric_small,
        product_name(view.brew),
        Point::new(area.top_left.x, area.top_left.y + HEADLINE_DY),
        HorizontalAlignment::Left,
        Tone::Ink,
    );

    // Under 1000 and a percentage besides, so `write!` rather than
    // `L10n::write_grouped` — the same trade `super::dashboard` makes for its
    // hour counts (grouping is for the lifetime counter, not for "40%").
    let mut reading = String::<8>::new();
    let _ = write!(reading, "{percent}%");
    let _ = Gauge::new(u32::from(percent), 100)
        .with_value_text(reading.as_str())
        .with_track_height(GAUGE_TRACK)
        .untinted()
        .draw(frame, theme, layout::take_top(area, GAUGE_DY).1);

    // The step's volume, when the payload carries it. Absent rather than
    // guessed: `dispensed_ml` is per *step*, so a doppio's second shot restarts
    // it, and a line that invented a whole-product total would be wrong exactly
    // once per double.
    let Some((dispensed, target)) = millilitres else {
        return;
    };
    let mut volume = String::<16>::new();
    let _ = write!(volume, "{dispensed} / {target} ml");
    epd_ui::text(
        frame,
        theme.caption,
        volume.as_str(),
        Point::new(area.top_left.x + BADGE_ROOM, area.top_left.y + FIGURES_DY),
        HorizontalAlignment::Left,
        Tone::Ink,
    );
}

/// The stage with nothing behind it: a cup, a stream and some steam.
///
/// Drawn by hand out of rectangles, two lines and an arc, in the same spirit as
/// [`super::dashboard`]'s four bar marks — the kit has no cup, and a screen is
/// allowed its own vocabulary as long as it is a small one.
#[inline(never)]
fn draw_blind<D>(frame: &mut D, area: Rectangle, view: &BrewingView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let centre = layout::centre_x(area);
    let rim = area.top_left.y + CUP_RIM_DY;
    let done = !view.brew.active();

    // No stream once the pouring is over; the steam stays, because the coffee
    // is hot and that is the point of the celebration.
    if !done {
        draw_stream(frame, centre, area.top_left.y, rim, view.beat());
    }
    draw_steam(frame, centre, area.top_left.y, rim, view.beat());
    draw_cup(frame, centre, area.top_left.y, done);
}

/// The cup itself: liquid, then the trapezoid over it, then the handle and the
/// saucer.
///
/// The fill goes first so the outline cannot be bled over by it, which is the
/// same ordering [`Gauge`] uses for its track and for the same reason.
#[inline(never)]
#[allow(
    clippy::large_stack_frames,
    reason = "already its own `#[inline(never)]` composition: the rim/base \
    line array, the arc and its two styles, and the liquid fill loop's own \
    points are its floor rather than something a further split would shrink. \
    Not exercised while this crate lived in `firmware`, which never denied \
    this lint at the library root — only individual heavy call sites did."
)]
fn draw_cup<D>(frame: &mut D, centre: i32, top: i32, full: bool)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let rim = top + CUP_RIM_DY;
    let base = top + CUP_BASE_DY;

    // A full cup is the finished state's whole statement, so it fills to just
    // under the rim rather than to a level anybody could mistake for a reading.
    let surface = if full { rim + 4 } else { rim + CUP_LIQUID_DY };
    for y in surface..base {
        let half = (cup_half(rim, base, y) - 1).max(0);
        mark(frame, centre - half, y, 2 * half, 1);
    }

    let style = PrimitiveStyle::with_stroke(Tone::Ink.color(), 1);
    for (from, to) in [
        // The rim, then the two sides, then the foot.
        (
            Point::new(centre - CUP_RIM_HALF, rim),
            Point::new(centre + CUP_RIM_HALF, rim),
        ),
        (
            Point::new(centre - CUP_RIM_HALF, rim),
            Point::new(centre - CUP_BASE_HALF, base),
        ),
        (
            Point::new(centre + CUP_RIM_HALF, rim),
            Point::new(centre + CUP_BASE_HALF, base),
        ),
        (
            Point::new(centre - CUP_BASE_HALF, base),
            Point::new(centre + CUP_BASE_HALF, base),
        ),
    ] {
        let _ = Line::new(from, to).into_styled(style).draw(frame);
    }

    // The handle: the right half of a circle whose centre sits *on* the cup's
    // wall at half height, so both ends of the arc meet the trapezoid instead
    // of floating beside it. 2px, so it reads as a loop rather than as a
    // scratch at this size.
    let waist = (rim + base) / 2;
    let _ = Arc::new(
        Point::new(
            centre + cup_half(rim, base, waist) - CUP_HANDLE_D / 2,
            waist - CUP_HANDLE_D / 2,
        ),
        u32::try_from(CUP_HANDLE_D).unwrap_or(0),
        (-90.0).deg(),
        180.0.deg(),
    )
    .into_styled(PrimitiveStyle::with_stroke(Tone::Ink.color(), 2))
    .draw(frame);

    // The saucer is the kit's engraved [`Rule`], not a line of this module's
    // own: it is the same mark the dashboard rules its footer with, and a cup
    // standing on it reads as standing on the screen's own furniture.
    Rule::new(
        centre - CUP_SAUCER_HALF,
        centre + CUP_SAUCER_HALF,
        top + CUP_SAUCER_DY,
    )
    .draw(frame);
}

/// Half the cup's width at row `y`, interpolated between rim and base.
const fn cup_half(rim: i32, base: i32, y: i32) -> i32 {
    let span = if base > rim { base - rim } else { 1 };
    CUP_RIM_HALF + (CUP_BASE_HALF - CUP_RIM_HALF) * (y - rim) / span
}

/// The pour stream: a dashed column from the top of the stage into the cup,
/// whose dashes move *down* by [`DASH_STEP`] a beat.
///
/// Down, and by a divisor of the pitch, so four beats put every dash exactly
/// where the first beat found it. See [`DASH_LEN`].
#[inline(never)]
fn draw_stream<D>(frame: &mut D, centre: i32, top: i32, rim: i32, beat: u32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let offset = (i32::try_from(beat).unwrap_or(0) * DASH_STEP) % DASH_PITCH;
    let mut y = top + offset - DASH_PITCH;
    while y < rim {
        let from = y.max(top);
        let to = (y + DASH_LEN).min(rim);
        if to > from {
            mark(frame, centre - STREAM_W / 2, from, STREAM_W, to - from);
        }
        y += DASH_PITCH;
    }
}

/// Two wisps of steam, one either side of the stream, rising a beat at a time.
///
/// Rising rather than falling is the whole difference between this and
/// [`draw_stream`], and it is why they are two functions: a reader watching the
/// screen should see the stream going one way and the steam the other, which is
/// what a cup of coffee actually looks like.
#[inline(never)]
fn draw_steam<D>(frame: &mut D, centre: i32, top: i32, rim: i32, beat: u32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let offset = (i32::try_from(beat).unwrap_or(0) * DASH_STEP) % DASH_PITCH;
    let bottom = rim - 4;
    for side in [-1, 1] {
        let x = centre + side * WISP_X - WISP_W / 2;
        let mut y = bottom - offset;
        while y > top {
            let from = (y - DASH_LEN).max(top);
            if y > from {
                mark(frame, x, from, WISP_W, y - from);
            }
            y -= DASH_PITCH;
        }
    }
}

/// The bottom row of the stage: the phase as a solid badge, and how long the
/// brew has been running.
///
/// Solid, which is the one weight in [`epd_ui`] that survives the fold to black
/// and white unchanged — and this is the word somebody glances up from their cup
/// to read. Shared by both stages so that the row does not move when a brew that
/// had a percentage loses it, or the other way round.
#[inline(never)]
fn draw_badge_row<D>(frame: &mut D, theme: &Theme, area: Rectangle, view: &BrewingView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let word = label::shout(phase_word(view.brew));
    Badge::new(word.as_str()).solid().draw(
        frame,
        theme,
        Point::new(area.top_left.x, area.top_left.y + BADGE_DY),
    );

    let mut elapsed = String::<16>::new();
    let _ = write!(elapsed, "{} s", view.elapsed());
    epd_ui::text(
        frame,
        theme.caption,
        elapsed.as_str(),
        Point::new(layout::right(area), area.top_left.y + FIGURES_DY),
        HorizontalAlignment::Right,
        Tone::Muted,
    );
}

/// The footer: a rule under the stage and one line of provenance, in the place
/// every other screen keeps one.
#[inline(never)]
fn draw_footer<D>(frame: &mut D, theme: &Theme, area: Rectangle)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    Rule::across(area, area.top_left.y).draw(frame);
    epd_ui::text(
        frame,
        theme.caption,
        "the dashboard comes back on its own",
        Point::new(layout::centre_x(area), area.top_left.y + FOOTER_DY),
        HorizontalAlignment::Center,
        Tone::Muted,
    );
}

/// The word in the badge.
///
/// [`Brew::Done`] is not a phase and does not borrow one: the tracker's
/// `Finishing` already reads as "enjoy", and saying it in the badge is what
/// turns the last six seconds of this screen into a celebration rather than
/// into a brew that has stopped moving.
const fn phase_word(brew: Brew) -> &'static str {
    match brew {
        Brew::Active { phase, .. } => phase.label(),
        Brew::Done { .. } => "enjoy",
        // Not reachable while this screen is up — the display task leaves on
        // the first idle sample — and drawn honestly rather than left blank if
        // a render ever races one.
        Brew::Idle => "done",
    }
}

/// What to call the product, from the same table the dashboard's ticker uses.
///
/// Falls back to [`UNNAMED`] for a code the EF562 table does not have *and* for
/// a brew with no code at all, which is every brew tracked off the status bits.
fn product_name(brew: Brew) -> &'static str {
    let code = match brew {
        Brew::Active { product, .. } | Brew::Done { product, .. } => product,
        Brew::Idle => None,
    };
    code.and_then(product_name_ef562).unwrap_or(UNNAMED)
}

/// One filled rectangle, the way [`super::dashboard`]'s `cell_mark` is one:
/// every hand-drawn mark on this screen goes through it, so they cannot
/// disagree about how a negative width or an oversized height is handled.
fn mark<D>(frame: &mut D, x: i32, y: i32, width: i32, height: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let _ = Rectangle::new(
        Point::new(x, y),
        Size::new(
            u32::try_from(width).unwrap_or(0),
            u32::try_from(height).unwrap_or(0),
        ),
    )
    .into_styled(PrimitiveStyle::with_fill(Tone::Ink.color()))
    .draw(frame);
}
