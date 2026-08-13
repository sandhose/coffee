//! How much coffee went into a cup, in words: `4 beans`, `3.5 beans`, `1 bean`.
//!
//! One writer, two callers — the dashboard's ticker line
//! ([`super::dashboard`]) and the brewing screen's done beat
//! ([`super::brewing`]) — because the same brew is described by both, minutes
//! apart, and two spellings of one measurement would read as two different
//! measurements.
//!
//! # Why words rather than a glyph
//!
//! The machine draws its strength as a row of bean icons and this panel cannot:
//! the theme's faces are `_tf` cuts, which carry Latin-1 and stop there, so
//! there is no bean in the font and a drawn one would have to be art laid over a
//! line of text that is composed as one string. `×4` was the other candidate and
//! is taken — the ticker already spells a catch-up entry's cup count `×2`, and
//! two `×`s on one entry meaning two different things is worse than a word. So
//! the unit is named, in the same idiom as everything else in this screen's
//! captions ("brews today", "since descale"), and the half is spelled out rather
//! than rounded away: a half-bean grind prints `3.5 beans`.
//!
//! `3½` was tried first — U+00BD is inside Latin-1, so the glyph is really
//! there — and it lost on the glass. At the caption face's ten pixels the
//! fraction's bar and its numerals have no anti-aliasing to hold them, and its
//! narrow advance pulls the noun in behind it so the whole thing reads as one
//! smudged word (`3½beans`). A digit, a full stop and a digit are three shapes
//! the panel draws every day.
//!
//! The count is the brew's *total*, shots summed
//! ([`coffee_core::history::TickerEntry::strength_half_beans`]) — a doppio at 4
//! beans a shot is `8 beans`, which is what it ground.

use core::fmt::Write;

/// Write a half-bean count (the protocol's own units: value = beans × 2) as a
/// bean count with its unit.
///
/// `1` prints as `0.5 beans`, `2` as `1 bean`, `7` as `3.5 beans`. The singular
/// is exactly one whole bean and nothing else, which is the only value en-GB
/// puts it on — a rule rather than a plural table, because this is the one noun
/// on the panel that can arrive as a half.
///
/// The decimal is written here rather than through [`coffee_l10n`]: en-GB's
/// decimal separator is the full stop this already writes, and the alternative
/// is threading an [`L10n`](coffee_l10n::L10n) into the brewing screen's
/// partial-refresh path, which deliberately has none (see
/// [`super::brewing::draw_window`]).
///
/// `&mut dyn Write` rather than a generic sink, for [`coffee_l10n`]'s reason:
/// the two callers write into `heapless::String`s of different capacities, and a
/// generic here would monomorphise the formatting machinery once per width.
pub(crate) fn write_beans(out: &mut dyn Write, half_beans: u8) {
    let _ = write!(out, "{}", half_beans / 2);
    if half_beans % 2 == 1 {
        let _ = out.write_str(".5");
    }
    let _ = out.write_str(if half_beans == 2 { " bean" } else { " beans" });
}

#[cfg(test)]
mod tests {
    use super::*;
    use heapless::String;

    fn beans(half_beans: u8) -> String<16> {
        let mut out = String::new();
        write_beans(&mut out, half_beans);
        out
    }

    #[test]
    fn whole_beans_read_as_beans() {
        assert_eq!(beans(2).as_str(), "1 bean");
        assert_eq!(beans(8).as_str(), "4 beans");
        // A doppio's two shots, summed.
        assert_eq!(beans(16).as_str(), "8 beans");
    }

    #[test]
    fn half_beans_keep_their_half() {
        assert_eq!(beans(1).as_str(), "0.5 beans");
        assert_eq!(beans(7).as_str(), "3.5 beans");
        // Not "1.5 bean": the singular is one whole bean and nothing else.
        assert_eq!(beans(3).as_str(), "1.5 beans");
    }

    /// Nothing calls this with a zero — a brew that ground nothing has no
    /// strength to show — and it renders honestly if anything ever does.
    #[test]
    fn zero_is_not_a_special_case() {
        assert_eq!(beans(0).as_str(), "0 beans");
    }
}
