//! The setup screen's two QR codes, encoded once and kept.
//!
//! [`coffee_screens::provisioning`] draws the codes; this module is where they
//! come from, and the split is deliberate. Everything a screen module must not
//! have is here — three static buffers, the flag that says whether they have
//! been taken, the firmware constants the payloads are built from, and the
//! two `defmt` lines a refusal is worth — leaving the composition beside it
//! made of nothing but its view.
//!
//! The payloads cannot change while the firmware runs: the hotspot's name
//! comes from the hostname, which is read-only after boot, and the passphrase
//! and URL are constants ([`crate::net`]). So this encodes on the first render
//! of the setup screen and hands out the same pair for every one after it.

use core::sync::atomic::{AtomicBool, Ordering};

use defmt::warn;
use embassy_sync::once_lock::OnceLock;
use static_cell::ConstStaticCell;

use coffee_screens::provisioning::{BUFFER_LEN, Codes, PAYLOAD_MAX, Refusal};

use crate::net;

static CODES: OnceLock<Codes<'static>> = OnceLock::new();

/// Whether [`codes`] has already taken the static buffers.
///
/// Separate from [`CODES`] because the two answers differ: a failed encode
/// leaves the cells taken and the lock empty, and taking a
/// [`ConstStaticCell`] twice panics. This is what makes the first call the
/// only one either way.
static ENCODED: AtomicBool = AtomicBool::new(false);

/// The encoded codes, built on the first call and returned from a static
/// afterwards.
///
/// `None` only if a payload did not fit, which for these two payloads means an
/// SSID the configuration store would not have accepted in the first place.
/// The screen draws its text column regardless.
pub(super) fn codes(ap_ssid: &str) -> Option<&'static Codes<'static>> {
    if let Some(codes) = CODES.try_get() {
        return Some(codes);
    }
    if ENCODED.swap(true, Ordering::Relaxed) {
        return None;
    }

    static TEMP: ConstStaticCell<[u8; BUFFER_LEN]> = ConstStaticCell::new([0; BUFFER_LEN]);
    static JOIN_OUT: ConstStaticCell<[u8; BUFFER_LEN]> = ConstStaticCell::new([0; BUFFER_LEN]);
    static URL_OUT: ConstStaticCell<[u8; BUFFER_LEN]> = ConstStaticCell::new([0; BUFFER_LEN]);
    // Static rather than a local: 408 bytes on the stack of a function that
    // already holds two `&'static mut` buffers is exactly the kind of frame
    // the panel code is written to avoid.
    let temp = TEMP.take();

    match Codes::encode(
        ap_ssid,
        net::AP_PASSPHRASE,
        net::AP_URL,
        temp,
        JOIN_OUT.take(),
        URL_OUT.take(),
    ) {
        Ok(codes) => {
            // Infallible: `ENCODED` above means nothing else has reached this
            // line.
            let _ = CODES.init(codes);
            CODES.try_get()
        }
        Err(Refusal::Payload) => {
            warn!(
                "display: the Wi-Fi QR payload does not fit {=usize} bytes",
                PAYLOAD_MAX
            );
            None
        }
        Err(Refusal::Encode(error)) => {
            warn!(
                "display: a QR payload did not fit: {}",
                defmt::Debug2Format(&error)
            );
            None
        }
    }
}
