//! Bringing flash up at boot: the partition table read, the `nvs` view, and
//! the [`Handles`] [`init`] returns.
//!
//! # The config partition
//!
//! `nvs` is looked up by label like `stats` is, checked against the same kind of
//! compile-time cross-check, and handed out as a bare [`Partition`] view of the
//! whole 16 KiB. Nothing here interprets it: [`crate::config`] puts a
//! `sequential-storage` *map* on it and owns every decision about what is
//! stored, why there is no identity sector, and what a first boot over
//! never-erased flash looks like. The name is ESP-IDF's — no NVS library is
//! involved, and nothing in this bare-metal firmware ever used the partition
//! for anything else.

use core::sync::atomic::{AtomicU32, Ordering};

use defmt::{error, info, warn};
use embassy_embedded_hal::flash::partition::Partition;
use embassy_sync::mutex::Mutex;
use esp_bootloader_esp_idf::ota::Ota;
use esp_bootloader_esp_idf::partitions::{
    DataPartitionSubType, PartitionType, read_partition_table,
};
use esp_hal::peripherals::FLASH;
use esp_storage::FlashStorage;

use super::rings::{Rings, open_stats};
use super::slots::{Slot, Slots, open_slots};
use super::{
    CONFIG_LABEL, CONFIG_OFFSET, CONFIG_SIZE, FLASH_CELL, Flash, FlashPartition, OTA_APP_SLOTS,
    SECTOR_SIZE, STATS_LABEL, SharedFlash, TABLE_BUF_LEN,
};

/// Cached `FlashStorage::capacity()`, exported as `jura_flash_capacity_bytes`.
///
/// Cached because the real thing lives behind an async mutex while
/// [`crate::metrics::render`] is a plain `fn`. It never changes at runtime:
/// esp-storage reads it once, out of the *flashed bootloader header*, which is
/// exactly why it is worth a gauge — see [`init`].
static CAPACITY_BYTES: AtomicU32 = AtomicU32::new(0);

/// What [`init`] hands back: the history rings and the OTA slots, each
/// independently absent when the partition table has nothing usable for it.
pub struct Handles {
    /// The three history rings, or `None` — see [`init`].
    pub rings: Option<Rings>,
    /// The two OTA app slots, or `None` when the table does not have both.
    pub slots: Option<Slots>,
    /// A view of the whole `nvs` partition, for [`crate::config`] to put its
    /// map on, or `None` when the table has no usable one. Handed over raw
    /// rather than opened here: nothing in this module knows or cares what is
    /// in it.
    pub config: Option<FlashPartition>,
}

/// Brings up flash access: parses the partition table, logs the boot's slot
/// identity, and returns the ring views and the OTA slot handle — either of
/// which may be absent.
///
/// Call early in `main` and before the radios come up: it consumes the `FLASH`
/// peripheral, and the first-boot ring erase below spends seconds in
/// interrupt-off ROM windows, which is free while nothing is transmitting.
///
/// [`Handles::rings`] is `None` — rather than a panic — for every layout
/// disagreement: no partition named [`STATS_LABEL`], one that sits somewhere
/// other than [`STATS_OFFSET`]/[`STATS_SIZE`], or a flash whose
/// bootloader-header capacity does not even reach the end of it, and
/// [`health`] is left at [`Health::Disabled`] with nothing written anywhere.
/// The history is a nice-to-have; writing a ring into `ota_1` because a csv
/// drifted is not a trade worth making, and `/metrics` and BLE must survive
/// any of it.
///
/// [`Handles::slots`] and [`Handles::config`] are decided separately and
/// *before* any of that, because the three features share nothing but the chip:
/// a `stats` partition that does not check out must not take OTA or the
/// configuration store down with it, and vice versa.
///
/// [`STATS_OFFSET`]: super::STATS_OFFSET
/// [`STATS_SIZE`]: super::STATS_SIZE
/// [`health`]: super::health::health
/// [`Health::Disabled`]: super::Health::Disabled
pub async fn init(flash: FLASH<'static>) -> Handles {
    let mut flash = Flash {
        raw: FlashStorage::new(flash),
        table: [0; TABLE_BUF_LEN],
    };

    // Read before anything else, because everything else depends on it:
    // esp-storage takes this from the *flashed bootloader header*, not from
    // the chip, and bounds-checks every single operation against it. A 4 MB
    // header on an 8 MB module makes the whole `stats` partition
    // `OutOfBounds` — silently, since nothing else on the device reads flash.
    // `espflash.toml` pins the header to 8 MB; this gauge is how you find out
    // that it did not take.
    let capacity = flash.raw.capacity();
    CAPACITY_BYTES.store(capacity as u32, Ordering::Relaxed);
    info!(
        "storage: flash capacity {=usize} bytes (from the bootloader header)",
        capacity
    );

    // A separate function purely for the borrows: the partition entries it
    // works with borrow both the table buffer and the flash handle (turning an
    // entry into a readable region ties the flash borrow to the entry's
    // lifetime), and both have to be free again afterwards to move into the
    // singleton.
    let layout = inspect_partitions(&mut flash.raw, &mut flash.table);

    let shared: &'static SharedFlash = FLASH_CELL.init(Mutex::new(flash));

    Handles {
        slots: open_slots(shared, &layout, capacity),
        config: open_config(shared, &layout, capacity),
        rings: open_stats(shared, &layout, capacity).await,
    }
}

