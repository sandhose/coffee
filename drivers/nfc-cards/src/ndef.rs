//! Decode NDEF messages into records.
//!
//! This module is pure parsing: it turns a byte slice — typically the
//! payload of a tag's NDEF capability container / file, however the caller
//! obtained it — into a sequence of [`Record`]s, per the NFC Forum's *NDEF
//! (NFC Data Exchange Format) Technical Specification*. It has no
//! [`Transceive`](crate::Transceive) dependency and does not know or care
//! whether the bytes came from an NTAG page-read loop, a DESFire file, or a
//! test fixture.
//!
//! # Record layout
//!
//! Every record starts with a header byte:
//!
//! ```text
//! bit:  7   6   5   4   3   2 1 0
//!      MB  ME  CF  SR  IL  ---TNF---
//! ```
//!
//! - `MB` / `ME` (message begin / end): only meaningful to a writer; this
//!   decoder does not require `MB` on the first record, and stops as soon as
//!   it sees `ME` set (or the input runs out, whichever comes first).
//! - `CF` (chunk flag): marks a record whose payload continues in one or more
//!   following "chunk" records. This decoder does **not** reassemble chunked
//!   payloads — chunking is rare in the tag-reading scenarios this crate
//!   targets — so a chunked record is returned as one [`Record`] holding just
//!   its own chunk's bytes. Documented here rather than hidden.
//! - `SR` (short record): payload length is one byte instead of four.
//! - `IL` (ID length present): an ID-length byte and ID field follow the type
//!   field.
//! - `TNF` (type name format, 3 bits): what kind of thing the type field
//!   names. `0x07` is reserved by the spec and never appears on the wire, so
//!   seeing it means the bytes are not a real NDEF record; `decode` rejects
//!   it as [`DecodeError::Reserved`] rather than guessing.
//!
//! followed by: type length (1 byte) · payload length (1 or 4 bytes) · ID
//! length (1 byte, only if `IL`) · type field · ID field (only if `IL`) ·
//! payload.
//!
//! # Well-known record types
//!
//! [`Record::as_uri`] and [`Record::as_text`] decode the two record types
//! from the NFC Forum's Well Known Type collection that show up on nearly
//! every consumer tag: URI (RTD type `"U"`) and Text (RTD type `"T"`). The
//! constants [`TYPE_URI`], [`TYPE_TEXT`] and [`TYPE_SMART_POSTER`] name the
//! type-field bytes for those and for Smart Poster (`"Sp"`, a container of
//! other records that this module does not unpack further).

use alloc::string::String;
use alloc::vec::Vec;

/// TNF value meaning "NFC Forum well-known type" — the type field is one of
/// the short RTD names such as `"U"` or `"T"`.
const TNF_WELL_KNOWN: u8 = 0x01;

/// The RTD type-field bytes for a URI record (`TNF_WELL_KNOWN`).
pub const TYPE_URI: &[u8] = b"U";
/// The RTD type-field bytes for a Text record (`TNF_WELL_KNOWN`).
pub const TYPE_TEXT: &[u8] = b"T";
/// The RTD type-field bytes for a Smart Poster record (`TNF_WELL_KNOWN`).
///
/// Not decoded further by this module — a Smart Poster's payload is itself a
/// nested NDEF message, typically containing a [`TYPE_URI`] record plus a
/// [`TYPE_TEXT`] title; feed [`Record::payload`](Record) back into
/// [`decode`] to unpack it.
pub const TYPE_SMART_POSTER: &[u8] = b"Sp";

/// The URI Record Type Definition's abbreviation table (NFC Forum
/// "URI Record Type Definition", table 3). Payload byte 0 of a `"U"` record
/// indexes this table; the rest of the payload is appended verbatim after
/// the looked-up prefix. Index `0x00` means "no prefix, the payload is
/// already a complete URI".
const URI_PREFIXES: [&str; 0x24] = [
    "",                           // 0x00
    "http://www.",                // 0x01
    "https://www.",               // 0x02
    "http://",                    // 0x03
    "https://",                   // 0x04
    "tel:",                       // 0x05
    "mailto:",                    // 0x06
    "ftp://anonymous:anonymous@", // 0x07
    "ftp://ftp.",                 // 0x08
    "ftps://",                    // 0x09
    "sftp://",                    // 0x0A
    "smb://",                     // 0x0B
    "nfs://",                     // 0x0C
    "ftp://",                     // 0x0D
    "dav://",                     // 0x0E
    "news:",                      // 0x0F
    "telnet://",                  // 0x10
    "imap:",                      // 0x11
    "rtsp://",                    // 0x12
    "urn:",                       // 0x13
    "pop:",                       // 0x14
    "sip:",                       // 0x15
    "sips:",                      // 0x16
    "tftp:",                      // 0x17
    "btspp://",                   // 0x18
    "btl2cap://",                 // 0x19
    "btgoep://",                  // 0x1A
    "tcpobex://",                 // 0x1B
    "irdaobex://",                // 0x1C
    "file://",                    // 0x1D
    "urn:epc:id:",                // 0x1E
    "urn:epc:tag:",               // 0x1F
    "urn:epc:pat:",               // 0x20
    "urn:epc:raw:",               // 0x21
    "urn:epc:",                   // 0x22
    "urn:nfc:",                   // 0x23
];

