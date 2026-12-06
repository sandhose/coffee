//! NXP NTAG21x / MIFARE Ultralight (EV1): version, page reads, signature,
//! counter, and the NDEF message most of these tags carry.
//!
//! # The chip family
//!
//! "NTAG21x" and "MIFARE Ultralight" name the same underlying design — a
//! passive ISO/IEC 14443-3 (Type A) memory card, organised as 4-byte pages,
//! with no cryptographic authentication (unlike MIFARE Classic or DESFire).
//! What distinguishes the family members is which optional commands they
//! answer: the original Ultralight predates all of them, Ultralight EV1 and
//! the NTAG21x series add [`GET_VERSION`](CMD_GET_VERSION), and only some
//! chips carry an originality signature or a read counter. This module treats
//! every extra beyond plain [`READ`](CMD_READ) as optional: a chip that NAKs
//! it surfaces a transport error from [`crate::Transceive`], which the
//! per-feature functions propagate but [`scan`] tolerates.
//!
//! # NDEF on a Type 2 Tag
//!
//! These chips are also the NFC Forum's reference "Type 2 Tag" platform. Page
//! 3 is the Capability Container (CC): `E1 <version> <size/8> <access>`. The
//! `E1` magic byte confirms the tag is formatted for NDEF at all, and `size`
//! gives the length of the TLV-structured data area that follows, starting at
//! page 4. Within that area, a `0x03` TLV carries the NDEF message; other TLV
//! tags (NULL padding, lock/memory control, the terminator) are skipped.
//! [`read_ndef`] walks that structure; see its doc comment for the format
//! details and the bounds placed on it.
//!
//! # Command reference
//!
//! Only the four Type 2 Tag commands this module needs are named here; all
//! are single-byte opcodes (plus, for [`READ_SIG`](CMD_READ_SIG) and
//! [`READ_CNT`](CMD_READ_CNT), one parameter byte) sent verbatim as `tx` to
//! [`crate::Transceive::transceive`] — there is no target-selection or
//! framing layer to add, that is the reader's job.

use alloc::vec::Vec;

use crate::{Error, Transceive};

// -- command opcodes ----------------------------------------------------------

/// `GET_VERSION`: report vendor, product and memory-size identification.
/// Not supported by the original (pre-EV1) Ultralight or Ultralight C.
pub const CMD_GET_VERSION: u8 = 0x60;
/// `READ`: return 4 consecutive pages (16 bytes) starting at the given page,
/// wrapping around the end of memory back to page 0.
pub const CMD_READ: u8 = 0x30;
/// `READ_SIG`: return the 32-byte originality (ECC) signature. Only chips
/// with NXP's originality-signature feature answer this; others NAK it.
pub const CMD_READ_SIG: u8 = 0x3C;
/// `READ_CNT`: return one 24-bit NFC counter, little-endian. Only chips with
/// the counter feature enabled answer this; others NAK it.
pub const CMD_READ_CNT: u8 = 0x39;

/// NXP's vendor ID, as reported in [`Version::vendor`]. Every chip this
/// module targets is an NXP part, so a [`get_version`] reply with a different
/// vendor byte is a sign the tag is something else entirely (a clone or a
/// different manufacturer's Type 2 Tag).
pub const VENDOR_NXP: u8 = 0x04;

/// The Capability Container's magic byte (page 3, byte 0) marking the tag as
/// NDEF-formatted per the NFC Forum Type 2 Tag specification.
const CC_NDEF_MAGIC: u8 = 0xE1;
/// The page holding the Capability Container.
const CC_PAGE: u8 = 3;
/// The first page of the Type 2 Tag TLV data area.
const NDEF_DATA_START_PAGE: u8 = 4;
/// Hard ceiling on how much of the data area [`read_ndef`] will fetch,
/// regardless of what the Capability Container claims, to bound the work done
/// for a corrupt or hostile CC. NTAG213 and the Ultralight EV1 parts fit
/// within it; the larger NTAG215 (504 bytes) and NTAG216 (888 bytes) data
/// areas are read only up to this cap, and an NDEF TLV that does not end within
/// it is reported as no message (see [`find_ndef_tlv`]).
const NDEF_DATA_CAP: usize = 256;

