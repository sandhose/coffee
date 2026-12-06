//! The status screen: everything about the board, none of it about coffee.
//!
//! [`super::dashboard`]'s sibling and its opposite in temperament. The
//! dashboard is a picture of what the machine did; this is the answer sheet
//! for the questions a person standing at the board actually asks — what is my
//! address, which build is this, is the clock real, did anything get lost.
//!
//! Nothing here reads a lock, awaits anything or decides when to refresh. It
//! is handed a [`StatusView`] and paints it, under the same band every other
//! screen wears ([`band`](super::band)).
//!
//! # Rows, not cards
//!
//! Two columns of [`ListRow`]s: a short label on the left, a short value on
//! the right, which is exactly the shape [`ListRow`]'s own docs reserve for
//! "a setting, a count, a state". Nothing here is a [`KeyValue`](epd_ui::KeyValue)
//! — that widget stacks its two strings because the value needs the panel's
//! whole width, and none of these do. Nothing here is a card either: a card
//! spends 128px on one number, and this screen has twenty.
//!
//! The two things on it that are not rows are states, each a [`Badge`] on its
//! section heading: the network's
//! ([`NetworkState`](crate::view::NetworkState)) on NETWORK and the machine
//! link's on BLE. A state is the only kind of value here that a reader
//! might want to catch from across the kitchen, and a badge is the kit's way of
//! saying so — solid when somebody should act, quiet otherwise.
//!
//! The two address rows are two lines tall. A full IPv6 address is up to 316px
//! in the row face against a 224px column, so it is split at the /64 boundary
//! into prefix and interface identifier, every group printed and none
//! compressed, so nothing is elided and the two lines read as one address. The
//! IPv4 row's second line is the gateway, which keeps the two families the same
//! shape.
//!
//! # Where the greys go
//!
//! Same rule as [`super::dashboard`]'s, and the same reason: every word on this
//! screen is [`Tone::Ink`], because grey type at this pitch reads as smudged
//! (see [`epd_ui`]). What the panel's mid levels buy here is the *table*: a
//! [`Tone::Faint`] strip behind each section heading, [`ListRow`]'s Faint
//! hairline under each row, the engraved column between the two halves, and the
//! [`Tone::Muted`] outline of a quiet [`Badge`] on a heading. All of it
//! is either Faint (paper in black & white) or the badge's own Muted outline,
//! so the 1-bit rendering of this screen is the same as it would be without
//! the greys.
//!
//! # Zeros are drawn
//!
//! The DATA block at the bottom right shows the counters
//! `coffee_core::history` keeps: readings it refused as impossible, ticker
//! entries it dropped, clock steps that broke its epoch, records that failed
//! to reach flash. They are drawn whatever they say. A screen that only showed
//! them once they were non-zero could not be trusted when they were zero, and
//! "all four are zero" is the fact a reader needs to be able to check.
//!
//! # Stack discipline
//!
//! One `#[inline(never)]` function per section, as [`epd_ui`]'s docs require of
//! callers, and for the same reason [`super::dashboard`] does it: a whole
//! screen composed in one function holds every rectangle, point and borrowed
//! string of a dozen call sites in one frame.

use core::fmt::Write as _;

use coffee_l10n::L10n;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{Line, PrimitiveStyle, Rectangle};
use epd_ui::{
    Badge, HorizontalAlignment, ListRow, SignalBars, Theme, Tone, ToneColor, layout, status,
};
use heapless::String;

use crate::view::StatusView;
use crate::{band, dashboard};

// -- geometry ----------------------------------------------------------------
//
// Read off the same 480x280 the dashboard is: band, then two equal columns of
// rows. Equal here, unlike `dashboard`'s fixed left column, because both
// columns hold the same thing — a stack of `ListRow`s — and the only question
// is how long a value fits.

/// Inset from the glass to the content columns, matching [`super::dashboard`]'s.
const MARGIN_X: i32 = 10;
/// Inset under the band.
const MARGIN_Y: i32 = 6;
/// Inset above the bottom edge. Smaller than [`MARGIN_Y`] because the last row's
/// hairline is Faint and its type sits 8px above it, so the paper under the
/// last line of type is still 10px.
const MARGIN_BOTTOM: i32 = 2;
/// Gap between the two columns; the divider hairline runs down its middle.
const GUTTER: i32 = 12;

