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
/// "P-Mode read" — not reverse engineered.
pub const P_MODE_READ: u128 = 0x5a401538_ab2e_2548_c435_08c300000710;
