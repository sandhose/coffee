//! How the `stats` partition is divided into rings.
//!
//! Each ring has a region that starts with an identity sector ([`identity`])
//! and continues with a `sequential-storage` queue of records. The firmware's
//! `storage` module writes it; `tools/stats-dump` reads it from a flash dump.

use crate::record::Ring;

/// Erase granularity of the flash, and the size of an identity sector.
pub const SECTOR_SIZE: u32 = 0x1000;

/// Magic word at the start of every ring's identity sector. Arbitrary but
/// distinctive, so that a hexdump of the partition says who wrote it.
pub const IDENTITY_MAGIC: u32 = 0xC0FF_EE52;

/// Version of this layout: the offsets and sizes of [`region`], not the record
/// format inside a ring (records carry their own version byte). Bumping this
/// throws away all stored history, because every ring's identity stops matching
/// and gets erased.
pub const LAYOUT_VERSION: u8 = 1;

/// A ring's byte range within the partition, identity sector included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    /// First byte, relative to the partition's base.
    pub offset: u32,
    /// Length in bytes, a whole number of sectors.
    pub size: u32,
}

/// Where `ring` lives.
///
/// Treat these as append-only: changing one costs every record stored in it
/// (the identity check forces an erase). The partition is larger than [`SIZE`],
/// so that rings can be added without moving these.
pub const fn region(ring: Ring) -> Region {
    let (offset, size) = match ring {
        Ring::Hourly => (0x0_0000, 0x4_0000),
        Ring::Baseline => (0x4_0000, 0x2_0000),
        Ring::Events => (0x6_0000, 0x2_0000),
    };
    Region { offset, size }
}

/// Bytes of the partition the rings take, from its start: the smallest `stats`
/// partition that holds them.
pub const SIZE: u32 = {
    let last = region(Ring::Events);
    last.offset + last.size
};

/// The first bytes of `ring`'s identity sector:
///
/// ```text
/// 0..4  magic          u32 little-endian, IDENTITY_MAGIC
/// 4     layout version u8,  LAYOUT_VERSION
/// 5     ring id        u8,  Ring::index
/// 6..8  reserved       0xFF, i.e. left as erased flash reads
/// ```
pub const fn identity(ring: Ring) -> [u8; 8] {
    let magic = IDENTITY_MAGIC.to_le_bytes();
    [
        magic[0],
        magic[1],
        magic[2],
        magic[3],
        LAYOUT_VERSION,
        ring.index() as u8,
        0xFF,
        0xFF,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regions_are_whole_sectors_and_do_not_overlap() {
        let mut end = 0;
        for ring in Ring::ALL {
            let Region { offset, size } = region(ring);
            assert!(offset >= end);
            assert!(offset.is_multiple_of(SECTOR_SIZE) && size.is_multiple_of(SECTOR_SIZE));
            assert!(size > SECTOR_SIZE);
            end = offset + size;
        }
        assert_eq!(end, SIZE);
    }

    #[test]
    fn identities_spell_out_the_stored_bytes() {
        assert_eq!(
            identity(Ring::Baseline),
            [0x52, 0xEE, 0xFF, 0xC0, 1, 1, 0xFF, 0xFF]
        );
    }
}
