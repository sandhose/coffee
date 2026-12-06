//! Which screen is up: the [`Screen`] cycle, each screen's panel mode, and
//! the watch that announces the selection to [`crate::nfc`].

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::watch::{self, Watch};
use epd3in7::Mode;

use crate::net;

/// Which screen the BOOT button currently selects.
///
/// Nearly task-local: [`crate::button`] emits presses, not screen names, so
/// the cycle can grow without any other module being told. The one exception is
/// [`screens`], a read-only announcement for [`crate::nfc`]'s poll pacing —
/// which observes and never decides. Another screen is one arm here, one arm
/// in [`run`]'s render match, and one composition module beside [`dashboard`],
/// [`status`], [`nfc`], [`brewing`] and [`care`]; every match is exhaustive, so
/// the compiler names each place that still has to grow.
///
/// [`run`]: super::run
/// [`dashboard`]: coffee_screens::dashboard
/// [`status`]: coffee_screens::status
/// [`nfc`]: coffee_screens::nfc
/// [`brewing`]: coffee_screens::brewing
/// [`care`]: coffee_screens::care
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Screen {
    /// The brew statistics — DISPLAY.md's screen, drawn by [`dashboard`].
    ///
    /// [`dashboard`]: coffee_screens::dashboard
    Dashboard,
    /// Network, machine, firmware and data-quality diagnostics, drawn by
    /// [`status`].
    ///
    /// [`status`]: coffee_screens::status
    Status,
    /// What the card reader last saw, drawn by [`nfc`].
    ///
    /// [`nfc`]: coffee_screens::nfc
    Nfc,
    /// How to get the board onto a network, drawn by [`provisioning`]. Not a
    /// member of the button cycle — see [`Screen::next`] and [`home`].
    ///
    /// [`provisioning`]: coffee_screens::provisioning
    Provisioning,
    /// A brew as it happens, drawn by [`brewing`]. Not a member of the button
    /// cycle either, and for the same reason — the board selects it, nobody
    /// presses their way to it.
    ///
    /// [`brewing`]: coffee_screens::brewing
    Brewing,
    /// A descale or a clean as it happens, drawn by [`care`]. Selected by the
    /// board on the same terms a brew is, and it outranks one: the machine
    /// makes nothing for the forty minutes this is up, which is the fact
    /// somebody walking in with a mug needs.
    ///
    /// [`care`]: coffee_screens::care
    Care,
}

impl Screen {
    /// The next screen in the cycle: what one BOOT press selects.
    ///
    /// The cycle always comes back round to [`Screen::Dashboard`], and
    /// [`AUTO_RETURN`] sends it to whatever [`home`] is — so a reader who
    /// keeps pressing and a reader who walks away both end up in the same
    /// place.
    ///
    /// [`Screen::Provisioning`] is deliberately **not** in the cycle: it is
    /// selected by the board, not by a press. Pressing while it is up goes to
    /// [`Screen::Status`] rather than round to the dashboard, which is the
    /// point — somebody pressing BOOT on the setup screen is debugging a board
    /// that will not join a network, and the status screen is the link
    /// diagnostics. The auto-return brings the setup screen back.
    ///
    /// [`Screen::Brewing`] is not in the cycle either, and leaves in the other
    /// direction: a press there means "not this, thank you", so it goes
    /// straight to the dashboard rather than one step further into the cycle.
    /// Nothing brings it back — the press also dismisses that brew (see
    /// [`run`]). [`Screen::Care`] leaves the same way and dismisses the
    /// programme the same way.
    ///
    /// [`AUTO_RETURN`]: super::AUTO_RETURN
    /// [`run`]: super::run
    pub(super) const fn next(self) -> Self {
        match self {
            Self::Dashboard | Self::Provisioning => Self::Status,
            Self::Status => Self::Nfc,
            Self::Nfc | Self::Brewing | Self::Care => Self::Dashboard,
        }
    }

    /// This screen's name for the log, so a trace reads as a sequence of
    /// screens rather than of enum discriminants.
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Dashboard => "dashboard",
            Self::Status => "status",
            Self::Nfc => "nfc",
            Self::Provisioning => "provisioning",
            Self::Brewing => "brewing",
            Self::Care => "care",
        }
    }
}

/// The screen the panel returns to when nobody has pressed anything for
/// [`AUTO_RETURN`].
///
/// The dashboard, except while the setup access point is up — a board asking
/// to be given a network has to keep asking, and a kitchen dashboard that ate
/// the instructions two minutes after somebody walked over to read them would
/// be the panel actively getting in the way. Provisioning never turns itself
/// off (see [`crate::net`]), so this only ever changes once, in one direction.
///
/// [`AUTO_RETURN`]: super::AUTO_RETURN
pub(super) const fn home(provisioning: Option<net::Provisioning>) -> Screen {
    match provisioning {
        Some(_) => Screen::Provisioning,
        None => Screen::Dashboard,
    }
}

/// Which panel mode a screen is drawn in.
///
/// The whole of the two-mode decision, in one total match, and deliberately a
/// function of the screen and nothing else: no counter, no deadline and no
/// hardware state feeds into it, so "which mode is the panel in" is always
/// answerable from "which screen is up" — which is what lets [`run`] pick the
/// buffer after the render match rather than threading a mode out of every arm.
///
/// The split is the panel's, not a taste: [`Mode::Gray4`] has one waveform, the
/// flashing GC one, and neither DU nor a partial window. The screens that get
/// it are the ones nobody is waiting in front of and that hold the glass for
/// hours, where two and a half seconds once every few minutes buys real greys
/// under the furniture. The screens that do not are the ones where a person is
/// watching the panel — a card just presented, a hotspot to join, coffee coming
/// out of a spout at 1 Hz, a machine working its way through a descale — and
/// every one of those is built out of exactly the two things 4-gray cannot do.
///
/// [`run`]: super::run
pub(super) const fn mode_of(screen: Screen) -> Mode {
    match screen {
        Screen::Dashboard | Screen::Status => Mode::Gray4,
        Screen::Nfc | Screen::Provisioning | Screen::Brewing | Screen::Care => Mode::Bw,
    }
}

/// Receiver slots on [`SCREENS`]: exactly one, held by [`crate::nfc`].
///
/// Not a number with room to grow, on purpose. This watch exists for one
/// consumer and one purpose — pacing a poll loop — and a second observer of
/// "which screen is up" would almost certainly be a module making a rendering
/// decision from outside the render task, which is the thing this shape is
/// meant to prevent. Raising it should take an argument.
const SCREEN_SLOTS: usize = 1;

/// The selected screen, published for [`crate::nfc`].
///
/// Deliberately *not* a receiver on anything richer: pacing is not rendering,
/// and handing the scan loop a view model would invite it to have opinions
/// about what is drawn. A one-byte [`Screen`] also costs nothing to observe,
/// where a view would cost a copy per poll.
pub(super) static SCREENS: Watch<CriticalSectionRawMutex, Screen, SCREEN_SLOTS> = Watch::new();

/// Subscribes to screen changes. `None` once the one slot is taken.
pub(crate) fn screens()
-> Option<watch::Receiver<'static, CriticalSectionRawMutex, Screen, SCREEN_SLOTS>> {
    SCREENS.receiver()
}
