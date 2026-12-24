//! The values kept in RTC memory across a reset, and the seals that say they
//! are valid.
//!
//! A reset does not have to come back to the same image: an OTA update or a
//! rollback reads what another build wrote. [`Retained`] therefore fixes where
//! each word is, and `LAYOUT` is part of every seal.
//!
//! A constant validity word beside such values says nothing about the values:
//! the production board has shown a boot counter with stray high bits next to
//! an intact one. A seal is computed from the words it vouches for.

use core::mem::{offset_of, size_of};
use core::sync::atomic::{AtomicU32, Ordering, compiler_fence};

/// The version of [`Retained`]'s layout and of what its words mean. Increment
/// it with any change to either: the next boot then counts from 1 and waits
/// for SNTP, instead of reading the old words as new ones.
const LAYOUT: u32 = 0;

/// The boot counter's [`seal`] tag.
const BOOT_TAG: u32 = 0xC0FF_EE33;

/// The clock anchor's [`seal`] tag.
const ANCHOR_TAG: u32 = 0xC0FF_EE7E;

/// The words the board keeps across every reset that is not a power-up.
///
/// The memory is zeroed at power-up only, so a boot can find anything in it:
/// what another image left, or an update that a reset cut short.
#[repr(C)]
#[derive(Debug)]
pub struct Retained {
    boot_count: AtomicU32,
    boot_seal: AtomicU32,
    /// 0 while the two words below are being written.
    anchor_seal: AtomicU32,
    anchor_unix: AtomicU32,
    anchor_rtc_units: AtomicU32,
}

const _: () = {
    assert!(offset_of!(Retained, boot_count) == 0);
    assert!(offset_of!(Retained, boot_seal) == 4);
    assert!(offset_of!(Retained, anchor_seal) == 8);
    assert!(offset_of!(Retained, anchor_unix) == 12);
    assert!(offset_of!(Retained, anchor_rtc_units) == 16);
    assert!(size_of::<Retained>() == 20);
};

/// A clock sync paired with the RTC counter that has been running since.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetainedAnchor {
    /// Unix seconds of the sync.
    pub unix: u32,
    /// The RTC counter at the sync, in the clock module's units.
    pub rtc_units: u32,
}

impl Retained {
    /// Zeroed, as at power-up: nothing in it is valid.
    pub const fn new() -> Self {
        Self {
            boot_count: AtomicU32::new(0),
            boot_seal: AtomicU32::new(0),
            anchor_seal: AtomicU32::new(0),
            anchor_unix: AtomicU32::new(0),
            anchor_rtc_units: AtomicU32::new(0),
        }
    }

    /// Counts this boot and returns its number: one more than the last, or 1
    /// when the stored count is not valid. Call once per boot.
    pub fn count_boot(&self) -> u32 {
        let stored = self.boot_count.load(Ordering::Relaxed);
        let sealed = self.boot_seal.load(Ordering::Relaxed) == seal(BOOT_TAG, &[stored]);
        let count = if sealed { stored.wrapping_add(1) } else { 1 };
        self.boot_count.store(count, Ordering::Relaxed);
        self.boot_seal
            .store(seal(BOOT_TAG, &[count]), Ordering::Relaxed);
        count
    }

    /// The number [`Retained::count_boot`] gave this boot.
    pub fn boot_count(&self) -> u32 {
        self.boot_count.load(Ordering::Relaxed)
    }

    /// The stored anchor, if it is valid.
    pub fn anchor(&self) -> Option<RetainedAnchor> {
        // `Acquire` pairs with the `Release` store in `set_anchor`: the
        // payload loads must not be hoisted above it.
        let sealed = self.anchor_seal.load(Ordering::Acquire);
        let unix = self.anchor_unix.load(Ordering::Relaxed);
        let rtc_units = self.anchor_rtc_units.load(Ordering::Relaxed);
        (sealed == seal(ANCHOR_TAG, &[unix, rtc_units]))
            .then_some(RetainedAnchor { unix, rtc_units })
    }

    /// Replaces the anchor, or leaves none.
    ///
    /// The seal is cleared first and set last, so a reset anywhere in between
    /// leaves no valid anchor rather than a mixed pair. The fence keeps the
    /// compiler from moving the clear below the payload or dropping it, and
    /// the `Release` store keeps the payload above the seal.
    pub fn set_anchor(&self, anchor: Option<RetainedAnchor>) {
        self.anchor_seal.store(0, Ordering::Relaxed);
        compiler_fence(Ordering::Release);

        let Some(RetainedAnchor { unix, rtc_units }) = anchor else {
            return;
        };
        self.anchor_unix.store(unix, Ordering::Relaxed);
        self.anchor_rtc_units.store(rtc_units, Ordering::Relaxed);
        self.anchor_seal
            .store(seal(ANCHOR_TAG, &[unix, rtc_units]), Ordering::Release);
    }
}

impl Default for Retained {
    fn default() -> Self {
        Self::new()
    }
}

/// The seal of `words` under `tag`, which tells one user of the memory from
/// another, and [`LAYOUT`]. Never 0, the value that marks the words invalid.
const fn seal(tag: u32, words: &[u32]) -> u32 {
    checksum(tag ^ (LAYOUT << 16), words)
}

