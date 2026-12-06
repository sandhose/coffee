//! The two OTA app slots and the otadata partition.
//!
//! # The OTA slots
//!
//! `ota_0`/`ota_1` are looked up the same way `stats` is, and handed out as
//! [`Slots`] — a `Copy` handle carrying the two slots' geometry, which of them
//! this boot is running from, and the reference needed to build a [`Partition`]
//! view of either on demand. The OTA writer goes through the *same* mutex the
//! history rings do, deliberately: per-operation locking means a slot write and
//! an hourly push interleave at sector granularity, so a 30-second update does
//! not cost the history a record (docs/archive/STATS.md, "Runtime shape").

use core::sync::atomic::{AtomicU8, Ordering};

use defmt::{error, info, warn};
use embassy_embedded_hal::flash::partition::Partition;
use esp_bootloader_esp_idf::ota::Ota;
use esp_bootloader_esp_idf::partitions::{
    AppPartitionSubType, DataPartitionSubType, Error as PartitionsError, PartitionType,
    read_partition_table,
};

use super::partitions::Layout;
use super::{FlashPartition, OTA_APP_SLOTS, SECTOR_SIZE, SharedFlash};

/// [`BOOTED_SLOT`]'s "not an OTA slot, or not determined" value. Anything but
/// a [`Slot`] discriminant would do; it is never exported as a gauge value
/// (`jura_ota_slot` is simply absent instead — see [`booted_slot`]).
const SLOT_UNKNOWN: u8 = u8::MAX;

/// [`Slots::booted`] as a plain integer, for [`crate::metrics::render`] — a
/// `fn` that cannot be handed the `Slots` handle. Written once, in [`init`].
///
/// [`init`]: super::init
static BOOTED_SLOT: AtomicU8 = AtomicU8::new(SLOT_UNKNOWN);

/// One of the two OTA app slots.
///
/// The discriminant is the slot's ESP-IDF OTA app number, i.e. what
/// `AppPartitionSubType::Ota0`/`Ota1` and the `jura_ota_slot` gauge both count
/// with. Do not renumber.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
#[repr(u8)]
pub enum Slot {
    /// `ota_0`, the slot a USB flash always lands in (the table has no
    /// `factory` entry, so espflash targets the first app partition).
    Ota0 = 0,
    /// `ota_1`.
    Ota1 = 1,
}

impl Slot {
    /// Both slots, in discriminant order.
    pub const ALL: [Self; OTA_APP_SLOTS] = [Self::Ota0, Self::Ota1];

    /// The slot this one is not — i.e. an update's target, given the slot it
    /// is running from.
    pub const fn other(self) -> Self {
        match self {
            Self::Ota0 => Self::Ota1,
            Self::Ota1 => Self::Ota0,
        }
    }

    /// Index into the per-slot arrays, i.e. the discriminant.
    pub(super) const fn index(self) -> usize {
        self as usize
    }

    /// How the partition table spells this slot.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ota0 => "ota_0",
            Self::Ota1 => "ota_1",
        }
    }

    /// The `esp-bootloader-esp-idf` subtype naming this slot.
    pub const fn subtype(self) -> AppPartitionSubType {
        match self {
            Self::Ota0 => AppPartitionSubType::Ota0,
            Self::Ota1 => AppPartitionSubType::Ota1,
        }
    }

    /// The slot `subtype` names, if it names one at all (`Factory`, `Test` and
    /// `Ota2..` do not — this partition table has two app slots).
    pub fn from_subtype(subtype: AppPartitionSubType) -> Option<Self> {
        match subtype {
            AppPartitionSubType::Ota0 => Some(Self::Ota0),
            AppPartitionSubType::Ota1 => Some(Self::Ota1),
            _ => None,
        }
    }
}

/// Access to the two OTA app slots and to the otadata partition, handed out by
/// [`init`].
///
/// `Copy` for the same reason [`Rings`] is: every consumer holds its own copy
/// of the same handle. It carries geometry rather than [`Partition`] views
/// because a `Partition` is not `Copy` — and building one is just a bounds
/// check, so [`Slots::partition`] mints them on demand.
///
/// [`init`]: super::init
/// [`Rings`]: super::Rings
#[derive(Clone, Copy)]
pub struct Slots {
    flash: &'static SharedFlash,
    /// `(offset, size)` per [`Slot`], indexed by [`Slot::index`].
    geometry: [(u32, u32); OTA_APP_SLOTS],
    /// Which slot this boot is running from, per the MMU mapping, or `None` if
    /// the mapped address matched no app partition.
    booted: Option<Slot>,
}

impl Slots {
    /// Which slot this boot is running from.
    ///
    /// From [`esp_bootloader_esp_idf::partitions::PartitionTable::booted_partition`],
    /// i.e. the MMU mapping — **not** `Ota::current_app_partition`, which picks
    /// by highest sequence number and ignores `ota_state`, so after a revert it
    /// names the slot that was rejected (OTA.md's API caveat, verified against
    /// the 0.6.0 sources).
    pub fn booted(self) -> Option<Slot> {
        self.booted
    }

    /// How big `slot` is, in bytes — the ceiling on an uploaded image.
    pub fn size(self, slot: Slot) -> u32 {
        self.geometry[slot.index()].1
    }

    /// Where `slot` starts on the chip. Only used for logging; every access
    /// goes through [`Slots::partition`].
    pub fn offset(self, slot: Slot) -> u32 {
        self.geometry[slot.index()].0
    }

