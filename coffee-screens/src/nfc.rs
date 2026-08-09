//! The card reader's screen: what the PN532 last saw, and what it made of it.
//!
//! [`super::dashboard`]'s and [`super::status`]'s third sibling, and the first
//! one whose subject is *outside* the board. The dashboard is a picture of
//! what the machine did and the status screen is the board's own answer
//! sheet; this is a bench instrument. Somebody is standing at it with a
//! handful of cards, and the question is "what does the hardware see when I
//! put this one on it".
//!
//! Nothing here reads a lock, awaits anything or decides when to refresh. It is
//! handed an [`NfcView`] — the reader's whole published record
//! ([`coffee_core::reader::State`]), copied — and paints it, under the same
//! band every other screen wears ([`band`](super::band)).
//!
//! # Two presentations, one screen
//!
//! The hero at the top is the only thing that changes between them:
//!
//! - **A card was just presented**
//!   ([`State::holding`](coffee_core::reader::State::holding)): the hero is
//!   the identifier, as large as it goes.
//! - **Otherwise**: the hero is the reader itself — its firmware version, or
//!   the honest fact that it never answered.
//!
//! Everything below the hero is the *record* and does not revert when the hold
//! expires: the badges, the anticollision numbers and the recently-seen list
//! all still describe the last card. The screen stops shouting about it; it does
//! not forget it. That is what makes the tag-hold a content change rather than
//! a screen change, and why nothing here has to be undone.
//!
//! # A guess is drawn as a guess
//!
//! The chip family comes from `nfc_cards::fingerprint::identify`, which follows
//! NXP's AN10833 — and AN10833 is explicit that several of its own answers name
//! a *set* of chips that anticollision cannot separate, Ultralight/Ultralight
//! C/NTAG being the famous one. [`Scan::certain`] carries that bit, and this
//! screen spends a badge suffix and a caption line on it rather than letting
//! the panel state a chip name it cannot stand behind. The same rule
//! docs/archive/STATS.md sets for coffee — a gap is not a zero — applied to hardware.
//!
//! # Stack discipline
//!
//! One `#[inline(never)]` function per section, as [`epd_ui`]'s docs require of
//! callers and for the reason [`super::status`] gives.

use core::fmt::Write as _;

use coffee_core::reader::{Health, Scan, Seen};
use coffee_l10n::L10n;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{PrimitiveStyle, Rectangle};
use epd_ui::{Badge, HeroPanel, HorizontalAlignment, ListRow, Theme, Tone, ToneColor, layout};
use heapless::String;

use crate::band;
use crate::view::NfcView;

// -- geometry ----------------------------------------------------------------
//
// Read off the same 480x280 the other two screens are, with the same margins,
// gutter and section heading — a reader who has learnt one of these screens has
// learnt the furniture of all three. What is new is the shape: a full-width
// hero over two columns, rather than two columns all the way up. The hero is
// full width because it holds up to ten bytes of hex at the metric face, and
// a column cannot.

/// Inset from the glass to the content, matching [`super::status`]'s.
const MARGIN_X: i32 = 10;
/// Inset under the band and above the bottom edge.
const MARGIN_Y: i32 = 6;
/// Gap between the two columns; the divider hairline runs down its middle.
const GUTTER: i32 = 12;

/// Height a section heading takes off the top of its column.
const SECTION_H: i32 = 18;
/// Baseline of a section's small-caps label, below the section's top.
const SECTION_LABEL_DY: i32 = 11;

/// Height of the hero strip across the top of the body.
const HERO_H: i32 = 84;
/// Height of the badge strip under it.
const BADGE_H: i32 = 22;

/// Pitch between two caption lines in the right column.
const CAPTION_PITCH: i32 = 16;
/// Baseline of the first caption line, below its block's top.
const CAPTION_DY: i32 = 11;

/// What an absent value prints as — an ASCII hyphen, for the Latin-1 reason
/// [`super::dashboard`] documents at length.
const ABSENT: &str = "-";

/// Marks a label the hardware cannot actually confirm. See the module docs.
const GUESS: &str = "?";

/// Paint the whole screen into `frame`.
///
/// Always paints all of it, for the reason [`super::dashboard::draw`] does:
/// the caller's own stamp gate has already decided something moved.
pub fn draw<D>(frame: &mut D, l10n: &L10n, view: &NfcView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let _ = frame.clear(Tone::Paper.color());

    let theme = &epd_ui::SERIF;
    let (top, rest) = layout::take_top(frame.bounding_box(), band::height(theme));
    band::draw(frame, theme, l10n, top, &view.band);

    let body = layout::inset_xy(rest, MARGIN_X, MARGIN_Y);
    let (hero, rest) = layout::take_top(body, HERO_H);
    let (badges, columns) = layout::take_top(rest, BADGE_H);

    draw_hero(frame, theme, l10n, hero, view);
    draw_badges(frame, theme, badges, view);

    let [left, right] = layout::columns::<2>(columns, GUTTER);
    draw_anticollision(frame, theme, l10n, left, view);
    let rest = draw_reader(frame, theme, right, view);
    draw_recent(frame, theme, l10n, rest, view);

    draw_divider(frame, columns);
}