/// Height a section heading takes off the top of its column.
const SECTION_H: i32 = 18;
/// Baseline of a section's small-caps label, below the section's top.
const SECTION_LABEL_DY: i32 = 11;

/// Gap between the dBm figure and the staircase it belongs to.
const SIGNAL_GAP: i32 = 6;

/// How far a two-line row's second baseline sits below its first: the caption
/// face's 13px line box plus a pixel. Both lines are digits, dots, colons and
/// "via", none of which descend.
const SECOND_LINE: i32 = 14;

/// Pitch between two lines of the DATA block.
const DATA_PITCH: i32 = 16;
/// Baseline of its first line, below the block's top.
const DATA_DY: i32 = 11;

/// What an absent value prints as — an ASCII hyphen, for the Latin-1 reason
/// [`super::dashboard`] documents.
const ABSENT: &str = "-";

/// Paint the whole screen into `frame`.
///
/// Always paints all of it, for the reason [`super::dashboard::draw`] does:
/// the caller's own stamp gate has already decided something moved.
pub fn draw<D>(frame: &mut D, l10n: &L10n, view: &StatusView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let _ = frame.clear(Tone::Paper.color());

    let theme = &epd_ui::SERIF;
    let (top, rest) = layout::take_top(frame.bounding_box(), band::height(theme));
    band::draw(frame, theme, l10n, top, &view.band);

    let (_, rest) = layout::take_top(rest, MARGIN_Y);
    let (rest, _) = layout::take_bottom(rest, MARGIN_BOTTOM);
    let body = layout::inset_xy(rest, MARGIN_X, 0);
    let [left, right] = layout::columns::<2>(body, GUTTER);

    let rest = draw_network(frame, theme, left, view);
    draw_link(frame, theme, l10n, rest, view);

    let rest = draw_system(frame, theme, l10n, right, view);
    draw_data(frame, theme, rest, view);

    draw_divider(frame, body);
}

/// A section heading on a [`Tone::Faint`] strip, returning the column below it.
///
/// The same small-caps label [`super::dashboard`] puts over its two charts, so
/// the two screens read as one design rather than as two — with a tinted strip
/// behind it, which this screen wants and the dashboard does not: twenty rows
/// of the same face need something that says where one block of them ends and
/// the next begins, and a strip does it without adding a single rule to a
/// screen that already has one under every row.
///
/// The strip is the heading's full slot, so the [`Badge`] a section puts on this
/// line ([`heading_badge`]) lands on it too, as a paper pill punched out of the
/// tint.
fn heading<D>(frame: &mut D, theme: &Theme, area: Rectangle, label: &str) -> Rectangle
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let (strip, _) = layout::take_top(area, SECTION_H);
    let _ = strip
        .into_styled(PrimitiveStyle::with_fill(Tone::Faint.color()))
        .draw(frame);

    epd_ui::text(
        frame,
        theme.label,
        label,
        Point::new(area.top_left.x, area.top_left.y + SECTION_LABEL_DY),
        HorizontalAlignment::Left,
        Tone::Ink,
    );
    layout::take_top(area, SECTION_H).1
}

/// A state badge on a section heading's line, right-aligned, so the section
/// says what it is and how it is going in one glance.
fn heading_badge<D>(frame: &mut D, theme: &Theme, area: Rectangle, label: &str, alarming: bool)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let badge = Badge::new(label);
    let badge = if alarming {
        badge.solid()
    } else {
        badge.quiet()
    };
    badge.draw(
        frame,
        theme,
        Point::new(
            layout::right(area) - badge.width(theme),
            area.top_left.y + (SECTION_H - Badge::height(theme)) / 2,
        ),
    );
}

/// A [`ListRow`] with a second value line under the first, right-aligned like
/// it, and the row's hairline under both.
///
/// Like [`ListRow::draw`], a row that does not fit is not drawn and `area`
/// comes back unchanged.
#[inline(never)]
fn two_line_row<D>(
    frame: &mut D,
    theme: &Theme,
    area: Rectangle,
    label: &str,
    lines: [&str; 2],
) -> Rectangle
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let height = ListRow::height(theme) + SECOND_LINE;
    if i32::try_from(area.size.height).unwrap_or(0) < height {
        return area;
    }

    ListRow::new(label)
        .with_value(lines[0])
        .without_separator()
        .draw(frame, theme, area);
    let right = layout::right(area);
    epd_ui::text(
        frame,
        theme.caption,
        lines[1],
        Point::new(
            right,
            area.top_left.y + theme.list_row_baseline_dy + SECOND_LINE,
        ),
        HorizontalAlignment::Right,
        Tone::Ink,
    );

    // The same Faint hairline `ListRow` draws on its last pixel row.
    let y = area.top_left.y + height - 1;
    let _ = Line::new(Point::new(area.top_left.x, y), Point::new(right, y))
        .into_styled(PrimitiveStyle::with_stroke(Tone::Faint.color(), 1))
        .draw(frame);

    layout::take_top(area, height).1
}

