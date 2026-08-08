//! Calendar and scheduling widgets: a meeting-room availability sign, a day
//! timeline in either orientation, an agenda and a next-event card.
//!
//! Where the rest of the kit reports *numbers* — a brew count, a tank level, a
//! link state — this family reports *time*: is the room free right now, what
//! is on today, what is next. It is the widget set a display parked outside a
//! meeting room or on a desk wants, and it is built out of the same vocabulary
//! as everything else in [`epd_ui`](crate): a [`RoomBanner`] is the
//! [`HeroPanel`](crate::HeroPanel) idea with a [`Badge`](crate::Badge)'s
//! inversion trick, an [`Agenda`] row is a [`ListRow`](crate::ListRow)
//! cousin, and a [`Timeline`] block row is a [`BarChart`](crate::BarChart)
//! cousin that positions its blocks by *when* rather than by index.
//!
//! # Two timelines, because orientation decides what a block can say
//!
//! [`Timeline`] and [`DayColumn`] draw the same events off the same window and
//! are not redundant: the axis a timeline spends on the clock is the axis its
//! blocks cannot use for a name. Laid out horizontally a whole working day fits
//! in one strip a couple of dozen pixels tall — an excellent *summary*, and a
//! block barely wide enough for a truncated title. Turned vertical, a block gets
//! the pane's full width for its title and a detail line under it, at the price
//! of only showing a few hours at a time. So the strip is what a screen puts
//! *beside* something else as a footnote about the day, and the column is what a
//! screen hands a whole pane to when the day itself is the subject — which is
//! why the firmware's room sign uses the column and leaves the strip in the kit
//! for the screens whose main business is elsewhere.
//!
//! # Time is minutes since midnight
//!
//! Every instant in this module is a `u16` count of minutes since local
//! midnight, `0..=1440`. That is deliberate, and it is what keeps the module
//! free of a date library on a chip that has no room for one. The firmware
//! already turns a Unix timestamp into civil fields with its own clock
//! module — so the call site does the one multiply it takes to
//! reach this representation:
//!
//! ```ignore
//! let now = u16::from(civil.hour) * 60 + u16::from(civil.minute);
//! ```
//!
//! Nothing here spans midnight: an event that runs past `24:00` is the caller's
//! to split, because a room sign resets at the day boundary anyway and a
//! wrap-aware arithmetic would cost every comparison in the module a branch it
//! does not otherwise need.
//!
//! # The sorted precondition
//!
//! [`Agenda`], [`Timeline`], [`DayColumn`] and [`NextEvent`] all take a
//! `&[Event]` the caller
//! is expected to have **sorted by [`Event::start`]** — which a calendar feed
//! is already, and which is what lets the widgets draw in slice order without a
//! sort of their own. [`room_state`] is the one function that must be correct
//! regardless, since a wrong answer there means a sign that lies about whether
//! the room is free; it is written to be order-independent (see its docs) and
//! so is safe on an unsorted slice, it just cannot make the display *look*
//! tidy if the rows are out of order.
//!
//! # How it degrades to black & white
//!
//! The family follows the [module-wide rule](crate): no fact may live in a
//! grey alone. The loudest signal — [`RoomBanner`]'s FREE/BUSY — is carried by
//! *inversion*, which is the one thing 1-bit does better, so a busy room is a
//! solid black band with white letters on both the grayscale dashboard and the
//! 1-bit reader. [`Timeline`] and [`DayColumn`] distinguish a past event from an
//! upcoming one by **outline versus fill** rather than by tone, because an
//! outline survives the fold where a grey does not — and the column pushes that
//! one step further, spending a Muted outline on the past and an Ink one on a
//! tentative hold so it can tell three states apart without a grey fill in
//! sight. [`Agenda`] marks its current row with a Faint band *and* an ink bar so
//! the emphasis is still there when the band vanishes. See each widget for the
//! specifics.

use u8g2_fonts::FontRenderer;

use core::fmt::Write;

use super::text_width;

mod agenda;
mod banner;
mod column;
mod next;
mod timeline;

pub use agenda::Agenda;
pub use banner::RoomBanner;
pub use column::DayColumn;
pub use next::NextEvent;
pub use timeline::Timeline;