/// A section heading, returning the column below it.
///
/// The same small-caps label the other two screens put over their sections, so
/// all three read as one design rather than as three.
fn heading<D>(frame: &mut D, theme: &Theme, area: Rectangle, label: &str) -> Rectangle
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    epd_ui::text(
        frame,
        theme.label,
        label,
        Point::new(area.top_left.x, area.top_left.y + SECTION_LABEL_DY),
        HorizontalAlignment::Left,
        Tone::Muted,
    );
    layout::take_top(area, SECTION_H).1
}

/// The hairline between the two columns.
#[inline(never)]
fn draw_divider<D>(frame: &mut D, body: Rectangle)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let width = i32::try_from(body.size.width).unwrap_or(0);
    let x = body.top_left.x + (width - GUTTER) / 2 + GUTTER / 2;
    let height = body.size.height.saturating_sub(8);
    let _ = Rectangle::new(Point::new(x, body.top_left.y + 4), Size::new(1, height))
        .into_styled(PrimitiveStyle::with_fill(Tone::Muted.color()))
        .draw(frame);
}

// -- the hero ----------------------------------------------------------------

/// The identifier, or the reader.
///
/// [`HeroPanel::compact`] rather than the title face on purpose: the value here
/// can be ten bytes of spaced hex, which the largest cut would not fit across
/// the panel — and a card screen that clipped the last two bytes of a UID would
/// be worse than useless.
#[inline(never)]
#[allow(
    clippy::large_stack_frames,
    reason = "already its own `#[inline(never)]` composition: the value and \
    caption buffers plus the two `HeroPanel` builder calls (one per branch) \
    are its floor rather than something a further split would shrink. Not \
    exercised while this crate lived in `firmware`, which never denied this \
    lint at the library root — only individual heavy call sites did."
)]
fn draw_hero<D>(frame: &mut D, theme: &Theme, l10n: &L10n, area: Rectangle, view: &NfcView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    // A card is on the reader, or was within the last few seconds.
    if let Some(scan) = view.reader.last
        && view.reader.holding
    {
        let mut value = String::<32>::new();
        let mut caption = String::<40>::new();
        hex_spaced(&mut value, scan.id.as_bytes());
        seen_caption(&mut caption, l10n, view, &scan);
        HeroPanel::new(value.as_str())
            .compact()
            .with_label(scan.family.id_key())
            .with_caption(caption.as_str())
            .draw(frame, theme, area);
        return;
    }

    // Waiting. What is worth saying while waiting is what the *reader* is
    // doing, which is a different question with three honest answers.
    let (word, why) = waiting(view.reader.health);
    HeroPanel::new(word)
        .compact()
        .with_label("CARD READER")
        .with_caption(why)
        .draw(frame, theme, area);
}

/// The hero's word and caption while no card is being held.
///
/// Three states, not two: the panel is up within a second of power-on, long
/// before the chip has answered anything, so "not answered yet" and "answered
/// with silence" have to look different. The third is the good one.
const fn waiting(health: Health) -> (&'static str, &'static str) {
    match health {
        Health::Starting => ("starting", "waking the PN532"),
        Health::Ready { .. } => ("waiting", "present a card to the reader"),
        // Says what it will do next, because it will: the task backs off and
        // tries again, so a reader plugged in later starts working on its own.
        Health::Absent => ("no reader", "the PN532 did not answer \u{b7} retrying"),
    }
}

/// `seen 3 times \u{b7} now`, the hero's caption under a held card.
fn seen_caption(out: &mut String<40>, l10n: &L10n, view: &NfcView, scan: &Scan) {
    // The count comes from the ring rather than from the scan, because that is
    // where it is kept — and the ring's newest entry is always this card.
    let count = view.reader.recent[0].map_or(1, |seen| seen.count);
    match count {
        1 => {
            let _ = out.push_str("first time");
        }
        n => {
            let _ = write!(out, "seen {n} times");
        }
    }
    let _ = out.push_str(" \u{b7} ");
    l10n.write_ago(out, view.age(scan.at));
}

// -- the badges --------------------------------------------------------------

