//! Statistics query framing and response parsing.

/// Query: lifetime per-product counters, all products.
///
/// Bytes 3-4 are the product-selection mask; see [`crate::encode_command`]
/// for why its key never overwrites them (protocol-bt-cpp's convention for
/// long commands truncates the mask and makes the machine omit some product
/// counters, verified on the EF562M).
pub const QUERY_LIFETIME_ALL: [u8; 5] = [0x00, 0x00, 0x01, 0xFF, 0xFF];
/// Query: maintenance counters (cleanings, filter changes, …), 2-byte values.
pub const QUERY_MAINTENANCE_COUNTERS: [u8; 5] = [0x00, 0x00, 0x04, 0x01, 0x00];
/// Query: maintenance wear percentages, 1-byte values.
///
/// The response is one byte per [`MAINTENANCE_KINDS`] entry, same index as
/// [`QUERY_MAINTENANCE_COUNTERS`]'s 2-byte values, giving the percent of that
/// service interval already used up; the rest of the 200-byte buffer is zero
/// padding. `0xff` marks a kind the machine keeps no interval for — on the
/// EF562M that is index 1, filter change, with no filter fitted.
///
/// Verified 2026-09-21 across a descale: the blob read `00 ff 64` before and
/// `00 ff 00` after, so the byte resets when the service it tracks is done.
/// On 2026-10-13 it read `64 ff 64`, byte 2 reset in the descale's rinse and
/// byte 0 in the clean after it; byte 4 read `0d` and `0f` for one minute each
/// and 0 otherwise.
pub const QUERY_MAINTENANCE_PERCENT: [u8; 5] = [0x00, 0x00, 0x08, 0x01, 0x00];
/// Query: the resettable per-product counter bank, same layout as
/// [`QUERY_LIFETIME_ALL`]'s response.
///
/// This is the machine XML's second, resettable bank (`@TR:42`). On article
/// 15416 mode 0x10 answers with a full 192-byte block layout whose every
/// counter sits below the lifetime bank's (block 0: 29316 against 29705),
/// which is what a bank reset at some point in the machine's life looks like.
/// [`total_agrees`] holds on it too.
///
/// The mode byte reads as a bitmask over statistics banks (0x01, 0x04, 0x08,
/// 0x10, 0x40). 0x02, 0x20 and 0x80 are refused with the busy marker on a
/// machine that is not busy; 0x40 is [`QUERY_CUPS_POURED`].
///
/// Nothing consumes this: it is a different bank, not a different view
/// of the same one, so a consumer has to decide what a reset means for its
/// history before diffing it. The counters this project publishes come from
/// [`QUERY_LIFETIME_ALL`].
pub const QUERY_DAILY_COUNTERS: [u8; 5] = [0x00, 0x00, 0x10, 0xFF, 0xFF];

/// Query: the cups poured, one total per counter bank. [`cups_poured`] reads the
/// answer.
///
/// [`cups`] computes the same figures from the banks themselves, so nothing
/// needs to send this.
pub const QUERY_CUPS_POURED: [u8; 5] = [0x00, 0x00, 0x40, 0xFF, 0xFF];

/// Counter value of an unset product slot: a 3-byte block reading `00 ff ff`.
///
/// This is the one real hardware produces: every unused slot in the
/// EF562M capture of 2026-08-06 is `00 ff ff`, i.e. 0x00FFFF = 65535 as a
/// 3-byte big-endian value.
pub const UNSET: u32 = 0xFFFF;
/// Counter value of a slot erased across all three bytes (`ff ff ff`).
///
/// Never observed on the EF562M (which uses [`UNSET`]); kept because an
/// all-ones 24-bit slot would otherwise read as a plausible 16 777 215 brews.
pub const UNSET_WIDE: u32 = 0xFF_FFFF;

/// Number of 3-byte counter blocks in the lifetime (mode-1) response.
/// The EF562M answers `QUERY_LIFETIME_ALL` with exactly 0x40 of them.
pub const LIFETIME_BLOCKS: usize = 0x40;
/// Length of the *meaningful* part of the lifetime (mode-1) response:
/// [`LIFETIME_BLOCKS`] × 3 = 192. The characteristic itself is longer (see
/// [`classify`]); everything past this is padding.
pub const LIFETIME_LEN: usize = LIFETIME_BLOCKS * 3;
/// Number of meaningful bytes in the maintenance (mode-4) response: six 2-byte
/// big-endian values.
pub const MAINTENANCE_VALUES_LEN: usize = MAINTENANCE_KINDS.len() * 2;
/// Shortest blob that can be a maintenance (mode-4) response: the six values
/// plus the two pad bytes the EF562M appended in the 2026-07-30 capture.
pub const MAINTENANCE_LEN: usize = MAINTENANCE_VALUES_LEN + 2;

/// Decoded byte 0 of a `STATS_CMD` read-back once a query has been answered.
const COMPLETE_MARKER: u8 = 0x0E;
/// Decoded byte 0 of a `STATS_CMD` read-back when the machine took the query up
/// but refuses to answer it, which is what a running care programme does.
const BUSY_MARKER: u8 = 0x0F;

/// What a decoded `STATS_CMD` read-back says about one query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Readiness {
    /// Nothing about this query yet: the dongle is working on it, or the
    /// read-back still describes another one.
    Pending,
    /// The query is answered and the data characteristic holds the response.
    Complete,
    /// The machine refuses the query, and the data characteristic still holds
    /// an earlier response. Every refusal in the captures lasted until the next
    /// command; none turned into a completion.
    Busy,
}

/// Read a decoded `STATS_CMD` read-back as the status of the query whose mode
/// selector (byte 2 of the command) is `mode`.
///
/// Byte 0 is the marker and byte 1 echoes the mode of the query it belongs to.
/// Both stay in place until the dongle picks the next command up, so a marker
/// with another mode's echo is [`Readiness::Pending`]. Two queries of the *same*
/// mode in a row are indistinguishable here; the caller has to see a `Pending`
/// or let enough time pass before it believes the marker.
pub fn readiness(decoded: &[u8], mode: u8) -> Readiness {
    match decoded {
        [COMPLETE_MARKER, echo, ..] if *echo == mode => Readiness::Complete,
        [BUSY_MARKER, echo, ..] if *echo == mode => Readiness::Busy,
        _ => Readiness::Pending,
    }
}

