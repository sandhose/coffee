//! The full-width status bar, and the cursor a screen fills its clusters
//! through.

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{PrimitiveStyle, Rectangle};
use embedded_iconoir::prelude::IconoirIcon;

use super::{
    HorizontalAlignment, Rule, SignalBars, StatusItem, Theme, Tone, ToneColor, layout, line_extent,
    text, text_width,
};

/// The middle dot between two items in a cluster.
///
/// U+00B7, which is inside Latin-1 and therefore present in every `_tf` font
/// cut the [`Theme`] names. A prettier bullet or an em dash is *not* in a `_tf`
/// cut and would silently render as nothing.
const SEPARATOR: &str = "\u{b7}";

/// How a [`StatusBar`] separates itself from the screen it sits against.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StatusBarStyle {
    /// [`Tone::Ink`] content on [`Tone::Paper`], with the engraved
    /// [`Rule`] along the bar's outer-facing edge.
    ///
    /// This is the coffee dashboard's footer generalised, and it is the right
    /// default: it adds one line of provenance to a screen without taking a
    /// band of ink away from the data. The cost is that it only reads as a
    /// status *line*, not as a status *bar* — nothing frames it but the rule.
    #[default]
    Engraved,
    /// [`Tone::Paper`] content on a solid [`Tone::Ink`] band, and no rule —
    /// the band is its own separator.
    ///
    /// Reads as a proper status bar, and it is the one place in this kit where
    /// the fold to black & white makes a widget *better*: an engraved line is
    /// the same ink-on-paper in both modes, whereas an inverted band becomes
    /// hard white-on-black and gains contrast the grayscale version cannot
    /// reach (see the [module docs](super)).
    ///
    /// It is also expensive on e-paper — a 25x480 black band is 12 000 pixels
    /// that have to be driven every refresh, and on the grayscale waveform that
    /// is the slowest transition the panel has. One inverted bar per screen.
    Inverted,
}

/// Which edge of the screen a [`StatusBar`] is parked against.
///
/// All this decides is which side the [`StatusBarStyle::Engraved`] rule goes on
/// and, with it, which side of the band the text is pushed off. The text's
/// baseline is the same distance from the *rule* either way, so a screen that
/// moves its bar from the bottom to the top does not have to re-tune anything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StatusBarEdge {
    /// Against the top of the screen: the rule goes along the band's bottom
    /// edge, between the bar and the content below it.
    Top,
    /// Against the bottom of the screen: the rule goes along the band's top
    /// edge, between the content above it and the bar. What a footer wants.
    #[default]
    Bottom,
}

/// A full-width bar with a left, a centre and a right cluster of short items.
///
/// # Why a painter and not a slice of items
///
/// Every [`embedded_iconoir`] glyph is its own zero-sized type, so
/// `&[StatusItem<'_, I>]` can only hold items that all share *one* icon — which
/// is never what a status bar contains. A `dyn` slice would fix that at the cost
/// of a vtable per glyph and an allocation, in a crate that has neither.
///
/// So the bar hands out a cursor instead. [`StatusBar::draw`] paints the band
/// and returns a [`StatusBarPainter`] whose methods are generic over the glyph
/// *individually*, monomorphising once per icon actually used and keeping the
/// heterogeneity in the call sequence rather than in a data structure:
///
/// ```ignore
/// use embedded_iconoir::icons::size12px::{actions::Refresh, connectivity::Wifi};
///
/// let (body, band) = layout::take_bottom(content, StatusBar::height(theme));
/// StatusBar::new(band)
///     .inverted()
///     .draw(frame, theme)
///     .left(Wifi, "gliech")
///     .left_signal(SignalBars::new(3))
///     .center_text("EF562M · co-working kitchen")
///     .right(Refresh, "14:02")
///     .right_text("87%");
/// ```
///
/// Left items flow rightward from the band's left padding, right items stack
/// leftward from its right padding, and consecutive items in one cluster are
/// parted by a middle dot with [`Theme::status_bar_item_gap`] on each side (turn
/// it off with [`StatusBar::without_separators`] and they are parted by the gap
/// alone). Nothing checks that the three clusters do not collide — these are
/// fixed layouts on a fixed panel, and a bar that silently dropped an item would
/// be worse than one that overprints visibly.
///
/// # Height
///
/// [`StatusBar::height`] is the band's height and does not depend on the style,
/// so a screen can reserve the band with
/// [`layout::take_bottom`](super::layout::take_bottom) before deciding how to
/// paint it — and switching [`StatusBarStyle`] never moves the content above.
/// That means an [`StatusBarStyle::Inverted`] band carries the two rows its rule
/// would have occupied as extra padding on the same side, which is what keeps
/// the two styles sharing one baseline.
#[derive(Clone, Copy, Debug)]
pub struct StatusBar {
    /// The band. Its full width is painted; only the items are inset, by
    /// [`Theme::status_bar_padding_x`].
    pub area: Rectangle,
    /// Engraved rule or inverted band.
    pub style: StatusBarStyle,
    /// Which edge the bar is against, and so which side the rule is on.
    pub edge: StatusBarEdge,
    /// Whether consecutive items in a cluster get a middle dot between them.
    pub separators: bool,
}