/// Type 2 Tag TLV: padding with no length or value; skip one byte and
/// continue.
const TLV_NULL: u8 = 0x00;
/// Type 2 Tag TLV: the NDEF message itself — this is the one [`read_ndef`]
/// extracts. Every other non-[`TLV_NULL`], non-[`TLV_TERMINATOR`] tag —
/// including the lock-control (`0x01`) and memory-control (`0x02`) TLVs, and
/// any tag this module does not otherwise recognise — carries the same
/// length-then-value shape and is simply skipped over by [`find_ndef_tlv`].
const TLV_NDEF_MESSAGE: u8 = 0x03;
/// Type 2 Tag TLV: marks the end of the TLV area; no length or value follows.
const TLV_TERMINATOR: u8 = 0xFE;

// -- GET_VERSION ---------------------------------------------------------------

/// A decoded `GET_VERSION` reply.
///
/// The wire reply is 8 bytes: a fixed `0x00` header (not kept here) followed
/// by the seven fields below, in order. [`product`](Self::product) turns
/// [`product_type`](Self::product_type) and
/// [`storage_size_code`](Self::storage_size_code) into a concrete [`Product`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Version {
    /// Manufacturer ID. [`VENDOR_NXP`] (`0x04`) for every chip this module
    /// names.
    pub vendor: u8,
    /// Product family: `0x04` for NTAG21x, `0x03` for Ultralight EV1.
    pub product_type: u8,
    /// Product subtype; NXP does not document distinct values in current use.
    pub product_subtype: u8,
    /// Major product version (`0x00` or `0x01` for the chips seen in the
    /// field; NXP has not needed to use this field to distinguish variants).
    pub major: u8,
    /// Minor product version.
    pub minor: u8,
    /// Storage-size code. Roughly `2^(code >> 1)` bytes of total memory: the
    /// low bit distinguishes "exactly that power of two" (even code) from
    /// "somewhat more than the next power of two down" (odd code). Treat it
    /// as an identifying fingerprint via [`product`](Self::product) rather
    /// than computing a byte count from it — the individual chip datasheet is
    /// the source of truth for exact page counts.
    pub storage_size_code: u8,
    /// RF protocol type. `0x03` (ISO/IEC 14443-3 compliant) for every chip
    /// this module names.
    pub protocol_type: u8,
}

impl Version {
    /// Parse an 8-byte `GET_VERSION` reply.
    ///
    /// Returns `None` if fewer than 8 bytes were captured; extra trailing
    /// bytes are ignored.
    #[must_use]
    fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 8 {
            return None;
        }
        // bytes[0] is a fixed 0x00 header, not carried in the struct.
        Some(Self {
            vendor: bytes[1],
            product_type: bytes[2],
            product_subtype: bytes[3],
            major: bytes[4],
            minor: bytes[5],
            storage_size_code: bytes[6],
            protocol_type: bytes[7],
        })
    }

    /// Classify the chip from [`product_type`](Self::product_type) and
    /// [`storage_size_code`](Self::storage_size_code).
    ///
    /// Only the combinations NXP has shipped under these names are
    /// recognised; anything else — including a genuine NXP chip newer than
    /// this table — comes back as [`Product::Unknown`] rather than a guess.
    /// [`Product::MifareUltralight`] and [`Product::MifareUltralightC`] can
    /// never actually be produced by this mapping: those chips predate
    /// `GET_VERSION` and simply do not answer it, so a caller only reaches
    /// them (if at all) through [`crate::fingerprint`]'s ATQA/SAK
    /// classification, not through this function. They stay in [`Product`]
    /// so the enum can name every chip the module's doc comments discuss.
    #[must_use]
    pub const fn product(&self) -> Product {
        match (self.product_type, self.storage_size_code) {
            (0x04, 0x0F) => Product::Ntag213,
            (0x04, 0x11) => Product::Ntag215,
            (0x04, 0x13) => Product::Ntag216,
            // MF0UL2101 (128-byte user memory): 2^(0x0E>>1) = 128, exactly.
            (0x03, 0x0E) => Product::UltralightEv1_128,
            // MF0UL1101 (marketed as the "80-byte" EV1): 2^(0x0B>>1) = 32,
            // the "somewhat more than" reading of an odd storage code — the
            // datasheet's 48 bytes of user memory is the exact figure.
            (0x03, 0x0B) => Product::UltralightEv1_80,
            _ => Product::Unknown,
        }
    }
}

