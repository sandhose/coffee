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
/// The largest data area [`read_ndef`] will walk: NTAG216's 888 bytes of user
/// memory, the most of any chip in [`Product`]. A Capability Container
/// claiming more is clamped to this, and an NDEF TLV that ends beyond it is
/// [`Error::Unsupported`]. It also keeps every page [`read_ndef`] addresses
/// within the first 256, which a one-byte `READ` address can reach without
/// `SECTOR_SELECT`.
const NDEF_DATA_CAP: usize = 888;
const _: () = assert!(NDEF_DATA_START_PAGE as usize + NDEF_DATA_CAP / 4 <= 0xFF);

/// Type 2 Tag TLV: padding with no length or value; skip one byte and
/// continue.
const TLV_NULL: u8 = 0x00;
/// Type 2 Tag TLV: the NDEF message itself — this is the one [`read_ndef`]
/// extracts. Every other non-[`TLV_NULL`], non-[`TLV_TERMINATOR`] tag —
/// including the lock-control (`0x01`) and memory-control (`0x02`) TLVs, and
/// any tag this module does not otherwise recognise — carries the same
/// length-then-value shape and is skipped over by [`walk_tlvs`].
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

    /// Bytes of user memory from page 4, per the chip's datasheet; `None` for
    /// [`Unknown`](Self::Unknown). A Type 2 Tag data area never extends past
    /// it: the pages after it hold lock bytes, configuration and passwords.
    #[must_use]
    pub const fn user_memory(&self) -> Option<usize> {
        match self {
            Self::Ntag213 | Self::MifareUltralightC => Some(144),
            Self::Ntag215 => Some(504),
            Self::Ntag216 => Some(888),
            Self::UltralightEv1_128 => Some(128),
            Self::UltralightEv1_80 | Self::MifareUltralight => Some(48),
            Self::Unknown => None,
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

/// Where a walk of the TLV area got to, given the bytes fetched so far.
#[derive(Debug, PartialEq, Eq)]
enum Walk {
    /// The NDEF TLV's value spans `start..end` of the data area; `end` may lie
    /// beyond both the fetched bytes and the data area.
    Ndef { start: usize, end: usize },
    /// A terminator, or the end of the data area, came before any NDEF TLV.
    Absent,
    /// The TLV starting at `at` cannot be parsed until bytes up to `need` are
    /// fetched; `need` is within the data area.
    More { at: usize, need: usize },
    /// A TLV's length field, or a non-NDEF TLV's value, runs past the end of
    /// the data area.
    Overrun,
}

/// Walk the Type 2 Tag TLV chain in `data` from offset `at`, treating the
/// first `area_len` bytes as the data area.
///
/// [`TLV_NULL`] is one byte of padding; [`TLV_TERMINATOR`] ends the walk; the
/// lock-control (`0x01`), memory-control (`0x02`) and any other tag carry a
/// length and value that are skipped as a block; [`TLV_NDEF_MESSAGE`] stops the
/// walk with its value's position. The length field is one byte, or `0xFF`
/// followed by two big-endian bytes. Every step advances by at least one byte,
/// so the walk ends within `area_len` steps on any input.
fn walk_tlvs(data: &[u8], mut at: usize, area_len: usize) -> Walk {
    let more = |at: usize, need: usize| {
        if need > area_len {
            Walk::Overrun
        } else {
            Walk::More { at, need }
        }
    };
    while at < area_len {
        let Some(&tag) = data.get(at) else {
            return more(at, at + 1);
        };
        if tag == TLV_NULL {
            at += 1;
            continue;
        }
        if tag == TLV_TERMINATOR {
            return Walk::Absent;
        }

        let Some(&len_byte) = data.get(at + 1) else {
            return more(at, at + 2);
        };
        let (len, value_start) = if len_byte == 0xFF {
            let (Some(&hi), Some(&lo)) = (data.get(at + 2), data.get(at + 3)) else {
                return more(at, at + 4);
            };
            (usize::from(u16::from_be_bytes([hi, lo])), at + 4)
        } else {
            (usize::from(len_byte), at + 2)
        };
        let value_end = value_start + len;

        if tag == TLV_NDEF_MESSAGE {
            return Walk::Ndef {
                start: value_start,
                end: value_end,
            };
        }
        if value_end > area_len {
            return Walk::Overrun;
        }
        at = value_end;
    }
    Walk::Absent
}

/// The data area bytes fetched so far, starting at page 4.
struct DataArea {
    bytes: Vec<u8>,
}

impl DataArea {
    /// Fetch pages until at least `need` bytes are held, reading no page past
    /// the one holding byte `need - 1`. A `READ` always returns 4 pages, so the
    /// last one starts early enough to end on that page and drops the overlap.
    async fn fetch<T: Transceive>(
        &mut self,
        t: &mut T,
        need: usize,
    ) -> Result<(), Error<T::Error>> {
        while self.bytes.len() < need {
            // `bytes` only ever grows by whole pages.
            let next = self.bytes.len() / 4;
            let last = need.div_ceil(4) - 1;
            let start = next.min(last.saturating_sub(3));
            let page = u8::try_from(usize::from(NDEF_DATA_START_PAGE) + start)
                .map_err(|_| Error::BadResponse)?;
            let chunk = read_pages(t, page).await?;
            self.bytes.extend_from_slice(&chunk[(next - start) * 4..]);
        }
        Ok(())
    }
}

/// Read and decode the NDEF message from a Type 2 Tag's data area, if any.
///
/// Reads page 3, the Capability Container, to confirm the tag is
/// NDEF-formatted (magic byte [`CC_NDEF_MAGIC`]) and learn the data area's size
/// (`CC[2] * 8` bytes, clamped to [`NDEF_DATA_CAP`]). It then walks the TLV
/// chain from page 4, fetching pages only as far as the walk needs: the reads
/// stop at the last page of the NDEF TLV, or at the terminator, and never go
/// past the data area the CC declares. A CC that overstates the chip's memory
/// is harmless as long as the TLVs are well formed.
///
/// Reserved areas that a lock- or memory-control TLV places inside the data
/// area are not skipped; NTAG21x and MIFARE Ultralight keep their lock and
/// configuration pages after it.
///
/// Returns `Ok(None)` when there is no message: the CC magic byte is missing,
/// the declared data area is empty, a terminator or the end of the data area
/// comes before any NDEF TLV, or the NDEF TLV is empty. Errors:
///
/// - [`Error::BadResponse`]: a TLV runs past the data area the CC declares, or
///   the NDEF message does not decode.
/// - [`Error::Unsupported`]: the NDEF TLV fits the declared data area but ends
///   beyond [`NDEF_DATA_CAP`].
/// - [`Error::Transport`] or [`Error::ShortResponse`]: any `READ`, including
///   one partway through the message, failed or came back short. Nothing is
///   decoded from a partial read.
pub async fn read_ndef<T: Transceive>(
    t: &mut T,
) -> Result<Option<crate::ndef::Message>, Error<T::Error>> {
    Ok(read_ndef_tlv(t).await?.map(|(message, _)| message))
}

/// [`read_ndef`], also returning where the NDEF TLV's value ends, as an offset
/// into the data area.
async fn read_ndef_tlv<T: Transceive>(
    t: &mut T,
) -> Result<Option<(crate::ndef::Message, usize)>, Error<T::Error>> {
    let cc = read_pages(t, CC_PAGE).await?;
    if cc[0] != CC_NDEF_MAGIC {
        return Ok(None);
    }
    let declared_len = usize::from(cc[2]) * 8;
    let area_len = declared_len.min(NDEF_DATA_CAP);
    if area_len == 0 {
        return Ok(None);
    }

    // The CC read returned pages 3 to 6; pages 4 to 6 open the data area.
    let mut area = DataArea {
        bytes: cc[4..].to_vec(),
    };
    let mut at = 0;
    let (start, end) = loop {
        match walk_tlvs(&area.bytes, at, area_len) {
            Walk::Ndef { start, end } => break (start, end),
            Walk::Absent => return Ok(None),
            Walk::Overrun => return Err(Error::BadResponse),
            Walk::More { at: resume, need } => {
                at = resume;
                area.fetch(t, need).await?;
            }
        }
    };
    if end > declared_len {
        return Err(Error::BadResponse);
    }
    if end > area_len {
        return Err(Error::Unsupported);
    }
    if start == end {
        return Ok(None);
    }
    area.fetch(t, end).await?;
    crate::ndef::decode(&area.bytes[start..end])
        .map(|message| Some((message, end)))
        .map_err(|_| Error::BadResponse)
}

// -- scan -------------------------------------------------------------------

/// Everything [`scan`] could gather from a card, for display.
///
/// There is no derived [`defmt::Format`] here (unlike most of this module's
/// types): [`ndef`](Self::ndef) holds a [`crate::ndef::Message`], which owns
/// `Vec`-backed data; see [`crate::ndef::Record`] for why that disqualifies a
/// type from that derive.
pub struct Scan<E> {
    /// The `GET_VERSION` reply, if the chip answered it.
    pub version: Option<Version>,
    /// The chip family, from [`Version::product`] — [`Product::Unknown`] if
    /// [`version`](Self::version) is `None`, since there is then nothing to
    /// classify.
    pub product: Product,
    /// The originality signature, if the chip answered [`CMD_READ_SIG`].
    pub signature: Option<[u8; 32]>,
    /// The NFC counter (number `0x02`), if the chip answered [`CMD_READ_CNT`].
    pub counter: Option<u32>,
    /// What [`read_ndef`] returned, with one more check once the chip is
    /// identified: an NDEF TLV that ends beyond the chip's
    /// [`user_memory`](Product::user_memory) is [`Error::BadResponse`].
    pub ndef: Result<Option<crate::ndef::Message>, Error<E>>,
}

/// Read everything this module knows how to read, for display.
///
/// This is the module's primary entry point. Every part is best-effort: a
/// feature the chip lacks, or any failed exchange, shows up in its own field
/// and does not stop the others.
///
/// Command order matters, because a NAK halts the tag: per the Type 2 Tag
/// state machine the PICC then ignores every command until it is reselected,
/// and nothing at this layer can reselect (that is the reader's job, below
/// [`Transceive`]). So the commands run from most to least widely supported:
///
/// 1. [`read_ndef`], which uses only `READ`, the one command every Type 2 Tag
///    answers, including the original Ultralight and Ultralight C.
/// 2. [`get_version`], which those two predate and NAK.
/// 3. [`read_signature`] and [`read_counter`], which some chips and many
///    clones NAK (the NTAG21x counter answers only when enabled in its
///    configuration). They are skipped when `GET_VERSION` failed, as the tag
///    is then halted.
///
/// The NDEF read comes before the chip is identified, so it is bounded only by
/// the Capability Container and the TLVs; the check against the chip's user
/// memory happens afterwards (see [`Scan::ndef`]). A read that NAKs halts the
/// tag, and every later field comes back empty.
pub async fn scan<T: Transceive>(t: &mut T) -> Scan<T::Error> {
    let ndef = read_ndef_tlv(t).await;
    let version = get_version(t).await.ok();
    let product = version.as_ref().map_or(Product::Unknown, Version::product);
    let (signature, counter) = if version.is_some() {
        let signature = read_signature(t).await.ok();
        (signature, read_counter(t, 0x02).await.ok())
    } else {
        (None, None)
    };

    let ndef = ndef.and_then(|found| match (found, product.user_memory()) {
        (Some((_, end)), Some(user_memory)) if end > user_memory => Err(Error::BadResponse),
        (found, _) => Ok(found.map(|(message, _)| message)),
    });

    Scan {
        version,
        product,
        signature,
        counter,
        ndef,
    }
}

#[cfg(test)]
mod tests {
    use super::{Product, Version, Walk, walk_tlvs};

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
        assert_eq!(
            walk_tlvs(&data, 0, data.len()),
            Walk::Ndef { start: 4, end: 6 }
        );
    }

    #[test]
    fn skips_lock_control_tlv() {
        // Lock control TLV (3-byte value), then NDEF TLV ("x").
        let data = [0x01, 0x03, 0xAA, 0xBB, 0xCC, 0x03, 0x01, b'x', 0xFE];
        assert_eq!(
            walk_tlvs(&data, 0, data.len()),
            Walk::Ndef { start: 7, end: 8 }
        );
    }

    #[test]
    fn handles_three_byte_length_form() {
        // NDEF TLV with the 0xFF-prefixed 2-byte big-endian length, value len 2.
        let data = [0x03, 0xFF, 0x00, 0x02, b'a', b'b'];
        assert_eq!(
            walk_tlvs(&data, 0, data.len()),
            Walk::Ndef { start: 4, end: 6 }
        );
    }

    #[test]
    fn no_ndef_tlv_returns_none() {
        let data = [0x00, 0xFE];
        assert_eq!(walk_tlvs(&data, 0, data.len()), Walk::Absent);
    }

    #[test]
    fn asks_for_more_until_the_header_is_fetched() {
        // A lock control TLV fills the 8 fetched bytes of a 16-byte area.
        let data = [0x01, 0x06, 0, 0, 0, 0, 0, 0];
        assert_eq!(walk_tlvs(&data, 0, 16), Walk::More { at: 8, need: 9 });
        assert_eq!(
            walk_tlvs(&[0x03, 0xFF, 0x01], 0, 16),
            Walk::More { at: 0, need: 4 }
        );
    }

    #[test]
    fn header_past_the_area_is_an_overrun() {
        assert_eq!(walk_tlvs(&[0x00, 0x03], 0, 2), Walk::Overrun);
    }
}

#[cfg(test)]
mod tag_tests {
    use alloc::vec;
    use alloc::vec::Vec;
    use core::pin::pin;
    use core::task::{Context, Poll, Waker};

    use super::{CMD_GET_VERSION, CMD_READ, CMD_READ_CNT, CMD_READ_SIG, Product, read_ndef, scan};
    use crate::{Error, Transceive};

    /// The tag NAKed, or the exchange failed below the card.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct Nak;

    /// A Type 2 Tag in memory, answering the way an NTAG21x does: `READ` rolls
    /// over past the last page but NAKs a start page beyond it, and any NAK
    /// halts the tag until the end of the test.
    struct MockTag {
        memory: Vec<u8>,
        version: Option<[u8; 8]>,
        signature: bool,
        counter: bool,
        halted: bool,
        /// Exchanges left before the transport fails; `None` never fails.
        exchanges_left: Option<usize>,
        /// Answer a `READ` of this page with only 8 bytes.
        short_read_page: Option<u8>,
        log: Vec<[u8; 2]>,
    }

    impl MockTag {
        fn new(memory: Vec<u8>) -> Self {
            Self {
                memory,
                version: None,
                signature: false,
                counter: false,
                halted: false,
                exchanges_left: None,
                short_read_page: None,
                log: Vec::new(),
            }
        }

        fn pages(&self) -> usize {
            self.memory.len() / 4
        }

        fn read_starts(&self) -> Vec<u8> {
            self.log
                .iter()
                .filter(|cmd| cmd[0] == CMD_READ)
                .map(|cmd| cmd[1])
                .collect()
        }

        /// The highest page any `READ` returned, counting the 4-page span.
        fn highest_page_read(&self) -> usize {
            self.read_starts()
                .iter()
                .map(|&p| usize::from(p) + 3)
                .max()
                .unwrap_or(0)
        }

        fn nak(&mut self) -> Result<usize, Nak> {
            self.halted = true;
            Err(Nak)
        }
    }

    impl Transceive for MockTag {
        type Error = Nak;

        async fn transceive(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<usize, Nak> {
            self.log.push([tx[0], tx.get(1).copied().unwrap_or(0)]);
            if let Some(left) = self.exchanges_left.as_mut() {
                if *left == 0 {
                    return Err(Nak);
                }
                *left -= 1;
            }
            if self.halted {
                return Err(Nak);
            }
            match tx[0] {
                CMD_READ => {
                    let start = usize::from(tx[1]);
                    if start >= self.pages() {
                        return self.nak();
                    }
                    let n = if self.short_read_page == Some(tx[1]) {
                        8
                    } else {
                        16
                    };
                    for (i, byte) in rx[..n].iter_mut().enumerate() {
                        *byte = self.memory[(start * 4 + i) % self.memory.len()];
                    }
                    Ok(n)
                }
                CMD_GET_VERSION => match self.version {
                    Some(version) => {
                        rx[..8].copy_from_slice(&version);
                        Ok(8)
                    }
                    None => self.nak(),
                },
                CMD_READ_SIG if self.signature => {
                    rx[..32].fill(0x5A);
                    Ok(32)
                }
                CMD_READ_CNT if self.counter => {
                    rx[..3].copy_from_slice(&[0x07, 0x00, 0x00]);
                    Ok(3)
                }
                _ => self.nak(),
            }
        }
    }

    /// Drive a future that never waits; the mock answers synchronously.
    fn block_on<F: Future>(future: F) -> F::Output {
        let mut future = pin!(future);
        match future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(output) => output,
            Poll::Pending => panic!("the mock transport never pends"),
        }
    }

    struct Layout {
        total_pages: usize,
        cc_size: u8,
        version: Option<[u8; 8]>,
    }

    /// Total pages, CC data-area byte and `GET_VERSION` reply, per datasheet.
    const NTAG213: Layout = Layout {
        total_pages: 45,
        cc_size: 0x12,
        version: Some([0x00, 0x04, 0x04, 0x02, 0x01, 0x00, 0x0F, 0x03]),
    };
    const NTAG215: Layout = Layout {
        total_pages: 135,
        cc_size: 0x3E,
        version: Some([0x00, 0x04, 0x04, 0x02, 0x01, 0x00, 0x11, 0x03]),
    };
    const NTAG216: Layout = Layout {
        total_pages: 231,
        cc_size: 0x6D,
        version: Some([0x00, 0x04, 0x04, 0x02, 0x01, 0x00, 0x13, 0x03]),
    };
    /// The original MIFARE Ultralight: 16 pages, no `GET_VERSION`.
    const ULTRALIGHT: Layout = Layout {
        total_pages: 16,
        cc_size: 0x06,
        version: None,
    };

    /// A tag of `layout` with `cc_size` in its CC and `tlvs` at page 4. Bytes
    /// outside the TLV area are `0xEE`, so reading them shows up in a value.
    fn tag_with_cc(layout: &Layout, cc_size: u8, tlvs: &[u8]) -> MockTag {
        let mut memory = vec![0xEE; layout.total_pages * 4];
        memory[12..16].copy_from_slice(&[0xE1, 0x10, cc_size, 0x00]);
        memory[16..16 + tlvs.len()].copy_from_slice(tlvs);
        let mut tag = MockTag::new(memory);
        tag.version = layout.version;
        tag
    }

    fn tag(layout: &Layout, tlvs: &[u8]) -> MockTag {
        tag_with_cc(layout, layout.cc_size, tlvs)
    }

    /// A one-record NDEF message (a Text record) exactly `len` bytes long.
    fn message(len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        if len - 4 <= 255 {
            out.extend_from_slice(&[0xD1, 0x01, (len - 4) as u8, b'T']);
        } else {
            out.extend_from_slice(&[0xC1, 0x01]);
            out.extend_from_slice(&((len - 7) as u32).to_be_bytes());
            out.push(b'T');
        }
        out.extend_from_slice(&[0x02, b'e', b'n']);
        out.resize(len, b'a');
        out
    }

    /// An NDEF TLV around `value`, in the 3-byte length form when it must be.
    fn ndef_tlv(value: &[u8]) -> Vec<u8> {
        let mut out = vec![0x03];
        if value.len() < 0xFF {
            out.push(value.len() as u8);
        } else {
            out.push(0xFF);
            out.extend_from_slice(&(value.len() as u16).to_be_bytes());
        }
        out.extend_from_slice(value);
        out
    }

    fn with_terminator(mut tlvs: Vec<u8>) -> Vec<u8> {
        tlvs.push(0xFE);
        tlvs
    }

    /// The text of the single Text record `read_ndef` returned.
    fn text_len(tag: &mut MockTag) -> usize {
        let message = block_on(read_ndef(tag))
            .expect("read succeeds")
            .expect("a message");
        assert_eq!(message.records.len(), 1);
        message.records[0]
            .as_text()
            .expect("a Text record")
            .text
            .len()
    }

    #[test]
    fn reads_a_message_filling_an_ntag213() {
        // 144-byte area: 2-byte TLV header + message + terminator.
        let msg = message(141);
        let mut tag = tag(&NTAG213, &with_terminator(ndef_tlv(&msg)));
        assert_eq!(text_len(&mut tag), 141 - 7);
        assert!(tag.highest_page_read() <= 39, "{:?}", tag.read_starts());
    }

    #[test]
    fn reads_a_message_filling_an_ntag215() {
        // 496-byte area: 4-byte TLV header + message + terminator.
        let msg = message(491);
        let mut tag = tag(&NTAG215, &with_terminator(ndef_tlv(&msg)));
        assert_eq!(text_len(&mut tag), 491 - 10);
        assert!(tag.highest_page_read() < 4 + 496 / 4);
    }

    #[test]
    fn reads_a_message_filling_an_ntag216() {
        // 872-byte area: 4-byte TLV header + message + terminator.
        let msg = message(867);
        let mut tag = tag(&NTAG216, &with_terminator(ndef_tlv(&msg)));
        assert_eq!(text_len(&mut tag), 867 - 10);
        assert!(tag.highest_page_read() < 4 + 872 / 4);
    }

    #[test]
    fn three_byte_length_form_below_255() {
        let msg = message(20);
        let mut tlvs = vec![0x03, 0xFF, 0x00, 20];
        tlvs.extend_from_slice(&msg);
        let mut tag = tag(&NTAG213, &with_terminator(tlvs));
        assert_eq!(text_len(&mut tag), 13);
    }

    #[test]
    fn message_longer_than_the_cap_is_an_error() {
        // A 2040-byte Type 2 Tag (CC 0xFF), larger than any chip in `Product`.
        let layout = Layout {
            total_pages: 4 + 2040 / 4 + 4,
            cc_size: 0xFF,
            version: None,
        };
        let msg = message(1200);
        let mut tag = tag(&layout, &with_terminator(ndef_tlv(&msg)));
        assert_eq!(block_on(read_ndef(&mut tag)), Err(Error::Unsupported));
    }

    #[test]
    fn ndef_tlv_running_past_the_data_area_is_an_error() {
        // A 200-byte value declared on a 144-byte data area.
        let mut tlvs = vec![0x03, 200];
        tlvs.extend_from_slice(&message(140));
        let mut tag = tag(&NTAG213, &tlvs);
        assert_eq!(block_on(read_ndef(&mut tag)), Err(Error::BadResponse));
        assert!(tag.highest_page_read() <= 39);
    }

    #[test]
    fn other_tlv_running_past_the_data_area_is_an_error() {
        let mut tag = tag(&NTAG213, &[0x00, 0x01, 0xFF, 0x01, 0x00]);
        assert_eq!(block_on(read_ndef(&mut tag)), Err(Error::BadResponse));
    }

    #[test]
    fn skips_null_lock_and_memory_control_tlvs() {
        let mut tlvs = vec![
            0x00, 0x00, // NULL padding
            0x01, 0x03, 0xA0, 0x10, 0x44, // lock control
            0x02, 0x03, 0xB0, 0x02, 0x03, // memory control
            0x00,
        ];
        tlvs.extend_from_slice(&ndef_tlv(&message(60)));
        let mut tag = tag(&NTAG213, &with_terminator(tlvs));
        assert_eq!(text_len(&mut tag), 53);
    }

    #[test]
    fn ndef_tlv_filling_the_area_needs_no_terminator() {
        let msg = message(142);
        let mut tag = tag(&NTAG213, &ndef_tlv(&msg));
        assert_eq!(text_len(&mut tag), 135);
    }

    #[test]
    fn area_without_terminator_or_ndef_tlv_is_no_message() {
        let mut tag = tag(&NTAG213, &[0x00; 144]);
        assert_eq!(block_on(read_ndef(&mut tag)), Ok(None));
        assert!(tag.highest_page_read() <= 39);
    }

    #[test]
    fn terminator_before_any_ndef_tlv_is_no_message() {
        let mut tlvs = vec![0x00, 0xFE];
        tlvs.extend_from_slice(&ndef_tlv(&message(10)));
        let mut tag = tag(&NTAG213, &tlvs);
        assert_eq!(block_on(read_ndef(&mut tag)), Ok(None));
    }

    #[test]
    fn reads_stop_at_the_end_of_the_ndef_tlv() {
        // A 30-byte message ends in page 12; the CC claims all 144 bytes.
        let mut tag = tag(&NTAG213, &with_terminator(ndef_tlv(&message(30))));
        assert_eq!(text_len(&mut tag), 23);
        assert_eq!(tag.highest_page_read(), 11, "{:?}", tag.read_starts());
    }

    #[test]
    fn cc_claiming_more_than_the_chip_reads_only_what_the_tlvs_need() {
        // An NTAG213 whose CC claims NTAG216's 872 bytes.
        let msg = message(100);
        let mut tag = tag_with_cc(&NTAG213, 0x6D, &with_terminator(ndef_tlv(&msg)));
        assert_eq!(text_len(&mut tag), 93);
        assert!(tag.highest_page_read() <= 39, "{:?}", tag.read_starts());
        assert!(!tag.halted);
    }

    #[test]
    fn blank_or_unformatted_cc_is_no_message() {
        let mut blank = tag_with_cc(&NTAG213, 0x00, &[]);
        blank.memory[12..16].fill(0x00);
        assert_eq!(block_on(read_ndef(&mut blank)), Ok(None));

        let mut empty_area = tag_with_cc(&NTAG213, 0x00, &[0x03, 0x00, 0xFE]);
        assert_eq!(block_on(read_ndef(&mut empty_area)), Ok(None));
    }

    #[test]
    fn transport_error_mid_read_is_an_error() {
        let msg = message(120);
        let mut tag = tag(&NTAG213, &with_terminator(ndef_tlv(&msg)));
        tag.exchanges_left = Some(3);
        assert_eq!(block_on(read_ndef(&mut tag)), Err(Error::Transport(Nak)));
    }

    #[test]
    fn short_read_mid_area_is_an_error() {
        let msg = message(120);
        let mut tag = tag(&NTAG213, &with_terminator(ndef_tlv(&msg)));
        tag.short_read_page = Some(11);
        assert_eq!(block_on(read_ndef(&mut tag)), Err(Error::ShortResponse));
    }

    #[test]
    fn ultralight_message_reads_with_plain_read_only() {
        let msg = message(40);
        let mut tag = tag(&ULTRALIGHT, &with_terminator(ndef_tlv(&msg)));
        assert_eq!(text_len(&mut tag), 33);
        assert!(tag.log.iter().all(|cmd| cmd[0] == CMD_READ));
    }

    fn commands(tag: &MockTag) -> Vec<u8> {
        tag.log.iter().map(|cmd| cmd[0]).collect()
    }

    #[test]
    fn scan_reads_everything_from_an_ntag213() {
        let mut tag = tag(&NTAG213, &with_terminator(ndef_tlv(&message(30))));
        tag.signature = true;
        tag.counter = true;
        let scan = block_on(scan(&mut tag));
        assert_eq!(scan.product, Product::Ntag213);
        assert_eq!(scan.signature, Some([0x5A; 32]));
        assert_eq!(scan.counter, Some(7));
        let message = scan.ndef.expect("read succeeds").expect("a message");
        assert_eq!(message.records.len(), 1);
        let reads = tag.read_starts().len();
        assert_eq!(
            commands(&tag)[reads..],
            [CMD_GET_VERSION, CMD_READ_SIG, CMD_READ_CNT]
        );
    }

    #[test]
    fn scan_reads_the_message_of_a_tag_without_get_version() {
        let mut tag = tag(&ULTRALIGHT, &with_terminator(ndef_tlv(&message(40))));
        let scan = block_on(scan(&mut tag));
        assert!(scan.version.is_none());
        assert_eq!(scan.product, Product::Unknown);
        assert!(scan.ndef.expect("read succeeds").is_some());
        // The NAKed GET_VERSION halts the tag; nothing is sent after it.
        assert_eq!(commands(&tag).last(), Some(&CMD_GET_VERSION));
        assert_eq!((scan.signature, scan.counter), (None, None));
    }

    #[test]
    fn scan_keeps_the_rest_when_the_counter_naks() {
        let mut tag = tag(&NTAG215, &with_terminator(ndef_tlv(&message(300))));
        tag.signature = true;
        let scan = block_on(scan(&mut tag));
        assert_eq!(scan.product, Product::Ntag215);
        assert!(scan.signature.is_some());
        assert_eq!(scan.counter, None);
        assert!(scan.ndef.expect("read succeeds").is_some());
    }

    #[test]
    fn scan_rejects_a_message_reaching_past_the_chips_user_memory() {
        // CC and TLV both overstate an NTAG213: the value runs from byte 2 to
        // byte 152, into the lock and configuration pages after byte 144.
        let mut tag = tag_with_cc(&NTAG213, 0x6D, &ndef_tlv(&message(150)));
        assert!(block_on(read_ndef(&mut tag)).expect("decodes").is_some());

        let mut tag = tag_with_cc(&NTAG213, 0x6D, &ndef_tlv(&message(150)));
        let scan = block_on(scan(&mut tag));
        assert_eq!(scan.product, Product::Ntag213);
        assert_eq!(scan.ndef, Err(Error::BadResponse));
    }

    #[test]
    fn scan_reports_a_transport_error_mid_message() {
        let mut tag = tag(&NTAG216, &with_terminator(ndef_tlv(&message(600))));
        tag.exchanges_left = Some(10);
        let scan = block_on(scan(&mut tag));
        assert_eq!(scan.ndef, Err(Error::Transport(Nak)));
        assert!(scan.version.is_none());
        assert_eq!(commands(&tag).last(), Some(&CMD_GET_VERSION));
    }
}