impl StatusBar {
    /// An [`StatusBarStyle::Engraved`] bar along the bottom of `area`, with
    /// separators.
    #[must_use]
    pub const fn new(area: Rectangle) -> Self {
        Self {
            area,
            style: StatusBarStyle::Engraved,
            edge: StatusBarEdge::Bottom,
            separators: true,
        }
    }

    /// The same bar in another style.
    #[must_use]
    pub const fn style(mut self, style: StatusBarStyle) -> Self {
        self.style = style;
        self
    }

    /// The same bar as a solid ink band — [`StatusBarStyle::Inverted`].
    #[must_use]
    pub const fn inverted(self) -> Self {
        self.style(StatusBarStyle::Inverted)
    }

    /// The same bar against another edge.
    #[must_use]
    pub const fn edge(mut self, edge: StatusBarEdge) -> Self {
        self.edge = edge;
        self
    }

    /// The same bar against the top of the screen — [`StatusBarEdge::Top`].
    #[must_use]
    pub const fn at_top(self) -> Self {
        self.edge(StatusBarEdge::Top)
    }

    /// The same bar with plain gaps between items instead of middle dots.
    ///
    /// Worth doing when the items are already visually distinct — an icon
    /// beside every one, say — since the dots then only add clutter to a line
    /// that has none to spare.
    #[must_use]
    pub const fn without_separators(mut self) -> Self {
        self.separators = false;
        self
    }

    /// Height of the band: [`Theme::status_bar_padding_y`] twice, the caption
    /// face's line box, and a [`Rule`].
    ///
    /// Measured off the font rather than named in the [`Theme`] so that swapping
    /// the caption face for a bigger one grows the bar instead of clipping it —
    /// see [`line_extent`](super::line_extent). Deliberately independent of
    /// [`StatusBar::style`]; see the [type docs](Self).
    #[must_use]
    pub fn height(theme: &Theme) -> i32 {
        let (rise, drop) = line_extent(theme.caption);
        2 * theme.status_bar_padding_y + rise + drop + Rule::height()
    }

    /// Y of the text baseline inside the band.
    fn baseline(&self, theme: &Theme) -> i32 {
        let (rise, _) = line_extent(theme.caption);
        // The rule's two rows come off the edge the rule is on, whether or not
        // this style draws one.
        let top = match self.edge {
            StatusBarEdge::Top => self.area.top_left.y,
            StatusBarEdge::Bottom => self.area.top_left.y + Rule::height(),
        };
        top + theme.status_bar_padding_y + rise
    }

    /// Y of the rule's ink row.
    fn rule_y(&self) -> i32 {
        match self.edge {
            StatusBarEdge::Top => layout::bottom(self.area) - Rule::height(),
            StatusBarEdge::Bottom => self.area.top_left.y,
        }
    }

    /// Paint the band and return the cursor its clusters are filled through.
    ///
    /// The band is painted opaquely — Paper for [`StatusBarStyle::Engraved`],
    /// Ink for [`StatusBarStyle::Inverted`] — rather than drawn over whatever is
    /// underneath, for the same reason [`Card`](super::Card) fills its own
    /// background: a bar has to be able to sit on top of a chart that was laid
    /// out before the band was reserved.
    ///
    /// `#[inline(never)]`: a filled rectangle, a primitive style and the rule.
    /// See [`text`](super::text).
    #[inline(never)]
    pub fn draw<'a, D>(&self, target: &'a mut D, theme: &'a Theme) -> StatusBarPainter<'a, D>
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let band = match self.style {
            StatusBarStyle::Engraved => Tone::Paper,
            StatusBarStyle::Inverted => Tone::Ink,
        };
        let _ = self
            .area
            .into_styled(PrimitiveStyle::with_fill(band.color()))
            .draw(target);

