//! The composition: which rectangle each widget gets, which string goes in it.
//!
//! Nothing here reads a lock, awaits anything or decides when to refresh — it
//! is handed a [`View`] and paints it. Nothing here owns a font or a grey level
//! either; that is [`epd_ui`]'s job. What this module owns is the *layout* of
//! DISPLAY.md's diagram, as a handful of constants that add up to 480x280, and
//! the honesty rules made visible:
//!
//! - a count nobody can vouch for prints as `-`, never as `0`;
//! - a count with unobserved hours behind it says in its caption how many hours
//!   it missed, and the figure itself is left alone — the count is a count, and
//!   one place per card is enough to hedge it in;
//! - an unobserved slot and a slot in which nobody brewed are different marks;
//! - the alert strip only exists while a machine is in range.
//!
//! # One vocabulary of shapes, two rows
//!
//! Both bar rows — today by hour, and the typical week — are drawn by hand from
//! the same four marks rather than with a [`BarChart`], and the reason is that
//! [`BarChart`]'s three slot styles collapse in black & white: a zero-valued
//! past slot is a 1px [`Tone::Ink`] outline and a not-yet slot is a 1px
//! [`Tone::Muted`] one, and Muted *is* Ink here — so "nobody brewed" and
//! "nobody was watching" would be the same three pixels, which is exactly the
//! distinction docs/archive/STATS.md says must survive. So the rows use shape
//! where the widget uses tone:
//!
//! | mark | means |
//! |---|---|
//! | a solid bar, height ∝ count | observed, and this is the count |
//! | a flat 2px solid stub | observed, and nobody brewed |
//! | a hollow 9px box | nobody was watching |
//! | nothing at all, over a rule | this slot has not happened yet |
//!
//! One vocabulary for both rows is worth more than either row is on its own: a
//! reader who has worked out what a hollow box means under "TODAY BY HOUR"
//! already knows what it means under the week, and the week's first fortnight —
//! when most of it *is* hollow — is then a screen that explains itself. The
//! geometry stays a [`BarGeometry`] either way, so the numbers remain in the
//! kit's vocabulary even where the drawing is not.
//!
//! The week row has one column that is not an average: today's own, which
//! carries the live count the TODAY card prints and grows with it through the
//! day (see [`week_cells`]). Same four marks, same scale, nothing above changes
//! — but it is what makes the underlined column worth a look before the kitchen
//! has finished the day.
//!
//! # Where the greys go
//!
//! The panel has four levels in its slow mode and this screen is the one that
//! can afford them, but not on its type: a mid-tone glyph at this pitch reads
//! as smudged from the far side of a kitchen (see [`epd_ui`]'s own rule). So
//! every word here — label, caption, figure, ticker, badge — is [`Tone::Ink`],
//! and the greys are spent on things that are not read but *seen*:
//!
//! | grey | what it is |
//! |---|---|
//! | the [`StatCard`]'s [`Tone::Muted`] lip | the card's drop shadow |
//! | two [`Tone::Faint`] hairlines per bar row | the rows' only scale |
//! | the engraved column between the two halves | the divider ([`draw_divider`]) |
//! | the [`Tone::Faint`] lip under the band | the band's own shadow ([`band`]) |
//!
//! Every one of them is either Faint — which is paper in black & white — or a
//! shadow that was already Muted, so the 1-bit rendering of this screen is
//! **pixel for pixel what it was before the greys arrived**. That is the test a
//! new grey has to pass here: the fast screens and the partial-refresh window
//! are 1-bit, and nothing in the data may live in a level they cannot show.
//!
//! It is not the only test, and the largest grey this screen ever had is the one
//! that failed the second: a Faint tray filling the footer passed the fold
//! perfectly and still had to go, because a caption-sized line of Ink on it
//! reads *dirty* on real glass rather than shelved. See [`draw_footer`] — every
//! grey left in the table above is a hairline, a shadow or a lip, and none of
//! them has type sitting on top of it.
//!
//! # Three ages of the same screen
//!
//! The layout does not change as history accumulates; two things inside it do.
//!
//! **Hour zero** (no weekday has ever been recorded) replaces the week row with
//! a [`HeroPanel`] carrying the machine's own lifetime counter — the one real
//! number the board has minutes after it is plugged in, while every breakdown
//! beside it still needs days. The rest of the screen is unchanged and already
//! true: today's count is real from the first refresh, the hour row is real
//! from the first hour, and the ticker is real from the first coffee.
//!
//! **The first fortnight** keeps the week row but does not let it call itself
//! typical: the columns are the real averages of the days actually recorded,
//! the weekdays with no day behind them yet are hollow, and the caption counts
//! the days rather than claiming an average.
//!
//! **After that** the same row, with every weekday sampled at least twice, is
//! the typical week — and says over how many days.
//!
//! # Stack discipline
//!
//! One `#[inline(never)]` function per section, as [`epd_ui`]'s docs require of
//! callers: the widgets being `#[inline(never)]` themselves is not enough, since
//! a whole screen composed in one function still holds every rectangle, point
//! and borrowed string of a dozen call sites in one frame.
//!
//! [`BarChart`]: epd_ui::BarChart

use core::fmt::Write as _;

use coffee_core::history::TickerEntry;
use coffee_core::label;
use coffee_core::record::CARE_CODE_BASE;
use coffee_core::time;
use coffee_l10n::L10n;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{PrimitiveStyle, Rectangle};
use epd_ui::{
    Badge, BarGeometry, HeroPanel, HorizontalAlignment, Rule, StatCard, Theme, Tone, ToneColor,
    layout,
};
use heapless::String;
use jura_protocol::stats::{MAINTENANCE_KINDS, product_name_ef562};
use jura_protocol::status::alert_ef562;

use crate::band;
use crate::strength;
use crate::view::{Cell, View};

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

/// Samples a weekday needs before its column is evidence rather than an
/// anecdote, and therefore before the row may call itself *typical*.
///
/// Two. One day of a weekday is that day, not a typical one, and a chart that
/// averaged over a single Sunday would be a chart that changes wildly on the
/// second — which is precisely the sort of thing a wall display gets away with
/// for weeks. Every weekday has to clear the bar, not the average of them: six
/// well-sampled columns beside one that has been seen once still cannot be read
/// as a week.
const TYPICAL_SAMPLES: u8 = 2;