/// Which query a decoded stats-data blob answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum BlobKind {
    /// Mode 1: per-product lifetime counters (`QUERY_LIFETIME_ALL`).
    Lifetime,
    /// Mode 4: maintenance counters (`QUERY_MAINTENANCE_COUNTERS`).
    Maintenance,
    /// Mode 8: maintenance wear percentages (`QUERY_MAINTENANCE_PERCENT`).
    Wear,
}

/// Why a decoded stats-data blob could not be parsed for the query it was
/// meant to answer.
///
/// The dongle's command characteristic keeps reporting the *previous*
/// command's completion marker, so a read can hand back another query's
/// response (see docs/archive/RESEARCH.md, "Stats handshake"). [`readiness`]
/// tells those apart by mode; these are the check on the content itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum BlobError {
    /// Shorter than the shortest response any query can produce.
    TooShort { len: usize, min: usize },
    /// Long enough to be a response, but shaped like none of them: not
    /// maintenance-padded, and too short to hold the lifetime blocks.
    Unrecognized { len: usize },
    /// A well-formed response to *another* query — almost certainly a stale
    /// read of the previous command's output.
    WrongMode { got: BlobKind, len: usize },
    /// Shaped like a lifetime response, but block 0 does not agree with the
    /// per-product counters it is supposed to total (see [`total_agrees`]).
    /// A torn or mis-decoded blob, not a machine.
    TotalMismatch { block0: u32, product_sum: u32 },
}

/// Tell which query a freshly read stats-data blob answers, from its content.
///
/// Length does not discriminate. On the EF562M (capture 2026-08-06)
/// `5a401534` is a fixed 200-byte buffer for every mode; only the
/// meaningful prefix differs (192 bytes of counter blocks, 12 bytes of
/// maintenance values or 6 bytes of wear percentages). Some captures came back at exactly 192 / 14 bytes,
/// so both shapes are accepted.
///
/// The rules, in order:
///
/// * **Wear**: maintenance-shaped, and also zero from byte
///   [`MAINTENANCE_KINDS`]`.len()` (6) onward without being all zeroes. A
///   maintenance response has its rinse counters there, and a machine rinses
///   at every power-on, so only one that has never rinsed is misread.
/// * **Maintenance**: at least [`MAINTENANCE_LEN`] bytes and every byte from
///   [`MAINTENANCE_VALUES_LEN`] (12) onward is zero. The machine pads the rest
///   of the buffer with zeroes, and a lifetime response never is all-zero past
///   byte 12 — unused product slots read `00 ff ff`.
/// * **Lifetime**: at least [`LIFETIME_LEN`] bytes and *not* maintenance-shaped.
///
/// One case is ambiguous: a factory-fresh machine whose every
/// counter is zero produces a lifetime blob that is all zeroes past byte 12
/// and so classifies as maintenance. That is accepted — publishing zeroes for
/// a machine that has brewed nothing is correct either way, the maintenance
/// values parsed out of it are also zero, and `metrics`' sanity window guards
/// the transition to the first real counts.
pub fn classify(decoded: &[u8]) -> Result<BlobKind, BlobError> {
    let len = decoded.len();
    if len < MAINTENANCE_LEN {
        return Err(BlobError::TooShort {
            len,
            min: MAINTENANCE_LEN,
        });
    }
    if is_maintenance_shaped(decoded) {
        let (percentages, rest) = decoded.split_at(MAINTENANCE_KINDS.len());
        let wear = rest.iter().all(|&b| b == 0) && percentages.iter().any(|&b| b != 0);
        return Ok(if wear {
            BlobKind::Wear
        } else {
            BlobKind::Maintenance
        });
    }
    if len < LIFETIME_LEN {
        return Err(BlobError::Unrecognized { len });
    }
    Ok(BlobKind::Lifetime)
}

/// The maintenance signature: long enough, and nothing but zeroes past the six
/// values (see [`classify`]).
fn is_maintenance_shaped(decoded: &[u8]) -> bool {
    decoded.len() >= MAINTENANCE_LEN && decoded[MAINTENANCE_VALUES_LEN..].iter().all(|&b| b == 0)
}

/// Check that `decoded` can only be a lifetime (mode-1) response.
///
/// Call this before [`counters`] on anything that came off the wire: the
/// maintenance response — the one that actually turns up on a stale read —
/// parses into a handful of nonsense product counters that look entirely
/// plausible.
pub fn validate_lifetime(decoded: &[u8]) -> Result<(), BlobError> {
    match classify(decoded)? {
        BlobKind::Lifetime => {}
        got => {
            return Err(BlobError::WrongMode {
                got,
                len: decoded.len(),
            });
        }
    }
    // The shape check above says "these are counter blocks"; this says the
    // blocks agree with each other. A blob that classifies as lifetime and
    // whose total does not follow its products has been torn or mis-decoded
    // somewhere in the middle, which no length or padding test can see.
    if total_agrees(decoded) == Some(false) {
        return Err(BlobError::TotalMismatch {
            block0: counters(decoded)
                .find(|&(code, _)| code == 0)
                .map_or(0, |(_, v)| v),
            product_sum: product_sum(decoded),
        });
    }
    Ok(())
}

/// Iterate the decoded stats-data blob as (product_code, count).
///
/// Block 0 is the machine's own "total" counter (see [`BLOCK_ZERO_MODULUS`]
/// for what it actually counts); blocks 1.. are indexed by product code.
/// Unset slots ([`UNSET`], [`UNSET_WIDE`]) are skipped.
///
/// Only the first [`LIFETIME_LEN`] bytes are read, so the machine's trailing
/// padding cannot become a phantom 65th block; a trailing 1-2 byte remainder
/// of a shorter blob is ignored.
///
/// This does no shape checking, so that a blob whose shape is already known
/// good is not re-validated; run [`validate_lifetime`] on anything freshly
/// read.
pub fn counters(decoded: &[u8]) -> impl Iterator<Item = (u8, u32)> + '_ {
    decoded
        .get(..LIFETIME_LEN)
        .unwrap_or(decoded)
        .as_chunks::<3>()
        .0
        .iter()
        .enumerate()
        .map(|(i, c)| (i as u8, u32::from_be_bytes([0, c[0], c[1], c[2]])))
        .filter(|&(_, v)| v != UNSET && v != UNSET_WIDE)
}

