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

/// Iterate the decoded stats-data blob as (product_code, count).
///
/// Block 0 is the machine's own "total" counter; blocks 1.. are indexed by
/// product code. Unset slots (`UNSET`) are skipped. A trailing 1-2 byte
/// remainder is ignored.
pub fn counters(decoded: &[u8]) -> impl Iterator<Item = (u8, u32)> + '_ {
    decoded
        .chunks_exact(3)
        .enumerate()
        .map(|(i, c)| (i as u8, u32::from_be_bytes([0, c[0], c[1], c[2]])))
        .filter(|&(_, v)| v != UNSET)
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

/// Iterate a decoded mode-4 maintenance blob as (kind, count).
///
/// Layout verified on the EF562M against the JURA app (2026-07-30): six
/// 2-byte big-endian values, no leading total block (the app's "total" is
/// the sum). Zeroes are real counts, not unset slots.
pub fn maintenance_counters(decoded: &[u8]) -> impl Iterator<Item = (&'static str, u16)> + '_ {
    MAINTENANCE_KINDS
        .iter()
        .zip(decoded.chunks_exact(2))
        .map(|(&kind, c)| (kind, u16::from_be_bytes([c[0], c[1]])))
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

    #[test]
    fn parses_readme_example_blob() {
        // From the protocol-bt-cpp README: total 334, unset slots 0xFFFF,
        // product 3 ("Coffee") = 152.
        let blob: Vec<u8> = [
            0x00014E, 0x000000, 0x000027, 0x000098, 0x00000A, 0x00FFFF, 0x000003, 0x00FFFF,
            0x000009,
        ]
        .iter()
        .flat_map(|v: &u32| v.to_be_bytes()[1..].to_vec())
        .collect();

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

    #[test]
    fn parses_real_maintenance_blob() {
        // Captured from the co-working EF562M on 2026-07-30; the JURA app
        // showed 71 cleanings, 25 filter changes, 29 descalings, 2704 coffee
        // rinses at the time.
        let blob = [
            0x00, 0x47, 0x00, 0x19, 0x00, 0x1d, 0x00, 0x00, 0x0a, 0x90, 0x00, 0x00, 0x00, 0x00,
        ];
        assert_eq!(
            maintenance_counters(&blob).collect::<Vec<_>>(),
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

    #[test]
    fn tolerates_trailing_remainder() {
        let blob = [0x00, 0x01, 0x4E, 0xAB, 0xCD];
        assert_eq!(counters(&blob).collect::<Vec<_>>(), vec![(0, 334)]);
    }
}