        if matches!(self.style, StatusBarStyle::Engraved) {
            Rule::across(self.area, self.rule_y()).draw(target);
        }

        StatusBarPainter {
            baseline: self.baseline(theme),
            left_x: self.area.top_left.x + theme.status_bar_padding_x,
            right_x: layout::right(self.area) - theme.status_bar_padding_x,
            center_x: layout::centre_x(self.area),
            tone: match self.style {
                StatusBarStyle::Engraved => Tone::Ink,
                StatusBarStyle::Inverted => Tone::Paper,
            },
            separators: self.separators,
            left_started: false,
            right_started: false,
            target,
            theme,
        }
    }
}

/// The cursor a [`StatusBar`]'s clusters are drawn through.
///
/// Borrows the target and the theme for as long as the bar is being filled, and
/// every method returns `&mut Self` so a whole bar is one chained expression —
/// see [`StatusBar`] for why the items cannot simply be a slice, and for the
/// call-site shape.
///
/// Two cursors and a fixed point: `left_x` is where the next left item starts,
/// `right_x` is where the next right item *ends*, and the centre item is
/// centred on the band. There is no undo and no measurement pass, so the centre
/// cluster is a single item: centring a growing cluster needs its total width up
/// front, which an incremental painter does not have. An item that must join the
/// middle belongs on the left.
pub struct StatusBarPainter<'a, D> {
    target: &'a mut D,
    theme: &'a Theme,
    /// Tone for every item: Muted on an engraved bar, Paper on an inverted one.
    tone: Tone,
    baseline: i32,
    left_x: i32,
    right_x: i32,
    center_x: i32,
    separators: bool,
    left_started: bool,
    right_started: bool,
}

