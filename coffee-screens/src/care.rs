//! The maintenance screen: the twenty minutes the machine belongs to the
//! descaler rather than to anybody who wants a coffee.
//!
//! # Why this one is black
//!
//! Every other screen on this panel is ink on paper, and they are all read the
//! same way: somebody walks up, looks down, and reads. This one has a different
//! job. A care programme takes twenty minutes, during which the machine will
//! not make anything, and the person it has to reach is the one who has just
//! come through the door with a mug in their hand and has not looked closely at
//! anything yet. So the whole of the glass below the band is [`Tone::Ink`] with
//! [`Tone::Paper`] marks on it — the one full inversion on this panel — and
//! across it run two bands of hazard stripes with `NOT AVAILABLE` set into the
//! upper one. None of that is decoration: the stripes and the black are the
//! only part of this screen that is meant to be read from the far side of the
//! room, and everything else on it is for somebody who has already walked over.
//!
//! Inversion is also the one thing the fold to 1-bit makes *better* (see
//! [`epd_ui`]), so this composition costs nothing on the panel it actually
//! ships on.
//!
//! # What it says, in the order it says it
//!
//! - The programme, as a headline across the top of the window
//!   ([`title`]). It is a headline rather than a column heading
//!   because `CARE PROGRAMME` — what the screen calls a programme the machine
//!   has not yet named — is 278 px in the face this sets, and no column that
//!   also holds a picture is that wide.
//! - The picture, on the left: [`scene`]'s crew at work, the one part that
//!   moves.
//! - How long it has been going, as the big figure, in whole minutes.
//! - Roughly how much longer, hedged in words rather than numbered: see
//!   [`caption`].
//! - The four steps, as a checklist with the current one marked.
//!
//! There is no percentage and no bar. The machine does not publish one, and a
//! bar filled from an elapsed second would be a stopwatch wearing a gauge's
//! clothes — the same rule [`super::brewing`] keeps for a brew with no PROGRESS
//! payload.
//!
//! # The window, and what is allowed to move
//!
//! This screen reuses [`super::brewing`]'s stage rectangle, constant for
//! constant ([`STAGE_X`] and friends are re-exported from it rather than
//! copied): the firmware allocates exactly one
//! [`PartialFrame`](epd3in7::PartialFrame) for the animated screens and cannot
//! afford a second, so anything that changes from tick to tick has to lie in
//! the same y 64..240 the brewing stage occupies. Everything outside it — the
//! band, the rule under it, both hazard bands and the label — is painted once
//! when the screen is entered and is the same pixels for the whole programme.
//!
//! Inside the window, four things change: the scene's frame, the crane's
//! beacon, the figures when a minute turns over, and the marker on the current
//! step. [`CareView::content`] hashes exactly those and nothing else.
//!
//! # Stack discipline
//!
//! One `#[inline(never)]` function per section, as [`epd_ui`]'s docs require of
//! callers, plus two more for the `write!`s — composing a figure costs a few
//! hundred bytes of [`core::fmt`] scaffolding in whatever frame it is written
//! in, and this crate denies `clippy::large_stack_frames`. The same bargain
//! [`super::brewing`] strikes, for the same reason.

use core::fmt::Write as _;

use coffee_core::care::{Kind, Step};
use coffee_l10n::L10n;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{PrimitiveStyle, Rectangle};
use epd_ui::{HorizontalAlignment, Theme, Tone, ToneColor, layout};
use heapless::String;

use crate::band;
use crate::view::CareView;

/// The pixel-art picture this screen's window is half filled with.
mod scene;

/// The animated window, shared with [`super::brewing`] to the pixel.
///
/// Re-exported rather than restated: the firmware opens one partial window over
/// these four numbers and both screens draw through it, so a care screen with
/// its own copy of them would be a care screen that could drift out of the
/// buffer it is given.
pub use crate::brewing::{STAGE_H, STAGE_W, STAGE_X, STAGE_Y};