/// Report `GET_VERSION` (command [`CMD_GET_VERSION`]) and parse the reply.
///
/// Fails with a transport error (via [`Error::Transport`]) on chips that
/// predate this command — the original Ultralight and Ultralight C. Callers
/// that want to tolerate that, such as [`scan`], should treat any `Err` here
/// as "no version information available" rather than a hard failure.
pub async fn get_version<T: Transceive>(t: &mut T) -> Result<Version, Error<T::Error>> {
    let mut rx = [0_u8; 8];
    // Raw path: 0x60 collides with MIFARE AUTHENTICATE under a PN532's
    // InDataExchange, so this must bypass the reader's command interpretation.
    let n = t.transceive_raw(&[CMD_GET_VERSION], &mut rx).await?;
    Version::parse(&rx[..n]).ok_or(Error::ShortResponse)
}

/// A recognised NTAG21x / MIFARE Ultralight family member.
///
/// See [`Version::product`] for how a [`Version`] maps to this enum, and its
/// doc comment for why [`MifareUltralight`](Self::MifareUltralight) and
/// [`MifareUltralightC`](Self::MifareUltralightC) are listed but never
/// actually returned by that mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[allow(
    non_camel_case_types,
    reason = "these mirror NXP's own marketing names (`Ultralight EV1`, with \
    the memory size that distinguishes the two EV1 parts); spelling out \
    `Ev1128` instead would read as a typo, not a rename."
)]
pub enum Product {
    /// NTAG213: 144 bytes of user memory.
    Ntag213,
    /// NTAG215: 504 bytes of user memory (the size Amiibo figures use).
    Ntag215,
    /// NTAG216: 888 bytes of user memory.
    Ntag216,
    /// MIFARE Ultralight EV1, MF0UL21: 128 bytes of user memory.
    UltralightEv1_128,
    /// MIFARE Ultralight EV1, MF0UL11: 48 bytes of user memory (marketed
    /// alongside the 128-byte part as the smaller "EV1" option).
    UltralightEv1_80,
    /// The original MIFARE Ultralight. Predates `GET_VERSION`; only reachable
    /// via [`crate::fingerprint`], never via [`Version::product`].
    MifareUltralight,
    /// MIFARE Ultralight C. Also predates `GET_VERSION`; same caveat as
    /// [`MifareUltralight`](Self::MifareUltralight).
    MifareUltralightC,
    /// A chip that answered `GET_VERSION` but with a combination this module
    /// does not recognise.
    Unknown,
}

impl Product {
    /// A short human-readable name, suitable for a status line or display.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Ntag213 => "NTAG213",
            Self::Ntag215 => "NTAG215",
            Self::Ntag216 => "NTAG216",
            Self::UltralightEv1_128 => "MIFARE Ultralight EV1 (128 B)",
            Self::UltralightEv1_80 => "MIFARE Ultralight EV1 (48 B)",
            Self::MifareUltralight => "MIFARE Ultralight",
            Self::MifareUltralightC => "MIFARE Ultralight C",
            Self::Unknown => "unknown NTAG/Ultralight variant",
        }
    }
}

// -- page reads, signature, counter --------------------------------------------

/// Read 4 consecutive pages (16 bytes) starting at `start` (command
/// [`CMD_READ`]).
///
/// Per the Type 2 Tag `READ` semantics, reading past the last page wraps
/// around to page 0 rather than failing, so this never needs a "how much
/// memory does this chip have" answer up front.
pub async fn read_pages<T: Transceive>(t: &mut T, start: u8) -> Result<[u8; 16], Error<T::Error>> {
    let mut rx = [0_u8; 16];
    let n = t.transceive(&[CMD_READ, start], &mut rx).await?;
    if n < rx.len() {
        return Err(Error::ShortResponse);
    }
    Ok(rx)
}