/// Why [`decode`] could not parse a byte slice as an NDEF message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum DecodeError {
    /// A record's header claimed more bytes (for its type, ID or payload
    /// field, or even for the header itself) than were left in the input.
    /// The input is either cut short or simply not NDEF.
    Truncated,
    /// The input slice was empty; there is no record to decode.
    Empty,
    /// A record's TNF field was `0x07`, the value the NDEF specification
    /// reserves and never assigns — a strong sign the bytes are not NDEF at
    /// all rather than a record this crate merely doesn't understand.
    Reserved,
}

/// One decoded NDEF record.
///
/// Fields are kept as raw bytes; [`as_uri`](Self::as_uri) and
/// [`as_text`](Self::as_text) interpret the well-known type/payload
/// combinations, but nothing stops a caller from matching on
/// `(tnf, &*type_field)` directly for other types (MIME media, external
/// types, ...).
///
/// Not `defmt::Format` — it holds `Vec<u8>` fields, which defmt cannot
/// format generically; log the fields you need (e.g. `type_field` as
/// `{=[u8]:02x}`) individually instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// The Type Name Format: which namespace [`type_field`](Self::type_field)
    /// is drawn from (`0x01` = NFC Forum well-known, `0x02` = MIME media,
    /// `0x03` = absolute URI, `0x04` = NFC Forum external, `0x05` = unknown,
    /// `0x06` = unchanged (a non-initial chunk), `0x00` = empty record).
    pub tnf: u8,
    /// The record's type, meaning depends on [`tnf`](Self::tnf) — e.g. `b"U"`
    /// or `b"T"` for the two well-known types this module decodes, a MIME
    /// type string's bytes for `tnf == 0x02`, and so on.
    pub type_field: Vec<u8>,
    /// The optional ID field (empty if the record's `IL` bit was clear), an
    /// opaque identifier a Smart Poster or similar container can use to
    /// cross-reference this record from another.
    pub id: Vec<u8>,
    /// The raw payload bytes, uninterpreted.
    pub payload: Vec<u8>,
}

impl Record {
    /// Decode this record as a URI Record Type Definition record, if it is
    /// one.
    ///
    /// Returns `None` unless `tnf == TNF_WELL_KNOWN` and
    /// `type_field == `[`TYPE_URI`], or if the payload is empty (there is no
    /// prefix-code byte to read) or not valid UTF-8 once the prefix has been
    /// prepended.
    ///
    /// The first payload byte is a URI Identifier Code indexing the
    /// NFC Forum's abbreviation table (e.g. `0x01` → `"http://www."`); the
    /// rest of the payload is appended after the looked-up prefix verbatim.
    /// Codes outside the table this module knows (`0x00..=0x23`) are treated
    /// as "no prefix" — the specification reserves them for future
    /// assignment, and guessing wrong would silently corrupt the URI worse
    /// than adding nothing.
    #[must_use]
    pub fn as_uri(&self) -> Option<String> {
        if self.tnf != TNF_WELL_KNOWN || self.type_field != TYPE_URI {
            return None;
        }
        let (&code, rest) = self.payload.split_first()?;
        let prefix = URI_PREFIXES.get(usize::from(code)).copied().unwrap_or("");
        let suffix = core::str::from_utf8(rest).ok()?;
        let mut uri = String::with_capacity(prefix.len() + suffix.len());
        uri.push_str(prefix);
        uri.push_str(suffix);
        Some(uri)
    }

