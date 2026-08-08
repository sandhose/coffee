//! The engraved double rule.

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{Line, PrimitiveStyle, Rectangle};

use super::{Tone, ToneColor, layout};

/// A horizontal rule made of two 1px lines: [`Tone::Ink`], and
/// [`Tone::Faint`] directly beneath it.
///
/// The second line is the whole point. The panel has no anti-aliasing and no
/// sub-pixel anything, so a single 1px line is as heavy as a rule can get and
/// reads as a hairline; a 2px line reads as a bar. Ink over faint reads as
/// *engraved* — the eye takes the light row for a highlight below a groove —
/// which is a weight neither of the other two options can reach.
///
/// In black & white the faint row vanishes and this degrades to exactly the
/// 1px hairline it was trying to avoid. That is the right degradation: nothing
/// is lost but the texture.
#[derive(Clone, Copy, Debug)]
pub struct Rule {
    /// X of the rule's left end.
    pub left: i32,
    /// X of the pixel just past the rule's right end.
    pub right: i32,
    /// Y of the ink row. The faint row is at `y + 1`.
    pub y: i32,
}

impl Rule {
    /// A rule from `left` to `right` at `y`.
    #[must_use]
    pub const fn new(left: i32, right: i32, y: i32) -> Self {
        Self { left, right, y }
    }

    /// A rule spanning `area`'s full width, at `y` in the same coordinates as
    /// `area` (i.e. absolute, not relative to the area's top).
    ///
    /// Absolute rather than relative because a rule is almost always placed
    /// against something else already positioned absolutely — a baseline, a
    /// card's top edge — and converting back and forth at the call site is
    /// where off-by-ones come from.
    #[must_use]
    pub fn across(area: Rectangle, y: i32) -> Self {
        Self::new(area.top_left.x, layout::right(area), y)
    }

    /// Total height a rule occupies, both rows.
    #[must_use]
    pub const fn height() -> i32 {
        2
    }

    /// Draw both rows.
    ///
    /// `#[inline(never)]`: two `PrimitiveStyle`s and two `Line`s, which is
    /// enough to want their own stack frame. See [`text`](super::text).
    #[inline(never)]
    pub fn draw<D>(&self, target: &mut D)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let _ = Line::new(
            Point::new(self.left, self.y),
            Point::new(self.right, self.y),
        )
        .into_styled(PrimitiveStyle::with_stroke(Tone::Ink.color(), 1))
        .draw(target);
        let _ = Line::new(
            Point::new(self.left, self.y + 1),
            Point::new(self.right, self.y + 1),
        )
        .into_styled(PrimitiveStyle::with_stroke(Tone::Faint.color(), 1))
        .draw(target);
    }
}