/// The hairline between the two columns, engraved exactly as
/// [`super::dashboard`]'s is — same shape, same tones, different x.
#[inline(never)]
fn draw_divider<D>(frame: &mut D, body: Rectangle)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let width = i32::try_from(body.size.width).unwrap_or(0);
    let x = body.top_left.x + (width - GUTTER) / 2 + GUTTER / 2;
    let height = body.size.height.saturating_sub(8);
    dashboard::engrave(frame, Point::new(x, body.top_left.y + 4), height);
}

// -- left column -------------------------------------------------------------

/// Name, network and signal, then the two families' addresses: the link layer
/// before what was negotiated over it, which is the order somebody debugging a
/// board works through.
#[inline(never)]
fn draw_network<D>(frame: &mut D, theme: &Theme, area: Rectangle, view: &StatusView) -> Rectangle
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let rest = heading(frame, theme, area, "NETWORK");
    let state = view.network.state();
    heading_badge(frame, theme, area, state.label(), state.alarming());

    let rest = ListRow::new("host")
        .with_value(view.hostname)
        .draw(frame, theme, rest);
    let rest = draw_ssid(frame, theme, rest, view);
    let rest = draw_signal(frame, theme, rest, view);
    let rest = draw_ipv4(frame, theme, rest, view);
    draw_ipv6(frame, theme, rest, view)
}

/// The DHCPv4 address over the lease's gateway.
///
/// Without a lease the second line is empty rather than `via -`: there is no
/// lease for a gateway to be missing from.
#[inline(never)]
fn draw_ipv4<D>(frame: &mut D, theme: &Theme, area: Rectangle, view: &StatusView) -> Rectangle
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let mut address = String::<16>::new();
    let mut gateway = String::<20>::new();
    match view.network.ipv4 {
        Some(ip) => {
            let _ = write!(address, "{ip}");
            match view.network.gateway {
                Some(gw) => {
                    let _ = write!(gateway, "via {gw}");
                }
                None => {
                    let _ = write!(gateway, "via {ABSENT}");
                }
            }
        }
        // No lease is not zero, and `0.0.0.0` would read as one.
        None => {
            let _ = address.push_str(ABSENT);
        }
    }
    two_line_row(
        frame,
        theme,
        area,
        "ipv4",
        [address.as_str(), gateway.as_str()],
    )
}

/// The global IPv6 address, prefix over interface identifier.
///
/// The first line keeps its trailing colon so it reads as unfinished. The split
/// is at 64 bits whatever the prefix length, because SLAAC addresses are /64.
#[inline(never)]
fn draw_ipv6<D>(frame: &mut D, theme: &Theme, area: Rectangle, view: &StatusView) -> Rectangle
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let mut prefix = String::<24>::new();
    let mut interface = String::<24>::new();
    match view.network.ipv6 {
        Some(ip) => {
            let groups = ip.segments();
            for group in &groups[..4] {
                let _ = write!(prefix, "{group:x}:");
            }
            for (index, group) in groups[4..].iter().enumerate() {
                if index > 0 {
                    let _ = interface.push(':');
                }
                let _ = write!(interface, "{group:x}");
            }
        }
        None => {
            let _ = prefix.push_str(ABSENT);
        }
    }
    two_line_row(
        frame,
        theme,
        area,
        "ipv6",
        [prefix.as_str(), interface.as_str()],
    )
}

