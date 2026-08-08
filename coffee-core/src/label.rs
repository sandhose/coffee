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
}
