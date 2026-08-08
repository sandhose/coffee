//! Font roles and shared geometry.

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;
use u8g2_fonts::{FontRenderer, fonts};

// -- fonts -------------------------------------------------------------------
//
// Two serif families, used for two jobs. Old Standard (`osb` bold / `osr`
// regular) is the display face: the machine name and every big number. Its
// smallest cut is 18px, so small text uses Lucida Bright (`lubB` bold /
// `lubR` regular) instead, which goes down to 8px and still reads as a serif.
//
// Every face is a `_tf` cut — those carry all of Latin-1, which is what makes
// the middle dot in "EF562M · co-working kitchen" render. `_tr` would stop at
// ASCII 127 and `_tn` at the digits. Anything above U+00FF — an em dash, say
// — is *not* in a `_tf` cut, so separators have to stay inside Latin-1.
//
// `with_ignore_unknown_chars` keeps a missing glyph from silently aborting a
// whole string: the renderer returns an error for unknown code points, and
// every draw call in this module discards errors.
//
// These are `static`s rather than fields of a `const THEME` because a
// `FontRenderer` is not a trivially-copyable descriptor — it owns a decoded
// font header — and a `Theme` full of `&'static FontRenderer` is one word per
// role either way.

/// Titles: the display face, at its largest cut.
static FONT_TITLE: FontRenderer =
    FontRenderer::new::<fonts::u8g2_font_osb29_tf>().with_ignore_unknown_chars(true);
/// The secondary line that shares a title's baseline — a date, an identity.
static FONT_SUBTITLE: FontRenderer =
    FontRenderer::new::<fonts::u8g2_font_osr18_tf>().with_ignore_unknown_chars(true);
/// The one big number inside a card.
static FONT_METRIC: FontRenderer =
    FontRenderer::new::<fonts::u8g2_font_osb26_tf>().with_ignore_unknown_chars(true);
/// A number that has to be a number without leading the page — a notch below
/// [`FONT_METRIC`], so a card row keeps the visual lead over a chart's total.
static FONT_METRIC_SMALL: FontRenderer =
    FontRenderer::new::<fonts::u8g2_font_osb21_tf>().with_ignore_unknown_chars(true);
/// Small caps labels: the tab at the top of a card, a chart's day initials.
static FONT_LABEL: FontRenderer =
    FontRenderer::new::<fonts::u8g2_font_lubB08_tf>().with_ignore_unknown_chars(true);
/// Captions and status lines — the smallest thing still meant to be read.
static FONT_CAPTION: FontRenderer =
    FontRenderer::new::<fonts::u8g2_font_lubR10_tf>().with_ignore_unknown_chars(true);

/// The fonts and the geometry a screen's widgets share.
///
/// Six font *roles*, not six fonts: a widget asks for `theme.label` and gets
/// whatever face this theme considers a label, so swapping the display family
/// is one struct away from changing every screen. The geometry fields are the
/// numbers that have to agree *between* widgets — a card's corner radius has
/// to match its shadow's, a column gutter has to match the layout helper that
/// split the columns — and nothing else. Numbers that only one widget cares
/// about live on that widget ([`BarGeometry`](super::BarGeometry)) or are
/// derived from the area it is handed.
///
/// Fields are public and the struct is inhabited by `struct` literal, so a
/// screen that wants the serif theme with a tighter margin writes
/// `Theme { margin: 12, ..*ui::SERIF }`.
pub struct Theme {
    /// Face for a screen's title. See [`Header`](super::Header).
    pub title: &'static FontRenderer,
    /// Face for the line that shares the title's baseline on the right.
    pub subtitle: &'static FontRenderer,
    /// Face for a [`StatCard`](super::StatCard)'s big number.
    pub metric: &'static FontRenderer,
    /// Face for a number that must not out-shout a [`StatCard`]'s metric.
    ///
    /// [`StatCard`]: super::StatCard
    pub metric_small: &'static FontRenderer,
    /// Face for small caps labels and axis captions.
    pub label: &'static FontRenderer,
    /// Face for captions, status lines and key/value bodies.
    pub caption: &'static FontRenderer,

    /// Inset from the edge of the panel to the content column.
    ///
    /// Only [`Theme::content_area`] applies it; every widget below that works
    /// in the area it is given, so nothing else has to know the panel's size.
    pub margin: i32,
    /// Corner radius shared by every rounded rectangle.
    pub card_radius: u32,
    /// How far a drop shadow is offset, down and to the right.
    ///
    /// Counts against the bottom and right of whatever area a
    /// [`Card`](super::Card) is given: the card body is drawn
    /// `shadow_offset` short of the area so the lip fits inside it.
    pub shadow_offset: i32,
    /// Horizontal gap between two cards, and what
    /// [`layout::columns`](super::layout::columns) should be passed.
    pub card_gutter: i32,
    /// Inset from a card's edge to its content.
    pub card_padding: i32,

    /// Baseline of a [`Header`](super::Header)'s title, below the top of its
    /// area.
    ///
    /// The title face has a 29px cap height and a descender 9px below the
    /// baseline, so 36 puts the caps 7px down and the tail of a "J" at 45 —
    /// just clear of the rule at [`Theme::header_rule_dy`].
    pub header_baseline_dy: i32,
    /// Y of a [`Header`](super::Header)'s rule, below the top of its area.
    pub header_rule_dy: i32,

