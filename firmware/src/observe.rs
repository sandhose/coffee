//! What the board's sources report, and who hears about it.
//!
//! The BLE session, the network tasks, the synthetic machine and the history
//! rings' reader and writer call in here and never a consumer directly. One
//! plain function per kind of fact, holding no state and never blocking; its
//! body is the list of consumers, in delivery order.
//! `coffee-core/tests/observe.rs` compiles this file against recording
//! consumers and pins that order, so it may use nothing but `crate::` functions
//! that test stands in for, `coffee_core` and `jura_protocol`.
//!
//! The counters ([`crate::machine::publish`] and [`crate::machine::publish_care`])
//! do not pass through here: they have one consumer, which announces them
//! itself. Nor does [`crate::demo`], whose brew must reach nothing but the brew tracker.

use coffee_core::record::{Record, RecordView, Ring};
use coffee_core::status::SystemStatus;
use jura_protocol::progress::BrewProgress;
use jura_protocol::stats::Wear;

use crate::{brew, care, machine, push, status};

/// The board's system status, as of now.
///
/// The push reads the care tracker here, so a session reports a poll's
/// [`sample`] before the status that follows from it.
pub fn status(status: SystemStatus) {
    status::set(status);
    push::observe_status(status);
}

/// A BLE session is up.
pub(crate) fn connected() {
    machine::set_connected(true);
}

/// The BLE session is over, whatever ended it. Call before publishing the
/// [`status`] that follows.
///
/// The push tells a machine that switched off from a lost link by the state the
/// session left the brew and care trackers in, so it hears first.
pub(crate) fn disconnected() {
    machine::set_connected(false);
    push::observe_session_end();
    brew::reset();
    care::reset();
}

/// A trusted alert mask.
///
/// Separate from [`sample`] because the session reads PROGRESS in between: the
/// alerts must not wait for that read, nor be lost when it ends the session.
pub(crate) fn alerts(mask: u64) {
    machine::publish_alerts(mask);
    push::observe_alerts(mask);
}

/// One status poll: the mask given to [`alerts`], and the PROGRESS payload read
/// after it, or `None` when there is none to go by.
pub(crate) fn sample(mask: u64, progress: Option<&BrewProgress>) {
    brew::observe(mask, progress);
    care::observe(mask, progress);
}

/// A PROGRESS payload read while the session's answers are still settling, when
/// no mask can be trusted.
pub(crate) fn settling(progress: &BrewProgress) {
    brew::observe_settling(progress);
}

/// The machine's service percentages, moved or not.
///
/// The push hears of them once the snapshot can say which machine they are
/// about and at which total.
pub(crate) fn wear(wear: Wear) {
    if let Some((serial, total)) = machine::publish_wear(wear) {
        push::observe_wear(serial, total, wear);
    }
}

/// A stored record the boot replay read back from `ring`. Call for every one,
/// in the replay's order.
pub(crate) fn record_replayed(ring: Ring, view: RecordView<'_>) {
    push::observe_replayed(ring, view);
}

/// A record the history task handed to its ring, whether or not the flash took
/// it.
pub(crate) fn record_written(record: &Record<'_>) {
    push::observe_written(record);
}

/// One status poll of the synthetic machine (the `sim` feature).
///
/// It reaches neither the push nor the care tracker: the backend must not store
/// alerts no machine raised.
#[allow(dead_code)] // Only the `sim` feature calls it.
pub(crate) fn synthetic(mask: u64, progress: &BrewProgress) {
    machine::publish_alerts(mask);
    brew::observe(mask, Some(progress));
}
