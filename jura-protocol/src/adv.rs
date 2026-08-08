//! The BLE advertisement: is this a BlueFrog, and what does it say about the
//! machine?
//!
//! A connectable advertisement (and its scan response) is a sequence of
//! length-prefixed AD structures — `[len][type][payload; len - 1]` — and the
//! dongle identifies itself in two of them, which do **not** have to arrive in
//! the same report: the local name in an advertisement and the manufacturer
//! data in the scan response is the common split. [`parse`] therefore reports
//! what it found rather than a yes/no, and the caller merges reports and
//! decides (see `firmware::ble::scan`).
//!
//! Nothing here allocates, logs or looks at the radio; it is a walk over one
//! report's bytes. Malformed input is *terminated on*, never trusted: a zero
//! length or a structure claiming to run past the end of the report ends the
//! walk and keeps whatever was found before it.

use crate::{ADV_NAME_PREFIX, MANUFACTURER_ID, MachineInfo};

/// AD type: shortened local name.
pub const AD_SHORTENED_NAME: u8 = 0x08;
/// AD type: complete local name.
pub const AD_COMPLETE_NAME: u8 = 0x09;
/// AD type: manufacturer-specific data, prefixed with a company identifier.
pub const AD_MANUFACTURER_DATA: u8 = 0xFF;

/// What one advertisement report said about a dongle.
///
/// Borrowed from the report, so it cannot outlive it — the only borrow is
/// [`Self::short_mfg_data`], which exists purely so the caller can log the
/// bytes it could not use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AdvMatch<'a> {
    /// A local name starting with [`ADV_NAME_PREFIX`] was present.
    pub name_match: bool,
    /// Manufacturer data with JURA's company identifier ([`MANUFACTURER_ID`])
    /// was present. True even when the data was too short to parse.
    pub mfg_match: bool,
    /// The machine description, when the manufacturer data carried a full one.
    pub info: Option<MachineInfo>,
    /// The manufacturer payload *after* the company identifier, when it was
    /// ours but too short for [`MachineInfo::parse`]. For the caller's log
    /// line; there is nothing else to do with it.
    pub short_mfg_data: Option<&'a [u8]>,
}

impl AdvMatch<'_> {
    /// Whether this report identifies a BlueFrog dongle at all.
    ///
    /// Either half is enough: the two travel in separate reports, and the
    /// authoritative key source is the About characteristic anyway.
    pub fn is_match(&self) -> bool {
        self.name_match || self.mfg_match
    }
}

