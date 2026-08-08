//! The BLE side of the bridge: what is shared between scanning for the
//! BlueFrog dongle and talking to it.
//!
//! Only the session itself lives here so far (see [`session`]); the scan, the
//! connect and the GATT client construction are still in `src/bin/main.rs`,
//! which owns the radio. What this module holds is what both sides need: the
//! GATT client's shape ([`MAX_SERVICES`]), the UUID conversion, the peer
//! description the scan produces and the session consumes, and the one log
//! line that renders a decoded [`jura::MachineInfo`].

pub mod session;

use defmt::info;
use jura_protocol as jura;
use trouble_host::prelude::*;

/// How many primary services the GATT client can remember.
pub const MAX_SERVICES: usize = 4;

/// `jura_protocol` stores UUIDs as `u128`; 128-bit GATT UUIDs go on the wire
/// little-endian, which is exactly what `Uuid::Uuid128` holds.
pub const fn uuid(raw: u128) -> Uuid {
    Uuid::new_long(raw.to_le_bytes())
}

/// A dongle we found while scanning.
#[derive(Clone, Copy)]
pub struct Peer {
    /// Address kind, as the advertisement reported it.
    pub kind: AddrKind,
    /// The dongle's BLE address, to connect to and to identify the machine by.
    pub addr: BdAddr,
    /// From the advertisement's manufacturer data, when it was present and
    /// long enough. The About characteristic is the authoritative fallback.
    pub info: Option<jura::MachineInfo>,
}

/// Logs a decoded machine description, tagged with where it came from
/// (`scan` for the advertisement, `about` for the characteristic).
pub fn log_machine_info(src: &str, info: &jura::MachineInfo) {
    info!(
        "[{}] key=0x{=u8:02x} bluefrog=V{=u8:02}.{=u8:02} article={=u16} machine={=u16} serial={=u16}",
        src,
        info.key,
        info.bf_ver_major,
        info.bf_ver_minor,
        info.article_number,
        info.machine_number,
        info.serial_number
    );
    match info.prod_date() {
        Some((y, m, d)) => info!("[{}] produced {=u16}-{=u8:02}-{=u8:02}", src, y, m, d),
        None => info!("[{}] production date not set", src),
    }
}