/// What block 0 is counted modulo: the machine's total is a 16-bit counter,
/// even though the blob gives it a 3-byte slot like every other block.
///
/// Block 0 counts products dispensed — one per button press, so a "2 Espressi"
/// adds 1, not 2. On the co-working EF562M, which has wrapped it once, it reads
/// the per-product sum less exactly 65536:
///
/// | date | Σ product counters | block 0 | difference |
/// |---|---|---|---|
/// | 2026-07-30 | 71037 | 5501 | 65536 |
/// | 2026-08-09 | 71217 | 5681 | 65536 |
///
/// The ten-day movement agrees too (+180 products, +180 on block 0). Article
/// 15416, which has dispensed fewer than 65536 products, reads block 0 equal to
/// the sum outright (29705 both sides), and the relation holds on that
/// machine's resettable bank ([`QUERY_DAILY_COUNTERS`]) too.
/// [`validate_lifetime`] rejects a blob that breaks it.
pub const BLOCK_ZERO_MODULUS: u32 = 1 << 16;

/// Sum of the per-product counters (every set block except block 0).
///
/// Unset slots are skipped, exactly as [`counters`] skips them. Does no shape
/// checking; run [`validate_lifetime`] first on anything off the wire.
pub fn product_sum(decoded: &[u8]) -> u32 {
    counters(decoded)
        .filter(|&(code, _)| code != 0)
        .map(|(_, count)| count)
        .sum()
}

/// Cups poured according to a counter bank: its [`product_sum`] with the pair
/// products counted twice. Does no shape checking, like [`product_sum`].
pub fn cups(decoded: &[u8]) -> u32 {
    counters(decoded)
        .filter(|&(code, _)| code != 0)
        .map(|(code, count)| count * u32::from(cup_count_ef562(code)))
        .sum()
}

/// The answer to [`QUERY_CUPS_POURED`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CupsPoured {
    /// [`cups`] of the [`QUERY_LIFETIME_ALL`] bank.
    pub lifetime: u32,
    /// [`cups`] of the [`QUERY_DAILY_COUNTERS`] bank.
    pub resettable: u32,
}

/// Parse a decoded mode-0x40 blob: counter blocks of which only the first two
/// are set. `None` for any other shape, a counter bank included.
pub fn cups_poured(decoded: &[u8]) -> Option<CupsPoured> {
    if decoded.len() < LIFETIME_LEN {
        return None;
    }
    let mut set = counters(decoded);
    match (set.next(), set.next(), set.next()) {
        (Some((0, lifetime)), Some((1, resettable)), None) => Some(CupsPoured {
            lifetime,
            resettable,
        }),
        _ => None,
    }
}

/// Whether block 0 agrees with the per-product counters, i.e. whether
/// `block0 == product_sum % `[`BLOCK_ZERO_MODULUS`].
///
/// `None` when the blob carries no block 0 at all (too short to hold one, or
/// block 0 itself unset), which is not a disagreement — there is simply
/// nothing to compare.
///
/// [`validate_lifetime`] rejects a blob this returns `Some(false)` for; see
/// [`BLOCK_ZERO_MODULUS`] for the figures from both machines it holds on.
pub fn total_agrees(decoded: &[u8]) -> Option<bool> {
    let total = counters(decoded).find(|&(code, _)| code == 0)?.1;
    Some(total == product_sum(decoded) % BLOCK_ZERO_MODULUS)
}

/// Maintenance-operation kinds in the mode-4 (`QUERY_MAINTENANCE_COUNTERS`)
/// response, in wire order (from protocol-bt-cpp's `StatParseMode` handling).
///
/// Three indices are observed rather than borrowed. The descale captured on
/// 2026-09-21 (`docs/captures/bluefrog-clean-20260921-113145.jsonl`, a
/// before/after snapshot either side of the programme) moved index 2
/// 107 → 108, and index 4 3849 → 3850 from the rinse the programme ends with.
/// The 2026-10-13 capture (`docs/captures/bluefrog-care-20261013-110201.jsonl`,
/// read every minute) repeats both inside the descale's rinse and moves index 0
/// 117 → 118 inside the clean that followed it, the minute its wear byte in
/// [`QUERY_MAINTENANCE_PERCENT`] went 100 → 0. Indices 1, 3 and 5 have not
/// moved and are still protocol-bt-cpp's word.
pub const MAINTENANCE_KINDS: [&str; 6] = [
    "cleaning",
    "filter_change",
    "descaling",
    "cappuccino_rinse",
    "coffee_rinse",
    "cappuccino_clean",
];

/// Parse a decoded mode-4 maintenance blob into one count per
/// [`MAINTENANCE_KINDS`] entry.
///
/// Layout verified on the EF562M against the JURA app (2026-07-30): six
/// 2-byte big-endian values, no leading total block (the app's "total" is
/// the sum). Zeroes are real counts, not unset slots. Only the first
/// [`MAINTENANCE_VALUES_LEN`] bytes are read; the rest of the 200-byte buffer
/// is the machine's zero padding.
///
/// Validates the shape rather than truncating: a short blob would publish
/// zeroes for the kinds it did not cover, and a blob full of counter blocks is
/// the lifetime response arriving one command late (see [`classify`]).
pub fn maintenance_values(decoded: &[u8]) -> Result<[u16; MAINTENANCE_KINDS.len()], BlobError> {
    match classify(decoded)? {
        BlobKind::Maintenance => {}
        got => {
            return Err(BlobError::WrongMode {
                got,
                len: decoded.len(),
            });
        }
    }

    let mut values = [0u16; MAINTENANCE_KINDS.len()];
    for (slot, c) in values
        .iter_mut()
        .zip(decoded[..MAINTENANCE_VALUES_LEN].as_chunks::<2>().0)
    {
        *slot = u16::from_be_bytes([c[0], c[1]]);
    }
    Ok(values)
}