/// A checksum of `words` that starts from `start`. Never 0.
pub(crate) const fn checksum(start: u32, words: &[u32]) -> u32 {
    // Each step is a bijection of the running value, so words that differ in
    // one place always have different sums before the final zero check.
    let mut hash = start;
    let mut i = 0;
    while i < words.len() {
        hash = (hash ^ words[i]).wrapping_mul(0x9E37_79B1);
        hash ^= hash >> 15;
        i += 1;
    }
    if hash == 0 { 1 } else { hash }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAG: u32 = BOOT_TAG;

    const ANCHOR: RetainedAnchor = RetainedAnchor {
        unix: 1_798_143_000,
        rtc_units: 230_000_000,
    };

    /// The memory with these words in address order.
    fn memory(words: [u32; 5]) -> Retained {
        let [
            boot_count,
            boot_seal,
            anchor_seal,
            anchor_unix,
            anchor_rtc_units,
        ] = words.map(AtomicU32::new);
        Retained {
            boot_count,
            boot_seal,
            anchor_seal,
            anchor_unix,
            anchor_rtc_units,
        }
    }

    /// What the next image finds after a reset that keeps the memory.
    fn reset(before: &Retained) -> Retained {
        memory(words(before))
    }

    fn words(retained: &Retained) -> [u32; 5] {
        [
            &retained.boot_count,
            &retained.boot_seal,
            &retained.anchor_seal,
            &retained.anchor_unix,
            &retained.anchor_rtc_units,
        ]
        .map(|word| word.load(Ordering::Relaxed))
    }

    #[test]
    fn the_count_and_the_anchor_survive_resets() {
        let mut board = Retained::new();
        assert_eq!(board.count_boot(), 1);
        board.set_anchor(Some(ANCHOR));
        for boot in 2..=30 {
            board = reset(&board);
            assert_eq!(board.count_boot(), boot);
            assert_eq!(board.boot_count(), boot);
            assert_eq!(board.anchor(), Some(ANCHOR));
        }
    }

    #[test]
    fn a_power_up_has_no_anchor_and_counts_from_one() {
        let board = memory([0; 5]);
        assert_eq!(board.anchor(), None);
        assert_eq!(board.count_boot(), 1);
    }

    #[test]
    fn garbage_has_no_anchor_and_counts_from_one() {
        for words in [
            [u32::MAX; 5],
            [0xA5A5_A5A5; 5],
            [27, BOOT_TAG, ANCHOR_TAG, ANCHOR.unix, ANCHOR.rtc_units],
        ] {
            let board = memory(words);
            assert_eq!(board.anchor(), None, "{words:x?}");
            assert_eq!(board.count_boot(), 1, "{words:x?}");
            assert_eq!(reset(&board).count_boot(), 2, "{words:x?}");
        }
    }

    /// The same words in the order of a build that had the anchor first.
    #[test]
    fn words_at_other_offsets_are_refused() {
        let board = memory([
            seal(ANCHOR_TAG, &[ANCHOR.unix, ANCHOR.rtc_units]),
            ANCHOR.unix,
            ANCHOR.rtc_units,
            27,
            seal(BOOT_TAG, &[27]),
        ]);
        assert_eq!(board.anchor(), None);
        assert_eq!(board.count_boot(), 1);
    }

    /// Memory as an image with [`LAYOUT`] 0 leaves it. A failure here means
    /// that updating such a board loses its count and its clock: if the layout
    /// has to change, increment [`LAYOUT`] and replace the words.
    #[test]
    fn the_layout_and_the_seals_are_pinned() {
        let board = memory([27, 0x431C_1791, 0x4CCC_E7F8, ANCHOR.unix, ANCHOR.rtc_units]);
        assert_eq!(board.anchor(), Some(ANCHOR));
        assert_eq!(board.count_boot(), 28);
    }

    #[test]
    fn a_removed_anchor_stays_removed() {
        let board = Retained::new();
        board.set_anchor(Some(ANCHOR));
        board.set_anchor(None);
        assert_eq!(reset(&board).anchor(), None);
    }

    #[test]
    fn no_flipped_bit_keeps_the_seal() {
        let words = [1_797_000_000, 123_456];
        let sealed = seal(TAG, &words);
        for word in 0..words.len() {
            for bit in 0..32 {
                let mut flipped = words;
                flipped[word] ^= 1 << bit;
                assert_ne!(seal(TAG, &flipped), sealed, "word {word} bit {bit}");
            }
        }
    }

    /// The boot counter the board reported on 2026-12-24: 27 boots, with three
    /// high bits set.
    #[test]
    fn a_boot_counter_with_stray_bits_is_refused() {
        assert_ne!(seal(TAG, &[100_925_467]), seal(TAG, &[27]));
    }

    #[test]
    fn cleared_memory_is_never_sealed() {
        assert_ne!(seal(TAG, &[0]), 0);
        assert_ne!(seal(TAG, &[TAG]), 0);
    }

    #[test]
    fn a_tag_does_not_vouch_for_another() {
        assert_ne!(seal(TAG, &[27]), seal(TAG + 1, &[27]));
    }
}
