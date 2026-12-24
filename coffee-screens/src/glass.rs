//! What is on the panel, and so which refresh the next frame gets: skipped, a
//! partial window, a quiet refresh or a flashing one.
//!
//! [`Glass`] is told what each push did and holds nothing else. Composing the
//! frame and driving the panel are `firmware::display`'s.
//!
//! # When the glass is flashed
//!
//! On the black-and-white screens, waveform hygiene follows the driver's own
//! guidance: [`Refresh::Fast`] (DU, no flash) normally,
//! [`Refresh::Full`] on the first draw and then every [`FULL_EVERY`]
//! refreshes or [`FULL_AFTER`], whichever comes first. On the 4-gray ones
//! there is nothing to schedule — every render is the GC flash — so a 4-gray
//! render simply resets the counters below and the black-and-white screen that
//! comes after it starts from a clean slate it was going to get anyway.
//!
//! The two animated screens' repeat frames are the one exception, and they are
//! a different shape of refresh rather than a different waveform: a tick that
//! stays on the screen redraws the stage alone — [`brewing::stage`](crate::brewing::stage), which
//! [`care`](crate::care) reuses constant for constant — as a partial window, and does
//! not count towards [`FULL_EVERY`] at all. Their own bound is
//! [`WINDOWS_PER_FULL`], which explains why the two are separate counters.

use core::time::Duration;

use coffee_core::clock::Uptime;

use crate::director::{Mode, REDRAW_FLOOR, Screen, mode_of};

/// The [`Stamp`] epoch's width. Equal to [`REDRAW_FLOOR`] so that the floor,
/// which exists to move the clock on the screen along, always fires as a stamp
/// change rather than something the gate skips.
const EPOCH_SECS: u64 = REDRAW_FLOOR.as_secs();

/// Fast refreshes between two flashing full ones (driver's hygiene note).
pub const FULL_EVERY: u32 = 5;

/// Longest a fast refresh may follow the last full one.
pub const FULL_AFTER: Duration = Duration::from_secs(60 * 60);

/// Windowed animation ticks between two full-screen refreshes.
///
/// The animated screens' own hygiene bound, and not
/// [`FULL_EVERY`] — a windowed tick does not touch that counter at all. The two
/// are answers to different questions:
///
/// - [`FULL_EVERY`] bounds ghosting on screens that hold the glass for hours. A
///   dashboard is entered once and then refreshed by a schedule with no end, so
///   the only thing that can ever clear it is a count of its own refreshes.
/// - This one bounds ghosting on a screen that lives for about a minute and is
///   bracketed by two flashing `Full`s it cannot avoid: entering it is a screen
///   change and so is leaving it, and the "entering" rule forces `Full` on
///   both. Everything in between is one small band of glass being redrawn at
///   1 Hz, which is exactly the pattern the driver's "roughly every 5 partials"
///   note is written about — but the note is about a panel that may never see a
///   full frame again, and here one is at most a minute away by construction.
///
/// Forty, i.e. about a minute of [`BREW_TICK`](crate::director::BREW_TICK)s (the effective period is nearer
/// 1.5 s — a 1 s arm plus the DU refresh's ~0.5 s — so the real bound is a
/// minute of glass rather than of ticks). A normal brew never reaches it; what
/// does is the pathological one the tracker's own
/// [`MAX_BREW_SECS`](coffee_core::brew::MAX_BREW_SECS) and [`BREW_SCREEN_MAX`](crate::director::BREW_SCREEN_MAX)
/// exist for, and those brews get a mid-pour flash rather than four minutes of
/// accumulating partials.
///
/// [`Screen::Care`] is the case the second bullet does not describe: it holds
/// the glass for as long as the descale does, so forty windows is not a
/// backstop there but the schedule itself — a flash every forty [`CARE_TICK`](crate::director::CARE_TICK)s,
/// i.e. about every two minutes of a forty-minute descale. The bound is the
/// same one; what is different is that this screen reaches it, twenty times
/// over, where a brew never does.
pub const WINDOWS_PER_FULL: u32 = 40;

/// The projection a refresh is decided on.
///
/// `screen` is what makes a switch always reach the glass: two screens can
/// hash to the same `content` (an empty dashboard and an empty anything do),
/// and skipping that refresh would leave the reader pressing a button that
/// visibly does nothing. `epoch` is the [`REDRAW_FLOOR`]-wide slot the render
/// falls in, so the floor is expressed as part of the gate rather than as a
/// second rule beside it; `content` is the selected screen's own projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    screen: Screen,
    epoch: u64,
    content: u64,
}

