//! Icon-plus-text status lines, and ready-made ones for the states this
//! firmware keeps reporting.

use embedded_graphics::prelude::*;
use embedded_iconoir::icons::size12px::actions::Refresh;
use embedded_iconoir::icons::size12px::connectivity::{AntennaOff, Bluetooth, Wifi, WifiOff};
use embedded_iconoir::prelude::IconoirIcon;

use super::{HorizontalAlignment, Theme, Tone, ToneColor, glyph_size, icon, text, text_width};

/// A small icon followed by a short string, on one baseline.
///
/// The building block of a footer: a link state, a refresh stamp, a battery
/// figure. Both parts are [`Tone::Ink`] by default: this is *provenance* —
/// which machine, how fresh the numbers are, whether they can still be trusted
/// — and it has to stay legible, which on this panel means ink. Its place in
/// the hierarchy comes from the face it is set in ([`Theme::caption`]) and from
/// sitting in a footer, not from being paler than the data above it. See the
/// [module docs](super) on why no mid tone carries text here.
///
/// The icon is placed relative to the text rather than the other way round,
/// which is what makes right-alignment work: the width of the string is
/// measured with [`text_width`] and the glyph is put that
/// far to the left of the anchor. A footer can therefore have a left cluster, a
/// centred one and a right one, each anchored on a single point, with none of
/// them needing to know how long the others turned out.
#[derive(Clone, Copy, Debug)]
pub struct StatusItem<'a, I> {
    /// The glyph type, as a value — see [`icon`].
    pub glyph: I,
    /// The text beside it.
    pub text: &'a str,
    /// Tone for both parts.
    pub tone: Tone,
}

impl<'a, I> StatusItem<'a, I>
where
    I: IconoirIcon + Copy,
{
    /// A [`Tone::Ink`] item.
    #[must_use]
    pub const fn new(glyph: I, text: &'a str) -> Self {
        Self {
            glyph,
            text,
            tone: Tone::Ink,
        }
    }

    /// The same item in a different tone — [`Tone::Paper`] for an item sitting
    /// on an inverted band.
    #[must_use]
    pub const fn with_tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    /// Total width of the item: glyph, gap and text.
    #[must_use]
    pub fn width(&self, theme: &Theme) -> i32 {
        glyph_size::<I>() + theme.status_icon_gap + text_width(theme.caption, self.text)
    }

    /// Draw the item with its text baseline at `anchor`, the whole item aligned
    /// around `anchor.x`.
    ///
    /// `align` describes the *item*, not the text: with
    /// [`HorizontalAlignment::Right`] the string's right edge lands on
    /// `anchor.x` and the glyph sits to the left of it, and with
    /// [`HorizontalAlignment::Center`] the glyph-plus-text block is centred as
    /// a unit. Aligning only the text would put the glyph outside the cluster
    /// the caller thought it had placed.
    ///
    /// `#[inline(never)]`: a font run, a width measurement and a glyph blit.
    /// See [`text`].
    #[inline(never)]
    pub fn draw<D>(&self, target: &mut D, theme: &Theme, anchor: Point, align: HorizontalAlignment)
    where
        D: DrawTarget,
        D::Color: ToneColor,
    {
        let size = glyph_size::<I>();
        let advance = size + theme.status_icon_gap;

        // Where the glyph goes, and where the text is anchored, per alignment.
        // The text keeps `Left` alignment in two of the three cases because its
        // x is already the exact left edge once the glyph has been accounted
        // for; only the right-aligned case lets the renderer do the arithmetic.
        let (icon_x, text_x, text_align) = match align {
            HorizontalAlignment::Left => (anchor.x, anchor.x + advance, HorizontalAlignment::Left),
            HorizontalAlignment::Center => {
                let left = anchor.x - self.width(theme) / 2;
                (left, left + advance, HorizontalAlignment::Left)
            }
            HorizontalAlignment::Right => (
                anchor.x - text_width(theme.caption, self.text) - advance,
                anchor.x,
                HorizontalAlignment::Right,
            ),
        };

        icon(
            target,
            Point::new(icon_x, anchor.y - theme.status_icon_rise),
            self.tone,
            self.glyph,
        );
        text(
            target,
            theme.caption,
            self.text,
            Point::new(text_x, anchor.y),
            text_align,
            self.tone,
        );
    }
}

// -- ready-made lines --------------------------------------------------------
//
// These draw rather than returning a `StatusItem`, because the two states of a
// link use two different glyphs and every Iconoir glyph is its own type — a
// constructor would have to name one of them in its return type and so could
// only ever build half of the pair. Drawing straight away is the shape that
// actually collapses at the call site:
//
//     status::bluetooth_link(frame, theme, at, HorizontalAlignment::Left, up);
//
// against the `if`/`else` a pair of constructors would force.

/// The Bluetooth link to the coffee machine: `"connected"` or `"offline"`.
///
/// Iconoir has no "bluetooth off" glyph, so the broken link borrows the
/// struck-through antenna instead; at 12px the two read the same, and the word
/// beside it is what actually carries the state — which is also what keeps this
/// legible in black & white, where the tone cannot help.
#[inline(never)]
pub fn bluetooth_link<D>(
    target: &mut D,
    theme: &Theme,
    anchor: Point,
    align: HorizontalAlignment,
    connected: bool,
) where
    D: DrawTarget,
    D::Color: ToneColor,
{
    if connected {
        StatusItem::new(Bluetooth, "connected").draw(target, theme, anchor, align);
    } else {
        StatusItem::new(AntennaOff, "offline").draw(target, theme, anchor, align);
    }
}

/// The Wi-Fi link, labelled with the network's name when there is one.
///
/// `ssid` is `None` when the board never associated, and the line then reads
/// `"no wi-fi"` rather than going blank — a footer slot that empties out looks
/// like a bug, and "not connected" is a fact worth printing.
#[inline(never)]
pub fn wifi_link<D>(
    target: &mut D,
    theme: &Theme,
    anchor: Point,
    align: HorizontalAlignment,
    ssid: Option<&str>,
) where
    D: DrawTarget,
    D::Color: ToneColor,
{
    match ssid {
        Some(ssid) => StatusItem::new(Wifi, ssid).draw(target, theme, anchor, align),
        None => StatusItem::new(WifiOff, "no wi-fi").draw(target, theme, anchor, align),
    }
}

/// `"updated HH:MM"`, next to a refresh glyph.
///
/// The panel holds an image for as long as half an hour, so the time on it is
/// the time of the *render*, not the current time. Saying "updated" beside it
/// is the difference between a display that is stale and a display that lies.
///
/// With no clock this degrades to `"updated --:--"`, which is the same shape
/// and very nearly the same width, so a footer does not visibly reflow between
/// the two cases.
#[inline(never)]
pub fn updated<D>(
    target: &mut D,
    theme: &Theme,
    anchor: Point,
    align: HorizontalAlignment,
    time: Option<&str>,
) where
    D: DrawTarget,
    D::Color: ToneColor,
{
    // Stack-allocated rather than a `format!`: this runs on every refresh, and
    // "updated " plus a clock cannot exceed the capacity. A truncating
    // `push_str` is the worst case, which loses characters off the end rather
    // than failing the draw.
    let mut line = heapless::String::<24>::new();
    let _ = line.push_str("updated ");
    let _ = line.push_str(time.unwrap_or("--:--"));

    StatusItem::new(Refresh, line.as_str()).draw(target, theme, anchor, align);
}
