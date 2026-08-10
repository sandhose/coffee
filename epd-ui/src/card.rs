//! Rounded cards, and the statistic card built on one.

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{
    PrimitiveStyle, PrimitiveStyleBuilder, Rectangle, RoundedRectangle,
};
use embedded_iconoir::prelude::IconoirIcon;

use super::{HorizontalAlignment, Theme, Tone, ToneColor, glyph_size, icon, layout, text};

/// A rounded rectangle with an offset drop shadow.
///
/// The shadow is a second rounded rectangle of the same size in
/// [`Tone::Muted`], offset by [`Theme::shadow_offset`] down and to the right
/// and drawn first; the card then covers all of it but the visible lip. With
/// four grey levels there is no gradient to fall back on, so that flat lip
/// *is* the shadow, and the card's 1px [`Tone::Ink`] outline is what keeps the
/// two edges from merging into one grey blob.
///
/// In black & white the lip goes solid black. See the [module docs](super) —
/// it reads as a deliberate hard shadow rather than as a mistake, but it is
/// loud, so a 1-bit screen wants fewer cards than a grayscale one.
///
/// # Where the shadow lives
///
/// Inside the area, not outside it. [`Card::new`] takes the area the card and
/// its shadow together must fit in, and shrinks the card body by
/// [`Theme::shadow_offset`] so the lip lands on the last rows and columns of
/// that area. This is the only arrangement under which
/// [`layout::columns`](super::layout::columns) can be used to place cards
/// without every call site subtracting the shadow itself — and it means two
/// vertically adjacent cards never have one's shadow fall on the other.
///
/// # The body's own tone
///
/// [`Tone::Paper`] by default, and [`Card::with_fill`] is how a card asks to be
/// *tinted* instead — a [`Tone::Faint`] body under Ink text, which is the one
/// tonal emphasis this kit has that costs no legibility, because it moves the
/// background rather than the letterforms (see the [module docs](super)). It
/// vanishes in black & white, so a tinted card and a plain one are the same
/// pixels there and nothing may depend on the difference.
///
/// Nothing is drawn inside the card but that fill. Use [`Card::content`] to get
/// the rectangle callers own.
#[derive(Clone, Copy, Debug)]
pub struct Card {
    /// The area the card *and its shadow* occupy.
    pub area: Rectangle,
    /// The body's fill. [`Tone::Paper`] unless [`Card::with_fill`] says
    /// otherwise.
    pub fill: Tone,
}

impl Card {
    /// A card filling `area`, shadow included, with a paper body.
    #[must_use]
    pub const fn new(area: Rectangle) -> Self {
        Self {
            area,
            fill: Tone::Paper,
        }
    }

    /// The same card with a tinted body.
    #[must_use]
    pub const fn with_fill(mut self, fill: Tone) -> Self {
        self.fill = fill;
        self
    }

    /// The card body: `area` with the shadow's offset taken off the bottom and
    /// the right.
    #[must_use]
    pub fn body(&self, theme: &Theme) -> Rectangle {
        let width = self
            .area
            .size
            .width
            .saturating_sub(u32::try_from(theme.shadow_offset).unwrap_or(0));
        let height = self
            .area
            .size
            .height
            .saturating_sub(u32::try_from(theme.shadow_offset).unwrap_or(0));
        Rectangle::new(self.area.top_left, Size::new(width, height))
    }

    /// The rectangle inside the card that the caller owns: the body inset by
    /// [`Theme::card_padding`].
    ///
    /// Padding rather than the corner radius, because the radius is only the
    /// *corner* — text inset by the radius alone would sit flush against the
    /// straight part of the edge.
    #[must_use]
    pub fn content(&self, theme: &Theme) -> Rectangle {
        layout::inset(self.body(theme), theme.card_padding)
    }

    /// Draw the shadow and the card body.
    ///
    /// `#[inline(never)]`: two `RoundedRectangle`s and two primitive styles,
    /// one of them built. See [`text`](super::text) for why that matters here.
    #[inline(never)]
    pub fn draw<D>(&self, target: &mut D, theme: &Theme)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let corners = theme.corners();
        let body = self.body(theme);

        let shadow = RoundedRectangle::with_equal_corners(
            Rectangle::new(
                body.top_left + Point::new(theme.shadow_offset, theme.shadow_offset),
                body.size,
            ),
            corners,
        );
        let _ = shadow
            .into_styled(PrimitiveStyle::with_fill(Tone::Muted.color()))
            .draw(target);

        let card = RoundedRectangle::with_equal_corners(body, corners);
        let _ = card
            .into_styled(
                PrimitiveStyleBuilder::new()
                    .fill_color(self.fill.color())
                    .stroke_color(Tone::Ink.color())
                    .stroke_width(1)
                    .build(),
            )
            .draw(target);
    }
}

/// How loudly a [`StatCard`] states itself.
///
/// No word on the card ever changes tone. The label, the metric and the caption
/// are [`Tone::Ink`] in all three, because a line of type that is sometimes
/// grey is a line that is sometimes hard to read — the [module docs](super)'
/// standing rule. What moves is the card *as an object*: the glyph beside the
/// number, which is a mark rather than a letterform, and the body's own fill.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Emphasis {
    /// The default: [`Tone::Ink`] glyph on a [`Tone::Paper`] body. A card that
    /// is reporting.
    #[default]
    Normal,
    /// Held back: the glyph drops to [`Tone::Muted`], so the card still reads
    /// but stops attracting the eye. The coffee dashboard's water card when the
    /// tank is fine.
    Quiet,
    /// Loud: the body is tinted [`Tone::Faint`] under the same Ink glyph and
    /// Ink type, so the whole card lifts off the page rather than one line of
    /// it darkening.
    ///
    /// On a four-grey panel a tinted plate is as loud as a colour change; in
    /// black & white it is invisible, since Faint is paper there — so an alert
    /// that must survive B/W has to be in the *words*, which is why the
    /// dashboard's low-water card says "LOW" rather than relying on the tint.
    Alert,
}

