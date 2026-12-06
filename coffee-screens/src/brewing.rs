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
//! # A picture and a caption, and nothing else
//!
//! What fills the stage is one of [`scenes`]' pixel-art scenes — Clawd cranking
//! a burr grinder, or a glass machine plumbing coffee across the counter —
//! picked per brew by [`Scene::of`] and playing the phase the machine is
//! actually in. Under it are two lines: the phase as a solid badge beside the
//! product's name, and the figures below that. Air above the picture, air under
//! the caption, and that is the whole screen.
//!
//! **Every word on it is about the coffee.** There was a two-line prelude above
//! the picture once ("this screen came up on its own"), and a footer line under
//! it ("the dashboard comes back on its own"), and they were deleted rather than
//! rewritten: this screen is read hundreds of times by the two or three people
//! who live with the machine, and prose explaining what the panel is doing is
//! prose they have already read. The behaviours are still there — the screen
//! still takes the glass by itself, still leaves when the brew does, still goes
//! away early on a press of BOOT — they are simply no longer narrated. What the
//! glass owed a first-time reader, [`super::provisioning`]'s honesty line still
//! owes them; a screen that is up for thirty seconds a dozen times a day does
//! not.
//!
//! [`coffee_core::brew`] publishes every quantitative field as an `Option`, and
//! the reason is not defensiveness: a dongle that does not serve the PROGRESS
//! characteristic can say "something is being dispensed" and nothing else. So
//! the numbers handed to a scene, and the figures printed under it, have two
//! faces, and which one is drawn is decided by the data rather than by a
//! setting:
//!
//! - **Measured** — there is a percentage, so the mug fills with it, the
//!   machine's pipe carries a front that really is how far along the coffee is,
//!   and the figures line prints that percentage and the millilitres behind it.
//! - **Blind** — there is no percentage, so **nothing on the glass encodes
//!   one**. The scene is handed `Scene::blind_fill`, a constant: the level sits
//!   where it sat at the first second, the figures line prints nothing at all —
//!   a name, a phase and an elapsed second are the whole caption — and
//!   everything that moves, a crank, a flame, a dashed pour, cycles with the
//!   four-beat [`BrewingView::beat`] and asserts only that the board is still
//!   watching. A spinner that quietly implied a percentage the firmware does
//!   not have would be the one dishonest pixel on this panel.
//!
//! [`Brew::Done`] is a third state rather than a third face: it keeps whichever
//! face the brew was being drawn with — a full fill, or the same constant one —
//! plays the scene's own celebration, and swaps the phase badge for `ENJOY`.
//! Which face that is comes from the product code [`Brew::Done`] carries,
//! because a product code is exactly the thing only the PROGRESS payload knows
//! (see [`stage_of`]). A measured face that also has a whole-product
//! [`Brew::Done::volume_ml`] prints it in the same column the in-progress
//! millilitres just vacated (see [`draw_figures`]).
//!
//! # Why the figures sit in fixed columns
//!
//! The caption's second line is not one string. Each figure — percentage,
//! millilitres, beans — is drawn at a column of its own ([`PERCENT_R`],
//! [`VOLUME_X`], [`BEANS_X`]) wide enough for the widest thing that figure can
//! ever say, and the elapsed second is right-aligned against the far margin.
//! That costs a few pixels of air between short figures and buys the one
//! property a screen somebody is *watching* needs: **nothing on it moves except
//! the thing that changed.** A brew that loses its percentage mid-pour, a
//! celebration that grows a bean count, a `9%` that becomes `10%`, a phase word
//! that goes from `BREWING` to `ENJOY` — none of them slide anything sideways.
//! The percentage is the one field aligned from the right, because the caption
//! face advances every digit by the same nine pixels: `40%` and `100%` therefore
//! end on the same pixel, and the separator after them never twitches.
//!
//! The phase badge gets its own gutter ([`BADGE_ROOM`]) for the same reason, and
//! the caption's two lines both start where that gutter ends — so the pill sits
//! in a label column with the name and the figures ranged off one edge.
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
//! - Nothing outside the stage may move while this screen is up, so the whole
//!   caption is *inside* it — badge, name, figures, elapsed second. The name is
//!   in there not because it changes often but because it can: a second brew
//!   pressed during the celebration replaces it ([`coffee_core::brew`]'s tracker
//!   allows exactly that), and a name left outside the window would then name
//!   the previous coffee until something else forced a full refresh. The scene
//!   is inside it for the same reason twice over — it is the only thing here
//!   that animates, and a second brew picks a new one.
//! - What is *not* in the stage is the air. The band above and the paper above
//!   and below the picture are outside the window, which is why the composition
//!   can be generous with white without a windowed tick paying for a byte of it.
//!
//! # Stack discipline
//!
//! One `#[inline(never)]` function per section, as [`epd_ui`]'s docs require of
//! callers and as [`super::provisioning`] and [`super::dashboard`] do — plus two
//! more inside the caption, which are the formatter's rather than the glyph
//! walker's: composing the figures is split off the generic drawing
//! ([`figures`]) and split again per pair of `write!`s ([`write_volume`]),
//! because a `write!` costs a few hundred bytes of [`core::fmt`] scaffolding in
//! whatever frame it is written in and this crate denies
//! `clippy::large_stack_frames`.