/// Read the 32-byte NXP originality (ECC) signature (command
/// [`CMD_READ_SIG`]).
///
/// Not every chip in the family carries this feature; one that doesn't NAKs
/// the command, which surfaces as [`Error::Transport`]. Treat that as "no
/// signature available", not as a reason to distrust the tag otherwise — see
/// [`scan`], which does exactly that.
pub async fn read_signature<T: Transceive>(t: &mut T) -> Result<[u8; 32], Error<T::Error>> {
    let mut rx = [0_u8; 32];
    // Raw path — see `get_version`; the extended commands bypass InDataExchange.
    let n = t.transceive_raw(&[CMD_READ_SIG, 0x00], &mut rx).await?;
    if n < rx.len() {
        return Err(Error::ShortResponse);
    }
    Ok(rx)
}

/// Read one 24-bit NFC counter as a `u32` (command [`CMD_READ_CNT`]).
///
/// `counter` is the counter number the chip exposes (NTAG21x has exactly one,
/// number `0x02`; consult the specific datasheet for others). As with
/// [`read_signature`], an unsupported counter NAKs rather than returning a
/// zero, and [`scan`] tolerates that.
pub async fn read_counter<T: Transceive>(t: &mut T, counter: u8) -> Result<u32, Error<T::Error>> {
    let mut rx = [0_u8; 3];
    // Raw path — 0x39 collides with MIFARE DECREMENT under InDataExchange.
    let n = t.transceive_raw(&[CMD_READ_CNT, counter], &mut rx).await?;
    if n < rx.len() {
        return Err(Error::ShortResponse);
    }
    Ok(u32::from(rx[0]) | (u32::from(rx[1]) << 8) | (u32::from(rx[2]) << 16))
}

// -- NDEF -----------------------------------------------------------------------

/// Locate the NDEF-message TLV's value within a Type 2 Tag data area.
///
/// Walks the TLV chain from the start of `data`: [`TLV_NULL`] bytes are
/// single-byte padding and are skipped; [`TLV_TERMINATOR`] ends the walk with
/// no message found; the lock-control (`0x01`), memory-control (`0x02`) and
/// any other reserved tag carry a length and value that are skipped as a
/// block; [`TLV_NDEF_MESSAGE`] is the one whose value is returned.
///
/// The length field is either one byte, or — when that byte is `0xFF` — two
/// more big-endian bytes, per the Type 2 Tag TLV format. Every step advances
/// past at least the tag byte and its length field, so the walk always
/// terminates within `data.len()` iterations even on adversarial input; a
/// length that would run past the end of `data` is treated as truncation and
/// stops the walk (returning `None`) rather than returning a partial value.
fn find_ndef_tlv(data: &[u8]) -> Option<&[u8]> {
    let mut i = 0_usize;
    while i < data.len() {
        let tag = data[i];
        if tag == TLV_NULL {
            i += 1;
            continue;
        }
        if tag == TLV_TERMINATOR {
            break;
        }

        let &len_byte = data.get(i + 1)?;
        let (len, value_start) = if len_byte == 0xFF {
            let &hi = data.get(i + 2)?;
            let &lo = data.get(i + 3)?;
            ((usize::from(hi) << 8) | usize::from(lo), i + 4)
        } else {
            (usize::from(len_byte), i + 2)
        };

        let value_end = value_start.checked_add(len)?;
        if value_end > data.len() {
            break;
        }

        if tag == TLV_NDEF_MESSAGE {
            return Some(&data[value_start..value_end]);
        }
        i = value_end;
    }
    None
}

