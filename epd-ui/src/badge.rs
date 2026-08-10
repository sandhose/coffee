//! The small pill.

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{PrimitiveStyleBuilder, Rectangle, RoundedRectangle};

use super::{HorizontalAlignment, Theme, Tone, ToneColor, line_extent, text, text_width};

/// How loudly a [`Badge`] states itself.
///
/// Three weights and no colour, which on a four-level panel is all the range
/// there is. The two that matter are [`BadgeStyle::Solid`] and
/// [`BadgeStyle::Outline`]: a filled pill is the only thing this kit can do that
/// reads as a *tag* from across a room, and an outlined one is what everything
/// else on the screen should be so that the filled one still means something.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BadgeStyle {
    /// [`Tone::Ink`] fill with [`Tone::Paper`] text.
    ///
    /// The loudest thing per pixel in the kit, and the only widget besides an
    /// inverted [`StatusBar`](super::StatusBar) that inverts. Unlike most tonal
    /// emphasis it survives the fold to black & white unchanged — see the
    /// [module docs](super) — which makes it the right way to mark a state that
    /// must not be missed on the 1-bit screen.
    Solid,
    /// 1px [`Tone::Ink`] stroke, Ink text, [`Tone::Paper`] fill.
    #[default]
    Outline,
    /// 1px [`Tone::Muted`] stroke, Ink text.
    ///
    /// The pill recedes, the word does not: the mid tone is spent on the
    /// *outline*, which is a box, and never on the label, which is text (see
    /// the [module docs](super)). Quieter than [`BadgeStyle::Outline`] on the
    /// grayscale panel and *exactly the same* in black & white, where Muted is
    /// already ink. So a screen that has to work in both must not distinguish
    /// two states by Quiet against Outline alone — the difference is
    /// decoration, not information.
    Quiet,
}

impl BadgeStyle {
    /// Tone of the pill's fill.
    const fn fill(self) -> Tone {
        match self {
            Self::Solid => Tone::Ink,
            Self::Outline | Self::Quiet => Tone::Paper,
        }
    }

    /// Tone of the pill's 1px stroke. Same as the fill for
    /// [`BadgeStyle::Solid`], which is how a solid pill gets no visible edge.
    const fn stroke(self) -> Tone {
        match self {
            Self::Solid => Tone::Ink,
            Self::Outline => Tone::Ink,
            Self::Quiet => Tone::Muted,
        }
    }

    /// Tone of the label.
    const fn label(self) -> Tone {
        match self {
            Self::Solid => Tone::Paper,
            Self::Outline | Self::Quiet => Tone::Ink,
        }
    }
}

/// A short label in a rounded pill, auto-sized to the label.
///
/// For the words a layout has no room to spell out: `"LOW"`, `"NDEF"`,
/// `"MIFARE"`, `"OFFLINE"`. It uses [`Theme::label`] — the small caps face — and
/// it is sized by measurement rather than by a constant, so a badge is exactly
/// as wide as the string in it plus [`Badge::PADDING_X`] on each side.
///
/// # Rounded, unlike the [`Gauge`](super::Gauge)
///
/// The corner radius is half the height, i.e. a true pill, and this is one of
/// the two places in the kit where the rounded language belongs (the other being
/// [`Card`](super::Card)). It works here and not on a gauge because the pill's
/// outline is the *whole* shape: there is no fill sliding along inside it whose
/// leading edge would have to choose between poking through a corner and looking
/// like a separate object.
///
/// # Laying several out
///
/// [`Badge::width`] measures one before it is drawn and [`Badge::draw`] returns
/// the rectangle it occupied, so a row of badges is a cursor:
///
/// ```ignore
/// let mut x = area.top_left.x;
/// for badge in [Badge::new("NDEF").solid(), Badge::new("TYPE 2")] {
///     let drawn = badge.draw(frame, theme, Point::new(x, area.top_left.y));
///     x = layout::right(drawn) + 6;
/// }
/// ```
///
/// Unlike the icons a [`StatusBar`](super::StatusBar) has to take one at a time,
/// badges *are* a homogeneous type, so a plain slice works and no painter is
/// needed.
#[derive(Clone, Copy, Debug)]
pub struct Badge<'a> {
    /// The label. Short — a badge that wraps is a caption.
    pub label: &'a str,
    /// Fill, stroke and label tones.
    pub style: BadgeStyle,
}