use core::fmt::Write as _;

use coffee_core::brew::{Brew, Phase};
use coffee_core::label;
use coffee_l10n::L10n;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;
use epd_ui::{Badge, HorizontalAlignment, Theme, Tone, ToneColor, layout};
use heapless::String;
use jura_protocol::stats::product_name_ef562;

use crate::band;
use crate::strength;
use crate::view::BrewingView;

/// The pixel-art scenes the stage is drawn from.
///
/// The gallery: what a scene is, why it is built out of blocks a panel cannot
/// dither away, and [`Scene`] — which one a brew gets, and how a percentage
/// becomes the units each scene fills itself in.
///
/// Crate-private, like [`crate::band`], with one name re-exported: [`Scene`] is
/// what a caller outside this crate names a scene with (a fixture asking for
/// one, a gallery filing a picture under it), and a sprite grid is not. Inside
/// the crate [`crate::care`] reaches in for [`scenes::Canvas`], which is the
/// blitter every art-pixel picture on this panel is drawn through.
pub(crate) mod scenes;

pub use scenes::{Scene, Vessel, vessel_of};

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

/// Inset from the glass to the content, matching [`super::status`]'s and the
/// band's own text padding, so the badge's left edge sits under `BREWING`'s.
const MARGIN_X: i32 = 10;

/// Left edge of the animated stage. Zero: the stage spans the glass, so that
/// the only thing the partial window has to get right is the vertical extent.
pub const STAGE_X: u16 = 0;
/// Top of the animated stage.
///
/// **A multiple of 8, and required to stay one** — see the module docs.
///
/// 64 leaves 39 rows of paper between the band (25 rows) and the picture, which
/// is within one row of the 40 left under the caption: the composition is
/// centred in the glass below the band, and this const and [`STAGE_H`] are
/// where that centring is spelled. It used to be 96, because two lines of
/// prelude lived in the gap.
pub const STAGE_Y: u16 = 64;
/// Width of the animated stage: the whole panel.
pub const STAGE_W: u16 = 480;
/// Height of the animated stage.
///
/// **A multiple of 8, and required to stay one** — see the module docs. It is
/// [`SCENE_H`] plus [`CAPTION_H`], and nothing else: the air around the picture
/// is deliberately *outside* the window (see the module docs), so it costs a
/// windowed tick nothing.
///
/// It has grown twice. 112 when the stage was the scene alone, 144 when the
/// caption was one row of small type, 176 now that the caption is a name over
/// its figures. A tick costs 480 x 176 / 8 = 10 560 bytes of SPI, up from
/// 8 640 — the price of the product name being readable from where somebody is
/// standing.
///
/// A sum rather than a literal, and the two addends are where an edit belongs:
/// the picture's height is not a judgement call ([`SCENE_H`]) and the caption's
/// is ([`CAPTION_H`]), so the only number a person picks is the one they are
/// actually choosing.
pub const STAGE_H: u16 = (SCENE_H + CAPTION_H) as u16;