/// The Wi-Fi row: the row's own label plus [`epd_ui::status::wifi_link`] as
/// the value, so an unconfigured board reads "no wi-fi" rather than an SSID
/// that happens to be a placeholder string.
///
/// A label plus a custom overlay rather than `ListRow::with_value`, like
/// [`draw_signal`]: the value here is not just a string, it is an icon that
/// switches with `view.ssid`, and `wifi_link` already carries both the glyph
/// and the wording for the `None` case.
#[inline(never)]
fn draw_ssid<D>(frame: &mut D, theme: &Theme, area: Rectangle, view: &StatusView) -> Rectangle
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let rest = ListRow::new("ssid").draw(frame, theme, area);
    if i32::try_from(area.size.height).unwrap_or(0) < ListRow::height(theme) {
        // The row did not fit and drew nothing; neither does its overlay.
        return rest;
    }

    let baseline = area.top_left.y + theme.list_row_baseline_dy;
    status::wifi_link(
        frame,
        theme,
        Point::new(layout::right(area), baseline),
        HorizontalAlignment::Right,
        view.ssid,
    );

    rest
}

/// The signal row: a dBm figure with the staircase from the band beside it.
///
/// Drawn as a row plus an overlay rather than as `ListRow::with_value`, because
/// the value is two things — a number and a widget — and the row has one value
/// slot. The row is still what draws the label and the hairline, so this cannot
/// drift out of alignment with the rows around it.
///
/// The two readings are the same one: [`SignalBars`] is
/// [`coffee_core::label::signal_bars`]'s 10 dB quantisation of the dBm figure
/// printed next to it. The staircase is what a glance reads and the number is
/// what a second board can be compared against.
#[inline(never)]
fn draw_signal<D>(frame: &mut D, theme: &Theme, area: Rectangle, view: &StatusView) -> Rectangle
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let rest = ListRow::new("signal").draw(frame, theme, area);
    if i32::try_from(area.size.height).unwrap_or(0) < ListRow::height(theme) {
        // The row did not fit and drew nothing; neither does its overlay.
        return rest;
    }

    let bars = SignalBars::new(view.band.bars);
    let baseline = area.top_left.y + theme.list_row_baseline_dy;
    let right = layout::right(area);
    // Top-left anchored like a 12px glyph would be — see [`SignalBars::draw`].
    bars.draw(
        frame,
        Point::new(right - bars.width(), baseline - theme.status_icon_rise),
    );

    let mut dbm = String::<12>::new();
    match view.rssi {
        Some(value) => {
            let _ = write!(dbm, "{value} dBm");
        }
        None => {
            let _ = dbm.push_str(ABSENT);
        }
    }
    epd_ui::text(
        frame,
        theme.caption,
        dbm.as_str(),
        Point::new(right - bars.width() - SIGNAL_GAP, baseline),
        HorizontalAlignment::Right,
        Tone::Ink,
    );

    rest
}

/// The BLE half: what the board is doing, which machine it has met, and how
/// long ago it last heard from it.
#[inline(never)]
#[allow(
    clippy::large_stack_frames,
    reason = "already its own `#[inline(never)]` composition: the model and \
    last string buffers plus the `Badge` on the heading and the two \
    `ListRow` calls' own intermediates are its floor rather than something a \
    further split would shrink below the 1024-byte `stack-size-threshold`."
)]
fn draw_link<D>(
    frame: &mut D,
    theme: &Theme,
    l10n: &L10n,
    area: Rectangle,
    view: &StatusView,
) -> Rectangle
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let rest = heading(frame, theme, area, "BLE");

    heading_badge(
        frame,
        theme,
        area,
        view.system.map_or("unknown", |status| status.label),
        view.system.is_some_and(|status| status.alarming),
    );

    // Article and machine number, then the serial. One row for the three, set
    // tight around the slash: at their widest (three 5-digit numbers) they
    // leave 8px between the label and the value.
    let mut model = String::<24>::new();
    match view.machine {
        Some(id) => {
            let _ = write!(model, "{}/{} \u{b7} {}", id.article, id.machine, id.serial);
        }
        // Never met one. Not an error — a board that has only ever seen the
        // history it replayed off flash is in this state every boot until the
        // first session lands.
        None => {
            let _ = model.push_str(ABSENT);
        }
    }

    let mut last = String::<16>::new();
    match view.publish_age {
        Some(age) => {
            l10n.write_ago(&mut last, age);
        }
        None => {
            let _ = last.push_str("never");
        }
    }

    let rest = ListRow::new("machine")
        .with_value(model.as_str())
        .draw(frame, theme, rest);
    ListRow::new("last read")
        .with_value(last.as_str())
        .draw(frame, theme, rest)
}

// -- right column ------------------------------------------------------------

