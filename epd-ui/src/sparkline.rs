//! The axis-less trend line.

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{Circle, Line, PrimitiveStyle, Rectangle};

use super::{Tone, ToneColor, layout};

/// A polyline through `values`, scaled to fill its area, with an optional
/// emphasised dot on the last point.
///
/// The complement of [`BarChart`](super::BarChart): bars are for a series you
/// count (fourteen brews on Tuesday), a sparkline is for one you only read the
/// *shape* of. There is no axis, no gridline and no printed scale, because at
/// this size none of them would be legible — and a scale the reader cannot check
/// is worse than none. The numbers belong beside the line as text.
///
/// # Scaling
///
/// The series is scaled to its own minimum and maximum, so the line always uses
/// the full height of its area. That is the only choice that makes a sparkline
/// worth drawing at 30px tall, and it has a consequence worth stating on the
/// screen: two sparklines side by side are **not** comparable, because they are
/// almost certainly on different scales. Where they have to be, the caller
/// should pad both series to a common range before handing them over.
///
/// # In black & white
///
/// Nothing is lost. The stroke and the dot are both [`Tone::Ink`], there is no
/// fill and no tint, so this widget looks the same in 4 levels and in 1 bit —
/// which makes it the safest thing in the kit to put in a partial-refresh
/// window.
///
/// # Degenerate data
///
/// Three cases, all of which real data produces on the first few refreshes
/// after a boot:
///
/// - **Empty.** Nothing is drawn. An empty area is the honest rendering of no
///   data, and a placeholder squiggle would be a lie.
/// - **One sample.** A line needs two points, so the single sample is drawn as
///   the dot, in the middle of the area — regardless of [`Sparkline::dot`],
///   since without it there would be nothing on the glass at all.
/// - **Flat.** A series whose values are all equal has no range to scale
///   against, and is drawn as a horizontal line across the vertical *centre*.
///   Putting it at the top or the bottom would imply a level the data does not
///   carry.
#[derive(Clone, Copy, Debug)]
pub struct Sparkline<'a> {
    /// The series, oldest first. Evenly spaced across the area's width — a
    /// sparkline has no time axis, so samples with gaps in them need padding by
    /// the caller.
    pub values: &'a [u16],
    /// Whether the last point gets an emphasised dot.
    ///
    /// Worth keeping on for a live series: it says which end is *now*, which a
    /// line with two indistinguishable ends does not.
    pub dot: bool,
}

impl<'a> Sparkline<'a> {
    /// Radius of the last-point dot, and the margin reserved for it on every
    /// side.
    pub const DOT_RADIUS: i32 = 2;

    /// A sparkline with the last point emphasised.
    #[must_use]
    pub const fn new(values: &'a [u16]) -> Self {
        Self { values, dot: true }
    }

    /// The same sparkline with no dot — for a closed series, where no end is
    /// "now".
    #[must_use]
    pub const fn without_dot(mut self) -> Self {
        self.dot = false;
        self
    }

    /// The rectangle the line is actually plotted in: `area` inset by
    /// [`Sparkline::DOT_RADIUS`].
    ///
    /// Reserved unconditionally, whether or not the dot is drawn, so that
    /// toggling [`Sparkline::dot`] between two refreshes does not move the
    /// curve. On a panel that only repaints a window, a curve that shifts by two
    /// pixels leaves two pixels of the old one behind.
    #[must_use]
    pub fn plot_area(area: Rectangle) -> Rectangle {
        layout::inset(area, Self::DOT_RADIUS)
    }

    /// Draw the line into `area`.
    ///
    /// `#[inline(never)]`: a primitive style plus a `Line` per segment. See
    /// [`text`](super::text).
    #[inline(never)]
    pub fn draw<D>(&self, target: &mut D, area: Rectangle)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let plot = Self::plot_area(area);
        if self.values.is_empty() || plot.size.width == 0 || plot.size.height == 0 {
            return;
        }

        // The single-sample case has no segments at all, so it is the dot or
        // nothing — see the type docs.
        if let [only] = *self.values {
            let at = Point::new(layout::centre_x(plot), self.y(plot, only));
            self.draw_dot(target, at);
            return;
        }

        let stroke = PrimitiveStyle::with_stroke(Tone::Ink.color(), 1);
        let mut from = Point::new(self.x(plot, 0), self.y(plot, self.values[0]));
        for (index, value) in self.values.iter().copied().enumerate().skip(1) {
            let to = Point::new(self.x(plot, index), self.y(plot, value));
            let _ = Line::new(from, to).into_styled(stroke).draw(target);
            from = to;
        }

        if self.dot {
            self.draw_dot(target, from);
        }
    }

    /// X of sample `index`, spread evenly across `plot` with the first sample on
    /// its left edge and the last on its right.
    fn x(&self, plot: Rectangle, index: usize) -> i32 {
        let count = i32::try_from(self.values.len()).unwrap_or(1);
        let span = i32::try_from(plot.size.width)
            .unwrap_or(0)
            .saturating_sub(1);
        if count <= 1 {
            return plot.top_left.x;
        }
        plot.top_left.x + i32::try_from(index).unwrap_or(0) * span / (count - 1)
    }

    /// Y of `value`, with the series' maximum on `plot`'s top row and its
    /// minimum on the bottom one.
    fn y(&self, plot: Rectangle, value: u16) -> i32 {
        let span = i32::try_from(plot.size.height)
            .unwrap_or(0)
            .saturating_sub(1);
        let bottom = plot.top_left.y + span;

        let low = self.values.iter().copied().min().unwrap_or(0);
        let high = self.values.iter().copied().max().unwrap_or(0);
        if high == low {
            return plot.top_left.y + span / 2;
        }

        let above = i32::from(value - low) * span / i32::from(high - low);
        bottom - above
    }

    /// The emphasised dot: a filled circle, so it reads at 5px across.
    ///
    /// Split out and `#[inline(never)]` so the `Circle`'s style does not land in
    /// [`Sparkline::draw`]'s frame beside the line's. See
    /// [`text`](super::text).
    #[inline(never)]
    fn draw_dot<D>(&self, target: &mut D, at: Point)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let diameter = u32::try_from(2 * Self::DOT_RADIUS + 1).unwrap_or(1);
        let _ = Circle::with_center(at, diameter)
            .into_styled(PrimitiveStyle::with_fill(Tone::Ink.color()))
            .draw(target);
    }
}