    /// A range-checked, per-operation-locking view of `slot`.
    ///
    /// The same [`Partition`] the history rings are built on, over the same
    /// mutex: an OTA write and an hourly push take turns per flash operation
    /// instead of one starving the other.
    pub fn partition(self, slot: Slot) -> FlashPartition {
        let (offset, size) = self.geometry[slot.index()];
        Partition::new(self.flash, offset, size)
    }

    /// Runs `f` with `esp-bootloader-esp-idf`'s view of the otadata partition:
    /// the slot selection and the image state the bootloader reads at every
    /// boot.
    ///
    /// The whole otadata dance (parse the table, find the `data/ota` entry,
    /// bounds it into a `FlashRegion`, wrap that in [`Ota`]) lives here because
    /// it needs the *synchronous* flash handle — see the module docs. The
    /// shared mutex is held for the duration, which is sound precisely because
    /// `f` cannot await: an otadata update is at most one sector read plus one
    /// erase-and-write (~50 ms), i.e. one flash operation's worth of lock, the
    /// same budget every other user of this mutex takes.
    ///
    /// Errors come from the table parse or from [`Ota::new`] (a missing or
    /// wrongly sized `otadata` — it must be exactly 0x2000); errors *inside*
    /// `f` are `f`'s own business.
    pub async fn with_otadata<R>(
        self,
        f: impl FnOnce(&mut Ota<'_, 'static>) -> R,
    ) -> Result<R, PartitionsError> {
        let mut flash = self.flash.lock().await;
        // Disjoint fields of the same struct: the parsed table borrows `table`,
        // and turning its otadata entry into a region borrows `raw`.
        let flash = &mut *flash;
        let table = read_partition_table(&mut flash.raw, &mut flash.table)?;
        let entry = table
            .find_partition(PartitionType::Data(DataPartitionSubType::Ota))?
            .ok_or(PartitionsError::Invalid)?;
        let mut ota = Ota::new(entry.as_flash_region(&mut flash.raw), OTA_APP_SLOTS)?;
        Ok(f(&mut ota))
    }
}

/// Builds the [`Slots`] handle, if the table really has both app slots.
///
/// A missing or oddly sized slot disables OTA rather than being worked around:
/// the update path's whole safety argument rests on there being another, equal
/// slot to fall back to.
///
/// The two checks per slot are the same pair `open_config` and `open_stats`
/// make, written out here rather than shared: what each of the three has to say
/// when it fails — which feature goes dark, and which file to go and fix — is
/// the whole value of the message, and a helper taking three strings would be
/// longer than the lines it replaced.
pub(super) fn open_slots(
    shared: &'static SharedFlash,
    layout: &Layout,
    capacity: usize,
) -> Option<Slots> {
    let geometry = [layout.slots[0]?, layout.slots[1]?];

    for (slot, (offset, size)) in Slot::ALL.iter().zip(geometry) {
        // `Partition::new` panics on a misaligned offset or size, and it is
        // built on demand in `Slots::partition` — i.e. inside the update
        // handler, where a panic is a reboot mid-request. Check here instead.
        if !offset.is_multiple_of(SECTOR_SIZE) || !size.is_multiple_of(SECTOR_SIZE) || size == 0 {
            error!(
                "storage: '{}' at 0x{=u32:08x}+0x{=u32:08x} is not sector-aligned, OTA disabled",
                slot.label(),
                offset,
                size
            );
            return None;
        }

        // A slot the bootloader header does not reach is one every write into
        // fails with `OutOfBounds` — a sector at a time, halfway through an
        // upload that had already been accepted and streamed. Refuse the whole
        // feature here instead, where the client is told once and the running
        // image is untouched.
        if (capacity as u64) < u64::from(offset) + u64::from(size) {
            error!(
                "storage: flash header says {=usize} bytes, too small for '{}' ending at \
                 0x{=u32:08x}; OTA disabled (is espflash.toml's flash size pinned to 8MB?)",
                capacity,
                slot.label(),
                offset + size
            );
            return None;
        }
    }

    if geometry[0].1 != geometry[1].1 {
        error!(
            "storage: ota_0 is 0x{=u32:08x} B but ota_1 is 0x{=u32:08x} B; OTA disabled (an \
             update has to fit either slot)",
            geometry[0].1, geometry[1].1
        );
        return None;
    }

    match layout.booted {
        Some(slot) => info!(
            "storage: running from {} (0x{=u32:08x}), updates target {}",
            slot,
            geometry[slot.index()].0,
            slot.other()
        ),
        // Not fatal to OTA on its own — but the update path needs to know which
        // slot it may not overwrite, so it refuses to run without this.
        None => warn!("storage: the booted slot is unknown, OTA will refuse to write"),
    }
    BOOTED_SLOT.store(
        layout.booted.map_or(SLOT_UNKNOWN, |slot| slot as u8),
        Ordering::Relaxed,
    );

    Some(Slots {
        flash: shared,
        geometry,
        booted: layout.booted,
    })
}

/// Which app slot this boot is running from, or `None` when [`init`] could not
/// tell (no OTA slots, or the mapped address matched no app partition).
///
/// The value behind `jura_ota_slot`; [`Slots::booted`] is the same answer for
/// code that holds the handle.
///
/// [`init`]: super::init
pub fn booted_slot() -> Option<Slot> {
    match BOOTED_SLOT.load(Ordering::Relaxed) {
        0 => Some(Slot::Ota0),
        1 => Some(Slot::Ota1),
        _ => None,
    }
}
