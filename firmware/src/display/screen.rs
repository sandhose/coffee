//! The composition: which rectangle each widget gets, which string goes in it.
//!
//! Nothing here reads a lock, awaits anything or decides when to refresh — it
//! is handed a [`View`] and paints it. Nothing here owns a font or a grey level
//! either; that is [`epd_ui`]'s job. What this module owns is the *layout* of
//! DISPLAY.md's diagram, as a handful of constants that add up to 480x280, and
//! the honesty rules made visible:
//!
//! - a count nobody can vouch for prints as `-`, never as `0`;
//! - a count with unobserved hours behind it prints with a `~` and says how
//!   many hours it does speak for;
//! - an unobserved hour and an hour in which nobody brewed are different marks;
//! - the alert strip only exists while a machine is in range.
//!
//! # Two deviations from the widget kit, both forced by 1-bit
//!
//! The 24-hour row is drawn by hand rather than with a [`BarChart`], because
//! [`BarChart`]'s three slot styles collapse in black & white: a zero-valued
//! past slot is a 1px [`Tone::Ink`] outline and a not-yet slot is a 1px
//! [`Tone::Muted`] one, and Muted *is* Ink here — so "nobody brewed" and
//! "nobody was watching" would be the same three pixels, which is exactly the
//! distinction docs/archive/STATS.md says must survive. The row therefore uses three shapes
//! instead of three tones: a solid bar, a flat solid stub, and a hollow box.
//! Its geometry is still a [`BarGeometry`], so the numbers stay in the kit's
//! vocabulary.
//!
//! The typical-week row *is* a [`BarChart`], drawn with its highlight out of
//! range so all seven columns are data (nothing about a typical week is
//! "pending"), and today is marked by a solid rule under its column rather than
//! by [`BarChart`]'s own highlight — which would turn every day after today
//! into a stub and throw away five sevenths of the chart.
//!
//! # Stack discipline
//!
//! One `#[inline(never)]` function per section, as [`epd_ui`]'s docs require of
//! callers: the widgets being `#[inline(never)]` themselves is not enough, since
//! a whole screen composed in one function still holds every rectangle, point
//! and borrowed string of a dozen call sites in one frame.

use core::fmt::Write as _;

use coffee_core::history::TickerEntry;
use coffee_core::label;
use coffee_core::record::CARE_CODE_BASE;
use coffee_core::time;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{PrimitiveStyle, Rectangle};
use embedded_iconoir::icons::size12px::actions::Refresh;
use embedded_iconoir::icons::size12px::connectivity::{AntennaOff, Bluetooth};
use epd_ui::{
    Badge, BarChart, BarGeometry, HorizontalAlignment, Rule, SignalBars, StatCard, StatusBar,
    Theme, Tone, layout,
};
use epd3in7::BwFrame;
use heapless::String;
use jura_protocol::stats::{MAINTENANCE_KINDS, product_name_ef562};
use jura_protocol::status::alert_ef562;

use super::{HourCell, View};

// -- geometry ----------------------------------------------------------------
//
// The panel is 480x280 and the layout is fixed, so these are read off
// DISPLAY.md's diagram rather than solved for. Every one of them is an offset
// from the area its section was handed, which is what lets a section move
// without any other section knowing.

/// Inset from the glass to the content column. Much tighter than the theme's
/// own 20px margin: this screen is dense, and the status bar bleeds to the edge
/// anyway.
const MARGIN_X: i32 = 10;
/// Inset above and below the content column, under the status bar.
const MARGIN_Y: i32 = 6;

/// Height of the ticker + alerts band along the bottom.
const FOOTER_H: i32 = 54;
/// Width of the left column (the big TODAY figure and its caption lines).
const LEFT_W: i32 = 148;
/// Gap between the two columns; the divider hairline runs down its middle.
const GUTTER: i32 = 12;

/// Height of the TODAY [`StatCard`], shadow included.
const CARD_H: i32 = 128;
/// Baseline of the first caption line below the card, and the pitch of the
/// ones after it.
const CAPTION_DY: i32 = 14;
/// Pitch between caption lines.
const CAPTION_PITCH: i32 = 18;

