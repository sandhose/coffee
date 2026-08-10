//! A small immediate-mode widget kit for the panel, in *tones* rather than
//! colours.
//!
//! The firmware draws two very different screens onto the same glass. The
//! coffee dashboard runs the panel in 4-level grayscale
//! ([`Gray2`], one luma value per
//! hardware level) and leans on all four of them: paper, a light grey for bar
//! fills, a dark grey for shadows and small print, and ink. The NFC reader
//! runs it in black & white, because that is the only mode with a fast
//! waveform and therefore the only mode that can do partial refreshes — so it
//! has exactly two levels ([`BinaryColor`]).
//!
//! Writing a widget twice, once per colour type, is not worth doing. So
//! nothing in this module names a concrete colour: widgets ask for a [`Tone`],
//! a semantic ink level, and the target's colour type decides what that means
//! through [`ToneColor`]. The same [`Card`] draws a grey drop shadow on the
//! dashboard and a black one in the NFC window, from one call site.
//!
//! # What black & white does to a tone
//!
//! [`ToneColor for BinaryColor`](ToneColor#impl-ToneColor-for-BinaryColor)
//! folds four levels onto two: `Paper` and `Faint` both become
//! [`BinaryColor::Off`], `Muted` and `Ink` both become
//! [`BinaryColor::On`]. Two consequences are worth knowing before you design a
//! screen that has to work in both modes:
//!
//! - **A [`Tone::Faint`] fill disappears.** It is paper in B/W. So no
//!   information may live in a Faint fill alone — it always needs an outline,
//!   a position or a label carrying the same fact. [`BarChart`] is built that
//!   way on purpose: a logged bar is a Faint fill *inside an Ink stroke*, so
//!   in B/W it degrades to a hollow bar of the right height rather than to
//!   nothing.
//! - **A [`Tone::Muted`] shadow becomes solid black.** [`Card`]'s drop shadow
//!   is a grey lip on the dashboard and a hard black lip in the NFC window.
//!   That is not a bug to be worked around: a black offset lip is a perfectly
//!   respectable 1-bit shadow idiom, and it reads as deliberate. What it is
//!   *not* is subtle, so cards in B/W should be used sparingly.
//! - **Mid tones never carry text, in either mode.** Not because of the fold —
//!   because of the glass. A grey glyph at this pitch has no anti-aliasing to
//!   hold its edges and reads as smudged from the far side of a kitchen, so
//!   every label, caption, figure and footer line in the widgets above is
//!   [`Tone::Ink`] (or [`Tone::Paper`] on an inverted band), and hierarchy
//!   between them comes from the [`Theme`]'s font roles rather than from paling
//!   one of them out. The mid tones are for *objects*: [`Card`]'s drop shadow
//!   and tinted body, [`Rule`]'s engraved second row, [`ListRow`]'s hairline,
//!   [`BarChart`]'s bar fills, [`Gauge`]'s tinted track, [`Badge`]'s quiet
//!   outline. The [`schedule`] family predates this rule and still greys its
//!   finished events; it is due the same pass whenever a panel actually draws
//!   it.
//! - **Inverting is the one thing 1-bit does *better*.** A
//!   [`Tone::Paper`]-on-[`Tone::Ink`] band loses nothing in the fold — both
//!   tones are at the extremes already — so [`StatusBar`]'s
//!   [`Inverted`](StatusBarStyle::Inverted) style and a
//!   [`Solid`](BadgeStyle::Solid) [`Badge`] come out as hard white-on-black
//!   with more contrast than the grayscale panel can reach. When a fact has to
//!   survive B/W, inverting it is the move; tonal emphasis is not.
//!
//! # Families of widgets
//!
//! Most of the kit reports numbers, but the [`schedule`] submodule reports
//! *time*: a [`RoomBanner`] that says whether a meeting room is free right now,
//! a [`Timeline`] strip of the day, a [`DayColumn`] that runs the same window
//! down a pane instead of across a strip, an [`Agenda`] of what is coming and a
//! [`NextEvent`] card. It is the same vocabulary pointed at a different job — the
//! banner is a [`HeroPanel`] that carries its FREE/BUSY state by the same
//! inversion a [`Badge`] uses, an agenda row is a [`ListRow`] with a time
//! gutter, a timeline block row is a [`BarChart`] positioned by clock rather
//! than by index — and it carries its own small data model ([`Event`],
//! [`room_state`]) so a call site converts civil time to minutes-since-midnight
//! once and hands the same slice to every widget. See [`schedule`] for the
//! degradation story specific to it.
//!
//! # How the widgets work
//!
//! Immediate mode, no retained tree, no `dyn`. Every widget is a plain struct
//! holding borrowed strings and a `draw` method generic over the target:
//!
//! ```ignore
//! use epd_ui as ui;
//! use epd_ui::{Header, StatCard, Theme};
//!
//! let content = ui::SERIF.content_area(frame.bounding_box());
//! let body = Header::new("Jura X300", "Friday 8 August").draw(frame, &ui::SERIF, content);
//! let [left, middle, right] = ui::layout::columns::<3>(body, ui::SERIF.card_gutter);
//! StatCard::new("TODAY", "14", "brews today").draw(frame, &ui::SERIF, left);
//! ```
//!
//! Two conventions run through all of it:
//!
//! - **Draw errors are discarded.** Every frame buffer in `epd3in7` fails
//!   with [`Infallible`](core::convert::Infallible), and the only other error
//!   a widget can provoke is a glyph a font does not have — which the
//!   [`Theme`]'s renderers are built to ignore. Returning a `Result` nobody
//!   can act on would only push `let _ =` out to the call sites.
//! - **Everything that builds a style or a font run is `#[inline(never)]`.**
//!   The crate denies `clippy::large_stack_frames`, and `embedded-graphics`
//!   styles plus `u8g2-fonts`' glyph walker are chunky enough that a handful
//!   inlined into one function overruns the threshold. Each such function
//!   carries a comment saying so, and all text goes through the single
//!   [`text`] primitive rather than each widget growing its own.
//!
//!   That discipline stops at the module boundary, and callers have to pick it
//!   up: composing a whole screen — header, three cards, a chart and a footer —
//!   in *one* function trips the lint at around 1.1 KiB even though every
//!   widget behind it is `#[inline(never)]`, because the rectangles, points and
//!   borrowed slices of eight call sites still all live in that one frame. Split
//!   a screen into an `#[inline(never)]` function per section, the way the
//!   firmware's `draw` already does, and each stays comfortably inside the
//!   budget.
//!
//! # Why some widgets are drawn one at a time
//!
//! Every [`embedded_iconoir`] glyph is its own zero-sized *type*, so a
//! collection of icon-bearing things — the items of a status bar, the rows of a
//! menu — cannot be a slice: the element type would pin every element to one
//! icon. Without `dyn` and without an allocator, the way out is to keep the
//! heterogeneity in the *call sequence*, and two shapes do that:
//!
//! - **A returned rectangle.** [`ListRow`], [`Gauge`], [`Header`] and
//!   [`KeyValueList`] each hand back what is left of the area below what they
//!   drew, so a screen threads one rectangle through a series of calls and never
//!   adds up a pitch itself.
//! - **A painter.** [`StatusBar::draw`] paints its band and returns a
//!   [`StatusBarPainter`] holding a cursor per cluster, whose methods are
//!   generic over one glyph each. See [`StatusBar`] for the call-site shape.
//!
//! Both monomorphise once per icon actually used, which is also why an unused
//! glyph costs nothing in the binary.
//!
//! [`BinaryColor`]: embedded_graphics::pixelcolor::BinaryColor

