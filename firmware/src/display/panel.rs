//! Pushing a composed frame or a partial window to the panel.

use defmt::{Debug2Format, debug, info, warn};
use embassy_time::Delay;
use epd3in7::{BwFrame, Gray4Frame, Mode, PartialFrame, RefreshMode};

use super::Panel;

/// Whether the panel's RAM banks can be trusted as a diff base, and in which
/// mode.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PanelState {
    /// Never initialised, or the last attempt failed — needs an init, and the
    /// first refresh after it must be `Full` (init auto-fills both RAM banks
    /// with a fixed pattern, so there is nothing valid to diff against).
    Fresh,
    /// Initialised, awake, and both RAM banks hold what is on the glass — in
    /// this [`Mode`]. Against a frame wanting the other one this is worth
    /// exactly as much as [`PanelState::Fresh`]: the two init sequences differ
    /// by a single register, but only a reset gets from one to the other, and
    /// the reset wipes the banks.
    Ready(Mode),
}

/// A composed frame, and with it the mode the panel must be in to take it.
///
/// The one place the two buffers meet. [`show`] is a single function rather
/// than a pair because everything around the push — the init decision, the
/// error path back to [`PanelState::Fresh`], the mode it reports having run —
/// is the same for both, and only the two lines that stream the bytes differ.
#[derive(Clone, Copy)]
pub(super) enum Surface<'a> {
    /// 1bpp: `display_bw` for a flash, `display_partial` for DU.
    Bw(&'a BwFrame),
    /// 2bpp: `display_gray4`, always a GC flash.
    Gray4(&'a Gray4Frame),
}

impl Surface<'_> {
    /// The panel mode this frame can be pushed in.
    const fn mode(self) -> Mode {
        match self {
            Self::Bw(_) => Mode::Bw,
            Self::Gray4(_) => Mode::Gray4,
        }
    }
}

/// Initialise the panel into `surface`'s mode if it is not already there, and
/// push `surface`.
///
/// Returns the refresh mode that actually ran, or `None` if the frame never
/// reached the glass. Every failure drops the panel back to
/// [`PanelState::Fresh`], so the next render re-runs the full init rather than
/// talking to a controller in an unknown state — which is also what makes a
/// panel that is plugged in halfway through a session start working on its own.
///
/// Three hardware facts shape this function, all learned on the panel (see
/// DISPLAY.md's as-built notes):
///
/// - `display_bw` writes the frame to *both* RAM banks before refreshing, so
///   with the DU waveform ([`RefreshMode::Fast`]) the diff it drives is empty —
///   a visual no-op. Fast frames therefore go through `display_partial` with a
///   full-screen window, the path that keeps `0x26` holding the previous frame.
/// - The panel is *not* deep-slept between renders: waking re-runs init, which
///   wipes the banks and would force every render back to a flashing `Full`.
///   The redraw floor refreshes the glass at least every 20 minutes, which is
///   the periodic-refresh hygiene the deep-sleep advice exists to protect.
/// - A *mode* change is that same wake, spelled differently: the two init
///   sequences differ by one register but are reached only through a hardware
///   reset, so switching costs a second or two and wipes the diff base. Hence
///   `mode` being an argument the black-and-white path may still lose: an init,
///   whatever provoked it, forces the refresh that follows to `Full`.
///
/// Split out of [`run`] and `#[inline(never)]` for the reason every SPI helper
/// in this tree is: one esp-hal DMA transaction future is around a kilobyte, and
/// they must not all pile into one frame.
///
/// [`run`]: super::run
#[inline(never)]
pub(super) async fn show(
    panel: &mut Panel,
    state: &mut PanelState,
    surface: Surface<'_>,
    mode: RefreshMode,
) -> Option<RefreshMode> {
    let mut delay = Delay;
    let want = surface.mode();

    // A panel that is not already in this frame's mode has to be reset into it,
    // and that leaves both RAM banks holding the init pattern rather than the
    // glass — so whatever the caller asked for, what runs next is `Full`.
    let mode = if *state == PanelState::Ready(want) {
        mode
    } else {
        let started = match want {
            Mode::Bw => panel.init_bw(&mut delay).await,
            Mode::Gray4 => panel.init_gray4(&mut delay).await,
        };
        if let Err(error) = started {
            warn!("display: panel init failed ({})", Debug2Format(&error));
            *state = PanelState::Fresh;
            return None;
        }
        // One line per re-init, and it is the only trace of the mode map there
        // is: a session that shows this on every screen change is the two-mode
        // panel working, and one that never shows it is a panel stuck in
        // whichever mode it booted into.
        info!("display: panel initialised for {}", Debug2Format(&want));
        RefreshMode::Full
    };

    let pushed = match surface {
        // No waveform argument to pass: 4-gray loads its own GC table, which is
        // why the `mode` above is not consulted here and `Full` is what this
        // reports back.
        Surface::Gray4(frame) => panel.display_gray4(frame.buffer()).await,
        Surface::Bw(frame) => match mode {
            RefreshMode::Full => panel.display_bw(frame.buffer(), RefreshMode::Full).await,
            fast => {
                panel
                    .display_partial(frame.buffer(), 0, 0, epd3in7::WIDTH, epd3in7::HEIGHT, fast)
                    .await
            }
        },
    };
    if let Err(error) = pushed {
        warn!("display: refresh failed ({})", Debug2Format(&error));
        *state = PanelState::Fresh;
        return None;
    }

    let ran = match surface {
        Surface::Gray4(_) => RefreshMode::Full,
        Surface::Bw(_) => mode,
    };
    *state = PanelState::Ready(want);
    debug!(
        "display: frame on the glass ({}, {})",
        Debug2Format(&want),
        Debug2Format(&ran)
    );
    Some(ran)
}

