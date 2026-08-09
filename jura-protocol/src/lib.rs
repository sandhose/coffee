//! Jura "BlueFrog" (TT214H) BLE protocol.
//!
//! Pure `core` — no BLE stack, no alloc. The caller does the GATT I/O; this
//! crate does the byte work: the obfuscation codec, command framing, and
//! parsing of advertisements / About / statistics / machine-status payloads.
//!
//! Protocol reference: Jutta-Proto/protocol-bt-cpp and AlexxIT/Jura
//! (see docs/archive/RESEARCH.md at the repository root).

#![cfg_attr(not(test), no_std)]

pub mod adv;
pub mod codec;
pub mod progress;
pub mod stats;
pub mod status;
pub mod uuids;

use codec::enc_dec;

/// Company identifier of the manufacturer data carrying the key/model info.
pub const MANUFACTURER_ID: u16 = 0x00AB;

/// Local name prefix the dongle advertises.
pub const ADV_NAME_PREFIX: &str = "TT214H BlueFrog";

/// Machine metadata, present both in the BLE advertisement's manufacturer
/// data and (same layout) in the unencoded About characteristic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct MachineInfo {
    /// Codec key for all encoded characteristics.
    pub key: u8,
    pub bf_ver_major: u8,
    pub bf_ver_minor: u8,
    /// Look this up in the JURA app's JOE_MACHINES.TXT to identify the model
    /// (15154 = X6 / EF562 family).
    pub article_number: u16,
    pub machine_number: u16,
    pub serial_number: u16,
    /// Production date, packed: `((y - 1990) << 9) | (m << 5) | d`.
    pub prod_date_raw: u16,
}

impl MachineInfo {
    /// Parse the layout shared by manufacturer data and the About
    /// characteristic. Needs at least 12 bytes.
    pub fn parse(data: &[u8]) -> Option<Self> {
        if data.len() < 12 {
            return None;
        }
        let u16le = |i: usize| u16::from_le_bytes([data[i], data[i + 1]]);
        Some(Self {
            key: data[0],
            bf_ver_major: data[1],
            bf_ver_minor: data[2],
            article_number: u16le(4),
            machine_number: u16le(6),
            serial_number: u16le(8),
            prod_date_raw: u16le(10),
        })
    }

    /// Production date as (year, month, day), if set.
    pub fn prod_date(&self) -> Option<(u16, u8, u8)> {
        if self.prod_date_raw == 0 {
            return None;
        }
        Some((
            ((self.prod_date_raw & 0xFE00) >> 9) + 1990,
            ((self.prod_date_raw & 0x01E0) >> 5) as u8,
            (self.prod_date_raw & 0x001F) as u8,
        ))
    }
}

/// Error decoding an encoded characteristic read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct KeyMismatch {
    /// The decoded key echo, or `None` when the read was empty — a GATT read
    /// that returned no bytes echoes nothing, which is a failed read rather
    /// than some particular wrong byte.
    pub got: Option<u8>,
}

/// Encode an outgoing command in place.
///
/// Byte 0 is always overwritten with the key before encoding, and that is
/// the *only* byte this crate keys: protocol-bt-cpp also writes the key into
/// the last byte of long structured commands (the 5-byte stats query,
/// start-product), but on the EF562M that clobbers bytes 3-4 of the stats
/// query — the product-selection mask — and the machine returns 0 for some
/// counters instead of their real value (verified: `..FF 2A` reads 0x30/0x3F
/// as 0, `..FF FF` reads everything; see README.md/docs/archive/RESEARCH.md). So this
/// implementation never does that.
///
/// An empty buffer is left alone: there is no command in it to key, and this
/// crate never panics on a caller's byte slice.
pub fn encode_command(buf: &mut [u8], key: u8) {
    let Some(first) = buf.first_mut() else {
        return;
    };
    *first = key;
    enc_dec(buf, key);
}

/// Decode an encoded characteristic read in place, verifying the key echo in
/// byte 0 (wrong key or garbage read otherwise).
///
/// An empty read is a [`KeyMismatch`] with no byte: nothing came back, so
/// nothing vouches for the key.
pub fn decode_read(buf: &mut [u8], key: u8) -> Result<(), KeyMismatch> {
    enc_dec(buf, key);
    match buf.first() {
        Some(&got) if got == key => Ok(()),
        got => Err(KeyMismatch { got: got.copied() }),
    }
}

