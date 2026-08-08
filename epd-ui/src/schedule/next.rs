//! The compact single upcoming item.

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;
use embedded_iconoir::icons::size12px::system::Calendar;

use u8g2_fonts::FontRenderer;

use crate::{HorizontalAlignment, Theme, Tone, ToneColor, glyph_size, icon, line_extent, text};

use super::{Event, fit_prefix, format_clock, format_span};

/// A small two-line card for the one event coming up next.
///
/// The corner widget: a `"NEXT"` tab beside a calendar glyph, the meeting on
/// its own line, and `"10:00 · in 25 min"` under it — the absolute start from
/// [`format_clock`] and the relative countdown from [`format_span`] with the
/// `"in"` this call site supplies. Small enough to tuck into a spare corner of a
/// dashboard whose main business is something else, which is where a person
/// most wants "what's next" without a whole agenda.
///
/// # Nothing left today
///
/// A display that empties out reads as broken, so an evening with no more
/// meetings is a *stated* fact: the tab stays and the line becomes `"Nothing
/// scheduled"`, the same shape as a real entry rather than a blank. Construct
/// with [`NextEvent::new`] and the widget finds the next start itself; the
/// `None` case falls out of an empty search.
///
/// # What counts as "next"
///
/// The earliest event that has not yet *started* (`start > now`). An event
/// already under way is the province of the [`RoomBanner`](super::RoomBanner)
/// and the [`Agenda`](super::Agenda)'s emphasised row; here "next" means the one
/// still ahead, which is the countdown a corner card is for.
///
/// # Two sizes of "next"
///
/// The card came out of a dashboard corner, where the next meeting is a footnote
/// beside something else and a caption-sized title is right. A room sign is the
/// other case: the next meeting is half of what the panel exists to say, it sits
/// directly under a [`RoomBanner`](super::RoomBanner) that shouts FREE or BUSY in
/// the display face, and a caption under all that reads as a caption — nothing to
/// do with the space available, only with what it is next to. So
/// [`NextEvent::strong()`] moves the title up to the theme's subtitle face and
/// leaves the tab and the detail line alone, which is enough for the title to
/// hold its own against the banner without becoming a second headline. The
/// layout is measured either way, so [`NextEvent::height`] reports what the card
/// will actually take and a caller can centre it in whatever it was given.
#[derive(Clone, Copy, Debug)]
pub struct NextEvent<'a> {
    /// The upcoming event, or `None` when the day holds no more.
    pub event: Option<&'a Event<'a>>,
    /// Now, minutes since midnight — the countdown's origin.
    pub now: u16,
    /// Whether to set the title in the theme's subtitle face rather than its
    /// caption — see the [type docs](Self). Off by default, which is the corner
    /// card.
    pub strong: bool,
}

impl<'a> NextEvent<'a> {
    /// Vertical gap between the three stacked lines.
    const GAP: i32 = 4;
    /// Gap between the calendar glyph and the `"NEXT"` tab.
    const ICON_GAP: i32 = 4;

    /// A card for whichever event starts next after `now`.
    #[must_use]
    pub fn new(now: u16, events: &'a [Event<'a>]) -> Self {
        let event = events
            .iter()
            .filter(|event| event.start > now)
            .min_by_key(|event| event.start);
        Self::from_event(now, event)
    }

    /// A card for an event the caller has already chosen (or `None`).
    #[must_use]
    pub const fn from_event(now: u16, event: Option<&'a Event<'a>>) -> Self {
        Self {
            event,
            now,
            strong: false,
        }
    }

    /// The same card with its title in the subtitle face — the room-sign size.
    /// See the [type docs](Self).
    #[must_use]
    pub const fn strong(mut self) -> Self {
        self.strong = true;
        self
    }

    /// The face the title is set in: the subtitle face when
    /// [`strong()`](Self::strong), the caption face otherwise.
    fn title_font(&self, theme: &Theme) -> &'static FontRenderer {
        if self.strong {
            theme.subtitle
        } else {
            theme.caption
        }
    }

    /// How tall the card will draw in `theme`: the tab, the title and — when
    /// there is an event to count down to — the detail line, with a gap between
    /// each.
    ///
    /// Measured rather than fixed, so a caller can centre the card in a pane
    /// without knowing which face [`strong()`](Self::strong) picked. The `None`
    /// card is one line shorter because it has no clock to print, which is
    /// deliberate: it is short because it says less, not because it is a
    /// placeholder.
    #[must_use]
    pub fn height(&self, theme: &Theme) -> i32 {
        let (label_r, label_d) = line_extent(theme.label);
        let (title_r, title_d) = line_extent(self.title_font(theme));
        let mut total = label_r + label_d + Self::GAP + title_r + title_d;
        if self.event.is_some() {
            let (caption_r, caption_d) = line_extent(theme.caption);
            total += Self::GAP + caption_r + caption_d;
        }
        total
    }

    /// Draw the card at the top-left of `area`.
    ///
    /// `#[inline(never)]`: a glyph, three font runs and two stack buffers. See
    /// [`text`].
    #[inline(never)]
    pub fn draw<D>(&self, target: &mut D, theme: &Theme, area: Rectangle)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let left = area.top_left.x;
        let title_font = self.title_font(theme);
        let (label_r, label_d) = line_extent(theme.label);
        let (title_r, title_d) = line_extent(title_font);
        let (caption_r, _) = line_extent(theme.caption);

        // The "NEXT" tab, with a calendar glyph optically level with its caps.
        let mut y = area.top_left.y;
        let glyph = glyph_size::<Calendar>();
        icon(target, Point::new(left, y), Tone::Muted, Calendar);
        text(
            target,
            theme.label,
            "NEXT",
            Point::new(left + glyph + Self::ICON_GAP, y + label_r),
            HorizontalAlignment::Left,
            Tone::Muted,
        );
        y += label_r + label_d + Self::GAP;

        let width = i32::try_from(area.size.width).unwrap_or(0);

        let Some(event) = self.event else {
            text(
                target,
                title_font,
                fit_prefix(title_font, "Nothing scheduled", width),
                Point::new(left, y + title_r),
                HorizontalAlignment::Left,
                Tone::Ink,
            );
            return;
        };

        let title = fit_prefix(title_font, event.title, width);
        text(
            target,
            title_font,
            title,
            Point::new(left, y + title_r),
            HorizontalAlignment::Left,
            Tone::Ink,
        );
        y += title_r + title_d + Self::GAP;

        // "10:00 · in 25 min": the clock the meeting starts at, and how far off
        // that is. U+00B7 is inside Latin-1; see the theme's font note.
        let mut detail = heapless::String::<24>::new();
        let _ = detail.push_str(&format_clock(event.start));
        let _ = detail.push_str(" \u{b7} in ");
        let _ = detail.push_str(&format_span(event.start.saturating_sub(self.now)));
        text(
            target,
            theme.caption,
            &detail,
            Point::new(left, y + caption_r),
            HorizontalAlignment::Left,
            Tone::Muted,
        );
    }
}
