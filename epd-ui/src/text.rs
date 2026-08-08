//! The two drawing primitives every widget funnels through.

use embedded_graphics::image::Image;
use embedded_graphics::pixelcolor::BinaryColor;
use embedded_graphics::prelude::*;
use embedded_iconoir::Icon;
use embedded_iconoir::prelude::IconoirIcon;
use u8g2_fonts::FontRenderer;
use u8g2_fonts::types::{FontColor, HorizontalAlignment, VerticalPosition};

use super::{Tone, ToneColor};

/// Draw one run of text with its baseline at `at`, aligned around that point.
///
/// **Every string this module puts on the glass goes through here**, and so
/// should every string a screen built on it draws itself. That is not a style
/// preference: the crate denies `clippy::large_stack_frames`, and
/// `u8g2-fonts`' glyph walker leaves enough on the stack that a dozen text
/// calls inlined into one `draw` function overruns the threshold. One
/// `#[inline(never)]` function means one small frame reused by every call site
/// instead of one frame per call site, summed.
///
/// Baseline rather than top-left positioning, because that is what makes two
/// different faces line up on one line (a [`Header`](super::Header)'s title
/// and its date, a [`StatusItem`](super::StatusItem)'s text and its icon) —
/// with top-left anchoring every such pair would need the caller to know both
/// cap heights.
///
/// Errors are discarded. On any of `epd3in7`'s frames the `DrawTarget` error
/// is [`Infallible`](core::convert::Infallible), so the only failure left is a
/// code point the face does not carry, and the [`Theme`](super::Theme)'s
/// renderers are all built with `with_ignore_unknown_chars`.
#[inline(never)]
pub fn text<D>(
    target: &mut D,
    font: &FontRenderer,
    body: &str,
    at: Point,
    align: HorizontalAlignment,
    tone: Tone,
) where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let _ = font.render_aligned(
        body,
        at,
        VerticalPosition::Baseline,
        align,
        FontColor::Transparent(tone.color()),
        target,
    );
}

/// How wide `body` will be in `font`, in pixels.
///
/// The advance width, i.e. where a following glyph would start — not the inked
/// bounding box, which is narrower for a string ending in a space and is not
/// what you want for laying things out beside each other.
///
/// Needed because [`StatusItem`](super::StatusItem) has to put an icon to the
/// *left* of right-aligned text, which means knowing the text's width before
/// drawing it. Returns 0 for a string the face cannot render at all, which
/// degrades to "icon flush against the anchor" rather than to a panic.
///
/// `#[inline(never)]` for the same reason as [`text`]: it runs the same glyph
/// walker.
#[inline(never)]
#[must_use]
pub fn text_width(font: &FontRenderer, body: &str) -> i32 {
    font.get_rendered_dimensions(body, Point::zero(), VerticalPosition::Baseline)
        .map_or(0, |dimensions| dimensions.advance.x)
}

/// A string carrying both an ascender and a descender, for measuring a face's
/// own line box rather than one particular run's.
///
/// `H` reaches the cap height and `g` the descender, and both are ASCII so
/// every cut a [`Theme`](super::Theme) could plausibly name has them — a
/// reference string that a face cannot render would measure as zero-height and
/// collapse every widget sized off it.
const LINE_REFERENCE: &str = "Hg";

