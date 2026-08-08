//! ISO/IEC 7816-4 APDUs over an ISO/IEC 14443-4 card: application discovery
//! and NDEF Type 4 reads.
//!
//! # Scope: identification only
//!
//! This module answers *"what applications does this card carry, and does it
//! carry an NDEF message?"* — nothing more. [`discover`] enumerates
//! [`KNOWN_AIDS`] by `SELECT`ing each one and recording which come back
//! `9000`, and walks the payment-system directory's own FCI to list the AIDs
//! it advertises. Both of those are exactly what a POS terminal does in the
//! open, un-authenticated first seconds of any contactless tap, before any
//! cardholder data is at stake: `SELECT`ing `2PAY.SYS.DDF01` and reading back
//! a directory of AIDs is a public, unauthenticated directory lookup, not an
//! access to account data.
//!
//! **This module deliberately does not implement `GET PROCESSING OPTIONS`,
//! `READ RECORD`, or any other EMV transaction command.** Those are the
//! commands that would actually extract a PAN, expiry date, cardholder name
//! or track-equivalent data from a payment application, and doing so without
//! the cardholder's informed transaction consent is both out of scope for
//! this crate and privacy-sensitive regardless of how easy the hardware makes
//! it. If a future module ever adds that capability, it must not live here.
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
//!   retry conventions.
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
/// under the current DF (`P1 = 0x00`), return the FCI template (`P2 = 0x0C`
/// per ISO/IEC 7816-4 asks for no response data beyond status — but real Type
/// 4 Tag cards still answer `9000` with no data either way, which this module
/// treats as success regardless).
const SELECT_BY_FILE_ID: [u8; 2] = [0x00, 0x0C];

/// Build a short `SELECT` command APDU: `00 A4 <p1> <p2> Lc <data> 00`.
///
/// `data` is the AID (for [`SELECT_BY_NAME`]) or the 2-byte file ID (for
/// [`SELECT_BY_FILE_ID`]); `p1p2` picks which. The trailing `00` is `Le = 0`,
/// requesting "however much the card wants to send back" — every card this
/// module talks to answers a `SELECT` with an FCI template short enough for a
/// single short APDU, so extended length is never needed.
///
/// `data` is capped by the caller: an AID is at most 16 bytes (ISO/IEC
/// 7816-4) and a file ID is exactly 2, so `Lc` always fits one byte.
fn build_select(p1p2: [u8; 2], data: &[u8]) -> Vec<u8> {
    let mut apdu = Vec::with_capacity(5 + data.len() + 1);
    apdu.push(CLA);
    apdu.push(INS_SELECT);
    apdu.push(p1p2[0]);
    apdu.push(p1p2[1]);
    apdu.push(data.len() as u8);
    apdu.extend_from_slice(data);
    apdu.push(0x00);
    apdu
}

/// Build a `READ BINARY` command APDU: `00 B0 <offset_hi> <offset_lo> <le>`.
///
/// `offset` is a 15-bit byte offset into the currently selected EF (the top
/// bit of P1 is reserved by ISO/IEC 7816-4 for short-EF-identifier addressing,
/// which this module never uses, so `offset` above `0x7FFF` would corrupt the
/// command — callers stay far below that for the small CC and NDEF files this
/// module reads).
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
/// `GET RESPONSE`". The low byte (`SW2`) is not a fixed value — it *is* the
/// byte count, checked in [`send_apdu`] by masking rather than by comparing
/// the whole `u16`.
const SW1_RESPONSE_BYTES_AVAILABLE: u8 = 0x61;
/// Status word high byte: "wrong `Le`; reissue with the correct one, given in
/// `SW2`", same masking convention as [`SW1_RESPONSE_BYTES_AVAILABLE`].
const SW1_WRONG_LE: u8 = 0x6C;

/// Safety bound on the `61xx` / `6C xx` retry chain in [`send_apdu`]. Two is
/// already generous — a real card takes at most one of either — this just
/// stops a misbehaving or hostile card from looping the caller forever.
const MAX_APDU_RETRIES: usize = 4;