/// Builds the [`Partition`] view of the `nvs` partition the config store lives
/// in, if the table really has one where this build expects it.
///
/// Independent of everything else [`init`] decides, for the same reason the
/// slots are: a `stats` partition that does not check out must not cost the
/// board its Wi-Fi credentials, and a missing `nvs` must not cost it its
/// history. `None` simply means the config store falls back to the
/// compile-time values for everything (see [`crate::config`]).
fn open_config(
    shared: &'static SharedFlash,
    layout: &Layout,
    capacity: usize,
) -> Option<FlashPartition> {
    let Some((offset, size)) = layout.config else {
        error!(
            "storage: no '{}' partition, runtime configuration disabled (compile-time values \
             only)",
            CONFIG_LABEL
        );
        return None;
    };

    // Two independent copies of one decision, as with `stats`: the assert is
    // the loud signal while developing, the check next to it protects a release
    // build where the assert is compiled out.
    debug_assert!(
        offset == CONFIG_OFFSET && size == CONFIG_SIZE,
        "the flashed partition table disagrees with CONFIG_OFFSET/CONFIG_SIZE"
    );
    if offset != CONFIG_OFFSET || size != CONFIG_SIZE {
        error!(
            "storage: '{}' is at 0x{=u32:08x}+0x{=u32:08x} but this build expects \
             0x{=u32:08x}+0x{=u32:08x}; runtime configuration disabled (reflash the partition \
             table)",
            CONFIG_LABEL, offset, size, CONFIG_OFFSET, CONFIG_SIZE
        );
        return None;
    }

    // `Partition::new` panics on either; catching it here keeps the panic out
    // of a boot path that is otherwise entirely non-fatal.
    if !offset.is_multiple_of(SECTOR_SIZE) || !size.is_multiple_of(SECTOR_SIZE) {
        error!(
            "storage: '{}' at 0x{=u32:08x}+0x{=u32:08x} is not sector-aligned, runtime \
             configuration disabled",
            CONFIG_LABEL, offset, size
        );
        return None;
    }

    // Same failure as a too-small `stats`, and worth the same one-line
    // explanation rather than N `OutOfBounds` errors later.
    if (capacity as u64) < u64::from(offset) + u64::from(size) {
        error!(
            "storage: flash header says {=usize} bytes, too small for '{}' ending at \
             0x{=u32:08x}; runtime configuration disabled",
            capacity,
            CONFIG_LABEL,
            offset + size
        );
        return None;
    }

    Some(Partition::new(shared, offset, size))
}

/// What [`inspect_partitions`] found, as plain geometry: no borrows of the
/// table buffer survive it, which is what lets the flash handle move into the
/// singleton straight afterwards.
#[derive(Default)]
pub(super) struct Layout {
    /// The `stats` partition's `(offset, size)`, by label.
    pub(super) stats: Option<(u32, u32)>,
    /// The `nvs` partition's `(offset, size)`, by label.
    config: Option<(u32, u32)>,
    /// `(offset, size)` per [`Slot`], by app subtype.
    pub(super) slots: [Option<(u32, u32)>; OTA_APP_SLOTS],
    /// The slot the MMU says this image is mapped from.
    pub(super) booted: Option<Slot>,
}

