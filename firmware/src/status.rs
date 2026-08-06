//! System status, published for [`crate::led`] (and any future consumer) to
//! render.
//!
//! `SystemStatus` is a *level*, not an event: at any moment there is exactly
//! one current status, and a late consumer only cares about the newest
//! value, not every intermediate one. That is exactly what
//! [`embassy_sync::watch::Watch`] is for — [`set`] never blocks and never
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
    /// A session is up but the last refresh failed (reserved for a future
    /// session-loop revision that can distinguish this from `Connected`;
    /// nothing sets it yet).
    Degraded,
    /// The machine reported an alert bit that a human should act on.
    MachineAlert,
}

/// Two slots: [`crate::led::status_bridge`] takes one; a second is spare for
/// a future consumer (e.g. exposing status on `/metrics`) without having to
/// touch this module again.
static STATUS: Watch<CriticalSectionRawMutex, SystemStatus, 2> = Watch::new();

/// Publishes the current system status. Never blocks, never fails: any
/// number of callers can call this from anywhere, at any time, whether or
/// not anything is listening.
pub fn set(status: SystemStatus) {
    STATUS.sender().send(status);
}

/// Subscribes to status changes. Returns `None` if more than two receivers
/// are already registered (see [`STATUS`]'s slot count).
pub fn receiver() -> Option<Receiver<'static, CriticalSectionRawMutex, SystemStatus, 2>> {
    STATUS.receiver()
}
