//! Validity seals for values kept in RTC memory across a reset.
//!
//! A constant validity word beside such values says nothing about the values:
//! the production board has shown a boot counter with stray high bits next to
//! an intact one. A seal is computed from the words it vouches for.

/// The seal of `words` under `tag`, which tells one user of the memory from
/// another. Never 0, the value that marks the words invalid.
pub const fn seal(tag: u32, words: &[u32]) -> u32 {
    // Each step is a bijection of the running value, so words that differ in
    // one place always have different seals before the final zero check.
    let mut hash = tag;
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

    const TAG: u32 = 0xC0FF_EE33;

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