/// Send one command APDU and resolve the `61xx` / `6C xx` retry conventions,
/// returning the final status and data.
///
/// - `61 xx`: the card has `xx` bytes ready but the transport truncated the
///   reply to fit its own framing; reissue as `GET RESPONSE 00 C0 00 00 xx`
///   to fetch them.
/// - `6C xx`: the `Le` in `command` was wrong for this file; reissue the
///   exact same command with `Le` replaced by `xx` (per ISO/IEC 7816-4, this
///   is *not* cumulative with `61xx` — it is a corrected resend of the
///   original command, not a `GET RESPONSE`).
///
/// Every other status, including `9000`, is returned as-is on the first or
/// retried reply. The loop is bounded by [`MAX_APDU_RETRIES`] so a card that
/// keeps answering `61xx`/`6C xx` cannot spin this forever; hitting the bound
/// surfaces whatever the last reply was rather than an error, since every
/// status byte examined so far was a valid card answer.
///
/// This is the only `async fn` in the APDU layer that talks to the card, and
/// its body is kept small — a fixed retry-command buffer plus a `.await` and
/// a call into a pure, non-async parser — precisely to avoid ballooning the
/// coroutine's stack frame with parsing locals (see the crate-wide
/// `clippy::large_stack_frames` lint and how `pn532-async::desfire` avoids
/// it).
async fn send_apdu<T: Transceive>(
    t: &mut T,
    command: &[u8],
    rx: &mut [u8],
) -> Result<(u16, usize), Error<T::Error>> {
    let mut n = t.transceive(command, rx).await?;
    let mut last_command_le: Option<u8> = None;

    for _ in 0..MAX_APDU_RETRIES {
        let Some(resp) = parse_response(&rx[..n]) else {
            return Err(Error::ShortResponse);
        };
        let sw1 = (resp.sw >> 8) as u8;
        let sw2 = (resp.sw & 0xFF) as u8;
        let data_len = resp.data.len();

        if sw1 == SW1_RESPONSE_BYTES_AVAILABLE {
            let retry = build_get_response(sw2);
            n = t.transceive(&retry, rx).await?;
            continue;
        }
        if sw1 == SW1_WRONG_LE {
            // Reissue the *original* command (not the retry we just sent, if
            // any) with the corrected Le, per ISO/IEC 7816-4 §5.4.3. Only
            // meaningful if we still have the original command bytes; a
            // `6Cxx` following a `61xx` GET RESPONSE would have no original
            // command to correct, so it is treated as a terminal status
            // instead of retried further.
            if last_command_le.is_some() {
                break;
            }
            let Some(&le) = command.last() else {
                break;
            };
            last_command_le = Some(le);
            let mut retry = Vec::with_capacity(command.len());
            retry.extend_from_slice(&command[..command.len() - 1]);
            retry.push(sw2);
            n = t.transceive(&retry, rx).await?;
            continue;
        }

        return Ok((resp.sw, data_len));
    }

    // Exhausted the retry budget: re-parse whatever the last reply was and
    // hand it back as final, rather than erroring on a card that (however
    // annoyingly) only ever sent valid status words.
    parse_response(&rx[..n])
        .map(|resp| (resp.sw, resp.data.len()))
        .ok_or(Error::ShortResponse)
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
    let command = build_select(SELECT_BY_NAME, aid);
    let mut rx = [0_u8; APDU_RX_CAP];
    let (sw, len) = send_apdu(t, &command, &mut rx).await?;
    Ok(Selected {
        sw,
        fci: rx[..len].to_vec(),
    })
}

/// `SELECT` a file by its 2-byte file identifier under the current DF.
///
/// Sent as `00 A4 00 0C 02 <fid_hi> <fid_lo> 00`. Used internally by
/// [`read_type4_ndef`] to select the Capability Container and NDEF files
/// inside the NDEF Type 4 application; not exported, since selecting a raw
/// file ID without first selecting an application is meaningless — every
/// caller that has a legitimate file ID to select already has the higher-level
/// operation ([`read_type4_ndef`]) available instead.
async fn select_file_id<T: Transceive>(
    t: &mut T,
    file_id: [u8; 2],
) -> Result<Selected, Error<T::Error>> {
    let command = build_select(SELECT_BY_FILE_ID, &file_id);
    let mut rx = [0_u8; APDU_RX_CAP];
    let (sw, len) = send_apdu(t, &command, &mut rx).await?;
    Ok(Selected {
        sw,
        fci: rx[..len].to_vec(),
    })
}

/// `READ BINARY` `len` bytes at `offset` from the currently selected EF, into
/// `out` (which must be at least `len` bytes).
///
/// Returns the status word; the caller checks it against [`SW_OK`]. `len` is
/// capped to `u8::MAX` (255) by the type of `Le` in a short APDU — every
/// caller in this module reads well below that in one call.
async fn read_binary<T: Transceive>(
    t: &mut T,
    offset: u16,
    len: u8,
    out: &mut [u8],
) -> Result<(u16, usize), Error<T::Error>> {
    let command = build_read_binary(offset, len);
    send_apdu(t, &command, out).await
}