/// How much of the stage the scene gets, from its top.
///
/// The rest is [`draw_caption`]'s [`CAPTION_H`]. Spelled as the art grid's own
/// height times the scale it was drawn at rather than as 112, because that is
/// what the number is and the alternative is not a judgement call:
/// [`Canvas::fit`](scenes::Canvas::fit) takes the largest whole scale that
/// fits, so a row less would drop every scene to three-quarter size and sit it
/// in a 60 px frame of paper, and a row more would waste the row.
pub(crate) const SCENE_H: i32 = scenes::ART_H * scenes::SCALE;

/// How much of the stage the caption gets, under the scene.
///
/// A multiple of 8 like [`SCENE_H`], so that [`STAGE_H`] is one too and the
/// partial window the firmware opens over it is byte-aligned. 64 is the two
/// lines and the air that separates them from the picture: [`FIGURES_DY`] plus
/// the caption face's descender comes to 55, and the nine rows spare are what
/// buys the alignment without crowding a `g`.
const CAPTION_H: i32 = 64;

/// Baseline of the caption's first line — badge and product name — below the
/// caption's own top.
///
/// The subtitle face rises 18 px, so this puts the name's cap line 12 rows
/// under the last row of art. Twelve rather than six: the gap between a picture
/// and its caption is the thing that makes it read as a caption rather than as
/// a label stuck to the bottom of the frame.
const NAME_DY: i32 = 30;
/// Baseline of the caption's second line, the figures, below the caption's top.
///
/// A 22 px pitch off [`NAME_DY`], which is [`Theme`]'s own step from a small
/// line to a subtitle-sized one ([`Theme::kv_key_dy`] to
/// [`Theme::kv_value_dy`]) taken in the other direction, plus the two rows the
/// name's descender wants.
const FIGURES_DY: i32 = NAME_DY + 22;

/// Top of the phase badge, below the caption's top.
///
/// Aligns the pill's box with the name's cap box rather than their baselines: a
/// badge's label is centred inside its own pill, so lining the two *baselines*
/// up would leave the pill hanging six rows below the name it stands beside.
const BADGE_DY: i32 = NAME_DY - 18;
/// The gutter the phase badge is given, before the caption's text column.
///
/// Fixed rather than measured, because the two lines beside it must not move
/// when the phase word changes underneath them: `HEATING UP` is 87 px and
/// `ENJOY` is 52, and a name that slid sideways every time the machine changed
/// phase would be the most distracting thing on a screen somebody is watching.
///
/// 112 is the widest badge plus 25 px of air, and it is also as wide as this
/// gutter can get: the longest name the EF562 table has (`Hotwater Portion
/// (Green tea)`) is 341 px in the subtitle face, and 10 + 112 + 341 is 463 —
/// seven rows short of the right margin.
const BADGE_ROOM: i32 = 112;

