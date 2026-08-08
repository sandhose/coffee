//! The single big figure.

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;

use super::{HorizontalAlignment, Theme, Tone, ToneColor, line_extent, text};

/// One value drawn as large as it can be, centred in its area, with an optional
/// small label above it and an optional caption below.
///
/// The screen a wall display exists for: a clock showing `"09:24"`, an odometer
/// showing `"5,503"`, a temperature. When there is exactly one thing worth
/// reading from across a room, a [`StatCard`](super::StatCard) — built to sit
/// three-in-a-row and carry a label *tab* — spends most of its area on chrome
/// that a solo figure does not need. This spends all of it on the figure.
///
/// The three parts share a vertical centre: the whole stack (label, value,
/// caption, with only the parts that are present) is measured and placed so its
/// middle lands on the area's middle, rather than pinning the value to a fixed
/// baseline. A hero with no label and no caption is therefore centred on the
/// area, and adding a caption nudges the value up rather than letting it drift.
///
/// # Fonts
///
/// The value is [`Theme::title`] — the largest face the kit has — unless
/// [`HeroPanel::compact`] drops it to [`Theme::metric`], which is worth doing
/// when the figure shares a screen with cards drawn in that same metric face
/// and a title-sized hero would tower over them. The label is [`Theme::label`]
/// in [`Tone::Muted`] and the caption [`Theme::caption`] in [`Tone::Muted`],
/// matching the small-caps label and caption of every card so a hero screen and
/// a card screen read as the same family.
///
/// # How it degrades
///
/// Nothing here relies on grey: the value is [`Tone::Ink`] and the two
/// supporting lines are [`Tone::Muted`], which is also Ink in black & white
/// (see the [module docs](super)). A hero panel looks the same in grayscale and
/// in a 1-bit partial-refresh window, which is what makes it safe on the NFC
/// screen as well as the dashboard.
#[derive(Clone, Copy, Debug)]
pub struct HeroPanel<'a> {
    /// The figure itself, already formatted — `"09:24"`, `"5,503"`, `"62%"`.
    /// This widget does no number formatting; the unit and the grouping are the
    /// caller's business, exactly as for [`Gauge`](super::Gauge)'s value text.
    pub value: &'a str,
    /// Optional small-caps line above the value, in [`Theme::label`] /
    /// [`Tone::Muted`].
    pub label: Option<&'a str>,
    /// Optional caption below the value, in [`Theme::caption`] / [`Tone::Muted`].
    pub caption: Option<&'a str>,
    /// Whether the value uses [`Theme::metric`] rather than the larger
    /// [`Theme::title`]. See the font note in the type docs.
    pub compact: bool,
}

/// Vertical gap between the label and the value, and between the value and the
/// caption. One value for both keeps the stack visually even around its middle.
const STACK_GAP: i32 = 6;

impl<'a> HeroPanel<'a> {
    /// A hero showing `value`, with no label or caption and the title face.
    #[must_use]
    pub fn new(value: &'a str) -> Self {
        Self {
            value,
            label: None,
            caption: None,
            compact: false,
        }
    }

    /// Add the small-caps line above the value.
    #[must_use]
    pub fn with_label(mut self, label: &'a str) -> Self {
        self.label = Some(label);
        self
    }

    /// Add the caption below the value.
    #[must_use]
    pub fn with_caption(mut self, caption: &'a str) -> Self {
        self.caption = Some(caption);
        self
    }

    /// Draw the value in [`Theme::metric`] instead of [`Theme::title`].
    #[must_use]
    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    /// Paint the panel centred in `area`.
    ///
    /// `#[inline(never)]` for the usual reason: the three [`text`] calls and the
    /// [`line_extent`] measurements share one small frame here rather than
    /// inlining a copy into the caller (see [`text`]).
    #[inline(never)]
    pub fn draw<D>(&self, target: &mut D, theme: &Theme, area: Rectangle)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let value_font = if self.compact {
            theme.metric
        } else {
            theme.title
        };

        // Each line's contribution to the stack is the face's own line box, not
        // the inked box of the string, so a value of bare digits reserves the
        // same descender room as one with a "y" in it and the block stays put
        // between refreshes. See `line_extent`.
        let (value_rise, value_drop) = line_extent(value_font);
        let value_h = value_rise + value_drop;

        let label_h = self.label.map(|_| {
            let (r, d) = line_extent(theme.label);
            r + d
        });
        let caption_h = self.caption.map(|_| {
            let (r, d) = line_extent(theme.caption);
            r + d
        });

        let total =
            value_h + label_h.map_or(0, |h| h + STACK_GAP) + caption_h.map_or(0, |h| h + STACK_GAP);

        let centre_x = area.top_left.x + i32::try_from(area.size.width).unwrap_or(0) / 2;
        let area_h = i32::try_from(area.size.height).unwrap_or(0);
        // Clamp so an area too short for the stack starts flush with the top
        // rather than drawing above it.
        let mut cursor = area.top_left.y + ((area_h - total) / 2).max(0);

        if let Some(label) = self.label {
            let (rise, _) = line_extent(theme.label);
            text(
                target,
                theme.label,
                label,
                Point::new(centre_x, cursor + rise),
                HorizontalAlignment::Center,
                Tone::Muted,
            );
            cursor += label_h.unwrap_or(0) + STACK_GAP;
        }

        text(
            target,
            value_font,
            self.value,
            Point::new(centre_x, cursor + value_rise),
            HorizontalAlignment::Center,
            Tone::Ink,
        );
        cursor += value_h;

        if let Some(caption) = self.caption {
            cursor += STACK_GAP;
            let (rise, _) = line_extent(theme.caption);
            text(
                target,
                theme.caption,
                caption,
                Point::new(centre_x, cursor + rise),
                HorizontalAlignment::Center,
                Tone::Muted,
            );
        }
    }
}
