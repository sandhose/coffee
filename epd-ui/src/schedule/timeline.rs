//! The horizontal day strip.

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{Line, PrimitiveStyle, Rectangle, Triangle};

use crate::{HorizontalAlignment, Theme, Tone, ToneColor, line_extent, text};

use super::{Event, fit_prefix, format_clock};

/// A horizontal strip spanning a time window, events drawn as blocks along it.
///
/// The [`BarChart`](crate::BarChart) idea turned on its side and given a
/// clock: a bar row positions its blocks by index, this one positions them by
/// *when they happen* within a window `[from, to]` — a working day `08:00`
/// to `18:00`, or "the next two hours". Free time is the paper between blocks,
/// hour ticks mark the scale, and a notch shows where `now` falls. It is the
/// glance that answers "how much of the afternoon is already gone" without a
/// single number.
///
/// # Past versus upcoming, in outline versus fill
///
/// The one distinction the strip must keep is over-and-done versus still-to-come,
/// and it draws that as **outline for the past, fill for the rest** — never as a
/// grey, because a grey block would vanish in black & white (see the
/// [module docs](crate)) and take half the day's history with it. A past
/// event is a 1px [`Tone::Muted`] hollow box; an ongoing or upcoming one is a
/// solid [`Tone::Ink`] block. In 1-bit the hollow box stays a hollow box and the
/// solid block stays solid, so the reading is identical in both modes. A block's
/// title is drawn inside it, [`fit_prefix`]-truncated to the block's width and
/// simply absent when the block is too narrow for any of it — never overflowing,
/// never panicking.
///
/// # The now marker
///
/// A 1px line down the strip at `now`, topped by a small filled triangle in the
/// paper gutter above it. The triangle is the always-visible half of the pair:
/// the line disappears where it crosses the ink of an ongoing block, but the
/// notch sits on paper above the strip and marks the column regardless. The
/// marker is drawn only when `now` is inside the window.
///
/// # The window is the scale
///
/// There is no printed axis beyond a couple of hour labels, because the window
/// bounds *are* the scale and a block's position within them is the whole
/// message. Events wholly outside `[from, to]` are skipped and ones that
/// straddle an edge are clipped to it, so a caller can point the same day's
/// slice at any window without pre-filtering.
#[derive(Clone, Copy, Debug)]
pub struct Timeline<'a> {
    /// The day's events, expected sorted by [`Event::start`]. Order only
    /// affects which title wins where two blocks overlap; positions do not
    /// depend on it.
    pub events: &'a [Event<'a>],
    /// Left edge of the window, minutes since midnight.
    pub from: u16,
    /// Right edge of the window, minutes since midnight. A `to <= from` window
    /// draws an empty strip rather than dividing by zero.
    pub to: u16,
    /// Now, minutes since midnight — decides the past/upcoming split and where
    /// the marker goes.
    pub now: u16,
    /// Height of an event block, and of the strip itself.
    pub block_height: i32,
    /// Height of an hour tick below the strip.
    pub tick_height: i32,
}

impl<'a> Timeline<'a> {
    /// Default block height. Tall enough for a caption face inside it, short
    /// enough to read as a strip rather than a stack of bars.
    pub const BLOCK_HEIGHT: i32 = 22;
    /// Default hour-tick height.
    pub const TICK_HEIGHT: i32 = 4;
    /// Height of the paper gutter above the strip that the now-notch lives in.
    const NOTCH_HEIGHT: i32 = 5;
    /// Inset from a block's left edge to its title.
    const BLOCK_PADDING: i32 = 3;
    /// Only every second hour is labelled, so the numbers do not collide on a
    /// narrow window.
    const LABEL_EVERY_HOURS: u16 = 2;

