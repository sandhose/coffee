//! MIFARE Classic: default-key authentication and sector dumping.
//!
//! # The card model
//!
//! MIFARE Classic (Mini/1K/4K) has no application-layer protocol of its own —
//! it is a plain memory card split into 16-byte blocks, grouped into sectors.
//! Every sector carries its own access control in its *trailer* (the sector's
//! last block): two 6-byte keys, A and B, plus access bits that say what each
//! key may do to the rest of the sector. Reading or writing any block first
//! requires authenticating that sector with a key the card accepts — there is
//! no "no key needed" read path the way there is on a MIFARE Ultralight/NTAG.
//!
//! Crypto1, MIFARE's stream cipher, is what actually runs the authentication
//! handshake on the RF link. This crate never touches it directly: a PN532
//! (or any reader implementing [`Transceive`]) runs Crypto1 internally in
//! response to a plain `AUTHENTICATE` command, and from here it is just two
//! more byte strings sent through [`Transceive::transceive`] like any other
//! card command:
//!
//! - **AUTHENTICATE** (`0x60` key A / `0x61` key B): `[opcode, block, key[6],
//!   uid[4]]` → the reader answers `Ok` once Crypto1 has been negotiated, or
//!   rejects the exchange if the key was wrong.
//! - **READ** (`0x30`): `[0x30, block]` → 16 bytes of that block's contents,
//!   valid only for as long as the sector stays authenticated with a key that
//!   is allowed to read.
//!
//! Because MIFARE Classic predates any real key-management story, most cards
//! in the wild that were never provisioned by their operator — or that use a
//! shared operator key for convenience — still answer to a small set of
//! published default keys. [`DEFAULT_KEYS`] collects the well-known ones;
//! [`dump`] is the "try them all, sector by sector" driver built on top of
//! [`authenticate`] and [`read_block`].
//!
//! # The reselection quirk — read this before writing a dictionary attack
//!
//! This is MIFARE Classic's sharpest edge, and the [`Transceive`] abstraction
//! cannot paper over it: **a failed authentication halts the card.** Per the
//! ISO/IEC 14443-3 state machine, a MIFARE Classic PICC that rejects an
//! `AUTHENTICATE` drops back to the HALT state and will not answer *any*
//! further command — not even a correct `AUTHENTICATE` with the right key for
//! a different sector — until it has been re-woken and re-selected from
//! scratch by the reader's anticollision sequence (`REQA`/`WUPA` → anticoll →
//! `SELECT`).
//!
//! [`Transceive`] has no notion of anticollision or selection; that lives
//! entirely on the reader side, below this trait. So this module has no way
//! to recover a halted card mid-operation. A wrong key is therefore not a
//! harmless "try the next one": it can silently kill the rest of the session,
//! and every subsequent attempt against *any* sector will then fail too, with
//! no way from here to tell "wrong key" apart from "card is halted because an
//! earlier key was wrong".
//!
//! Concretely, this module treats a transport error surfacing from
//! [`authenticate`] as "this key failed, *and* the session may now be dead" —
//! it does not retry, and it does not attempt to distinguish the two causes.
//! [`dump`] is written to be best-effort in the face of this: it keeps trying
//! subsequent sectors and keys rather than aborting, on the theory that a
//! sector or two of real data is more useful than nothing, but if the card
//! has in fact halted, every remaining attempt will simply fail the same way
//! and the returned [`Dump`] will look sparser than the card's real key
//! layout would justify. **For a robust dictionary attack, the caller must
//! re-run its own card detection (re-select the target) between failed
//! authentication attempts.** This module does not do that, and cannot: it
//! only ever sees an already-activated card through [`Transceive`].
//!
//! [`Transceive`]: crate::Transceive

use alloc::vec::Vec;

use crate::{Error, Transceive};

// -- keys ---------------------------------------------------------------------

/// Which of a sector's two keys to authenticate with.
///
/// A sector trailer holds independent key A and key B slots, each unlocking
/// whatever the sector's access bits grant that key — commonly key A for
/// reading and key B for both read and write, but the access bits can invert
/// or equalise that, so a caller wanting maximum coverage tries both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum KeyType {
    /// Key A.
    A,
    /// Key B.
    B,
}

