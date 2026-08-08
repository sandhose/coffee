//! Decode a FeliCa poll response (IDm, PMm, system code).
//!
//! Everything here is pure lookup over bytes a reader has already parsed out
//! of a poll response — typically [`pn532_async::FelicaTarget`], for a
//! PN532-based reader — and touches no transport of its own.
//!
//! # Manufacturer codes are not decoded here
//!
//! An IDm's first two bytes are called a "Manufacturer Code" in Sony's FeliCa
//! documentation, but unlike the ISO/IEC 14443 UID prefixes NXP publishes,
//! FeliCa Networks does not publish a public registry mapping these codes to
//! issuers or card products, and the values in circulation are not
//! consistently documented anywhere reliable. A `manufacturer_from_idm`
//! function would therefore be guessing rather than looking anything up, so
//! this module does not provide one; [`system_code_name`] is the identifying
//! information this layer can respond to a card as reliably.
//!
//! [`pn532_async::FelicaTarget`]: https://docs.rs/pn532-async/latest/pn532_async/struct.FelicaTarget.html

/// Look up a human-readable name for a well-known FeliCa system code.
///
/// FeliCa system codes are assigned per service by FeliCa Networks / Sony,
/// and there is no complete public registry of them; this covers only the
/// handful well-established enough in public documentation to name with
/// confidence. The list is **not exhaustive** — a `None` here means "not in
/// this small catalog", not "unassigned" or "invalid".
#[must_use]
pub fn system_code_name(code: u16) -> Option<&'static str> {
    match code {
        0x0003 => Some("JR East Suica / transit (FeliCa Standard)"),
        0x8008 => Some("Octopus (Hong Kong)"),
        0x8005 => Some("IruCa (Kotoden, Japan)"),
        0x88B4 => Some("Edy (Rakuten Edy)"),
        0xFE00 => Some("Common Area / FeliCa Lite"),
        0x12FC => Some("NFC Forum Type 3 Tag (NDEF)"),
        _ => None,
    }
}
