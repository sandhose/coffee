//! The horizontal level bar.

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{PrimitiveStyle, Rectangle};

use super::{HorizontalAlignment, Theme, Tone, ToneColor, layout, line_extent, text};

/// A horizontal bar showing `value` out of `max`: an [`Tone::Ink`] outlined
/// track, an Ink fill for the part that is used, and an optional
/// [`Tone::Faint`] tint over the part that is not.
///
/// The shape a wall display keeps needing and that a number cannot replace: a
/// water tank, a bean hopper, a battery, a disk. The figure beside it says how
/// much; the bar says *how much of it*, which is the question a reader glancing
/// at a panel from across a room is actually asking.
///
/// # How it degrades
///
/// The Faint tint over the unfilled remainder is decoration and nothing else —
/// it vanishes in black & white (see the [module docs](super)), and what
/// carries the reading is the Ink fill inside an Ink outline, which is the same
/// arrangement [`BarChart`](super::BarChart) uses and for the same reason.
/// Deliberately the *opposite* nesting from a chart bar, though: here the
/// outline is the whole track and the fill is a fraction of it, so the empty
/// part of a 1-bit gauge is white-inside-a-box rather than absent.
///
/// A gauge with the tint turned off ([`Gauge::untinted`]) therefore looks
/// identical in both modes, which is worth having on a screen that is drawn in
/// grayscale and mirrored into a partial-refresh window in 1-bit.
///
/// # Square ends
///
/// Not rounded, despite the rest of the kit ([`Card`](super::Card),
/// [`Badge`](super::Badge)) speaking in radii. Two reasons, both about a panel
/// with no anti-aliasing: a 5px radius on a 1px outline is a visibly lumpy
/// staircase at this size, and — worse — the fill's leading edge would have to
/// be either square, and so poke through the track's rounded corner, or
/// rounded, and so read as a separate blob sliding along a rail. Square ends
/// make the widget read as an instrument scale, which is what it is. The
/// rounded language stays with the pills and the cards.
#[derive(Clone, Copy, Debug)]
pub struct Gauge<'a> {
    /// How much is used. Clamped to [`Gauge::max`], so a caller need not.
    pub value: u32,
    /// Full scale. Zero draws an empty track rather than dividing by it — a
    /// gauge whose scale is unknown should look empty, not full.
    pub max: u32,
    /// Optional caption above the track, on the left, in
    /// [`Theme::label`] and [`Tone::Muted`].
    pub label: Option<&'a str>,
    /// Optional figure above the track, right-aligned, in [`Theme::caption`]
    /// and [`Tone::Muted`].
    ///
    /// A string rather than a percentage this widget works out, because the unit
    /// is the caller's business: `"1.4 l"`, `"62%"` and `"3 of 5"` are all the
    /// same bar.
    pub value_text: Option<&'a str>,
    /// Height of the track, outline included.
    pub track_height: i32,
    /// Whether the unfilled remainder is tinted [`Tone::Faint`].
    pub tinted: bool,
}

impl<'a> Gauge<'a> {
    /// Default track height. Thick enough that a 1px outline does not swallow
    /// the fill, thin enough to read as a scale rather than as a bar chart of
    /// one bar.
    pub const TRACK_HEIGHT: i32 = 10;
    /// Gap between the label line and the top of the track.
    pub const LABEL_GAP: i32 = 3;

    /// An unlabelled gauge with a tinted remainder.
    #[must_use]
    pub const fn new(value: u32, max: u32) -> Self {
        Self {
            value,
            max,
            label: None,
            value_text: None,
            track_height: Self::TRACK_HEIGHT,
            tinted: true,
        }
    }

    /// The same gauge with a caption above it.
    #[must_use]
    pub const fn with_label(mut self, label: &'a str) -> Self {
        self.label = Some(label);
        self
    }

    /// The same gauge with a figure above its right end.
    #[must_use]
    pub const fn with_value_text(mut self, value_text: &'a str) -> Self {
        self.value_text = Some(value_text);
        self
    }

    /// The same gauge with a thicker or thinner track.
    #[must_use]
    pub const fn with_track_height(mut self, track_height: i32) -> Self {
        self.track_height = track_height;
        self
    }

    /// The same gauge with no tint over the unfilled remainder, so it looks the
    /// same in grayscale and in black & white.
    #[must_use]
    pub const fn untinted(mut self) -> Self {
        self.tinted = false;
        self
    }

