//! Raw SPI-flash access: the one [`FlashStorage`] instance, the `stats`, `nvs`
//! and `ota_*` partition lookups, the per-ring [`Partition`] views the
//! brew-history rings are built on (see docs/archive/STATS.md), the per-slot ones the OTA
//! writer uses (see OTA.md and [`crate::ota`]) and the one the runtime
//! configuration store lives in (see CONFIG.md and [`crate::config`]).
//!
//! # Why the singleton has this exact shape
//!
//! ```text
//! Mutex<NoopRawMutex, Flash>
//!  \             \      \
//!   \             \      `- the one FlashStorage, plus a yield_now() after
//!    \             \        every write and between every erased sector
//!     \             `- ... on the single executor
//!      `- ... shared, locked per operation
//! ```
//!
//! Every layer is load-bearing:
//!
//! - [`FlashStorage::new`] consumes the `FLASH` peripheral, so there is exactly
//!   one instance on the chip and [`init`] is the only place that may create
//!   it. Its flash operations are synchronous only.
//! - [`Flash`] lifts them onto `embedded-storage-async` — which is what
//!   everything above (`sequential-storage`, [`Partition`]) wants — and
//!   inserts a `yield_now()` after every write and between every erased
//!   sector. Without those yields a multi-sector operation would be one
//!   uninterruptible poll, and with the MWDT at [`crate::wdt::MWDT_TIMEOUT`]
//!   (8 s) and its feeder running every 2 s, a multi-second stall is a reboot,
//!   not a hiccup.
//! - The `Mutex` (plus a [`Partition`] view per ring) is not optional
//!   plumbing: `sequential-storage` has *owned* its flash since 7.0, so three
//!   queues over one chip require exactly this. `Partition` takes the lock per
//!   flash op, so a long history replay and an OTA slot write interleave at
//!   sector granularity instead of starving each other.
//!
//! `NoopRawMutex` is correct because every user lives on the single embassy
//! executor; nothing touches flash from an interrupt.
//!
//! ## Why [`Flash`] and not `YieldingAsync<BlockingAsync<FlashStorage>>`
//!
//! Those two `embassy-embedded-hal` adapters do exactly what [`Flash`] does,
//! but neither exposes the value it wraps, so a `MutexGuard` over the sandwich
//! can only ever reach the *async* `NorFlash` traits. `esp-bootloader-esp-idf`'s
//! `Ota` — the otadata manipulation the whole OTA feature turns on — works on
//! a `FlashRegion`, which borrows the `&mut FlashStorage` itself. Reproducing the two adapters here (~40 lines
//! of delegation, byte for byte the same yields) is what makes
//! [`Slots::with_otadata`] possible without either hand-rolling otadata's
//! on-flash format or standing up a second, unsynchronised [`FlashStorage`].
//!
//! # Interrupts
//!
//! esp-storage wraps each ROM flash call in a **global** interrupt-disable
//! critical section (`esp_sync::RawMutex` clears `mstatus.MIE`), and unlike
//! ESP-IDF nothing here stays IRAM-safe — the radios are masked too. So all
//! flash operations in this crate are single-sector, and the yields above are
//! what bounds blocking time per poll. See docs/archive/STATS.md's "Radio impact".

use embassy_embedded_hal::flash::partition::Partition;
use embassy_futures::yield_now;
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::mutex::Mutex;
use esp_storage::{FlashStorage, FlashStorageError};
use static_cell::StaticCell;

mod health;
mod identity;
mod partitions;
mod rings;
mod slots;

pub use health::{Health, health, note_flash_error, note_flash_success};
pub use partitions::{Handles, capacity, init};
pub use rings::{Ring, Rings, push_errors, pushes, replay};
pub use slots::{Slot, Slots, booted_slot};

/// Flash sector size, i.e. the erase granularity — and therefore the alignment
/// every [`Partition`] offset and size must respect ([`Partition::new`] panics
/// otherwise).
pub const SECTOR_SIZE: u32 = FlashStorage::SECTOR_SIZE;

/// Label of the data partition the history rings live in, as spelled in
/// `partitions.csv`. Looked up **by name** at boot: matching by type/subtype
/// would happily find any other `data, undefined` partition, and writing a
/// ring into the wrong one means writing into `ota_1`.
pub const STATS_LABEL: &str = "stats";

/// Where `partitions.csv` puts the `stats` partition. Only a cross-check
/// against the table actually on the chip — see [`init`] for what happens when
/// the two disagree.
pub const STATS_OFFSET: u32 = 0x0041_0000;

/// How big `partitions.csv` makes the `stats` partition (2 MiB).
pub const STATS_SIZE: u32 = 0x0020_0000;

/// Label of the data partition the runtime configuration lives in, as spelled
/// in `partitions.csv`. Looked up **by name** for the same reason
/// [`STATS_LABEL`] is: the `data/nvs` subtype says nothing about whose bytes
/// those are, and this one sits three sectors below `otadata`.
pub const CONFIG_LABEL: &str = "nvs";

/// Where `partitions.csv` puts the `nvs` partition. A cross-check against the
/// table actually on the chip, exactly like [`STATS_OFFSET`].
pub const CONFIG_OFFSET: u32 = 0x0000_9000;

