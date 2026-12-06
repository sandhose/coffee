//! ISO/IEC 7816-4 APDUs over an ISO/IEC 14443-4 card: application discovery
//! and NDEF Type 4 reads.
//!
//! # Scope: identification only
//!
//! This module answers "what applications does this card carry, and does it
//! carry an NDEF message?" — nothing more. [`discover`] enumerates
//! [`KNOWN_AIDS`] by `SELECT`ing each one and recording which come back
//! `9000`, and walks the payment-system directory's own FCI to list the AIDs
//! it advertises. Both of those are exactly what a POS terminal does in the
//! open, un-authenticated first seconds of any contactless tap, before any
//! cardholder data is at stake: `SELECT`ing `2PAY.SYS.DDF01` and reading back
//! a directory of AIDs is a public, unauthenticated directory lookup, not an
//! access to account data.
//!
//! This module does not implement `GET PROCESSING OPTIONS`, `READ RECORD`, or
//! any other EMV transaction command. Those are the commands that would
//! extract a PAN, expiry date, cardholder name or track-equivalent data from a
//! payment application, and doing so without the cardholder's informed
//! transaction consent is out of scope for this crate and privacy-sensitive.
//! That capability does not belong in this module.
//!
//! Reading the [`read_type4_ndef`] message is the one exception to "directory
//! only", and it is not a financial read: the NDEF Type 4 application is a
//! generic, unauthenticated file (typically a URL or plain text placed there
//! deliberately, e.g. by a transit or loyalty card, or a phone in card
//! emulation mode) with no notion of cardholder data at all.
//!
//! # Layered structure
//!
//! - APDU building and response parsing (private): short `SELECT`,
//!   `READ BINARY` and `GET RESPONSE` commands, and the `61xx` / `6C xx`
//!   retry conventions. Every command is a short APDU, and one `READ BINARY`
//!   asks for at most as much as a PN532 frame carries.
//! - [`select_aid`] / [`Selected`]: the one public primitive, "select this
//!   AID and tell me the status and FCI".
//! - [`KNOWN_AIDS`] / [`KnownAid`] / [`AidKind`]: a static catalog of
//!   directory, payment, NDEF and passport AIDs to try.
//! - A private BER-TLV walker, used to pull nested AIDs out of a directory's
//!   FCI.
//! - [`read_type4_ndef`]: the NFC Forum Type 4 Tag NDEF read sequence.
//! - [`discover`]: the primary entry point, combining all of the above into
//!   one [`Report`].

use alloc::vec::Vec;

use crate::{Error, Transceive, ndef};

// -- APDU building -----------------------------------------------------------

/// Class byte for a plain, non-secure-messaging command APDU. Every command
/// this module sends uses it.
const CLA: u8 = 0x00;
/// Instruction byte: `SELECT`.
const INS_SELECT: u8 = 0xA4;
/// Instruction byte: `READ BINARY`.
const INS_READ_BINARY: u8 = 0xB0;
/// Instruction byte: `GET RESPONSE` (fetch bytes an earlier command left
/// waiting, per the `61xx` status — see [`send_apdu`]).
const INS_GET_RESPONSE: u8 = 0xC0;

/// `SELECT` parameter (P1/P2): select by DF/application name (`P1 = 0x04`),
/// return the FCI template (`P2 = 0x00`).
const SELECT_BY_NAME: [u8; 2] = [0x04, 0x00];
/// `SELECT` parameter (P1/P2): select an EF by its 2-byte file identifier
/// under the current DF (`P1 = 0x00`), with no response data beyond the status
/// (`P2 = 0x0C` per ISO/IEC 7816-4). Type 4 Tag cards answer `9000` with no
/// data, which this module treats as success.
const SELECT_BY_FILE_ID: [u8; 2] = [0x00, 0x0C];

/// Build a short `SELECT` command APDU: `00 A4 <p1> <p2> Lc <data> [00]`.
///
/// `data` is the AID (for [`SELECT_BY_NAME`]) or the 2-byte file ID (for
/// [`SELECT_BY_FILE_ID`]); `p1p2` picks which. With `want_fci`, a trailing
/// `Le = 00` asks for however much FCI the card has, up to 256 bytes; without
/// it the command carries no `Le`, as the Type 4 Tag specification sends its
/// file `SELECT` (`P2 = 0C`, no response data).
///
/// `data` is capped by the caller: an AID is at most 16 bytes (ISO/IEC
/// 7816-4) and a file ID is exactly 2, so `Lc` always fits one byte.
fn build_select(p1p2: [u8; 2], data: &[u8], want_fci: bool) -> Vec<u8> {
    let mut apdu = Vec::with_capacity(5 + data.len() + 1);
    apdu.push(CLA);
    apdu.push(INS_SELECT);
    apdu.push(p1p2[0]);
    apdu.push(p1p2[1]);
    apdu.push(data.len() as u8);
    apdu.extend_from_slice(data);
    if want_fci {
        apdu.push(0x00);
    }
    apdu
}

/// Whether a short command APDU ends in an `Le` byte: a bare header plus `Le`
/// (case 2), or header, `Lc`, data and `Le` (case 4).
fn has_le(command: &[u8]) -> bool {
    command.len() == 5
        || command
            .get(4)
            .is_some_and(|&lc| command.len() == 6 + usize::from(lc))
}

/// Build a `READ BINARY` command APDU: `00 B0 <offset_hi> <offset_lo> <le>`.
///
/// `offset` is a 15-bit byte offset into the currently selected EF (the top
/// bit of P1 is reserved by ISO/IEC 7816-4 for short-EF-identifier addressing,
/// which this module never uses, so `offset` above `0x7FFF` would corrupt the
/// command; [`NDEF_READ_CAP`] keeps every offset [`read_type4_ndef`] sends
/// below it).
fn build_read_binary(offset: u16, le: u8) -> [u8; 5] {
    [
        CLA,
        INS_READ_BINARY,
        (offset >> 8) as u8,
        (offset & 0xFF) as u8,
        le,
    ]
}

/// Build a `GET RESPONSE` command APDU: `00 C0 00 00 <le>`.
fn build_get_response(le: u8) -> [u8; 5] {
    [CLA, INS_GET_RESPONSE, 0x00, 0x00, le]
}

// -- response parsing ----------------------------------------------------------

/// A parsed response APDU: the status word and everything before it.
///
/// `data` borrows from the buffer it was parsed out of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ApduResponse<'a> {
    /// `SW1 SW2` combined big-endian, e.g. `0x9000`.
    sw: u16,
    /// Every byte before the trailing status word.
    data: &'a [u8],
}

/// Split a response APDU into its status word and data.
///
/// Returns `None` if `bytes` is shorter than the 2-byte status word alone —
/// that is not a valid response APDU under any status, so there is nothing
/// meaningful to hand back.
fn parse_response(bytes: &[u8]) -> Option<ApduResponse<'_>> {
    let split_at = bytes.len().checked_sub(2)?;
    let (data, sw_bytes) = bytes.split_at(split_at);
    let sw = u16::from_be_bytes([sw_bytes[0], sw_bytes[1]]);
    Some(ApduResponse { sw, data })
}

/// Status word: complete success, no further processing needed.
const SW_OK: u16 = 0x9000;
/// Status word high byte: "`SW2` more bytes are waiting; fetch them with
/// `GET RESPONSE`". The low byte (`SW2`) is not a fixed value — it is the
/// byte count, checked in [`send_apdu`] by masking rather than by comparing
/// the whole `u16`.
const SW1_RESPONSE_BYTES_AVAILABLE: u8 = 0x61;
/// Status word high byte: "wrong `Le`; reissue with the correct one, given in
/// `SW2`", same masking convention as [`SW1_RESPONSE_BYTES_AVAILABLE`].
const SW1_WRONG_LE: u8 = 0x6C;

/// Safety bound on the `61xx` / `6C xx` follow-up exchanges in [`send_apdu`],
/// so a misbehaving or hostile card cannot loop the caller forever.
const MAX_APDU_RETRIES: usize = 4;