    /// Whether this gauge has a line of text above its track.
    const fn labelled(&self) -> bool {
        self.label.is_some() || self.value_text.is_some()
    }

    /// Total height the gauge occupies: the label line if there is one, the gap,
    /// and the track.
    ///
    /// The label line is measured as the taller of the two faces that can appear
    /// on it, so a gauge with only a figure is exactly as tall as one with both
    /// — a column of gauges stays aligned whether or not each has a caption.
    #[must_use]
    pub fn height(&self, theme: &Theme) -> i32 {
        if !self.labelled() {
            return self.track_height;
        }
        let (rise, drop) = self.label_extent(theme);
        rise + drop + Self::LABEL_GAP + self.track_height
    }

    /// The label line's `(rise, drop)`: the deeper of the two faces on it.
    fn label_extent(&self, theme: &Theme) -> (i32, i32) {
        let (label_rise, label_drop) = line_extent(theme.label);
        let (caption_rise, caption_drop) = line_extent(theme.caption);
        (label_rise.max(caption_rise), label_drop.max(caption_drop))
    }

    /// Draw the gauge at the top of `area`, returning what is left below it.
    ///
    /// Top-anchored and returning the remainder, like
    /// [`Header::draw`](super::Header::draw) and
    /// [`KeyValueList::draw`](super::KeyValueList::draw): a stack of gauges is a
    /// fold over the leftover rectangle, and no call site has to add up
    /// [`Gauge::height`] itself.
    ///
    /// The track spans the full width of `area`. There is no minimum fill width,
    /// so a value that rounds to nothing draws an empty track — which is honest,
    /// and the reason a *reading* that must not disappear belongs in
    /// [`Gauge::value_text`] rather than in the bar.
    pub fn draw<D>(&self, target: &mut D, theme: &Theme, area: Rectangle) -> Rectangle
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let mut top = area.top_left.y;
        if self.labelled() {
            let (rise, drop) = self.label_extent(theme);
            self.draw_label(target, theme, area, top + rise);
            top += rise + drop + Self::LABEL_GAP;
        }

        let track = Rectangle::new(
            Point::new(area.top_left.x, top),
            Size::new(
                area.size.width,
                u32::try_from(self.track_height).unwrap_or(0),
            ),
        );
        self.draw_track(target, track);

        layout::take_top(area, self.height(theme)).1
    }

    /// The label line. `#[inline(never)]`: two font runs. See
    /// [`text`](super::text).
    #[inline(never)]
    fn draw_label<D>(&self, target: &mut D, theme: &Theme, area: Rectangle, baseline: i32)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        if let Some(label) = self.label {
            text(
                target,
                theme.label,
                label,
                Point::new(area.top_left.x, baseline),
                HorizontalAlignment::Left,
                Tone::Muted,
            );
        }
        if let Some(value_text) = self.value_text {
            text(
                target,
                theme.caption,
                value_text,
                Point::new(layout::right(area), baseline),
                HorizontalAlignment::Right,
                Tone::Muted,
            );
        }
    }

    /// Tint, fill and outline, in that order.
    ///
    /// The outline goes on last so neither fill can bleed over it, and the two
    /// fills live *inside* it — the track is inset by 1 before being divided, so
    /// a full gauge is solid rather than solid-plus-a-lighter-frame.
    ///
    /// `#[inline(never)]`: three primitive styles and three rectangles. See
    /// [`text`](super::text).
    #[inline(never)]
    fn draw_track<D>(&self, target: &mut D, track: Rectangle)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let interior = layout::inset(track, 1);

        if self.tinted {
            let _ = interior
                .into_styled(PrimitiveStyle::with_fill(Tone::Faint.color()))
                .draw(target);
        }

        let width = i32::try_from(interior.size.width).unwrap_or(0);
        let filled = if self.max == 0 {
            0
        } else {
            let value = i64::from(self.value.min(self.max));
            let scaled = value * i64::from(width) / i64::from(self.max);
            i32::try_from(scaled).unwrap_or(width)
        };
        if filled > 0 {
            let bar = Rectangle::new(
                interior.top_left,
                Size::new(u32::try_from(filled).unwrap_or(0), interior.size.height),
            );
            let _ = bar
                .into_styled(PrimitiveStyle::with_fill(Tone::Ink.color()))
                .draw(target);
        }

        let _ = track
            .into_styled(PrimitiveStyle::with_stroke(Tone::Ink.color(), 1))
            .draw(target);
    }
}