/// Zip [`maintenance_values`]'s output back onto the kind names, for logging.
pub fn maintenance_counters(
    values: &[u16; MAINTENANCE_KINDS.len()],
) -> impl Iterator<Item = (&'static str, u16)> + '_ {
    MAINTENANCE_KINDS.iter().zip(values).map(|(&k, &v)| (k, v))
}

/// How much of each service interval is used up, in percent, as the machine
/// reports it. 100 is due; an overdue service stays at 100 in the captures.
///
/// `None` is a service the machine keeps no interval for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Wear {
    pub cleaning: Option<u8>,
    pub filter_change: Option<u8>,
    pub descaling: Option<u8>,
}

/// Wire value of a service without an interval.
const NO_INTERVAL: u8 = 0xFF;

/// Parse a decoded mode-8 ([`QUERY_MAINTENANCE_PERCENT`]) blob.
///
/// An all-zero blob is accepted although [`classify`] calls it maintenance: it
/// is what a machine with a filter reports right after all three services.
/// Values are passed through unclamped.
pub fn maintenance_wear(decoded: &[u8]) -> Result<Wear, BlobError> {
    match classify(decoded)? {
        BlobKind::Wear => {}
        BlobKind::Maintenance if decoded.iter().all(|&b| b == 0) => {}
        got => {
            return Err(BlobError::WrongMode {
                got,
                len: decoded.len(),
            });
        }
    }
    let percent = |index: usize| Some(decoded[index]).filter(|&b| b != NO_INTERVAL);
    Ok(Wear {
        cleaning: percent(0),
        filter_change: percent(1),
        descaling: percent(2),
    })
}

/// Drink names for the EF562 (Jura X6 family — what the co-working X300
/// reports as), from the JURA app's machine XML.
pub fn product_name_ef562(code: u8) -> Option<&'static str> {
    Some(match code {
        0x01 => "Ristretto",
        0x02 => "Espresso",
        0x03 => "Coffee",
        0x0C => "Pot",
        0x0D => "Hotwater Portion",
        0x11 => "2 Ristretti",
        0x12 => "2 Espressi",
        0x13 => "2 Coffee",
        0x2D => "Hotwater Portion (Green tea)",
        0x2F => "1 coffee special",
        0x30 => "Espresso Doppio",
        0x3F => "2 coffee special",
        _ => return None,
    })
}

/// Whether an EF562 product brews two shots, and therefore has a second
/// strength worth believing.
///
/// Read straight off [`product_name_ef562`]'s table: the three "2 ×" pairs
/// (0x11 2 Ristretti, 0x12 2 Espressi, 0x13 2 Coffee), the doppio (0x30) and
/// the two-cup special (0x3F). See docs/archive/RESEARCH.md's product list for
/// the provenance of the table itself.
///
/// The PROGRESS payload's byte 4 carries a phantom shot-2 strength on products
/// that have no second shot — a plain Coffee (0x03) was captured with bytes 3
/// and 4 both reading 0x08 for the whole brew (2026-08-09, see
/// [`crate::progress::BrewProgress::strength2`]) — so anything that sums the two
/// shots has to know which products really have two. On the doppio the same
/// capture shows byte 4 following the strength knob at the second shot's
/// boundary, so the byte is genuine there and summing is right.
///
/// Conservative about what it does not know: a code this table does not name at
/// all is a single shot here, because an unrecognised product cannot prove it
/// has a second one. Pot (0x0C) is single by the same rule — it is many cups
/// from one recipe and nothing captured shows it reporting a second strength.
pub const fn is_double_shot_ef562(code: u8) -> bool {
    matches!(code, 0x11 | 0x12 | 0x13 | 0x30 | 0x3F)
}

/// How many cups an EF562 product fills: 2 for the four pair products, 1 for
/// everything else including the doppio.
///
/// The pairs are 0x11 (2 Ristretti), 0x12 (2 Espressi), 0x13 (2 Coffee) and 0x3F
/// (2 coffee special): two cups of the recipe, side by side, one button press.
/// The doppio (0x30) is not one — it is two sequential shots into a single cup,
/// which the 2026-08-09 capture shows by resetting the dispensed byte at the
/// shot boundary.
///
/// The PROGRESS payload does not say how many cups fill. On 2026-08-13 the
/// co-working X300 poured a 2 Coffee (0x13) as 2 x 100 ml and the payload
/// reported 100: bytes 5 and 6 (dispensed and target) are per-cup
/// figures while both cups fill in one pass, so a consumer that reads them as
/// the whole product halves a pair. The supporting evidence for "one pass"
/// rather than two banked cycles: 55 s end to end (a single 115 ml Coffee takes
/// 31-39 s in the capture, so two full cycles do not fit), no aborts, exactly one
/// brew event and no dispensed reset at 1 Hz polling.
///
/// The counters do not say either: a pair moves its own counter and block 0 by
/// one each (see [`BLOCK_ZERO_MODULUS`]).
///
/// Distinct from [`is_double_shot_ef562`]: that one answers "is byte 4 a real
/// second strength", this one answers "how many cups came out", and the doppio
/// is the product where the two answers differ.
///
/// Conservative in the same way as the rest of this table: a code nothing names
/// is one cup. Pot (0x0C) too — it fills a carafe from one recipe and no capture
/// shows its volume reported per anything.
pub const fn cup_count_ef562(code: u8) -> u8 {
    match code {
        0x11 | 0x12 | 0x13 | 0x3F => 2,
        _ => 1,
    }
}

