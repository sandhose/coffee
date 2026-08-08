//! What the scan produces: the advertisement sink the host runner feeds.
//!
//! The scan loop itself is still in `src/bin/main.rs`. Only the sink lives
//! here, because it has to: the host runner is a spawned task now (see
//! [`crate::ble::start`]) and the handler it borrows must therefore be
//! `'static` — which means the type has to be nameable from this crate.

use core::cell::RefCell;

use defmt::{info, warn};
use jura_protocol as jura;
use trouble_host::prelude::*;

use crate::ble::{Peer, log_machine_info};

// Advertising data types we look at while scanning.
const AD_SHORTENED_NAME: u8 = 0x08;
const AD_COMPLETE_NAME: u8 = 0x09;
const AD_MANUFACTURER_DATA: u8 = 0xFF;

/// Collects matching advertisement reports for the application loop.
///
/// `EventHandler` callbacks are invoked synchronously from the host's rx
/// runner, so this only latches data; the application polls [`Self::peek`].
///
/// The writer and the reader are two separate tasks now (the runner and
/// [`crate::ble::app`]) rather than two futures of one `select`, which the
/// `RefCell` survives for the same reason it did before: one executor, one
/// core, and no borrow that outlives the statement taking it. Nothing but
/// review enforces that — see REFACTOR.md item 5, which replaces it with a
/// `Signal`.
pub struct AdvSink {
    peer: RefCell<Option<Peer>>,
}

impl AdvSink {
    pub(crate) const fn new() -> Self {
        Self {
            peer: RefCell::new(None),
        }
    }

    /// Forgets whatever was latched, before a fresh scan.
    pub fn clear(&self) {
        *self.peer.borrow_mut() = None;
    }

    /// The dongle seen so far this scan, if any.
    pub fn peek(&self) -> Option<Peer> {
        *self.peer.borrow()
    }

    fn consider(&self, kind: AddrKind, addr: BdAddr, data: &[u8]) {
        let mut name_match = false;
        let mut mfg_match = false;
        let mut info = None;

        let mut rest = data;
        while rest.len() >= 2 {
            let len = rest[0] as usize;
            if len == 0 || len + 1 > rest.len() {
                break;
            }
            let ad_type = rest[1];
            let payload = &rest[2..1 + len];
            match ad_type {
                AD_SHORTENED_NAME | AD_COMPLETE_NAME => {
                    if let Ok(name) = core::str::from_utf8(payload)
                        && name.starts_with(jura::ADV_NAME_PREFIX)
                    {
                        name_match = true;
                    }
                }
                AD_MANUFACTURER_DATA if payload.len() >= 2 => {
                    let company = u16::from_le_bytes([payload[0], payload[1]]);
                    if company == jura::MANUFACTURER_ID {
                        mfg_match = true;
                        info = jura::MachineInfo::parse(&payload[2..]);
                        if info.is_none() {
                            warn!(
                                "[scan] manufacturer data too short ({} bytes): {=[u8]:02x}",
                                payload.len() - 2,
                                &payload[2..]
                            );
                        }
                    }
                }
                _ => {}
            }
            rest = &rest[1 + len..];
        }

        if !(name_match || mfg_match) {
            return;
        }

        let mut slot = self.peer.borrow_mut();
        match slot.as_mut() {
            // Name and manufacturer data can arrive in separate reports
            // (advertisement vs. scan response); merge them.
            Some(existing) if existing.addr == addr => {
                if existing.info.is_none() && info.is_some() {
                    existing.info = info;
                    if let Some(i) = info {
                        log_machine_info("scan", &i);
                    }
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
                *slot = Some(Peer { kind, addr, info });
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