    /// Decode this record as a Text Record Type Definition record, if it is
    /// one.
    ///
    /// Returns `None` unless `tnf == TNF_WELL_KNOWN` and
    /// `type_field == `[`TYPE_TEXT`], or if the payload is too short to hold
    /// its own status byte and language code, or the text cannot be decoded
    /// under the encoding the status byte declares.
    #[must_use]
    pub fn as_text(&self) -> Option<TextRecord> {
        if self.tnf != TNF_WELL_KNOWN || self.type_field != TYPE_TEXT {
            return None;
        }
        let (&status, rest) = self.payload.split_first()?;
        let utf16 = status & 0x80 != 0;
        // Low 6 bits of the status byte; bit 6 is reserved by the spec and
        // ignored here rather than rejected, in case some encoder sets it.
        let lang_len = usize::from(status & 0x3F);
        if rest.len() < lang_len {
            return None;
        }
        let (lang_bytes, text_bytes) = rest.split_at(lang_len);
        let lang = core::str::from_utf8(lang_bytes).ok()?;
        let text = if utf16 {
            decode_utf16_text(text_bytes)?
        } else {
            String::from(core::str::from_utf8(text_bytes).ok()?)
        };
        Some(TextRecord {
            lang: String::from(lang),
            text,
        })
    }
}

/// The decoded contents of a Text Record Type Definition record.
///
/// Not `defmt::Format` — it holds `String` fields, which is not one of the
/// types defmt can derive a formatter for; format `lang.as_str()` /
/// `text.as_str()` individually if a log needs them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextRecord {
    /// The IANA language tag (e.g. `"en"`, `"en-US"`), read from the payload
    /// as ASCII/UTF-8 regardless of the text's own encoding.
    pub lang: String,
    /// The human-readable text, decoded from UTF-8 or UTF-16 per the
    /// payload's status byte.
    pub text: String,
}

/// A fully decoded NDEF message: the records between the first header's
/// implicit start and the record whose `ME` bit was set (or the end of the
/// input, if none was).
///
/// Not `defmt::Format`, transitively — see [`Record`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Message {
    /// The records, in on-the-wire order.
    pub records: Vec<Record>,
}

/// Read `len` bytes starting at `*offset`, advancing `*offset` past them.
///
/// Bounds- and overflow-checked: a `len` an attacker or a corrupted tag
/// picked to overflow `offset + len` fails the same way as one that simply
/// runs past the end of `bytes`, rather than panicking on the addition.
fn take<'b>(bytes: &'b [u8], offset: &mut usize, len: usize) -> Result<&'b [u8], DecodeError> {
    let end = offset.checked_add(len).ok_or(DecodeError::Truncated)?;
    let slice = bytes.get(*offset..end).ok_or(DecodeError::Truncated)?;
    *offset = end;
    Ok(slice)
}

/// Read one byte at `*offset`, advancing `*offset` past it.
fn take_u8(bytes: &[u8], offset: &mut usize) -> Result<u8, DecodeError> {
    take(bytes, offset, 1).map(|b| b[0])
}

/// Decode an NDEF message from its on-the-wire bytes.
///
/// Parses records until one has its `ME` (message end) header bit set, or
/// the input is exhausted, whichever happens first — a reader that trims
/// trailing padding (`0xFE` / zero fill) before calling this is not
/// required to, since running out of bytes ends the message rather than
/// erroring.
///
/// Returns [`DecodeError::Empty`] for a zero-length slice,
/// [`DecodeError::Reserved`] if a record's TNF is the reserved value `0x07`,
/// and [`DecodeError::Truncated`] if any header field claims more bytes than
/// remain — this function never panics or reads out of bounds on malformed
/// input.
pub fn decode(bytes: &[u8]) -> Result<Message, DecodeError> {
    if bytes.is_empty() {
        return Err(DecodeError::Empty);
    }

    let mut records = Vec::new();
    let mut offset = 0usize;

    while offset < bytes.len() {
        let header = take_u8(bytes, &mut offset)?;
        let me = header & 0x40 != 0;
        let sr = header & 0x10 != 0;
        let il = header & 0x08 != 0;
        let tnf = header & 0x07;

        if tnf == 0x07 {
            return Err(DecodeError::Reserved);
        }

        let type_len = usize::from(take_u8(bytes, &mut offset)?);
        let payload_len = if sr {
            usize::from(take_u8(bytes, &mut offset)?)
        } else {
            let b = take(bytes, &mut offset, 4)?;
            // `b` is exactly 4 bytes, so this array conversion cannot fail.
            u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize
        };
        let id_len = if il {
            usize::from(take_u8(bytes, &mut offset)?)
        } else {
            0
        };

        let type_field = take(bytes, &mut offset, type_len)?.to_vec();
        let id = if il {
            take(bytes, &mut offset, id_len)?.to_vec()
        } else {
            Vec::new()
        };
        let payload = take(bytes, &mut offset, payload_len)?.to_vec();

        records.push(Record {
            tnf,
            type_field,
            id,
            payload,
        });

        if me {
            break;
        }
    }

    Ok(Message { records })
}