/// Whether an EF562 product's PROGRESS byte 4 is a strength worth believing —
/// true for the doppio (0x30) alone.
///
/// Stricter than [`is_double_shot_ef562`]. Byte 4 is capture-proven genuine on
/// exactly one product: the 2026-08-09 doppio, whose
/// byte 4 followed the strength knob across the second shot's boundary while
/// byte 3 held its own value. Everywhere else the byte has only ever been a
/// phantom — a plain Coffee (0x03) repeating byte 3's 0x08 for the whole brew in
/// that capture, and the 2026-08-13 2 Coffee (0x13) reading a flat 0x00 beside a
/// byte 3 of 0xfe.
///
/// So the pairs are excluded even though they genuinely brew twice: two cups from
/// one grind setting is one strength, and nothing observed shows their byte 4
/// carrying a second one. A pair reports shot 1 — the knob setting that ground
/// the beans — and if evidence ever arrives that a pair's byte 4 is real, this
/// predicate is the one line that has to change.
pub const fn strength2_is_genuine_ef562(code: u8) -> bool {
    code == 0x30
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Captured from the co-working EF562M on 2026-07-30; the JURA app showed
    /// 71 cleanings, 25 filter changes, 29 descalings, 2704 coffee rinses at
    /// the time. This read came back at exactly [`MAINTENANCE_LEN`] bytes; the
    /// 200-byte form of the same response is [`CAPTURE_MAINTENANCE`].
    const MAINTENANCE_BLOB: [u8; MAINTENANCE_LEN] = [
        0x00, 0x47, 0x00, 0x19, 0x00, 0x1d, 0x00, 0x00, 0x0a, 0x90, 0x00, 0x00, 0x00, 0x00,
    ];

    /// The width of the `5a401534` characteristic on the EF562M: a fixed
    /// buffer, the same for both query modes.
    const CAPTURE_LEN: usize = 200;

    /// Lifetime (mode 1, mask 0xFFFF) response captured from the co-working
    /// X300/EF562M on 2026-08-06, after `decode_unchecked`. 64 three-byte
    /// big-endian blocks (block 0 = total, then indexed by product code),
    /// followed by 8 bytes of padding — 200 bytes in total, which is *not* a
    /// whole number of blocks. Unused slots read `00 ff ff` ([`UNSET`]).
    #[rustfmt::skip]
    const CAPTURE_LIFETIME: [u8; CAPTURE_LEN] = [
        // blocks 0x00..0x07
        0x00, 0x16, 0x06,  0x00, 0x0f, 0xc5,  0x00, 0x2a, 0x3e,  0x00, 0x52, 0x2c,
        0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,
        // blocks 0x08..0x0f
        0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,
        0x00, 0x00, 0x2e,  0x00, 0x08, 0x0c,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,
        // blocks 0x10..0x17
        0x00, 0xff, 0xff,  0x00, 0x0b, 0x42,  0x00, 0x42, 0xf5,  0x00, 0x12, 0xb6,
        0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,
        // blocks 0x18..0x1f
        0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,
        0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,
        // blocks 0x20..0x27
        0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,
        0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,
        // blocks 0x28..0x2f
        0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,
        0x00, 0xff, 0xff,  0x00, 0x06, 0x65,  0x00, 0xff, 0xff,  0x00, 0x15, 0x77,
        // blocks 0x30..0x37
        0x00, 0x03, 0xe4,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,
        0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,
        // blocks 0x38..0x3f
        0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,
        0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0xff, 0xff,  0x00, 0x00, 0xf0,
        // 8 bytes of padding past the 192 meaningful ones
        0x00, 0x00, 0x00,  0x00, 0x00, 0x00,  0x00, 0x00,
    ];

    /// Maintenance (mode 4) response captured in the same session: six 2-byte
    /// big-endian values, then zeroes all the way to byte 199.
    const CAPTURE_MAINTENANCE: [u8; CAPTURE_LEN] = {
        let head: [u8; MAINTENANCE_VALUES_LEN] = [
            0x00, 0x47, 0x00, 0x19, 0x00, 0x1d, 0x00, 0x00, 0x0a, 0x9e, 0x00, 0x00,
        ];
        let mut blob = [0u8; CAPTURE_LEN];
        let mut i = 0;
        while i < MAINTENANCE_VALUES_LEN {
            blob[i] = head[i];
            i += 1;
        }
        blob
    };

    /// A full-length lifetime blob: `blocks` as 3-byte big-endian values,
    /// padded out to [`LIFETIME_LEN`] with erased (all-ones) slots.
    fn lifetime_blob(blocks: &[u32]) -> Vec<u8> {
        let mut blob: Vec<u8> = blocks
            .iter()
            .flat_map(|v: &u32| v.to_be_bytes()[1..].to_vec())
            .collect();
        blob.resize(LIFETIME_LEN, 0xFF);
        blob
    }

    /// Wear (mode 8) responses, padded to the 200-byte buffer.
    fn wear_blob(head: [u8; 6]) -> [u8; CAPTURE_LEN] {
        let mut blob = [0u8; CAPTURE_LEN];
        blob[..6].copy_from_slice(&head);
        blob
    }

    /// `STATS_CMD` read-backs as captured (2026-08-14 and 2026-10-13).
    #[test]
    fn readiness_requires_the_mode_echo() {
        const COMPLETE_4: [u8; 5] = [0x0e, 0x04, 0x01, 0x00, 0x00];
        const COMPLETE_8: [u8; 5] = [0x0e, 0x08, 0x01, 0x00, 0x00];
        const COMPLETE_1: [u8; 5] = [0x0e, 0x01, 0xff, 0xff, 0xff];

        assert_eq!(readiness(&COMPLETE_4, 0x04), Readiness::Complete);
        assert_eq!(readiness(&COMPLETE_8, 0x08), Readiness::Complete);
        assert_eq!(readiness(&COMPLETE_1, 0x01), Readiness::Complete);

        assert_eq!(readiness(&COMPLETE_8, 0x04), Readiness::Pending);
        assert_eq!(readiness(&COMPLETE_4, 0x08), Readiness::Pending);
        assert_eq!(readiness(&COMPLETE_1, 0x04), Readiness::Pending);
        assert_eq!(readiness(&COMPLETE_4, 0x01), Readiness::Pending);
    }

    #[test]
    fn readiness_reads_0x0f_as_busy() {
        let busy = [0x0f, 0x08, 0x01, 0x00, 0x00];
        assert_eq!(readiness(&busy, 0x08), Readiness::Busy);
        assert_eq!(readiness(&busy, 0x04), Readiness::Pending);
    }

    /// While the dongle works on a query the read-back is the command itself,
    /// key first, so a key equal to a marker value must not look like one.
    #[test]
    fn readiness_of_a_command_being_worked_on_is_pending() {
        for key in [0x2a, 0x0e, 0x0f] {
            let working = [key, 0x00, 0x08, 0x01, 0x00];
            assert_eq!(readiness(&working, 0x08), Readiness::Pending);
        }
        assert_eq!(readiness(&[], 0x08), Readiness::Pending);
        assert_eq!(readiness(&[0x0e], 0x08), Readiness::Pending);
    }

    /// A mode-8 answer read back for a mode-4 query: `64 ff 64` would be 25855
    /// cleanings.
    #[test]
    fn a_wear_response_is_not_maintenance_counters() {
        for head in [
            [0x0a, 0xff, 0x0a, 0, 0, 0],
            [0x00, 0xff, 0x64, 0, 0, 0],
            [0x64, 0xff, 0x64, 0, 0x0d, 0],
        ] {
            let blob = wear_blob(head);
            assert_eq!(classify(&blob), Ok(BlobKind::Wear));
            let wrong = BlobError::WrongMode {
                got: BlobKind::Wear,
                len: CAPTURE_LEN,
            };
            assert_eq!(maintenance_values(&blob), Err(wrong));
            assert_eq!(validate_lifetime(&blob), Err(wrong));
        }
    }

    /// Every distinct mode-8 answer in the captures: 2026-08-14, either side
    /// of the 2026-09-21 descale, and through both programmes of 2026-10-13,
    /// where byte 4 (the coffee rinse) is briefly non-zero.
    #[test]
    fn parses_the_captured_wear_responses() {
        for (head, cleaning, descaling) in [
            ([0x0a, 0xff, 0x0a, 0, 0, 0], 10, 10),
            ([0x00, 0xff, 0x64, 0, 0, 0], 0, 100),
            ([0x00, 0xff, 0x00, 0, 0, 0], 0, 0),
            ([0x64, 0xff, 0x64, 0, 0, 0], 100, 100),
            ([0x64, 0xff, 0x64, 0, 0x0d, 0], 100, 100),
            ([0x64, 0xff, 0x00, 0, 0, 0], 100, 0),
            ([0x00, 0xff, 0x00, 0, 0x0f, 0], 0, 0),
        ] {
            assert_eq!(
                maintenance_wear(&wear_blob(head)),
                Ok(Wear {
                    cleaning: Some(cleaning),
                    filter_change: None,
                    descaling: Some(descaling),
                })
            );
        }
        assert_eq!(
            maintenance_wear(&wear_blob([0; 6])),
            Ok(Wear {
                cleaning: Some(0),
                filter_change: Some(0),
                descaling: Some(0),
            })
        );
    }

    /// The reverse of [`a_wear_response_is_not_maintenance_counters`].
    #[test]
    fn other_responses_are_not_wear() {
        assert_eq!(
            maintenance_wear(&CAPTURE_MAINTENANCE),
            Err(BlobError::WrongMode {
                got: BlobKind::Maintenance,
                len: CAPTURE_LEN,
            })
        );
        assert_eq!(
            maintenance_wear(&CAPTURE_LIFETIME),
            Err(BlobError::WrongMode {
                got: BlobKind::Lifetime,
                len: CAPTURE_LEN,
            })
        );
        assert_eq!(
            maintenance_wear(&[0x64, 0xff, 0x64]),
            Err(BlobError::TooShort {
                len: 3,
                min: MAINTENANCE_LEN,
            })
        );
    }

    #[test]
    fn parses_readme_example_blob() {
        // From the protocol-bt-cpp README: total 334, unset slots 0xFFFF,
        // product 3 ("Coffee") = 152. The 0xFF padding stands in for the
        // EF562's unused tail slots.
        let blob = lifetime_blob(&[
            0x00014E, 0x000000, 0x000027, 0x000098, 0x00000A, 0x00FFFF, 0x000003, 0x00FFFF,
            0x000009,
        ]);

        // The README prints the first few blocks, not a whole machine, so its
        // total counts products this excerpt does not contain (334 against the
        // 213 here) and `validate_lifetime` turns it away. Parsing goes through
        // `counters` directly, which validates nothing.
        assert_eq!(
            validate_lifetime(&blob),
            Err(BlobError::TotalMismatch {
                block0: 334,
                product_sum: 213,
            })
        );
        let parsed: Vec<_> = counters(&blob).collect();
        assert_eq!(
            parsed,
            vec![
                (0, 334),
                (1, 0),
                (2, 0x27),
                (3, 152),
                (4, 10),
                (6, 3),
                (8, 9),
            ]
        );
    }

    /// Erased slots must not turn into ~16.7 million brews.
    #[test]
    fn skips_wide_unset_slots() {
        let blob = lifetime_blob(&[0x00014E, 0xFFFFFF, 0x000098]);
        assert_eq!(
            counters(&blob).collect::<Vec<_>>(),
            vec![(0, 334), (2, 152)]
        );
    }

    /// The 200-byte capture: classified as lifetime, and every non-[`UNSET`]
    /// block decoded (values cross-checked against the JURA app).
    #[test]
    fn parses_200_byte_lifetime_capture() {
        assert_eq!(classify(&CAPTURE_LIFETIME), Ok(BlobKind::Lifetime));
        assert_eq!(validate_lifetime(&CAPTURE_LIFETIME), Ok(()));
        assert_eq!(
            counters(&CAPTURE_LIFETIME).collect::<Vec<_>>(),
            vec![
                (0x00, 5638),  // total
                (0x01, 4037),  // Ristretto
                (0x02, 10814), // Espresso
                (0x03, 21036), // Coffee
                (0x0C, 46),    // Pot
                (0x0D, 2060),  // Hotwater Portion
                (0x11, 2882),  // 2 Ristretti
                (0x12, 17141), // 2 Espressi
                (0x13, 4790),  // 2 Coffee
                (0x2D, 1637),  // Hotwater Portion (Green tea)
                (0x2F, 5495),  // 1 coffee special
                (0x30, 996),   // Espresso Doppio
                (0x3F, 240),   // 2 coffee special
            ]
        );
    }

    /// Block 0 is the product sum wrapped at 16 bits: 5638 against a sum of
    /// 71174. The other two readings are tabulated on [`BLOCK_ZERO_MODULUS`].
    #[test]
    fn block_zero_is_the_product_sum_wrapped_at_16_bits() {
        assert_eq!(product_sum(&CAPTURE_LIFETIME), 71174);
        assert_eq!(71174 % BLOCK_ZERO_MODULUS, 5638);
        assert_eq!(total_agrees(&CAPTURE_LIFETIME), Some(true));
    }

    /// A blob whose total does not follow its products is caught, and one with
    /// no total at all is "nothing to compare" rather than a disagreement.
    #[test]
    fn total_agrees_reports_disagreement_and_absence_apart() {
        let mut tampered = CAPTURE_LIFETIME;
        tampered[2] = tampered[2].wrapping_add(1); // block 0, low byte
        assert_eq!(total_agrees(&tampered), Some(false));

        // Block 0 present but *unset* is skipped by `counters`, so there is no
        // total in the blob to check against.
        let mut untotalled = CAPTURE_LIFETIME;
        untotalled[..3].copy_from_slice(&[0x00, 0xff, 0xff]);
        assert_eq!(total_agrees(&untotalled), None);

        assert_eq!(total_agrees(&[]), None);
    }

    #[test]
    fn product_sum_skips_block_zero() {
        // Sum excludes the total, so it is the sum of the twelve products.
        let with_total: u32 = counters(&CAPTURE_LIFETIME).map(|(_, v)| v).sum();
        assert_eq!(with_total - product_sum(&CAPTURE_LIFETIME), 5638);
    }

    /// The 8 padding bytes are not a whole block, but they must not become a
    /// 65th (all-zero) one either.
    #[test]
    fn lifetime_capture_padding_yields_no_extra_block() {
        assert_eq!(counters(&CAPTURE_LIFETIME).count(), 13);
        assert!(counters(&CAPTURE_LIFETIME).all(|(code, _)| (code as usize) < LIFETIME_BLOCKS));
    }

    #[test]
    fn parses_200_byte_maintenance_capture() {
        assert_eq!(classify(&CAPTURE_MAINTENANCE), Ok(BlobKind::Maintenance));
        let values = maintenance_values(&CAPTURE_MAINTENANCE).unwrap();
        assert_eq!(values, [71, 25, 29, 0, 2718, 0]);
        assert_eq!(
            maintenance_counters(&values).collect::<Vec<_>>(),
            vec![
                ("cleaning", 71),
                ("filter_change", 25),
                ("descaling", 29),
                ("cappuccino_rinse", 0),
                ("coffee_rinse", 2718),
                ("cappuccino_clean", 0),
            ]
        );
    }

    /// With both responses 200 bytes long, only the content keeps them apart.
    #[test]
    fn rejects_each_200_byte_capture_as_the_other_mode() {
        assert_eq!(
            validate_lifetime(&CAPTURE_MAINTENANCE),
            Err(BlobError::WrongMode {
                got: BlobKind::Maintenance,
                len: CAPTURE_LEN,
            })
        );
        assert_eq!(
            maintenance_values(&CAPTURE_LIFETIME),
            Err(BlobError::WrongMode {
                got: BlobKind::Lifetime,
                len: CAPTURE_LEN,
            })
        );
    }

    #[test]
    fn parses_real_maintenance_blob() {
        let values = maintenance_values(&MAINTENANCE_BLOB).unwrap();
        assert_eq!(
            maintenance_counters(&values).collect::<Vec<_>>(),
            vec![
                ("cleaning", 71),
                ("filter_change", 25),
                ("descaling", 29),
                ("cappuccino_rinse", 0),
                ("coffee_rinse", 2704),
                ("cappuccino_clean", 0),
            ]
        );
    }

    /// The dongle can hand back the previous command's maintenance response,
    /// which parses into a handful of
    /// perfectly plausible product counters (1638429 ristretti, ...).
    #[test]
    fn rejects_maintenance_blob_as_lifetime() {
        assert_eq!(
            validate_lifetime(&MAINTENANCE_BLOB),
            Err(BlobError::WrongMode {
                got: BlobKind::Maintenance,
                len: MAINTENANCE_LEN,
            })
        );
    }

    /// ... and the mirror image: the lifetime response read while expecting
    /// maintenance counters.
    #[test]
    fn rejects_lifetime_blob_as_maintenance() {
        let blob = lifetime_blob(&[0x00014E]);
        assert_eq!(
            maintenance_values(&blob),
            Err(BlobError::WrongMode {
                got: BlobKind::Lifetime,
                len: LIFETIME_LEN,
            })
        );
    }

    #[test]
    fn rejects_short_maintenance_blob() {
        // Anything below the shortest observed response is refused outright
        // (see `maintenance_values`).
        for len in [8, MAINTENANCE_VALUES_LEN, MAINTENANCE_LEN - 1] {
            assert_eq!(
                maintenance_values(&MAINTENANCE_BLOB[..len]),
                Err(BlobError::TooShort {
                    len,
                    min: MAINTENANCE_LEN,
                })
            );
        }
        assert!(maintenance_values(&MAINTENANCE_BLOB).is_ok());
    }

    /// A blob with counter-block content but not enough of it is neither
    /// response — the padded 200-byte one, on the other hand, is fine.
    #[test]
    fn rejects_truncated_lifetime_blobs_but_accepts_padded_ones() {
        // Total and the one product that accounts for it, so the block-0 check
        // passes and only the lengths are under test.
        let blob = lifetime_blob(&[0x00014E, 0x00014E]);
        assert_eq!(
            validate_lifetime(&blob[..LIFETIME_LEN - 3]),
            Err(BlobError::Unrecognized {
                len: LIFETIME_LEN - 3,
            })
        );
        assert_eq!(
            validate_lifetime(&blob[..8]),
            Err(BlobError::TooShort {
                len: 8,
                min: MAINTENANCE_LEN,
            })
        );

        // Not a whole number of blocks, which is what the hardware sends: the
        // trailing bytes are padding, not a block.
        let mut padded = blob.clone();
        padded.extend_from_slice(&[0x00; CAPTURE_LEN - LIFETIME_LEN]);
        assert_eq!(validate_lifetime(&padded), Ok(()));
        assert_eq!(
            counters(&padded).collect::<Vec<_>>(),
            vec![(0, 334), (1, 334)]
        );
    }

    #[test]
    fn tolerates_trailing_remainder() {
        // A validated blob is a whole number of blocks, but `counters` itself
        // still drops an incomplete tail rather than panicking.
        let blob = [0x00, 0x01, 0x4E, 0xAB, 0xCD];
        assert_eq!(counters(&blob).collect::<Vec<_>>(), vec![(0, 334)]);
    }

    /// Every code the EF562 table names, split the way the second strength byte
    /// has to be read — and everything the table does not name treated as a
    /// single shot, since an unknown product cannot prove it has two.
    #[test]
    fn only_the_pairs_and_the_doppio_are_two_shot() {
        for code in [0x11, 0x12, 0x13, 0x30, 0x3F] {
            assert!(
                is_double_shot_ef562(code),
                "{:#04x} ({:?}) should be two-shot",
                code,
                product_name_ef562(code)
            );
        }
        // Named singles, Pot included: one recipe, one strength byte to trust.
        for code in [0x01, 0x02, 0x03, 0x0C, 0x0D, 0x2D, 0x2F] {
            assert!(
                !is_double_shot_ef562(code),
                "{:#04x} ({:?}) should be single-shot",
                code,
                product_name_ef562(code)
            );
        }
        // Nothing outside the table claims a second shot.
        for code in 0u8..=u8::MAX {
            if product_name_ef562(code).is_none() {
                assert!(!is_double_shot_ef562(code), "{code:#04x} is not a product");
            }
        }
    }

    /// The three banks of the 2026-09-21 `after` snapshot
    /// (`docs/captures/bluefrog-clean-20260921-113145.jsonl`): the mode-0x40
    /// answer is the other two with the pairs counted twice.
    #[test]
    fn cups_poured_agrees_with_the_counter_banks() {
        let bank = |set: &[(usize, u32)]| {
            let mut blocks = [UNSET; LIFETIME_BLOCKS];
            for &(code, count) in set {
                blocks[code] = count;
            }
            lifetime_blob(&blocks)
        };
        #[rustfmt::skip]
        let lifetime = bank(&[
            (0x00, 30908), (0x01, 103), (0x02, 2240), (0x03, 17129), (0x0C, 8), (0x0D, 313),
            (0x11, 159), (0x12, 3140), (0x13, 5161), (0x2D, 11), (0x2F, 2395), (0x30, 89),
            (0x3F, 160),
        ]);
        #[rustfmt::skip]
        let resettable = bank(&[
            (0x00, 30519), (0x01, 100), (0x02, 2201), (0x03, 16931), (0x0C, 7), (0x0D, 312),
            (0x11, 158), (0x12, 3097), (0x13, 5085), (0x2D, 11), (0x2F, 2383), (0x30, 75),
            (0x3F, 159),
        ]);
        let poured = bank(&[(0, 39528), (1, 39018)]);

        assert_eq!(total_agrees(&lifetime), Some(true));
        assert_eq!(total_agrees(&resettable), Some(true));
        assert_eq!(
            cups_poured(&poured),
            Some(CupsPoured {
                lifetime: cups(&lifetime),
                resettable: cups(&resettable),
            })
        );

        assert!(matches!(
            validate_lifetime(&poured),
            Err(BlobError::TotalMismatch { .. })
        ));
        assert_eq!(cups_poured(&lifetime), None);
        assert_eq!(cups_poured(&CAPTURE_MAINTENANCE), None);
        assert_eq!(cups_poured(&poured[..LIFETIME_LEN - 1]), None);
    }

    /// The pairs fill two cups; the doppio's two shots fill one. This is the
    /// split [`is_double_shot_ef562`] cannot make, and getting it wrong halves a
    /// pair's volume (2026-08-13: 2 x 100 ml poured, 100 recorded).
    #[test]
    fn only_the_pairs_fill_two_cups() {
        for code in [0x11, 0x12, 0x13, 0x3F] {
            assert_eq!(
                cup_count_ef562(code),
                2,
                "{:#04x} ({:?}) pours two cups",
                code,
                product_name_ef562(code)
            );
        }
        // The doppio is the one two-shot product that is still one cup, and
        // every single is one cup by definition.
        for code in [0x01, 0x02, 0x03, 0x0C, 0x0D, 0x2D, 0x2F, 0x30] {
            assert_eq!(
                cup_count_ef562(code),
                1,
                "{:#04x} ({:?}) pours one cup",
                code,
                product_name_ef562(code)
            );
        }
        // An unnamed code cannot prove it pours two.
        for code in 0u8..=u8::MAX {
            if product_name_ef562(code).is_none() {
                assert_eq!(cup_count_ef562(code), 1, "{code:#04x} is not a product");
            }
        }
    }

    /// Byte 4 is believed on the doppio and nowhere else — the pairs included,
    /// which is where this parts company with [`is_double_shot_ef562`].
    #[test]
    fn only_the_doppio_has_a_believable_second_strength() {
        assert!(strength2_is_genuine_ef562(0x30));
        for code in 0u8..=u8::MAX {
            if code != 0x30 {
                assert!(
                    !strength2_is_genuine_ef562(code),
                    "{:#04x} ({:?}) has no proven second strength",
                    code,
                    product_name_ef562(code)
                );
            }
        }
        // Every pair is two-shot yet has no second strength to believe: two cups
        // from one grind setting.
        for code in [0x11, 0x12, 0x13, 0x3F] {
            assert!(is_double_shot_ef562(code));
            assert!(!strength2_is_genuine_ef562(code));
            assert_eq!(cup_count_ef562(code), 2);
        }
    }
}