/// Height of the typical-week section inside the right column.
const WEEK_H: i32 = 108;
/// Baseline of a section's small-caps label, below the section's top.
const SECTION_LABEL_DY: i32 = 11;
/// The line the week's bars stand on, below the section's top.
const WEEK_BASE_DY: i32 = 88;
/// Left inset of the week's bar row inside its section.
const WEEK_INSET: i32 = 2;
/// Today's marker: how far below the bars' base line it sits, and how thick.
const WEEK_MARK_DY: i32 = 15;
/// See [`WEEK_MARK_DY`].
const WEEK_MARK_H: i32 = 3;

/// Seven 32px bars with 12px gaps span 296px, which is what the right column
/// was sized around.
const WEEK_BARS: BarGeometry = BarGeometry {
    width: 32,
    gap: 12,
    max_height: 44,
    stub_height: 3,
    caption_dy: 12,
};

/// The line the hour row stands on, below its section's top.
const HOURS_BASE_DY: i32 = 62;
/// Left inset of the hour row inside its section.
const HOURS_INSET: i32 = 4;
/// Height of an unobserved hour's hollow box.
const GAP_H: i32 = 9;
/// Height of an observed hour that counted nothing.
const ZERO_H: i32 = 2;

/// Twenty-four 8px bars with 4px gaps span 284px. Slim enough that a whole day
/// fits beside the week without either row having to shrink.
const HOUR_BARS: BarGeometry = BarGeometry {
    width: 8,
    gap: 4,
    max_height: 44,
    stub_height: 3,
    caption_dy: 12,
};

/// Which hour columns get a number under them.
const HOUR_TICKS: [usize; 4] = [0, 6, 12, 18];
/// Captions for [`HOUR_TICKS`], in the same order.
const HOUR_TICK_LABELS: [&str; 4] = ["0", "6", "12", "18"];

/// Baseline of the ticker line, below the footer's top.
const TICKER_DY: i32 = 18;
/// Top of the alert badges, below the footer's top.
const ALERTS_DY: i32 = 26;
/// Gap between two badges.
const BADGE_GAP: i32 = 6;

/// What an absent number prints as.
///
/// An ASCII hyphen and not the em dash DISPLAY.md drew, for a reason that
/// applies to every string on this screen: the theme's faces are `_tf` cuts,
/// which carry Latin-1 and stop there. U+2014 is not in Latin-1 and would
/// render as nothing at all — which is the one thing an "absent" marker must
/// not do.
const ABSENT: &str = "-";

/// Paint the whole screen into `frame`.
///
/// Always paints all of it: there is no diffing inside the frame, because the
/// [`Stamp`](super::Stamp) gate upstream has already decided that something on
/// it changed, and a full-frame Fast refresh costs the same either way.
pub(crate) fn draw(frame: &mut BwFrame, view: &View) {
    frame.fill(Tone::Paper.color());

    let theme = &epd_ui::SERIF;
    let (band, rest) = layout::take_top(frame.bounding_box(), StatusBar::height(theme));
    draw_status(frame, theme, band, view);

    let content = layout::inset_xy(rest, MARGIN_X, MARGIN_Y);
    let (body, footer) = layout::take_bottom(content, FOOTER_H);

    if view.warming {
        draw_warming(frame, theme, body);
    } else {
        let (left, right) = split(body);
        draw_today(frame, theme, left, view);
        let (week, hours) = layout::take_top(right, WEEK_H);
        draw_week(frame, theme, week, view);
        draw_hours(frame, theme, hours, view);
        draw_divider(frame, body);
    }

    draw_footer(frame, theme, footer, view);
}