// -- the static frame --------------------------------------------------------

/// Inset from the glass to anything set in type, matching the band's own text
/// padding on [`super::status`] and [`super::brewing`].
const MARGIN_X: i32 = 14;

/// First row of the inked ground.
///
/// Five rows under the band: three are the band's own [`Tone::Faint`] lip,
/// which is paper once the panel folds to black and white, and the two below it
/// are the rule this screen needs — a black field butted straight against a
/// black band would swallow the band whole.
const GROUND_Y: i32 = 30;

/// Top of the upper hazard band, the one carrying the label.
const HAZARD_TOP_Y: i32 = 32;

/// Top of the lower hazard band.
///
/// Symmetrical about the window rather than about the glass: eight rows of
/// black under the window, as there are eight rows above the window and under
/// the upper band. The stripes frame the picture, and a frame that was tighter
/// on one side would read as a layout that had run out of room.
const HAZARD_BOTTOM_Y: i32 = 248;

/// Height of either hazard band.
const HAZARD_H: i32 = 24;

/// Period of the diagonal stripes, in pixels.
///
/// Twelve, half of it paper — a stripe six pixels wide at 45 degrees, which is
/// the coarsest pattern that still reads as stripes across a 480 px band. A DU
/// refresh turns any period finer than eight to mush. Whole pixels throughout:
/// each row is a set of horizontal runs offset by one from the row above, so
/// there is no geometry here a rasteriser has to round.
const STRIPE_PERIOD: i32 = 12;

/// Inset from a hazard band's edge to the label box inside it.
const LABEL_INSET: i32 = 2;

/// Air either side of the label's text, inside its box.
const LABEL_PAD: i32 = 12;

/// Baseline of the label's text, below the top of its box.
const LABEL_BASELINE_DY: i32 = 14;

/// What the upper hazard band says.
///
/// Letter-spaced by hand, because the label face has no tracking and two words
/// set solid in a 9 px face inside a white box on a striped band read as a
/// sticker rather than as a sign. Two spaces between the words, so the gap
/// between them still beats the gap inside them.
const NOT_AVAILABLE: &str = "N O T  A V A I L A B L E";

// -- the window --------------------------------------------------------------

/// Height of the headline row at the top of the window.
pub(crate) const HEADLINE_H: i32 = 36;

/// Baseline of the headline, below the top of the window.
const TITLE_DY: i32 = 28;

/// Height of the window under the headline: the picture and the figures.
pub(crate) const BODY_H: i32 = STAGE_H as i32 - HEADLINE_H;

/// Width of the picture, from the left edge of the glass.
///
/// 256 rather than a share of the window, because it is [`scene`]'s art grid
/// times its scale, so the picture has no slack around it. What is left over is
/// what the figures get, and 224 px is what makes `Empty tray, fresh water` fit
/// beside its marker — the longest thing this screen ever has to set in a
/// column.
pub(crate) const SCENE_W: i32 = 256;

/// Left edge of the figures column.
const TEXT_X: i32 = SCENE_W + MARGIN_X;

/// Baseline of the elapsed figure, below the top of the window.
const ELAPSED_DY: i32 = HEADLINE_H + 30;

/// Baseline of the line under it, below the top of the window.
const CAPTION_DY: i32 = ELAPSED_DY + 22;

/// Top of the first checklist row, below the top of the window.
const LIST_DY: i32 = HEADLINE_H + 66;

/// Pitch of the checklist's rows.
const ROW_H: i32 = 18;

/// Baseline of a checklist row's label, below the row's top.
const ROW_BASELINE_DY: i32 = 9;

/// Side of a checklist row's marker.
const MARKER: i32 = 11;

/// Gap between a marker and the label beside it.
const MARKER_GAP: i32 = 8;