impl<'a> Badge<'a> {
    /// Space between the label and the pill's left and right edges.
    ///
    /// Generous relative to the face, because the ends are round: at the pill's
    /// waist the corner has eaten most of the padding already.
    pub const PADDING_X: i32 = 7;
    /// Space above and below the label's line box.
    pub const PADDING_Y: i32 = 3;

    /// A [`BadgeStyle::Outline`] badge.
    #[must_use]
    pub const fn new(label: &'a str) -> Self {
        Self {
            label,
            style: BadgeStyle::Outline,
        }
    }

    /// The same badge in another style.
    #[must_use]
    pub const fn with_style(mut self, style: BadgeStyle) -> Self {
        self.style = style;
        self
    }

    /// The same badge filled — [`BadgeStyle::Solid`].
    #[must_use]
    pub const fn solid(self) -> Self {
        self.with_style(BadgeStyle::Solid)
    }

    /// The same badge held back — [`BadgeStyle::Quiet`].
    #[must_use]
    pub const fn quiet(self) -> Self {
        self.with_style(BadgeStyle::Quiet)
    }

    /// Width of the pill: the label's advance width plus
    /// [`Badge::PADDING_X`] twice.
    ///
    /// Needed before drawing, both to right-align a badge and to lay a row of
    /// them out — see the [type docs](Self).
    #[must_use]
    pub fn width(&self, theme: &Theme) -> i32 {
        text_width(theme.label, self.label) + 2 * Self::PADDING_X
    }

    /// Height of a pill in `theme`: the label face's line box plus
    /// [`Badge::PADDING_Y`] twice.
    ///
    /// Associated rather than a method, because it does not depend on the string:
    /// every badge in a theme is the same height, which is what lets a row of
    /// them share a top edge without measuring each one.
    #[must_use]
    pub fn height(theme: &Theme) -> i32 {
        let (rise, drop) = line_extent(theme.label);
        rise + drop + 2 * Self::PADDING_Y
    }

    /// The rectangle a badge drawn at `at` would occupy.
    #[must_use]
    pub fn bounds(&self, theme: &Theme, at: Point) -> Rectangle {
        Rectangle::new(
            at,
            Size::new(
                u32::try_from(self.width(theme)).unwrap_or(0),
                u32::try_from(Self::height(theme)).unwrap_or(0),
            ),
        )
    }

    /// Draw the badge with its top-left corner at `at`, returning the rectangle
    /// it occupied.
    ///
    /// Top-left rather than baseline anchoring — the opposite of
    /// [`text`](super::text) and of [`StatusItem`](super::StatusItem) — because a
    /// pill is a *box*: what a caller lines up is its edge, and rows of badges
    /// share a top, not a baseline. The label's baseline is then derived inside.
    ///
    /// `#[inline(never)]`: a rounded rectangle, a built style and a font run. See
    /// [`text`](super::text).
    #[inline(never)]
    pub fn draw<D>(&self, target: &mut D, theme: &Theme, at: Point) -> Rectangle
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let bounds = self.bounds(theme, at);
        let radius = bounds.size.height / 2;

        let _ = RoundedRectangle::with_equal_corners(bounds, Size::new(radius, radius))
            .into_styled(
                PrimitiveStyleBuilder::new()
                    .fill_color(self.style.fill().color())
                    .stroke_color(self.style.stroke().color())
                    .stroke_width(1)
                    .build(),
            )
            .draw(target);

        let (rise, _) = line_extent(theme.label);
        text(
            target,
            theme.label,
            self.label,
            Point::new(at.x + self.width(theme) / 2, at.y + Self::PADDING_Y + rise),
            HorizontalAlignment::Center,
            self.style.label(),
        );

        bounds
    }
}
