//! Which screen is up: the [`Screen`] cycle and each screen's panel mode.

use epd3in7::Mode;

use crate::net;

/// Which screen the BOOT button currently selects.
///
/// Task-local: [`crate::button`] emits presses, not screen names, so the cycle
/// can grow without any other module being told. Another screen is one arm here, one arm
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
pub(super) enum Screen {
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
    /// [`Screen::Provisioning`] is not in the cycle: it is selected by the
    /// board, not by a press. Pressing while it is up goes to
    /// [`Screen::Status`] rather than round to the dashboard, because somebody
    /// pressing BOOT on the setup screen is debugging a board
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
/// The whole of the two-mode decision, in one total match, and a function of
/// the screen and nothing else: no counter, no deadline and no
/// hardware state feeds into it, so "which mode is the panel in" is always
/// answerable from "which screen is up" — which is what lets [`run`] pick the
/// buffer after the render match rather than threading a mode out of every arm.
///
/// The split follows from the panel: [`Mode::Gray4`] has one waveform, the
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