/// Family, then whatever the fingerprint made of the card.
///
/// Both quiet: a badge goes solid when somebody should *act*, and nothing on
/// this screen is ever an alert. What separates them here is the wording, not
/// the weight.
#[inline(never)]
fn draw_badges<D>(frame: &mut D, theme: &Theme, area: Rectangle, view: &NfcView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let Some(scan) = view.reader.last else {
        return;
    };

    let mut label = String::<32>::new();
    match scan.label {
        Some(name) => {
            let _ = label.push_str(name);
            if !scan.certain {
                let _ = label.push_str(GUESS);
            }
        }
        // Nothing claimed. `unrecognised` rather than an empty badge, because
        // "the reader saw a card it could not name" is itself a result.
        None => {
            let _ = label.push_str("unrecognised");
        }
    }

    let family = Badge::new(scan.family.name()).quiet();
    let at = Point::new(area.top_left.x, area.top_left.y);
    let bounds = family.draw(frame, theme, at);

    let kind = Badge::new(label.as_str()).quiet();
    let next = Point::new(layout::right(bounds) + theme.card_gutter, at.y);
    let bounds = kind.draw(frame, theme, next);

    // The disclosure, right where the guess is. AN10833 names sets of chips as
    // often as it names chips, and this is the difference on the glass.
    if !scan.certain && scan.label.is_some() {
        epd_ui::text(
            frame,
            theme.caption,
            "? guessed from ATQA/SAK",
            Point::new(
                layout::right(bounds) + theme.card_gutter,
                at.y + Badge::height(theme) - theme.status_bar_padding_y,
            ),
            HorizontalAlignment::Left,
            Tone::Muted,
        );
    }
}

// -- left column -------------------------------------------------------------

/// The three numbers a reader gets for free while activating a target, plus how
/// long ago it got them.
///
/// Drawn from [`State::last`](coffee_core::reader::State::last) whether or not
/// the hold is still running: this block is the record, not the announcement
/// (see the module docs). `ATQA` and `SAK` are Type A fields and print as `-`
/// for the other two families — a missing field, not a zero.
#[inline(never)]
#[allow(
    clippy::large_stack_frames,
    reason = "already split to its own `#[inline(never)]` section: the four \
    short string buffers (atqa, sak, length, age) plus the four `ListRow` \
    calls' own intermediates are this section's floor rather than something a \
    further split would shrink. Not exercised while this crate lived in \
    `firmware`, which never denied this lint at the library root — only \
    individual heavy call sites did."
)]
fn draw_anticollision<D>(frame: &mut D, theme: &Theme, l10n: &L10n, area: Rectangle, view: &NfcView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let rest = heading(frame, theme, area, "ANTICOLLISION");

    let mut atqa = String::<12>::new();
    let mut sak = String::<12>::new();
    let mut length = String::<16>::new();
    let mut age = String::<16>::new();

    match view.reader.last {
        Some(scan) => {
            match scan.atqa {
                Some(value) => {
                    let _ = write!(atqa, "0x{value:04x}");
                }
                None => {
                    let _ = atqa.push_str(ABSENT);
                }
            }
            match scan.sak {
                Some(value) => {
                    let _ = write!(sak, "0x{value:02x}");
                }
                None => {
                    let _ = sak.push_str(ABSENT);
                }
            }
            let _ = write!(length, "{} \u{d7} {}", scan.id.len(), scan.family.id_key());
            l10n.write_ago(&mut age, view.age(scan.at));
        }
        // Never seen a card. Every row still draws, for the reason
        // `super::status`'s DATA block draws its zeros: a screen that only
        // showed these once they had values could not be read when they did
        // not.
        None => {
            for empty in [&mut atqa, &mut sak] {
                let _ = empty.push_str(ABSENT);
            }
            let _ = length.push_str(ABSENT);
            let _ = age.push_str("never");
        }
    }

    let rest = ListRow::new("atqa")
        .with_value(atqa.as_str())
        .draw(frame, theme, rest);
    let rest = ListRow::new("sak")
        .with_value(sak.as_str())
        .draw(frame, theme, rest);
    let rest = ListRow::new("id bytes")
        .with_value(length.as_str())
        .draw(frame, theme, rest);
    ListRow::new("last card")
        .with_value(age.as_str())
        .draw(frame, theme, rest);
}

// -- right column ------------------------------------------------------------