/// The firmware's own vital signs.
#[inline(never)]
#[allow(
    clippy::large_stack_frames,
    reason = "already split to its own `#[inline(never)]` section: five short \
    string buffers (firmware, update, clock, boots, heap) plus six `ListRow` \
    calls' own intermediates are this section's floor rather than something a \
    further split would shrink below the 1024-byte `stack-size-threshold`."
)]
fn draw_system<D>(
    frame: &mut D,
    theme: &Theme,
    l10n: &L10n,
    area: Rectangle,
    view: &StatusView,
) -> Rectangle
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let rest = heading(frame, theme, area, "SYSTEM");

    // Version *and* build id: the version is what a human says out loud and
    // the build id is what actually identifies the image (see
    // `StatusView::build_id`).
    let mut firmware = String::<32>::new();
    let _ = write!(firmware, "{} {}", view.version, view.build_id);

    let mut update = String::<24>::new();
    let _ = update.push_str(view.ota);
    if let Some(slot) = view.slot {
        // U+00B7, inside Latin-1 and therefore in every `_tf` cut.
        let _ = write!(update, " \u{b7} {slot}");
    }

    let mut clock = String::<20>::new();
    match (view.synced, view.sync_age) {
        (true, Some(age)) => {
            l10n.write_ago(&mut clock, age);
        }
        // Synced, but the anchor predates any recorded sync — a clock restored
        // from RTC memory across a soft reset before SNTP has answered again.
        (true, None) => {
            let _ = clock.push_str("restored");
        }
        (false, _) => {
            let _ = clock.push_str("not synced");
        }
    }

    let mut boots = String::<12>::new();
    let _ = write!(boots, "{}", view.boots);

    // KiB, which is the resolution `StatusView::content` gates on: printing
    // bytes would put a two-second refresh behind every allocation.
    let mut heap = String::<20>::new();
    let _ = write!(
        heap,
        "{} / {} KiB",
        view.heap_used / 1024,
        view.heap_total / 1024
    );

    let rest = ListRow::new("firmware")
        .with_value(firmware.as_str())
        .draw(frame, theme, rest);
    let rest = ListRow::new("ota")
        .with_value(update.as_str())
        .draw(frame, theme, rest);
    let rest = ListRow::new("clock")
        .with_value(clock.as_str())
        .draw(frame, theme, rest);
    let rest = ListRow::new("boots")
        .with_value(boots.as_str())
        .draw(frame, theme, rest);
    let rest = ListRow::new("heap")
        .with_value(heap.as_str())
        .draw(frame, theme, rest);
    ListRow::new("storage")
        .with_value(view.health)
        .draw(frame, theme, rest)
}

/// What the aggregates know they lost, in three caption lines.
///
/// Caption lines rather than rows because these are pairs of tiny numbers with
/// long names, and six more [`ListRow`]s would be a table of mostly whitespace.
/// See the module docs for why they are drawn at all when they read zero.
#[inline(never)]
#[allow(
    clippy::large_stack_frames,
    reason = "already its own `#[inline(never)]` composition: the three \
    40-byte line buffers (refused, lost, written) plus the loop that draws \
    them are its floor rather than something a further split would shrink \
    below the 1024-byte `stack-size-threshold`."
)]
fn draw_data<D>(frame: &mut D, theme: &Theme, area: Rectangle, view: &StatusView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let rest = heading(frame, theme, area, "DATA");

    let mut refused = String::<40>::new();
    let _ = write!(
        refused,
        "refused {} delta \u{b7} {} bucket",
        view.implausible_deltas, view.implausible_buckets
    );

    let mut lost = String::<40>::new();
    let _ = write!(
        lost,
        "dropped {} \u{b7} epoch breaks {}",
        view.dropped_events, view.epoch_breaks
    );

    let mut written = String::<40>::new();
    let _ = write!(
        written,
        "written {} \u{b7} failed {}",
        view.pushes, view.push_errors
    );

    for (index, line) in [refused.as_str(), lost.as_str(), written.as_str()]
        .into_iter()
        .enumerate()
    {
        epd_ui::text(
            frame,
            theme.caption,
            line,
            Point::new(
                rest.top_left.x,
                rest.top_left.y + DATA_DY + i32::try_from(index).unwrap_or(0) * DATA_PITCH,
            ),
            HorizontalAlignment::Left,
            Tone::Ink,
        );
    }
}