/// The line the hour row stands on, below its section's top.
const HOURS_BASE_DY: i32 = 62;
/// Left inset of the hour row inside its section.
const HOURS_INSET: i32 = 4;
/// Height of an unobserved slot's hollow box.
const GAP_H: i32 = 9;
/// Height of an observed slot that counted nothing.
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

/// Height of the hour-zero panel inside the week section, leaving a line under
/// it for the note that says what the board is doing about it.
const FIRST_DAY_PANEL_H: i32 = 80;
/// Baseline of that note, below the strip left under the panel.
const FIRST_DAY_NOTE_DY: i32 = 14;

/// Baseline of the ticker line, below the footer's top.
const TICKER_DY: i32 = 18;
/// Top of the alert badges, below the footer's top.
const ALERTS_DY: i32 = 26;
/// Baseline of the lifetime figure, which shares the badges' row.
const LIFETIME_DY: i32 = 39;
/// Gap between two badges, and between the last one and the lifetime figure.
const BADGE_GAP: i32 = 6;

/// What an absent number prints as.
///
/// An ASCII hyphen and not the em dash DISPLAY.md drew, for a reason that
/// applies to every string on this screen: the theme's faces are `_tf` cuts,
/// which carry Latin-1 and stop there. U+2014 is not in Latin-1 and would
/// render as nothing at all — which is the one thing an "absent" marker must
/// not do.
const ABSENT: &str = "-";

/// Bytes one ticker entry may compose into, separator included.
///
/// Not a layout number — the line is fitted by measuring, not by counting
/// characters — but the buffer the entry is composed in, and it has to hold the
/// longest one the tables can produce: `" \u{b7} ~14:32 Hotwater Portion (Green
/// tea) 200ml 3.5 beans \u{d7}2"` is 61 bytes of it, the two multi-byte
/// characters counted as the bytes they encode to. Overflowing it is not a crash
/// — the writes are infallible by discard — but it drops whatever was still to be
/// written, which is always the *figures*: the entry would keep its name and
/// quietly lose the measurement, where the fitting loop's own rule is that an
/// entry which does not fit is dropped whole.
const TICKER_ENTRY_LEN: usize = 80;

/// Paint the whole screen into `frame`.
///
/// Always paints all of it: there is no diffing inside the frame, because the
/// caller's own stamp gate has already decided that something on it changed,
/// and a full-frame Fast refresh costs the same either way.
pub fn draw<D>(frame: &mut D, l10n: &L10n, view: &View)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let _ = frame.clear(Tone::Paper.color());

    let theme = &epd_ui::SERIF;
    let (top, rest) = layout::take_top(frame.bounding_box(), band::height(theme));
    band::draw(frame, theme, l10n, top, &view.band);

    let content = layout::inset_xy(rest, MARGIN_X, MARGIN_Y);
    let (body, footer) = layout::take_bottom(content, FOOTER_H);

    let (left, right) = split(body);
    draw_today(frame, theme, l10n, left, view);
    let (week, hours) = layout::take_top(right, WEEK_H);
    // The one branch in the whole layout: a board that has never completed a
    // day has nothing to put in a week row, and an empty week row is what makes
    // a working display look broken. See this module's docs.
    if recorded_days(view) == 0 {
        draw_first_day(frame, theme, l10n, week, view);
    } else {
        draw_week(frame, theme, l10n, week, view);
    }
    draw_hours(frame, theme, l10n, hours, view);
    draw_divider(frame, body);

    draw_footer(frame, theme, l10n, footer, view);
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

// -- what the week row knows about itself ------------------------------------

/// Complete local days behind the week row.
///
/// Also the board's answer to "how much history is this", which is why the
/// screen reads it rather than being told: the number on the glass and the
/// number the layout branches on cannot then be two different numbers.
fn recorded_days(view: &View) -> u16 {
    view.weekdays.iter().map(|stat| u16::from(stat.days)).sum()
}

/// Whether every weekday has enough days behind it for the row to be an
/// average of anything (see [`TYPICAL_SAMPLES`]).
fn is_typical(view: &View) -> bool {
    view.weekdays
        .iter()
        .all(|stat| stat.days >= TYPICAL_SAMPLES)
}

// -- left column -------------------------------------------------------------

/// The TODAY card and the three caption lines under it.
#[inline(never)]
fn draw_today<D>(frame: &mut D, theme: &Theme, l10n: &L10n, area: Rectangle, view: &View)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let (card, captions) = layout::take_top(area, CARD_H);

    let metric = today_metric(view);
    let caption = today_caption(view);

    StatCard::new("TODAY", metric.as_str(), caption.as_str()).draw(frame, theme, card);
    draw_captions(frame, theme, l10n, captions, view);
}

/// The figure in the card: the count, or `-` when nothing can vouch for one.
///
/// Nothing else. An earlier cut prefixed a `~` whenever some of today had gone
/// unwatched, on the theory that a lower bound should say so in the figure
/// itself — and at 40 px of serif on a wall it reads as decoration rather than
/// as arithmetic: the reader sees a squiggle, not an "at least". The count is
/// what the count is, [`today_caption`] says how much of the day is behind it,
/// and one hedge per card is the most a glance from a metre away can carry.
fn today_metric(view: &View) -> String<8> {
    let mut metric = String::new();
    match view.today {
        Some(count) => {
            let _ = write!(metric, "{count}");
        }
        None => {
            let _ = metric.push_str(ABSENT);
        }
    }
    metric
}

/// The line under the figure: what the count is, or what is missing from it.
///
/// The card's one hedge, and it names the *hole* rather than the coverage. "15 h
/// observed" was the first wording and it asks the reader to do a subtraction
/// against a day whose elapsed length they have to guess — sixteen hours in at
/// 16:24, but they would have to know that — where "2 h missed" is the whole
/// fact on its own: two hours of today are not in this number, and the rest of
/// it is.
///
/// Figure first, like every caption around it ("120 this week", "412 since
/// descale"), so the column reads as one voice.
///
/// The two absent arms stay as they were: an absent count is not a quiet day,
/// and the wording has to hold that difference — "nothing today" would be the
/// very claim the `-` above it refuses to make.
fn today_caption(view: &View) -> String<24> {
    let mut caption = String::new();
    match (view.today, view.gap_hours) {
        (Some(_), 0) => {
            let _ = caption.push_str("brews today");
        }
        (Some(_), gap) => {
            let _ = write!(caption, "{gap} h missed");
        }
        (None, _) if view.band.now_unix.is_none() => {
            let _ = caption.push_str("no clock yet");
        }
        (None, _) => {
            let _ = caption.push_str("nothing recorded yet");
        }
    }
    caption
}