/// Send one command APDU and resolve the `61xx` / `6C xx` retry conventions,
/// returning the final status word and how many data bytes sit at the start
/// of `rx`.
///
/// - `61 xx`: `xx` more bytes are waiting (`00` meaning 256). The data that
///   came with this reply is kept, and `GET RESPONSE 00 C0 00 00 xx` fetches
///   the rest into `rx` right after it.
/// - `6C xx`: the `Le` in `command` was wrong; the command is resent once
///   with `Le = xx` and whatever data was gathered is discarded. A command
///   without an `Le` is not resent, and neither is a second `6C xx`.
///
/// Every other status, including `9000`, ends the exchange. After
/// [`MAX_APDU_RETRIES`] follow-ups the last status is returned as final, so a
/// caller that requires `9000` sees the `61xx` or `6Cxx` it was left with.
///
/// This is the only `async fn` in the APDU layer that talks to the card. Its
/// body is kept to the exchanges plus calls into the pure, non-async
/// `parse_response`, so parsing locals stay out of the coroutine's state.
async fn send_apdu<T: Transceive>(
    t: &mut T,
    command: &[u8],
    rx: &mut [u8],
) -> Result<(u16, usize), Error<T::Error>> {
    let mut kept = 0;
    let mut n = t.transceive(command, rx).await?;
    let mut resent = false;
    let mut follow_ups = 0;

    loop {
        let Some(resp) = rx.get(kept..kept + n).and_then(parse_response) else {
            return Err(Error::ShortResponse);
        };
        let sw = resp.sw;
        kept += resp.data.len();
        let [sw1, sw2] = sw.to_be_bytes();

        if follow_ups == MAX_APDU_RETRIES {
            return Ok((sw, kept));
        }
        follow_ups += 1;
        if sw1 == SW1_RESPONSE_BYTES_AVAILABLE {
            let get_response = build_get_response(sw2);
            n = t.transceive(&get_response, &mut rx[kept..]).await?;
            continue;
        }
        if sw1 == SW1_WRONG_LE && !resent && has_le(command) {
            resent = true;
            let mut corrected = command.to_vec();
            if let Some(le) = corrected.last_mut() {
                *le = sw2;
            }
            kept = 0;
            n = t.transceive(&corrected, rx).await?;
            continue;
        }
        return Ok((sw, kept));
    }
}

// -- SELECT --------------------------------------------------------------------

/// The outcome of a `SELECT`.
///
/// A `SELECT` that the card rejects (application not found, and similar) is
/// not a transport error — it is the normal way a card says "I don't have
/// that" — so it comes back as a `Selected` with a non-`0x9000`
/// [`sw`](Self::sw) rather than an `Err`. Only a failure at the
/// [`Transceive`] layer is an `Err`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selected {
    /// The status word from the `SELECT` (and, if one was needed, its
    /// `GET RESPONSE`/`6Cxx` retry).
    pub sw: u16,
    /// The FCI (File Control Information) template returned with a
    /// successful `SELECT`. Empty if the card sent none, or the `SELECT`
    /// failed.
    pub fci: Vec<u8>,
}

impl Selected {
    /// Whether the `SELECT` fully succeeded (`sw == 0x9000`).
    #[must_use]
    pub const fn is_ok(&self) -> bool {
        self.sw == SW_OK
    }
}

/// Largest response APDU this module keeps on the stack while talking to the
/// card. An FCI template for the AIDs this module knows is well under 64
/// bytes; this leaves headroom for a talkative card's directory FCI while
/// staying far below anything that would strain the retry buffers above.
const APDU_RX_CAP: usize = 255;

/// `SELECT` an application by its AID (name).
///
/// `aid` is sent as `00 A4 04 00 Lc <aid> 00` (select-by-name, return FCI).
/// Success is `Selected::is_ok`, i.e. `sw == 0x9000`; a card that has no such
/// application answers with a status such as `6A82` (file/application not
/// found) or `6A86` (incorrect P1/P2), which is returned inside `Ok(Selected
/// { .. })`, not as an `Err` — see the [`Selected`] doc comment.
pub async fn select_aid<T: Transceive>(t: &mut T, aid: &[u8]) -> Result<Selected, Error<T::Error>> {
    let command = build_select(SELECT_BY_NAME, aid, true);
    let mut rx = [0_u8; APDU_RX_CAP];
    let (sw, len) = send_apdu(t, &command, &mut rx).await?;
    Ok(Selected {
        sw,
        fci: rx[..len].to_vec(),
    })
}

/// `SELECT` a file by its 2-byte file identifier under the current DF, and
/// require `9000`.
///
/// Sent as `00 A4 00 0C 02 <fid_hi> <fid_lo>`. Used by [`read_type4_ndef`] to
/// select the Capability Container and NDEF files inside the NDEF Type 4
/// application, after which the file must exist: any other status is
/// [`Error::CardStatus`].
async fn select_file_id<T: Transceive>(t: &mut T, file_id: [u8; 2]) -> Result<(), Error<T::Error>> {
    let command = build_select(SELECT_BY_FILE_ID, &file_id, false);
    let mut rx = [0_u8; APDU_RX_CAP];
    let (sw, _) = send_apdu(t, &command, &mut rx).await?;
    if sw != SW_OK {
        return Err(Error::CardStatus(sw));
    }
    Ok(())
}

/// `READ BINARY` exactly `out.len()` bytes at `offset` from the currently
/// selected EF.
///
/// `out.len()` must be 1 to [`READ_BINARY_MAX_LE`], and `offset` at most
/// `0x7FFF`. A status other than `9000` is [`Error::CardStatus`], fewer bytes
/// than asked for [`Error::ShortResponse`], and more [`Error::BadResponse`].
async fn read_exact<T: Transceive>(
    t: &mut T,
    offset: u16,
    out: &mut [u8],
) -> Result<(), Error<T::Error>> {
    debug_assert!(offset <= 0x7FFF);
    let le = u8::try_from(out.len())
        .ok()
        .filter(|&le| le != 0 && usize::from(le) <= READ_BINARY_MAX_LE)
        .ok_or(Error::Unsupported)?;
    let mut rx = [0_u8; APDU_RX_CAP];
    let (sw, len) = send_apdu(t, &build_read_binary(offset, le), &mut rx).await?;
    if sw != SW_OK {
        return Err(Error::CardStatus(sw));
    }
    match len.cmp(&out.len()) {
        core::cmp::Ordering::Less => Err(Error::ShortResponse),
        core::cmp::Ordering::Greater => Err(Error::BadResponse),
        core::cmp::Ordering::Equal => {
            out.copy_from_slice(&rx[..len]);
            Ok(())
        }
    }
}

// -- AID catalog ---------------------------------------------------------------

/// What kind of application an AID identifies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum AidKind {
    /// A payment-system directory (PPSE/PSE): selecting it returns an FCI
    /// listing the payment AIDs actually present, rather than being a payment
    /// application itself.
    PaymentDirectory,
    /// An EMV payment application (a card scheme's AID).
    Payment,
    /// The NFC Forum NDEF Type 4 Tag application.
    Ndef,
    /// An ICAO eMRTD (electronic passport / ID) application.
    Passport,
    /// Recognised but not one of the categories above.
    Other,
}

/// One entry in the [`KNOWN_AIDS`] catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct KnownAid {
    /// The raw AID bytes, as sent in a `SELECT` command.
    pub aid: &'static [u8],
    /// A short human-readable name for logging and displays.
    pub name: &'static str,
    /// What kind of application this AID identifies.
    pub kind: AidKind,
}