impl KeyType {
    /// The `AUTHENTICATE` opcode for this key slot: `0x60` for A, `0x61` for
    /// B.
    #[must_use]
    pub const fn opcode(self) -> u8 {
        match self {
            Self::A => 0x60,
            Self::B => 0x61,
        }
    }
}

/// A dictionary of widely published MIFARE Classic keys.
///
/// None of these are secret: they are the manufacturer's transport
/// (factory-fresh) key, keys baked into NXP's own specifications for optional
/// card features, and keys that have leaked or been reused so often across
/// deployed systems that security researchers have published them for years.
/// A card that still answers to one of these was never (or was only
/// partially) rekeyed by whoever issued it.
///
/// Sources, roughly in the order the entries appear:
/// - `FFFFFFFFFFFF` — the factory-default transport key every MIFARE Classic
///   ships with.
/// - `A0A1A2A3A4A5` — the NXP-defined key A for the MIFARE Application
///   Directory (MAD) sector 0, from NXP application note AN10787.
/// - `D3F7D3F7D3F7` — the NFC Forum's key for sectors carrying an NDEF
///   message, from the NFC Forum's "NFC Type MIFARE Classic Tag Operation"
///   technical specification.
/// - `000000000000` — the all-zero key, a common (mis)configuration.
/// - the remainder are default/reused keys widely catalogued by public
///   MIFARE key-dictionary projects (e.g. the key lists bundled with libnfc
///   `mfoc`/`mfcuk` and similar tools) and observed across many unrelated
///   deployed systems (transit, access control, loyalty cards).
pub const DEFAULT_KEYS: &[[u8; 6]] = &[
    [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF],
    [0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5],
    [0xD3, 0xF7, 0xD3, 0xF7, 0xD3, 0xF7],
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
    [0xA0, 0xB0, 0xC0, 0xD0, 0xE0, 0xF0],
    [0xB0, 0xB1, 0xB2, 0xB3, 0xB4, 0xB5],
    [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF],
    [0x4D, 0x3A, 0x99, 0xC3, 0x51, 0xDD],
    [0x1A, 0x98, 0x2C, 0x7E, 0x45, 0x9A],
    [0x71, 0x4C, 0x5C, 0x88, 0x6E, 0x97],
    [0x58, 0x7E, 0xE5, 0xF9, 0x35, 0x0F],
    [0xA0, 0x47, 0x8C, 0xC3, 0x90, 0x91],
    [0x53, 0x3C, 0xB6, 0xC7, 0x23, 0xF6],
    [0x8F, 0xD0, 0xA4, 0xF2, 0x56, 0xE9],
];

// -- raw card commands ----------------------------------------------------

/// Attempt to authenticate a block's sector with one key.
///
/// `block` may be any block number inside the target sector — MIFARE Classic
/// authenticates a whole sector at once, so the trailer block and its data
/// blocks are interchangeable here. `uid` is the card's anticollision UID as
/// reported by the reader; only its **last 4 bytes** are used, which is what
/// `AUTHENTICATE` expects both for 4-byte UIDs and for the cascaded UID of
/// 7-/10-byte cards.
///
/// Returns `Ok(true)` if the key authenticated the sector, `Ok(false)` if it
/// did not. It never returns `Err`: through the [`Transceive`] abstraction a
/// rejected key and a genuine bus fault are indistinguishable, and for a
/// dictionary attack both mean the same thing — "this key did not work, move
/// on" — so both collapse to `Ok(false)`.
///
/// The reason is how a reader answers an `AUTHENTICATE`. On a PN532 the reader
/// runs Crypto1 internally and reports the result as the `InDataExchange`
/// status byte: on success that byte is `0x00` and **no data follows**, so the
/// exchange comes back as `Ok` with zero bytes; on a wrong key the status is
/// non-zero, which [`Transceive::transceive`] surfaces as its `Error`. So
/// success is "the exchange returned `Ok`" — *not* "it returned data" — and
/// any error is treated as a failed key. Per the [module-level quirk](self), a
/// wrong key also halts the card, so a later `Ok(false)`/read failure may be a
/// side effect of an earlier rejection rather than proof its own key is wrong.
///
/// `block` may be any block number inside the target sector — MIFARE Classic
/// authenticates a whole sector at once, so the trailer block and its data
/// blocks are interchangeable here. `uid` is the card's anticollision UID as
/// reported by the reader; only its **last 4 bytes** are used, which is what
/// `AUTHENTICATE` expects both for 4-byte UIDs and for the cascaded UID of
/// 7-/10-byte cards.
pub async fn authenticate<T: Transceive>(
    t: &mut T,
    block: u8,
    key_type: KeyType,
    key: &[u8; 6],
    uid: &[u8],
) -> Result<bool, Error<T::Error>> {
    let Some(start) = uid.len().checked_sub(4) else {
        return Err(Error::BadResponse);
    };
    let uid4 = &uid[start..];

    let mut tx = [0_u8; 2 + 6 + 4];
    tx[0] = key_type.opcode();
    tx[1] = block;
    tx[2..8].copy_from_slice(key);
    tx[8..12].copy_from_slice(uid4);

    // A successful auth returns status 0x00 with no data (`Ok`, zero bytes); a
    // wrong key returns a non-zero status that the reader surfaces as `Err`.
    let mut rx = [0_u8; 1];
    match t.transceive(&tx, &mut rx).await {
        Ok(_) => Ok(true),
        Err(_) => Ok(false),
    }
}