    /// Baseline of a card's small caps label, below the card's top.
    pub card_label_dy: i32,
    /// Top of a card's icon, below the card's top.
    pub card_icon_dy: i32,
    /// Baseline of a card's big number, below the card's top. The metric face
    /// has a 26px cap height, so the digits start 6px under a 32px icon.
    pub card_metric_dy: i32,
    /// Baseline of a card's caption, below the card's top.
    pub card_caption_dy: i32,

    /// Gap between a [`StatusItem`](super::StatusItem)'s icon and its text.
    pub status_icon_gap: i32,
    /// How far above a status line's baseline the icon's top sits.
    ///
    /// Tuned so a 12px glyph centres on the caption face's x-height rather
    /// than on its baseline, which would leave the icon looking dropped.
    pub status_icon_rise: i32,

    /// Height of one [`KeyValue`](super::KeyValue) row, key and value
    /// together.
    pub kv_row_height: i32,
    /// Baseline of a row's key, below the row's top.
    pub kv_key_dy: i32,
    /// Baseline of a row's value, below the row's top.
    pub kv_value_dy: i32,

    /// Inset from a [`StatusBar`](super::StatusBar)'s left and right edges to
    /// its first and last item.
    ///
    /// Only the *items* are inset; the band itself always spans the area it was
    /// given. That split is what lets an inverted bar bleed to the edge of the
    /// glass while its text keeps a margin — handing the bar a pre-inset
    /// rectangle instead would leave a white gutter beside a black band.
    pub status_bar_padding_x: i32,
    /// Space above and below a [`StatusBar`](super::StatusBar)'s line of text,
    /// inside the band.
    ///
    /// The bar's total height is this twice over plus the caption face's line
    /// box plus a [`Rule`](super::Rule) — see
    /// [`StatusBar::height`](super::StatusBar::height).
    pub status_bar_padding_y: i32,
    /// Gap between two adjacent items in one of a
    /// [`StatusBar`](super::StatusBar)'s clusters.
    ///
    /// Applied on *each* side of the middle-dot separator when separators are
    /// on, so two items then stand `2 * gap + dot` apart.
    pub status_bar_item_gap: i32,

    /// Height of one [`ListRow`](super::ListRow), separator included.
    pub list_row_height: i32,
    /// Baseline of a [`ListRow`](super::ListRow)'s text, below the row's top.
    ///
    /// A fixed offset rather than a measured one, for the same reason as
    /// [`Theme::kv_key_dy`]: rows drawn at a fixed pitch must not drift apart
    /// because one of them happened to contain a descender.
    pub list_row_baseline_dy: i32,
}

impl Theme {
    /// The content column: `bounds` inset by [`Theme::margin`] on all four
    /// sides.
    ///
    /// Handed a frame's `bounding_box()`, this is the rectangle every other
    /// widget is laid out inside — which is the whole reason widgets take an
    /// area rather than reading a global.
    #[must_use]
    pub fn content_area(&self, bounds: Rectangle) -> Rectangle {
        super::layout::inset(bounds, self.margin)
    }

    /// Size of a rounded rectangle's corners, as
    /// [`RoundedRectangle`](embedded_graphics::primitives::RoundedRectangle)
    /// wants it.
    #[must_use]
    pub(crate) fn corners(&self) -> Size {
        Size::new(self.card_radius, self.card_radius)
    }
}

/// The default theme: two serif families, and the coffee dashboard's geometry
/// to the pixel.
///
/// Every number here is the one the dashboard shipped with, so a screen built
/// out of these widgets against this theme reproduces that layout rather than
/// approximating it. Deviating from it is a `..*SERIF` away — see [`Theme`].
pub static SERIF: Theme = Theme {
    title: &FONT_TITLE,
    subtitle: &FONT_SUBTITLE,
    metric: &FONT_METRIC,
    metric_small: &FONT_METRIC_SMALL,
    label: &FONT_LABEL,
    caption: &FONT_CAPTION,

    margin: 20,
    card_radius: 8,
    shadow_offset: 4,
    card_gutter: 10,
    card_padding: 12,

    header_baseline_dy: 36,
    header_rule_dy: 50,

    card_label_dy: 16,
    card_icon_dy: 24,
    card_metric_dy: 88,
    card_caption_dy: 108,

    status_icon_gap: 4,
    status_icon_rise: 10,

    kv_row_height: 44,
    kv_key_dy: 10,
    kv_value_dy: 30,

    status_bar_padding_x: 10,
    status_bar_padding_y: 5,
    status_bar_item_gap: 5,

    // 26px: the caption face's 13px line box, a 12px glyph that overhangs the
    // baseline by 2, and enough air above and below that two stacked rows do
    // not read as a table. The baseline is 8px off the bottom rather than
    // centred, because the separator hairline lives on the last row and text
    // sitting directly on a rule reads as underlined.
    list_row_height: 26,
    list_row_baseline_dy: 18,
};