/// AIDs this module knows to try, and what selecting each one means.
///
/// Every entry is a public, standardised identifier — a directory name or a
/// card scheme's registered application identifier — not anything derived
/// from a specific card. Sources:
///
/// - **PPSE** `2PAY.SYS.DDF01` / **PSE** `1PAY.SYS.DDF01`: the EMV
///   Contactless / Contact "Payment System Environment" directory names, EMV
///   Book 1 §12.2.1 / §11.3.2. Selecting either returns an FCI listing the
///   ADFs (payment AIDs) actually present on the card — see [`discover`].
/// - **Visa** (`A0000000031010`), **Mastercard** (`A0000000041010`),
///   **Maestro** (`A0000000043060`), **Amex** (`A00000002501`), **Discover**
///   (`A0000001523010`), **Interac** (`A0000002771010`): each scheme's
///   published EMV RID-derived AID for its base contactless product, from the
///   card schemes' own EMV specifications / the EMVCo registered AID list.
///   Real cards may add scheme-specific suffix bytes to these prefixes for a
///   particular product variant; this module selects the base AID only,
///   which most issuers still accept as an exact match.
/// - **NDEF Type 4 Tag application** `D2760000850101`: NFC Forum "Type 4 Tag
///   Operation", the fixed AID every Type 4 Tag names its NDEF application.
/// - **eMRTD (ICAO passport)** `A0000002471001`: ICAO Doc 9303 Part 10, the
///   "LDS1 eMRTD application" AID used by ePassports and similar
///   government-issued ID documents.
pub const KNOWN_AIDS: &[KnownAid] = &[
    KnownAid {
        aid: &[
            0x32, 0x50, 0x41, 0x59, 0x2E, 0x53, 0x59, 0x53, 0x2E, 0x44, 0x44, 0x46, 0x30, 0x31,
        ],
        name: "PPSE (2PAY.SYS.DDF01)",
        kind: AidKind::PaymentDirectory,
    },
    KnownAid {
        aid: &[
            0x31, 0x50, 0x41, 0x59, 0x2E, 0x53, 0x59, 0x53, 0x2E, 0x44, 0x44, 0x46, 0x30, 0x31,
        ],
        name: "PSE (1PAY.SYS.DDF01)",
        kind: AidKind::PaymentDirectory,
    },
    KnownAid {
        aid: &[0xA0, 0x00, 0x00, 0x00, 0x03, 0x10, 0x10],
        name: "Visa",
        kind: AidKind::Payment,
    },
    KnownAid {
        aid: &[0xA0, 0x00, 0x00, 0x00, 0x04, 0x10, 0x10],
        name: "Mastercard",
        kind: AidKind::Payment,
    },
    KnownAid {
        aid: &[0xA0, 0x00, 0x00, 0x00, 0x04, 0x30, 0x60],
        name: "Maestro",
        kind: AidKind::Payment,
    },
    KnownAid {
        aid: &[0xA0, 0x00, 0x00, 0x00, 0x25, 0x01],
        name: "American Express",
        kind: AidKind::Payment,
    },
    KnownAid {
        aid: &[0xA0, 0x00, 0x00, 0x01, 0x52, 0x30, 0x10],
        name: "Discover",
        kind: AidKind::Payment,
    },
    KnownAid {
        aid: &[0xA0, 0x00, 0x00, 0x02, 0x77, 0x10, 0x10],
        name: "Interac",
        kind: AidKind::Payment,
    },
    KnownAid {
        aid: &[0xD2, 0x76, 0x00, 0x00, 0x85, 0x01, 0x01],
        name: "NDEF Type 4 Tag application",
        kind: AidKind::Ndef,
    },
    KnownAid {
        aid: &[0xA0, 0x00, 0x00, 0x02, 0x47, 0x10, 0x01],
        name: "eMRTD (ICAO passport)",
        kind: AidKind::Passport,
    },
];

/// The NDEF Type 4 Tag application's AID, as a plain slice constant for use
/// outside [`KNOWN_AIDS`] iteration (namely by [`read_type4_ndef`], which
/// needs to select it directly rather than searching the catalog).
const NDEF_TYPE4_AID: &[u8] = &[0xD2, 0x76, 0x00, 0x00, 0x85, 0x01, 0x01];

// -- BER-TLV walker --------------------------------------------------------------

/// One parsed BER-TLV header: tag, whether it is constructed, and the byte
/// range of its value within the buffer it was parsed from.
struct TlvHeader {
    tag_is_constructed: bool,
    value_start: usize,
    value_end: usize,
    next: usize,
}

/// Parse one BER-TLV tag+length header starting at `data[pos]`, returning it
/// together with where the next TLV would start.
///
/// Supports 1- and 2-byte tags (a first tag byte whose low 5 bits are all set,
/// `first & 0x1F == 0x1F`, is followed by a second tag byte — BER-TLV in
/// principle allows further continuation bytes for even larger tags, but
/// every tag this module looks for fits in two, so a third continuation byte
/// is not specially handled and would be folded into an oversized "tag",
/// safely misparsed rather than panicking) and short-form (`< 0x80`) and
/// long-form (`0x81`/`0x82`, one or two following length bytes) lengths.
///
/// Returns `None` on any truncation — a tag byte, length byte(s), or a length
/// that would run the value past the end of `data` — so the caller can stop
/// cleanly instead of reading out of bounds or looping forever.
fn parse_tlv_header(data: &[u8], pos: usize) -> Option<TlvHeader> {
    let &first_tag_byte = data.get(pos)?;
    let tag_is_constructed = first_tag_byte & 0x20 != 0;
    let mut i = pos + 1;
    if first_tag_byte & 0x1F == 0x1F {
        // Second tag byte.
        i = i.checked_add(1).filter(|&i| i <= data.len())?;
    }

    let &len_byte = data.get(i)?;
    let (len, value_start) = if len_byte < 0x80 {
        (usize::from(len_byte), i + 1)
    } else if len_byte == 0x81 {
        let &l = data.get(i + 1)?;
        (usize::from(l), i + 2)
    } else if len_byte == 0x82 {
        let &hi = data.get(i + 1)?;
        let &lo = data.get(i + 2)?;
        ((usize::from(hi) << 8) | usize::from(lo), i + 3)
    } else {
        // 0x83+ (length fields wider than 2 bytes): none of the structures
        // this module walks ever need one.
        return None;
    };

    let value_end = value_start.checked_add(len)?;
    if value_end > data.len() {
        return None;
    }

    Some(TlvHeader {
        tag_is_constructed,
        value_start,
        value_end,
        next: value_end,
    })
}

/// Safety bound on how many TLV siblings/nesting levels [`find_all_tags`]
/// will walk, so adversarial or corrupted input cannot loop it indefinitely.
/// A PPSE FCI has a handful of entries at each level; this is generous
/// headroom, not a practical limit.
const TLV_WALK_BUDGET: usize = 64;

/// Recursively collect the value of every TLV in `data` (and, for constructed
/// TLVs, within their nested TLVs) whose tag equals `target_tag`.
///
/// `target_tag` is compared against the raw tag bytes (1 or 2 of them,
/// depending on the encoding parsed by [`parse_tlv_header`]) rather than a
/// decoded integer, so callers pass e.g. `&[0x4F]` or `&[0xBF, 0x0C]`
/// directly.
///
/// This never panics on malformed or truncated input: [`parse_tlv_header`]
/// returns `None` on any inconsistency and the walk simply stops at that
/// point, keeping whatever matches were already found. `budget` bounds the
/// total number of headers parsed across the whole recursive walk (siblings
/// and nested descents together), so pathological input — a value that
/// claims to be constructed and contains itself, for instance — cannot loop
/// this forever; it is threaded through the recursion and decremented on
/// every header parsed.
fn find_all_tags<'a>(
    data: &'a [u8],
    target_tag: &[u8],
    out: &mut Vec<&'a [u8]>,
    budget: &mut usize,
) {
    let mut pos = 0_usize;
    while pos < data.len() {
        if *budget == 0 {
            return;
        }
        *budget -= 1;

        // Re-derive the raw tag bytes (1 or 2) the same way
        // `parse_tlv_header` does, so the comparison matches what was parsed.
        let Some(&first_tag_byte) = data.get(pos) else {
            return;
        };
        let tag_len = if first_tag_byte & 0x1F == 0x1F { 2 } else { 1 };
        let Some(tag_bytes) = data.get(pos..pos + tag_len) else {
            return;
        };

        let Some(header) = parse_tlv_header(data, pos) else {
            return;
        };
        let value = &data[header.value_start..header.value_end];

        if tag_bytes == target_tag {
            out.push(value);
        }
        if header.tag_is_constructed {
            find_all_tags(value, target_tag, out, budget);
        }

        pos = header.next;
    }
}