/// How far outside a marker the current step's halo is drawn.
///
/// The halo is the blink, and it is a ring *around* the marker rather than a
/// change to the marker itself: a current step that pulsed between filled and
/// hollow would be indistinguishable, for half of every second, from a step
/// that has not happened yet.
const HALO: i32 = 3;

/// Left edge of a checklist row's label.
const LABEL_X: i32 = TEXT_X + MARKER + MARKER_GAP;

/// The tick inside a finished step's marker, as the corners of the 2x2 blocks
/// it is drawn from.
///
/// Blocks rather than a line primitive for the reason [`scene`]'s sprites are
/// blocks: a one-pixel diagonal at this size is a dotted line the panel will
/// not hold.
const TICK: [(i32, i32); 7] = [(2, 4), (3, 5), (4, 6), (5, 5), (6, 4), (7, 3), (8, 2)];

/// The panel's own height, in the landscape presentation every screen is laid
/// out against. [`STAGE_W`] is its width.
const GLASS_H: i32 = 280;

// The furniture's geometry, checked at build time because every number in it
// is a constant.
//
// The two hazard bands are outside the animated window, so they can be painted
// once and left; they frame it evenly (see `HAZARD_BOTTOM_Y`); and the
// stripes are a whole, even period, because half of it is paper and a finer
// one than eight pixels will not survive a DU refresh.
const _: () = assert!(HAZARD_TOP_Y >= GROUND_Y);
const _: () = assert!(HAZARD_TOP_Y + HAZARD_H <= STAGE_Y as i32);
const _: () = assert!(HAZARD_BOTTOM_Y >= STAGE_Y as i32 + STAGE_H as i32);
const _: () = assert!(HAZARD_BOTTOM_Y + HAZARD_H <= GLASS_H);
const _: () = assert!(
    STAGE_Y as i32 - (HAZARD_TOP_Y + HAZARD_H)
        == HAZARD_BOTTOM_Y - (STAGE_Y as i32 + STAGE_H as i32)
);
const _: () = assert!(STRIPE_PERIOD >= 8 && STRIPE_PERIOD % 2 == 0);

// And the window's, for the same reason. The picture and the figures do not
// overlap, the headline and the body are the whole of the window, and no
// marker's halo is drawn over the picture, over the caption above it or over
// the bottom edge.
const _: () = assert!(SCENE_W < STAGE_W as i32 && TEXT_X >= SCENE_W);
const _: () = assert!(BODY_H + HEADLINE_H == STAGE_H as i32);
const _: () = assert!(TEXT_X - HALO >= SCENE_W);
const _: () = assert!(LIST_DY - HALO > CAPTION_DY);
const _: () = assert!(LIST_DY + ROW_H * (STEPS.len() as i32 - 1) + MARKER + HALO <= STAGE_H as i32);

/// Every step, in the order they happen.
const STEPS: [Step; 4] = [Step::Solution, Step::TrayAndWater, Step::Rinse, Step::Done];

/// Where a step sits in [`STEPS`].
///
/// What the checklist compares a row against to decide whether that row is
/// behind, on, or ahead of where the machine is.
pub(crate) const fn index(step: Step) -> usize {
    match step {
        Step::Solution => 0,
        Step::TrayAndWater => 1,
        Step::Rinse => 2,
        Step::Done => 3,
    }
}

/// What the screen calls a programme, in its own headline.
///
/// [`Kind::Unknown`] is not a defensive default: the machine announces that
/// *a* programme is running before it announces which, and a screen that
/// guessed would name the wrong one for the first minutes of every clean.
pub const fn title(kind: Kind) -> &'static str {
    match kind {
        Kind::Descaling => "DESCALING",
        Kind::Cleaning => "CLEANING",
        Kind::Unknown => "CARE PROGRAMME",
    }
}