#![no_std]

use embedded_graphics::pixelcolor::{BinaryColor, Gray2};
use embedded_graphics::prelude::*;

pub mod layout;
pub mod schedule;
pub mod status;

mod badge;
mod card;
mod chart;
mod gauge;
mod header;
mod hero;
mod keyvalue;
mod list;
mod rule;
mod signal;
mod sparkline;
mod statusbar;
mod text;
mod theme;

pub use badge::{Badge, BadgeStyle};
pub use card::{Card, Emphasis, StatCard};
pub use chart::{BarChart, BarGeometry};
pub use gauge::Gauge;
pub use header::Header;
pub use hero::HeroPanel;
pub use keyvalue::{KeyValue, KeyValueList};
pub use list::ListRow;
pub use rule::Rule;
pub use schedule::{
    Agenda, DayColumn, Event, NextEvent, RoomBanner, RoomState, Timeline, format_clock, format_span,
    room_state,
};
pub use signal::SignalBars;
pub use sparkline::Sparkline;
pub use status::StatusItem;
pub use statusbar::{StatusBar, StatusBarEdge, StatusBarPainter, StatusBarStyle};
pub use text::{glyph_size, icon, line_extent, text, text_extent, text_width};
pub use theme::{SERIF, Theme};

/// Re-exported so call sites can align text without depending on
/// [`u8g2_fonts`] directly.
pub use u8g2_fonts::types::HorizontalAlignment;