/// The three lines under the card: how long ago the last coffee was, the week,
/// the descale counter.
///
/// Split out of [`draw_today`] so its `write!`s do not share a frame with the
/// card's two.
///
/// No streak line, unlike the first cut of this screen. A streak is consecutive
/// *days* with a brew, and in a workplace kitchen it therefore reads `0 d` every
/// Monday morning — the run broken by a weekend nobody was in. A number whose
/// normal value is a lie about the kitchen is worth less than the eighteen
/// pixels it costs, and it is still in `/metrics` for anyone who wants it.
#[inline(never)]
#[allow(
    clippy::large_stack_frames,
    reason = "already its own `#[inline(never)]` composition: the three line \
    buffers (last, week, descale) plus the loop that draws them are its floor \
    rather than something a further split would shrink. Not exercised while \
    this crate lived in `firmware`, which never denied this lint at the \
    library root — only individual heavy call sites did."
)]
fn draw_captions<D>(frame: &mut D, theme: &Theme, l10n: &L10n, area: Rectangle, view: &View)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    // The one thing on the screen that answers "has anyone been here recently",
    // and the only *relative* reading on it — which is exactly why it earns its
    // line beside a ticker that already prints the same brew's clock time.
    //
    // Like every age on this panel it is computed against the render stamp, not
    // against a live clock: the band says "updated HH:MM" precisely so that no
    // reading here has to be fresher than that (DISPLAY.md, refresh policy).
    let mut last = String::<24>::new();
    match last_brew(view) {
        Some((age, approx)) => {
            let _ = last.push_str("last brew ");
            // The aggregate's own flag: a catch-up entry covering a wider
            // interval than one reading, so the age is a ceiling.
            if approx {
                let _ = last.push('~');
            }
            l10n.write_ago(&mut last, age);
        }
        None => {
            let _ = last.push_str("no brew recorded");
        }
    }

    let mut week = String::<24>::new();
    match view.this_week {
        Some(count) => {
            let _ = write!(week, "{count} this week");
        }
        None => {
            let _ = write!(week, "{ABSENT} this week");
        }
    }

    // Cups since the last descale, which is only knowable once the maintenance
    // counter has been *seen to move*: before that there is no baseline to
    // measure from, and a number would be an invention.
    let mut descale = String::<32>::new();
    match view.since_descale {
        Some(cups) => {
            l10n.write_grouped(&mut descale, i64::from(cups));
            let _ = descale.push_str(" since descale");
        }
        None => {
            let _ = descale.push_str("descale unknown");
        }
    }

    for (index, line) in [last.as_str(), week.as_str(), descale.as_str()]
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
            Tone::Ink,
        );
    }
}

/// How long ago the newest *coffee* in the ticker was, and whether that age is
/// a ceiling rather than a reading.
///
/// Care events are skipped: a descale is not a coffee, and "last brew 4 min ago"
/// pointing at somebody emptying the grounds tray would be wrong in the one
/// direction this screen cannot afford. Entries the clock could not date are
/// skipped for the same reason — there is no age to compute from them.
fn last_brew(view: &View) -> Option<(u64, bool)> {
    let now = view.band.now_unix?;
    view.ticker
        .iter()
        .flatten()
        .filter(|entry| entry.code < CARE_CODE_BASE)
        .find_map(|entry| {
            let at = entry.at_unix?;
            Some(((now - at).max(0) as u64, entry.approx))
        })
}

/// The hairline between the two columns, engraved: a [`Tone::Ink`] column with
/// a [`Tone::Faint`] one down its right-hand side.
///
/// [`Rule`]'s trick stood on end, and for [`Rule`]'s reason — the light row
/// reads as a highlight beside a groove, which is a weight a single hairline
/// cannot reach on a panel with no anti-aliasing. The light column is the only
/// thing that changes here between the two depths: in black & white it is paper
/// and the divider is exactly the 1px line it has always been.
#[inline(never)]
fn draw_divider<D>(frame: &mut D, body: Rectangle)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let x = body.top_left.x + LEFT_W + GUTTER / 2;
    let height = body.size.height.saturating_sub(8);
    engrave(frame, Point::new(x, body.top_left.y + 4), height);
}

/// One engraved vertical hairline: `height` pixels of ink at `at`, and the same
/// again in [`Tone::Faint`] one pixel to its right.
///
/// Shared with [`crate::status`], which draws the same divider between the same
/// two columns — see [`draw_divider`] for why it is two columns and not one.
#[inline(never)]
pub(crate) fn engrave<D>(frame: &mut D, at: Point, height: u32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    for (dx, tone) in [(0, Tone::Ink), (1, Tone::Faint)] {
        let _ = Rectangle::new(at + Point::new(dx, 0), Size::new(1, height))
            .into_styled(PrimitiveStyle::with_fill(tone.color()))
            .draw(frame);
    }
}

// -- right column, top: the week ---------------------------------------------