/// One entry on the calendar, occupying `[start, end)` minutes since midnight.
///
/// The strings are borrowed and nothing is formatted here — a `title` is drawn
/// as given and truncated to fit rather than wrapped, so a caller keeps control
/// of what a cramped block says. `location` is the room or the video-call note
/// that an [`Agenda`] row shows on its right; `None` leaves that space empty.
///
/// # `busy`
///
/// Whether the entry actually *occupies* the room. A booking blocks it by
/// default ([`Event::new`] sets `busy = true`); a tentative hold or a
/// transparent "FYI" event that should still appear on the agenda without
/// turning the sign red is marked with [`Event::tentative`]. Only busy events
/// count towards [`room_state`]; every event is drawn by [`Agenda`] and
/// [`Timeline`] regardless, because a display that hid tentative holds would
/// let two people think a contested slot was free.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event<'a> {
    /// Start, in minutes since midnight (`0..=1440`).
    pub start: u16,
    /// End, in minutes since midnight (`0..=1440`), exclusive. A well-formed
    /// event has `end >= start`; a zero-length one draws nothing and never
    /// makes the room busy.
    pub end: u16,
    /// What the entry is called. Drawn truncated to the space available.
    pub title: &'a str,
    /// Where it is, or a short note. Shown by [`Agenda`]; `None` leaves the
    /// row's right side empty.
    pub location: Option<&'a str>,
    /// Whether the entry occupies the room — see the [type docs](Self).
    pub busy: bool,
}

impl<'a> Event<'a> {
    /// A busy event from `start` to `end` (minutes since midnight).
    #[must_use]
    pub const fn new(start: u16, end: u16, title: &'a str) -> Self {
        Self {
            start,
            end,
            title,
            location: None,
            busy: true,
        }
    }

    /// The same event with a location or short note attached.
    #[must_use]
    pub const fn with_location(mut self, location: &'a str) -> Self {
        self.location = Some(location);
        self
    }

    /// The same event marked as not occupying the room — a tentative hold, a
    /// transparent reminder. It still appears on the agenda and timeline but is
    /// ignored by [`room_state`].
    #[must_use]
    pub const fn tentative(mut self) -> Self {
        self.busy = false;
        self
    }

    /// Whether `minute` falls inside `[start, end)`.
    #[must_use]
    pub const fn contains(&self, minute: u16) -> bool {
        self.start <= minute && minute < self.end
    }

    /// Length in minutes, floored at zero.
    #[must_use]
    pub const fn duration(&self) -> u16 {
        self.end.saturating_sub(self.start)
    }
}

/// Whether a room is free or busy at a given instant, and until when.
///
/// The answer [`room_state`] produces and the thing a [`RoomBanner`] draws. The
/// `until` fields are minutes since midnight: a [`RoomState::Busy`] frees up at
/// `until`, and a [`RoomState::Free`] with `until: Some(t)` is only free until
/// the next meeting starts at `t`. A `Free { until: None }` is free for the
/// rest of the day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomState<'a> {
    /// Free now. `until` is when the next meeting begins, or `None` if there is
    /// none left today.
    Free {
        /// When the next booking starts (minutes since midnight), or `None` for
        /// the rest of the day.
        until: Option<u16>,
    },
    /// Busy now, with the meeting that is running and when the room is next
    /// free.
    Busy {
        /// Title of the meeting in progress — the first of a coalesced run of
        /// back-to-back bookings.
        title: &'a str,
        /// When the room is next free (minutes since midnight), after every
        /// booking that runs straight into this one.
        until: u16,
    },
}