/// Right edge of the percentage's column, from the text column's left edge.
///
/// The one figure aligned from the right, and the caption face's tabular digits
/// are what make it worth doing — see the module docs. 36 px is `100%`'s own
/// width, the widest a percentage can be.
const PERCENT_R: i32 = 36;
/// Left edge of the millilitres' column, from the text column's left edge.
///
/// Eight rows of air after the widest percentage. The separator dot leads the
/// figure rather than trailing the one before it, which is what lets a blind
/// brew draw no figures at all without leaving a dot behind.
const VOLUME_X: i32 = PERCENT_R + 8;
/// Left edge of the bean count's column, from the text column's left edge.
///
/// [`VOLUME_X`] plus the widest volume that can be drawn *beside* a bean count,
/// plus the same eight rows of air — and the qualifier is the whole of why this
/// is 69 and not 111. The volume column takes two forms, and they belong to two
/// different states: the dispensed/target pair is [`Brew::Active`]'s and is the
/// wider (`· 150 / 200 ml`, 103 px), the whole-product figure is
/// [`Brew::Done`]'s and is the narrower (`· 999 ml`, 61 px). Beans are
/// [`Brew::Done`]'s alone — [`Brew::strength_half_beans`] is `None` for anything
/// still running — so the pair and this column are never neighbours, and sizing
/// against the form that *is* a neighbour is what keeps the celebration's three
/// figures reading as one line rather than as a table with a hole in it. The
/// tests pin the exclusivity that makes that safe.
const BEANS_X: i32 = VOLUME_X + 61 + 8;

/// What leads every figure but the first.
///
/// The middle dot the dashboard's ticker and the band's own clusters part their
/// items with, so a reader who has learnt one has learnt all three. Inside
/// Latin-1, which is as far as the theme's `_tf` font cuts reach.
const SEPARATOR: &str = "· ";

/// What a product code nobody has a name for is called.
///
/// Not "product 0x2f", which is what the dashboard's ticker prints: the ticker
/// is a log and a reader comparing it against a capture wants the code, whereas
/// this names the cup that is filling up on the glass right now. The article
/// carries the not-knowing: at caption size a lowercase "coffee" was enough to
/// keep it apart from product 0x03's "Coffee", but as a headline that reads as
/// a typo of the product, and "a coffee" cannot be mistaken for one.
const UNNAMED: &str = "a coffee";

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
/// with `product: None` and therefore finishes on the blind face, which is the
/// same face it was being drawn with a second earlier.
#[derive(Clone, Copy)]
enum Stage {
    /// A percentage, and millilitres when the payload carried them.
    Measured {
        percent: u8,
        millilitres: Option<(u16, u16)>,
    },
    /// No number at all.
    Blind,
}

impl Stage {
    /// How full to draw `scene`, in that scene's own units.
    ///
    /// The whole of what this screen tells a scene about *how far along* the
    /// brew is, and the one place the module's honesty rule is actually
    /// enforced: a measured face converts its percentage, a blind one hands
    /// over a constant that no argument of this function can move. See
    /// [`Scene::blind_fill`].
    ///
    /// `vessel` is the denominator rather than the numerator — how many rows
    /// there are to fill, not how many are filled — and it comes from the
    /// product code, which is a fact about the brew and not about its progress.
    const fn fill(self, scene: Scene, vessel: Vessel) -> scenes::Fill {
        match self {
            Self::Measured { percent, .. } => scene.measured_fill(vessel, percent),
            Self::Blind => scene.blind_fill(vessel),
        }
    }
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
        // Finished, and it was the payload that said so: everything full.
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
    let (top, _) = layout::take_top(frame.bounding_box(), band::height(theme));
    band::draw(frame, theme, l10n, top, &view.band);

    draw_stage(frame, theme, stage(), view);
}