/// The week by weekday: what each one averages over the days actually recorded,
/// today's own column live in it, underlined.
///
/// The section names itself after what it is holding. Until every weekday has
/// been sampled [`TYPICAL_SAMPLES`] times it is "WEEKDAYS SO FAR" and the
/// caption counts days; after that it is the typical week and the caption says
/// what it averages over — with "+ today" on the end whenever the underlined
/// column is today's actual rather than its average, because seven columns under
/// the word *average* had better disclose the one that is not. Neither wording is
/// ever a claim the columns cannot carry, and the columns themselves never invent
/// one: a weekday with no day behind it is a hollow box, not a zero-height bar.
#[inline(never)]
#[allow(
    clippy::large_stack_frames,
    reason = "already split to its own `#[inline(never)]` section: the frame is \
    the label and basis strings, the seven-cell projection, and the \
    weekday-initials loop's own points and rectangles, which is this \
    section's floor rather than something a further split would shrink. Not \
    exercised while this crate lived in `firmware`, which never denied this \
    lint at the library root — only individual heavy call sites did."
)]
fn draw_week<D>(frame: &mut D, theme: &Theme, l10n: &L10n, area: Rectangle, view: &View)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let typical = is_typical(view);
    let days = recorded_days(view);

    epd_ui::text(
        frame,
        theme.label,
        if typical {
            "TYPICAL WEEK"
        } else {
            "WEEKDAYS SO FAR"
        },
        Point::new(area.top_left.x, area.top_left.y + SECTION_LABEL_DY),
        HorizontalAlignment::Left,
        Tone::Ink,
    );

    // `day` against `days` by CLDR's cardinal rule rather than by an `if`,
    // which is what used to render the first typical week as "avg of 1 days".
    let mut basis = String::<32>::new();
    let unit = l10n.days_unit(u32::from(days));
    if typical {
        let _ = write!(basis, "avg of {days} {unit}");
    } else {
        let _ = write!(basis, "{days} {unit} so far");
    }
    // The disclosure the live column owes this header: six averages and one
    // actual are not "avg of N days", and the underline alone says *which*
    // column is today without saying that it is measured differently. Eight
    // characters, and at the widest wording the row can reach ("999 days so far
    // + today") that is 140 px beside a 110 px label in a 300 px column — so it
    // never has to compete with the label for room.
    if today_column(view).is_some() {
        let _ = basis.push_str(" + today");
    }
    epd_ui::text(
        frame,
        theme.label,
        basis.as_str(),
        Point::new(layout::right(area), area.top_left.y + SECTION_LABEL_DY),
        HorizontalAlignment::Right,
        Tone::Ink,
    );

    let cells = week_cells(view);

    let base = Point::new(area.top_left.x + WEEK_INSET, area.top_left.y + WEEK_BASE_DY);
    row_axis(frame, base, WEEK_BARS, cells.len());
    draw_cells(frame, &cells, WEEK_BARS, base);

    let pitch = WEEK_BARS.width + WEEK_BARS.gap;
    for (index, initial) in time::WEEKDAY_INITIALS.into_iter().enumerate() {
        epd_ui::text(
            frame,
            theme.label,
            initial,
            Point::new(
                base.x + i32::try_from(index).unwrap_or(0) * pitch + WEEK_BARS.width / 2,
                base.y + WEEK_BARS.caption_dy,
            ),
            HorizontalAlignment::Center,
            Tone::Ink,
        );
    }

    if let Some(day) = view.weekday {
        let x = base.x + i32::try_from(day).unwrap_or(0) * pitch;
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

/// Which column of the week row is today's *own* count rather than an average,
/// and what that count is.
///
/// Both halves have to be there. Without [`View::weekday`] there is no clock and
/// therefore no column to be today, and without [`View::today`] there is no
/// count worth drawing — that `None` is the same "nothing can vouch for a
/// number" the card prints as `-`, and a row is better off showing the weekday's
/// history than showing an absence twice.
///
/// Read twice: [`week_cells`] puts the count in the column, and [`draw_week`]'s
/// header says that one column is not an average.
fn today_column(view: &View) -> Option<(usize, u16)> {
    let day = view.weekday?;
    let today = view.today?;
    (day < 7).then_some((day, today))
}

/// The row's seven marks: each weekday's average, with today's slot replaced by
/// today itself.
///
/// Today is deliberately left out of the averages behind this row
/// ([`coffee_core::history::Detail::weekday_profile`] excludes it, so a Friday
/// morning cannot make "a typical Friday" sag all morning and climb all
/// afternoon) — and the cost of that used to land on the one column a reader
/// looks at first: the underlined slot held six past Fridays' arithmetic and did
/// not move once between breakfast and going-home time, on the screen whose
/// entire left column is about *today*. So the underlined column is today's live
/// count, an actual standing beside six averages, which is the comparison
/// somebody at the machine is making anyway.
///
/// **One scale, and today is in it.** [`draw_cells`] normalises every mark
/// against the largest count it was handed, so putting today's count in the
/// array is also what puts it in the maximum: a record day takes the ceiling and
/// the averages shrink against it, rather than today clipping at the top
/// gridline and lying about how much of a record it was. The row's two Faint
/// hairlines ([`row_axis`]) stay peak and half-peak of whatever that tallest
/// mark is, which is the same rule the hour row is read under.
///
/// The count carries the same caveat it carries in the card: with unwatched
/// hours behind it, it is a lower bound. That is hedged once, in the card's
/// caption ([`today_caption`]), and not again here — no bar can say "at least".
///
/// A live zero is not an absence either: it is `Cell::Count(0)`'s flat stub,
/// "observed, and nobody has brewed yet", which is exactly true at eight in the
/// morning.
///
/// **The column gets no mark of its own.** An actual standing among averages is
/// a difference worth disclosing, and there were two tempting ways to draw it —
/// a lighter fill, or a fifth shape — and both are refused on this screen's own
/// rules: a Faint or Muted bar would put a grey inside the data, and a level the
/// 1-bit face cannot show would make today's column *vanish* on every fast
/// refresh, while a new shape would cost the four-mark vocabulary the two rows
/// share for the sake of a distinction only one of them has. What discloses it
/// instead is the 3 px underline that has meant "today" here since the row was
/// drawn, plus the header saying "+ today" in words ([`draw_week`]) — a mark for
/// *where* and type for *what*, which is the division of labour the rest of the
/// screen is built on.
fn week_cells(view: &View) -> [Cell; 7] {
    let mut cells = [Cell::Gap; 7];
    for (cell, stat) in cells.iter_mut().zip(&view.weekdays) {
        // `None` is "no day of this weekday has ever been recorded", which is a
        // gap and not a quiet weekday — the aggregate is careful to hand out the
        // difference and the screen is careful to keep it.
        if let Some(average) = stat.average() {
            *cell = Cell::Count(average);
        }
    }

    if let Some((day, today)) = today_column(view)
        && let Some(cell) = cells.get_mut(day)
    {
        *cell = Cell::Count(today);
    }
    cells
}

/// The week row's stand-in on a board that has not completed a day yet.
///
/// What goes here is the machine's own lifetime counter, because it is the only
/// number on this screen that is fully true ten minutes after a kitchen
/// installation: it arrives on the first accepted BLE refresh, where every
/// breakdown around it needs a midnight to close before it means anything. A
/// panel that spent its first day showing seven empty columns would be a panel
/// nobody trusted on the second.
///
/// The note under it is what turns an absence into a plan — the screen saying
/// what it is doing rather than looking like it has failed to do it.
#[inline(never)]
fn draw_first_day<D>(frame: &mut D, theme: &Theme, l10n: &L10n, area: Rectangle, view: &View)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let (panel, note) = layout::take_top(area, FIRST_DAY_PANEL_H);

    let mut value = String::<16>::new();
    match view.machine_total {
        Some(total) => l10n.write_grouped(&mut value, i64::from(total)),
        None => {
            let _ = value.push_str(ABSENT);
        }
    }

    // Compact, i.e. the metric face rather than the title one: this figure
    // shares a screen with the TODAY card's number and should stand beside it,
    // not over it.
    HeroPanel::new(value.as_str())
        .compact()
        .with_label("MACHINE COUNTER")
        .with_caption(match view.machine_total {
            Some(_) => "cups on the machine's own counter",
            // Not an error: every board is in this state until the first
            // session lands, and the band above already says whether one has.
            None => "no counter read yet",
        })
        .draw(frame, theme, panel);

    epd_ui::text(
        frame,
        theme.caption,
        if view.band.now_unix.is_none() {
            "days begin when the clock lands"
        } else {
            "this kitchen's own history starts today"
        },
        Point::new(layout::centre_x(note), note.top_left.y + FIRST_DAY_NOTE_DY),
        HorizontalAlignment::Center,
        Tone::Ink,
    );
}