/// Split the body into the fixed-width left column and whatever is left.
///
/// Not [`layout::columns`], which splits into *equal* parts: the left column
/// holds one big number and three short lines and wants about a third, while
/// the two charts on the right want everything else.
fn split(body: Rectangle) -> (Rectangle, Rectangle) {
    let width = i32::try_from(body.size.width).unwrap_or(0);
    let left = Rectangle::new(
        body.top_left,
        Size::new(u32::try_from(LEFT_W).unwrap_or(0), body.size.height),
    );
    let right = Rectangle::new(
        body.top_left + Point::new(LEFT_W + GUTTER, 0),
        Size::new(
            u32::try_from((width - LEFT_W - GUTTER).max(0)).unwrap_or(0),
            body.size.height,
        ),
    );
    (left, right)
}

// -- status bar --------------------------------------------------------------

/// The inverted band: machine link on the left, date in the middle, render
/// stamp and Wi-Fi staircase on the right.
///
/// Inverted because this is the one widget the fold to 1-bit makes *better*
/// (see [`epd_ui`]) — and because the band is the only thing on the screen that
/// says how much the rest of it can be trusted, which is worth the ink.
#[inline(never)]
fn draw_status(frame: &mut BwFrame, theme: &Theme, band: Rectangle, view: &View) {
    // Both strings outlive the painter, which borrows the frame for as long as
    // the bar is being filled.
    let mut machine = String::<24>::new();
    match (view.connected, view.machine_age) {
        (true, _) => {
            let _ = machine.push_str("machine");
        }
        (false, Some(age)) => {
            let _ = machine.push_str("seen ");
            let _ = machine.push_str(time::age_label(age).as_str());
        }
        (false, None) => {
            let _ = machine.push_str("no machine yet");
        }
    }

    let mut date = String::<16>::new();
    match view.now_unix {
        Some(unix) => {
            let _ = date.push_str(time::date_line(unix).as_str());
        }
        None => {
            let _ = date.push_str("clock syncing");
        }
    }

    // The same wording `epd_ui::status::updated` uses, built here because the
    // painter owns the right cluster's cursor and that helper draws at an
    // anchor the caller has to have computed itself.
    let mut updated = String::<16>::new();
    let _ = updated.push_str("updated ");
    match view.now_unix {
        Some(unix) => {
            let _ = updated.push_str(time::clock_hhmm(unix).as_str());
        }
        None => {
            let _ = updated.push_str("--:--");
        }
    }

    let mut painter = StatusBar::new(band).inverted().at_top().draw(frame, theme);
    if view.connected {
        painter.left(Bluetooth, machine.as_str());
    } else {
        painter.left(AntennaOff, machine.as_str());
    }
    // So a screen full of fabricated brews can never be mistaken for real data.
    if cfg!(feature = "sim") {
        painter.left_text("SIM");
    }
    painter.center_text(date.as_str());
    painter.right_signal(SignalBars::new(view.bars));
    painter.right(Refresh, updated.as_str());
}

// -- left column -------------------------------------------------------------

/// The TODAY card and the three caption lines under it.
#[inline(never)]
fn draw_today(frame: &mut BwFrame, theme: &Theme, area: Rectangle, view: &View) {
    let (card, captions) = layout::take_top(area, CARD_H);

    let mut metric = String::<8>::new();
    match view.today {
        // A count with unobserved hours behind it is an *at least*, and the
        // tilde is what says so before the caption gets a chance to.
        Some(count) => {
            if view.gap_hours > 0 {
                let _ = metric.push('~');
            }
            let _ = write!(metric, "{count}");
        }
        None => {
            let _ = metric.push_str(ABSENT);
        }
    }

    let mut caption = String::<24>::new();
    match (view.today, view.gap_hours) {
        (Some(_), 0) => {
            let _ = caption.push_str("brews today");
        }
        (Some(_), _) => {
            let _ = write!(caption, "{} h observed", view.observed_hours);
        }
        (None, _) if view.now_unix.is_none() => {
            let _ = caption.push_str("no clock yet");
        }
        (None, _) => {
            let _ = caption.push_str("nothing for today");
        }
    }

    StatCard::new("TODAY", metric.as_str(), caption.as_str()).draw(frame, theme, card);
    draw_captions(frame, theme, captions, view);
}