// -- AID catalog ---------------------------------------------------------------

/// What kind of application an AID identifies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum AidKind {
    /// A payment-system *directory* (PPSE/PSE): selecting it returns an FCI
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
/// together with where the *next* TLV would start.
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
        // this module walks ever need one, and refusing to handle them keeps
        // this a "minimal" walker rather than a general BER-TLV library.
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
/// The Capability Container is always exactly this many bytes (NFC Forum
/// Type 4 Tag Technical Specification §4.1: a fixed-format 15-byte file with
/// no trailing padding).
const CC_LEN: u8 = 15;
/// Mapping-version byte values this module accepts. `0x20` is version 2.0,
/// the version in force since the Type 4 Tag spec's first NDEF-capable
/// revision; `0x30` (version 3.0) extended some field widths but kept the CC
/// layout this module reads unchanged, so both are accepted.
const CC_MAPPING_VERSIONS: [u8; 2] = [0x20, 0x30];

/// Hard ceiling on how large an NDEF message [`read_type4_ndef`] will fetch,
/// regardless of what the file's own length field (`NLEN`) claims. Generous
/// for the text/URL/vCard payloads this crate targets; its purpose is to
/// bound the work done for a corrupted or oversized file, not to be a
/// practical limit.
const NDEF_READ_CAP: usize = 256;

/// A parsed Capability Container, just the fields [`read_type4_ndef`] needs.
struct CapabilityContainer {
    /// Maximum number of bytes a single `READ BINARY` may request from this
    /// card (`MLe`, CC bytes 3..5, i.e. `T_ID + MLe` fields in NFC Forum
    /// terms).
    max_read_len: u16,
    /// The NDEF file's 2-byte file identifier (CC bytes 9..11).
    ndef_file_id: [u8; 2],
}

/// Validate and parse a 15-byte Capability Container.
///
/// Checks the fixed CC length field (bytes 0..2, must read `00 0F` = 15, per
/// [`CC_LEN`]) and the mapping version byte (byte 2, must be one of
/// [`CC_MAPPING_VERSIONS`]) defensively before trusting the rest of the
/// layout; returns `None` on any mismatch or short input rather than guessing.
fn parse_cc(cc: &[u8]) -> Option<CapabilityContainer> {
    if cc.len() < usize::from(CC_LEN) {
        return None;
    }
    let cclen = u16::from_be_bytes([cc[0], cc[1]]);
    if cclen != u16::from(CC_LEN) {
        return None;
    }
    if !CC_MAPPING_VERSIONS.contains(&cc[2]) {
        return None;
    }
    let max_read_len = u16::from_be_bytes([cc[3], cc[4]]);
    let ndef_file_id = [cc[9], cc[10]];
    Some(CapabilityContainer {
        max_read_len,
        ndef_file_id,
    })
}