/// Find every value of `target_tag` in a BER-TLV buffer, recursing into
/// constructed TLVs. See [`find_all_tags`] for the walk's guarantees.
fn find_tag<'a>(data: &'a [u8], target_tag: &[u8]) -> Vec<&'a [u8]> {
    let mut out = Vec::new();
    let mut budget = TLV_WALK_BUDGET;
    find_all_tags(data, target_tag, &mut out, &mut budget);
    out
}

/// Tag `4F`: Application Dependent Data / ADF AID, inside a PPSE or PSE FCI.
/// Sits nested `6F` (FCI template) → `A5` (FCI proprietary template) → `BF0C`
/// (FCI issuer discretionary data) → `61` (directory entry) → `4F`; walked
/// with a recursive "find every `4F`" rather than that exact path, since the
/// exact nesting is only "typical", not guaranteed by every card.
const TAG_AID: &[u8] = &[0x4F];

/// Pull the ADF AIDs (tag `4F`) out of a payment directory's FCI.
///
/// `fci` is the data returned by a successful [`select_aid`] of the PPSE or
/// PSE. Returns one entry per `4F` tag found anywhere in the TLV structure,
/// in the order encountered.
fn extract_ppse_aids(fci: &[u8]) -> Vec<Vec<u8>> {
    find_tag(fci, TAG_AID)
        .into_iter()
        .map(<[u8]>::to_vec)
        .collect()
}

// -- NDEF Type 4 read ------------------------------------------------------------

/// File ID of the NFC Forum Type 4 Tag Capability Container, fixed by the
/// specification.
const CC_FILE_ID: [u8; 2] = [0xE1, 0x03];
/// Bytes of the Capability Container up to the end of an NDEF File Control
/// TLV, the smallest valid `CCLEN`. The CC can be longer: further TLVs (a
/// proprietary file, say) may follow, and [`read_type4_ndef`] does not read
/// them.
const CC_LEN: usize = 15;
/// Bytes of the Capability Container up to the end of an Extended NDEF File
/// Control TLV, which is 2 bytes longer.
const CC_EXTENDED_LEN: usize = 17;
/// Capability Container TLV: NDEF File Control, with a 2-byte maximum file
/// size; the NDEF file then starts with a 2-byte `NLEN`.
const TLV_NDEF_FILE_CONTROL: u8 = 0x04;
/// Capability Container TLV, mapping version 3.0 only: Extended NDEF File
/// Control, with a 4-byte maximum file size; the NDEF file then starts with a
/// 4-byte `ENLEN`.
const TLV_EXTENDED_NDEF_FILE_CONTROL: u8 = 0x06;
/// NDEF file read access byte: readable without any security. `FF` grants no
/// read access, `80` to `FE` are proprietary conditions, and the rest is RFU.
const READ_ACCESS_GRANTED: u8 = 0x00;
/// The smallest `MLe` the Type 4 Tag specification allows; it also covers the
/// one-exchange read of [`CC_LEN`] bytes made before `MLe` is known.
const MIN_MLE: u16 = 0x000F;

/// The most data one `READ BINARY` asks for. A PN532 carries at most 252
/// bytes of card reply per `InDataExchange` frame, and the status word takes
/// 2 of them.
const READ_BINARY_MAX_LE: usize = 250;

/// The largest NDEF message [`read_type4_ndef`] reads. It covers 2 KiB NDEF
/// files such as the ST25TA16K's and DESFire NDEF files up to 4 KiB; larger
/// files (8 KiB parts, a phone emulating a 32 KiB tag) can hold messages this
/// rejects. The message buffer is on the heap, and
/// decoding copies the payloads out of it, so a read peaks near twice this.
const NDEF_READ_CAP: usize = 4096;
// Every `READ BINARY` offset stays within the 15 bits P1-P2 can address.
const _: () = assert!(4 + NDEF_READ_CAP <= 0x7FFF);

/// A parsed Capability Container: the fields [`read_type4_ndef`] needs.
#[derive(Debug, PartialEq, Eq)]
struct CapabilityContainer {
    /// `MLe`: the most bytes one `READ BINARY` may ask for.
    max_read_len: u16,
    /// The NDEF file's identifier.
    ndef_file_id: [u8; 2],
    /// The NDEF file's maximum size, including its length field.
    max_file_size: u32,
    /// The NDEF file's read access condition.
    read_access: u8,
    /// Width of the length field at the start of the NDEF file: 2 for `NLEN`,
    /// 4 for `ENLEN`.
    length_field: usize,
}

/// Validate and parse a Capability Container: `cc` holds its first
/// [`CC_LEN`] bytes, or [`CC_EXTENDED_LEN`] when byte 7 is
/// [`TLV_EXTENDED_NDEF_FILE_CONTROL`] and `CCLEN` covers them.
///
/// Mapping versions 2.x and 3.x are read; any other major version is
/// [`Error::Unsupported`]. A field outside the range the specification allows
/// is [`Error::BadResponse`], and `cc` too short for its own layout is
/// [`Error::ShortResponse`]. `MLc` only matters for writes and is not checked.
fn parse_cc<E>(cc: &[u8]) -> Result<CapabilityContainer, Error<E>> {
    let header = cc.get(..CC_LEN).ok_or(Error::ShortResponse)?;
    let be16 = |at: usize| u16::from_be_bytes([cc[at], cc[at + 1]]);
    let cclen = usize::from(be16(0));
    if !(CC_LEN..=0xFFFE).contains(&cclen) {
        return Err(Error::BadResponse);
    }
    let major_version = header[2] >> 4;
    if !matches!(major_version, 2 | 3) {
        return Err(Error::Unsupported);
    }
    let max_read_len = be16(3);
    if max_read_len < MIN_MLE {
        return Err(Error::BadResponse);
    }
    let ndef_file_id = [header[9], header[10]];
    let (max_file_size, read_access, length_field) = match (header[7], header[8]) {
        (TLV_NDEF_FILE_CONTROL, 6) => {
            let size = u32::from(be16(11));
            if !(0x0005..=0xFFFE).contains(&size) {
                return Err(Error::BadResponse);
            }
            (size, header[13], 2)
        }
        (TLV_EXTENDED_NDEF_FILE_CONTROL, 8) if major_version == 3 && cclen >= CC_EXTENDED_LEN => {
            let ext = cc.get(..CC_EXTENDED_LEN).ok_or(Error::ShortResponse)?;
            let size = u32::from_be_bytes([ext[11], ext[12], ext[13], ext[14]]);
            if !(0x0000_FFFF..=0xFFFF_FFFE).contains(&size) {
                return Err(Error::BadResponse);
            }
            (size, ext[15], 4)
        }
        _ => return Err(Error::BadResponse),
    };
    // Identifiers the specification reserves, including the CC's own.
    if matches!(
        ndef_file_id,
        [0x00, 0x00] | [0xE1, 0x02] | [0xE1, 0x03] | [0x3F, 0x00] | [0x3F, 0xFF] | [0xFF, 0xFF]
    ) {
        return Err(Error::BadResponse);
    }
    Ok(CapabilityContainer {
        max_read_len,
        ndef_file_id,
        max_file_size,
        read_access,
        length_field,
    })
}