    /// A timeline over `[from, to]` with the default geometry.
    #[must_use]
    pub const fn new(events: &'a [Event<'a>], from: u16, to: u16, now: u16) -> Self {
        Self {
            events,
            from,
            to,
            now,
            block_height: Self::BLOCK_HEIGHT,
            tick_height: Self::TICK_HEIGHT,
        }
    }

    /// The same timeline with a taller or shorter block/strip.
    #[must_use]
    pub const fn with_block_height(mut self, block_height: i32) -> Self {
        self.block_height = block_height;
        self
    }

    /// The same timeline with taller or shorter hour ticks.
    #[must_use]
    pub const fn with_tick_height(mut self, tick_height: i32) -> Self {
        self.tick_height = tick_height;
        self
    }

    /// Total height the strip occupies in `theme`: the now-notch gutter, the
    /// block strip, the hour ticks and one line of hour labels.
    #[must_use]
    pub fn height(&self, theme: &Theme) -> i32 {
        let (rise, drop) = line_extent(theme.caption);
        Self::NOTCH_HEIGHT + self.block_height + self.tick_height + rise + drop
    }

    /// The width in pixels of the window, i.e. the strip's drawable span.
    fn span(&self, area: Rectangle) -> i32 {
        i32::try_from(area.size.width).unwrap_or(0)
    }

    /// X of `minute` within the strip: the left edge for anything at or before
    /// `from`, the right edge for anything at or after `to`, linear between.
    fn map(&self, minute: u16, area: Rectangle) -> i32 {
        let window = i32::from(self.to.saturating_sub(self.from)).max(1);
        let clamped = minute.clamp(self.from, self.to);
        let offset = i32::from(clamped - self.from) * self.span(area) / window;
        area.top_left.x + offset
    }

    /// Draw the strip, its ticks and the now marker into the top of `area`.
    pub fn draw<D>(&self, target: &mut D, theme: &Theme, area: Rectangle)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let strip_top = area.top_left.y + Self::NOTCH_HEIGHT;
        self.draw_axis(target, theme, area, strip_top);
        self.draw_blocks(target, theme, area, strip_top);
        self.draw_now(target, area, strip_top);
    }

    /// The hour ticks and the couple of hour labels under them.
    /// `#[inline(never)]`: a line and a font run per hour. See [`text`].
    #[inline(never)]
    fn draw_axis<D>(&self, target: &mut D, theme: &Theme, area: Rectangle, strip_top: i32)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        if self.to <= self.from {
            return;
        }
        let tick_top = strip_top + self.block_height;
        let (rise, _) = line_extent(theme.caption);
        let label_baseline = tick_top + self.tick_height + rise;

        // First whole hour at or after `from`, then every hour up to `to`.
        let mut hour = self.from.div_ceil(60) * 60;
        while hour <= self.to {
            let x = self.map(hour, area);
            let _ = Line::new(
                Point::new(x, tick_top),
                Point::new(x, tick_top + self.tick_height),
            )
            .into_styled(PrimitiveStyle::with_stroke(Tone::Muted.color(), 1))
            .draw(target);

            if (hour / 60).is_multiple_of(Self::LABEL_EVERY_HOURS) {
                let mut label = heapless::String::<8>::new();
                let _ = label.push_str(&format_clock(hour));
                text(
                    target,
                    theme.caption,
                    &label,
                    Point::new(x, label_baseline),
                    HorizontalAlignment::Center,
                    Tone::Muted,
                );
            }
            hour += 60;
        }
    }

    /// The event blocks. `#[inline(never)]`: a primitive style and a font run
    /// per block. See [`text`].
    #[inline(never)]
    fn draw_blocks<D>(&self, target: &mut D, theme: &Theme, area: Rectangle, strip_top: i32)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        for event in self.events {
            if event.end <= self.from || event.start >= self.to || event.duration() == 0 {
                continue;
            }

            let left = self.map(event.start, area);
            let right = self.map(event.end, area);
            let width = (right - left).max(1);
            let block = Rectangle::new(
                Point::new(left, strip_top),
                Size::new(
                    u32::try_from(width).unwrap_or(0),
                    u32::try_from(self.block_height).unwrap_or(0),
                ),
            );

            // Past = hollow, everything else = solid; the split that survives
            // black & white. See the type docs.
            let past = event.end <= self.now;
            if past {
                let _ = block
                    .into_styled(PrimitiveStyle::with_stroke(Tone::Muted.color(), 1))
                    .draw(target);
            } else {
                let _ = block
                    .into_styled(PrimitiveStyle::with_fill(Tone::Ink.color()))
                    .draw(target);
            }

            let text_width = width - 2 * Self::BLOCK_PADDING;
            let title = fit_prefix(theme.label, event.title, text_width);
            if !title.is_empty() {
                let (rise, drop) = line_extent(theme.label);
                let baseline = strip_top + (self.block_height + rise - drop) / 2;
                let tone = if past { Tone::Muted } else { Tone::Paper };
                text(
                    target,
                    theme.label,
                    title,
                    Point::new(left + Self::BLOCK_PADDING, baseline),
                    HorizontalAlignment::Left,
                    tone,
                );
            }
        }
    }

    /// The now marker: a line down the strip and a filled notch in the gutter
    /// above it. `#[inline(never)]`: a line and a filled triangle. See
    /// [`text`].
    #[inline(never)]
    fn draw_now<D>(&self, target: &mut D, area: Rectangle, strip_top: i32)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        if self.now < self.from || self.now > self.to || self.to <= self.from {
            return;
        }
        let x = self.map(self.now, area);

        let _ = Line::new(
            Point::new(x, strip_top),
            Point::new(x, strip_top + self.block_height),
        )
        .into_styled(PrimitiveStyle::with_stroke(Tone::Ink.color(), 1))
        .draw(target);

        // A downward wedge sitting in the paper gutter, tip touching the strip,
        // so the marker is visible even where its line crosses an ink block.
        let top = strip_top - Self::NOTCH_HEIGHT;
        let _ = Triangle::new(
            Point::new(x - 3, top),
            Point::new(x + 3, top),
            Point::new(x, strip_top),
        )
        .into_styled(PrimitiveStyle::with_fill(Tone::Ink.color()))
        .draw(target);
    }
}