impl<D> StatusBarPainter<'_, D>
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    /// The tone this bar draws its items in — Muted on paper, Paper on ink.
    ///
    /// Exposed so a screen can draw something this kit has no widget for into a
    /// bar (a hand-rolled glyph, a divider) without having to know which style
    /// the bar was built with.
    #[must_use]
    pub const fn tone(&self) -> Tone {
        self.tone
    }

    /// Y of the bar's text baseline, for the same reason as
    /// [`StatusBarPainter::tone`].
    #[must_use]
    pub const fn baseline(&self) -> i32 {
        self.baseline
    }

    /// Make room for another item in the left cluster, drawing the separator if
    /// this is not the first one, and return where the item starts.
    ///
    /// `#[inline(never)]`: a font run and a width measurement. See
    /// [`text`](super::text).
    #[inline(never)]
    fn open_left(&mut self) -> i32 {
        if self.left_started {
            let gap = self.theme.status_bar_item_gap;
            if self.separators {
                text(
                    self.target,
                    self.theme.caption,
                    SEPARATOR,
                    Point::new(self.left_x + gap, self.baseline),
                    HorizontalAlignment::Left,
                    self.tone,
                );
                self.left_x += 2 * gap + text_width(self.theme.caption, SEPARATOR);
            } else {
                self.left_x += gap;
            }
        }
        self.left_started = true;
        self.left_x
    }

    /// The mirror of [`StatusBarPainter::open_left`]: returns where the next
    /// right item's right edge is.
    #[inline(never)]
    fn open_right(&mut self) -> i32 {
        if self.right_started {
            let gap = self.theme.status_bar_item_gap;
            if self.separators {
                text(
                    self.target,
                    self.theme.caption,
                    SEPARATOR,
                    Point::new(self.right_x - gap, self.baseline),
                    HorizontalAlignment::Right,
                    self.tone,
                );
                self.right_x -= 2 * gap + text_width(self.theme.caption, SEPARATOR);
            } else {
                self.right_x -= gap;
            }
        }
        self.right_started = true;
        self.right_x
    }

    /// Add an icon-and-text item to the left cluster.
    ///
    /// `glyph` is an Iconoir icon type passed as a value, as everywhere else in
    /// this kit — see [`icon`](super::icon). A 12px cut is what the bar is sized
    /// for; a larger one will draw, but it will hang out of the band.
    pub fn left<I>(&mut self, glyph: I, body: &str) -> &mut Self
    where
        I: IconoirIcon + Copy,
    {
        let x = self.open_left();
        let item = StatusItem::new(glyph, body).with_tone(self.tone);
        item.draw(
            self.target,
            self.theme,
            Point::new(x, self.baseline),
            HorizontalAlignment::Left,
        );
        self.left_x = x + item.width(self.theme);
        self
    }

    /// Add a bare string to the left cluster, in the caption face.
    pub fn left_text(&mut self, body: &str) -> &mut Self {
        let x = self.open_left();
        text(
            self.target,
            self.theme.caption,
            body,
            Point::new(x, self.baseline),
            HorizontalAlignment::Left,
            self.tone,
        );
        self.left_x = x + text_width(self.theme.caption, body);
        self
    }

    /// Add a [`SignalBars`] staircase to the left cluster.
    ///
    /// The bars are re-toned for this bar's style with
    /// [`SignalBars::on_band`], and placed on the same optical bottom as a 12px
    /// glyph would be, so a staircase beside an icon looks like it belongs to
    /// the same line rather than to a different one.
    pub fn left_signal(&mut self, bars: SignalBars) -> &mut Self {
        let x = self.open_left();
        let bars = bars.on_band(self.tone);
        // Hoisted out of the call: `self.target` is a mutable borrow of `self`,
        // and a method call on `self` in the same argument list is a second one.
        let at = Point::new(x, self.signal_top(&bars));
        bars.draw(self.target, at);
        self.left_x = x + bars.width();
        self
    }

    /// Add an icon-and-text item to the right cluster, stacking leftward from
    /// the band's right padding.
    pub fn right<I>(&mut self, glyph: I, body: &str) -> &mut Self
    where
        I: IconoirIcon + Copy,
    {
        let right = self.open_right();
        let item = StatusItem::new(glyph, body).with_tone(self.tone);
        item.draw(
            self.target,
            self.theme,
            Point::new(right, self.baseline),
            HorizontalAlignment::Right,
        );
        self.right_x = right - item.width(self.theme);
        self
    }

    /// Add a bare string to the right cluster.
    pub fn right_text(&mut self, body: &str) -> &mut Self {
        let right = self.open_right();
        text(
            self.target,
            self.theme.caption,
            body,
            Point::new(right, self.baseline),
            HorizontalAlignment::Right,
            self.tone,
        );
        self.right_x = right - text_width(self.theme.caption, body);
        self
    }

    /// Add a [`SignalBars`] staircase to the right cluster.
    pub fn right_signal(&mut self, bars: SignalBars) -> &mut Self {
        let right = self.open_right();
        let bars = bars.on_band(self.tone);
        let width = bars.width();
        let at = Point::new(right - width, self.signal_top(&bars));
        bars.draw(self.target, at);
        self.right_x = right - width;
        self
    }

    /// Put a string in the middle of the band, centred on it.
    ///
    /// One centre item only — see the [type docs](Self).
    pub fn center_text(&mut self, body: &str) -> &mut Self {
        text(
            self.target,
            self.theme.caption,
            body,
            Point::new(self.center_x, self.baseline),
            HorizontalAlignment::Center,
            self.tone,
        );
        self
    }

    /// Put an icon-and-text item in the middle of the band, the pair centred as
    /// a unit.
    pub fn center<I>(&mut self, glyph: I, body: &str) -> &mut Self
    where
        I: IconoirIcon + Copy,
    {
        StatusItem::new(glyph, body).with_tone(self.tone).draw(
            self.target,
            self.theme,
            Point::new(self.center_x, self.baseline),
            HorizontalAlignment::Center,
        );
        self
    }

    /// Top of a staircase whose bottom sits where a 12px glyph's would.
    ///
    /// [`Theme::status_icon_rise`] is the rise of a 12px glyph's *top* above the
    /// baseline, so the bottom of that glyph is `12 - rise` below it — 2px on
    /// the default theme. Aligning bottoms rather than tops is what keeps a
    /// staircase of an unusual height from floating.
    const fn signal_top(&self, bars: &SignalBars) -> i32 {
        self.baseline + (SignalBars::HEIGHT - self.theme.status_icon_rise) - bars.height
    }
}