/// Paint the stage, and only the stage, into a window-local frame.
///
/// The animation's ordinary frame: the firmware's display task hands this a
/// [`PartialFrame`](epd3in7::PartialFrame) built over [`STAGE_X`] and friends
/// and pushes the result through the panel's windowed partial path, so a tick
/// costs 8.4 KiB of SPI and a DU refresh of one band of glass rather than a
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
/// split inside it is applied here so neither caller can split differently.
///
/// The scene is handed the raw top of that rectangle rather than an inset one:
/// it centres its own art grid and clips at its own edges, so a margin here
/// would only make the picture smaller. The caption underneath is inset to
/// [`MARGIN_X`], because it is words and words line up with the band's.
#[inline(never)]
fn draw_stage<D>(target: &mut D, theme: &Theme, area: Rectangle, view: &BrewingView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let stage = stage_of(view.brew);
    let scene = view.scene();
    // The cup on the glass is the cup the machine is filling: the product code
    // as a shape, above the same code as a word in the caption. A brew with no
    // code — every brew tracked off the status bits — gets the mug, which is
    // what this screen drew before it could tell.
    let vessel = vessel_of(product_code(view.brew));
    let (art, caption) = layout::take_top(area, SCENE_H);

    scene.draw(
        target,
        art,
        scene_phase(view.brew),
        view.beat(),
        vessel,
        stage.fill(scene, vessel),
    );
    draw_caption(
        target,
        theme,
        layout::inset_xy(caption, MARGIN_X, 0),
        view,
        stage,
    );
}

/// Which of a scene's four arrangements to play.
///
/// [`Brew::Done`] has no phase and borrows the last one, [`Phase::Finishing`],
/// which is every scene's celebration — confetti, or a flag over a steaming
/// cup. That is the same substitution [`phase_word`] makes for the badge, so
/// the picture and the word cannot disagree about whether the coffee is ready.
const fn scene_phase(brew: Brew) -> Phase {
    match brew {
        Brew::Active { phase, .. } => phase,
        // Not reachable while this screen is up; see [`phase_word`].
        Brew::Done { .. } | Brew::Idle => Phase::Finishing,
    }
}

/// The caption under the picture: the phase as a solid badge, what is being
/// made, and every figure the payload actually carried.
///
/// Two lines, and the split between them is the split between words and
/// numbers. The first is the badge and the product's name — the name in the
/// subtitle face, which is what [`KeyValue`](epd_ui::KeyValue) sets a *value*
/// in on every other screen, because "Espresso" is the headline here and it
/// spent a while set in caption type beside its own figures as though it were
/// one of them. The second is the figures, in caption type, each in its own
/// column ([`draw_figures`]), with the elapsed second ranged right against the
/// margin.
///
/// The badge is solid, which is the one weight in [`epd_ui`] that survives the
/// fold to black and white unchanged — and this is the word somebody glances up
/// from their cup to read.
///
/// Everything here is [`Tone::Ink`]. The hierarchy is carried by size and by
/// the badge's fill, never by a grey: a mid-tone glyph has no anti-aliasing to
/// hold its edges at this pitch (see [`Tone::Muted`]'s own docs), and this
/// screen is drawn in black and white on the panel anyway, where a grey would
/// fold back to ink and take the hierarchy with it.
#[inline(never)]
fn draw_caption<D>(frame: &mut D, theme: &Theme, area: Rectangle, view: &BrewingView, stage: Stage)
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

    let text_x = area.top_left.x + BADGE_ROOM;
    epd_ui::text(
        frame,
        theme.subtitle,
        product_name(view.brew),
        Point::new(text_x, area.top_left.y + NAME_DY),
        HorizontalAlignment::Left,
        Tone::Ink,
    );

    let figures_y = area.top_left.y + FIGURES_DY;
    draw_figures(frame, theme, Point::new(text_x, figures_y), view.brew, stage);

    let mut elapsed = String::<FIELD_LEN>::new();
    let _ = write!(elapsed, "{} s", view.elapsed());
    epd_ui::text(
        frame,
        theme.caption,
        elapsed.as_str(),
        Point::new(layout::right(area), figures_y),
        HorizontalAlignment::Right,
        Tone::Ink,
    );
}