/// What a programme calls one of its steps.
///
/// The four steps are the same four whichever programme is running — put
/// the agent in, empty the tray and refill, rinse, done — and only the
/// first two are worth naming differently, because only they name a thing
/// the operator has to go and fetch.
const fn step_label(kind: Kind, step: Step) -> &'static str {
    match (kind, step) {
        (Kind::Descaling, Step::Solution) => "Descaling solution",
        (Kind::Cleaning, Step::Solution) => "Cleaning tablet",
        (Kind::Unknown, Step::Solution) => "Programme",
        (Kind::Descaling, Step::TrayAndWater) => "Empty tray, fresh water",
        (Kind::Cleaning, Step::TrayAndWater) => "Empty tray",
        (Kind::Unknown, Step::TrayAndWater) => "Tray and water",
        (_, Step::Rinse) => "Rinse",
        (_, Step::Done) => "Done",
    }
}

/// Bytes a figure may compose into.
///
/// The widest is the ETA caption at a remaining time no care programme will
/// ever reach: `u32::MAX` minutes is `"about 4294967295 min left"`, 25 bytes. A
/// truncated figure would be a lie, so the buffer is sized for the type rather
/// than for the descaler.
const FIELD_LEN: usize = 32;

/// The window's rectangle, in frame coordinates.
///
/// [`super::brewing::stage`] by another name, and the same call: see
/// [`STAGE_X`].
const fn stage() -> Rectangle {
    crate::brewing::stage()
}

/// The window's rectangle, in the partial window's own coordinates.
///
/// [`Point::zero`], because a [`PartialFrame`](epd3in7::PartialFrame) built
/// with `new_landscape(STAGE_X, STAGE_Y, ...)` draws with its origin at the
/// top-left of the window.
const fn window() -> Rectangle {
    Rectangle::new(Point::zero(), Size::new(STAGE_W as u32, STAGE_H as u32))
}

/// Paint the whole screen into `frame`.
///
/// What goes up when the screen is entered, and again whenever the panel owes
/// the glass a whole frame. Every repeat frame in between is [`draw_window`].
#[inline(never)]
pub fn draw<D>(frame: &mut D, l10n: &L10n, view: &CareView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let _ = frame.clear(Tone::Paper.color());

    let theme = &epd_ui::SERIF;
    let (top, _) = layout::take_top(frame.bounding_box(), band::height(theme));
    band::draw(frame, theme, l10n, top, &view.band);

    draw_furniture(frame, theme);
    draw_stage(frame, theme, stage(), view);
}

/// Paint the window, and only the window, into a window-local frame.
///
/// The animation's ordinary frame, and the same bargain
/// [`super::brewing::draw_window`] strikes: one [`draw_stage`] drawn at two
/// rectangles that are the same four constants read twice, so a frame that
/// arrives windowed and a frame that arrives whole cannot put a pixel in two
/// different places.
///
/// No [`L10n`], for the same reason its twin takes none: nothing inside the
/// window is a date, a clock or an age, and the two figures it does compose are
/// a count of minutes each.
#[inline(never)]
pub fn draw_window<D>(frame: &mut D, view: &CareView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    draw_stage(frame, &epd_ui::SERIF, window(), view);
}

/// Everything on the glass that does not change for the whole programme: the
/// inked ground, both hazard bands, and the label set into the upper one.
#[inline(never)]
fn draw_furniture<D>(frame: &mut D, theme: &Theme)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let glass = frame.bounding_box();
    let height = i32::try_from(glass.size.height).unwrap_or(0) - GROUND_Y;
    fill(
        frame,
        Rectangle::new(
            Point::new(0, GROUND_Y),
            Size::new(glass.size.width, u32::try_from(height).unwrap_or(0)),
        ),
        Tone::Ink,
    );

    hazard(frame, HAZARD_TOP_Y);
    hazard(frame, HAZARD_BOTTOM_Y);
    draw_label(frame, theme);
}

