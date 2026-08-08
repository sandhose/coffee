//! The link-strength staircase.

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{PrimitiveStyle, Rectangle};

use super::{Tone, ToneColor};

/// The classic wi-fi staircase: `bars` ascending columns, the ones up to
/// `level` filled and the rest hollow.
///
/// Drawn rather than taken from [`embedded_iconoir`], because Iconoir's
/// connectivity set has one wi-fi glyph and not five — a glyph can say
/// *whether* there is a link, which is what [`status::wifi_link`](super::status)
/// uses it for, but not how good it is. This widget is the other half of that
/// pair, sized to sit beside a 12px glyph in a
/// [`StatusBar`](super::StatusBar) cluster.
///
/// # Why hollow rather than grey
///
/// A dead bar is a 1px [`Tone::Muted`] outline, not a Muted fill. A Muted fill
/// would be dark grey against black on the grayscale panel — a distinction the
/// glass barely holds — and in black & white it is *the same colour as a live
/// bar*, which would delete the reading entirely. Solid against hollow is the
/// one contrast that survives the fold to two levels, and it is the same trick
/// [`BarChart`](super::BarChart) plays with its logged bars.
///
/// That constraint sets the geometry. Bars are
/// [`BAR_WIDTH`](SignalBars::BAR_WIDTH) `= 4`px wide so a 1px outline still
/// leaves an interior to be hollow, and the shortest bar is `2/(N+1)` of the
/// height rather than `1/N` — at four bars and 12px tall that is 4px instead of
/// 3px, which is the difference between a hole in the middle and a bar that
/// looks filled whatever its state. Getting the shortest bar wrong is the whole
/// widget wrong: it is exactly the bar that separates "no signal" from "one
/// bar".
#[derive(Clone, Copy, Debug)]
pub struct SignalBars {
    /// How many bars are filled, counting from the short end. `0` is a dead
    /// link (every bar hollow) and anything at or above [`SignalBars::bars`]
    /// fills them all, so a caller mapping a dBm figure does not have to clamp.
    pub level: u8,
    /// How many bars there are in total.
    pub bars: u8,
    /// Height of the tallest bar, and of the widget as a whole.
    pub height: i32,
    /// Tone for a filled bar.
    pub filled: Tone,
    /// Tone for a hollow bar's 1px outline.
    pub empty: Tone,
}

impl SignalBars {
    /// The default number of bars.
    pub const BARS: u8 = 4;
    /// The default height, matching the 12px Iconoir cut the status line uses.
    pub const HEIGHT: i32 = 12;
    /// Width of one bar. See the [type docs](Self) for why it is not narrower.
    pub const BAR_WIDTH: i32 = 4;
    /// Gap between two bars.
    pub const BAR_GAP: i32 = 2;

    /// Four bars at 12px, `level` of them filled in [`Tone::Ink`].
    #[must_use]
    pub const fn new(level: u8) -> Self {
        Self {
            level,
            bars: Self::BARS,
            height: Self::HEIGHT,
            filled: Tone::Ink,
            empty: Tone::Muted,
        }
    }

    /// The same widget with a different number of bars — three for a link whose
    /// source only reports three states, five to match a phone.
    #[must_use]
    pub const fn with_bars(mut self, bars: u8) -> Self {
        self.bars = bars;
        self
    }

    /// The same widget at a different height.
    #[must_use]
    pub const fn with_height(mut self, height: i32) -> Self {
        self.height = height;
        self
    }

    /// The same widget re-toned for a band whose own text is `tone`.
    ///
    /// On paper (a bar's text is [`Tone::Muted`]) the defaults stand. On an
    /// inverted band ([`Tone::Paper`] text on an [`Tone::Ink`] fill) *both*
    /// tones become Paper: a Muted outline on black is invisible in grayscale
    /// and gone entirely in black & white, so the hollow bars have to be drawn
    /// in the band's own ink. Filled against hollow still reads, which is the
    /// property the widget is built around.
    ///
    /// [`StatusBarPainter`](super::StatusBarPainter) calls this for you, so a
    /// caller handing bars to a cluster does not have to know which style the
    /// bar was built with.
    #[must_use]
    pub const fn on_band(mut self, tone: Tone) -> Self {
        if matches!(tone, Tone::Paper) {
            self.filled = Tone::Paper;
            self.empty = Tone::Paper;
        }
        self
    }

    /// Total width of the staircase, gaps included but not trailing.
    ///
    /// What a cluster advances its cursor by, and what a caller centring the
    /// widget needs.
    #[must_use]
    pub fn width(&self) -> i32 {
        let count = i32::from(self.bars);
        if count <= 0 {
            return 0;
        }
        count * Self::BAR_WIDTH + (count - 1) * Self::BAR_GAP
    }

    /// Draw the staircase with the top-left corner of its bounding box at `at`.
    ///
    /// Top-left rather than baseline anchoring, so it drops in where an
    /// [`icon`](super::icon) would: a caller placing it on a text line puts it
    /// at `baseline - theme.status_icon_rise` exactly as it would a 12px glyph.
    /// The bars grow up from the bottom of that box, so the box's bottom row is
    /// the line every bar stands on regardless of how many there are.
    ///
    /// `#[inline(never)]`: two primitive styles and a rectangle per bar. See
    /// [`text`](super::text).
    #[inline(never)]
    pub fn draw<D>(&self, target: &mut D, at: Point)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let count = i32::from(self.bars);
        if count <= 0 || self.height <= 0 {
            return;
        }

        let fill = PrimitiveStyle::with_fill(self.filled.color());
        let outline = PrimitiveStyle::with_stroke(self.empty.color(), 1);
        let level = i32::from(self.level);

        for index in 0..count {
            // 2/(N+1) .. N+1/(N+1) of the height rather than 1/N .. 1: see the
            // type docs. Floored at 3 so a very short widget still has three
            // rows for an outline with a hole in it.
            let height = (self.height * (index + 2) / (count + 1)).max(3);
            let bar = Rectangle::new(
                Point::new(
                    at.x + index * (Self::BAR_WIDTH + Self::BAR_GAP),
                    at.y + self.height - height,
                ),
                Size::new(
                    u32::try_from(Self::BAR_WIDTH).unwrap_or(0),
                    u32::try_from(height).unwrap_or(0),
                ),
            );

            let style = if index < level { fill } else { outline };
            let _ = bar.into_styled(style).draw(target);
        }
    }
}
