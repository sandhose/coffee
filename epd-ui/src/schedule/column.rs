//! The vertical day column.

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{Line, PrimitiveStyle, Rectangle, Triangle};

use crate::{
    HorizontalAlignment, Theme, Tone, ToneColor, layout, line_extent, text, text_extent, text_width,
};

use super::{Event, fit_prefix, format_clock};

/// A vertical timeline: time runs down the area, events are blocks placed by
/// when they happen.
///
/// The sibling of [`Timeline`](super::Timeline) turned through ninety degrees,
/// and the shape every commercial room panel settles on for a reason. A
/// horizontal strip has one axis to spend and spends it on the clock, which
/// leaves a block 40px wide and one line tall — enough for a position, not
/// enough for a name. Down the page a block gets the *full pane width* for its
/// title and the height it earns from its duration, so a half-hour meeting is a
/// readable box with a name and a start time in it rather than a tick mark. That
/// is the whole reason this exists next to the strip: the strip answers "how
/// much of the day is gone", the column answers "what is in the next few hours,
/// and how long is the gap I could grab".
///
/// # The area is the window
///
/// The column fills whatever [`Rectangle`] it is handed and maps `[from, to]`
/// linearly onto its height — so unlike most of the kit there is no `height()`
/// to ask for, because the vertical span *is* the scale. A caller that wants
/// bigger blocks does not make the widget taller, it narrows the window: five
/// hours over 216px is about 43px an hour, which is the resolution at which a
/// 30-minute booking still holds a title. Events wholly outside the window are
/// skipped and ones that straddle an edge are clipped to it, so the same day's
/// slice can be pointed at any window without pre-filtering — which is what
/// lets a screen slide a five-hour view along with `now` and keep handing over
/// the whole day.
///
/// # The hour gutter
///
/// A fixed column on the left, as wide as `"00:00"` in the caption face plus a
/// gap, holding a right-aligned [`Tone::Muted`] label at every whole hour, with
/// a 1px [`Tone::Faint`] hairline running from it across the event lane. The
/// labels are measured rather than assumed ([`text_width`], [`text_extent`]) so
/// swapping the theme's caption face for a larger one widens the gutter instead
/// of overlapping the blocks. The hairlines are ruled *under* the blocks, so a
/// solid one covers them and a hollow one shows the hour crossing it — which
/// happens to be useful, since an hour line inside a 90-minute box is how you
/// see it is 90 minutes long. It is deliberate that they are *only* decoration:
/// in black & white they vanish and the column loses its ruling but not one
/// fact, because every hour that matters is also printed as a label and every
/// block carries its own start time.
///
/// The window's first and last hour land exactly on the column's top and bottom
/// edges, and their labels are nudged inside rather than allowed to hang past
/// them — nothing in the kit draws outside the rectangle it was handed, and on
/// the firmware's room sign the row below the column belongs to the status bar.
///
/// # Past, confirmed, tentative — in outline versus fill
///
/// Three states, two of them drawn as outlines, none of them drawn as a grey
/// fill (see the [module docs](crate) for why a grey fill is a fact you
/// throw away in 1-bit):
///
/// - **Past** (`end <= now`) is a 1px [`Tone::Muted`] hollow box with Muted
///   text. Done and dimmed on the grayscale panel; in 1-bit it goes as black as
///   the rest, but it is still *hollow*, and hollow-versus-solid is the
///   distinction that survives.
/// - **Confirmed and not past** is a solid [`Tone::Ink`] block with
///   [`Tone::Paper`] letters — the same inversion [`RoomBanner`](super::RoomBanner)
///   uses for BUSY, and the heaviest mark on the column, because a slot that is
///   actually taken is the thing a person at the door needs to see first.
/// - **Tentative and not past** ([`!event.busy`](Event::busy)) is a 1px
///   [`Tone::Ink`] outline with Ink text. A held-but-not-blocking slot should
///   read lighter than a confirmed one without reading as *finished*, so it
///   borrows the past's hollowness and the future's ink rather than getting a
///   tone of its own. The three states are then distinguishable by outline
///   weight and text colour alone, with no reliance on grey — which is the test
///   this family applies to everything it draws.
///
/// A block's title is [`fit_prefix`]-truncated to the block's width, and a block
/// tall enough for two lines adds the start clock and the location under it
/// (`"10:00 · Room 2"`) — which is where a half-hour booking and an hour-long one
/// visibly differ, and the reason the window is worth keeping narrow. A block
/// with room for only the title centres it vertically instead of hanging it off
/// the top padding, because a lone line pinned to the top of a box reads as a box
/// that lost its second line. A block too short for even one line of the label
/// face carries no text at all rather than overflowing into its neighbour — the
/// position and the fill still say when it is and that it is taken.
///
/// # The now marker
///
/// Three marks for one instant, because two of them can be swallowed. A 1px
/// [`Tone::Ink`] line across the event lane says exactly where in the hour we
/// are, and disappears the moment it crosses the ink of the meeting in progress
/// — which is precisely when a room sign is being read. So it is backed by a
/// small filled triangle pointing right at the lane's left edge, sitting in the
/// paper channel that the blocks' inset leaves clear, and by the current time
/// printed in the gutter in [`Tone::Ink`] where every other label is Muted. Any
/// hour label that would land within a caption's line height of that clock is
/// suppressed, since two clock strings stacked on top of each other read as
/// neither. The marker is drawn only when `now` falls inside the window.
#[derive(Clone, Copy, Debug)]
pub struct DayColumn<'a> {
    /// The day's events, expected sorted by [`Event::start`]. Order only
    /// decides which title wins where two blocks overlap; positions do not
    /// depend on it.
    pub events: &'a [Event<'a>],
    /// Top edge of the window, minutes since midnight.
    pub from: u16,
    /// Bottom edge of the window, minutes since midnight. A `to <= from` window
    /// draws an empty column rather than dividing by zero.
    pub to: u16,
    /// Now, minutes since midnight — decides the past/upcoming split and where
    /// the marker goes.
    pub now: u16,
}

