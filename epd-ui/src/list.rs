//! Menu-ish rows.

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{Line, PrimitiveStyle, Rectangle};
use embedded_iconoir::prelude::IconoirIcon;

use super::{HorizontalAlignment, Theme, Tone, ToneColor, glyph_size, icon, layout, text};

/// One row of a list: an optional glyph, a label, a right-aligned trailing
/// value, and a hairline under all three.
///
/// The other half of what [`KeyValue`](super::KeyValue) does. A key/value pair
/// stacks its two strings because the value is long — seven bytes of hex, a URL
/// out of an NDEF record — and needs the panel's whole width. A list row puts
/// them side by side because the value is *short*: a setting, a count, a state.
/// Same data, opposite shape, and picking the wrong one is what makes a screen
/// look cramped.
///
/// # One row at a time
///
/// There is no `ListRow` list, for the reason [`StatusBar`](super::StatusBar)
/// has no slice of items: each row's glyph is its own zero-sized type, so rows
/// with different icons cannot share an array. Instead every draw returns the
/// rectangle below the row it drew, and a screen threads that through:
///
/// ```ignore
/// let rest = ListRow::new("Wi-Fi").with_value("gliech").draw_with_icon(frame, theme, area, Wifi);
/// let rest = ListRow::new("Reader").with_value("idle").draw_with_icon(frame, theme, rest, Nfc);
/// let rest = ListRow::new("Firmware").with_value("0.1.0").draw(frame, theme, rest);
/// ```
///
/// Which is the same shape [`KeyValueList::draw`](super::KeyValueList::draw)
/// returns, and composes for the same reason: no call site adds up
/// [`Theme::list_row_height`] itself, and moving the pitch is a theme edit.
///
/// # The hairline
///
/// [`Tone::Faint`], on the row's last pixel row, and therefore **gone in black
/// & white** (see the [module docs](super)). That is the intended degradation
/// and not a compromise: what separates two rows is the pitch between them, and
/// the rule is only there to make the rhythm visible on a panel with room to
/// spare. A 1-bit list of Ink hairlines would read as a table — much heavier
/// than the rows it is dividing. Where a 1-bit screen genuinely needs a divided
/// list, [`Rule`](super::Rule) drawn by the caller is the honest way to ask for
/// one.
#[derive(Clone, Copy, Debug)]
pub struct ListRow<'a> {
    /// The row's label, in [`Theme::caption`] and [`Tone::Ink`].
    pub label: &'a str,
    /// The trailing value, right-aligned, in [`Theme::caption`] and
    /// [`Tone::Ink`] — like the label, and for the reason the [module
    /// docs](super) give: a row's two halves are told apart by which edge they
    /// hang off, not by one of them being paler.
    ///
    /// `None` leaves the right of the row empty, which is what a row that is
    /// only a heading wants.
    pub value: Option<&'a str>,
    /// Whether the hairline under the row is drawn. Turn it off on the last row
    /// of a list, where it fences off nothing.
    pub separator: bool,
}

impl<'a> ListRow<'a> {
    /// A row with a label, a hairline, and nothing on the right.
    #[must_use]
    pub const fn new(label: &'a str) -> Self {
        Self {
            label,
            value: None,
            separator: true,
        }
    }

    /// The same row with a trailing value.
    #[must_use]
    pub const fn with_value(mut self, value: &'a str) -> Self {
        self.value = Some(value);
        self
    }

    /// The same row with no hairline under it.
    #[must_use]
    pub const fn without_separator(mut self) -> Self {
        self.separator = false;
        self
    }

    /// Height of one row, hairline included: [`Theme::list_row_height`].
    #[must_use]
    pub fn height(theme: &Theme) -> i32 {
        theme.list_row_height
    }

    /// Draw the row at the top of `area` with no glyph, returning what is left
    /// below it.
    ///
    /// A row that does not fit in `area` is not drawn at all and `area` comes
    /// back unchanged — the same bargain [`KeyValueList`](super::KeyValueList)
    /// strikes, and the way a caller can tell it ran out of room: the returned
    /// rectangle is the one it passed in.
    pub fn draw<D>(&self, target: &mut D, theme: &Theme, area: Rectangle) -> Rectangle
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        if !self.fits(theme, area) {
            return area;
        }
        self.draw_row(target, theme, area, 0);
        layout::take_top(area, Self::height(theme)).1
    }

    /// Draw the row with a glyph on the left, returning what is left below it.
    ///
    /// The label is indented past the glyph by [`Theme::status_icon_gap`] — the
    /// same gap a [`StatusItem`](super::StatusItem) uses, so an icon in a list
    /// and an icon in a status bar sit the same distance from their text. A 12px
    /// cut is what [`Theme::list_row_height`] is tuned for; the indent follows
    /// the glyph's real size, so a larger one shifts the label instead of
    /// overlapping it, but it will overflow the row's height.
    pub fn draw_with_icon<D, I>(
        &self,
        target: &mut D,
        theme: &Theme,
        area: Rectangle,
        glyph: I,
    ) -> Rectangle
    where
        D: DrawTarget,
        D::Color: ToneColor,
        I: IconoirIcon,
    {
        if !self.fits(theme, area) {
            return area;
        }

        let size = glyph_size::<I>();
        let baseline = area.top_left.y + theme.list_row_baseline_dy;
        icon(
            target,
            Point::new(area.top_left.x, baseline - theme.status_icon_rise),
            Tone::Ink,
            glyph,
        );

        self.draw_row(target, theme, area, size + theme.status_icon_gap);
        layout::take_top(area, Self::height(theme)).1
    }

    /// Whether a row would fit in `area`.
    fn fits(&self, theme: &Theme, area: Rectangle) -> bool {
        i32::try_from(area.size.height).unwrap_or(0) >= Self::height(theme)
    }

    /// Label, value and hairline. Shared by both `draw` methods and
    /// `#[inline(never)]` so they use one font-rendering frame between them —
    /// see [`text`](super::text).
    #[inline(never)]
    fn draw_row<D>(&self, target: &mut D, theme: &Theme, area: Rectangle, indent: i32)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let baseline = area.top_left.y + theme.list_row_baseline_dy;
        let right = layout::right(area);

        // Label from the left, value from the right, and nothing arbitrates
        // between them: a label and a value too long for the row together
        // overprint in the middle. Same stance as a
        // [`StatusBar`](super::StatusBar)'s clusters — these are fixed layouts
        // with authored strings, and a row that silently dropped half of itself
        // would be harder to notice than one that visibly collides.
        text(
            target,
            theme.caption,
            self.label,
            Point::new(area.top_left.x + indent, baseline),
            HorizontalAlignment::Left,
            Tone::Ink,
        );

        if let Some(value) = self.value {
            text(
                target,
                theme.caption,
                value,
                Point::new(right, baseline),
                HorizontalAlignment::Right,
                Tone::Ink,
            );
        }

        if self.separator {
            let y = area.top_left.y + Self::height(theme) - 1;
            let _ = Line::new(Point::new(area.top_left.x, y), Point::new(right, y))
                .into_styled(PrimitiveStyle::with_stroke(Tone::Faint.color(), 1))
                .draw(target);
        }
    }
}