// -- right column, bottom: today by hour -------------------------------------

/// Today, hour by local hour: solid bars for what was counted, flat stubs for
/// observed-and-empty hours, hollow boxes for hours nobody watched, and nothing
/// at all for hours that have not happened.
///
/// Real from the board's first hour, which is what makes it the section the
/// hour-zero screen keeps rather than replaces.
#[inline(never)]
#[allow(
    clippy::large_stack_frames,
    reason = "already its own `#[inline(never)]` composition: the busiest-hour \
    caption buffer plus the row axis, the cell loop and the tick-label loop's \
    own points are its floor rather than something a further split would \
    shrink. Not exercised while this crate lived in `firmware`, which never \
    denied this lint at the library root — only individual heavy call sites \
    did."
)]
fn draw_hours<D>(frame: &mut D, theme: &Theme, l10n: &L10n, area: Rectangle, view: &View)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    epd_ui::text(
        frame,
        theme.label,
        "TODAY BY HOUR",
        Point::new(area.top_left.x, area.top_left.y + SECTION_LABEL_DY),
        HorizontalAlignment::Left,
        Tone::Ink,
    );

    // The row's own summary, and deliberately today's rather than the typical
    // week's: the millilitres this day was measured to have poured and the
    // busiest hour that actually happened, above the bars they happened in, both
    // true from the first coffee of the morning.
    //
    // This is where today's volume lives rather than under the TODAY card,
    // which is where it belongs and has no room for it: the card's caption slot
    // is 148 px wide and already spends most of it saying how much of today was
    // observed. The section titled TODAY BY HOUR is the same day by another
    // reading, its right-hand end is this screen's established place for a
    // secondary figure about it, and the two figures share the separator the
    // busiest-hour caption was already built out of.
    let mut summary = String::<32>::new();
    // Only when something measured some: a zero is honest (nothing today was
    // watched from grind to cup) but it is not information, and beside a bar row
    // that is *counting* brews it would read as a machine that poured nothing.
    if let Some(volume) = view.volume_today_ml.filter(|&ml| ml > 0) {
        l10n.write_grouped(&mut summary, i64::from(volume));
        let _ = summary.push_str("ml");
    }
    if let Some((hour, count)) = busiest_hour(view) {
        if !summary.is_empty() {
            let _ = summary.push_str(" \u{b7} ");
        }
        let _ = write!(summary, "busiest {hour} h \u{b7} {count}");
    }
    if !summary.is_empty() {
        epd_ui::text(
            frame,
            theme.label,
            summary.as_str(),
            Point::new(layout::right(area), area.top_left.y + SECTION_LABEL_DY),
            HorizontalAlignment::Right,
            Tone::Ink,
        );
    }

    let base = Point::new(area.top_left.x + HOURS_INSET, area.top_left.y + HOURS_BASE_DY);
    // The axis is what gives the row its rhythm, which is what lets an hour
    // draw *nothing* and still be countable.
    row_axis(frame, base, HOUR_BARS, view.hours.len());

    if view.band.now_unix.is_some() {
        draw_cells(frame, &view.hours, HOUR_BARS, base);
    } else {
        // Without a clock there is no hour to put anything *in*. Drawing the
        // cells anyway would put twenty-four hollow boxes on the glass, which
        // says "nobody was watching any of today" — and the board has no idea
        // whether that is true. The axis stays, so the section still reads as a
        // day waiting to be filled rather than as a missing chart.
        epd_ui::text(
            frame,
            theme.caption,
            "waiting for the clock",
            Point::new(layout::centre_x(area), base.y - HOUR_BARS.max_height / 2),
            HorizontalAlignment::Center,
            Tone::Ink,
        );
    }

    let pitch = HOUR_BARS.width + HOUR_BARS.gap;
    for (tick, caption) in HOUR_TICKS.into_iter().zip(HOUR_TICK_LABELS) {
        epd_ui::text(
            frame,
            theme.label,
            caption,
            Point::new(
                base.x + i32::try_from(tick).unwrap_or(0) * pitch + HOUR_BARS.width / 2,
                base.y + HOUR_BARS.caption_dy,
            ),
            HorizontalAlignment::Center,
            Tone::Ink,
        );
    }
}

/// The local hour of today with the most brews in it, and how many.
///
/// Earliest wins a tie, matching
/// [`Detail::peak_hour`](coffee_core::history::Detail::peak_hour): a rush is
/// better described by when it started than by when it last equalled itself.
fn busiest_hour(view: &View) -> Option<(usize, u16)> {
    let mut best: Option<(usize, u16)> = None;
    for (hour, cell) in view.hours.iter().enumerate() {
        if let Cell::Count(count) = *cell
            && count > 0
            && best.is_none_or(|(_, peak)| count > peak)
        {
            best = Some((hour, count));
        }
    }
    best
}

// -- the shared bar row ------------------------------------------------------