/// One band of diagonal stripes, from `top`.
///
/// Drawn as a run of paper per row rather than as sloped shapes, each row
/// offset one pixel from the one above: the slope is exactly 45 degrees, every
/// edge lands on a whole pixel, and nothing here depends on how a primitive
/// rounds.
#[inline(never)]
fn hazard<D>(frame: &mut D, top: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let width = i32::from(STAGE_W);
    let run = STRIPE_PERIOD / 2;
    for row in top..top + HAZARD_H {
        let mut x = -row.rem_euclid(STRIPE_PERIOD);
        while x < width {
            let from = x.max(0);
            let to = (x + run).min(width);
            if to > from {
                fill(
                    frame,
                    Rectangle::new(
                        Point::new(from, row),
                        Size::new(u32::try_from(to - from).unwrap_or(0), 1),
                    ),
                    Tone::Paper,
                );
            }
            x += STRIPE_PERIOD;
        }
    }
}

/// The `NOT AVAILABLE` sign set into the upper hazard band.
///
/// A solid paper box with ink type in it, the one thing on this screen drawn
/// the way the rest of the panel is drawn: a sign taped over the stripes.
#[inline(never)]
fn draw_label<D>(frame: &mut D, theme: &Theme)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let width = epd_ui::text_width(theme.label, NOT_AVAILABLE) + 2 * LABEL_PAD;
    let left = (i32::from(STAGE_W) - width) / 2;
    let top = HAZARD_TOP_Y + LABEL_INSET;
    fill(
        frame,
        Rectangle::new(
            Point::new(left, top),
            Size::new(
                u32::try_from(width).unwrap_or(0),
                u32::try_from(HAZARD_H - 2 * LABEL_INSET).unwrap_or(0),
            ),
        ),
        Tone::Paper,
    );
    epd_ui::text(
        frame,
        theme.label,
        NOT_AVAILABLE,
        Point::new(i32::from(STAGE_W) / 2, top + LABEL_BASELINE_DY),
        HorizontalAlignment::Center,
        Tone::Ink,
    );
}

/// The window's contents, into whichever of the two targets is being painted.
///
/// `area` is the window's rectangle *in that target's coordinates*; every split
/// inside it is applied here so that neither caller can split differently. The
/// ink fill comes first because a partial frame is its own buffer rather than a
/// view onto [`draw`]'s, and it arrives holding the last tick.
#[inline(never)]
fn draw_stage<D>(target: &mut D, theme: &Theme, area: Rectangle, view: &CareView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    fill(target, area, Tone::Ink);

    epd_ui::text(
        target,
        theme.metric_small,
        title(view.kind),
        area.top_left + Point::new(MARGIN_X, TITLE_DY),
        HorizontalAlignment::Left,
        Tone::Paper,
    );

    scene::draw(
        target,
        Rectangle::new(
            area.top_left + Point::new(0, HEADLINE_H),
            Size::new(
                u32::try_from(SCENE_W).unwrap_or(0),
                u32::try_from(BODY_H).unwrap_or(0),
            ),
        ),
        view.frame() as usize,
        view.blink(),
    );

    draw_figures(target, theme, area, view);
    draw_checklist(target, theme, area, view);
}

/// The elapsed time as the big figure, and the ETA under it.
#[inline(never)]
fn draw_figures<D>(target: &mut D, theme: &Theme, area: Rectangle, view: &CareView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let mins = view.elapsed_mins();
    let elapsed = elapsed_figure(mins);
    epd_ui::text(
        target,
        // Words in the display face's smaller cut, a figure in the metric one:
        // `just started` set at the size `18 min` is set at is 175 px of
        // headline saying nothing a reader can act on.
        if mins == 0 {
            theme.subtitle
        } else {
            theme.metric
        },
        elapsed.as_str(),
        area.top_left + Point::new(TEXT_X, ELAPSED_DY),
        HorizontalAlignment::Left,
        Tone::Paper,
    );

    epd_ui::text(
        target,
        theme.caption,
        caption(view).as_str(),
        area.top_left + Point::new(TEXT_X, CAPTION_DY),
        HorizontalAlignment::Left,
        Tone::Paper,
    );
}