/// The three lines under the card: the week, the streak, the descale counter.
///
/// Split out of [`draw_today`] so its four `write!`s do not share a frame with
/// the card's two.
#[inline(never)]
fn draw_captions(frame: &mut BwFrame, theme: &Theme, area: Rectangle, view: &View) {
    let mut week = String::<24>::new();
    let _ = week.push_str("week ");
    match view.this_week {
        Some(count) => {
            let _ = write!(week, "{count}");
        }
        None => {
            let _ = week.push_str(ABSENT);
        }
    }

    let mut streak = String::<24>::new();
    let _ = write!(streak, "streak {} d", view.streak);

    // Cups since the last descale, which is only knowable once the maintenance
    // counter has been *seen to move*: before that there is no baseline to
    // measure from, and a number would be an invention.
    let mut descale = String::<24>::new();
    match view.since_descale {
        Some(cups) => {
            let _ = write!(descale, "{cups} since descale");
        }
        None => {
            let _ = descale.push_str("descale unknown");
        }
    }

    for (index, line) in [week.as_str(), streak.as_str(), descale.as_str()]
        .into_iter()
        .enumerate()
    {
        epd_ui::text(
            frame,
            theme.caption,
            line,
            Point::new(
                area.top_left.x,
                area.top_left.y + CAPTION_DY + i32::try_from(index).unwrap_or(0) * CAPTION_PITCH,
            ),
            HorizontalAlignment::Left,
            Tone::Muted,
        );
    }
}

/// The hairline between the two columns.
#[inline(never)]
fn draw_divider(frame: &mut BwFrame, body: Rectangle) {
    let x = body.top_left.x + LEFT_W + GUTTER / 2;
    let height = body.size.height.saturating_sub(8);
    let _ = Rectangle::new(Point::new(x, body.top_left.y + 4), Size::new(1, height))
        .into_styled(PrimitiveStyle::with_fill(Tone::Muted.color()))
        .draw(frame);
}

// -- right column ------------------------------------------------------------

/// The typical week: seven columns of "brews on this weekday, averaged over the
/// weeks seen", with today's column underlined.
#[inline(never)]
fn draw_week(frame: &mut BwFrame, theme: &Theme, area: Rectangle, view: &View) {
    epd_ui::text(
        frame,
        theme.label,
        "TYPICAL WEEK",
        Point::new(area.top_left.x, area.top_left.y + SECTION_LABEL_DY),
        HorizontalAlignment::Left,
        Tone::Muted,
    );

    if let Some((hour, _)) = view.peak_hour {
        let mut peak = String::<16>::new();
        let _ = write!(peak, "peak {hour} h");
        epd_ui::text(
            frame,
            theme.label,
            peak.as_str(),
            Point::new(layout::right(area), area.top_left.y + SECTION_LABEL_DY),
            HorizontalAlignment::Right,
            Tone::Muted,
        );
    }

    let base = Point::new(area.top_left.x + WEEK_INSET, area.top_left.y + WEEK_BASE_DY);
    // `usize::MAX` puts the highlight out of range, which the widget documents
    // as "every slot is history": seven hollow columns of the right height and
    // no stubs. See this module's docs for why today is not the highlight.
    BarChart::new(&view.typical, usize::MAX, &time::WEEKDAY_INITIALS)
        .with_geometry(WEEK_BARS)
        .draw(frame, theme, base);

    if let Some(day) = view.weekday {
        let x = base.x + i32::try_from(day).unwrap_or(0) * (WEEK_BARS.width + WEEK_BARS.gap);
        let _ = Rectangle::new(
            Point::new(x, base.y + WEEK_MARK_DY),
            Size::new(
                u32::try_from(WEEK_BARS.width).unwrap_or(0),
                u32::try_from(WEEK_MARK_H).unwrap_or(0),
            ),
        )
        .into_styled(PrimitiveStyle::with_fill(Tone::Ink.color()))
        .draw(frame);
    }
}

