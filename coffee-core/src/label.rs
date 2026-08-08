//! Short human labels for the wire's snake_case names.
//!
//! `jura_protocol` names things the way a metric label wants them —
//! `fill_water`, `cappuccino_rinse` — because that is what `/metrics` consumes
//! (see [`crate::render`]). A screen wants the same facts as words: `FILL
//! WATER` inside a solid badge, `cappuccino rinse` in a ticker line. That
//! transformation is three lines of pure string work, so it lives here, where
//! it can be tested, rather than in the firmware, which cannot test anything.
//!
//! Nothing here decides *which* alerts or products are worth showing — that is
//! the display's editorial call, and it is made against
//! [`jura_protocol::status::alert_ef562`]'s `AlertKind` at the call site. These
//! functions only turn a name into a label.
//!
//! [`signal_bars`] is the same kind of thing one step further from the wire: a
//! dBm figure quantised to the four steps a staircase glyph can draw. It is
//! here for the same reason — thresholds are exactly the sort of thing that
//! wants a test, and this crate is the only place that can have one.

use heapless::String;

/// Capacity of the labels returned here.
///
/// The longest name either table holds is `no_signal_milk_sensor` (21) and the
/// longest maintenance kind is `cappuccino_rinse` (16), so 24 leaves room
/// without leaving much: these strings are built on every render and a badge
/// wider than a few centimetres would not fit the strip anyway.
pub const MAX_LABEL: usize = 24;

/// A wire name as a badge shouts it: `fill_water` → `FILL WATER`.
///
/// Underscores become spaces and everything goes upper-case, which is the one
/// transformation that makes a machine name read as a sign. ASCII-only —
/// every name in both tables is — so the upper-casing is a byte operation and
/// cannot change the string's length.
///
/// Truncates at [`MAX_LABEL`] rather than failing: a badge missing its last
/// letters is legible, and a badge that failed to render is not.
#[must_use]
pub fn shout(name: &str) -> String<MAX_LABEL> {
    let mut out = String::new();
    for byte in name.bytes().take(MAX_LABEL) {
        let ch = if byte == b'_' {
            ' '
        } else {
            byte.to_ascii_uppercase() as char
        };
        let _ = out.push(ch);
    }
    out
}

/// A wire name as a sentence reads it: `cappuccino_rinse` → `cappuccino
/// rinse`.
///
/// The quiet counterpart of [`shout`], for the ticker line, where a run of
/// capitals beside a proper noun like `Espresso` would look like shouting
/// because it would be.
#[must_use]
pub fn spoken(name: &str) -> String<MAX_LABEL> {
    let mut out = String::new();
    for byte in name.bytes().take(MAX_LABEL) {
        let _ = out.push(if byte == b'_' { ' ' } else { byte as char });
    }
    out
}

/// Wi-Fi signal strength quantised to a four-step staircase: 0 (no link or
/// unusable) to 4 (strong).
///
/// The thresholds are the conventional dBm bands — better than −60 is
/// excellent, −70 is workable, −80 is marginal, below −85 is barely a link —
/// and they are stepped so that a board sitting in one place does not flicker
/// between two heights: each band is a full 10 dB wide, which is far more than
/// the couple of dB a stationary link wanders by.
///
/// `None` (the link is down) is 0 bars, not "no staircase": an empty staircase
/// where a full one used to be is the fact the reader wants, and a slot that
/// disappears reads as a rendering bug.
#[must_use]
pub const fn signal_bars(rssi_dbm: Option<i32>) -> u8 {
    let Some(dbm) = rssi_dbm else { return 0 };
    match dbm {
        // Open-ended at the top: a positive reading is a driver bug rather
        // than a signal, and calling it "strong" is at least monotone.
        -60.. => 4,
        -70..-60 => 3,
        -80..-70 => 2,
        -90..-80 => 1,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jura_protocol::stats::MAINTENANCE_KINDS;
    use jura_protocol::status::alert_ef562;

    #[test]
    fn shouting_replaces_underscores_and_upper_cases() {
        assert_eq!(shout("fill_water").as_str(), "FILL WATER");
        assert_eq!(shout("no_beans").as_str(), "NO BEANS");
        assert_eq!(shout("decalc_alert").as_str(), "DECALC ALERT");
        assert_eq!(shout("").as_str(), "");
    }

    #[test]
    fn speaking_only_replaces_underscores() {
        assert_eq!(spoken("cappuccino_rinse").as_str(), "cappuccino rinse");
        assert_eq!(spoken("descaling").as_str(), "descaling");
    }

    /// The capacity is a claim about two specific tables, so check it against
    /// them rather than against a guess.
    #[test]
    fn every_real_name_fits_without_truncation() {
        for kind in MAINTENANCE_KINDS {
            assert_eq!(spoken(kind).len(), kind.len(), "{kind}");
            assert_eq!(shout(kind).len(), kind.len(), "{kind}");
        }
        for bit in 0..64u8 {
            let Some((name, _)) = alert_ef562(bit) else {
                continue;
            };
            assert_eq!(shout(name).len(), name.len(), "{name}");
            assert!(!shout(name).contains('_'), "{name}");
        }
    }

    #[test]
    fn signal_bands_are_monotone_and_bounded() {
        assert_eq!(signal_bars(None), 0);
        assert_eq!(signal_bars(Some(-40)), 4);
        assert_eq!(signal_bars(Some(-60)), 4);
        assert_eq!(signal_bars(Some(-61)), 3);
        assert_eq!(signal_bars(Some(-70)), 3);
        assert_eq!(signal_bars(Some(-71)), 2);
        assert_eq!(signal_bars(Some(-80)), 2);
        assert_eq!(signal_bars(Some(-81)), 1);
        assert_eq!(signal_bars(Some(-90)), 1);
        assert_eq!(signal_bars(Some(-91)), 0);

        // Never above the staircase's four steps, and never increasing as the
        // signal gets worse — including for the nonsense a driver could hand
        // back on an error path.
        let mut previous = 5;
        for dbm in (-120..=20).rev() {
            let bars = signal_bars(Some(dbm));
            assert!(bars <= 4, "{dbm} dBm -> {bars}");
            assert!(bars <= previous, "{dbm} dBm went up to {bars}");
            previous = bars;
        }
    }
}
