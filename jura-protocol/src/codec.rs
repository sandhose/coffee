//! The BlueFrog obfuscation codec: an involutive, position-dependent nibble
//! shuffle keyed by one byte (ported from Jutta-Proto's ByteEncDecoder.cpp).

const NUMBERS1: [u8; 16] = [14, 4, 3, 2, 1, 13, 8, 11, 6, 15, 12, 7, 10, 5, 0, 9];
const NUMBERS2: [u8; 16] = [10, 6, 13, 12, 14, 11, 1, 9, 15, 7, 0, 5, 3, 2, 4, 8];

fn shuffle(data_nibble: u8, n: usize, key_left: u8, key_right: u8) -> u8 {
    // All sums are taken mod 256 before indexing mod 16; `i5` uses the
    // *unmasked* nibble counter, so `n` must not be pre-truncated.
    let nb = (n & 0xFF) as u8;
    let i5 = ((n >> 4) & 0xFF) as u8;
    let t1 = NUMBERS1[(data_nibble.wrapping_add(nb).wrapping_add(key_left) % 16) as usize];
    let t2 = NUMBERS2[(t1
        .wrapping_add(key_right)
        .wrapping_add(i5)
        .wrapping_sub(nb)
        .wrapping_sub(key_left)
        % 16) as usize];
    let t3 = NUMBERS1[(t2
        .wrapping_add(key_left)
        .wrapping_add(nb)
        .wrapping_sub(key_right)
        .wrapping_sub(i5)
        % 16) as usize];
    t3.wrapping_sub(nb).wrapping_sub(key_left) % 16
}

/// Encode/decode `buf` in place. The transform is its own inverse.
pub fn enc_dec(buf: &mut [u8], key: u8) {
    let (kl, kr) = (key >> 4, key & 0x0F);
    let mut n = 0usize;
    for b in buf {
        let left = shuffle(*b >> 4, n, kl, kr);
        let right = shuffle(*b & 0x0F, n + 1, kl, kr);
        *b = (left << 4) | right;
        n += 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_involutive_across_long_buffers_and_all_keys() {
        // Long enough that the nibble counter exceeds 255 and exercises the
        // unmasked `n >> 4` term (a subtle porting hazard).
        let original: Vec<u8> = (0..600).map(|i| (i * 7 + 13) as u8).collect();
        for key in 0..=255u8 {
            let mut buf = original.clone();
            enc_dec(&mut buf, key);
            if key != 0 {
                assert_ne!(buf, original, "key {key:#x} must actually scramble");
            }
            enc_dec(&mut buf, key);
            assert_eq!(buf, original, "round-trip failed for key {key:#x}");
        }
    }

    #[test]
    fn reference_vector_from_protocol_bt_cpp_readme() {
        let mut buf = [0x2A, 0x7F, 0x80];
        enc_dec(&mut buf, 0x2A);
        assert_eq!(buf, [0x77, 0x65, 0x6D]);
    }
}
