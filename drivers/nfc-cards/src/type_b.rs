//! Decode an ISO/IEC 14443 Type B activation response (PUPI, app data).
//!
//! Everything here is pure interpretation of bytes a reader has already
//! parsed out of an `ATQB` — typically [`pn532_async::TypeBTarget`], for a
//! PN532-based reader — and touches no transport of its own.
//!
//! [`pn532_async::TypeBTarget`]: https://docs.rs/pn532-async/latest/pn532_async/struct.TypeBTarget.html

/// What can be said about an `ATQB`'s Application Data field from the raw
/// bytes alone.
///
/// ISO/IEC 14443-3 leaves the coding of this field to the card issuer: when
/// [`is_iso14443_4`] is true it is meant to hint at an application identifier
/// layered on top, and when it is false the coding is entirely proprietary to
/// whoever issued the card. Either way this crate has no database of issuer
/// encodings, so there is nothing reliable to decode — [`describe`] reports
/// only the bytes themselves and the one observation that needs no such
/// database.
///
/// [`describe`]: describe_application_data
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ApplicationDataInfo {
    /// The field verbatim, most significant byte first — the order it is
    /// reported in `ATQB`.
    pub raw: [u8; 4],
    /// Whether every byte is zero. Some cards leave the field unset when the
    /// application it would describe does not use it; this is the one thing
    /// worth flagging without knowing the issuer's encoding.
    pub is_all_zero: bool,
}

/// Describe an `ATQB`'s Application Data field.
///
/// See [`ApplicationDataInfo`] for why this does not attempt to decode the
/// bytes into anything issuer-specific.
#[must_use]
pub fn describe_application_data(app_data: &[u8; 4]) -> ApplicationDataInfo {
    ApplicationDataInfo {
        raw: *app_data,
        is_all_zero: *app_data == [0; 4],
    }
}

/// Whether an `ATQB`'s Protocol Info marks the card as ISO/IEC 14443-4
/// compliant.
///
/// `protocol_info[1]`'s least significant bit is the `Protocol_Type` bit
/// (ISO/IEC 14443-3): `1` means the card layers ISO/IEC 14443-4 (`T=CL`) on
/// top of the Type B anticollision exchange `ATQB` completes, `0` means the
/// card speaks only a proprietary protocol above Type B.
#[must_use]
pub const fn is_iso14443_4(protocol_info: &[u8; 3]) -> bool {
    protocol_info[1] & 0x01 != 0
}