/// How far `body` rises above its baseline and drops below it in `font`, in
/// pixels, as `(rise, drop)`.
///
/// The counterpart of [`text_width`] on the other axis, and needed for the same
/// reason: a widget that derives its height from its font — a
/// [`StatusBar`](super::StatusBar)'s band, a [`Badge`](super::Badge)'s pill —
/// has to know how tall a line of that font is before it can place the
/// baseline. Doing it by measurement rather than by a number in the
/// [`Theme`](super::Theme) is what keeps those widgets correct when the theme's
/// caption face is swapped for a larger one.
///
/// Both figures are floored at zero and a string the face cannot render at all
/// measures `(0, 0)`, which degrades to a flat band rather than to a panic.
/// Note that this is the *inked* box, so a run of digits reports no drop at all
/// — use [`line_extent`] for the face's line box, which is what layout wants.
///
/// `#[inline(never)]` for the same reason as [`text`]: same glyph walker.
#[inline(never)]
#[must_use]
pub fn text_extent(font: &FontRenderer, body: &str) -> (i32, i32) {
    let Ok(dimensions) =
        font.get_rendered_dimensions(body, Point::zero(), VerticalPosition::Baseline)
    else {
        return (0, 0);
    };
    let Some(box_) = dimensions.bounding_box else {
        return (0, 0);
    };

    // With the baseline at y = 0 the box's top is negative by the ascent and
    // its bottom is positive by the descent.
    let rise = -box_.top_left.y;
    let drop = box_.top_left.y + i32::try_from(box_.size.height).unwrap_or(0);
    (rise.max(0), drop.max(0))
}

/// The line box of `font` itself: `(rise, drop)` for a reference string with
/// both an ascender and a descender.
///
/// Widgets size bands and pills off this rather than off the string they happen
/// to be given, so a bar containing `"14:02"` is exactly as tall as one
/// containing `"wpa2 · gliech"`. A layout that changed height with its contents
/// would reflow between refreshes, and on a panel whose partial refresh only
/// repaints a window, reflowing leaves debris outside it.
///
/// `rise + drop` is the height one line needs; `rise` is where its baseline
/// goes below the top of that space.
#[must_use]
pub fn line_extent(font: &FontRenderer) -> (i32, i32) {
    text_extent(font, LINE_REFERENCE)
}

/// Draw one Iconoir glyph with its top-left corner at `at`, in `tone`.
///
/// `glyph` is the icon's *type*, passed as a value: every
/// [`embedded_iconoir`] glyph is its own zero-sized unit struct, and the
/// colour lives in the [`Icon`] wrapper rather than in the glyph. Taking the
/// unit struct rather than a built `Icon` is what lets this function pick the
/// colour from a [`Tone`] — so widgets can decide an icon's emphasis
/// themselves, and call sites stay free of the target's colour type:
///
/// ```ignore
/// use embedded_iconoir::icons::size32px::food::CoffeeCup;
/// ui::icon(frame, Point::new(40, 88), Tone::Ink, CoffeeCup);
/// ```
///
/// `#[inline(never)]` because the glyph's `Image` and the per-pixel loop want
/// one stack frame per resolution, not one per icon drawn.
#[inline(never)]
pub fn icon<D, I>(target: &mut D, at: Point, tone: Tone, glyph: I)
where
    D: DrawTarget,
    D::Color: ToneColor,
    I: IconoirIcon,
{
    // The value carries no data — the resolution and the bitmap are associated
    // constants on its type — but taking it by value is what makes call sites
    // read as `CoffeeCup` instead of a turbofish.
    let _ = glyph;
    let icon = Icon::<D::Color, I>::new(tone.color());
    let _ = Image::new(&icon, at).draw(target);
}

/// The edge length of an Iconoir glyph type, in pixels.
///
/// Iconoir's per-resolution size is an associated constant on a *sealed*
/// trait, so it cannot be read directly from outside the crate. It can be read
/// off a built [`Icon`]'s [`Dimensions`], though, and the colour that takes is
/// irrelevant — hence the [`BinaryColor`] here, which never reaches a target.
///
/// Widgets use this instead of a size in the [`Theme`](super::Theme) so that
/// passing a 16px glyph where a 12px one was expected shifts nothing: the
/// layout follows the glyph rather than a constant that has to be kept in
/// step with it.
///
/// Takes the glyph as a type parameter rather than a value, since a widget
/// that only borrows its icon (`&self`) cannot hand it over:
/// `glyph_size::<CoffeeCup>()`.
#[inline(never)]
#[must_use]
pub fn glyph_size<I: IconoirIcon>() -> i32 {
    let icon = Icon::<BinaryColor, I>::new(BinaryColor::Off);
    i32::try_from(icon.size().width).unwrap_or(0)
}