/// The figures line: every number the payload actually carried, each at its own
/// column.
///
/// Three placed fields rather than one composed string, and the module docs say
/// why at length: a figure that appears or disappears mid-brew, or grows a
/// digit, must not move the ones beside it. A blind brew draws none of them and
/// the line is simply empty — which is the honest thing for it to be, and is
/// also why the separator dot leads a figure instead of trailing the one before
/// it.
///
/// The composing is [`figures`]'s and the placing is this function's, and the
/// split is not cosmetic: see [`figures`].
#[inline(never)]
fn draw_figures<D>(frame: &mut D, theme: &Theme, at: Point, brew: Brew, stage: Stage)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    for (field, &(dx, align)) in figures(brew, stage).iter().zip(&COLUMNS) {
        if field.is_empty() {
            continue;
        }
        epd_ui::text(
            frame,
            theme.caption,
            field.as_str(),
            Point::new(at.x + dx, at.y),
            align,
            Tone::Ink,
        );
    }
}

/// Where each of [`figures`]' three fields goes, and which edge it is ranged
/// off.
///
/// One table beside one array, so the order of the figures is stated once
/// instead of being implied by the order of three drawing calls.
const COLUMNS: [(i32, HorizontalAlignment); 3] = [
    (PERCENT_R, HorizontalAlignment::Right),
    (VOLUME_X, HorizontalAlignment::Left),
    (BEANS_X, HorizontalAlignment::Left),
];

/// The figures line's three fields, composed but not yet placed: the
/// percentage, the millilitres and the bean count, in that order. An empty
/// field is one with nothing to say.
///
/// Split out of [`draw_figures`] and deliberately *not* generic, which is a
/// stack-frame decision rather than a tidiness one. Every `write!` costs a few
/// hundred bytes of [`core::fmt`] scaffolding in whatever frame it is written
/// in, and this module's crate denies `clippy::large_stack_frames`: composing
/// inside the generic drawing function put that cost in *every* draw target the
/// screen is instantiated for and over the budget in each. Splitting it out
/// again for [`write_volume`] is the same trade one level further down — three
/// `write!`s in one frame is itself over the line. This is the bargain
/// [`epd_ui::text`] strikes for the glyph walker, made twice for the formatter.
///
/// The step's volume is absent rather than guessed: `dispensed_ml` is per
/// *step*, so a doppio's second shot restarts it, and a line that invented a
/// whole-product total would be wrong exactly once per double. Under 1000 and a
/// percentage besides, so `write!` rather than [`L10n::write_grouped`] — the
/// same trade [`super::dashboard`] makes for its hour counts.
///
/// [`Brew::Done`] carries no `dispensed`/`target` pair — the payload that held
/// them has already cleared — but it does carry the whole-product measurement
/// [`Brew::Done::volume_ml`] tallies across every step, so the celebration gets
/// its own figure rather than losing the millilitres this brew had a moment
/// earlier. Same column, same trailing `ml`, one number instead of two because
/// there is no longer a target to measure it against.
#[inline(never)]
fn figures(brew: Brew, stage: Stage) -> [String<FIELD_LEN>; 3] {
    let mut fields = [String::new(), String::new(), String::new()];
    let Stage::Measured {
        percent,
        millilitres,
    } = stage
    else {
        return fields;
    };

    let [percentage, volume, beans] = &mut fields;
    let _ = write!(percentage, "{percent}%");
    write_volume(volume, brew, millilitres);

    // The grounds behind it all, once there is a whole brew to weigh them for
    // (`Brew::strength_half_beans` is `None` until then). One figure for a
    // doppio's two shots rather than `4 + 4`, because it is the same sum the
    // ticker will carry for this cup a minute from now
    // (`coffee_core::history::TickerEntry::strength_half_beans`) — the
    // celebration and the line it becomes must not describe the same coffee in
    // two different units.
    if let Some(half_beans) = brew
        .strength_half_beans()
        .filter(|&half_beans| half_beans > 0)
    {
        let _ = beans.push_str(SEPARATOR);
        strength::write_beans(beans, half_beans);
    }

    fields
}