/// The four steps, with the one the machine is on marked.
#[inline(never)]
fn draw_checklist<D>(target: &mut D, theme: &Theme, area: Rectangle, view: &CareView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let here = index(view.step);
    for step in STEPS {
        let index = index(step);
        let top =
            area.top_left + Point::new(TEXT_X, LIST_DY + ROW_H * i32::try_from(index).unwrap_or(0));

        if index < here {
            marker_done(target, top);
        } else if index == here {
            marker_here(target, top, view.blink());
        } else {
            outline(
                target,
                Rectangle::new(top, Size::new(MARKER as u32, MARKER as u32)),
            );
        }

        epd_ui::text(
            target,
            theme.caption,
            step_label(view.kind, step),
            area.top_left + Point::new(LABEL_X, top.y - area.top_left.y + ROW_BASELINE_DY),
            HorizontalAlignment::Left,
            Tone::Paper,
        );
    }
}

/// A finished step: a solid marker with a tick punched out of it.
#[inline(never)]
fn marker_done<D>(target: &mut D, top: Point)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    fill(
        target,
        Rectangle::new(top, Size::new(MARKER as u32, MARKER as u32)),
        Tone::Paper,
    );
    for (dx, dy) in TICK {
        fill(
            target,
            Rectangle::new(top + Point::new(dx, dy), Size::new(2, 2)),
            Tone::Ink,
        );
    }
}

/// The step the machine is on: a solid marker, haloed on the lit tick.
#[inline(never)]
fn marker_here<D>(target: &mut D, top: Point, lit: bool)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    fill(
        target,
        Rectangle::new(top, Size::new(MARKER as u32, MARKER as u32)),
        Tone::Paper,
    );
    if lit {
        outline(
            target,
            Rectangle::new(
                top - Point::new(HALO, HALO),
                Size::new((MARKER + 2 * HALO) as u32, (MARKER + 2 * HALO) as u32),
            ),
        );
    }
}

/// A one-pixel paper outline around `area`.
#[inline(never)]
fn outline<D>(target: &mut D, area: Rectangle)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let _ = area
        .into_styled(PrimitiveStyle::with_stroke(Tone::Paper.color(), 1))
        .draw(target);
}

/// A solid rectangle in one tone.
#[inline(never)]
fn fill<D>(target: &mut D, area: Rectangle, tone: Tone)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let _ = area
        .into_styled(PrimitiveStyle::with_fill(tone.color()))
        .draw(target);
}

/// How long it has been going, as the big figure says it.
///
/// Its own non-generic function so that its `write!` does not put
/// [`core::fmt`]'s scaffolding in a frame that is instantiated once per draw
/// target — the trade [`super::brewing::figures`] makes, made once here.
#[inline(never)]
fn elapsed_figure(mins: u32) -> String<FIELD_LEN> {
    let mut out = String::new();
    if mins == 0 {
        let _ = out.push_str("just started");
    } else {
        let _ = write!(out, "{mins} min");
    }
    out
}

