//! Machine status: the alert bitfield of characteristic `5a401524`.
//!
//! Unlike statistics, this needs no command handshake — it is a plain encoded
//! read: decode with the key ([`crate::decode_read`], which also verifies the
//! key echo in byte 0), then bytes 1.. are a bitfield of active alerts,
//! MSB-first within each byte: alert `i` lives in byte `(i >> 3) + 1` at
//! bit `7 - (i & 7)`. Both reference implementations (Jutta-Proto's
//! `parse_machine_status`, AlexxIT/Jura's `Device.read_alerts`) extract it
//! exactly this way.
//!
//! Which alert a bit means is machine-specific, defined in the JURA app's
//! `<ALERTS>` block per machine family; [`alert_ef562`] is the EF562 table
//! (article 15154 — what the co-working X300 reports as).

/// How the caller should treat an alert.
///
/// From the `Type` attribute of the machine XML's `<ALERT>` entries; the
/// unqualified ones are transient machine states rather than alerts as such.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum AlertKind {
    /// `Type=block`: the machine refuses to brew until it is dealt with.
    Block,
    /// `Type=info`: advisory (consumables, due maintenance, accessories).
    Info,
    /// Untyped in the XML: transient state (heating up, rinsing, welcome, ...).
    State,
}

impl AlertKind {
    /// Stable lowercase name, suitable as a metric label value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Block => "block",
            Self::Info => "info",
            Self::State => "state",
        }
    }
}

/// Alert name and kind for the EF562 (Jura X6 family), from the JURA app's
/// `documents/xml/EF562/1.0.xml` `<ALERTS>` block.
///
/// Names are snake_case so they can go straight into a label value.
pub fn alert_ef562(bit: u8) -> Option<(&'static str, AlertKind)> {
    use AlertKind::{Block, Info, State};
    Some(match bit {
        0 => ("insert_tray", Block),
        1 => ("fill_water", Block),
        2 => ("empty_grounds", Block),
        3 => ("empty_tray", Block),
        4 => ("insert_coffee_bin", Block),
        5 => ("outlet_missing", Block),
        6 => ("rear_cover_missing", Block),
        7 => ("milk_alert", State),
        8 => ("fill_system", Block),
        9 => ("system_filling", State),
        10 => ("no_beans", Info),
        11 => ("welcome", State),
        12 => ("heating_up", State),
        13 => ("coffee_ready", State),
        14 => ("no_milk_sensor", Info),
        15 => ("error_milk_sensor", Info),
        16 => ("no_signal_milk_sensor", Info),
        17 => ("please_wait", Block),
        18 => ("coffee_rinsing", State),
        19 => ("ventilation_closed", State),
        20 => ("close_powder_cover", Block),
        21 => ("fill_powder", Block),
        22 => ("system_emptying", State),
        23 => ("not_enough_powder", Info),
        24 => ("remove_water_tank", State),
        25 => ("press_rinse", State),
        26 => ("goodbye", State),
        27 => ("periphery_alert", Info),
        28 => ("powder_product", Info),
        29 => ("program_mode", Block),
        30 => ("error_status", Block),
        31 => ("enjoy_product", State),
        32 => ("filter_alert", Info),
        33 => ("decalc_alert", Info),
        34 => ("cleaning_alert", Info),
        35 => ("cappu_rinse_alert", Info),
        36 => ("energy_save", State),
        37 => ("active_rf_filter", State),
        38 => ("remote_screen", State),
        39 => ("locked_keys", State),
        40 => ("close_tap", Block),
        41 => ("cappu_clean_alert", Info),
        42 => ("info_cappu_clean", State),
        43 => ("info_coffee_clean", State),
        44 => ("info_decalc", State),
        45 => ("info_filter_used_up", State),
        46 => ("steam_ready", State),
        47 => ("switchoff_delay_active", Block),
        _ => return None,
    })
}