/// Read and decode the NDEF message from an NFC Forum Type 4 Tag application,
/// if the card carries one.
///
/// Follows the Type 4 Tag read sequence:
///
/// 1. `SELECT` the NDEF Tag Application (AID `D2760000850101`).
/// 2. `SELECT` the Capability Container (file `E103`), read it, and check it
///    with [`parse_cc`]; the NDEF file must be readable without security.
/// 3. `SELECT` the NDEF file, read its `NLEN` (or `ENLEN`), then the message
///    in `READ BINARY` chunks of at most `MLe` and [`READ_BINARY_MAX_LE`]
///    bytes, and decode it with [`ndef::decode`].
///
/// Returns `Ok(None)` when there is no message: the card has no NDEF Tag
/// Application, or the length field is 0. Errors:
///
/// - [`Error::Unsupported`]: the message is longer than [`NDEF_READ_CAP`]
///   (nothing past the length field is read), the CC has a mapping version
///   other than 2.x or 3.x, or the NDEF file is not freely readable.
/// - [`Error::BadResponse`]: the CC is malformed, the length field exceeds the
///   maximum file size the CC declares, or the message does not decode.
/// - [`Error::CardStatus`]: a file `SELECT` or a `READ BINARY` answered other
///   than `9000`.
/// - [`Error::ShortResponse`] or [`Error::Transport`]: an exchange came back
///   short or failed.
///
/// Nothing is decoded from a partial read.
pub async fn read_type4_ndef<T: Transceive>(
    t: &mut T,
) -> Result<Option<ndef::Message>, Error<T::Error>> {
    if !select_aid(t, NDEF_TYPE4_AID).await?.is_ok() {
        return Ok(None);
    }

    select_file_id(t, CC_FILE_ID).await?;
    let mut cc = [0_u8; CC_EXTENDED_LEN];
    read_exact(t, 0, &mut cc[..CC_LEN]).await?;
    let mut cc_len = CC_LEN;
    if cc[7] == TLV_EXTENDED_NDEF_FILE_CONTROL
        && usize::from(u16::from_be_bytes([cc[0], cc[1]])) >= CC_EXTENDED_LEN
    {
        read_exact(t, CC_LEN as u16, &mut cc[CC_LEN..]).await?;
        cc_len = CC_EXTENDED_LEN;
    }
    let cc = parse_cc(&cc[..cc_len])?;
    if cc.read_access != READ_ACCESS_GRANTED {
        return Err(Error::Unsupported);
    }

    select_file_id(t, cc.ndef_file_id).await?;
    let mut length = [0_u8; 4];
    read_exact(t, 0, &mut length[4 - cc.length_field..]).await?;
    let nlen = u32::from_be_bytes(length);
    if nlen == 0 {
        return Ok(None);
    }
    if nlen > cc.max_file_size - cc.length_field as u32 {
        return Err(Error::BadResponse);
    }
    let nlen = usize::try_from(nlen)
        .ok()
        .filter(|&nlen| nlen <= NDEF_READ_CAP)
        .ok_or(Error::Unsupported)?;

    let chunk_len = usize::from(cc.max_read_len).min(READ_BINARY_MAX_LE);
    let mut message = alloc::vec![0_u8; nlen];
    for (i, chunk) in message.chunks_mut(chunk_len).enumerate() {
        // At most `4 + NDEF_READ_CAP`, checked against 0x7FFF above.
        let offset = (cc.length_field + i * chunk_len) as u16;
        read_exact(t, offset, chunk).await?;
    }
    ndef::decode(&message)
        .map(Some)
        .map_err(|_| Error::BadResponse)
}

// -- top-level discovery ---------------------------------------------------------

/// One [`KNOWN_AIDS`] entry that answered `9000` when selected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AidPresence {
    /// [`KnownAid::name`] of the application found.
    pub name: &'static str,
    /// [`KnownAid::kind`] of the application found.
    pub kind: AidKind,
    /// The AID that was selected (equal to the matching [`KnownAid::aid`],
    /// copied here so a caller does not need to hold onto [`KNOWN_AIDS`]
    /// alongside the report).
    pub aid: Vec<u8>,
}

/// Everything [`discover`] could learn about a card, for display.
///
/// Not `defmt::Format`: every field is, or contains, a `Vec` — see
/// [`crate::ndef::Record`] for why that disqualifies a type from the derive.
pub struct Report<E> {
    /// Every [`KNOWN_AIDS`] entry that selected successfully.
    pub present: Vec<AidPresence>,
    /// The ADF AIDs listed in the PPSE's or PSE's own FCI (tag `4F`), if
    /// either directory was present. Empty if neither directory selected, or
    /// selected but listed none.
    pub ppse_aids: Vec<Vec<u8>>,
    /// What [`read_type4_ndef`] returned, if the NDEF Type 4 Tag application
    /// was present; `Ok(None)` if it was not.
    pub ndef: Result<Option<ndef::Message>, Error<E>>,
}