/// Read one 16-byte block.
///
/// The sector containing `block` must already be authenticated (see
/// [`authenticate`]) with a key the access bits allow to read; otherwise the
/// reader will refuse the exchange and this returns `Err`.
pub async fn read_block<T: Transceive>(t: &mut T, block: u8) -> Result<[u8; 16], Error<T::Error>> {
    let tx = [0x30_u8, block];
    let mut rx = [0_u8; 16];
    let n = t.transceive(&tx, &mut rx).await?;
    if n < 16 {
        return Err(Error::ShortResponse);
    }
    Ok(rx)
}

// -- memory layout --------------------------------------------------------

/// The three MIFARE Classic memory sizes, distinguished by how many sectors
/// they have and, for 4K, by the last eight sectors being larger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Layout {
    /// MIFARE Mini: 5 sectors of 4 blocks each (20 blocks, 320 bytes).
    Mini,
    /// MIFARE Classic 1K: 16 sectors of 4 blocks each (64 blocks, 1024
    /// bytes).
    Classic1k,
    /// MIFARE Classic 4K: sectors 0..32 have 4 blocks each, sectors 32..40
    /// have 16 blocks each (256 blocks, 4096 bytes).
    Classic4k,
}

/// Sector count of a [`Layout::Classic4k`] sized 4 blocks (sectors 0..32).
const CLASSIC4K_SMALL_SECTORS: u8 = 32;
/// Sector count of a [`Layout::Classic4k`] sized 16 blocks (sectors 32..40).
const CLASSIC4K_LARGE_SECTORS: u8 = 8;
/// Block count of every [`Layout::Mini`]/[`Layout::Classic1k`] sector, and of
/// the first 32 sectors of a [`Layout::Classic4k`].
const SMALL_SECTOR_BLOCKS: u8 = 4;
/// Block count of the last 8 sectors of a [`Layout::Classic4k`].
const LARGE_SECTOR_BLOCKS: u8 = 16;

impl Layout {
    /// How many sectors this layout has.
    #[must_use]
    pub const fn sector_count(self) -> u8 {
        match self {
            Self::Mini => 5,
            Self::Classic1k => 16,
            Self::Classic4k => CLASSIC4K_SMALL_SECTORS + CLASSIC4K_LARGE_SECTORS,
        }
    }

    /// How many blocks `sector` has: 4 for every sector on Mini/1K and for
    /// sectors 0..32 of a 4K card, 16 for sectors 32..40 of a 4K card.
    ///
    /// Returns `0` if `sector` is out of range for this layout.
    #[must_use]
    pub const fn sector_block_count(self, sector: u8) -> u8 {
        if sector >= self.sector_count() {
            return 0;
        }
        match self {
            Self::Mini | Self::Classic1k => SMALL_SECTOR_BLOCKS,
            Self::Classic4k => {
                if sector < CLASSIC4K_SMALL_SECTORS {
                    SMALL_SECTOR_BLOCKS
                } else {
                    LARGE_SECTOR_BLOCKS
                }
            }
        }
    }