/// Decode without the key-echo check (statistics command/data reads don't
/// echo the key).
pub fn decode_unchecked(buf: &mut [u8], key: u8) {
    enc_dec(buf, key);
}

/// Heartbeat, encoded and ready to write to the P-Mode characteristic.
/// Required at least every ~10 s (9 s to be safe) or the dongle drops the
/// connection ~20 s after it was established.
pub fn heartbeat(key: u8) -> [u8; 3] {
    let mut buf = [0x00, 0x7F, 0x80];
    encode_command(&mut buf, key);
    buf
}

/// Graceful goodbye, written to P-Mode right before disconnecting.
pub fn goodbye(key: u8) -> [u8; 3] {
    let mut buf = [0x00, 0x7F, 0x81];
    encode_command(&mut buf, key);
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Worked example from the protocol-bt-cpp README: key 0x2A,
    /// heartbeat 0x2A7F80 encodes to 0x77656D.
    #[test]
    fn heartbeat_reference_vector() {
        assert_eq!(heartbeat(0x2A), [0x77, 0x65, 0x6D]);
    }

    #[test]
    fn decode_read_checks_key_echo() {
        let mut buf = [0x77, 0x65, 0x6D];
        decode_read(&mut buf, 0x2A).unwrap();
        assert_eq!(buf, [0x2A, 0x7F, 0x80]);

        let mut buf = [0x77, 0x65, 0x6D];
        assert_eq!(
            decode_read(&mut buf, 0x77),
            Err(KeyMismatch { got: Some(0x56) })
        );
    }

    /// `encode_command` must key byte 0 only. protocol-bt-cpp also keys the
    /// last byte of long commands, which on the EF562M clobbers the stats
    /// query's product-selection mask (bytes 3-4) — see the doc comment on
    /// `encode_command`. Round-tripping the real query through encode then
    /// decode must hand back the original bytes save for that one keyed byte,
    /// including the mask.
    #[test]
    fn encode_command_leaves_the_last_byte_alone() {
        let mut buf = crate::stats::QUERY_LIFETIME_ALL;
        encode_command(&mut buf, 0x2A);
        decode_unchecked(&mut buf, 0x2A);

        let mut expected = crate::stats::QUERY_LIFETIME_ALL;
        expected[0] = 0x2A; // the only byte `encode_command` is allowed to key
        assert_eq!(buf, expected);
    }

    /// The crate's contract is "never panic on wire bytes", and a zero-length
    /// GATT read is wire bytes too: the BLE stack can hand back an empty
    /// notification or a truncated read at any time.
    #[test]
    fn empty_buffers_are_handled_rather_than_indexed() {
        let mut empty: [u8; 0] = [];
        encode_command(&mut empty, 0x2A);
        assert_eq!(empty, []);

        let mut empty: [u8; 0] = [];
        assert_eq!(
            decode_read(&mut empty, 0x2A),
            Err(KeyMismatch { got: None }),
            "an empty read echoes nothing, so it cannot verify the key"
        );

        let mut empty: [u8; 0] = [];
        decode_unchecked(&mut empty, 0x2A);
    }

    #[test]
    fn machine_info_from_real_advertisement() {
        // Reconstructed from the co-working machine: key 0x2a, BF V05.08,
        // article 15154, machine 10008, serial 5, built 2020-01-28.
        let mut adv = [0u8; 16];
        adv[0] = 0x2A;
        adv[1] = 5;
        adv[2] = 8;
        adv[4..6].copy_from_slice(&15154u16.to_le_bytes());
        adv[6..8].copy_from_slice(&10008u16.to_le_bytes());
        adv[8..10].copy_from_slice(&5u16.to_le_bytes());
        adv[10..12].copy_from_slice(&(((2020u16 - 1990) << 9) | (1 << 5) | 28).to_le_bytes());

        let info = MachineInfo::parse(&adv).unwrap();
        assert_eq!(info.key, 0x2A);
        assert_eq!(info.article_number, 15154);
        assert_eq!(info.machine_number, 10008);
        assert_eq!(info.serial_number, 5);
        assert_eq!(info.prod_date(), Some((2020, 1, 28)));
        assert!(MachineInfo::parse(&adv[..11]).is_none());
    }
}
