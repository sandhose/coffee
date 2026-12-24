//! The board's system status: one level at a time, set by the network and BLE
//! tasks, rendered by the LED and the display, and reduced for the coffee-log
//! backend, together with the care programme, by [`SystemStatus::pushed`].

use crate::care::Programme;
use crate::push::signal::PushedStatus;

/// What the board is doing right now, coarse enough to render as a single
/// LED color/pattern.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum SystemStatus {
    /// Still inside `main()`'s init sequence.
    Booting,
    /// Wi-Fi is not associated (disconnected or a connect attempt failed).
    WifiDown,
    /// The BLE host runner or the application loop died outright (see
    /// `main.rs`'s outer supervision) — distinct from a single session
    /// dropping, which is a normal, expected event.
    BleDown,
    /// Actively scanning for the BlueFrog dongle.
    Scanning,
    /// A scan completed without finding the dongle.
    NoDongle,
    /// Connecting (link establishment or GATT setup) to a found dongle.
    Connecting,
    /// A session is up and its counters are fresh.
    Connected,
    /// A session is up but the last statistics refresh was discarded (no
    /// completion marker, or a blob whose shape/values did not survive
    /// validation) — the link is fine, the counters are just stale.
    Degraded,
    /// The machine reported an alert bit that a human should act on.
    MachineAlert,
}

impl SystemStatus {
    /// A short, lowercase name for a human — the display's status screen puts
    /// it in a badge.
    ///
    /// [`defmt::Format`] renders the variant's Rust name, which suits logs but
    /// not the glass.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Booting => "booting",
            Self::WifiDown => "wifi down",
            Self::BleDown => "ble down",
            Self::Scanning => "scanning",
            Self::NoDongle => "no dongle",
            Self::Connecting => "connecting",
            Self::Connected => "connected",
            Self::Degraded => "degraded",
            Self::MachineAlert => "alert",
        }
    }

    /// Whether this state is one somebody should do something about.
    ///
    /// Drives the badge's weight on the status screen: a solid pill for a
    /// state worth noticing across a kitchen, a quiet outline for one that is
    /// simply what the board does all day. `NoDongle` is excluded: no machine
    /// in range is the normal state at home.
    pub const fn alarming(self) -> bool {
        matches!(
            self,
            Self::WifiDown | Self::BleDown | Self::Degraded | Self::MachineAlert
        )
    }

    /// What the coffee-log backend is told about this status while the care
    /// tracker reads `programme`, or `None` when it is not told anything.
    /// `machine_off` says whether the last session ended because the machine
    /// switched off ([`crate::push::report::Reporter::session_ended`]).
    ///
    /// The backend's log answers "was the machine reachable, was it blocked,
    /// and was it running a care programme", so the BLE task's scan/connect
    /// cycle is one `Away` or one `MachineOff`, and a stale refresh is still `Connected`. A running
    /// programme outranks both session statuses, because its own prompts raise
    /// blocking alerts; [`Programme::Done`] does not count as running.
    /// `WifiDown` is a board fact the backend cannot hear live and that the BLE
    /// task's next status overwrites. `BleDown` is followed by a reset within
    /// seconds, which the next boot's `Booting` records.
    pub const fn pushed(self, programme: Programme, machine_off: bool) -> Option<PushedStatus> {
        match (self, programme) {
            (Self::Booting, _) => Some(PushedStatus::Booting),
            (Self::WifiDown | Self::BleDown, _) => None,
            (Self::Scanning | Self::NoDongle | Self::Connecting, _) => Some(if machine_off {
                PushedStatus::MachineOff
            } else {
                PushedStatus::Away
            }),
            (
                Self::Connected | Self::Degraded | Self::MachineAlert,
                Programme::Running { kind, .. },
            ) => Some(PushedStatus::programme(kind)),
            (Self::Connected | Self::Degraded, _) => Some(PushedStatus::Connected),
            (Self::MachineAlert, _) => Some(PushedStatus::MachineAlert),
        }
    }
}

/// The status of a live session, from the two things that can spoil it.
///
/// Precedence is `MachineAlert > Degraded > Connected`, and it is a pure
/// function of both flags rather than a sequence of `set` calls, so the two
/// call sites (a status read, a refresh outcome) cannot fight each other: a
/// failed refresh can never hide a blocking alert, and a later successful one
/// can never clear it while the alert is still active. Both call sites
/// recompute from the same pair of flags and publish the result.
///
/// - `blocking_alert`: the last *trusted* status read saw an alert typed
///   `block` in the machine's table (see `jura_protocol::status`).
/// - `refresh_failed`: the last statistics refresh did not publish.
pub const fn session_status(blocking_alert: bool, refresh_failed: bool) -> SystemStatus {
    match (blocking_alert, refresh_failed) {
        (true, _) => SystemStatus::MachineAlert,
        (false, true) => SystemStatus::Degraded,
        (false, false) => SystemStatus::Connected,
    }
}