impl Emphasis {
    /// Tone for the card's icon.
    const fn icon_tone(self) -> Tone {
        match self {
            Self::Normal | Self::Alert => Tone::Ink,
            Self::Quiet => Tone::Muted,
        }
    }

    /// Tone for the card body's fill.
    const fn fill_tone(self) -> Tone {
        match self {
            Self::Normal | Self::Quiet => Tone::Paper,
            Self::Alert => Tone::Faint,
        }
    }
}

/// A [`Card`] holding one figure: a small caps label, an optional icon, the
/// number, and a caption under it.
///
/// The label is inset from the card's left edge while the icon, number and
/// caption are centred on it. That asymmetry is deliberate and is what makes
/// the label read as a *tab* on the card rather than as a title over the
/// number — centre it and the card immediately looks like a poster.
///
/// The strings are borrowed and nothing is formatted here, so a caller that
/// wants a thousands separator or a unit suffix builds the string it wants and
/// hands it over; the widget is layout only.
#[derive(Clone, Copy, Debug)]
pub struct StatCard<'a> {
    /// Small caps tab at the top left, e.g. `"TODAY"`.
    pub label: &'a str,
    /// The figure, centred and large, e.g. `"5,503"` or `"LOW"`.
    pub metric: &'a str,
    /// The line under the figure that says what it counts.
    pub caption: &'a str,
    /// How loudly the card states itself.
    pub emphasis: Emphasis,
}

impl<'a> StatCard<'a> {
    /// A card with [`Emphasis::Normal`].
    #[must_use]
    pub const fn new(label: &'a str, metric: &'a str, caption: &'a str) -> Self {
        Self {
            label,
            metric,
            caption,
            emphasis: Emphasis::Normal,
        }
    }

    /// The same card with a different [`Emphasis`].
    #[must_use]
    pub const fn with_emphasis(mut self, emphasis: Emphasis) -> Self {
        self.emphasis = emphasis;
        self
    }

    /// The same card in [`Emphasis::Alert`].
    #[must_use]
    pub const fn alert(self) -> Self {
        self.with_emphasis(Emphasis::Alert)
    }

    /// The same card in [`Emphasis::Quiet`].
    #[must_use]
    pub const fn quiet(self) -> Self {
        self.with_emphasis(Emphasis::Quiet)
    }

    /// Draw the card and its text into `area`, with no icon.
    ///
    /// The vertical slots are the theme's `card_*_dy` offsets from the top of
    /// `area`, so a card without an icon has the same metric baseline as one
    /// with — a row mixing the two stays aligned instead of drifting.
    pub fn draw<D>(&self, target: &mut D, theme: &Theme, area: Rectangle)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let card = Card::new(area).with_fill(self.emphasis.fill_tone());
        card.draw(target, theme);
        self.draw_text(target, theme, &card);
    }

    /// Draw the card, a 32px icon centred above the metric, and the text.
    ///
    /// `glyph` is an [`embedded_iconoir`] icon type passed as a value — see
    /// [`icon`](super::icon). The widget picks its tone from
    /// [`StatCard::emphasis`], which is the reason it takes the bare glyph
    /// rather than a coloured [`Icon`](embedded_iconoir::Icon): an alert card
    /// should not need its caller to remember which tone "alert" means.
    pub fn draw_with_icon<D, I>(&self, target: &mut D, theme: &Theme, area: Rectangle, glyph: I)
    where
        D: DrawTarget,
        D::Color: ToneColor,
        I: IconoirIcon,
    {
        let card = Card::new(area).with_fill(self.emphasis.fill_tone());
        card.draw(target, theme);

        let body = card.body(theme);
        let size = glyph_size::<I>();
        let at = Point::new(
            layout::centre_x(body) - size / 2,
            area.top_left.y + theme.card_icon_dy,
        );
        icon(target, at, self.emphasis.icon_tone(), glyph);

        self.draw_text(target, theme, &card);
    }

    /// The three text runs. Split out and `#[inline(never)]` so the two public
    /// `draw` methods share one font-rendering stack frame rather than each
    /// growing their own — see [`text`](super::text).
    #[inline(never)]
    fn draw_text<D>(&self, target: &mut D, theme: &Theme, card: &Card)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let body = card.body(theme);
        let top = card.area.top_left.y;
        let centre = layout::centre_x(body);

        text(
            target,
            theme.label,
            self.label,
            Point::new(
                card.area.top_left.x + theme.card_padding,
                top + theme.card_label_dy,
            ),
            HorizontalAlignment::Left,
            Tone::Ink,
        );
        text(
            target,
            theme.metric,
            self.metric,
            Point::new(centre, top + theme.card_metric_dy),
            HorizontalAlignment::Center,
            Tone::Ink,
        );
        text(
            target,
            theme.caption,
            self.caption,
            Point::new(centre, top + theme.card_caption_dy),
            HorizontalAlignment::Center,
            Tone::Ink,
        );
    }
}