/// Read and decode the NDEF message from a Type 2 Tag's data area, if any.
///
/// Reads page 3 (the Capability Container) to confirm the tag is
/// NDEF-formatted (magic byte [`CC_NDEF_MAGIC`]) and to learn the data area's
/// size (`CC[2] * 8` bytes, capped at [`NDEF_DATA_CAP`]); then reads that
/// many bytes starting at page 4 in 16-byte ([`read_pages`]) chunks, and
/// walks the Type 2 Tag TLV structure (see [`find_ndef_tlv`]) to find the
/// NDEF-message TLV.
///
/// Returns `Ok(None)` — not an error — whenever there is legitimately no
/// message to hand back: the CC magic byte is missing, the declared data area
/// is empty, no NDEF TLV is found, or the TLV's value is empty. A read
/// failure partway through the data area (the CC having claimed more space
/// than the chip actually has, for instance) is treated the same way: the
/// walk proceeds with whatever was fetched rather than failing the whole
/// call, since a truncated read is exactly the kind of thing a real,
/// non-hostile tag can present when its CC is slightly wrong. Only a failure
/// reading the Capability Container itself, or a message that decodes
/// incorrectly ([`crate::ndef::DecodeError`], mapped to [`Error::BadResponse`]),
/// is reported as an error.
pub async fn read_ndef<T: Transceive>(
    t: &mut T,
) -> Result<Option<crate::ndef::Message>, Error<T::Error>> {
    let cc = read_pages(t, CC_PAGE).await?;
    if cc[0] != CC_NDEF_MAGIC {
        return Ok(None);
    }
    let data_area_len = (usize::from(cc[2]) * 8).min(NDEF_DATA_CAP);
    if data_area_len == 0 {
        return Ok(None);
    }

    let mut buf: Vec<u8> = Vec::with_capacity(data_area_len);
    let mut page = NDEF_DATA_START_PAGE;
    // `data_area_len <= NDEF_DATA_CAP` and each pass appends up to 16 bytes,
    // so this always terminates within `NDEF_DATA_CAP / 16` iterations.
    while buf.len() < data_area_len {
        let chunk = match read_pages(t, page).await {
            Ok(chunk) => chunk,
            Err(_) => break,
        };
        let remaining = data_area_len - buf.len();
        let take = remaining.min(chunk.len());
        buf.extend_from_slice(&chunk[..take]);
        page = page.saturating_add(4);
    }

    let Some(value) = find_ndef_tlv(&buf) else {
        return Ok(None);
    };
    if value.is_empty() {
        return Ok(None);
    }
    crate::ndef::decode(value)
        .map(Some)
        .map_err(|_| Error::BadResponse)
}

// -- scan -------------------------------------------------------------------

/// Everything [`scan`] could gather from a card, for display.
///
/// There is no derived [`defmt::Format`] here (unlike most of this module's
/// types): [`ndef`](Self::ndef) holds a [`crate::ndef::Message`], which owns
/// `Vec`-backed data; see [`crate::ndef::Record`] for why that disqualifies a
/// type from that derive.
pub struct Scan {
    /// The `GET_VERSION` reply, if the chip supports the command.
    pub version: Option<Version>,
    /// The chip family, from [`Version::product`] — [`Product::Unknown`] if
    /// [`version`](Self::version) is `None`, since there is then nothing to
    /// classify.
    pub product: Product,
    /// The originality signature, if the chip supports [`CMD_READ_SIG`].
    pub signature: Option<[u8; 32]>,
    /// The NFC counter (number `0x02`), if the chip supports [`CMD_READ_CNT`].
    pub counter: Option<u32>,
    /// The decoded NDEF message, if the tag carries one.
    pub ndef: Option<crate::ndef::Message>,
}

/// Read everything this module knows how to read, for display.
///
/// This is the module's primary entry point. Every part is best-effort: a
/// feature the chip lacks, or any failed exchange, contributes `None` rather
/// than aborting, so `scan` always returns `Ok` with whatever it managed to
/// gather.
///
/// Command order matters, because a NAK halts the tag. Many Ultralight/NTAG
/// clones (and some genuine chips for features they omit) answer an unsupported
/// command — commonly [`read_signature`] or [`read_counter`] — with a NAK, and
/// per the Type 2 Tag state machine a NAK drops the PICC into HALT, where it
/// ignores every further command until it is reselected. Nothing at this layer
/// can reselect (that is the reader's job, below [`Transceive`]). So
/// [`get_version`] and the plain-`READ`-based [`read_ndef`] run first, and the
/// ones most likely to NAK ([`read_signature`], [`read_counter`]) run last,
/// where a halt they trigger can no longer take out anything else. Each is
/// also wrapped so its own failure stays local. The exception is the original
/// Ultralight and Ultralight C, which predate `GET_VERSION`: its failure halts
/// them before [`read_ndef`] runs, so their `ndef` comes back `None`.
pub async fn scan<T: Transceive>(t: &mut T) -> Result<Scan, Error<T::Error>> {
    let version = get_version(t).await.ok();
    let product = version.as_ref().map_or(Product::Unknown, Version::product);
    // Plain READ, ahead of the reads likely to NAK and halt the card. Tolerate
    // its failure too, so one stubborn tag never fails the whole scan.
    let ndef = read_ndef(t).await.unwrap_or(None);
    // Most likely to NAK on clones; kept last for that reason.
    let signature = read_signature(t).await.ok();
    let counter = read_counter(t, 0x02).await.ok();

    Ok(Scan {
        version,
        product,
        signature,
        counter,
        ndef,
    })
}