/// The two gridlines a row is read against and the rule it stands on, spanning
/// exactly its slots.
///
/// Drawn by the caller rather than by [`draw_cells`] because a row can want its
/// axis without its cells — see the clockless hour row.
///
/// # The gridlines
///
/// [`Tone::Faint`] hairlines at the row's ceiling and at half of it, i.e. at the
/// peak of the row and at half the peak, since the marks are scaled against
/// their own largest count. They are the row's only scale — there is no room
/// for a printed one — and they cost nothing when they are not wanted: Faint is
/// paper in black & white, so the 1-bit panel draws the same bars on the same
/// rule it always did.
///
/// A tint rather than a plate on purpose. A [`Tone::Faint`] *field* behind the
/// slots was the first cut and it reads as data from across the room: a
/// full-height grey rectangle behind an hour that has not happened yet is a
/// shape the eye takes for a bar before it takes it for a background. A
/// hairline cannot be mistaken for a column.
#[inline(never)]
fn row_axis<D>(frame: &mut D, base: Point, bars: BarGeometry, slots: usize)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let span = i32::try_from(slots).unwrap_or(0) * (bars.width + bars.gap) - bars.gap;

    for dy in [bars.max_height, bars.max_height / 2] {
        let _ = Rectangle::new(
            Point::new(base.x, base.y - dy),
            Size::new(u32::try_from(span).unwrap_or(0), 1),
        )
        .into_styled(PrimitiveStyle::with_fill(Tone::Faint.color()))
        .draw(frame);
    }

    Rule::new(base.x, base.x + span, base.y).draw(frame);
}

/// One row of the four-mark vocabulary this module's docs set out.
///
/// Heights are relative to the row's own largest count, like [`BarChart`]'s: an
/// absolute scale would need a printed axis the panel has no room for, and the
/// shape of the series is what a glance from a meter away reads anyway. The
/// figure that *is* absolute lives beside the row as text.
///
/// [`BarChart`]: epd_ui::BarChart
#[inline(never)]
fn draw_cells<D>(frame: &mut D, cells: &[Cell], bars: BarGeometry, base: Point)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let pitch = bars.width + bars.gap;
    let peak = peak(cells);

    for (index, cell) in cells.iter().enumerate() {
        let x = base.x + i32::try_from(index).unwrap_or(0) * pitch;
        match *cell {
            Cell::Future => {}
            Cell::Gap => cell_mark(frame, x, base.y, bars.width, GAP_H, false),
            Cell::Count(0) => cell_mark(frame, x, base.y, bars.width, ZERO_H, true),
            Cell::Count(count) => {
                // `peak` is at least `count` here, so the only way the division
                // could go wrong is a row whose every count is zero — which the
                // arm above has already taken.
                let height = (i32::from(count) * bars.max_height / i32::from(peak.max(1)))
                    .max(bars.stub_height);
                cell_mark(frame, x, base.y, bars.width, height, true);
            }
        }
    }
}

/// The count a row is drawn against: its own largest, and zero for a row that
/// counted nothing.
///
/// Its own function because the week row's most interesting property is a
/// property of *this* number — today's live column is in the array
/// ([`week_cells`]), so it is in here, so a record day sets the ceiling instead
/// of clipping against it. Worth being able to assert rather than to reason
/// about.
fn peak(cells: &[Cell]) -> u16 {
    cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Count(count) => Some(*count),
            _ => None,
        })
        .max()
        .unwrap_or(0)
}

/// One slot's mark: `solid` fills it, otherwise it is a 1px outline.
///
/// The two shapes are the whole gap-versus-zero distinction, so they are drawn
/// through one function to keep them exactly the same width and to keep both
/// standing on the same axis row.
#[inline(never)]
fn cell_mark<D>(frame: &mut D, x: i32, base: i32, width: i32, height: i32, solid: bool)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let style = if solid {
        PrimitiveStyle::with_fill(Tone::Ink.color())
    } else {
        PrimitiveStyle::with_stroke(Tone::Ink.color(), 1)
    };
    let _ = Rectangle::new(
        Point::new(x, base - height),
        Size::new(
            u32::try_from(width).unwrap_or(0),
            u32::try_from(height).unwrap_or(0),
        ),
    )
    .into_styled(style)
    .draw(frame);
}

// -- footer ------------------------------------------------------------------

/// The ticker line, the alert strip and the lifetime figure, on paper under a
/// rule.
///
/// **On paper, not on a tray.** The strip below the rule was a [`Tone::Faint`]
/// plate for one release, and the argument for it was the one the gridlines'
/// argument is a version of ([`row_axis`]): nothing down here is drawn to scale,
/// so a tinted ground could not be mistaken for a reading, and the solid
/// [`Badge`]s would gain contrast by standing on a shelf instead of floating on
/// paper. The first half of that held. The second was backwards — a solid Badge
/// is Ink filled with Paper letters, so paper *around* it is the contrast, and a
/// tint only narrows the step from its outside to its inside — and the whole of
/// it lost on the glass: 54 px of Faint is by far the largest grey the screen
/// ever had, the panel's Faint sits far closer to its white than to its black,
/// and a caption-sized ticker line of Ink on it reads smudged from the far side
/// of a kitchen. That is [`epd_ui`]'s no-mid-tone-under-type rule arriving at a
/// background it was not written about, and this module's own rule is the same
/// one: the greys are for what is seen, and every word down here is read.
///
/// So the [`Rule`] is the whole separator, exactly as it is between the two
/// halves of the body, and the footer is the same paper as everything above it.
/// It also makes the fold freer than it was: Faint is paper in black & white, so
/// the 1-bit face never had a tray at all, and the tray was the biggest thing the
/// two depths did not share. Now the only greys left on this screen are hairlines,
/// a lip and two shadows — and neither face has anything under its type.
#[inline(never)]
fn draw_footer<D>(frame: &mut D, theme: &Theme, l10n: &L10n, area: Rectangle, view: &View)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    Rule::across(area, area.top_left.y).draw(frame);
    draw_ticker(frame, theme, l10n, area, view);
    let reserved = draw_lifetime(frame, theme, l10n, area, view);
    draw_alerts(frame, theme, area, view, reserved);
}