/// Reads and logs the partition table, the slot this boot actually came from
/// and its OTA state, and returns the geometry the rest of [`init`] needs.
///
/// The logging half is OTA plan step 1: knowing which slot is running is the
/// prerequisite for every later OTA step, and it is free here because the
/// table is already parsed.
///
/// `raw` and `buf` share one lifetime because they have to: the entries borrow
/// `buf`, and turning an entry into a readable region borrows `raw` for that
/// same lifetime.
fn inspect_partitions<'a>(raw: &'a mut FlashStorage<'static>, buf: &'a mut [u8]) -> Layout {
    let mut layout = Layout::default();

    let table = match read_partition_table(raw, buf) {
        Ok(table) => table,
        Err(e) => {
            error!("storage: cannot read the partition table: {}", e);
            return layout;
        }
    };

    for entry in table.iter() {
        info!(
            "storage: partition '{}' type {} at 0x{=u32:08x} size 0x{=u32:08x}",
            entry.label_as_str(),
            entry.partition_type(),
            entry.offset(),
            entry.len()
        );
    }

    // `booted_partition()` reads the MMU mapping, i.e. the slot the bootloader
    // actually jumped into. `Ota::current_app_partition()` is NOT the same
    // thing: it picks by highest sequence number and ignores `ota_state`, so
    // after a revert it names the slot that was rejected (verified in
    // esp-bootloader-esp-idf 0.6.0 — see OTA.md's API caveat).
    match table.booted_partition() {
        Ok(Some(booted)) => {
            info!(
                "storage: booted from '{}' at 0x{=u32:08x}",
                booted.label_as_str(),
                booted.offset()
            );
            if let PartitionType::App(subtype) = booted.partition_type() {
                layout.booted = Slot::from_subtype(subtype);
            }
        }
        Ok(None) => warn!("storage: no partition matches the mapped flash address"),
        Err(e) => warn!("storage: cannot determine the booted partition: {}", e),
    }

    // By label for `stats` (matching by `data/undefined` would happily find any
    // other such partition, and writing a ring into the wrong one means writing
    // into `ota_1`), by subtype for the app slots (their labels are convention,
    // their subtypes are what the bootloader selects on).
    layout.stats = table
        .iter()
        .find(|entry| entry.label_as_str() == STATS_LABEL)
        .map(|entry| (entry.offset(), entry.len()));
    layout.config = table
        .iter()
        .find(|entry| entry.label_as_str() == CONFIG_LABEL)
        .map(|entry| (entry.offset(), entry.len()));
    for slot in Slot::ALL {
        layout.slots[slot.index()] = table
            .find_partition(PartitionType::App(slot.subtype()))
            .ok()
            .flatten()
            .map(|entry| (entry.offset(), entry.len()));
    }

    // Done last, because this borrow holds `raw` for as long as the entry it
    // came from is alive.
    match table.find_partition(PartitionType::Data(DataPartitionSubType::Ota)) {
        Ok(Some(otadata)) => {
            let region = otadata.as_flash_region(raw);
            match Ota::new(region, OTA_APP_SLOTS) {
                // A fresh (or just-erased) otadata has no selected slot at
                // all, and `current_ota_state` reports that as `InvalidState`
                // rather than a state — which is the expected answer after
                // every `cargo run`, since the runner erases otadata on
                // purpose (see firmware/.cargo/config.toml).
                Ok(mut ota) => match ota.current_ota_state() {
                    Ok(state) => info!("storage: ota state {}", state),
                    Err(e) => info!("storage: no ota state yet ({})", e),
                },
                Err(e) => warn!("storage: cannot open otadata: {}", e),
            }
        }
        Ok(None) => warn!("storage: no otadata partition"),
        Err(e) => warn!("storage: cannot look for otadata: {}", e),
    }

    layout
}

/// SPI flash size in bytes as recorded in the flashed bootloader header, or 0
/// before [`init`] has run. Exported as `jura_flash_capacity_bytes`; see
/// [`init`] for why a wrong value here is worth alerting on.
pub fn capacity() -> usize {
    CAPACITY_BYTES.load(Ordering::Relaxed) as usize
}
