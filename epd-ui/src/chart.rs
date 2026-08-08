//! The bar row.

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{PrimitiveStyle, PrimitiveStyleBuilder, Rectangle};

use super::{HorizontalAlignment, Theme, Tone, ToneColor, text};

/// A bar row's measurements, in pixels.
///
/// Separate from the [`Theme`] because nothing else on a screen has to agree
/// with them: a bar's width is between the bar and its neighbours, and no other
/// widget can be laid out against it. [`BarGeometry::DEFAULT`] is the coffee
/// dashboard's week — seven 30px bars with 16px gaps span 306px, which is what
/// its chart card was sized around.
#[derive(Clone, Copy, Debug)]
pub struct BarGeometry {
    /// Width of one bar.
    pub width: i32,
    /// Gap between two bars.
    pub gap: i32,
    /// Height of the tallest bar. Everything else is scaled against the
    /// largest value in the row, so this is the row's whole vertical budget.
    pub max_height: i32,
    /// Height of a bar with nothing to show — a zero value, or a slot past
    /// [`BarChart::highlight`] that has no data yet.
    ///
    /// Never zero: a column that disappears takes the row's rhythm with it,
    /// and then the reader cannot count the slots. Small enough that it cannot
    /// be mistaken for a count.
    pub stub_height: i32,
    /// Baseline of a bar's caption, below the line the bars stand on.
    pub caption_dy: i32,
}

impl BarGeometry {
    /// The coffee dashboard's geometry: 30px bars, 16px gaps, 32px tall.
    pub const DEFAULT: Self = Self {
        width: 30,
        gap: 16,
        max_height: 32,
        stub_height: 3,
        caption_dy: 12,
    };
}

impl Default for BarGeometry {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// A row of bars with a caption under each, one bar highlighted and the ones
/// after it drawn as empty stubs.
///
/// The shape is "a series in progress": values up to and including
/// [`BarChart::highlight`] are data, everything after it has not happened yet.
/// That is what the three bar styles are for, and they are chosen so the row
/// survives the fold to black & white:
///
/// | slot | fill | stroke | in B/W |
/// |---|---|---|---|
/// | before the highlight | [`Tone::Faint`] | [`Tone::Ink`] | hollow, full height |
/// | the highlight | [`Tone::Ink`] | — | solid |
/// | after it | — | [`Tone::Muted`] | hollow stub |
///
/// The past bars carry their fill *inside* an ink stroke precisely because the
/// fill vanishes in B/W (see the [module docs](super)): what is left is an
/// outline of the right height, which still reads. A past bar and a pending one
/// then differ only in height — but a pending one is 3px tall, so that
/// difference is not subtle.
///
/// Heights are relative: the largest logged value is drawn at
/// [`BarGeometry::max_height`] and everything else in proportion. There is no
/// axis and no printed scale, so an absolute mapping would only be a number the
/// reader cannot check — the shape of the series is the point, and the total
/// belongs beside the chart as text.
#[derive(Clone, Copy, Debug)]
pub struct BarChart<'a> {
    /// One value per slot. Slots past [`BarChart::highlight`] are ignored, so
    /// a caller with a fixed-size array does not have to truncate it.
    pub values: &'a [u16],
    /// Index of the highlighted slot — "now" in the series. Values at higher
    /// indices are treated as not-yet-known regardless of what they hold.
    ///
    /// Out of range means every slot is history: nothing is highlighted and
    /// nothing is a stub.
    pub highlight: usize,
    /// One short caption per slot, drawn centred beneath its bar — day
    /// initials, hour numbers. A row shorter than `values` simply leaves the
    /// remaining bars unlabelled.
    pub captions: &'a [&'a str],
    /// Bar measurements. [`BarGeometry::DEFAULT`] unless a caller says
    /// otherwise.
    pub geometry: BarGeometry,
}

