//! System status, published for [`crate::led`] (and any future consumer) to
//! render.
//!
//! `SystemStatus` is a *level*, not an event: at any moment there is exactly
//! one current status, and a late consumer only cares about the newest
//! value, not every intermediate one, hence an
//! [`embassy_sync::watch::Watch`]: [`set`] never blocks and never
//! fails, and [`receiver`] hands out an independent cursor into "the latest
//! value", so the net/BLE code that calls [`set`] knows nothing about who
//! (if anyone) is listening or what they do with it.
//!
//! Callers only ever call [`set`]; nothing outside this module touches
//! colors, blink patterns or RMT — see [`crate::led`] for the bridge task
//! that maps a [`SystemStatus`] to what actually lights up.

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::watch::{Receiver, Watch};

/// What the board is doing right now, coarse enough to render as a single
/// LED color/pattern.
#[derive(Clone, Copy, PartialEq, Eq, Debug, defmt::Format)]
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

    /// The snake_case name the coffee-log backend stores
    /// (`[a-z][a-z0-9_]{0,31}`).
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Booting => "booting",
            Self::WifiDown => "wifi_down",
            Self::BleDown => "ble_down",
            Self::Scanning => "scanning",
            Self::NoDongle => "no_dongle",
            Self::Connecting => "connecting",
            Self::Connected => "connected",
            Self::Degraded => "degraded",
            Self::MachineAlert => "machine_alert",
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

/// Three slots: [`crate::led::status_bridge`] takes one, [`crate::display`]
/// takes the second (its status screen renders the level, and its refresh
/// schedule waits on it so a blocking alert reaches the glass as fast as the
/// LED), and the third is spare.
///
/// [`Watch::receiver`] returns `None` past this number rather than failing
/// loudly, so a consumer beyond it silently never sees a status. Raise the
/// count together with adding a consumer.
static STATUS: Watch<CriticalSectionRawMutex, SystemStatus, 3> = Watch::new();

/// Publishes the current system status. Never blocks, never fails: any
/// number of callers can call this from anywhere, at any time, whether or
/// not anything is listening.
pub fn set(status: SystemStatus) {
    STATUS.sender().send(status);
    crate::push::observe_status(status);
}

/// Subscribes to status changes. Returns `None` if more than two receivers
/// are already registered (see [`STATUS`]'s slot count).
pub fn receiver() -> Option<Receiver<'static, CriticalSectionRawMutex, SystemStatus, 3>> {
    STATUS.receiver()
}