/// Alert bits whose 0 → 1 edge means the machine has just finished dispensing
/// something, i.e. a lifetime product counter is about to move. The firmware
/// diffs two consecutive [`alert_mask`]s and refreshes the counters shortly
/// after any of these appears, instead of waiting out its background cadence.
///
/// - bit 31 `enjoy_product`: the "enjoy your product" state the machine enters
///   at the end of a dispense — the primary signal.
/// - bit 13 `coffee_ready`: the ready screen. It *clears* while brewing (see
///   docs/archive/RESEARCH.md), so its re-appearance marks a completed coffee product.
/// - bit 46 `steam_ready`: the same for the steam side, whose hot-water and
///   milk products have counters of their own.
///
/// Only rising edges are interesting: the falling edge of `coffee_ready` is
/// the *start* of a dispense, when nothing has been counted yet.
pub const BREW_EVENT_BITS: u64 = (1 << 13) | (1 << 31) | (1 << 46);

/// Alert bits whose 0 → 1 edge means a care routine ran, i.e. one of the six
/// maintenance counters ([`crate::stats::MAINTENANCE_KINDS`]) is about to
/// move. Used exactly like [`BREW_EVENT_BITS`], for the maintenance query.
///
/// - bit 18 `coffee_rinsing` and bit 25 `press_rinse`: the coffee-rinse cycle
///   running / being asked for (the `coffee rinse` counter).
/// - bits 42-45, the `info_*` family — `info_cappu_clean`, `info_coffee_clean`,
///   `info_decalc`, `info_filter_used_up`: the machine flagging each of the
///   remaining care routines (cappuccino clean, cleaning, descaling, filter
///   change).
///
/// The `Info`-typed *alerts* of the same families (bit 34 `cleaning_alert`,
/// 33 `decalc_alert`, 32 `filter_alert`, 35 `cappu_rinse_alert`,
/// 41 `cappu_clean_alert`) are not here: they light up when a
/// service becomes *due*, so it is their falling edge that follows a completed
/// routine, and the bits above cover the same events on the rising side.
pub const CARE_EVENT_BITS: u64 =
    (1 << 18) | (1 << 25) | (1 << 42) | (1 << 43) | (1 << 44) | (1 << 45);

/// Alert bytes considered: bits 0-63 live in decoded bytes 1..=8.
///
/// The EF562 defines 48 bits, and the observed payload is 8 bytes (bits
/// 0-55); other machines are reported with longer status values, whose bits
/// past 63 are dropped here so that a mask always fits a `u64`.
const MAX_ALERT_BYTES: usize = 8;

/// Index of the bit the dongle sets once it has the machine's own state.
///
/// Outside the 48 the machine XML names and past what [`alert_mask`] holds. In
/// all eleven connects of the captures it is clear at first and rises after
/// 2.9 to 7.5 s, then stays for the rest of the session. Every alert that was
/// already standing had appeared by then, except on 2026-10-13 at 11:02, where
/// the two service bits came 11 s after it with the end of a running brew.
///
/// Its neighbour, bit 149, is set in every read of every capture.
pub const SYNCED_BIT: u8 = 150;

/// Whether a *decoded* status payload has [`SYNCED_BIT`] set. `false` for one too
/// short to hold it.
pub fn synced(decoded: &[u8]) -> bool {
    decoded
        .get(usize::from(SYNCED_BIT >> 3) + 1)
        .is_some_and(|byte| byte & (0x80 >> (SYNCED_BIT & 7)) != 0)
}

/// Iterate the indices of the alerts set in a *decoded* status payload.
///
/// Byte 0 is the key echo and is skipped; bytes 1.. carry the bitfield
/// MSB-first (see the module docs). Bits beyond 63 are ignored
/// (`MAX_ALERT_BYTES`).
pub fn alert_bits(decoded: &[u8]) -> impl Iterator<Item = u8> + '_ {
    decoded
        .iter()
        .skip(1)
        .take(MAX_ALERT_BYTES)
        .enumerate()
        .flat_map(|(byte, &value)| {
            // `byte` is 0..8 and `pos` 0..8, so the index fits a u8.
            let base = byte as u8 * 8;
            (0..8u8).filter_map(move |pos| (value & (0x80 >> pos) != 0).then_some(base + pos))
        })
}

