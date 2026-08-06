//! Statistics query framing and response parsing.

/// Query: lifetime per-product counters, all products.
///
/// Encode with `encode_command(.., key_in_last_byte = false)`: bytes 3-4 are
/// the product-selection mask, and overriding the trailing 0xFF with the key
/// (protocol-bt-cpp's convention for long commands) truncates the mask and
/// makes the machine omit some product counters (verified on the EF562M).
pub const QUERY_LIFETIME_ALL: [u8; 5] = [0x00, 0x00, 0x01, 0xFF, 0xFF];
/// Query: maintenance counters (cleanings, filter changes, …), 2-byte values.
pub const QUERY_MAINTENANCE_COUNTERS: [u8; 5] = [0x00, 0x00, 0x04, 0x01, 0x00];
/// Query: maintenance wear percentages, 1-byte values.
pub const QUERY_MAINTENANCE_PERCENT: [u8; 5] = [0x00, 0x00, 0x08, 0x01, 0x00];

/// Counter value of an unset product slot (3-byte read of a 16-bit
/// all-ones pattern).
pub const UNSET: u32 = 0xFFFF;
/// Counter value of a slot erased across all three bytes. The EF562 pads with
/// the 16-bit pattern above, but an all-ones 24-bit slot would otherwise read
/// as a plausible 16 777 215 brews.
pub const UNSET_WIDE: u32 = 0xFF_FFFF;

/// Number of 3-byte counter blocks in the lifetime (mode-1) response.
/// The EF562M answers `QUERY_LIFETIME_ALL` with exactly 0x40 of them.
pub const LIFETIME_BLOCKS: usize = 0x40;
/// Length of the lifetime (mode-1) response: [`LIFETIME_BLOCKS`] × 3 = 192.
pub const LIFETIME_LEN: usize = LIFETIME_BLOCKS * 3;
/// Length of the maintenance (mode-4) response on the EF562M: six 2-byte
/// values plus two pad bytes.
pub const MAINTENANCE_LEN: usize = MAINTENANCE_KINDS.len() * 2 + 2;

/// Why a decoded stats-data blob could not be parsed for the query it was
/// meant to answer.
///
/// The dongle's command characteristic keeps reporting the *previous*
/// command's completion marker, so a read can hand back the other query's
/// response (see RESEARCH.md, "Stats handshake"). The two responses have very
/// different lengths (192 vs. 14 bytes), which makes the length the cheapest
/// and most reliable way to tell them apart before anything is published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum BlobError {
    /// Shorter than the response this query produces.
    TooShort { len: usize, min: usize },
    /// Not a whole number of counter blocks.
    Misaligned { len: usize },
    /// Long enough to be another query's (longer) response — almost certainly
    /// a stale read of the previous command's output.
    WrongMode { len: usize, max: usize },
}

/// Check that `decoded` can only be a lifetime (mode-1) response.
///
/// Call this before [`counters`] on anything that came off the wire: a blob
/// that is too short (the 14-byte maintenance response is the one that
/// actually happens) parses into a handful of nonsense product counters that
/// look entirely plausible.
pub fn validate_lifetime(decoded: &[u8]) -> Result<(), BlobError> {
    if decoded.len() < LIFETIME_LEN {
        return Err(BlobError::TooShort {
            len: decoded.len(),
            min: LIFETIME_LEN,
        });
    }
    if !decoded.len().is_multiple_of(3) {
        return Err(BlobError::Misaligned { len: decoded.len() });
    }
    Ok(())
}

/// Iterate the decoded stats-data blob as (product_code, count).
///
/// Block 0 is the machine's own "total" counter; blocks 1.. are indexed by
/// product code. Unset slots ([`UNSET`], [`UNSET_WIDE`]) are skipped. A
/// trailing 1-2 byte remainder is ignored.
///
/// This does no shape checking, so that a blob whose length is already known
/// good is not re-validated; run [`validate_lifetime`] on anything freshly
/// read.
pub fn counters(decoded: &[u8]) -> impl Iterator<Item = (u8, u32)> + '_ {
    decoded
        .chunks_exact(3)
        .enumerate()
        .map(|(i, c)| (i as u8, u32::from_be_bytes([0, c[0], c[1], c[2]])))
        .filter(|&(_, v)| v != UNSET && v != UNSET_WIDE)
}