/// A semantic ink level.
///
/// The four variants are the panel's four grayscale levels, named for what
/// they are *for* rather than how dark they are — which is what lets the same
/// widget code drive a 4-level grayscale frame and a 1-bit one. See the
/// [module docs](self) for what each one degrades to in black & white.
///
/// The ordering of the variants is deliberate: paper to ink, lightest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tone {
    /// The background. Also what a frame is cleared to.
    ///
    /// Widgets that fill their own background (such as [`Card`]) paint this
    /// explicitly rather than assuming the frame under them is clean, so a
    /// card can be drawn over a chart.
    Paper,
    /// One step off paper: bar fills, a tinted [`Card`] body, the lower half of
    /// an engraved [`Rule`], any large area that wants to read as tinted rather
    /// than drawn.
    ///
    /// **Vanishes in black & white.** Never the only carrier of a fact.
    Faint,
    /// One step off ink: drop shadows, the outline of a quiet pill, a dead
    /// signal bar, a chart's not-yet slot — the edges of objects that have to
    /// be seen without being read.
    ///
    /// **Never type.** A mid-tone glyph has no anti-aliasing to hold its edges
    /// at this pitch and reads as smudged; see the [module docs](self).
    ///
    /// **Becomes ink in black & white**, so a screen that relies on Muted for
    /// hierarchy loses that hierarchy in B/W and has to fall back on size.
    Muted,
    /// Ink. Titles, the big numbers, strokes, anything load-bearing.
    Ink,
}

impl Tone {
    /// The concrete colour this tone means on a given target.
    ///
    /// A convenience for the inference direction that reads better at call
    /// sites: `Tone::Ink.color()` where a `D::Color` is expected, instead of
    /// `<D::Color as ToneColor>::from_tone(Tone::Ink)`.
    #[must_use]
    pub fn color<C: ToneColor>(self) -> C {
        C::from_tone(self)
    }
}

/// A pixel colour that can express the four [`Tone`]s.
///
/// Implemented here for the only two colour types the panel has —
/// [`Gray2`] for the grayscale mode and [`BinaryColor`] for the black & white
/// one — but it is deliberately a public trait: a host-side simulator target
/// (`Rgb888`, say) only has to implement this to render the same widgets.
pub trait ToneColor: PixelColor {
    /// The colour this target uses for `tone`.
    fn from_tone(tone: Tone) -> Self;
}

impl ToneColor for Gray2 {
    /// [`Gray2`]'s luma *is* the panel's 2-bit level, so this mapping is the
    /// hardware's own: 3 = white, 2 = light grey, 1 = dark grey, 0 = black.
    /// These are the four constants the coffee dashboard was written against.
    fn from_tone(tone: Tone) -> Self {
        match tone {
            Tone::Paper => Self::new(3),
            Tone::Faint => Self::new(2),
            Tone::Muted => Self::new(1),
            Tone::Ink => Self::new(0),
        }
    }
}

impl ToneColor for BinaryColor {
    /// Four levels onto two, splitting down the middle: the two light tones
    /// become paper and the two dark ones become ink.
    ///
    /// The split is where it is because the alternative — rounding `Muted` to
    /// paper so only true `Ink` prints — would silently delete every caption,
    /// label and footer on the screen. Losing the *distinction* between Muted
    /// and Ink is recoverable by choosing fonts; losing the text is not. See
    /// the [module docs](self) for the full list of consequences.
    fn from_tone(tone: Tone) -> Self {
        match tone {
            Tone::Paper | Tone::Faint => Self::Off,
            Tone::Muted | Tone::Ink => Self::On,
        }
    }
}