/// The last few events, newest first, as much of them as fits on one line.
///
/// Measured rather than counted: the faces are proportional, so the line is
/// grown one entry at a time and the last one that would overflow is rolled
/// back. Truncating mid-entry would leave half a product name on the glass for
/// twenty minutes.
#[inline(never)]
fn draw_ticker<D>(frame: &mut D, theme: &Theme, l10n: &L10n, area: Rectangle, view: &View)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let width = i32::try_from(area.size.width).unwrap_or(0);
    let mut line = String::<160>::new();

    for entry in view.ticker.iter().flatten() {
        let mut piece = String::<TICKER_ENTRY_LEN>::new();
        if !line.is_empty() {
            let _ = piece.push_str(" \u{b7} ");
        }
        write_entry(&mut piece, l10n, entry);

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

/// The machine's lifetime counter, right-aligned on the badges' row.
///
/// Returns how much of that row's right-hand end it took, gap included, so the
/// badges beside it can stop before they reach it.
///
/// It is here rather than in the body because of what it is: a number that is
/// always true, never urgent, and never changes by more than a handful between
/// two refreshes. That is exactly the wrong shape for the middle of the screen
/// and exactly the right shape for the strip along the bottom, which is empty
/// most of the time anyway — the alert badges it shares a row with only exist
/// while something is actually wrong.
#[inline(never)]
fn draw_lifetime<D>(frame: &mut D, theme: &Theme, l10n: &L10n, area: Rectangle, view: &View) -> i32
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    // No `-` fallback: an absent lifetime counter is not a fact worth a line at
    // the bottom of the screen, and the band already says there is no machine.
    let Some(total) = view.machine_total else {
        return 0;
    };

    let mut line = String::<24>::new();
    let _ = line.push_str("lifetime ");
    l10n.write_grouped(&mut line, i64::from(total));

    epd_ui::text(
        frame,
        theme.caption,
        line.as_str(),
        Point::new(layout::right(area), area.top_left.y + LIFETIME_DY),
        HorizontalAlignment::Right,
        Tone::Ink,
    );
    epd_ui::text_width(theme.caption, line.as_str()) + BADGE_GAP
}

/// One ticker entry: `~14:32 Espresso 45ml 4 beans ×2`.
///
/// The tilde is the aggregate's own `approx` flag — a catch-up entry covering a
/// wider interval than one reading — and `--:--` is an entry the clock could
/// not date, which is the same shape the status bar's stamp degrades to. The
/// volume and the bean count only ever follow a live-watched brew
/// ([`TickerEntry::volume_ml`], [`TickerEntry::strength`]), so a synthetic or
/// care entry never grows either.
fn write_entry(out: &mut String<TICKER_ENTRY_LEN>, l10n: &L10n, entry: &TickerEntry) {
    if entry.approx {
        let _ = out.push('~');
    }
    match entry.at_unix {
        Some(unix) => {
            l10n.write_clock_hhmm(out, unix);
        }
        None => {
            let _ = out.push_str("--:--");
        }
    }
    let _ = out.push(' ');
    write_entry_name(out, entry.code);

    // A live-watched brew's own measurement, never a synthetic or care
    // entry's. Appended to the name rather than measured separately: the
    // outer loop in `draw_ticker` only ever fits or drops a whole entry, so
    // "name + volume" is one atomic unit exactly the way "name + ×N" already
    // was, and a name too long to share a line with its own volume is a name
    // too long for this entry at all.
    if let Some(volume_ml) = entry.volume_ml {
        let _ = write!(out, " {volume_ml}ml");
    }

    // The grounds behind that volume, summed across the brew's shots (see
    // [`crate::strength`] for the notation and why it is a word). Part of the
    // same atomic unit as the name and the volume, for the reason above.
    if let Some(half_beans) = entry.strength().filter(|&half_beans| half_beans > 0) {
        let _ = out.push(' ');
        strength::write_beans(out, half_beans);
    }

    // U+00D7, inside Latin-1 and therefore in every `_tf` cut (see [`ABSENT`]).
    if entry.delta > 1 {
        let _ = write!(out, " \u{d7}{}", entry.delta);
    }
}

/// What to call the movement: a product, a maintenance operation, or the code
/// itself when neither table has it.
///
/// Split out of [`write_entry`] rather than inlined into it because of what
/// `MAINTENANCE_KINDS.get` costs a frame: the table is six `&str`, which is 96
/// bytes of it on a 64-bit host, and [`write_entry`] was over this crate's
/// `large_stack_frames` ceiling with the bean count added beside it. Its own
/// frame, and its own `#[inline(never)]`, in the discipline the module docs
/// describe.
#[inline(never)]
fn write_entry_name(out: &mut String<TICKER_ENTRY_LEN>, code: u8) {
    if code >= CARE_CODE_BASE {
        match MAINTENANCE_KINDS.get(usize::from(code - CARE_CODE_BASE)) {
            Some(kind) => {
                let _ = out.push_str(label::spoken(kind).as_str());
            }
            None => {
                let _ = write!(out, "care {code:#04x}");
            }
        }
    } else {
        match product_name_ef562(code) {
            Some(name) => {
                let _ = out.push_str(name);
            }
            None => {
                let _ = write!(out, "product {code:#04x}");
            }
        }
    }
}

/// Solid badges for the alerts that are live *and* have held across two polls.
///
/// The strip is empty whenever no machine is in range — [`View::alerts`] is
/// forced to zero there — because an alert is a statement about right now.
#[inline(never)]
fn draw_alerts<D>(frame: &mut D, theme: &Theme, area: Rectangle, view: &View, reserved: i32)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let limit = layout::right(area) - reserved;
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

/// The wording and the arithmetic this screen composes, checked without a
/// framebuffer.
///
/// Only the parts that are a *decision* rather than a drawing: which string a
/// card's caption arm produces, and which count each column of the week row
/// stands for. Whether the pixels land where the constants say they do is what
/// `coffee-preview`'s render suite and the gallery are for — see that crate's
/// docs for why the drawing tests live there and not here.
///
/// Behind the `fixtures` feature because that is where a coherent [`View`] comes
/// from: every case below is one field moved on a fixture, which is both shorter
/// than a twelve-field literal and the same view the pictures were looked at.
#[cfg(all(test, feature = "fixtures"))]
mod tests {
    use coffee_core::history::WeekdayStat;

    use super::*;
    use crate::fixtures;