/// Maintenance-operation kinds in the mode-4 (`QUERY_MAINTENANCE_COUNTERS`)
/// response, in wire order (from protocol-bt-cpp's `StatParseMode` handling).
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
/// the sum). Zeroes are real counts, not unset slots.
///
/// Validates the shape rather than truncating: a short blob used to publish
/// zeroes for the kinds it did not cover, and a *long* one is the lifetime
/// response arriving one command late (see [`BlobError`]).
pub fn maintenance_values(decoded: &[u8]) -> Result<[u16; MAINTENANCE_KINDS.len()], BlobError> {
    let min = MAINTENANCE_KINDS.len() * 2;
    if decoded.len() < min {
        return Err(BlobError::TooShort {
            len: decoded.len(),
            min,
        });
    }
    if decoded.len() >= LIFETIME_LEN {
        return Err(BlobError::WrongMode {
            len: decoded.len(),
            max: LIFETIME_LEN - 1,
        });
    }

    let mut values = [0u16; MAINTENANCE_KINDS.len()];
    for (slot, c) in values.iter_mut().zip(decoded.chunks_exact(2)) {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Captured from the co-working EF562M on 2026-07-30; the JURA app showed
    /// 71 cleanings, 25 filter changes, 29 descalings, 2704 coffee rinses at
    /// the time.
    const MAINTENANCE_BLOB: [u8; MAINTENANCE_LEN] = [
        0x00, 0x47, 0x00, 0x19, 0x00, 0x1d, 0x00, 0x00, 0x0a, 0x90, 0x00, 0x00, 0x00, 0x00,
    ];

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

    #[test]
    fn parses_readme_example_blob() {
        // From the protocol-bt-cpp README: total 334, unset slots 0xFFFF,
        // product 3 ("Coffee") = 152. The 0xFF padding stands in for the
        // EF562's unused tail slots.
        let blob = lifetime_blob(&[
            0x00014E, 0x000000, 0x000027, 0x000098, 0x00000A, 0x00FFFF, 0x000003, 0x00FFFF,
            0x000009,
        ]);

        assert_eq!(validate_lifetime(&blob), Ok(()));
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

    /// The bug this validation exists for: the dongle hands back the previous
    /// command's maintenance response, whose 14 bytes parse into four
    /// perfectly plausible product counters (1638429 ristretti, ...).
    #[test]
    fn rejects_maintenance_blob_as_lifetime() {
        assert_eq!(
            validate_lifetime(&MAINTENANCE_BLOB),
            Err(BlobError::TooShort {
                len: MAINTENANCE_LEN,
                min: LIFETIME_LEN,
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
                len: LIFETIME_LEN,
                max: LIFETIME_LEN - 1,
            })
        );
    }

    #[test]
    fn rejects_short_maintenance_blob() {
        assert_eq!(
            maintenance_values(&MAINTENANCE_BLOB[..8]),
            Err(BlobError::TooShort { len: 8, min: 12 })
        );
        // Twelve bytes is the whole payload; the two pad bytes are optional.
        assert!(maintenance_values(&MAINTENANCE_BLOB[..12]).is_ok());
    }

    #[test]
    fn rejects_truncated_and_misaligned_lifetime_blobs() {
        let blob = lifetime_blob(&[0x00014E]);
        assert_eq!(
            validate_lifetime(&blob[..LIFETIME_LEN - 3]),
            Err(BlobError::TooShort {
                len: LIFETIME_LEN - 3,
                min: LIFETIME_LEN,
            })
        );
        let mut long = blob.clone();
        long.push(0x00);
        assert_eq!(
            validate_lifetime(&long),
            Err(BlobError::Misaligned {
                len: LIFETIME_LEN + 1
            })
        );
    }

    #[test]
    fn tolerates_trailing_remainder() {
        // A validated blob is a whole number of blocks, but `counters` itself
        // still drops an incomplete tail rather than panicking.
        let blob = [0x00, 0x01, 0x4E, 0xAB, 0xCD];
        assert_eq!(counters(&blob).collect::<Vec<_>>(), vec![(0, 334)]);
    }
}
