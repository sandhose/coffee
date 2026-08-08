//! What the scan produces: the advertisement sink the host runner feeds.
//!
//! The scan loop it wakes is [`crate::ble::app`]; the walk over one
//! report's AD structures is [`jura::adv`], where it can be unit-tested.
//! What is left here is the merge: the dongle's name and its manufacturer
//! data arrive in separate reports, and this is what latches them into one
//! [`Peer`].
//!
//! The sink lives in this crate rather than next to the scan loop because it
//! has to: the host runner is a spawned task (see [`crate::ble::start`]) and
//! the handler it borrows must therefore be `'static`.

use core::cell::Cell;

use defmt::{info, warn};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use jura_protocol as jura;
use trouble_host::prelude::*;

use crate::ble::{Peer, log_machine_info};

/// Collects matching advertisement reports for the application loop.
///
/// `EventHandler` callbacks are invoked synchronously from the host's rx
/// runner, so this only latches data and wakes the scan loop; every decision
/// about what to do with a peer is the scan loop's.
///
/// The two halves are deliberately different primitives:
///
/// - [`Self::latch`] is the *merge* state, and only the callback writes it.
///   A `Cell` rather than a `RefCell` because [`Peer`] is `Copy` and every
///   access is a whole-value get or set: there is no borrow to hold, so there
///   is no borrow rule left for the two tasks (the runner and
///   [`crate::ble::app`]) to break.
/// - [`Self::found`] is the *wakeup*, and it fires exactly where the latch
///   changes in a way the scan loop cares about: a new peer, or the second
///   report filling in the first one's missing machine info. That is what
///   lets the loop wait on an event instead of polling every 100 ms — and
///   what makes its merge window an exact deadline rather than a quantised
///   one.
pub struct AdvSink {
    latch: Cell<Option<Peer>>,
    found: Signal<CriticalSectionRawMutex, Peer>,
}

impl AdvSink {
    pub(crate) const fn new() -> Self {
        Self {
            latch: Cell::new(None),
            found: Signal::new(),
        }
    }

    /// Forgets whatever was latched, before a fresh scan.
    pub fn clear(&self) {
        self.latch.set(None);
        // A wakeup nobody collected belongs to the round that ended.
        self.found.reset();
    }

    /// Waits for the next peer worth looking at: the first matching report of
    /// this scan, or the one that completed a peer's machine info.
    pub async fn wait(&self) -> Peer {
        self.found.wait().await
    }

    /// The dongle seen so far this scan, if any.
    pub fn peek(&self) -> Option<Peer> {
        self.latch.get()
    }

    fn consider(&self, kind: AddrKind, addr: BdAddr, data: &[u8]) {
        // The walk over the report's AD structures is protocol, not radio, so
        // it lives in `jura_protocol` where it can be tested on a host. What
        // is left here is the part that needs a clock and a log: merging two
        // reports into one peer.
        let found = jura::adv::parse(data);
        if !found.is_match() {
            return;
        }
        if let Some(short) = found.short_mfg_data {
            warn!(
                "[scan] manufacturer data too short ({} bytes): {=[u8]:02x}",
                short.len(),
                short
            );
        }
        let (name_match, mfg_match, info) = (found.name_match, found.mfg_match, found.info);

        match self.latch.get() {
            // Name and manufacturer data can arrive in separate reports
            // (advertisement vs. scan response); merge them.
            Some(existing) if existing.addr == addr => {
                if existing.info.is_none() && info.is_some() {
                    let merged = Peer { info, ..existing };
                    self.latch.set(Some(merged));
                    if let Some(i) = info {
                        log_machine_info("scan", &i);
                    }
                    // The half the scan loop is waiting for, if it is still
                    // inside its merge window.
                    self.found.signal(merged);
                }
            }
            Some(_) => {}
            None => {
                info!(
                    "[scan] found dongle at {:?} (name match {}, mfg match {})",
                    addr, name_match, mfg_match
                );
                if let Some(i) = info {
                    log_machine_info("scan", &i);
                }
                let peer = Peer { kind, addr, info };
                self.latch.set(Some(peer));
                self.found.signal(peer);
            }
        }
    }
}

impl EventHandler for AdvSink {
    fn on_adv_reports(&self, reports: LeAdvReportsIter) {
        for report in reports {
            match report {
                Ok(r) => self.consider(r.addr_kind, r.addr, r.data),
                Err(_) => warn!("[scan] malformed advertising report"),
            }
        }
    }

    fn on_ext_adv_reports(&self, reports: LeExtAdvReportsIter) {
        for report in reports {
            match report {
                Ok(r) => self.consider(r.addr_kind, r.addr, r.data),
                Err(_) => warn!("[scan] malformed extended advertising report"),
            }
        }
    }
}