/// Walks one advertisement (or scan-response) report's AD structures.
pub fn parse(data: &[u8]) -> AdvMatch<'_> {
    let mut found = AdvMatch::default();

    let mut rest = data;
    // Two bytes is the smallest structure that can say anything: a length and
    // a type.
    while rest.len() >= 2 {
        let len = rest[0] as usize;
        // `len == 0` is the "end of significant data" padding every report may
        // carry; a length running past the end of the report is malformed.
        // Either way there is nothing left to read.
        if len == 0 || len + 1 > rest.len() {
            break;
        }
        let ad_type = rest[1];
        let payload = &rest[2..1 + len];
        match ad_type {
            AD_SHORTENED_NAME | AD_COMPLETE_NAME => {
                if let Ok(name) = core::str::from_utf8(payload)
                    && name.starts_with(ADV_NAME_PREFIX)
                {
                    found.name_match = true;
                }
            }
            AD_MANUFACTURER_DATA if payload.len() >= 2 => {
                let company = u16::from_le_bytes([payload[0], payload[1]]);
                if company == MANUFACTURER_ID {
                    found.mfg_match = true;
                    found.info = MachineInfo::parse(&payload[2..]);
                    if found.info.is_none() {
                        found.short_mfg_data = Some(&payload[2..]);
                    }
                }
            }
            _ => {}
        }
        rest = &rest[1 + len..];
    }

    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One AD structure: `[len][type][payload]`.
    fn ad(ad_type: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(payload.len() + 2);
        out.push(payload.len() as u8 + 1);
        out.push(ad_type);
        out.extend_from_slice(payload);
        out
    }

    /// The manufacturer payload of the co-working machine: key 0x2a, BF
    /// V05.08, article 15154, machine 10008, serial 5, built 2020-01-28.
    fn machine_data() -> Vec<u8> {
        let mut d = vec![0u8; 12];
        d[0] = 0x2A;
        d[1] = 5;
        d[2] = 8;
        d[4..6].copy_from_slice(&15154u16.to_le_bytes());
        d[6..8].copy_from_slice(&10008u16.to_le_bytes());
        d[8..10].copy_from_slice(&5u16.to_le_bytes());
        d[10..12].copy_from_slice(&(((2020u16 - 1990) << 9) | (1 << 5) | 28).to_le_bytes());
        d
    }

    /// Manufacturer data as it goes on the wire: company identifier first.
    fn mfg(company: u16, data: &[u8]) -> Vec<u8> {
        let mut payload = company.to_le_bytes().to_vec();
        payload.extend_from_slice(data);
        ad(AD_MANUFACTURER_DATA, &payload)
    }

    #[test]
    fn matches_on_the_name_alone() {
        let report = ad(AD_COMPLETE_NAME, ADV_NAME_PREFIX.as_bytes());
        let found = parse(&report);
        assert!(found.is_match());
        assert!(found.name_match);
        assert!(!found.mfg_match);
        assert_eq!(found.info, None);
    }

    /// The shortened form carries the same prefix, and the real dongle appends
    /// a suffix to it.
    #[test]
    fn matches_on_a_shortened_name_with_a_suffix() {
        let mut name = ADV_NAME_PREFIX.as_bytes().to_vec();
        name.extend_from_slice(b" 1234");
        let report = ad(AD_SHORTENED_NAME, &name);
        assert!(parse(&report).name_match);
    }

    #[test]
    fn matches_on_the_manufacturer_data_alone() {
        let report = mfg(MANUFACTURER_ID, &machine_data());
        let found = parse(&report);
        assert!(found.is_match());
        assert!(!found.name_match);
        assert!(found.mfg_match);
        assert_eq!(found.info.unwrap().key, 0x2A);
        assert_eq!(found.info.unwrap().article_number, 15154);
        assert_eq!(found.short_mfg_data, None);
    }

    #[test]
    fn matches_both_halves_in_one_report() {
        let mut report = ad(AD_COMPLETE_NAME, ADV_NAME_PREFIX.as_bytes());
        report.extend_from_slice(&mfg(MANUFACTURER_ID, &machine_data()));
        let found = parse(&report);
        assert!(found.name_match);
        assert!(found.mfg_match);
        assert_eq!(found.info.unwrap().serial_number, 5);
    }

    /// Another vendor's beacon is not ours, however well-formed.
    #[test]
    fn ignores_another_company_id() {
        let report = mfg(MANUFACTURER_ID + 1, &machine_data());
        let found = parse(&report);
        assert!(!found.is_match());
        assert!(!found.mfg_match);
        assert_eq!(found.info, None);
        assert_eq!(found.short_mfg_data, None);
    }

    /// Ours, but not enough of it to describe a machine: still a match (it is
    /// the dongle), with the bytes handed back for the log.
    #[test]
    fn reports_manufacturer_data_that_is_too_short() {
        let report = mfg(MANUFACTURER_ID, &[0x2A, 5, 8]);
        let found = parse(&report);
        assert!(found.is_match());
        assert!(found.mfg_match);
        assert_eq!(found.info, None);
        assert_eq!(found.short_mfg_data, Some(&[0x2A, 5, 8][..]));
    }

    /// A company identifier needs two bytes; one is not a manufacturer
    /// structure we can read at all.
    #[test]
    fn ignores_manufacturer_data_shorter_than_a_company_id() {
        let report = ad(AD_MANUFACTURER_DATA, &[0xAB]);
        assert!(!parse(&report).is_match());
    }

    /// A structure claiming more bytes than the report holds ends the walk —
    /// but what was already found is kept.
    #[test]
    fn stops_at_a_truncated_structure() {
        let mut report = ad(AD_COMPLETE_NAME, ADV_NAME_PREFIX.as_bytes());
        let mut truncated = mfg(MANUFACTURER_ID, &machine_data());
        truncated.truncate(truncated.len() - 4);
        report.extend_from_slice(&truncated);

        let found = parse(&report);
        assert!(found.name_match);
        assert!(!found.mfg_match, "the truncated structure must not be read");
    }

    /// Zero-padding after the last real structure terminates the walk rather
    /// than looping on it forever.
    #[test]
    fn stops_at_a_zero_length_terminator() {
        let mut report = ad(AD_COMPLETE_NAME, ADV_NAME_PREFIX.as_bytes());
        report.extend_from_slice(&[0, 0, 0, 0]);
        // Past the terminator, so it must not be seen.
        report.extend_from_slice(&mfg(MANUFACTURER_ID, &machine_data()));

        let found = parse(&report);
        assert!(found.name_match);
        assert!(!found.mfg_match);
    }

    #[test]
    fn empty_input_matches_nothing() {
        assert_eq!(parse(&[]), AdvMatch::default());
        assert!(!parse(&[]).is_match());
        // A lone length byte is not a structure either.
        assert!(!parse(&[0x02]).is_match());
    }
}