/// Decode a Text record's payload tail as UTF-16, per the NFC Forum Text RTD.
///
/// A leading byte-order-mark (`U+FEFF` as `[0xFE, 0xFF]` or `[0xFF, 0xFE]`)
/// selects big- or little-endian and is consumed rather than included in the
/// result; with no BOM, big-endian is assumed. Lone surrogates and other
/// invalid sequences decode to `U+FFFD` (the replacement character) rather
/// than failing the whole record, since a single mangled character
/// shouldn't hide the rest of the text.
fn decode_utf16_text(bytes: &[u8]) -> Option<String> {
    if !bytes.len().is_multiple_of(2) {
        return None;
    }

    let mut big_endian = true;
    let mut skip_first = false;
    let [b0, b1] = bytes.first_chunk::<2>().copied()?;
    if [b0, b1] == [0xFE, 0xFF] {
        skip_first = true;
    } else if [b0, b1] == [0xFF, 0xFE] {
        big_endian = false;
        skip_first = true;
    }

    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .skip(usize::from(skip_first))
        .map(|pair| {
            if big_endian {
                u16::from_be_bytes([pair[0], pair[1]])
            } else {
                u16::from_le_bytes([pair[0], pair[1]])
            }
        });

    Some(
        core::char::decode_utf16(units)
            .map(|r| r.unwrap_or(core::char::REPLACEMENT_CHARACTER))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::{DecodeError, TYPE_TEXT, TYPE_URI, decode};
    use alloc::vec::Vec;

    /// Build a short (`SR`), non-chunked, no-ID record header + fields.
    fn short_record(mb: bool, me: bool, tnf: u8, type_field: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut header = 0x10; // SR
        if mb {
            header |= 0x80;
        }
        if me {
            header |= 0x40;
        }
        header |= tnf & 0x07;

        let mut out = Vec::new();
        out.push(header);
        out.push(type_field.len() as u8);
        out.push(payload.len() as u8);
        out.extend_from_slice(type_field);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn decodes_a_uri_record() {
        // 0x04 = "https://" prefix, followed by the rest of the URL.
        let mut payload = alloc::vec![0x04u8];
        payload.extend_from_slice(b"example.com");
        let bytes = short_record(true, true, 0x01, TYPE_URI, &payload);

        let message = decode(&bytes).expect("valid NDEF message");
        assert_eq!(message.records.len(), 1);
        let uri = message.records[0].as_uri().expect("URI record");
        assert_eq!(uri, "https://example.com");
    }

    #[test]
    fn decodes_a_text_record() {
        // status 0x02 = UTF-8, 2-byte language code "en".
        let mut payload = alloc::vec![0x02u8];
        payload.extend_from_slice(b"en");
        payload.extend_from_slice(b"Hello");
        let bytes = short_record(true, true, 0x01, TYPE_TEXT, &payload);

        let message = decode(&bytes).expect("valid NDEF message");
        assert_eq!(message.records.len(), 1);
        let text = message.records[0].as_text().expect("text record");
        assert_eq!(text.lang, "en");
        assert_eq!(text.text, "Hello");
    }

    #[test]
    fn two_records_second_terminates() {
        let mut bytes = short_record(true, false, 0x01, TYPE_URI, &[0x00]);
        bytes.extend(short_record(false, true, 0x01, TYPE_TEXT, &[0x00]));

        let message = decode(&bytes).expect("valid NDEF message");
        assert_eq!(message.records.len(), 2);
    }

    #[test]
    fn empty_input_is_rejected() {
        assert_eq!(decode(&[]), Err(DecodeError::Empty));
    }

    #[test]
    fn reserved_tnf_is_rejected() {
        let bytes = short_record(true, true, 0x07, &[], &[]);
        assert_eq!(decode(&bytes), Err(DecodeError::Reserved));
    }

    #[test]
    fn truncated_payload_is_rejected() {
        // Header claims a 10-byte payload but none follows.
        let bytes = [0xD1, 0x01, 10, b'U'];
        assert_eq!(decode(&bytes), Err(DecodeError::Truncated));
    }
}