impl<'a> DayColumn<'a> {
    /// Gap between the hour gutter's right edge and the event lane, which is
    /// also the paper channel the now-triangle's base sits in.
    const GUTTER_GAP: i32 = 6;
    /// Inset from the event lane's edges to a block, so two adjacent blocks do
    /// not weld into one bar and the now-triangle has paper to sit on.
    const BLOCK_INSET: i32 = 2;
    /// Shortest block the column will draw. Below this a booking is a hairline,
    /// which is still an honest "something is here" and better than nothing.
    const MIN_BLOCK_H: i32 = 2;
    /// Horizontal inset from a block's edge to its text.
    const PADDING_X: i32 = 4;
    /// Vertical inset from a block's top and bottom to its text.
    const PADDING_Y: i32 = 2;
    /// Gap between a block's title line and its detail line.
    const LINE_GAP: i32 = 1;
    /// Half-height of the now-triangle, and how far its tip reaches into the
    /// lane past the base.
    const MARKER_H: i32 = 4;

    /// A column over `[from, to]`.
    #[must_use]
    pub const fn new(events: &'a [Event<'a>], from: u16, to: u16, now: u16) -> Self {
        Self {
            events,
            from,
            to,
            now,
        }
    }

    /// Width of the hour gutter in `theme`: one `"00:00"` plus the gap to the
    /// lane.
    ///
    /// Measured off the widest clock string rather than off the label actually
    /// drawn, so the lane's left edge does not move between `"09:00"` and
    /// `"11:00"`.
    fn gutter_width(theme: &Theme) -> i32 {
        text_width(theme.caption, "00:00") + Self::GUTTER_GAP
    }

    /// The event lane: `area` with the hour gutter taken off its left.
    fn lane(theme: &Theme, area: Rectangle) -> Rectangle {
        let gutter = Self::gutter_width(theme);
        let width = i32::try_from(area.size.width).unwrap_or(0) - gutter;
        Rectangle::new(
            area.top_left + Point::new(gutter, 0),
            Size::new(u32::try_from(width).unwrap_or(0), area.size.height),
        )
    }

    /// Y of `minute` within the column: the top edge for anything at or before
    /// `from`, the bottom edge for anything at or after `to`, linear between.
    ///
    /// The bottom edge here is the exclusive one, the way
    /// [`Rectangle`]'s is — `map(to)` is the row *past* the last, which is what a
    /// block's lower edge wants. Anything drawn *as* a row (an hour line, the now
    /// marker) goes through [`row`](Self::row) instead.
    fn map(&self, minute: u16, area: Rectangle) -> i32 {
        let window = i32::from(self.to.saturating_sub(self.from)).max(1);
        let span = i32::try_from(area.size.height).unwrap_or(0);
        let clamped = minute.clamp(self.from, self.to);
        area.top_left.y + i32::from(clamped - self.from) * span / window
    }

    /// The pixel row `minute` falls on, which is [`map`](Self::map) held one
    /// short of the bottom.
    ///
    /// A window's closing hour maps exactly to the row past the column, so a
    /// hairline or a marker drawn at `map(to)` would land outside the rectangle
    /// the widget was handed — on the status bar below it, in the firmware's
    /// case. Nothing in the kit draws outside its area, so the closing hour is
    /// ruled on the column's last row instead.
    fn row(&self, minute: u16, area: Rectangle) -> i32 {
        self.map(minute, area).min(layout::bottom(area) - 1)
    }

    /// Draw the gutter, the blocks and the now marker over the whole of `area`.
    pub fn draw<D>(&self, target: &mut D, theme: &Theme, area: Rectangle)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        if self.to <= self.from || area.size.height == 0 {
            return;
        }
        let lane = Self::lane(theme, area);
        self.draw_hours(target, theme, area, lane);
        self.draw_blocks(target, theme, lane);
        self.draw_now(target, theme, area, lane);
    }

    /// The hour labels and their hairlines. `#[inline(never)]`: a line, a font
    /// run and a stack buffer per hour. See [`text`].
    #[inline(never)]
    fn draw_hours<D>(&self, target: &mut D, theme: &Theme, area: Rectangle, lane: Rectangle)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let gutter_right = lane.top_left.x - Self::GUTTER_GAP;
        let lane_right = layout::right(lane);
        let top = area.top_left.y;
        let bottom = layout::bottom(area);
        // How close to the now-clock an hour label may come before it is
        // dropped: one line of the face they are both set in.
        let (line_rise, line_drop) = line_extent(theme.caption);
        let now_y = self.marks_now().then(|| self.row(self.now, area));

        // First whole hour at or after `from`, then every hour up to `to`.
        let mut hour = self.from.div_ceil(60) * 60;
        while hour <= self.to {
            let y = self.row(hour, area);
            let _ = Line::new(Point::new(lane.top_left.x, y), Point::new(lane_right, y))
                .into_styled(PrimitiveStyle::with_stroke(Tone::Faint.color(), 1))
                .draw(target);

            let label = format_clock(hour);
            let crowded = now_y.is_some_and(|at| (at - y).abs() < line_rise + line_drop);
            if !crowded {
                // Centred on the hour line rather than sitting on it: the inked
                // extent of this particular string, since a run of digits has no
                // descender and would look dropped if given the face's line box.
                // Then nudged inside the column, because the window's first and
                // last hours land on its very edges and half a clock string
                // hanging past them would print over whatever the column was laid
                // out beside.
                let (rise, drop) = text_extent(theme.caption, &label);
                let baseline = (y + (rise - drop) / 2).max(top + rise).min(bottom - drop);
                text(
                    target,
                    theme.caption,
                    &label,
                    Point::new(gutter_right, baseline),
                    HorizontalAlignment::Right,
                    Tone::Muted,
                );
            }
            hour += 60;
        }
    }

    /// The event blocks and their frames. `#[inline(never)]`: a primitive style
    /// per block, and it hands the text off to
    /// [`draw_block_text`](Self::draw_block_text) so the font temporaries live
    /// in their own frame. See [`text`].
    #[inline(never)]
    fn draw_blocks<D>(&self, target: &mut D, theme: &Theme, lane: Rectangle)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let width = i32::try_from(lane.size.width).unwrap_or(0) - 2 * Self::BLOCK_INSET;
        if width <= 0 {
            return;
        }

        for event in self.events {
            if event.end <= self.from || event.start >= self.to || event.duration() == 0 {
                continue;
            }

            // `map` clamps, so a booking that started before the window or runs
            // past its end is already trimmed to the edge.
            let top = self.map(event.start, lane);
            let bottom = self.map(event.end, lane);
            let height = (bottom - top).max(Self::MIN_BLOCK_H);
            let block = Rectangle::new(
                Point::new(lane.top_left.x + Self::BLOCK_INSET, top),
                Size::new(
                    u32::try_from(width).unwrap_or(0),
                    u32::try_from(height).unwrap_or(0),
                ),
            );

            // Past = Muted outline, tentative = Ink outline, confirmed = Ink
            // fill. Three states without a grey fill between them; see the type
            // docs.
            let past = event.end <= self.now;
            let style = if past {
                PrimitiveStyle::with_stroke(Tone::Muted.color(), 1)
            } else if event.busy {
                PrimitiveStyle::with_fill(Tone::Ink.color())
            } else {
                PrimitiveStyle::with_stroke(Tone::Ink.color(), 1)
            };
            let _ = block.into_styled(style).draw(target);

            let tone = match (past, event.busy) {
                (true, _) => Tone::Muted,
                (false, true) => Tone::Paper,
                (false, false) => Tone::Ink,
            };
            self.draw_block_text(target, theme, block, event, tone);
        }
    }

    /// One block's title, and its `"HH:MM · where"` detail line if the block is
    /// tall enough for a second one.
    ///
    /// `#[inline(never)]`: two font runs, two measurements and a stack buffer.
    /// See [`text`].
    #[inline(never)]
    fn draw_block_text<D>(
        &self,
        target: &mut D,
        theme: &Theme,
        block: Rectangle,
        event: &Event<'a>,
        tone: Tone,
    ) where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let width = i32::try_from(block.size.width).unwrap_or(0) - 2 * Self::PADDING_X;
        let height = i32::try_from(block.size.height).unwrap_or(0) - 2 * Self::PADDING_Y;
        let (title_rise, title_drop) = line_extent(theme.label);
        if width <= 0 || height < title_rise + title_drop {
            return;
        }

        let (detail_rise, detail_drop) = line_extent(theme.caption);
        let two_lines =
            title_rise + title_drop + Self::LINE_GAP + detail_rise + detail_drop <= height;

        // A block with both lines hangs them off its top padding; a block with
        // only room for the title centres it, the way a
        // [`Timeline`](super::Timeline) block does — a lone line pinned to the top
        // of a 20px box reads as a box that lost its second line.
        let left = block.top_left.x + Self::PADDING_X;
        let block_h = i32::try_from(block.size.height).unwrap_or(0);
        let mut baseline = if two_lines {
            block.top_left.y + Self::PADDING_Y + title_rise
        } else {
            block.top_left.y + (block_h + title_rise - title_drop) / 2
        };

        let title = fit_prefix(theme.label, event.title, width);
        text(
            target,
            theme.label,
            title,
            Point::new(left, baseline),
            HorizontalAlignment::Left,
            tone,
        );
        if !two_lines {
            return;
        }

        // "10:00 · Room 2": when it starts, and where — U+00B7 is inside
        // Latin-1, so the `_tf` cuts have it. See the theme's font note.
        let mut detail = heapless::String::<32>::new();
        let _ = detail.push_str(&format_clock(event.start));
        if let Some(location) = event.location {
            let _ = detail.push_str(" \u{b7} ");
            let _ = detail.push_str(location);
        }
        baseline += title_drop + Self::LINE_GAP + detail_rise;
        text(
            target,
            theme.caption,
            fit_prefix(theme.caption, &detail, width),
            Point::new(left, baseline),
            HorizontalAlignment::Left,
            tone,
        );
    }

    /// Whether `now` falls inside the window, i.e. whether there is a marker to
    /// draw and an hour label that might collide with it.
    fn marks_now(&self) -> bool {
        self.from <= self.now && self.now <= self.to && self.to > self.from
    }

    /// The now marker: a line across the lane, a wedge on its left edge and the
    /// time in the gutter. `#[inline(never)]`: a line, a filled triangle and a
    /// font run. See [`text`].
    #[inline(never)]
    fn draw_now<D>(&self, target: &mut D, theme: &Theme, area: Rectangle, lane: Rectangle)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        if !self.marks_now() {
            return;
        }
        let y = self.row(self.now, area);
        let left = lane.top_left.x;

        let _ = Line::new(Point::new(left, y), Point::new(layout::right(lane), y))
            .into_styled(PrimitiveStyle::with_stroke(Tone::Ink.color(), 1))
            .draw(target);

        // A wedge pointing right, based on the lane's edge with its tip in the
        // paper channel the blocks' inset leaves: visible even where the line
        // itself is lost inside the ink of the meeting in progress.
        let _ = Triangle::new(
            Point::new(left - Self::MARKER_H, y - Self::MARKER_H),
            Point::new(left - Self::MARKER_H, y + Self::MARKER_H),
            Point::new(left + Self::BLOCK_INSET, y),
        )
        .into_styled(PrimitiveStyle::with_fill(Tone::Ink.color()))
        .draw(target);

        // The one ink-toned clock in a gutter of Muted ones, which is what makes
        // it read as the live time rather than as another hour.
        let clock = format_clock(self.now);
        let (rise, drop) = text_extent(theme.caption, &clock);
        let baseline = (y + (rise - drop) / 2)
            .max(area.top_left.y + rise)
            .min(layout::bottom(area) - drop);
        text(
            target,
            theme.caption,
            &clock,
            Point::new(left - Self::GUTTER_GAP, baseline),
            HorizontalAlignment::Right,
            Tone::Ink,
        );
    }
}