/// Discover which well-known applications a card carries, and read its NDEF
/// Type 4 message if it has one.
///
/// This is the module's primary entry point. It tries every [`KNOWN_AIDS`]
/// entry in turn via [`select_aid`], recording each one that answers `9000`
/// in [`Report::present`]. Selecting one application deselects whichever was
/// selected before it — that is normal ISO/IEC 7816-4 behaviour, not a fault,
/// and this function simply re-`SELECT`s as needed rather than trying to
/// avoid it.
///
/// When a payment directory (PPSE or PSE) is present, its FCI is walked with
/// the BER-TLV helper to collect the ADF AIDs it lists (see
/// [`extract_ppse_aids`]) into [`Report::ppse_aids`] — this is a directory
/// listing, not a read of any application's data. When the NDEF Type 4 Tag
/// application is present, [`read_type4_ndef`] is called and its result
/// placed in [`Report::ndef`].
///
/// Only a transport failure while `SELECT`ing the catalog's AIDs is returned
/// as `Err`. A card lacking a given application is expected and
/// unremarkable, and is simply absent from [`Report::present`]; any failure
/// of the NDEF read, transport errors included, lands in [`Report::ndef`]. The total work is bounded by [`KNOWN_AIDS`]'s fixed
/// length plus [`read_type4_ndef`]'s own bounds, so this always completes in
/// a fixed number of exchanges.
pub async fn discover<T: Transceive>(t: &mut T) -> Result<Report<T::Error>, Error<T::Error>> {
    let mut present = Vec::new();
    let mut ppse_aids = Vec::new();
    let mut ndef_present = false;

    for known in KNOWN_AIDS {
        let selected = select_aid(t, known.aid).await?;
        if !selected.is_ok() {
            continue;
        }
        present.push(AidPresence {
            name: known.name,
            kind: known.kind,
            aid: known.aid.to_vec(),
        });
        if matches!(known.kind, AidKind::PaymentDirectory) {
            ppse_aids.extend(extract_ppse_aids(&selected.fci));
        }
        if matches!(known.kind, AidKind::Ndef) {
            ndef_present = true;
        }
    }

    let ndef = if ndef_present {
        read_type4_ndef(t).await
    } else {
        Ok(None)
    };

    Ok(Report {
        present,
        ppse_aids,
        ndef,
    })
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use alloc::vec::Vec;

    use super::{find_tag, parse_cc, parse_response};
    use crate::Error;

    // -- APDU response parsing --------------------------------------------

    #[test]
    fn splits_status_word_from_data() {
        let bytes = [0xDE, 0xAD, 0x90, 0x00];
        let resp = parse_response(&bytes).expect("long enough");
        assert_eq!(resp.sw, 0x9000);
        assert_eq!(resp.data, &[0xDE, 0xAD]);
    }

    #[test]
    fn status_only_response_has_empty_data() {
        let bytes = [0x6A, 0x82];
        let resp = parse_response(&bytes).expect("exactly 2 bytes");
        assert_eq!(resp.sw, 0x6A82);
        assert!(resp.data.is_empty());
    }

    #[test]
    fn too_short_response_does_not_parse() {
        assert!(parse_response(&[0x90]).is_none());
        assert!(parse_response(&[]).is_none());
    }

    #[test]
    fn recognises_response_bytes_available_shape() {
        // 61 xx: SW1 is fixed, SW2 carries the byte count.
        let bytes = [0x61, 0x1A];
        let resp = parse_response(&bytes).expect("2 bytes");
        assert_eq!((resp.sw >> 8) as u8, 0x61);
        assert_eq!((resp.sw & 0xFF) as u8, 0x1A);
    }

    // -- BER-TLV walker ------------------------------------------------------

    #[test]
    fn finds_nested_tag_under_constructed_parents() {
        // 6F [ A5 [ BF0C [ 61 [ 4F 07 <aid> ] ] ] ]
        let aid = [0xA0, 0x00, 0x00, 0x00, 0x03, 0x10, 0x10];
        let mut entry = vec![0x4F, aid.len() as u8];
        entry.extend_from_slice(&aid);

        let mut dir_entry = vec![0x61, entry.len() as u8];
        dir_entry.extend_from_slice(&entry);

        let mut issuer_disc = vec![0xBF, 0x0C, dir_entry.len() as u8];
        issuer_disc.extend_from_slice(&dir_entry);

        let mut proprietary = vec![0xA5, issuer_disc.len() as u8];
        proprietary.extend_from_slice(&issuer_disc);

        let mut fci = vec![0x6F, proprietary.len() as u8];
        fci.extend_from_slice(&proprietary);

        let found = find_tag(&fci, &[0x4F]);
        assert_eq!(found, vec![&aid[..]]);
    }

    #[test]
    fn handles_two_byte_long_form_length() {
        // Tag 5F2D with a long-form length 0x81 0x03.
        let value = [0x01, 0x02, 0x03];
        let mut data = vec![0x5F, 0x2D, 0x81, value.len() as u8];
        data.extend_from_slice(&value);

        let found = find_tag(&data, &[0x5F, 0x2D]);
        assert_eq!(found, vec![&value[..]]);
    }

    #[test]
    fn handles_three_byte_long_form_length() {
        // 0x82 <hi> <lo>: a 2-byte big-endian length.
        let value = [0xAAu8; 300];
        let mut data = vec![0x5F, 0x2D, 0x82, 0x01, 0x2C]; // 0x012C = 300
        data.extend_from_slice(&value);

        let found = find_tag(&data, &[0x5F, 0x2D]);
        assert_eq!(found, vec![&value[..]]);
    }

    #[test]
    fn truncated_length_stops_without_panicking() {
        // Claims a 10-byte value but only 1 byte follows.
        let data = [0x4F, 0x0A, 0x01];
        let found: Vec<&[u8]> = find_tag(&data, &[0x4F]);
        assert!(found.is_empty());
    }

    #[test]
    fn truncated_tag_stops_without_panicking() {
        // Second tag byte announced (low 5 bits set) but missing.
        let data = [0x5F];
        let found: Vec<&[u8]> = find_tag(&data, &[0x5F, 0x2D]);
        assert!(found.is_empty());
    }

    #[test]
    fn no_match_returns_empty() {
        let data = [0x50, 0x02, b'h', b'i'];
        let found: Vec<&[u8]> = find_tag(&data, &[0x4F]);
        assert!(found.is_empty());
    }

    // -- Capability Container parsing ----------------------------------------

    fn sample_cc(mapping_version: u8, ndef_file_id: [u8; 2]) -> [u8; 15] {
        let mut cc = [0_u8; 15];
        cc[0] = 0x00;
        cc[1] = 0x0F; // CCLEN = 15
        cc[2] = mapping_version;
        cc[3] = 0x00;
        cc[4] = 0x3B; // MLe
        cc[5] = 0x00;
        cc[6] = 0x34; // MLc
        cc[7] = 0x04; // NDEF File Control TLV tag
        cc[8] = 0x06; // TLV length
        cc[9] = ndef_file_id[0];
        cc[10] = ndef_file_id[1];
        cc[11] = 0x00;
        cc[12] = 0x3B; // file size
        cc[13] = 0x00; // read access
        cc[14] = 0x00; // write access
        cc
    }

    #[test]
    fn parses_valid_capability_container() {
        let cc = sample_cc(0x20, [0xE1, 0x04]);
        let parsed = parse_cc::<()>(&cc).expect("valid CC");
        assert_eq!(parsed.ndef_file_id, [0xE1, 0x04]);
        assert_eq!(parsed.max_read_len, 0x003B);
        assert_eq!(parsed.max_file_size, 0x003B);
        assert_eq!(parsed.length_field, 2);
    }

    #[test]
    fn accepts_any_minor_of_mapping_versions_2_and_3() {
        for version in [0x20, 0x21, 0x30, 0x3F] {
            assert!(parse_cc::<()>(&sample_cc(version, [0xE1, 0x04])).is_ok());
        }
    }

    #[test]
    fn accepts_cclen_covering_further_tlvs() {
        let mut cc = sample_cc(0x20, [0xE1, 0x04]);
        cc[1] = 0x17;
        assert!(parse_cc::<()>(&cc).is_ok());
    }

    #[test]
    fn rejects_cclen_below_15() {
        let mut cc = sample_cc(0x20, [0xE1, 0x04]);
        cc[1] = 0x0E;
        assert_eq!(parse_cc::<()>(&cc), Err(Error::BadResponse));
    }

    #[test]
    fn rejects_unknown_mapping_version() {
        for version in [0x10, 0x40, 0x99] {
            let cc = sample_cc(version, [0xE1, 0x04]);
            assert_eq!(parse_cc::<()>(&cc), Err(Error::Unsupported));
        }
    }

    #[test]
    fn rejects_short_input() {
        let cc = sample_cc(0x20, [0xE1, 0x04]);
        assert_eq!(parse_cc::<()>(&cc[..10]), Err(Error::ShortResponse));
    }

    #[test]
    fn rejects_reserved_ndef_file_ids() {
        for id in [[0x00, 0x00], [0xE1, 0x03], [0x3F, 0x00], [0xFF, 0xFF]] {
            assert_eq!(
                parse_cc::<()>(&sample_cc(0x20, id)),
                Err(Error::BadResponse)
            );
        }
    }
}

#[cfg(test)]
mod card_tests {
    use alloc::vec;
    use alloc::vec::Vec;

    use super::{
        AidKind, INS_GET_RESPONSE, INS_READ_BINARY, INS_SELECT, NDEF_READ_CAP, NDEF_TYPE4_AID,
        discover, read_type4_ndef,
    };
    use crate::test_util::{block_on, message};
    use crate::{Error, Transceive};

    /// The exchange failed below the card.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct Nak;

    /// The most card reply bytes one PN532 `InDataExchange` frame carries.
    const TRANSPORT_LIMIT: usize = 252;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum File {
        Cc,
        Ndef,
    }

    /// A Type 4 Tag in memory: the NDEF Tag Application with a CC file and an
    /// NDEF file, answering `SELECT`, `READ BINARY` and `GET RESPONSE`.
    struct MockCard {
        has_app: bool,
        app_selected: bool,
        selected: Option<File>,
        cc: Vec<u8>,
        ndef_file_id: [u8; 2],
        ndef: Vec<u8>,
        /// A larger `Le` is answered `6700`.
        max_le: usize,
        /// Answer a read running past the end of a file `9000` with the bytes
        /// there are, rather than `6282`.
        short_at_eof: bool,
        /// Exchanges left before the transport fails; `None` never fails.
        exchanges_left: Option<usize>,
        /// An NDEF file read at this offset comes back one byte short.
        short_read_at: Option<u16>,
        /// An NDEF file read at this offset answers this status and no data.
        status_at: Option<(u16, u16)>,
        /// NDEF file replies longer than this are cut there, ending `61xx`.
        split_reply_at: Option<usize>,
        pending: Vec<u8>,
        log: Vec<Vec<u8>>,
        /// `(offset, Le)` of every read of the NDEF file.
        ndef_reads: Vec<(u16, usize)>,
    }

    fn reply(data: &[u8], sw: u16) -> Vec<u8> {
        let mut out = data.to_vec();
        out.extend_from_slice(&sw.to_be_bytes());
        out
    }