impl<'a> BarChart<'a> {
    /// A chart with [`BarGeometry::DEFAULT`].
    #[must_use]
    pub const fn new(values: &'a [u16], highlight: usize, captions: &'a [&'a str]) -> Self {
        Self {
            values,
            highlight,
            captions,
            geometry: BarGeometry::DEFAULT,
        }
    }

    /// The same chart with different measurements.
    #[must_use]
    pub const fn with_geometry(mut self, geometry: BarGeometry) -> Self {
        self.geometry = geometry;
        self
    }

    /// Total width of the row in pixels, gaps included but not trailing.
    ///
    /// What a caller needs to right-align or centre the row inside a card,
    /// since [`BarChart::draw`] anchors from the left.
    #[must_use]
    pub fn width(&self) -> i32 {
        let count = i32::try_from(self.values.len()).unwrap_or(0);
        if count == 0 {
            return 0;
        }
        count * self.geometry.width + (count - 1) * self.geometry.gap
    }

    /// The sum of the slots that count as data — up to and including
    /// [`BarChart::highlight`].
    ///
    /// Offered here rather than left to the caller so that the number printed
    /// beside a chart cannot disagree with the bars drawn in it, which is
    /// exactly the sort of inconsistency a wall display gets away with for
    /// weeks.
    #[must_use]
    pub fn total(&self) -> u32 {
        self.logged().iter().copied().map(u32::from).sum()
    }

    /// The slots that count as data.
    fn logged(&self) -> &[u16] {
        let end = self.highlight.saturating_add(1).min(self.values.len());
        &self.values[..end]
    }

    /// Draw the row with the bottom-left corner of the first bar at `base`.
    ///
    /// Bars grow upwards from `base.y` (which is the first row of pixels
    /// *below* them, so `base.y` itself is never painted) and captions sit
    /// [`BarGeometry::caption_dy`] below it. Anchoring on the baseline rather
    /// than on a bounding rectangle is what lets a caller line the row up with
    /// a text baseline beside it.
    ///
    /// `#[inline(never)]`: three primitive styles and a font run per bar. See
    /// [`text`](super::text).
    #[inline(never)]
    pub fn draw<D>(&self, target: &mut D, theme: &Theme, base: Point)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let peak = self.logged().iter().copied().max().unwrap_or(0);

        let past = PrimitiveStyleBuilder::new()
            .fill_color(Tone::Faint.color())
            .stroke_color(Tone::Ink.color())
            .stroke_width(1)
            .build();
        let highlight = PrimitiveStyle::with_fill(Tone::Ink.color());
        let pending = PrimitiveStyle::with_stroke(Tone::Muted.color(), 1);

        for (index, value) in self.values.iter().copied().enumerate() {
            let offset =
                i32::try_from(index).unwrap_or(0) * (self.geometry.width + self.geometry.gap);
            let x = base.x + offset;

            let (style, height) = match index.cmp(&self.highlight) {
                core::cmp::Ordering::Less => (past, self.scaled(value, peak)),
                core::cmp::Ordering::Equal => (highlight, self.scaled(value, peak)),
                core::cmp::Ordering::Greater => (pending, self.geometry.stub_height),
            };

            let bar = Rectangle::new(
                Point::new(x, base.y - height),
                Size::new(
                    u32::try_from(self.geometry.width).unwrap_or(0),
                    u32::try_from(height).unwrap_or(0),
                ),
            );
            let _ = bar.into_styled(style).draw(target);

            if let Some(caption) = self.captions.get(index) {
                text(
                    target,
                    theme.label,
                    caption,
                    Point::new(
                        x + self.geometry.width / 2,
                        base.y + self.geometry.caption_dy,
                    ),
                    HorizontalAlignment::Center,
                    Tone::Muted,
                );
            }
        }
    }

    /// Height of the bar for `value` in a row whose largest logged value is
    /// `peak`, never below [`BarGeometry::stub_height`].
    fn scaled(&self, value: u16, peak: u16) -> i32 {
        if peak == 0 {
            return self.geometry.stub_height;
        }
        let scaled = i32::from(value) * self.geometry.max_height / i32::from(peak);
        scaled.max(self.geometry.stub_height)
    }
}
