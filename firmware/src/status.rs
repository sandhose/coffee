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
//!
//! The coffee-log pusher sees every [`set`] too, and reduces the stream, with
//! the care programme, to what the backend stores
//! ([`crate::push::observe_status`]).

pub use coffee_core::status::{SystemStatus, session_status};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::watch::{Receiver, Watch};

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