    impl MockCard {
        fn answer(&mut self, tx: &[u8]) -> Vec<u8> {
            match (tx[1], tx[2], tx[3]) {
                (INS_SELECT, 0x04, 0x00) => {
                    let aid = &tx[5..5 + usize::from(tx[4])];
                    self.app_selected = self.has_app && aid == NDEF_TYPE4_AID;
                    self.selected = None;
                    reply(&[], if self.app_selected { 0x9000 } else { 0x6A82 })
                }
                (INS_SELECT, 0x00, 0x0C) if self.app_selected => {
                    let id = [tx[5], tx[6]];
                    self.selected = if id == [0xE1, 0x03] {
                        Some(File::Cc)
                    } else if id == self.ndef_file_id {
                        Some(File::Ndef)
                    } else {
                        None
                    };
                    reply(
                        &[],
                        if self.selected.is_some() {
                            0x9000
                        } else {
                            0x6A82
                        },
                    )
                }
                (INS_READ_BINARY, ..) => self.read_binary(tx),
                (INS_GET_RESPONSE, 0x00, 0x00) if !self.pending.is_empty() => {
                    assert_eq!(usize::from(tx[4]), self.pending.len());
                    let rest = core::mem::take(&mut self.pending);
                    reply(&rest, 0x9000)
                }
                _ => reply(&[], 0x6D00),
            }
        }

        fn read_binary(&mut self, tx: &[u8]) -> Vec<u8> {
            let Some(file) = self.selected else {
                return reply(&[], 0x6986);
            };
            let offset = u16::from_be_bytes([tx[2], tx[3]]);
            let le = if tx[4] == 0 { 256 } else { usize::from(tx[4]) };
            if file == File::Ndef {
                self.ndef_reads.push((offset, le));
            }
            if le > self.max_le {
                return reply(&[], 0x6700);
            }
            if let Some((at, sw)) = self.status_at
                && file == File::Ndef
                && at == offset
            {
                return reply(&[], sw);
            }
            let contents = match file {
                File::Cc => &self.cc,
                File::Ndef => &self.ndef,
            };
            let start = usize::from(offset);
            if start >= contents.len() {
                return reply(&[], 0x6B00);
            }
            let mut data = contents[start..(start + le).min(contents.len())].to_vec();
            if file == File::Ndef && self.short_read_at == Some(offset) {
                data.pop();
                return reply(&data, 0x9000);
            }
            if data.len() < le && !self.short_at_eof {
                return reply(&data, 0x6282);
            }
            if let Some(split) = self.split_reply_at
                && file == File::Ndef
                && data.len() > split
            {
                self.pending = data.split_off(split);
                return reply(&data, 0x6100 | self.pending.len() as u16);
            }
            reply(&data, 0x9000)
        }
    }

    impl Transceive for MockCard {
        type Error = Nak;

        async fn transceive(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<usize, Nak> {
            self.log.push(tx.to_vec());
            if let Some(left) = self.exchanges_left.as_mut() {
                if *left == 0 {
                    return Err(Nak);
                }
                *left -= 1;
            }
            let answer = self.answer(tx);
            if answer.len() > TRANSPORT_LIMIT || answer.len() > rx.len() {
                return Err(Nak);
            }
            rx[..answer.len()].copy_from_slice(&answer);
            Ok(answer.len())
        }
    }

    /// A mapping version 2.0 CC for NDEF file `E104` of `file_size` bytes.
    fn cc(mle: u16, file_size: u16, read_access: u8) -> Vec<u8> {
        let mut cc = vec![0x00, 0x0F, 0x20];
        cc.extend_from_slice(&mle.to_be_bytes());
        cc.extend_from_slice(&[0x00, 0xFF, 0x04, 0x06, 0xE1, 0x04]);
        cc.extend_from_slice(&file_size.to_be_bytes());
        cc.extend_from_slice(&[read_access, 0x00]);
        cc
    }

    /// An NDEF file holding `msg` behind a 2-byte `NLEN`, padded with `0xEE`
    /// to `file_size` bytes.
    fn ndef_file(msg: &[u8], file_size: usize) -> Vec<u8> {
        let mut file = (msg.len() as u16).to_be_bytes().to_vec();
        file.extend_from_slice(msg);
        file.resize(file_size.max(file.len()), 0xEE);
        file
    }

    fn new_card(cc: Vec<u8>, ndef: Vec<u8>) -> MockCard {
        MockCard {
            has_app: true,
            app_selected: false,
            selected: None,
            cc,
            ndef_file_id: [0xE1, 0x04],
            ndef,
            max_le: 256,
            short_at_eof: false,
            exchanges_left: None,
            short_read_at: None,
            status_at: None,
            split_reply_at: None,
            pending: Vec::new(),
            log: Vec::new(),
            ndef_reads: Vec::new(),
        }
    }

    /// A card whose NDEF file, with `MLe` `0xFF`, holds exactly `msg`.
    fn card_with(msg: &[u8]) -> MockCard {
        let size = msg.len() + 2;
        new_card(cc(0xFF, size as u16, 0x00), ndef_file(msg, size))
    }

    /// The text of the single Text record `read_type4_ndef` returned.
    fn text_len(card: &mut MockCard) -> usize {
        let message = block_on(read_type4_ndef(card))
            .expect("read succeeds")
            .expect("a message");
        assert_eq!(message.records.len(), 1);
        message.records[0]
            .as_text()
            .expect("a Text record")
            .text
            .len()
    }

    fn read(card: &mut MockCard) -> Result<Option<crate::ndef::Message>, Error<Nak>> {
        block_on(read_type4_ndef(card))
    }

    #[test]
    fn reads_a_message_in_one_read_binary() {
        let mut card = card_with(&message(40));
        assert_eq!(text_len(&mut card), 33);
        assert_eq!(card.ndef_reads, [(0, 2), (2, 40)]);
    }

    #[test]
    fn chunks_reads_to_mle() {
        let msg = message(200);
        let mut card = new_card(cc(0x3B, 202, 0x00), ndef_file(&msg, 202));
        card.max_le = 0x3B;
        assert_eq!(text_len(&mut card), 193);
        assert_eq!(
            card.ndef_reads,
            [(0, 2), (2, 59), (61, 59), (120, 59), (179, 23)]
        );
    }

    #[test]
    fn chunks_reads_to_what_the_transport_carries() {
        // MLe 0xFFFF would let the card answer more than a PN532 frame holds.
        let msg = message(1000);
        let mut card = new_card(cc(0xFFFF, 1002, 0x00), ndef_file(&msg, 1002));
        assert_eq!(text_len(&mut card), 990);
        assert!(card.ndef_reads.iter().all(|&(_, le)| le <= 250));
    }

    #[test]
    fn reads_a_message_exactly_at_the_cap() {
        let mut card = card_with(&message(NDEF_READ_CAP));
        assert_eq!(text_len(&mut card), NDEF_READ_CAP - 10);
        let &(offset, le) = card.ndef_reads.last().expect("reads");
        assert_eq!(usize::from(offset) + le, NDEF_READ_CAP + 2);
    }

    #[test]
    fn message_over_the_cap_is_unsupported_and_not_read() {
        let msg = message(NDEF_READ_CAP + 1);
        let mut card = new_card(cc(0xFF, 0x2000, 0x00), ndef_file(&msg, 0x2000));
        assert_eq!(read(&mut card), Err(Error::Unsupported));
        assert_eq!(card.ndef_reads, [(0, 2)]);
    }

    #[test]
    fn nlen_beyond_the_declared_file_size_is_bad() {
        // NLEN 120 in a file the CC declares as 100 bytes, NLEN included.
        let msg = message(120);
        let mut card = new_card(cc(0xFF, 100, 0x00), ndef_file(&msg, 122));
        assert_eq!(read(&mut card), Err(Error::BadResponse));
        assert_eq!(card.ndef_reads, [(0, 2)]);

        let msg = message(99);
        let mut card = new_card(cc(0xFF, 100, 0x00), ndef_file(&msg, 101));
        assert_eq!(read(&mut card), Err(Error::BadResponse));
    }