/// The reader's own vital signs, and what is left of the column under them.
///
/// A [`Badge`] on the heading for the state, exactly as [`super::status`] does
/// for the BLE link — the one value on this screen somebody might want to catch
/// from across the room is whether there is a reader at all.
#[inline(never)]
#[allow(
    clippy::large_stack_frames,
    reason = "already its own `#[inline(never)]` composition: the firmware/ \
    totals string buffers, the `Badge` this section draws on the heading, and \
    the two-line caption loop are its floor rather than something a further \
    split would shrink. Not exercised while this crate lived in `firmware`, \
    which never denied this lint at the library root — only individual heavy \
    call sites did."
)]
fn draw_reader<D>(frame: &mut D, theme: &Theme, area: Rectangle, view: &NfcView) -> Rectangle
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let rest = heading(frame, theme, area, "READER");

    let state = match view.reader.health {
        Health::Starting => "starting",
        Health::Ready { .. } => "ready",
        Health::Absent => "absent",
    };
    let badge = Badge::new(state).quiet();
    badge.draw(
        frame,
        theme,
        Point::new(
            layout::right(area) - badge.width(theme),
            area.top_left.y + (SECTION_H - Badge::height(theme)) / 2,
        ),
    );

    let mut firmware = String::<24>::new();
    match view.reader.health {
        Health::Ready { version, revision } => {
            let _ = write!(firmware, "PN532 v{version}.{revision}");
        }
        Health::Starting => {
            let _ = firmware.push_str("no answer yet");
        }
        Health::Absent => {
            let _ = firmware.push_str("no answer");
        }
    }

    // Both counters, always, zeros included — and side by side because they are
    // read against each other: scans with no errors is a working reader, and
    // errors with no scans is a wiring fault.
    let mut totals = String::<32>::new();
    let _ = write!(
        totals,
        "{} scans \u{b7} {} errors",
        view.reader.scans, view.reader.errors
    );

    for (index, line) in [firmware.as_str(), totals.as_str()].into_iter().enumerate() {
        epd_ui::text(
            frame,
            theme.caption,
            line,
            Point::new(
                rest.top_left.x,
                rest.top_left.y + CAPTION_DY + i32::try_from(index).unwrap_or(0) * CAPTION_PITCH,
            ),
            HorizontalAlignment::Left,
            Tone::Muted,
        );
    }

    layout::take_top(rest, 2 * CAPTION_PITCH).1
}

/// The last few distinct identifiers, newest first.
///
/// [`KeyValue`] would be the kit's natural row here and is the wrong shape for
/// it: at 44px a pitch, four of them do not fit under everything above, and the
/// key would repeat the same word four times. These are caption lines instead —
/// identifier, presentation count, age — which is the same trade
/// [`super::status`]'s DATA block makes for the same reason.
#[inline(never)]
fn draw_recent<D>(frame: &mut D, theme: &Theme, l10n: &L10n, area: Rectangle, view: &NfcView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let rest = heading(frame, theme, area, "RECENT");

    let mut drawn = 0i32;
    for seen in view.reader.recent.iter().flatten() {
        // The area runs out before the ring does on a short column; stop rather
        // than draw past the bottom of the glass.
        if (drawn + 1) * CAPTION_PITCH > i32::try_from(rest.size.height).unwrap_or(0) {
            break;
        }
        let mut line = String::<48>::new();
        recent_line(&mut line, l10n, view, seen);
        epd_ui::text(
            frame,
            theme.caption,
            line.as_str(),
            Point::new(
                rest.top_left.x,
                rest.top_left.y + CAPTION_DY + drawn * CAPTION_PITCH,
            ),
            HorizontalAlignment::Left,
            Tone::Muted,
        );
        drawn += 1;
    }

    if drawn == 0 {
        epd_ui::text(
            frame,
            theme.caption,
            "nothing seen yet",
            Point::new(rest.top_left.x, rest.top_left.y + CAPTION_DY),
            HorizontalAlignment::Left,
            Tone::Muted,
        );
    }
}

/// `04a224b25c6a80 \u{d7}3 \u{b7} 2 min ago`.
///
/// Tight hex rather than the hero's spaced form: this column is 224px wide and
/// a ten-byte identifier with separators would not leave room for the two facts
/// beside it, which are the reason the line exists.
fn recent_line(out: &mut String<48>, l10n: &L10n, view: &NfcView, seen: &Seen) {
    for byte in seen.id.as_bytes() {
        let _ = write!(out, "{byte:02x}");
    }
    let _ = write!(out, " \u{d7}{} \u{b7} ", seen.count);
    l10n.write_ago(out, view.age(seen.at));
}

/// `04 A2 24 B2 5C 6A 80` — uppercase, space separated, for the hero.
///
/// Uppercase because the hero is read at a glance from a metre away and hex
/// digits are easier to tell apart in caps; spaced because a person comparing
/// what is on the glass against a byte string in a terminal counts in bytes.
fn hex_spaced(out: &mut String<32>, bytes: &[u8]) {
    for (index, byte) in bytes.iter().enumerate() {
        if index > 0 {
            let _ = out.push(' ');
        }
        let _ = write!(out, "{byte:02X}");
    }
}