/// The millilitres field: the step's dispensed/target pair while a brew runs, or
/// the whole product's volume once it has finished, or nothing.
///
/// Its own function purely so that its two `write!`s do not share a stack frame
/// with [`figures`]' — see [`figures`]. Empty when the payload carried no volume
/// at all, which is a field [`draw_figures`] then skips rather than drawing a
/// lone separator.
#[inline(never)]
fn write_volume(out: &mut String<FIELD_LEN>, brew: Brew, millilitres: Option<(u16, u16)>) {
    if let Some((dispensed, target)) = millilitres {
        let _ = write!(out, "{SEPARATOR}{dispensed} / {target} ml");
    } else if let Brew::Done {
        volume_ml: Some(whole),
        ..
    } = brew
    {
        let _ = write!(out, "{SEPARATOR}{whole} ml");
    }
}

/// Bytes one field of the figures line may compose into.
///
/// The widest is the millilitres with their separator: `u16::MAX` twice over is
/// `"\u{b7} 65535 / 65535 ml"`, 21 bytes with the dot's two. The elapsed second
/// shares the width because it is the only other thing here `write!` composes,
/// and `u64::MAX` seconds is `"18446744073709551615 s"` — 22, which is what
/// picks 24 over 22. Neither bound is reachable (`MAX_BREW_SECS` and a mug of
/// coffee both intervene); a truncated figure would be a lie, so the buffer is
/// sized for the type rather than for the coffee.
const FIELD_LEN: usize = 24;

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
    product_code(brew)
        .and_then(product_name_ef562)
        .unwrap_or(UNNAMED)
}