    /// The block number of `sector`'s first block (block 0 of the sector).
    ///
    /// Returns `None` if `sector` is out of range for this layout.
    #[must_use]
    pub const fn sector_first_block(self, sector: u8) -> Option<u8> {
        if sector >= self.sector_count() {
            return None;
        }
        let first = match self {
            Self::Mini | Self::Classic1k => sector * SMALL_SECTOR_BLOCKS,
            Self::Classic4k => {
                if sector < CLASSIC4K_SMALL_SECTORS {
                    sector * SMALL_SECTOR_BLOCKS
                } else {
                    CLASSIC4K_SMALL_SECTORS * SMALL_SECTOR_BLOCKS
                        + (sector - CLASSIC4K_SMALL_SECTORS) * LARGE_SECTOR_BLOCKS
                }
            }
        };
        Some(first)
    }

    /// Best-effort guess of the card's layout from its anticollision result.
    ///
    /// SAK (`SEL_RES`) is not a fully reliable size indicator — clones and
    /// emulated cards can report whatever they like — but the common,
    /// genuine-silicon values are widely documented: `0x08` for a 1K, `0x18`
    /// for a 4K, `0x09` for a Mini. `atqa` is accepted for symmetry with how
    /// callers usually already have both bytes on hand from target
    /// activation, but is not currently used to disambiguate — SAK alone
    /// already separates the three sizes this crate supports.
    #[must_use]
    pub const fn from_sak_atqa(sak: u8, _atqa: u16) -> Option<Self> {
        match sak {
            0x08 => Some(Self::Classic1k),
            0x18 => Some(Self::Classic4k),
            0x09 => Some(Self::Mini),
            _ => None,
        }
    }
}

// -- dumping ------------------------------------------------------------------

/// One sector's dump: which key opened it (if any), and every block read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectorDump {
    /// The sector number.
    pub sector: u8,
    /// The key and slot that authenticated this sector, or `None` if nothing
    /// in the tried dictionary worked.
    pub key: Option<(KeyType, [u8; 6])>,
    /// One entry per block in the sector, in block order. `None` for a block
    /// that could not be read (the sector never authenticated, or the
    /// individual read failed even though authentication succeeded).
    pub blocks: Vec<Option<[u8; 16]>>,
}

/// A full-card dump: as much as [`dump`] managed to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dump {
    /// One entry per sector of the card's [`Layout`], in sector order.
    pub sectors: Vec<SectorDump>,
}

/// Try every key in `keys`, key A then key B, against `block`.
///
/// Returns the first key/slot that authenticates successfully, or `None` if
/// the whole dictionary was exhausted without one working. Per the
/// [module-level quirk](self), a failure partway through may mean every
/// subsequent attempt — for this sector and any later one — fails the same
/// way regardless of whether its own key would otherwise have worked; this
/// function has no way to detect or correct for that, so it just reports the
/// outcome of each attempt as observed.
async fn find_key<T: Transceive>(
    t: &mut T,
    block: u8,
    uid: &[u8],
    keys: &[[u8; 6]],
) -> Option<(KeyType, [u8; 6])> {
    for key in keys {
        for key_type in [KeyType::A, KeyType::B] {
            if authenticate(t, block, key_type, key, uid)
                .await
                .unwrap_or(false)
            {
                return Some((key_type, *key));
            }
        }
    }
    None
}

