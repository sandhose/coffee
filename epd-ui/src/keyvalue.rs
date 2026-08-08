//! Key/value rows — the shape a card reader's screen keeps wanting.

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;

use super::{HorizontalAlignment, Theme, Tone, ToneColor, layout, text};

/// One labelled value: a small key above a larger value line.
///
/// This is the NFC screen's `UID` / `04 A2 24 B2 5C 6A 80` pattern. The key is
/// [`Theme::label`] in [`Tone::Muted`] and the value is [`Theme::subtitle`] in
/// [`Tone::Ink`], so the hierarchy is carried by size first and tone second —
/// which is what makes the pair survive the fold to black & white, where the
/// two tones become one (see the [module docs](super)).
///
/// The key sits *above* the value rather than beside it, and that is not a
/// stylistic choice. These rows exist to be drawn into the partial-refresh
/// window of the black & white mode, which is 432px wide, and the values are
/// things like seven bytes of hex or a URL out of an NDEF record — a key column
/// would take 80px off the only axis the value has any room on. Stacked, the
/// value gets the full width and the key costs 10px of height.
#[derive(Clone, Copy, Debug)]
pub struct KeyValue<'a> {
    /// The small label, e.g. `"UID"`.
    pub key: &'a str,
    /// The value under it. Already formatted — no truncation or hex conversion
    /// happens here.
    pub value: &'a str,
}

impl<'a> KeyValue<'a> {
    /// A row with `key` over `value`.
    #[must_use]
    pub const fn new(key: &'a str, value: &'a str) -> Self {
        Self { key, value }
    }

    /// Draw the row with its top-left corner at `at`.
    ///
    /// Both baselines are theme offsets from `at.y`
    /// ([`Theme::kv_key_dy`], [`Theme::kv_value_dy`]) rather than being
    /// measured off the faces, so two rows drawn at a fixed pitch cannot drift
    /// apart because one of them happened to contain a descender.
    ///
    /// `#[inline(never)]`: two font runs. See [`text`](super::text).
    #[inline(never)]
    pub fn draw<D>(&self, target: &mut D, theme: &Theme, at: Point)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        text(
            target,
            theme.label,
            self.key,
            Point::new(at.x, at.y + theme.kv_key_dy),
            HorizontalAlignment::Left,
            Tone::Muted,
        );
        text(
            target,
            theme.subtitle,
            self.value,
            Point::new(at.x, at.y + theme.kv_value_dy),
            HorizontalAlignment::Left,
            Tone::Ink,
        );
    }
}

/// A few [`KeyValue`] rows stacked down an area at a fixed pitch.
///
/// Fixed pitch, not measured: every row is [`Theme::kv_row_height`] tall
/// whatever it contains, so adding a row to the top of a list does not shift
/// the ones below it by an amount that depends on the strings. On a panel whose
/// partial refresh only redraws a window, a layout that reflows when the data
/// changes is a layout that leaves debris outside the window.
///
/// Rows that would not fit inside the area are not drawn at all rather than
/// clipped, since half a line of hex is worse than no line — [`KeyValueList::draw`]
/// reports what it had room for.
#[derive(Clone, Copy, Debug)]
pub struct KeyValueList<'a> {
    /// The rows, top to bottom.
    pub rows: &'a [KeyValue<'a>],
    /// Pitch between two rows' tops. `None` uses [`Theme::kv_row_height`].
    pub row_height: Option<i32>,
}

impl<'a> KeyValueList<'a> {
    /// A list at the theme's row pitch.
    #[must_use]
    pub const fn new(rows: &'a [KeyValue<'a>]) -> Self {
        Self {
            rows,
            row_height: None,
        }
    }

    /// The same list at a different pitch — tighter for a window with more
    /// rows than room.
    #[must_use]
    pub const fn with_row_height(mut self, row_height: i32) -> Self {
        self.row_height = Some(row_height);
        self
    }

    /// Draw the rows down `area`, returning what is left below the last one
    /// that fitted.
    ///
    /// An empty returned rectangle means the area filled up; comparing it
    /// against `area` is how a caller can tell that a row was dropped.
    pub fn draw<D>(&self, target: &mut D, theme: &Theme, area: Rectangle) -> Rectangle
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let pitch = self.row_height.unwrap_or(theme.kv_row_height);
        let mut rest = area;

        for row in self.rows {
            if i32::try_from(rest.size.height).unwrap_or(0) < pitch {
                break;
            }
            row.draw(target, theme, rest.top_left);
            rest = layout::take_top(rest, pitch).1;
        }

        rest
    }
}