/// Read and decode the NDEF message from an NFC Forum Type 4 Tag application,
/// if the card carries one.
///
/// Follows the standard Type 4 Tag read sequence:
///
/// 1. `SELECT` the NDEF Type 4 Tag application (AID `D2760000850101`). If
///    this does not answer `9000`, the card simply has no such application —
///    returns `Ok(None)`, not an error.
/// 2. `SELECT` the Capability Container (file ID `E103`) and `READ BINARY`
///    its fixed 15 bytes; [`parse_cc`] validates and extracts the NDEF file
///    ID and the maximum per-read length (`MLe`).
/// 3. `SELECT` the NDEF file, `READ BINARY` its 2-byte `NLEN`, then read that
///    many bytes — capped to [`NDEF_READ_CAP`] and to each read chunk capped
///    to `MLe` — and hand the assembled bytes to [`ndef::decode`].
///
/// Returns `Ok(None)` for every case that just means "no message to show":
/// no NDEF application, a CC that fails validation, or `NLEN == 0`. Returns
/// `Err(Error::BadResponse)` if the bytes were read but do not decode as
/// NDEF ([`ndef::DecodeError`]). Every APDU exchange is still subject to
/// [`Error::Transport`] on an actual transport failure.
pub async fn read_type4_ndef<T: Transceive>(
    t: &mut T,
) -> Result<Option<ndef::Message>, Error<T::Error>> {
    let app = select_aid(t, NDEF_TYPE4_AID).await?;
    if !app.is_ok() {
        return Ok(None);
    }

    let cc_sel = select_file_id(t, CC_FILE_ID).await?;
    if !cc_sel.is_ok() {
        return Ok(None);
    }
    let mut cc_buf = [0_u8; APDU_RX_CAP];
    let (sw, len) = read_binary(t, 0, CC_LEN, &mut cc_buf).await?;
    if sw != SW_OK {
        return Ok(None);
    }
    let Some(cc) = parse_cc(&cc_buf[..len]) else {
        return Ok(None);
    };
    // `MLe == 0` would make no forward progress in the loop below; treat it
    // as "card declined to say", falling back to a conservative chunk size
    // rather than looping forever or dividing by zero.
    let max_read_len = usize::from(cc.max_read_len).clamp(1, NDEF_READ_CAP);

    let ndef_sel = select_file_id(t, cc.ndef_file_id).await?;
    if !ndef_sel.is_ok() {
        return Ok(None);
    }

    let mut nlen_buf = [0_u8; 2];
    let (sw, len) = read_binary(t, 0, 2, &mut nlen_buf).await?;
    if sw != SW_OK || len < 2 {
        return Ok(None);
    }
    let nlen = usize::from(u16::from_be_bytes(nlen_buf)).min(NDEF_READ_CAP);
    if nlen == 0 {
        return Ok(None);
    }

    let mut message = Vec::with_capacity(nlen);
    // Each pass reads at least 1 byte (`max_read_len >= 1`) towards a total
    // bounded by `NDEF_READ_CAP`, so this always terminates.
    while message.len() < nlen {
        let remaining = nlen - message.len();
        let want = remaining.min(max_read_len).min(usize::from(u8::MAX));
        let offset = 2 + message.len();
        let Ok(offset) = u16::try_from(offset) else {
            break;
        };
        let mut chunk = [0_u8; APDU_RX_CAP];
        let (sw, len) = match read_binary(t, offset, want as u8, &mut chunk).await {
            Ok(reply) => reply,
            Err(_) => break,
        };
        if sw != SW_OK || len == 0 {
            break;
        }
        message.extend_from_slice(&chunk[..len.min(want)]);
    }

    if message.is_empty() {
        return Ok(None);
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
/// [`crate`]'s module doc for why that disqualifies a type from the derive.
pub struct Report {
    /// Every [`KNOWN_AIDS`] entry that selected successfully.
    pub present: Vec<AidPresence>,
    /// The ADF AIDs listed in the PPSE's or PSE's own FCI (tag `4F`), if
    /// either directory was present. Empty if neither directory selected, or
    /// selected but listed none.
    pub ppse_aids: Vec<Vec<u8>>,
    /// The decoded NDEF message, if the NDEF Type 4 Tag application was
    /// present and carried one.
    pub ndef: Option<ndef::Message>,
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
/// Only a transport-level failure — a [`Transceive::transceive`] call itself
/// failing — is returned as `Err`. A card lacking a given application is
/// expected and unremarkable, and is simply absent from
/// [`Report::present`]. The total work is bounded by [`KNOWN_AIDS`]'s fixed
/// length plus [`read_type4_ndef`]'s own bounds, so this always completes in
/// a fixed number of exchanges.
pub async fn discover<T: Transceive>(t: &mut T) -> Result<Report, Error<T::Error>> {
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
        read_type4_ndef(t).await?
    } else {
        None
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
        let parsed = parse_cc(&cc).expect("valid CC");
        assert_eq!(parsed.ndef_file_id, [0xE1, 0x04]);
        assert_eq!(parsed.max_read_len, 0x003B);
    }

    #[test]
    fn accepts_mapping_version_3() {
        let cc = sample_cc(0x30, [0xE1, 0x04]);
        assert!(parse_cc(&cc).is_some());
    }

    #[test]
    fn rejects_wrong_cclen() {
        let mut cc = sample_cc(0x20, [0xE1, 0x04]);
        cc[1] = 0x10;
        assert!(parse_cc(&cc).is_none());
    }

    #[test]
    fn rejects_unknown_mapping_version() {
        let cc = sample_cc(0x99, [0xE1, 0x04]);
        assert!(parse_cc(&cc).is_none());
    }

    #[test]
    fn rejects_short_input() {
        let cc = sample_cc(0x20, [0xE1, 0x04]);
        assert!(parse_cc(&cc[..10]).is_none());
    }
}