    #[test]
    fn nlen_zero_is_no_message() {
        let mut card = new_card(cc(0xFF, 64, 0x00), ndef_file(&[], 64));
        assert_eq!(read(&mut card), Ok(None));
        assert_eq!(card.ndef_reads, [(0, 2)]);
    }

    #[test]
    fn card_without_the_ndef_application_is_no_message() {
        let mut card = card_with(&message(20));
        card.has_app = false;
        assert_eq!(read(&mut card), Ok(None));
        assert_eq!(card.log.len(), 1);
    }

    #[test]
    fn ndef_file_without_free_read_access_is_unsupported() {
        for access in [0xFF, 0x80, 0x01] {
            let msg = message(20);
            let mut card = new_card(cc(0xFF, 22, access), ndef_file(&msg, 22));
            assert_eq!(read(&mut card), Err(Error::Unsupported), "{access:#04x}");
            assert!(card.log.iter().all(|cmd| !cmd.ends_with(&[0xE1, 0x04])));
        }
    }

    #[test]
    fn malformed_cc_is_bad_response() {
        let breakages: [fn(&mut [u8]); 6] = [
            |cc| cc[1] = 0x0E,          // CCLEN below 15
            |cc| cc[4] = 0x0E,          // MLe below 15
            |cc| cc[4] = 0x00,          // MLe 0
            |cc| cc[7] = 0x05,          // a proprietary TLV where the NDEF one goes
            |cc| cc[12] = 0x04,         // maximum file size 4
            |cc| cc[11..13].fill(0xFF), // maximum file size RFU
        ];
        for (i, breakage) in breakages.iter().enumerate() {
            let mut cc = cc(0xFF, 22, 0x00);
            breakage(&mut cc);
            let mut card = new_card(cc, ndef_file(&message(20), 22));
            assert_eq!(read(&mut card), Err(Error::BadResponse), "case {i}");
            assert!(card.ndef_reads.is_empty());
        }
    }

    #[test]
    fn cc_of_an_unknown_mapping_version_is_unsupported() {
        let mut cc = cc(0xFF, 22, 0x00);
        cc[2] = 0x40;
        let mut card = new_card(cc, ndef_file(&message(20), 22));
        assert_eq!(read(&mut card), Err(Error::Unsupported));
    }

    #[test]
    fn cc_with_further_tlvs_reads() {
        // CCLEN 0x17: a proprietary file control TLV follows, as on an ST25TA.
        let msg = message(20);
        let mut cc = cc(0xFF, 22, 0x00);
        cc[1] = 0x17;
        cc.extend_from_slice(&[0x05, 0x06, 0xE1, 0x05, 0x00, 0x2C, 0x00, 0x00]);
        let mut card = new_card(cc, ndef_file(&msg, 22));
        assert_eq!(text_len(&mut card), 13);
    }

    #[test]
    fn short_cc_is_an_error() {
        // CCLEN claims 15 bytes; the file holds 10.
        let mut short = cc(0xFF, 22, 0x00);
        short.truncate(10);
        let mut card = new_card(short.clone(), ndef_file(&message(20), 22));
        assert_eq!(read(&mut card), Err(Error::CardStatus(0x6282)));

        let mut card = new_card(short, ndef_file(&message(20), 22));
        card.short_at_eof = true;
        assert_eq!(read(&mut card), Err(Error::ShortResponse));
    }

    #[test]
    fn missing_ndef_file_is_card_status() {
        let mut card = card_with(&message(20));
        card.ndef_file_id = [0xE1, 0x05];
        assert_eq!(read(&mut card), Err(Error::CardStatus(0x6A82)));
    }

    /// A 200-byte message read in chunks of 59 bytes at offsets 2, 61, 120
    /// and 179.
    fn chunked_card() -> MockCard {
        let msg = message(200);
        let mut card = new_card(cc(0x3B, 202, 0x00), ndef_file(&msg, 202));
        card.max_le = 0x3B;
        card
    }

    #[test]
    fn transport_error_mid_file_is_an_error() {
        let mut card = chunked_card();
        // SELECT app, SELECT CC, READ CC, SELECT NDEF, READ NLEN, first chunk.
        card.exchanges_left = Some(6);
        assert_eq!(read(&mut card), Err(Error::Transport(Nak)));
        assert_eq!(card.ndef_reads, [(0, 2), (2, 59)]);
    }

    #[test]
    fn short_read_mid_file_is_an_error() {
        let mut card = chunked_card();
        card.short_read_at = Some(61);
        assert_eq!(read(&mut card), Err(Error::ShortResponse));
    }

    #[test]
    fn status_word_mid_file_is_an_error() {
        let mut card = chunked_card();
        card.status_at = Some((120, 0x6982));
        assert_eq!(read(&mut card), Err(Error::CardStatus(0x6982)));
        assert_eq!(card.ndef_reads.last(), Some(&(120, 59)));
    }

    #[test]
    fn short_nlen_read_is_an_error() {
        let mut card = card_with(&message(20));
        card.short_read_at = Some(0);
        assert_eq!(read(&mut card), Err(Error::ShortResponse));
    }

    #[test]
    fn reassembles_replies_continued_with_61xx() {
        let mut card = card_with(&message(100));
        card.split_reply_at = Some(16);
        assert_eq!(text_len(&mut card), 93);
        assert!(card.log.iter().any(|cmd| cmd[1] == INS_GET_RESPONSE));
    }

    #[test]
    fn selects_files_without_le() {
        let mut card = card_with(&message(20));
        assert_eq!(text_len(&mut card), 13);
        let file_selects: Vec<&Vec<u8>> = card
            .log
            .iter()
            .filter(|cmd| cmd.starts_with(&[0x00, INS_SELECT, 0x00, 0x0C]))
            .collect();
        assert_eq!(file_selects.len(), 2);
        assert!(file_selects.iter().all(|cmd| cmd.len() == 7));
    }

    /// A mapping version 3.0 CC with an Extended NDEF File Control TLV for
    /// NDEF file `E104` of 64 KiB.
    fn extended_cc() -> Vec<u8> {
        vec![
            0x00, 0x11, 0x30, 0x00, 0xFF, 0x00, 0xFF, 0x06, 0x08, 0xE1, 0x04, 0x00, 0x01, 0x00,
            0x00, 0x00, 0x00,
        ]
    }

    fn extended_ndef_file(msg: &[u8]) -> Vec<u8> {
        let mut file = (msg.len() as u32).to_be_bytes().to_vec();
        file.extend_from_slice(msg);
        file
    }

    #[test]
    fn reads_through_an_extended_ndef_file_control_tlv() {
        let msg = message(300);
        let mut card = new_card(extended_cc(), extended_ndef_file(&msg));
        assert_eq!(text_len(&mut card), 290);
        assert_eq!(card.ndef_reads[..2], [(0, 4), (4, 250)]);
    }

    #[test]
    fn extended_tlv_needs_mapping_version_3() {
        let mut cc = extended_cc();
        cc[2] = 0x20;
        let mut card = new_card(cc, extended_ndef_file(&message(30)));
        assert_eq!(read(&mut card), Err(Error::BadResponse));
    }

    #[test]
    fn extended_tlv_over_the_cap_is_unsupported() {
        let msg = message(NDEF_READ_CAP + 1);
        let mut card = new_card(extended_cc(), extended_ndef_file(&msg));
        assert_eq!(read(&mut card), Err(Error::Unsupported));
        assert_eq!(card.ndef_reads, [(0, 4)]);
    }

    #[test]
    fn discover_reports_an_ndef_failure_alongside_the_aids() {
        let msg = message(NDEF_READ_CAP + 1);
        let mut card = new_card(cc(0xFF, 0x2000, 0x00), ndef_file(&msg, 0x2000));
        let report = block_on(discover(&mut card)).expect("SELECTs succeed");
        assert!(report.present.iter().any(|app| app.kind == AidKind::Ndef));
        assert_eq!(report.ndef, Err(Error::Unsupported));
    }
}