/// The line under the figure: how much longer, or why nobody can say.
///
/// Every wording is a hedge. A remaining time is the machine's
/// programme length minus a stopwatch, which is a guess — so it is rounded to
/// whole minutes and always carries `about`. When there is no guess to make the
/// line says what is true instead of saying nothing: the machine is waiting for
/// somebody to empty a tray, or the rinse is the last of it, or it is over.
#[inline(never)]
fn caption(view: &CareView) -> String<FIELD_LEN> {
    let mut out = String::new();
    match (view.step, view.eta_mins()) {
        // Finished outranks any clock still running: a screen that offered a
        // remaining time under the word `Done` would be arguing with itself.
        (Step::Done, _) => {
            let _ = out.push_str("finished");
        }
        (_, Some(mins)) => {
            let _ = write!(out, "about {mins} min left");
        }
        (Step::TrayAndWater, None) => {
            let _ = out.push_str("waiting for you");
        }
        (Step::Rinse, None) => {
            let _ = out.push_str("almost done");
        }
        (Step::Solution, None) => {
            let _ = out.push_str("time unknown");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::{CARE_FRAMES, CARE_TICKS_PER_FRAME, CARE_TITLE};
    use epd_ui::{SERIF, line_extent, text_width};

    /// Every programme, for the tests that sweep them.
    const KINDS: [Kind; 3] = [Kind::Descaling, Kind::Cleaning, Kind::Unknown];

    /// The glass's width, as every number in this module is measured against
    /// it. Its height is [`GLASS_H`].
    const GLASS_W: i32 = STAGE_W as i32;

    /// The ground starts clear of the band and of the lip under it, and the two
    /// rows between them are the rule that keeps a black screen from swallowing
    /// a black band.
    #[test]
    fn the_ground_clears_the_band() {
        let band = band::height(&SERIF);
        assert!(GROUND_Y > band, "the ground is drawn over the band");
        assert_eq!(
            GROUND_Y - band,
            5,
            "the band's lip is 3 rows and the rule under it is 2"
        );
    }

    /// The sign fits inside the band it is set into, and on the glass.
    #[test]
    fn the_label_fits_its_band() {
        let width = text_width(SERIF.label, NOT_AVAILABLE) + 2 * LABEL_PAD;
        assert!(
            width < GLASS_W - 2 * MARGIN_X,
            "the sign is {width} px wide"
        );
        let (rise, drop) = line_extent(SERIF.label);
        assert!(LABEL_BASELINE_DY >= rise);
        assert!(LABEL_BASELINE_DY + drop <= HAZARD_H - 2 * LABEL_INSET);
    }

    /// Every headline fits the width of the window.
    ///
    /// The reason the headline is a headline rather than the figures column's
    /// heading: `CARE PROGRAMME` is wider than any column this layout can
    /// spare. The second half of this is what says so, and if it ever stops
    /// holding the title belongs in the column.
    #[test]
    fn every_headline_fits_the_window() {
        for kind in KINDS {
            let width = text_width(SERIF.metric_small, title(kind));
            assert!(
                MARGIN_X + width <= GLASS_W - MARGIN_X,
                "{:?}'s title is {width} px wide",
                kind
            );
        }
        let longest = KINDS
            .into_iter()
            .map(|kind| text_width(SERIF.metric_small, title(kind)))
            .max()
            .unwrap_or(0);
        assert!(
            TEXT_X + longest > GLASS_W - MARGIN_X,
            "the titles now fit the figures column, where they belong"
        );
    }

    /// Every step label fits beside its marker, for every programme.
    #[test]
    fn every_step_label_fits_its_column() {
        for kind in KINDS {
            for step in STEPS {
                let label = step_label(kind, step);
                let width = text_width(SERIF.caption, label);
                assert!(
                    LABEL_X + width <= GLASS_W - MARGIN_X,
                    "{label:?} is {width} px wide"
                );
            }
        }
    }

    /// Every figure and every caption fits the column too.
    ///
    /// Swept over the wordings rather than over a fixture, because what has to
    /// fit is the *widest* thing each line can ever say and no fixture is
    /// obliged to be it.
    #[test]
    fn every_figure_fits_its_column() {
        let room = GLASS_W - MARGIN_X - TEXT_X;
        for mins in [0, 1, 14, 999] {
            let figure = elapsed_figure(mins);
            let font = if mins == 0 {
                SERIF.subtitle
            } else {
                SERIF.metric
            };
            let width = text_width(font, figure.as_str());
            assert!(width <= room, "{figure:?} is {width} px wide");
        }
        for kind in KINDS {
            for step in STEPS {
                for eta in [None, Some(0), Some(60), Some(59 * 60)] {
                    let view = view(kind, step, 14 * 60, eta);
                    let line = caption(&view);
                    let width = text_width(SERIF.caption, line.as_str());
                    assert!(width <= room, "{line:?} is {width} px wide");
                }
            }
        }
    }

    /// The last checklist label's descender is inside the window, so a windowed
    /// tick redraws all of it. The rest of the checklist's geometry is checked
    /// where it is written; this is the half that depends on a face.
    #[test]
    fn the_last_checklist_row_fits_the_window() {
        let (_, drop) = line_extent(SERIF.caption);
        let last = LIST_DY + ROW_H * (STEPS.len() as i32 - 1);
        assert!(last + ROW_BASELINE_DY + drop <= i32::from(STAGE_H));
    }

    /// Once a minute is the most this screen can ask the panel for on account
    /// of its figures, and once every [`CARE_TICKS_PER_FRAME`] ticks on account
    /// of its picture — but the blink is every tick, and that is the floor.
    #[test]
    fn the_content_hash_moves_with_what_is_drawn() {
        let base = view(Kind::Descaling, Step::Solution, 14 * 60, Some(26 * 60));
        let mut same = base;
        // A second inside the same minute, on the same beat, is the same glass.
        same.elapsed_secs += 1;
        assert_eq!(base.content(), same.content());

        for changed in [
            CareView {
                elapsed_secs: 15 * 60,
                ..base
            },
            CareView {
                eta_secs: Some(25 * 60),
                ..base
            },
            CareView {
                step: Step::Rinse,
                ..base
            },
            CareView {
                kind: Kind::Cleaning,
                ..base
            },
            CareView {
                beat: base.beat + 1,
                ..base
            },
            CareView {
                beat: base.beat + CARE_TICKS_PER_FRAME * 2,
                ..base
            },
        ] {
            assert_ne!(base.content(), changed.content());
        }

        // A whole cycle of the picture *and* of the blink is the same glass
        // again. Twice the scene's cycle, because the blink's is two ticks and
        // the scene's is an odd number of them.
        let cycled = CareView {
            beat: base.beat + CARE_TICKS_PER_FRAME * CARE_FRAMES * 2,
            ..base
        };
        assert_eq!(base.content(), cycled.content());
    }

    /// An ETA is never rounded down to nothing, and never claims a precision
    /// the word `about` is not covering.
    #[test]
    fn an_eta_rounds_to_whole_minutes_and_floors_at_one() {
        let at = |secs| view(Kind::Descaling, Step::Solution, 0, Some(secs)).eta_mins();
        assert_eq!(at(0), Some(1));
        assert_eq!(at(20), Some(1));
        assert_eq!(at(89), Some(1));
        assert_eq!(at(90), Some(2));
        assert_eq!(at(26 * 60), Some(26));
    }

    /// The band's own word for this screen is the category, not the programme,
    /// and it is short enough to leave the band's centred date alone.
    ///
    /// Measured against the longest title already on the panel rather than
    /// against a pixel count: what the left cluster has room for is a
    /// `StatusBar`'s business, and `BREWING` is the widest word it is known to
    /// carry beside a machine state and a date.
    #[test]
    fn the_band_says_what_kind_of_screen_this_is() {
        assert!(!CARE_TITLE.is_empty());
        for kind in KINDS {
            assert_ne!(CARE_TITLE, title(kind));
        }
        assert!(
            text_width(SERIF.caption, CARE_TITLE)
                <= text_width(SERIF.caption, crate::view::BREWING_TITLE),
            "{CARE_TITLE:?} crowds the date in the band"
        );
    }

    /// One view, for a test that only cares about some of it.
    fn view(kind: Kind, step: Step, elapsed_secs: u32, eta_secs: Option<u32>) -> CareView {
        CareView {
            band: crate::view::Band::of(Some(CARE_TITLE), true, Some(12), Some(0), 3, false),
            kind,
            step,
            elapsed_secs,
            eta_secs,
            beat: 0,
        }
    }
}