    /// The figure is the count. No tilde, whatever the coverage.
    ///
    /// The `~` was there for a release and read as decoration at 40 px (see
    /// [`today_metric`]); this is the regression test for the character coming
    /// back, which is the sort of thing a well-meaning "restore the honesty
    /// marker" patch does.
    #[test]
    fn the_today_figure_is_the_count_and_nothing_else() {
        let mut view = fixtures::dashboard_busy();
        assert!(view.gap_hours > 0, "the fixture stopped having a hole in it");
        assert_eq!(today_metric(&view).as_str(), "31");

        view.gap_hours = 0;
        assert_eq!(today_metric(&view).as_str(), "31");

        // A day nothing can vouch for is still a dash, and a watched, empty one
        // is still a zero: the two absent-looking states stay different.
        view.today = None;
        assert_eq!(today_metric(&view).as_str(), ABSENT);
        view.today = Some(0);
        assert_eq!(today_metric(&view).as_str(), "0");
    }

    /// The caption names the hours that are missing, not the ones that are not.
    #[test]
    fn the_today_caption_names_what_it_missed() {
        let mut view = fixtures::dashboard_busy();
        assert_eq!(today_caption(&view).as_str(), "2 h missed");

        // The wording must not depend on how much of the day *was* watched —
        // that figure is exactly what the caption stopped asking the reader to
        // subtract against.
        view.observed_hours = 1;
        assert_eq!(today_caption(&view).as_str(), "2 h missed");

        view.gap_hours = 0;
        view.observed_hours = 17;
        assert_eq!(today_caption(&view).as_str(), "brews today");

        // The longest it can get, against the buffer it is composed in.
        view.gap_hours = 24;
        assert_eq!(today_caption(&view).as_str(), "24 h missed");

        view.today = None;
        assert_eq!(today_caption(&view).as_str(), "nothing recorded yet");
        view.band.now_unix = None;
        assert_eq!(today_caption(&view).as_str(), "no clock yet");
    }

    /// Today's column is today's own count; the other six are averages.
    #[test]
    fn todays_column_is_todays_own_count() {
        let view = fixtures::dashboard_busy();
        let friday = view.weekday.expect("the fixture's weekday");
        let cells = week_cells(&view);

        assert_eq!(cells[friday], Cell::Count(31));
        for (day, cell) in cells.iter().enumerate() {
            if day == friday {
                continue;
            }
            assert_eq!(
                *cell,
                Cell::Count(view.weekdays[day].average().expect("a sampled weekday")),
                "column {day} stopped being its average"
            );
        }
    }

    /// A record day sets the row's scale rather than clipping against it.
    ///
    /// The whole reason today's count goes into the array [`draw_cells`]
    /// normalises: at 31 against a typical Friday's 23 the row's peak has to be
    /// today, or today's bar would be drawn taller than the ceiling and quietly
    /// truncated to it.
    #[test]
    fn a_record_today_takes_the_rows_ceiling() {
        let mut without = fixtures::dashboard_busy();
        without.today = None;
        let averages = peak(&week_cells(&without));

        let mut view = fixtures::dashboard_busy();
        assert!(
            view.today.expect("the fixture's count") > averages,
            "the busy fixture is no longer a record day, so this asserts nothing"
        );
        assert_eq!(peak(&week_cells(&view)), 31);

        // And a quiet day does not: the tallest average still owns the scale, so
        // the six columns behind today keep their heights.
        view.today = Some(9);
        assert_eq!(peak(&week_cells(&view)), averages);
    }

    /// Without a count or without a clock, the column falls back to the weekday
    /// it belongs to.
    #[test]
    fn a_column_with_no_live_count_stays_an_average() {
        let mut view = fixtures::dashboard_busy();
        let friday = view.weekday.expect("the fixture's weekday");
        let average = view.weekdays[friday]
            .average()
            .expect("the fixture's Fridays");

        view.today = None;
        assert_eq!(today_column(&view), None);
        assert_eq!(week_cells(&view)[friday], Cell::Count(average));

        // No clock: no column is today, so the row is seven averages and the
        // header has nothing to disclose.
        let mut view = fixtures::dashboard_busy();
        view.weekday = None;
        assert_eq!(today_column(&view), None);
        assert_eq!(week_cells(&view)[friday], Cell::Count(average));

        // And a weekday index the array cannot hold changes nothing rather than
        // panicking — the one way a bad projection of the clock could take the
        // panel down.
        view.weekday = Some(9);
        assert_eq!(today_column(&view), None);
        for (day, cell) in week_cells(&view).into_iter().enumerate() {
            assert_eq!(
                cell,
                Cell::Count(view.weekdays[day].average().expect("a sampled weekday")),
                "column {day} is not its own average"
            );
        }
    }

    /// A weekday nothing is known about still draws today, and only today.
    ///
    /// The first-week case: the aggregate has no Friday to average, so the
    /// column would be a hollow "nobody was watching" box — which would be a
    /// lie about a day the board is watching right now.
    #[test]
    fn today_fills_a_column_with_no_history_behind_it() {
        let mut view = fixtures::dashboard_busy();
        let friday = view.weekday.expect("the fixture's weekday");
        view.weekdays[friday] = WeekdayStat::default();
        assert_eq!(week_cells(&view)[friday], Cell::Count(31));

        // Without a count it is a hollow box again, which is the honest mark for
        // a weekday nothing at all is known about.
        view.today = None;
        assert_eq!(week_cells(&view)[friday], Cell::Gap);
    }

    /// The no-gap fixture really is the picture the caption arm needs.
    #[test]
    fn the_watched_day_fixture_has_no_hole_in_it() {
        let view = fixtures::dashboard_watched_day();
        assert_eq!(view.gap_hours, 0);
        assert_eq!(today_caption(&view).as_str(), "brews today");
        assert!(
            !view.hours.contains(&Cell::Gap),
            "an hour row with a gap in it under a caption that says there is none"
        );

        // Its hours add up to the count the card prints, which is also the
        // height of its column on the week row.
        let counted: u16 = view
            .hours
            .iter()
            .map(|cell| match cell {
                Cell::Count(count) => *count,
                _ => 0,
            })
            .sum();
        assert_eq!(Some(counted), view.today);

        // Below its own average, which is the other half of the shared scale.
        let friday = view.weekday.expect("the fixture's weekday");
        assert!(view.today < view.weekdays[friday].average());
    }
}