/// A whole-frame refresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    /// Flashes, and clears all ghosting.
    Full,
    /// Quiet: drives only the pixels that changed, and leaves some ghosting.
    Fast,
}

/// What the panel shows, and how much ghosting it may have built up.
pub struct Glass {
    painted: Option<Stamp>,
    fast_since_full: u32,
    /// Consecutive partial windows since the last whole frame. Its own counter
    /// because [`WINDOWS_PER_FULL`] and [`FULL_EVERY`] are different bounds.
    windows_since_full: u32,
    last_full: Uptime,
}

impl Glass {
    /// A panel nothing has been drawn on yet.
    pub const fn new(now: Uptime) -> Self {
        Self {
            painted: None,
            fast_since_full: 0,
            windows_since_full: 0,
            last_full: now,
        }
    }

    /// The stamp of a frame due at `now`, or `None` when the glass already
    /// shows it.
    pub fn changed(&self, screen: Screen, content: u64, now: Uptime) -> Option<Stamp> {
        let stamp = Stamp {
            screen,
            epoch: now.as_secs() / EPOCH_SECS,
            content,
        };
        (self.painted != Some(stamp)).then_some(stamp)
    }

    /// Whether an animated screen's frame can go out as a partial window: the
    /// screen is already up, the budget is not spent, and the panel can be
    /// diffed against (`diffable`).
    pub fn windowed(&self, stamp: Stamp, diffable: bool) -> bool {
        self.painted
            .is_some_and(|painted| painted.screen == stamp.screen)
            && diffable
            && self.windows_since_full < WINDOWS_PER_FULL
    }

    /// Which refresh a whole frame asks for.
    ///
    /// Full on the first draw, on entering a screen, and then on the hygiene
    /// schedule. Entering is not optional: a quiet refresh drives only the
    /// pixels where the panel's two RAM banks differ, so between two unrelated
    /// compositions it leaves the outgoing screen ghosting under the incoming
    /// one wherever they happen to agree.
    pub fn refresh(&self, stamp: Stamp, now: Uptime) -> Refresh {
        // 4-gray has only the flashing waveform.
        if mode_of(stamp.screen) == Mode::Gray4 {
            return Refresh::Full;
        }
        let entering = self
            .painted
            .is_none_or(|painted| painted.screen != stamp.screen);
        if entering
            || self.windows_since_full >= WINDOWS_PER_FULL
            || self.fast_since_full >= FULL_EVERY
            || now.saturating_secs_since(self.last_full) >= FULL_AFTER.as_secs()
        {
            Refresh::Full
        } else {
            Refresh::Fast
        }
    }

    /// A partial window reached the panel. It counts against neither
    /// [`FULL_EVERY`] nor [`FULL_AFTER`].
    pub fn window_painted(&mut self, stamp: Stamp) {
        self.windows_since_full += 1;
        self.painted = Some(stamp);
    }