/// Push one partial window, or refuse.
///
/// [`show`]'s small sibling, and the animation's ordinary path: it refreshes
/// the rectangle `window` describes and leaves the rest of the glass entirely
/// alone. Returns the mode that ran, or `None` if the window never reached the
/// panel — the caller's cue to compose a whole frame and go through [`show`]
/// instead.
///
/// Two things it will not do, both deliberate:
///
/// - **It refuses a panel that is not [`PanelState::Ready`] in [`Mode::Bw`].**
///   Every waveform a window can use drives the *difference* between the
///   controller's two RAM banks, and a `Fresh` panel's banks hold whatever the
///   init auto-filled them with. A `Gray4` panel is refused for a blunter
///   reason: the mode has no windowed refresh at all. [`show`] can rescue
///   either case by re-initialising and pushing a full frame; a window covering
///   one band of the glass cannot create a diff base for the rest of it, so it
///   declines and lets the caller do it properly.
/// - **It uses [`RefreshMode::Fast`] (DU), never [`RefreshMode::Turbo`] (A2).**
///   A2 is the obvious choice for a 1 Hz animation and it is the wrong one: the
///   driver's own hygiene note calls the fastest waveform the worst for
///   ghosting, and everything else on this panel is tuned around DU. The cost
///   is that a tick settles in about half a second, so the animation's real
///   period is nearer 1.5 s than the 1 s [`BREW_TICK`] arms — which is fine for
///   dashes moving down a pour stream, and would not be for anything claiming
///   to be a clock.
///
/// `#[inline(never)]` for the reason [`show`] is: the DMA transaction futures
/// inside it are around a kilobyte each and must not land in [`run`]'s frame.
///
/// [`BREW_TICK`]: super::BREW_TICK
/// [`run`]: super::run
#[inline(never)]
pub(super) async fn show_window(
    panel: &mut Panel,
    state: &mut PanelState,
    window: &PartialFrame,
) -> Option<RefreshMode> {
    if *state != PanelState::Ready(Mode::Bw) {
        return None;
    }

    if let Err(error) = panel.display_partial_frame(window, RefreshMode::Fast).await {
        // The same error path `show` takes, and it has to be: a controller that
        // failed mid-window is in an unknown state, and dropping to `Fresh` is
        // what makes the next render re-run the init and repaint all of it.
        warn!("display: window refresh failed ({})", Debug2Format(&error));
        *state = PanelState::Fresh;
        return None;
    }

    debug!("display: stage window on the glass");
    Some(RefreshMode::Fast)
}
