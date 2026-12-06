//! The identity sector at the start of each ring's region.
//!
//! # Ring identity sectors
//!
//! espflash does **not** erase a newly appearing partition's range when it
//! repartitions, so on the first boot after the `stats` entry was added the
//! region still holds whatever app-image bytes used to live at that address.
//! Handed straight to `sequential-storage`, that garbage would be silently
//! "repaired" by erasing pages — i.e. it would look like a working, empty ring
//! either way, and a future partition-table change that *moved* the rings
//! would be equally invisible.
//!
//! So the **first sector of each ring region is an identity sector** holding
//! [`Identity`] (magic + layout version + ring id), and the usable ring range
//! handed out by [`init`] deliberately *excludes* it:
//!
//! ```text
//! ring region:  [ identity sector (4 KiB) ][ usable range, handed out ... ]
//! ```
//!
//! On open, the identity is read and compared; a mismatch triggers one
//! explicit erase of the whole region followed by writing the identity. The
//! separation matters for what sits on top: `sequential-storage` operates on
//! the usable sub-range only, on a range that is either untouched since it was
//! last written by this same layout or freshly erased end to end — it never
//! sees, and can never repair over, the identity sector.
//!
//! [`init`]: super::init

use defmt::{debug, error, info, warn};
use embassy_embedded_hal::flash::partition::Partition;
use embedded_storage_async::nor_flash::{NorFlash as _, ReadNorFlash as _};
use static_cell::StaticCell;

use super::rings::Ring;
use super::{FlashError, FlashPartition, IDENTITY_MAGIC, LAYOUT_VERSION, SECTOR_SIZE, SharedFlash};

/// Scratch space for the identity records read back from each ring.
///
/// A static (via `StaticCell`) rather than a stack local, deliberately:
/// esp-storage's `read`/`write` paths take a hidden 4 KiB
/// `FlashSectorBuffer` stack frame that `#[deny(clippy::large_stack_frames)]`
/// in `main.rs` cannot see, so `main`'s frame has no room to spare. The
/// `align(4)` is what keeps the `NorFlash` read path off its unaligned
/// fallback, which would take that 4 KiB frame a second time.
pub(super) static SCRATCH: StaticCell<Identity> = StaticCell::new();

/// A ring's identity record, as stored in the first bytes of its identity
/// sector:
///
/// ```text
/// 0..4  magic          u32 little-endian, IDENTITY_MAGIC
/// 4     layout version u8,  LAYOUT_VERSION
/// 5     ring id        u8,  Ring's discriminant
/// 6..8  reserved       0xFF, i.e. left as erased flash reads
/// ```
///
/// Eight bytes because flash writes must be a multiple of the 4-byte word
/// size, and `align(4)` because an unaligned destination sends esp-storage's
/// read down its 4 KiB-stack-frame fallback path.
#[repr(align(4))]
pub(super) struct Identity(pub(super) [u8; 8]);

impl Identity {
    /// What `ring`'s identity sector must contain for its data to be believed.
    fn expected(ring: Ring) -> Self {
        let mut bytes = [0xFF; 8];
        bytes[..4].copy_from_slice(&IDENTITY_MAGIC.to_le_bytes());
        bytes[4] = LAYOUT_VERSION;
        bytes[5] = ring as u8;
        Self(bytes)
    }
}

/// Checks `ring`'s identity sector, erasing and re-stamping the whole region if
/// it does not match, and returns the usable range past the identity sector.
///
/// See the module docs for why the identity lives in its own sector and why the
/// queue's view excludes it.
pub(super) async fn open_ring(
    shared: &'static SharedFlash,
    ring: Ring,
    stats_offset: u32,
    scratch: &mut Identity,
) -> Result<FlashPartition, FlashError> {
    let region_offset = stats_offset + ring.offset();
    // Covers the identity sector too — this view exists only to manage it.
    let mut region: FlashPartition = Partition::new(shared, region_offset, ring.size());

    // The error log lives here, at the one call site, so that a failure names
    // the ring it happened on. Which of the individual flash operations failed
    // says much less than *which ring* did: `events` failing on its own, for
    // instance, is the signature of a flash-size header too small to reach the
    // end of the partition.
    stamp_identity(&mut region, ring, region_offset, scratch)
        .await
        .inspect_err(|e| error!("storage: {} ring failed to open: {}", ring, e))?;

    // The usable range: everything past the identity sector. Still
    // sector-aligned in both offset and size, which `Partition::new` insists
    // on.
    Ok(Partition::new(
        shared,
        region_offset + SECTOR_SIZE,
        ring.size() - SECTOR_SIZE,
    ))
}

/// Reads `ring`'s identity record and, if it is not the expected one, erases
/// the whole region and writes it.
async fn stamp_identity(
    region: &mut FlashPartition,
    ring: Ring,
    region_offset: u32,
    scratch: &mut Identity,
) -> Result<(), FlashError> {
    region.read(0, &mut scratch.0).await?;
    let expected = Identity::expected(ring);

    if scratch.0 == expected.0 {
        debug!("storage: {} ring identity ok", ring);
    } else {
        // Either a first boot after the partition appeared (the region still
        // holds old app-image bytes, which espflash does not erase on
        // repartition), or the sub-layout changed under stored data. Both mean
        // the same thing: nothing in here can be trusted, so erase it
        // explicitly rather than letting a ring library "repair" its way
        // through garbage.
        warn!(
            "storage: {} ring identity mismatch, erasing 0x{=u32:08x} bytes at 0x{=u32:08x} \
             (any stored history in it is lost)",
            ring,
            ring.size(),
            region_offset
        );
        // One sector per call, so the shared flash mutex is taken and released
        // per sector instead of being held for the whole multi-second erase.
        // Each call still costs one interrupt-off ROM window (~30–45 ms, and
        // that is a floor under radio load), which is exactly why `init` runs
        // before the radios do. It also keeps us clear of esp-storage's
        // block-erase path: `NorFlash::erase` over a range covering a whole
        // 64 KiB block issues one ROM block erase (150 ms–2 s of masked
        // interrupts) instead of sixteen sector erases.
        let mut at = 0;
        while at < ring.size() {
            region.erase(at, at + SECTOR_SIZE).await?;
            at += SECTOR_SIZE;
        }
        region.write(0, &expected.0).await?;
        info!("storage: {} ring erased and stamped", ring);
    }

    Ok(())
}