#[cfg(test)]
mod tests {
    use super::{Product, Version, find_ndef_tlv};

    /// A representative NTAG213 `GET_VERSION` reply (header + 7 fields).
    const NTAG213_VERSION: [u8; 8] = [0x00, 0x04, 0x04, 0x02, 0x01, 0x00, 0x0F, 0x03];

    #[test]
    fn parses_ntag213_version() {
        let version = Version::parse(&NTAG213_VERSION).expect("8 bytes parse");
        assert_eq!(version.vendor, 0x04);
        assert_eq!(version.product_type, 0x04);
        assert_eq!(version.storage_size_code, 0x0F);
        assert_eq!(version.product(), Product::Ntag213);
    }

    #[test]
    fn short_reply_does_not_parse() {
        assert!(Version::parse(&NTAG213_VERSION[..7]).is_none());
    }

    #[test]
    fn maps_known_products() {
        let cases = [
            (0x04, 0x0F, Product::Ntag213),
            (0x04, 0x11, Product::Ntag215),
            (0x04, 0x13, Product::Ntag216),
            (0x03, 0x0E, Product::UltralightEv1_128),
            (0x03, 0x0B, Product::UltralightEv1_80),
            (0x04, 0x00, Product::Unknown),
        ];
        for (product_type, storage_size_code, expected) in cases {
            let version = Version {
                vendor: 0x04,
                product_type,
                product_subtype: 0x02,
                major: 0x01,
                minor: 0x00,
                storage_size_code,
                protocol_type: 0x03,
            };
            assert_eq!(version.product(), expected);
        }
    }

    #[test]
    fn product_names_are_non_empty() {
        for product in [
            Product::Ntag213,
            Product::Ntag215,
            Product::Ntag216,
            Product::UltralightEv1_128,
            Product::UltralightEv1_80,
            Product::MifareUltralight,
            Product::MifareUltralightC,
            Product::Unknown,
        ] {
            assert!(!product.name().is_empty());
        }
    }

    #[test]
    fn finds_ndef_tlv_after_null_padding() {
        // NULL, NULL, NDEF TLV ("hi"), terminator.
        let data = [0x00, 0x00, 0x03, 0x02, b'h', b'i', 0xFE];
        assert_eq!(find_ndef_tlv(&data), Some(&data[4..6]));
    }

    #[test]
    fn skips_lock_control_tlv() {
        // Lock control TLV (3-byte value), then NDEF TLV ("x").
        let data = [0x01, 0x03, 0xAA, 0xBB, 0xCC, 0x03, 0x01, b'x', 0xFE];
        assert_eq!(find_ndef_tlv(&data), Some(&data[7..8]));
    }

    #[test]
    fn handles_three_byte_length_form() {
        // NDEF TLV with the 0xFF-prefixed 2-byte big-endian length, value len 2.
        let data = [0x03, 0xFF, 0x00, 0x02, b'a', b'b'];
        assert_eq!(find_ndef_tlv(&data), Some(&data[4..6]));
    }

    #[test]
    fn no_ndef_tlv_returns_none() {
        let data = [0x00, 0xFE];
        assert_eq!(find_ndef_tlv(&data), None);
    }

    #[test]
    fn truncated_length_stops_without_panicking() {
        // Claims a 10-byte value but only 2 bytes follow.
        let data = [0x03, 0x0A, b'a', b'b'];
        assert_eq!(find_ndef_tlv(&data), None);
    }
}
