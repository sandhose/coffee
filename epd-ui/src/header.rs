//! The screen title and its right-hand slot.

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;

use super::{HorizontalAlignment, Rule, Theme, Tone, ToneColor, layout, text};

/// A title on the left, a secondary string on the right, and a [`Rule`] under
/// both.
///
/// The two strings share one baseline but not one face: the title uses
/// [`Theme::title`] and the slot [`Theme::subtitle`], both [`Tone::Ink`], so
/// the pair reads as "what this is" followed by "and when / which one" rather
/// than as two competing headings — a difference of size, never of tone (see
/// the [module docs](super)). Sharing the baseline is
/// what holds them together despite the size difference, and is why
/// [`text`](super::text) positions by baseline at all.
///
/// The slot is a plain `&str` rather than an `Option`, because a header whose
/// right-hand side is empty reads as a layout bug. A screen with nothing to
/// put there should say so — the coffee dashboard passes `"no time sync"`
/// where the date goes when the board never managed to reach the NTP pool,
/// which is both honest and the same shape as the string it replaces.
#[derive(Clone, Copy, Debug)]
pub struct Header<'a> {
    /// The left-hand title.
    pub title: &'a str,
    /// The right-hand secondary string.
    pub slot: &'a str,
}

impl<'a> Header<'a> {
    /// A header with `title` on the left and `slot` on the right.
    #[must_use]
    pub const fn new(title: &'a str, slot: &'a str) -> Self {
        Self { title, slot }
    }

    /// Total height a header occupies inside its area: down to the bottom of
    /// the rule.
    #[must_use]
    pub fn height(theme: &Theme) -> i32 {
        theme.header_rule_dy + Rule::height()
    }

    /// Draw the header at the top of `area`, and return what is left below it.
    ///
    /// Returning the remaining rectangle rather than nothing is what keeps the
    /// caller from having to know [`Theme::header_rule_dy`]: the body of the
    /// screen is laid out in the returned area, and moving the rule down is a
    /// theme edit rather than an edit to every screen.
    ///
    /// `#[inline(never)]`: two font runs plus the rule. See
    /// [`text`](super::text).
    #[inline(never)]
    pub fn draw<D>(&self, target: &mut D, theme: &Theme, area: Rectangle) -> Rectangle
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let baseline = area.top_left.y + theme.header_baseline_dy;
        text(
            target,
            theme.title,
            self.title,
            Point::new(area.top_left.x, baseline),
            HorizontalAlignment::Left,
            Tone::Ink,
        );
        text(
            target,
            theme.subtitle,
            self.slot,
            Point::new(layout::right(area), baseline),
            HorizontalAlignment::Right,
            Tone::Ink,
        );

        Rule::across(area, area.top_left.y + theme.header_rule_dy).draw(target);

        layout::take_top(area, Self::height(theme)).1
    }
}
