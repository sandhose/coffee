//! The inverted band across the top of every screen.
//!
//! Split out of [`super::dashboard`] the moment there was a second screen, and
//! kept that way for a reason beyond saving a copy: the band is the panel's
//! answer to "how much of what is below this can I believe" — is there a
//! machine, is there a clock, is there a network — and that answer must not
//! depend on which button the reader last pressed. One composition, one set of
//! words, drawn identically wherever it appears.
//!
//! Inverted because this is the one widget the fold to 1-bit makes *better*
//! (see [`epd_ui`]), and because the band is worth the ink.

use coffee_l10n::{L10n, Upper};
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;
use embedded_iconoir::icons::size12px::actions::Refresh;
use embedded_iconoir::icons::size12px::connectivity::{AntennaOff, Bluetooth};
use epd_ui::{SignalBars, StatusBar, Theme, ToneColor};
use heapless::String;

use crate::view::Band;

/// Height of the band, so a screen can take it off the top before laying
/// anything else out.
pub(super) fn height(theme: &Theme) -> i32 {
    StatusBar::height(theme)
}

/// Paint the band into `area`: machine link on the left, date in the middle,
/// render stamp and Wi-Fi staircase on the right.
///
/// A screen's own name, when it has one, leads the left cluster — so the
/// reader who just pressed BOOT sees what they landed on without having to
/// infer it from the body.
#[inline(never)]
#[allow(
    clippy::large_stack_frames,
    reason = "already its own `#[inline(never)]` composition: the three short \
    string buffers (machine, date, updated) plus the `StatusBarPainter` this \
    function builds and drives are its floor rather than something a further \
    split would shrink. Not exercised while this crate lived in `firmware`, \
    which never denied this lint at the library root — only individual heavy \
    call sites did."
)]
pub(super) fn draw<D>(frame: &mut D, theme: &Theme, l10n: &L10n, area: Rectangle, band: &Band)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    // All three strings outlive the painter, which borrows the frame for as
    // long as the bar is being filled.
    let mut machine = String::<24>::new();
    match (band.connected, band.machine_age) {
        (true, _) => {
            let _ = machine.push_str("machine");
        }
        (false, Some(age)) => {
            let _ = machine.push_str("seen ");
            l10n.write_ago(&mut machine, age);
        }
        (false, None) => {
            let _ = machine.push_str("no machine yet");
        }
    }

    // Small caps, which is what keeps the one *word* in the band from reading
    // as body text — CLDR gives `Sun 9 Aug`, so the case is applied here. The
    // fallback beside it stays lower-case on purpose: it is a state, not a
    // date, and the difference is worth seeing from across the room.
    let mut date = String::<16>::new();
    match band.now_unix {
        Some(unix) => {
            l10n.write_date_line(&mut Upper::new(&mut date), unix);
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
    match band.now_unix {
        Some(unix) => {
            l10n.write_clock_hhmm(&mut updated, unix);
        }
        None => {
            let _ = updated.push_str("--:--");
        }
    }

    let mut painter = StatusBar::new(area).inverted().at_top().draw(frame, theme);
    if let Some(title) = band.title {
        painter.left_text(title);
    }
    if band.connected {
        painter.left(Bluetooth, machine.as_str());
    } else {
        painter.left(AntennaOff, machine.as_str());
    }
    // So a screen full of fabricated brews can never be mistaken for real data.
    if band.sim {
        painter.left_text("SIM");
    }
    painter.center_text(date.as_str());
    painter.right_signal(SignalBars::new(band.bars));
    painter.right(Refresh, updated.as_str());
}
