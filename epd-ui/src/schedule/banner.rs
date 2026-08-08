//! The meeting-room hero: one big FREE or BUSY.

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{PrimitiveStyle, Rectangle};

use crate::{HorizontalAlignment, Theme, Tone, ToneColor, layout, line_extent, text};

use super::{Event, RoomState, fit_prefix, format_clock, format_span, room_state};

/// The default screen a room display shows: the word **FREE** or **BUSY** as
/// large as the kit can draw it, over a line saying until when.
///
/// A domain [`HeroPanel`](crate::HeroPanel) — one figure, centred, meant to
/// be read across a room — except the figure is a *state* and the state is
/// carried by inversion rather than by size alone. **BUSY** fills the panel
/// with a solid [`Tone::Ink`] band and prints the word in [`Tone::Paper`]; a
/// [`Badge::Solid`](crate::BadgeStyle::Solid) writ large. **FREE** is the
/// opposite: a [`Tone::Paper`] panel inside a 1px [`Tone::Ink`] frame with ink
/// letters.
///
/// # Why inversion, and not tone
///
/// This is the one fact on the whole display that must never be misread, and it
/// has to be as clear on the 1-bit NFC-style refresh as on the four-grey
/// dashboard. Inversion is exactly the signal that survives the fold to black &
/// white unchanged (see the [module docs](crate)): Paper and Ink are at the
/// extremes already, so a busy band is hard white-on-black in both modes,
/// carrying *more* contrast in 1-bit than any grey the panel can otherwise
/// reach. A tonal cue — a grey band, say — would be the loudest thing on the
/// grayscale screen and then vanish or go solid on the other. So the state is
/// the fill, and everything else on the panel is quiet.
///
/// # What the second line says
///
/// A busy room shows the meeting in progress and `"until HH:MM"` — the one
/// question a person standing at the door is asking. A free room shows how long
/// the window is with the relative [`format_span`] (`"for 25 min"`), because
/// "can I grab it for a quick call?" is answered by a duration, not a clock
/// time; a room free for the rest of the day says `"all day"`. The banner keeps
/// `now` so it can turn a [`RoomState`]'s absolute `until` into that duration.
#[derive(Clone, Copy, Debug)]
pub struct RoomBanner<'a> {
    /// The state to draw.
    pub state: RoomState<'a>,
    /// Now, in minutes since midnight — used to turn a free window's end into a
    /// "for N min" duration.
    pub now: u16,
}

impl<'a> RoomBanner<'a> {
    /// Horizontal inset from the panel edge to the text, so a long meeting
    /// title has a margin before the frame.
    pub const PADDING_X: i32 = 16;
    /// Vertical gap between the big word and the line under it.
    pub const GAP: i32 = 8;

    /// A banner from an already-computed [`RoomState`].
    #[must_use]
    pub const fn from_state(now: u16, state: RoomState<'a>) -> Self {
        Self { state, now }
    }

    /// A banner that computes its own state from `now` and the day's events —
    /// the usual entry point, so a caller hands over the same slice it gives the
    /// agenda and the timeline. See [`room_state`].
    #[must_use]
    pub fn new(now: u16, events: &'a [Event<'a>]) -> Self {
        Self::from_state(now, room_state(now, events))
    }

    /// Paint the banner over `area`.
    pub fn draw<D>(&self, target: &mut D, theme: &Theme, area: Rectangle)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        match self.state {
            RoomState::Busy { title, until } => self.draw_busy(target, theme, area, title, until),
            RoomState::Free { until } => self.draw_free(target, theme, area, until),
        }
    }

    /// The busy panel: an ink band, the word in paper, the meeting and its end
    /// under it. `#[inline(never)]`: a fill, three font runs and a stack
    /// buffer. See [`text`].
    #[inline(never)]
    fn draw_busy<D>(&self, target: &mut D, theme: &Theme, area: Rectangle, title: &str, until: u16)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let _ = area
            .into_styled(PrimitiveStyle::with_fill(Tone::Ink.color()))
            .draw(target);

        let mut until_line = heapless::String::<16>::new();
        let _ = until_line.push_str("until ");
        let _ = until_line.push_str(&format_clock(until));

        let inner = i32::try_from(area.size.width).unwrap_or(0) - 2 * Self::PADDING_X;
        let title = fit_prefix(theme.subtitle, title, inner);

        let (word_r, word_d) = line_extent(theme.title);
        let (title_r, title_d) = line_extent(theme.subtitle);
        let (line_r, line_d) = line_extent(theme.caption);
        let total =
            (word_r + word_d) + Self::GAP + (title_r + title_d) + Self::GAP + (line_r + line_d);

        let cx = layout::centre_x(area);
        let area_h = i32::try_from(area.size.height).unwrap_or(0);
        let mut y = area.top_left.y + ((area_h - total) / 2).max(0);

        text(
            target,
            theme.title,
            "BUSY",
            Point::new(cx, y + word_r),
            HorizontalAlignment::Center,
            Tone::Paper,
        );
        y += word_r + word_d + Self::GAP;
        text(
            target,
            theme.subtitle,
            title,
            Point::new(cx, y + title_r),
            HorizontalAlignment::Center,
            Tone::Paper,
        );
        y += title_r + title_d + Self::GAP;
        text(
            target,
            theme.caption,
            &until_line,
            Point::new(cx, y + line_r),
            HorizontalAlignment::Center,
            Tone::Paper,
        );
    }

    /// The free panel: a paper field in an ink frame, the word in ink, the
    /// window length under it. `#[inline(never)]`: a fill, a stroke, two font
    /// runs. See [`text`].
    #[inline(never)]
    fn draw_free<D>(&self, target: &mut D, theme: &Theme, area: Rectangle, until: Option<u16>)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let _ = area
            .into_styled(PrimitiveStyle::with_fill(Tone::Paper.color()))
            .draw(target);
        let _ = area
            .into_styled(PrimitiveStyle::with_stroke(Tone::Ink.color(), 1))
            .draw(target);

        let mut line = heapless::String::<16>::new();
        match until {
            Some(start) => {
                let _ = line.push_str("for ");
                let _ = line.push_str(&format_span(start.saturating_sub(self.now)));
            }
            None => {
                let _ = line.push_str("all day");
            }
        }

        let (word_r, word_d) = line_extent(theme.title);
        let (line_r, line_d) = line_extent(theme.caption);
        let total = (word_r + word_d) + Self::GAP + (line_r + line_d);

        let cx = layout::centre_x(area);
        let area_h = i32::try_from(area.size.height).unwrap_or(0);
        let mut y = area.top_left.y + ((area_h - total) / 2).max(0);

        text(
            target,
            theme.title,
            "FREE",
            Point::new(cx, y + word_r),
            HorizontalAlignment::Center,
            Tone::Ink,
        );
        y += word_r + word_d + Self::GAP;
        text(
            target,
            theme.caption,
            &line,
            Point::new(cx, y + line_r),
            HorizontalAlignment::Center,
            Tone::Muted,
        );
    }
}