/// Today, hour by local hour: solid bars for what was counted, flat stubs for
/// observed-and-empty hours, hollow boxes for hours nobody watched, and nothing
/// at all for hours that have not happened.
///
/// Hand-drawn rather than a [`BarChart`] — see this module's docs.
#[inline(never)]
fn draw_hours(frame: &mut BwFrame, theme: &Theme, area: Rectangle, view: &View) {
    epd_ui::text(
        frame,
        theme.label,
        "TODAY BY HOUR",
        Point::new(area.top_left.x, area.top_left.y + SECTION_LABEL_DY),
        HorizontalAlignment::Left,
        Tone::Muted,
    );

    let pitch = HOUR_BARS.width + HOUR_BARS.gap;
    let left = area.top_left.x + HOURS_INSET;
    let base = area.top_left.y + HOURS_BASE_DY;
    // The axis is what gives the row its rhythm, which is what lets an hour
    // draw *nothing* and still be countable.
    Rule::new(left, left + 24 * pitch - HOUR_BARS.gap, base).draw(frame);

    let peak = view
        .hours
        .iter()
        .filter_map(|cell| match cell {
            HourCell::Count(count) => Some(*count),
            _ => None,
        })
        .max()
        .unwrap_or(0);

    for (index, cell) in view.hours.iter().enumerate() {
        let x = left + i32::try_from(index).unwrap_or(0) * pitch;
        match *cell {
            HourCell::Future => {}
            HourCell::Gap => hour_mark(frame, x, base, GAP_H, false),
            HourCell::Count(0) => hour_mark(frame, x, base, ZERO_H, true),
            HourCell::Count(count) => {
                let height = if peak == 0 {
                    HOUR_BARS.stub_height
                } else {
                    (i32::from(count) * HOUR_BARS.max_height / i32::from(peak))
                        .max(HOUR_BARS.stub_height)
                };
                hour_mark(frame, x, base, height, true);
            }
        }
    }

    for (tick, caption) in HOUR_TICKS.into_iter().zip(HOUR_TICK_LABELS) {
        epd_ui::text(
            frame,
            theme.label,
            caption,
            Point::new(
                left + i32::try_from(tick).unwrap_or(0) * pitch + HOUR_BARS.width / 2,
                base + HOUR_BARS.caption_dy,
            ),
            HorizontalAlignment::Center,
            Tone::Muted,
        );
    }
}

/// One hour's mark: `solid` fills it, otherwise it is a 1px outline.
///
/// The two shapes are the whole gap-versus-zero distinction, so they are drawn
/// through one function to keep them exactly the same width and to keep both
/// standing on the same axis row.
#[inline(never)]
fn hour_mark(frame: &mut BwFrame, x: i32, base: i32, height: i32, solid: bool) {
    let style = if solid {
        PrimitiveStyle::with_fill(Tone::Ink.color())
    } else {
        PrimitiveStyle::with_stroke(Tone::Ink.color(), 1)
    };
    let _ = Rectangle::new(
        Point::new(x, base - height),
        Size::new(
            u32::try_from(HOUR_BARS.width).unwrap_or(0),
            u32::try_from(height).unwrap_or(0),
        ),
    )
    .into_styled(style)
    .draw(frame);
}

// -- footer ------------------------------------------------------------------

/// The ticker line and the alert strip, under a rule.
#[inline(never)]
fn draw_footer(frame: &mut BwFrame, theme: &Theme, area: Rectangle, view: &View) {
    Rule::across(area, area.top_left.y).draw(frame);
    draw_ticker(frame, theme, area, view);
    draw_alerts(frame, theme, area, view);
}

/// The last few events, newest first, as much of them as fits on one line.
///
/// Measured rather than counted: the faces are proportional, so the line is
/// grown one entry at a time and the last one that would overflow is rolled
/// back. Truncating mid-entry would leave half a product name on the glass for
/// twenty minutes.
#[inline(never)]
fn draw_ticker(frame: &mut BwFrame, theme: &Theme, area: Rectangle, view: &View) {
    let width = i32::try_from(area.size.width).unwrap_or(0);
    let mut line = String::<160>::new();

    for entry in view.ticker.iter().flatten() {
        let mut piece = String::<48>::new();
        if !line.is_empty() {
            let _ = piece.push_str(" \u{b7} ");
        }
        write_entry(&mut piece, entry);

        let committed = line.len();
        if line.push_str(piece.as_str()).is_err() {
            break;
        }
        if epd_ui::text_width(theme.caption, line.as_str()) > width {
            line.truncate(committed);
            break;
        }
    }

    if line.is_empty() {
        let _ = line.push_str("no brews recorded yet");
    }

    epd_ui::text(
        frame,
        theme.caption,
        line.as_str(),
        Point::new(area.top_left.x, area.top_left.y + TICKER_DY),
        HorizontalAlignment::Left,
        Tone::Ink,
    );
}