    /// A whole frame due at `now` reached the panel through `ran`, which is
    /// `Full` for every 4-gray frame.
    pub fn painted(&mut self, stamp: Stamp, ran: Refresh, now: Uptime) {
        self.painted = Some(stamp);
        self.windows_since_full = 0;
        match ran {
            Refresh::Full => {
                self.fast_since_full = 0;
                self.last_full = now;
            }
            Refresh::Fast => self.fast_since_full += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(secs: u64) -> Uptime {
        Uptime::from_secs(secs)
    }

    /// Draws whole frames of `screen`, each with new content, and returns the
    /// refresh each one asked for.
    fn draw(glass: &mut Glass, screen: Screen, content: u64, at: u64) -> Refresh {
        let stamp = glass
            .changed(screen, content, secs(at))
            .expect("new content");
        let refresh = glass.refresh(stamp, secs(at));
        glass.painted(stamp, refresh, secs(at));
        refresh
    }

    #[test]
    fn an_unchanged_frame_is_skipped_until_the_floor() {
        let mut glass = Glass::new(secs(0));
        draw(&mut glass, Screen::Dashboard, 7, 0);
        assert!(glass.changed(Screen::Dashboard, 7, secs(1_199)).is_none());
        assert!(glass.changed(Screen::Dashboard, 7, secs(1_200)).is_some());
        assert!(glass.changed(Screen::Dashboard, 8, secs(1)).is_some());
        assert!(
            glass.changed(Screen::Status, 7, secs(1)).is_some(),
            "a switch always reaches the glass"
        );
    }

    #[test]
    fn a_frame_that_failed_to_draw_is_still_due() {
        let glass = Glass::new(secs(0));
        assert!(glass.changed(Screen::Nfc, 7, secs(0)).is_some());
        assert!(glass.changed(Screen::Nfc, 7, secs(0)).is_some());
    }

    #[test]
    fn entering_a_screen_flashes_and_staying_does_not() {
        let mut glass = Glass::new(secs(0));
        assert_eq!(draw(&mut glass, Screen::Nfc, 0, 0), Refresh::Full);
        assert_eq!(draw(&mut glass, Screen::Nfc, 1, 1), Refresh::Fast);
        assert_eq!(draw(&mut glass, Screen::Provisioning, 2, 2), Refresh::Full);
        assert_eq!(draw(&mut glass, Screen::Nfc, 3, 3), Refresh::Full);
    }

    #[test]
    fn a_gray_frame_always_flashes() {
        let mut glass = Glass::new(secs(0));
        for content in 0..3 {
            for screen in [Screen::Dashboard, Screen::Status] {
                assert_eq!(draw(&mut glass, screen, content, content), Refresh::Full);
            }
        }
        assert_eq!(draw(&mut glass, Screen::Dashboard, 9, 9), Refresh::Full);
    }

    #[test]
    fn five_fast_refreshes_force_a_full_one() {
        let mut glass = Glass::new(secs(0));
        for round in 0..3 {
            for step in 0..6 {
                let content = round * 6 + step;
                let expected = if step == 0 {
                    Refresh::Full
                } else {
                    Refresh::Fast
                };
                assert_eq!(draw(&mut glass, Screen::Nfc, content, content), expected);
            }
        }
    }

    #[test]
    fn an_hour_without_a_full_refresh_forces_one() {
        let mut glass = Glass::new(secs(0));
        draw(&mut glass, Screen::Nfc, 0, 10);
        assert_eq!(draw(&mut glass, Screen::Nfc, 1, 3_609), Refresh::Fast);
        assert_eq!(draw(&mut glass, Screen::Nfc, 2, 3_610), Refresh::Full);
        assert_eq!(draw(&mut glass, Screen::Nfc, 3, 7_209), Refresh::Fast);
    }

    #[test]
    fn a_window_needs_its_screen_up_and_a_diffable_panel() {
        let mut glass = Glass::new(secs(0));
        let stamp = glass.changed(Screen::Brewing, 0, secs(0)).unwrap();
        assert!(!glass.windowed(stamp, true), "nothing to diff against");
        draw(&mut glass, Screen::Brewing, 0, 0);
        assert!(glass.windowed(stamp, true));
        assert!(!glass.windowed(stamp, false));
        let care = glass.changed(Screen::Care, 0, secs(0)).unwrap();
        assert!(!glass.windowed(care, true), "another screen is up");
    }

    #[test]
    fn forty_windows_force_a_flash_and_start_again() {
        let mut glass = Glass::new(secs(0));
        draw(&mut glass, Screen::Brewing, 0, 0);
        for content in 1..=40 {
            let at = secs(content);
            let stamp = glass.changed(Screen::Brewing, content, at).unwrap();
            assert!(glass.windowed(stamp, true), "window {content}");
            assert_eq!(glass.refresh(stamp, at), Refresh::Fast);
            glass.window_painted(stamp);
            assert!(glass.changed(Screen::Brewing, content, at).is_none());
        }
        let stamp = glass.changed(Screen::Brewing, 41, secs(41)).unwrap();
        assert!(!glass.windowed(stamp, true));
        assert_eq!(glass.refresh(stamp, secs(41)), Refresh::Full);
        glass.painted(stamp, Refresh::Full, secs(41));
        assert!(glass.windowed(stamp, true));
    }

    /// The panel upgrades a fast refresh it has no diff base for, and the
    /// schedule counts what ran.
    #[test]
    fn an_upgraded_refresh_counts_as_full() {
        let mut glass = Glass::new(secs(0));
        for content in 0..5 {
            draw(&mut glass, Screen::Nfc, content, content);
        }
        let stamp = glass.changed(Screen::Nfc, 5, secs(5)).unwrap();
        assert_eq!(glass.refresh(stamp, secs(5)), Refresh::Fast);
        glass.painted(stamp, Refresh::Full, secs(5));
        for content in 6..11 {
            assert_eq!(
                draw(&mut glass, Screen::Nfc, content, content),
                Refresh::Fast
            );
        }
        assert_eq!(draw(&mut glass, Screen::Nfc, 11, 11), Refresh::Full);
    }
}