/// The product code a brew carries, if it carries one.
///
/// Read twice: once for the name in the caption and once for the shape of the
/// cup on the stage ([`vessel_of`]), which is what keeps the two from ever
/// disagreeing about what is being made.
const fn product_code(brew: Brew) -> Option<u8> {
    match brew {
        Brew::Active { product, .. } | Brew::Done { product, .. } => product,
        Brew::Idle => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use coffee_core::clock::Uptime;
    use epd_ui::{SERIF, line_extent, text_width};

    /// Every phase word the badge can hold, and the two the celebration adds.
    const BADGE_WORDS: [&str; 5] = ["GRINDING", "HEATING UP", "BREWING", "ENJOY", "DONE"];

    /// The panel's own geometry. `PartialFrame::new_landscape` rejects a window
    /// whose `y` or `h` is not a multiple of 8, so the firmware's `expect` on it
    /// is really an assertion about these two consts — made here, where an edit
    /// to them happens, rather than at the far end of a release build.
    #[test]
    fn the_window_is_byte_aligned() {
        assert_eq!(STAGE_Y % 8, 0, "the stage's top must be a multiple of 8");
        assert_eq!(STAGE_H % 8, 0, "the stage's height must be a multiple of 8");
        assert!(i32::from(STAGE_Y) + i32::from(STAGE_H) <= 280);
    }

    /// The stage clears the band above it. Nothing derives one from the other —
    /// the stage is absolute so the partial window can be a constant — so this
    /// is the only thing standing between a taller caption face and a picture
    /// drawn over the status band.
    #[test]
    fn the_stage_clears_the_band() {
        assert!(
            i32::from(STAGE_Y) > band::height(&SERIF),
            "the stage overlaps the band"
        );
    }

    /// Both caption lines, descender and all, fit in the rows [`STAGE_H`] leaves
    /// under the picture. The badge too: it is the tallest thing on the first
    /// line.
    #[test]
    fn the_caption_fits_under_the_picture() {
        let (_, drop) = line_extent(SERIF.caption);
        assert!(
            FIGURES_DY + drop <= CAPTION_H,
            "the figures line's descender falls out of the stage"
        );
        assert!(BADGE_DY + Badge::height(&SERIF) <= CAPTION_H);
        const { assert!(BADGE_DY >= 0, "the badge would be drawn over the picture") };
    }

    /// The badge gutter holds the widest phase word with air to spare, and the
    /// text column beside it holds the longest product name the EF562 table has.
    /// Both are what makes [`BADGE_ROOM`] a judgement rather than a guess.
    #[test]
    fn the_badge_gutter_fits_both_of_its_neighbours() {
        let widest = BADGE_WORDS
            .into_iter()
            .map(|word| Badge::new(word).width(&SERIF))
            .max()
            .unwrap_or(0);
        assert!(
            widest + 16 <= BADGE_ROOM,
            "the widest badge ({widest} px) crowds the text column"
        );

        let longest = (0..=u8::MAX)
            .filter_map(product_name_ef562)
            .chain([UNNAMED])
            .map(|name| text_width(SERIF.subtitle, name))
            .max()
            .unwrap_or(0);
        assert!(
            MARGIN_X + BADGE_ROOM + longest <= 480 - MARGIN_X,
            "the longest product name ({longest} px) runs off the glass"
        );
    }

    /// Each figure's column holds the widest thing that figure can ever say
    /// *beside the figure that follows it*, so no value a brew can take makes
    /// one field collide with the next.
    #[test]
    fn every_figure_fits_its_own_column() {
        let width = |body: &str| text_width(SERIF.caption, body);
        assert!(
            width("100%") <= PERCENT_R,
            "a percentage overflows its column"
        );
        // The narrower of the volume column's two forms, because it is the only
        // one a bean count can sit beside — see `BEANS_X` and the test below.
        assert!(
            VOLUME_X + width("· 999 ml") <= BEANS_X,
            "a finished brew's volume runs into its bean count"
        );
        // And the bean count has the rest of the line: the elapsed second is
        // ranged right off the far margin, not queued behind these.
        let line = MARGIN_X + BADGE_ROOM;
        assert!(
            line + BEANS_X + width("· 12.5 beans") <= 480 - MARGIN_X - width("999 s"),
            "the bean count runs into the elapsed second"
        );
        // The wider form has the rest of the line to itself for the same reason.
        assert!(
            line + VOLUME_X + width("· 150 / 200 ml") <= 480 - MARGIN_X - width("999 s"),
            "a three-digit pair runs into the elapsed second"
        );
    }

    /// The exclusivity [`BEANS_X`] is sized against: a brew never prints a
    /// dispensed/target pair and a bean count on the same line, because the pair
    /// belongs to a brew that is running and the beans to one that has finished.
    /// If that ever stops being true, [`BEANS_X`] is too small by 42 px.
    #[test]
    fn beans_never_share_the_line_with_a_dispensed_pair() {
        // The pair's half: a running brew with every figure it can carry, whose
        // strength is nonetheless not a thing `coffee-core` will answer for yet.
        let running = Brew::Active {
            since: Uptime::ZERO,
            phase: Phase::Pouring,
            product: Some(0x03),
            percent: Some(50),
            dispensed_ml: Some(150),
            target_ml: Some(200),
        };
        assert!(matches!(
            stage_of(running),
            Stage::Measured {
                millilitres: Some(_),
                ..
            }
        ));
        assert!(
            running.strength_half_beans().is_none(),
            "a running brew grew a bean count: BEANS_X is now 42 px too small"
        );

        // The beans' half: a finished brew, whose volume is one figure and never
        // the pair, however it was measured.
        let finished = Brew::Done {
            since: Uptime::ZERO,
            at: Uptime::ZERO,
            product: Some(0x30),
            volume_ml: Some(200),
            strength: Some(8),
            strength2: Some(8),
        };
        assert!(finished.strength_half_beans().is_some());
        assert!(
            matches!(
                stage_of(finished),
                Stage::Measured {
                    millilitres: None,
                    ..
                }
            ),
            "a finished brew grew a dispensed/target pair: BEANS_X is now 42 px too small"
        );
    }
}
