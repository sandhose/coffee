//! System status, published for [`crate::led`] (and any future consumer) to
//! render.
//!
//! `SystemStatus` is a *level*, not an event: at any moment there is exactly
//! one current status, and a late consumer only cares about the newest
//! value, not every intermediate one, hence an
//! [`embassy_sync::watch::Watch`]: [`set`] never blocks and never
//! fails, and [`receiver`] hands out an independent cursor into "the latest
//! value".
//!
//! The net and BLE code reports a status through [`crate::observe::status`],
//! the one caller of [`set`], which also tells the coffee-log pusher. See
//! [`crate::led`] for the bridge task that maps a [`SystemStatus`] to what
//! actually lights up.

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

/// Publishes the current system status. Never blocks, never fails, whether or
/// not anything is listening.
pub(crate) fn set(status: SystemStatus) {
    STATUS.sender().send(status);
}

/// Subscribes to status changes. Returns `None` if more than two receivers
/// are already registered (see [`STATUS`]'s slot count).
pub fn receiver() -> Option<Receiver<'static, CriticalSectionRawMutex, SystemStatus, 3>> {
    STATUS.receiver()
}