/// Is the room free or busy at `now`, and until when?
///
/// The one piece of logic in this family that has to be right on an unsorted,
/// overlapping, ragged slice, because it is what a sign states as fact. So it
/// makes no ordering assumption:
///
/// - **Busy** if any [`busy`](Event::busy) event contains `now`. The run is
///   then *coalesced* to a fixpoint — every busy event whose start touches the
///   run's end (`start <= until`) extends it — so a wall of back-to-back
///   meetings reads as one "busy until 17:00" rather than flickering free in
///   the one-minute seams between them. The reported [`title`](RoomState::Busy::title)
///   is the earliest-starting event covering `now`, i.e. the meeting a person
///   would say is "happening".
/// - **Free** otherwise, until the earliest busy event that starts strictly
///   after `now`, or [`None`](RoomState::Free::until) if the day holds no more.
///
/// Tentative events ([`Event::tentative`]) are skipped entirely: they never
/// make the room busy and never shorten a free window. An empty slice is
/// `Free { until: None }`.
#[must_use]
pub fn room_state<'a>(now: u16, events: &'a [Event<'a>]) -> RoomState<'a> {
    // The meeting "in progress" is the earliest-starting busy event that spans
    // `now`; picking the earliest is what makes an event running inside a
    // longer umbrella booking defer to the umbrella's title.
    let mut current: Option<&Event<'a>> = None;
    for event in events {
        if event.busy && event.contains(now) {
            current = match current {
                Some(seen) if seen.start <= event.start => Some(seen),
                _ => Some(event),
            };
        }
    }

    if let Some(event) = current {
        // Extend the busy run across every booking that touches its trailing
        // edge, re-scanning until nothing grows — which reaches the true end of
        // a chain no matter what order the events arrive in.
        let mut until = event.end;
        loop {
            let mut grown = until;
            for other in events {
                if other.busy && other.start <= until && other.end > grown {
                    grown = other.end;
                }
            }
            if grown == until {
                break;
            }
            until = grown;
        }
        return RoomState::Busy {
            title: event.title,
            until,
        };
    }

    let mut next: Option<u16> = None;
    for event in events {
        if event.busy && event.start > now {
            next = Some(match next {
                Some(seen) => seen.min(event.start),
                None => event.start,
            });
        }
    }
    RoomState::Free { until: next }
}

/// A minutes-since-midnight instant as `"HH:MM"`.
///
/// The clock string every widget in this family shows — an agenda gutter, a
/// "busy until" line, a timeline hour label. Returned as a stack
/// [`heapless::String`] rather than written into a caller buffer because it is
/// always this short and the ergonomics win: a caller writes
/// `text(.., &format_clock(t), ..)` with no scratch to declare. The capacity is
/// generous by a few bytes over the longest output (`"24:00"`), which costs
/// nothing on the stack and leaves no truncation to reason about.
///
/// A value past `1440` is clamped to it, so a bad minute count draws `"24:00"`
/// rather than a wild hour.
#[must_use]
pub fn format_clock(minutes: u16) -> heapless::String<8> {
    let clamped = minutes.min(1440);
    let mut out = heapless::String::new();
    // Infallible: "HH:MM" is five bytes into an eight-byte buffer.
    let _ = write!(out, "{:02}:{:02}", clamped / 60, clamped % 60);
    out
}

/// A span of minutes as a human magnitude: `"25 min"`, `"1 h"`, `"1 h 10"`.
///
/// The relative-time helper, and deliberately *just the magnitude* — no leading
/// preposition. English needs a different one either side of now ("in 25 min"
/// for a start still to come, "for 25 min" for a duration, "free for" on a
/// banner), and a formatter that baked one in would force every other caller to
/// fight it; so the widgets prepend their own word and this returns the part
/// they all share. Under an hour it counts minutes; at an hour or more it reads
/// as `H h MM` with the minutes zero-padded so `"1 h 05"` cannot be misread as
/// `"1 h 50"`, dropping the minutes entirely when they are zero.
///
/// A stack [`heapless::String`], for the same reason as [`format_clock`]; the
/// capacity clears the longest output (`"1440 min"`) with room to spare.
#[must_use]
pub fn format_span(minutes: u16) -> heapless::String<12> {
    let mut out = heapless::String::new();
    if minutes < 60 {
        let _ = write!(out, "{minutes} min");
    } else if minutes.is_multiple_of(60) {
        let _ = write!(out, "{} h", minutes / 60);
    } else {
        let _ = write!(out, "{} h {:02}", minutes / 60, minutes % 60);
    }
    out
}

/// The longest prefix of `body` that fits within `max_width` pixels in `font`.
///
/// The kit's answer to a title that is longer than its block: draw only what
/// fits and stop, returning a sub-slice of the original with no allocation and
/// no ellipsis. There is no `"…"` because the [`Theme`](crate::Theme)'s
/// faces stop at U+00FF (see [`text`](crate::text)) and the ellipsis glyph
/// is above it — so the honest truncation is a hard cut, which on a fixed panel
/// with authored strings reads as "there was more" well enough.
///
/// Prefix widths only ever grow, so the scan can stop at the first char
/// boundary that overflows and keep the last that did not. A `max_width` of
/// zero or a string that cannot fit even one glyph both yield `""`, which draws
/// nothing rather than panicking.
pub(crate) fn fit_prefix<'a>(font: &FontRenderer, body: &'a str, max_width: i32) -> &'a str {
    if max_width <= 0 {
        return "";
    }
    if text_width(font, body) <= max_width {
        return body;
    }

    let mut fit = "";
    for (index, _) in body.char_indices() {
        if index == 0 {
            continue;
        }
        let candidate = &body[..index];
        if text_width(font, candidate) <= max_width {
            fit = candidate;
        } else {
            break;
        }
    }
    fit
}