/// One ticker entry: `~14:32 Espresso ×2`.
///
/// The tilde is the aggregate's own `approx` flag — a catch-up entry covering a
/// wider interval than one reading — and `--:--` is an entry the clock could
/// not date, which is the same shape the status bar's stamp degrades to.
fn write_entry(out: &mut String<48>, entry: &TickerEntry) {
    if entry.approx {
        let _ = out.push('~');
    }
    match entry.at_unix {
        Some(unix) => {
            let _ = out.push_str(time::clock_hhmm(unix).as_str());
        }
        None => {
            let _ = out.push_str("--:--");
        }
    }
    let _ = out.push(' ');

    if entry.code >= CARE_CODE_BASE {
        match MAINTENANCE_KINDS.get(usize::from(entry.code - CARE_CODE_BASE)) {
            Some(kind) => {
                let _ = out.push_str(label::spoken(kind).as_str());
            }
            None => {
                let _ = write!(out, "care {:#04x}", entry.code);
            }
        }
    } else {
        match product_name_ef562(entry.code) {
            Some(name) => {
                let _ = out.push_str(name);
            }
            None => {
                let _ = write!(out, "product {:#04x}", entry.code);
            }
        }
    }

    // U+00D7, inside Latin-1 and therefore in every `_tf` cut (see [`ABSENT`]).
    if entry.delta > 1 {
        let _ = write!(out, " \u{d7}{}", entry.delta);
    }
}

/// Solid badges for the alerts that are live *and* have held across two polls.
///
/// The strip is empty whenever no machine is in range — [`View::alerts`] is
/// forced to zero there — because an alert is a statement about right now.
#[inline(never)]
fn draw_alerts(frame: &mut BwFrame, theme: &Theme, area: Rectangle, view: &View) {
    let limit = layout::right(area);
    let y = area.top_left.y + ALERTS_DY;
    let mut x = area.top_left.x;

    // Bit order, which puts the blocking alerts (the low bits of the EF562
    // table: no tray, no water, full grounds) ahead of the advisory ones — so a
    // strip that runs out of room drops the least urgent badge.
    for bit in 0..64u8 {
        if view.alerts & (1 << bit) == 0 {
            continue;
        }
        let Some((name, _)) = alert_ef562(bit) else {
            continue;
        };
        let shouted = label::shout(name);
        let badge = Badge::new(shouted.as_str()).solid();
        let width = badge.width(theme);
        if x + width > limit {
            break;
        }
        badge.draw(frame, theme, Point::new(x, y));
        x += width + BADGE_GAP;
    }
}

// -- degraded ----------------------------------------------------------------

/// The screen before there is anything to put on it.
///
/// A fresh flash has no aggregates at all, and the alternative to this is a
/// blank panel — which looks exactly like a panel that is not working. The
/// status bar above it still says whether there is a machine, a clock and a
/// network, so this is a screen with real information on it even here.
#[inline(never)]
fn draw_warming(frame: &mut BwFrame, theme: &Theme, area: Rectangle) {
    let centre = layout::centre_x(area);
    epd_ui::text(
        frame,
        theme.metric,
        "warming up",
        Point::new(centre, area.top_left.y + 88),
        HorizontalAlignment::Center,
        Tone::Ink,
    );
    epd_ui::text(
        frame,
        theme.caption,
        "no readings folded in yet",
        Point::new(centre, area.top_left.y + 114),
        HorizontalAlignment::Center,
        Tone::Muted,
    );
}
