//! The vertical upcoming list.

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{Line, PrimitiveStyle, Rectangle};

use crate::{HorizontalAlignment, Theme, Tone, ToneColor, layout, text, text_width};

use super::{Event, fit_prefix, format_clock};

/// How a row stands relative to `now`, which decides its tone and whether it
/// carries the emphasis band and bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowKind {
    /// Already finished: drawn in [`Tone::Muted`] so it recedes.
    Past,
    /// Still to come, and not the emphasised one: plain ink.
    Ahead,
    /// The current or next event: the Faint band and the ink bar.
    Current,
}

/// A vertical list of events, one row each, the current or next one emphasised.
///
/// The [`ListRow`](crate::ListRow) specialised for time: where a list row
/// is a label and a trailing value, an agenda row is a **time gutter** on the
/// left (`"10:00"`), the title beside it, and the location trailing on the
/// right. Same rhythm, same [`list_row_height`](crate::Theme::list_row_height)
/// pitch and hairline, so an agenda drops into a column beside a stack of list
/// rows and lines up with them.
///
/// # The emphasised row
///
/// Exactly one row is marked: the event that is happening now, or — if none is
/// — the next one to start. It gets a [`Tone::Faint`] band behind it *and* a
/// short [`Tone::Ink`] bar down its left edge. Two cues for one fact on purpose:
/// the band is the grayscale signal and it vanishes in black & white (see the
/// [module docs](crate)), so the ink bar is what carries the emphasis into
/// 1-bit — the same reasoning [`ListRow`](crate::ListRow) leaves to its
/// caller, made concrete here because an agenda always has a "current" row worth
/// pointing at. Events already finished are drawn in [`Tone::Muted`] so they
/// recede on the grayscale panel; a caller that would rather not show them at
/// all passes only the tail of the day.
///
/// # Only what fits
///
/// Rows are drawn top-down until one would overflow `area`, and the leftover
/// [`Rectangle`] is returned — the same bargain the rest of the kit strikes, so
/// an agenda can sit above a footer and hand what it did not use back to the
/// screen. A title too long for its row is [`fit_prefix`]-truncated; a title and
/// a location that would collide are each drawn from their own side and left to
/// meet, as authored fixed layouts do everywhere else in the kit.
#[derive(Clone, Copy, Debug)]
pub struct Agenda<'a> {
    /// The events to list, expected sorted by [`Event::start`].
    pub events: &'a [Event<'a>],
    /// Now, minutes since midnight — picks the emphasised row and dims the
    /// past.
    pub now: u16,
}

impl<'a> Agenda<'a> {
    /// Width of the ink emphasis bar down a current row's left edge.
    const MARKER_WIDTH: i32 = 3;
    /// Gap after the marker column and between the gutter and the title.
    const GAP: i32 = 6;

    /// An agenda of `events` as of `now`.
    #[must_use]
    pub const fn new(events: &'a [Event<'a>], now: u16) -> Self {
        Self { events, now }
    }

    /// Height of one row: [`Theme::list_row_height`](crate::Theme::list_row_height),
    /// shared with [`ListRow`](crate::ListRow) so the two interleave.
    #[must_use]
    pub fn row_height(theme: &Theme) -> i32 {
        theme.list_row_height
    }

    /// The index of the row to emphasise: the first event not yet finished
    /// (ongoing or upcoming), or `None` if the day is over.
    fn current(&self) -> Option<usize> {
        self.events.iter().position(|event| event.end > self.now)
    }

    /// Draw the rows that fit at the top of `area`, returning what is left
    /// below them.
    pub fn draw<D>(&self, target: &mut D, theme: &Theme, area: Rectangle) -> Rectangle
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let current = self.current();
        let mut rest = area;
        let last = self.events.len().saturating_sub(1);

        for (index, event) in self.events.iter().enumerate() {
            if i32::try_from(rest.size.height).unwrap_or(0) < Self::row_height(theme) {
                break;
            }
            let kind = if current == Some(index) {
                RowKind::Current
            } else if event.end <= self.now {
                RowKind::Past
            } else {
                RowKind::Ahead
            };
            let (row, below) = layout::take_top(rest, Self::row_height(theme));
            self.draw_row(target, theme, row, event, kind, index == last);
            rest = below;
        }
        rest
    }

    /// One row: optional band and marker, gutter, title, location, hairline.
    /// `#[inline(never)]`: several primitive styles and three font runs. See
    /// [`text`].
    #[inline(never)]
    fn draw_row<D>(
        &self,
        target: &mut D,
        theme: &Theme,
        row: Rectangle,
        event: &Event<'a>,
        kind: RowKind,
        last: bool,
    ) where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        if kind == RowKind::Current {
            let _ = row
                .into_styled(PrimitiveStyle::with_fill(Tone::Faint.color()))
                .draw(target);
            let bar = Rectangle::new(
                row.top_left + Point::new(0, 2),
                Size::new(
                    u32::try_from(Self::MARKER_WIDTH).unwrap_or(0),
                    row.size.height.saturating_sub(4),
                ),
            );
            let _ = bar
                .into_styled(PrimitiveStyle::with_fill(Tone::Ink.color()))
                .draw(target);
        }

        // A finished event recedes; a live or coming one, and the whole of an
        // emphasised row, stays ink.
        let body = if kind == RowKind::Past {
            Tone::Muted
        } else {
            Tone::Ink
        };

        let baseline = row.top_left.y + theme.list_row_baseline_dy;
        let gutter_x = row.top_left.x + Self::MARKER_WIDTH + Self::GAP;
        text(
            target,
            theme.caption,
            &format_clock(event.start),
            Point::new(gutter_x, baseline),
            HorizontalAlignment::Left,
            body,
        );

        let gutter_w = text_width(theme.caption, "00:00");
        let title_x = gutter_x + gutter_w + Self::GAP;
        let right = layout::right(row);

        // Reserve the location's width on the right, and give the title what is
        // left. Both are measured, so neither has to know the other's length.
        let location_w = event.location.map_or(0, |location| {
            text_width(theme.caption, location) + Self::GAP
        });
        let title = fit_prefix(theme.caption, event.title, right - title_x - location_w);
        text(
            target,
            theme.caption,
            title,
            Point::new(title_x, baseline),
            HorizontalAlignment::Left,
            body,
        );

        if let Some(location) = event.location {
            text(
                target,
                theme.caption,
                location,
                Point::new(right, baseline),
                HorizontalAlignment::Right,
                Tone::Muted,
            );
        }

        if !last {
            let y = layout::bottom(row) - 1;
            let _ = Line::new(Point::new(row.top_left.x, y), Point::new(right, y))
                .into_styled(PrimitiveStyle::with_stroke(Tone::Faint.color(), 1))
                .draw(target);
        }
    }
}