/// How big `partitions.csv` makes the `nvs` partition (16 KiB, i.e. four erase
/// sectors — `sequential-storage`'s map needs at least two).
pub const CONFIG_SIZE: u32 = 0x0000_4000;

/// App slots in the partition table (`ota_0`, `ota_1`), as
/// [`Ota::new`] counts them.
///
/// [`Ota::new`]: esp_bootloader_esp_idf::ota::Ota::new
const OTA_APP_SLOTS: usize = 2;

/// Magic word at the start of every ring's identity sector. Arbitrary but
/// distinctive; the sibling of [`crate::metrics`]'s `BOOT_MAGIC`, and chosen so
/// that a hexdump of the partition says who wrote it.
const IDENTITY_MAGIC: u32 = 0xC0FF_EE52;

/// Version of the *sub-layout* of the `stats` partition — the ring offsets and
/// sizes in [`Ring`], not the record format inside a ring (records carry their
/// own version byte, see docs/archive/STATS.md). Bumping this is a deliberate decision to
/// throw away all stored history, because every ring's identity stops matching
/// and gets erased.
pub const LAYOUT_VERSION: u8 = 1;

/// Consecutive flash errors after which the history stops touching flash at
/// all (see [`Health`]). More than a couple in a row is not bad luck, it is a
/// broken assumption about the layout or the chip — and one that would
/// otherwise keep re-erasing sectors forever.
const MAX_CONSECUTIVE_ERRORS: u32 = 5;

/// Scratch buffer size for the partition table read. The table is 6 entries
/// plus the MD5 checksum entry at 32 bytes each = 224 bytes; 1 KiB leaves room
/// for a table that grows without touching this constant, and stays well under
/// esp-bootloader-esp-idf's `PARTITION_TABLE_MAX_LEN` (0xC00). Must be a
/// multiple of 32, or the table parser rejects it outright.
const TABLE_BUF_LEN: usize = 0x400;

/// The one and only flash instance, wrapped as the module docs describe.
type SharedFlash = Mutex<NoopRawMutex, Flash>;

/// A range of the flash — one history ring, or one OTA slot — range-checked
/// and locking the shared flash per operation.
pub type FlashPartition = Partition<'static, NoopRawMutex, Flash>;

/// The one [`FlashStorage`], on the async traits, yielding per operation.
///
/// See the module docs for why this is spelled out rather than assembled from
/// `embassy-embedded-hal`'s `BlockingAsync` + `YieldingAsync`: the sync handle
/// underneath has to stay reachable ([`Flash::raw`]) for
/// [`esp_bootloader_esp_idf::ota::Ota`], whose `FlashRegion` borrows the
/// `FlashStorage` itself.
pub struct Flash {
    /// The synchronous handle. Private, and only reachable from this module
    /// while the shared mutex is held — which is how
    /// [`esp_bootloader_esp_idf::ota::Ota`] gets its `&mut FlashStorage` (see
    /// [`Slots::with_otadata`])
    /// without anything outside being able to bypass the async wrappers below.
    raw: FlashStorage<'static>,
    /// Scratch for partition-table reads, guarded by the same mutex as the
    /// flash it is filled from — which is the whole reason it lives in here
    /// rather than in a static of its own. Needs no alignment: the
    /// `FlashStorage::read` path the table parser uses always bounces through
    /// esp-storage's hidden 4 KiB `FlashSectorBuffer` anyway.
    table: [u8; TABLE_BUF_LEN],
}

impl embedded_storage_async::nor_flash::ErrorType for Flash {
    type Error = FlashStorageError;
}

impl embedded_storage_async::nor_flash::ReadNorFlash for Flash {
    const READ_SIZE: usize = FlashStorage::READ_SIZE;

    async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        // No yield: a read is a single ROM call with no erase behind it, and
        // the callers that issue thousands in a row (the boot replay, the
        // OTA read-back) yield between them themselves — which is also where
        // they feed the watchdog.
        self.raw.read_nor(offset, bytes)
    }

    fn capacity(&self) -> usize {
        self.raw.capacity()
    }
}

impl embedded_storage_async::nor_flash::NorFlash for Flash {
    const WRITE_SIZE: usize = FlashStorage::WRITE_SIZE;
    const ERASE_SIZE: usize = FlashStorage::ERASE_SIZE;

    async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        self.raw.write_nor(offset, bytes)?;
        yield_now().await;
        Ok(())
    }

    async fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        // One sector per ROM call, with a yield in between, *whatever the
        // caller asked for*. esp-storage's own `erase` coalesces a range that
        // covers a whole 64 KiB block into one block erase — 150 ms to 2 s of
        // masked interrupts in a single critical section — and nothing in this
        // firmware may block that long.
        let mut at = from;
        while at < to {
            let end = (at + SECTOR_SIZE).min(to);
            self.raw.erase(at, end)?;
            yield_now().await;
            at = end;
        }
        Ok(())
    }
}

/// Error from a [`FlashPartition`] operation: either the range check or the
/// underlying flash.
pub type FlashError = embassy_embedded_hal::flash::partition::Error<FlashStorageError>;

/// Holds the singleton for the rest of the program's life. `StaticCell` rather
/// than a plain `static` because [`Mutex::new`] takes the already-constructed
/// [`FlashStorage`], which needs the `FLASH` peripheral from `main`.
static FLASH_CELL: StaticCell<SharedFlash> = StaticCell::new();