/// Dump as much of a MIFARE Classic card as the given key dictionary unlocks.
///
/// For each sector of `layout`, in order: try every key in `keys` (key A then
/// key B) against the sector's first block until one authenticates, then read
/// every block of the sector. A sector where no key works is recorded with
/// `key: None` and no blocks; a sector where authentication succeeds but an
/// individual block read still fails records that one block as `None` while
/// keeping the rest. Sectors are otherwise independent: failure on one never
/// stops the walk over the others.
///
/// This is deliberately best-effort, for two reasons that compound: real
/// cards are commonly partially rekeyed (some sectors default, some not), and
/// the [reselection quirk](self) means a single wrong key anywhere in the
/// dictionary can make every following attempt — on this sector and later
/// ones — fail whether or not its own key would have worked. The returned
/// [`Dump`] is exactly "whatever was actually read back", not a claim about
/// what the card's real key layout is; a sparse result is expected and does
/// not necessarily mean the card is well-secured. For a trustworthy negative
/// result (this card truly needs a key outside the dictionary tried), the
/// caller should re-run detection to reselect the card between attempts, as
/// described in the [module docs](self).
///
/// Every loop here is bounded by [`Layout::sector_count`] and
/// [`Layout::sector_block_count`], both fixed, small constants for all three
/// layouts, so this always terminates. This returns `Err` only if `uid` is
/// shorter than 4 bytes; every per-sector and per-block card/transport
/// failure is swallowed into the returned [`Dump`] instead, so a partially
/// readable card never turns into a hard error.
pub async fn dump<T: Transceive>(
    t: &mut T,
    uid: &[u8],
    layout: Layout,
    keys: &[[u8; 6]],
) -> Result<Dump, Error<T::Error>> {
    if uid.len() < 4 {
        return Err(Error::BadResponse);
    }

    let mut sectors = Vec::new();

    for sector in 0..layout.sector_count() {
        let Some(first_block) = layout.sector_first_block(sector) else {
            break;
        };
        let block_count = layout.sector_block_count(sector);

        let key = find_key(t, first_block, uid, keys).await;

        let mut blocks = Vec::new();
        if key.is_some() {
            for offset in 0..block_count {
                let block = first_block + offset;
                blocks.push(read_block(t, block).await.ok());
            }
        }

        sectors.push(SectorDump {
            sector,
            key,
            blocks,
        });
    }

    Ok(Dump { sectors })
}

// -- tests ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::{KeyType, Layout};

    #[test]
    fn key_opcodes() {
        assert_eq!(KeyType::A.opcode(), 0x60);
        assert_eq!(KeyType::B.opcode(), 0x61);
    }

    #[test]
    fn mini_sector_math() {
        assert_eq!(Layout::Mini.sector_count(), 5);
        for sector in 0..5 {
            assert_eq!(Layout::Mini.sector_block_count(sector), 4);
        }
        assert_eq!(Layout::Mini.sector_first_block(0), Some(0));
        assert_eq!(Layout::Mini.sector_first_block(4), Some(16));
        assert_eq!(Layout::Mini.sector_first_block(5), None);
        assert_eq!(Layout::Mini.sector_block_count(5), 0);
    }

    #[test]
    fn classic1k_sector_math() {
        assert_eq!(Layout::Classic1k.sector_count(), 16);
        for sector in 0..16 {
            assert_eq!(Layout::Classic1k.sector_block_count(sector), 4);
        }
        assert_eq!(Layout::Classic1k.sector_first_block(0), Some(0));
        assert_eq!(Layout::Classic1k.sector_first_block(15), Some(60));
        assert_eq!(Layout::Classic1k.sector_first_block(16), None);
    }

    #[test]
    fn classic4k_sector_math() {
        assert_eq!(Layout::Classic4k.sector_count(), 40);
        for sector in 0..32 {
            assert_eq!(Layout::Classic4k.sector_block_count(sector), 4);
        }
        for sector in 32..40 {
            assert_eq!(Layout::Classic4k.sector_block_count(sector), 16);
        }
        assert_eq!(Layout::Classic4k.sector_first_block(0), Some(0));
        // Sector 31 starts at block 124 (31 * 4).
        assert_eq!(Layout::Classic4k.sector_first_block(31), Some(124));
        // Sector 32 starts right after: 32 * 4 = 128.
        assert_eq!(Layout::Classic4k.sector_first_block(32), Some(128));
        // Sector 39 (last) starts at 128 + 7*16 = 240.
        assert_eq!(Layout::Classic4k.sector_first_block(39), Some(240));
        assert_eq!(Layout::Classic4k.sector_first_block(40), None);
        assert_eq!(Layout::Classic4k.sector_first_block(255), None);
    }

    #[test]
    fn from_sak_atqa() {
        assert_eq!(Layout::from_sak_atqa(0x08, 0x0004), Some(Layout::Classic1k));
        assert_eq!(Layout::from_sak_atqa(0x18, 0x0002), Some(Layout::Classic4k));
        assert_eq!(Layout::from_sak_atqa(0x09, 0x0004), Some(Layout::Mini));
        assert_eq!(Layout::from_sak_atqa(0x20, 0x0004), None);
    }
}