/// Bitmask of the alerts set in a *decoded* status payload: bit `i` is set iff
/// alert `i` is active. Convenient to store and diff; see [`alert_bits`] for
/// the extraction rules and the 64-bit cap.
pub fn alert_mask(decoded: &[u8]) -> u64 {
    alert_bits(decoded).fold(0u64, |mask, bit| mask | (1 << bit))
}

/// Whether any *blocking* alert is active in an [`alert_mask`], i.e. one the
/// EF562 table types [`AlertKind::Block`]: the machine will not brew until a
/// human deals with it. That is the subset worth escalating to (say) a status
/// LED — `Info` is advisory and `State` is transient by definition, so
/// neither should light anything up.
///
/// Bits the table does not name are *not* treated as blocking: an unknown bit
/// is much more likely a family-specific transient state than a real block,
/// and guessing the other way would leave the alert latched on forever.
pub fn mask_has_blocking(mask: u64) -> bool {
    (0..64u8).any(|bit| {
        mask & (1 << bit) != 0 && matches!(alert_ef562(bit), Some((_, AlertKind::Block)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real capture from AlexxIT/Jura's `tests/test_misc.py` (decoded, key
    /// 0x2a): "insert tray" + "insert coffee bin" on that machine, plus two
    /// bits its XML does not name.
    #[test]
    fn parses_real_status_payload() {
        let decoded = [0x2a, 0x88, 0x00, 0x00, 0x00, 0x04, 0x00, 0x08];
        assert_eq!(alert_bits(&decoded).collect::<Vec<_>>(), vec![0, 4, 37, 52]);
        assert_eq!(
            alert_mask(&decoded),
            (1 << 0) | (1 << 4) | (1 << 37) | (1u64 << 52)
        );
        assert_eq!(alert_ef562(0), Some(("insert_tray", AlertKind::Block)));
        assert_eq!(
            alert_ef562(4),
            Some(("insert_coffee_bin", AlertKind::Block))
        );
    }

    /// Same machine with the water tank empty (second vector from the same
    /// AlexxIT test).
    #[test]
    fn parses_real_status_payload_fill_water() {
        let decoded = [0x2a, 0x40, 0x00, 0x00, 0x00, 0x04, 0x00, 0x08];
        assert_eq!(alert_bits(&decoded).collect::<Vec<_>>(), vec![1, 37, 52]);
        assert_eq!(alert_ef562(1), Some(("fill_water", AlertKind::Block)));
    }

    #[test]
    fn no_alerts_yields_nothing() {
        assert_eq!(alert_bits(&[0x2a; 1]).count(), 0);
        assert_eq!(alert_mask(&[0x2a, 0, 0, 0, 0, 0, 0, 0]), 0);
        assert_eq!(alert_mask(&[]), 0);
    }

    /// Byte 0 echoes the key, not alerts: the same non-zero byte counts only
    /// once it is at index 1.
    #[test]
    fn key_echo_is_ignored() {
        assert_eq!(alert_bits(&[0xFF]).count(), 0);
        assert_eq!(alert_bits(&[0xFF, 0x80]).collect::<Vec<_>>(), vec![0]);
    }

    /// Longer payloads exist on other machines; everything past bit 63 is
    /// dropped so the mask stays a u64.
    #[test]
    fn caps_at_bit_63() {
        let mut decoded = [0xFFu8; 16];
        decoded[0] = 0x2a;
        assert_eq!(alert_bits(&decoded).count(), 64);
        assert_eq!(alert_bits(&decoded).last(), Some(63));
        assert_eq!(alert_mask(&decoded), u64::MAX);
    }

    /// The first STATUS reads of the 2026-10-13 11:04:16 connect: nothing, then
    /// the standing alerts, then the dongle's own mark.
    #[test]
    fn synced_follows_the_connect() {
        let read = |alerts: [u8; 5], last: u8| {
            let mut decoded = [0u8; 20];
            decoded[0] = 0x2a;
            decoded[1..6].copy_from_slice(&alerts);
            decoded[19] = last;
            decoded
        };
        let connected = read([0; 5], 0x04);
        let alerts = read([0x40, 0, 0, 0, 0x60], 0x04);
        let settled = read([0x40, 0, 0, 0, 0x60], 0x06);
        assert_eq!(
            [connected, alerts, settled].map(|r| synced(&r)),
            [false, false, true]
        );
        assert_eq!(alert_bits(&settled).collect::<Vec<_>>(), [1, 33, 34]);
        assert!(!synced(&settled[..19]));
    }

    /// Only `Type=block` entries escalate: `Info`/`State` bits and bits the
    /// table does not name must not (see [`mask_has_blocking`]).
    #[test]
    fn only_block_typed_alerts_count_as_blocking() {
        // "insert tray" (bit 0) is Block.
        assert!(mask_has_blocking(alert_mask(&[
            0x2a, 0x88, 0x00, 0x00, 0x00, 0x04, 0x00, 0x08
        ])));
        assert!(!mask_has_blocking(0));
        // bit 10 "no_beans" is Info, bit 12 "heating_up" is State.
        assert!(!mask_has_blocking((1 << 10) | (1 << 12)));
        // bit 52 is past the 48-bit table: unnamed, so not blocking.
        assert!(!mask_has_blocking(1 << 52));
        // ... but a Block bit alongside it still is.
        assert!(mask_has_blocking((1 << 52) | (1 << 1)));
    }

    /// The event masks are written as bit numbers, so the one thing worth
    /// pinning is that those numbers still name the alerts they were chosen
    /// for — a table edit must not silently re-point them.
    #[test]
    fn event_masks_name_the_intended_alerts() {
        let names = |mask: u64| {
            (0..64u8)
                .filter(|bit| mask & (1 << bit) != 0)
                .map(|bit| alert_ef562(bit).expect("event bit is in the table").0)
                .collect::<Vec<_>>()
        };

        assert_eq!(
            names(BREW_EVENT_BITS),
            vec!["coffee_ready", "enjoy_product", "steam_ready"]
        );
        assert_eq!(
            names(CARE_EVENT_BITS),
            vec![
                "coffee_rinsing",
                "press_rinse",
                "info_cappu_clean",
                "info_coffee_clean",
                "info_decalc",
                "info_filter_used_up",
            ]
        );

        // Both sets are transient machine states, never `Block`/`Info`
        // alerts: an alert's rising edge means a service became *due*, not
        // that anything was dispensed or performed.
        for mask in [BREW_EVENT_BITS, CARE_EVENT_BITS] {
            for bit in 0..64u8 {
                if mask & (1 << bit) != 0 {
                    assert_eq!(
                        alert_ef562(bit).map(|(_, kind)| kind),
                        Some(AlertKind::State)
                    );
                }
            }
        }

        // A refresh is scheduled per set, so an overlap would queue both.
        assert_eq!(BREW_EVENT_BITS & CARE_EVENT_BITS, 0);
    }

    #[test]
    fn table_covers_exactly_48_bits() {
        assert!((0..48).all(|bit| alert_ef562(bit).is_some()));
        assert_eq!(alert_ef562(48), None);
        assert_eq!(AlertKind::Block.as_str(), "block");
        assert_eq!(AlertKind::Info.as_str(), "info");
        assert_eq!(AlertKind::State.as_str(), "state");
    }
}
