//! GATT UUIDs of the BlueFrog service, as u128 constants
//! (`Uuid::from(u128)`-friendly; byte order is handled by the BLE stack).

pub const SERVICE: u128 = 0x5a401523_ab2e_2548_c435_08c300000710;

/// Machine status bitfield (encoded, key-echo in byte 0).
pub const STATUS: u128 = 0x5a401524_ab2e_2548_c435_08c300000710;
/// Start-product command (encoded, key in first and last byte).
pub const START_PRODUCT: u128 = 0x5a401525_ab2e_2548_c435_08c300000710;
/// Brew progress (encoded, key-echo in byte 0 like [`STATUS`] — verified on
/// hardware 2026-08-09, see [`crate::progress`]; despite this crate's older
/// note here, it is not poll-only, `decode_read` applies).
pub const PROGRESS: u128 = 0x5a401527_ab2e_2548_c435_08c300000710;
/// Unidentified BlueFrog characteristic: served by the dongle (write-only),
/// seen in a 2026-08-09 GATT enumeration alongside [`PROGRESS`]; purpose
/// unknown.
pub const UNKNOWN_28: u128 = 0x5a401528_ab2e_2548_c435_08c300000710;
/// "P-Mode": heartbeat / goodbye / shutdown commands (encoded).
pub const P_MODE: u128 = 0x5a401529_ab2e_2548_c435_08c300000710;
/// Barista-mode lock/unlock (encoded).
pub const BARISTA: u128 = 0x5a401530_ab2e_2548_c435_08c300000710;
/// About machine: NOT encoded. Same layout as the manufacturer data,
/// plus version strings at offsets 27 (8 bytes) and 35 (17 bytes).
pub const ABOUT: u128 = 0x5a401531_ab2e_2548_c435_08c300000710;
/// Statistics command: write query, then poll it until ready (encoded,
/// no key echo on read-back).
pub const STATS_CMD: u128 = 0x5a401533_ab2e_2548_c435_08c300000710;
/// Statistics data: flat blob of 3-byte big-endian counters (encoded,
/// no key echo).
pub const STATS_DATA: u128 = 0x5a401534_ab2e_2548_c435_08c300000710;
/// The low half of [`STATS_DATA`]: bytes 0..100 of the same 200-byte blob,
/// as a plain read with no command handshake.
///
/// Catalogued as "unknown, read" until 2026-08-13, when re-reading the
/// 2026-08-09 capture showed its ciphertext is *byte-identical* to
/// `STATS_DATA`'s first 100 bytes. Decode it like `STATS_DATA`
/// ([`crate::decode_unchecked`] — no key echo).
pub const STATS_DATA_LOW: u128 = 0x5a401536_ab2e_2548_c435_08c300000710;
/// The high half of [`STATS_DATA`]: bytes 100..200 of the same blob.
///
/// ⚠️ **Decoding this from nibble zero produces noise**, which is why the
/// 2026-08-09 capture recorded it as unintelligible. The codec is
/// position-dependent ([`crate::codec`]), and these bytes were encoded at
/// their offset *within the 200-byte blob*: the shuffle's counter has to have
/// walked 200 nibbles before it reaches them. Decode 100 bytes of padding
/// followed by this payload and discard the padding, or carry the counter
/// across from [`STATS_DATA_LOW`].
///
/// Whether the two halves are an independent, always-lifetime view of the
/// counters — a read path with no write-then-poll and no sticky-0x0E race —
/// or merely a mirror of whatever the last query left in [`STATS_DATA`] is
/// **not yet established**; the discriminating test is to run a maintenance
/// query and read them again (`scripts/bluefrog_probe.py`, stage
/// `stats-views`).
pub const STATS_DATA_HIGH: u128 = 0x5a401537_ab2e_2548_c435_08c300000710;
/// "P-Mode read" — not reverse engineered.
pub const P_MODE_READ: u128 = 0x5a401538_ab2e_2548_c435_08c300000710;
