//! Raw SPI-flash access: the one [`FlashStorage`] instance, the `stats`
//! partition lookup, and the per-ring [`Partition`] views the brew-history
//! rings are built on (see STATS.md).
//!
//! # Why the singleton has this exact shape
//!
//! ```text
//! Mutex<NoopRawMutex, YieldingAsync<BlockingAsync<FlashStorage>>>
//!  \             \             \              \
//!   \             \             \              `- sync embedded-storage
//!    \             \             `- ... adapted to the async traits
//!     \             `- ... with a yield_now() after every flash op
//!      `- ... shared, locked per operation
//! ```
//!
//! Every layer is load-bearing:
//!
//! - [`FlashStorage::new`] **panics if called twice**, so there is exactly one
//!   instance on the chip and [`init`] is the only place that may create it.
//!   It also only implements the *synchronous* `embedded-storage` traits.
//! - [`BlockingAsync`] lifts those onto `embedded-storage-async`, which is
//!   what everything above (and, later, `sequential-storage`) wants.
//! - [`YieldingAsync`] inserts a `yield_now()` after every write and between
//!   every erased sector. `BlockingAsync` alone never returns `Pending`, so an
//!   unyielding multi-sector operation would be one uninterruptible poll —
//!   and with the MWDT at [`crate::wdt::MWDT_TIMEOUT`] (8 s) and its feeder
//!   running every 2 s, a multi-second stall is a reboot, not a hiccup.
//! - The `Mutex` (plus a [`Partition`] view per ring) is not optional
//!   plumbing: `sequential-storage` has *owned* its flash since 7.0, so three
//!   queues over one chip require exactly this. `Partition` takes the lock per
//!   flash op, so a long history replay and an OTA slot write interleave at
//!   sector granularity instead of starving each other.
//!
//! `NoopRawMutex` is correct because every user lives on the single embassy
//! executor; nothing touches flash from an interrupt.
//!
//! # Interrupts
//!
//! esp-storage wraps each ROM flash call in a **global** interrupt-disable
//! critical section (`esp_sync::RawMutex` clears `mstatus.MIE`), and unlike
//! ESP-IDF nothing here stays IRAM-safe — the radios are masked too. So all
//! flash operations in this crate are single-sector, and the yields above are
//! what bounds blocking time per poll. See STATS.md's "Radio impact".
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
//! # The rings themselves
//!
//! Each usable range carries one [`sequential_storage`] queue: a CRC'd,
//! power-fail-tolerant FIFO whose pages are recycled oldest-first, which is what
//! makes it a ring. [`Rings`] is the handle the rest of the firmware gets — a
//! `Copy` reference to the one [`Mutex`] holding all three queues, their
//! [`Cache`]s and the shared encode buffer.
//!
//! Three things about that shape are load-bearing:
//!
//! - **The caches are mandatory.** With `Cache::new_uncached()` every push
//!   re-scans every page of the ring, i.e. hundreds of interrupt-off ROM reads
//!   per record. [`CalculatedPageStates`] + [`ArrayPagePointers`] cost ~1.1 KiB
//!   of `.bss` in total and turn that into a handful of reads.
//!   `CalculatedPageStates::new(n)` **panics if `n` is smaller than the real
//!   page count**, so the page counts here are derived from [`Ring::size`] by
//!   [`ring_pages`] and cross-checked against the queue's own range at compile
//!   time — never written down twice.
//! - **A cache belongs to its flash range forever.** Both the queue and its
//!   cache live in the same static for the whole run; nothing re-creates one
//!   without the other, which is the invariant `sequential-storage`'s own docs
//!   spell out. Step 6's replay iterates the same [`Queues`] and inherits it.
//! - **The encode buffer is a static, not a local.** esp-storage's write path
//!   takes a hidden 4 KiB `FlashSectorBuffer` stack frame whenever its source
//!   slice is not word-aligned, and `sequential-storage` hands our slice
//!   straight to `NorFlash::write`. So [`RecordBuf`] is `#[repr(align(4))]` and
//!   lives inside [`Queues`], where the mutex that guards the queues guards it
//!   too.
//!
//! Only plain `NorFlash` is needed: `MultiwriteNorFlash` is what `pop` wants,
//! and these rings are never popped — they are read by iteration (step 6) and
//! recycled by overwrite.
//!
//! # What is *not* observable: auto-repair
//!
//! STATS.md asks for a `jura_stats_flash_repairs_total`, and 8.0.1 cannot
//! provide one. Its `run_with_auto_repair!` macro catches the internal
//! `Corrupted` error, re-erases the half-erased page and retries the operation;
//! a repair that works is therefore indistinguishable from a plain success at
//! the API boundary, and the repair entry points (`try_repair`,
//! `try_general_repair`) are private. What *is* observable is the strictly worse
//! event: corruption that survived the repair, which surfaces as
//! `jura_stats_push_errors_total{reason="corrupted"}`. See
//! [`coffee_core::render::PushFailure`].

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

use coffee_core::record::{self, MAX_LEN, Record, RecordView};
use coffee_core::render::{PushFailure, Replay};
use defmt::{debug, error, info, warn};
use embassy_embedded_hal::adapter::{BlockingAsync, YieldingAsync};
use embassy_embedded_hal::flash::partition::Partition;
use embassy_futures::yield_now;
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_time::Instant;
use embedded_storage::ReadStorage as _;
use embedded_storage_async::nor_flash::{NorFlash as _, ReadNorFlash as _};
use esp_bootloader_esp_idf::ota::Ota;
use esp_bootloader_esp_idf::partitions::{
    DataPartitionSubType, PartitionType, read_partition_table,
};
use esp_hal::peripherals::FLASH;
use esp_storage::{FlashStorage, FlashStorageError};
use sequential_storage::Error as QueueError;
use sequential_storage::cache::page_pointers::ArrayPagePointers;
use sequential_storage::cache::page_states::CalculatedPageStates;
use sequential_storage::cache::{Cache, Uncached};
use sequential_storage::queue::{QueueConfig, QueueIterator, QueueStorage};
use static_cell::StaticCell;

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

/// App slots in the partition table (`ota_0`, `ota_1`), as
/// [`Ota::new`] counts them.
const OTA_APP_SLOTS: usize = 2;

/// Magic word at the start of every ring's identity sector. Arbitrary but
/// distinctive; the sibling of [`crate::metrics`]'s `BOOT_MAGIC`, and chosen so
/// that a hexdump of the partition says who wrote it.
const IDENTITY_MAGIC: u32 = 0xC0FF_EE52;

/// Version of the *sub-layout* of the `stats` partition — the ring offsets and
/// sizes in [`Ring`], not the record format inside a ring (records carry their
/// own version byte, see STATS.md). Bumping this is a deliberate decision to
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
type SharedFlash = Mutex<NoopRawMutex, YieldingAsync<BlockingAsync<FlashStorage<'static>>>>;

/// A range of the `stats` partition, range-checked and locking the shared
/// flash per operation.
pub type RingPartition =
    Partition<'static, NoopRawMutex, YieldingAsync<BlockingAsync<FlashStorage<'static>>>>;

/// Error from a [`RingPartition`] operation: either the range check or the
/// underlying flash.
pub type RingError = embassy_embedded_hal::flash::partition::Error<FlashStorageError>;

/// Holds the singleton for the rest of the program's life. `StaticCell` rather
/// than a plain `static` because [`Mutex::new`] takes the already-constructed
/// [`FlashStorage`], which needs the `FLASH` peripheral from `main`.
static FLASH_CELL: StaticCell<SharedFlash> = StaticCell::new();

/// Scratch space for the partition table, and for the identity records read
/// back from each ring.
///
/// A static (via `StaticCell`) rather than stack locals, deliberately: esp-
/// storage's `ReadStorage`/`write` paths take a hidden 4 KiB `FlashSectorBuffer`
/// stack frame that `#[deny(clippy::large_stack_frames)]` in `main.rs` cannot
/// see, so `main`'s frame has no room to spare for a kilobyte of our own. The
/// `align(4)` is what keeps the *`NorFlash`* read path (used for the identity
/// records) off its unaligned fallback, which would take that 4 KiB frame a
/// second time; the `ReadStorage` path used for the table always goes through
/// it regardless of how the destination is aligned.
static SCRATCH: StaticCell<Scratch> = StaticCell::new();

/// Cached `FlashStorage::capacity()`, exported as `jura_flash_capacity_bytes`.
///
/// Cached because the real thing lives behind an async mutex while
/// [`crate::metrics::render`] is a plain `fn`. It never changes at runtime:
/// esp-storage reads it once, out of the *flashed bootloader header*, which is
/// exactly why it is worth a gauge — see [`init`].
static CAPACITY_BYTES: AtomicU32 = AtomicU32::new(0);

/// Current [`Health`] as its discriminant. Starts at [`Health::Disabled`]:
/// before [`init`] has run there is provably no usable ring.
static HEALTH: AtomicU8 = AtomicU8::new(Health::Disabled as u8);

/// Flash errors since the last success, against [`MAX_CONSECUTIVE_ERRORS`].
static CONSECUTIVE_ERRORS: AtomicU32 = AtomicU32::new(0);

/// Whether [`Rings::replay`] has run, and the three counters it publishes.
///
/// Separate atomics rather than a mutex because [`crate::metrics::render`] is a
/// plain `fn`; they are written once, at boot, before anything can read them.
static REPLAY_DONE: AtomicBool = AtomicBool::new(false);
static REPLAY_ITEMS: AtomicU32 = AtomicU32::new(0);
static REPLAY_CORRUPT: AtomicU32 = AtomicU32::new(0);
static REPLAY_MILLIS: AtomicU32 = AtomicU32::new(0);

/// Whether the on-flash history is usable, exported as `jura_history_health`.
///
/// Every failure mode in STATS.md's "Failure model" is otherwise silent, and
/// none of them may take `/metrics` or BLE down with them: a bad ring means
/// history stops writing, nothing more. The discriminants are the gauge
/// values, so they are spelled out and must not be renumbered.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
#[repr(u8)]
pub enum Health {
    /// No usable ring, and none was ever handed out — [`init`] has not run
    /// yet, or it found no `stats` partition / one that disagrees with
    /// [`STATS_OFFSET`] and [`STATS_SIZE`] / a flash too small to contain it.
    /// Nothing has been or will be written anywhere.
    Disabled = 0,
    /// Rings open and usable.
    Ok = 1,
    /// Was [`Health::Ok`], then [`MAX_CONSECUTIVE_ERRORS`] flash operations
    /// failed in a row. Distinct from [`Health::Disabled`] on purpose: the
    /// layout was sound at boot and something went wrong *later*, which is a
    /// different bug and a different alert.
    Faulted = 2,
}

impl Health {
    /// Inverse of the `as u8` cast, for reading [`HEALTH`] back.
    fn from_repr(raw: u8) -> Self {
        match raw {
            1 => Self::Ok,
            2 => Self::Faulted,
            // Includes anything unexpected: "assume no usable storage" is the
            // safe direction to round towards.
            _ => Self::Disabled,
        }
    }
}

/// One of the three history rings. The discriminant goes into the ring's
/// identity record, so a future layout that renumbers or reorders the rings
/// invalidates their contents rather than silently reinterpreting them.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
#[repr(u8)]
pub enum Ring {
    /// Hourly *delta* records, 256 KiB (~15 months).
    Hourly = 0,
    /// Full absolute baseline records, 128 KiB (~1–2.5 years).
    Baseline = 1,
    /// Per-brew ticker records, 128 KiB.
    Events = 2,
}

impl Ring {
    /// Every ring, in discriminant order.
    pub const ALL: [Self; 3] = [Self::Hourly, Self::Baseline, Self::Events];

    /// Offset of this ring's region, relative to the `stats` partition's base.
    ///
    /// Treat these as append-only: changing one costs every record stored in
    /// it (the identity check will force a re-erase). The 2 MiB partition
    /// leaves ~1.5 MiB unassigned after `Events` precisely so that future
    /// rings can be *added* without moving these.
    pub const fn offset(self) -> u32 {
        match self {
            Self::Hourly => 0x0_0000,
            Self::Baseline => 0x4_0000,
            Self::Events => 0x6_0000,
        }
    }

    /// Size of this ring's region, identity sector included.
    pub const fn size(self) -> u32 {
        match self {
            Self::Hourly => 0x4_0000,
            Self::Baseline => 0x2_0000,
            Self::Events => 0x2_0000,
        }
    }

    /// Which ring a [`coffee_core::record::Record`] belongs in.
    ///
    /// The two enums are separate on purpose — the core crate's one is about
    /// record kinds and knows nothing about flash, this one carries offsets and
    /// is stamped into the identity sectors — but their orders are pinned to
    /// each other by a `const` assertion just below, because
    /// `jura_stats_pushes_total`'s `ring` labels are indexed by the core crate's
    /// numbering.
    pub const fn from_record(ring: record::Ring) -> Self {
        match ring {
            record::Ring::Hourly => Self::Hourly,
            record::Ring::Baseline => Self::Baseline,
            record::Ring::Events => Self::Events,
        }
    }

    /// Index into the per-ring counters, i.e. the discriminant.
    const fn index(self) -> usize {
        self as usize
    }

    /// Prometheus `ring` label value, and the spelling `GET /history.bin`
    /// accepts for its `ring=` query parameter.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Hourly => "hourly",
            Self::Baseline => "baseline",
            Self::Events => "events",
        }
    }

    /// The ring named by `label`, if any. The inverse of [`Ring::label`].
    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "hourly" => Some(Self::Hourly),
            "baseline" => Some(Self::Baseline),
            "events" => Some(Self::Events),
            _ => None,
        }
    }
}

// The two orderings that must never drift: this module's `Ring` and
// `coffee_core::record::Ring` number the same three rings, and the second one's
// numbering is what indexes `jura_stats_pushes_total`'s labels.
const _: () = {
    let mut i = 0;
    while i < Ring::ALL.len() {
        assert!(Ring::ALL[i].index() == record::Ring::ALL[i].index());
        assert!(Ring::from_record(record::Ring::ALL[i]).index() == i);
        i += 1;
    }
};

/// Pages `sequential-storage` gets in a ring: its whole region minus the
/// identity sector, in erase units.
///
/// Derived rather than written down, because [`CalculatedPageStates::new`]
/// panics when it is told fewer pages than the queue's range actually has.
const fn ring_pages(ring: Ring) -> usize {
    ((ring.size() - SECTOR_SIZE) / SECTOR_SIZE) as usize
}

/// Hourly ring: 256 KiB − 4 KiB identity = 63 pages.
const HOURLY_PAGES: usize = ring_pages(Ring::Hourly);
/// Baseline ring: 128 KiB − 4 KiB identity = 31 pages.
const BASELINE_PAGES: usize = ring_pages(Ring::Baseline);
/// Events ring: 128 KiB − 4 KiB identity = 31 pages.
const EVENTS_PAGES: usize = ring_pages(Ring::Events);

// Every ring region must be a whole number of sectors, or the page count above
// would round a partial page away and the queue would be handed a range its
// cache does not describe.
const _: () = {
    let mut i = 0;
    while i < Ring::ALL.len() {
        let ring = Ring::ALL[i];
        assert!(ring.size().is_multiple_of(SECTOR_SIZE));
        assert!(ring.size() > SECTOR_SIZE);
        assert!(ring_pages(ring) as u32 * SECTOR_SIZE == ring.size() - SECTOR_SIZE);
        i += 1;
    }
};

/// A ring's queue: the [`Partition`] view past the identity sector, plus the
/// cache that keeps a push from re-scanning every page.
///
/// `Uncached` for the key half because a queue has no keys — that generic
/// parameter only exists for `sequential-storage`'s `map` API.
type RingQueue<const PAGES: usize> =
    QueueStorage<RingPartition, Cache<CalculatedPageStates, ArrayPagePointers<PAGES>, Uncached>>;

/// The encode buffer every record passes through on its way to flash.
///
/// `align(4)` so that `sequential-storage`'s `flash.write(address, data)` hands
/// esp-storage a word-aligned source and skips its 4 KiB `FlashSectorBuffer`
/// fallback (which `#[deny(clippy::large_stack_frames)]` cannot see). Sized from
/// the codec's own worst case — a 63-product baseline record, 358 B — rounded up
/// to a whole word.
#[repr(align(4))]
struct RecordBuf([u8; MAX_LEN.next_multiple_of(4)]);

/// The three rings and everything that may only be touched with them.
///
/// One mutex for all of it rather than one per ring: the flash underneath is
/// single-threaded anyway (every [`Partition`] operation takes [`SharedFlash`]),
/// and one lock is what lets the queues share [`Queues::buf`].
struct Queues {
    hourly: RingQueue<HOURLY_PAGES>,
    baseline: RingQueue<BASELINE_PAGES>,
    events: RingQueue<EVENTS_PAGES>,
    /// Views of the *whole* ring regions, identity sector included, for
    /// [`Rings::read_region`]. Separate from the queues' own views on purpose:
    /// the dump endpoint reads raw bytes and must be able to see the identity
    /// sector, which `sequential-storage` must never see.
    regions: [RingPartition; Ring::ALL.len()],
    buf: RecordBuf,
}

/// Holds [`Queues`] for the rest of the program's life.
///
/// A [`StaticCell`] rather than a plain `static` for the same reason
/// [`FLASH_CELL`] is one — the queues borrow the flash singleton, which only
/// exists once `main` has handed over the `FLASH` peripheral — and because a
/// `Mutex<NoopRawMutex, _>` is not `Sync`, so it can only reach a `static`
/// through a cell that is.
static QUEUES: StaticCell<Mutex<NoopRawMutex, Queues>> = StaticCell::new();

/// Access to the three history rings, handed out by [`init`].
///
/// `Copy`, and a pointer's worth of data: every consumer (the history task, the
/// `/history.bin` handler) holds its own copy of the same handle. Its absence —
/// `init` returning `None` — is the "no usable storage at all" state, which is
/// why nothing here has to check for it.
#[derive(Clone, Copy)]
pub struct Rings(&'static Mutex<NoopRawMutex, Queues>);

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
struct Identity([u8; 8]);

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

/// Scratch buffers, kept together so a single [`StaticCell`] covers both.
#[repr(align(4))]
struct Scratch {
    /// Destination for the partition table read.
    table: [u8; TABLE_BUF_LEN],
    /// Destination for an identity record read back from flash.
    identity: Identity,
}

/// Brings up flash access: parses the partition table, logs the boot's slot
/// identity, and returns one ring view per [`Ring`] — or `None`, having left
/// [`health`] at [`Health::Disabled`] and written nothing at all.
///
/// **Call exactly once**, early in `main` and before the radios come up:
/// [`FlashStorage::new`] panics on a second call, and the first-boot ring erase
/// below spends seconds in interrupt-off ROM windows, which is free while
/// nothing is transmitting.
///
/// `None` is returned — rather than a panic — for every layout disagreement:
/// no partition named [`STATS_LABEL`], one that sits somewhere other than
/// [`STATS_OFFSET`]/[`STATS_SIZE`], or a flash whose bootloader-header
/// capacity does not even reach the end of it. The history is a nice-to-have;
/// writing a ring into `ota_1` because a csv drifted is not a trade worth
/// making, and `/metrics` and BLE must survive any of it.
pub async fn init(flash: FLASH<'static>) -> Option<Rings> {
    let mut raw = FlashStorage::new(flash);

    // Read before anything else, because everything else depends on it:
    // esp-storage takes this from the *flashed bootloader header*, not from
    // the chip, and bounds-checks every single operation against it. A 4 MB
    // header on an 8 MB module makes the whole `stats` partition
    // `OutOfBounds` — silently, since nothing else on the device reads flash.
    // `espflash.toml` pins the header to 8 MB; this gauge is how you find out
    // that it did not take.
    let capacity = raw.capacity();
    CAPACITY_BYTES.store(capacity as u32, Ordering::Relaxed);
    info!(
        "storage: flash capacity {=usize} bytes (from the bootloader header)",
        capacity
    );

    let scratch = SCRATCH.init(Scratch {
        table: [0; TABLE_BUF_LEN],
        identity: Identity([0; 8]),
    });

    // A separate function purely for the borrows: the partition entries it
    // works with borrow both the scratch buffer and `raw` (turning an entry
    // into a readable region ties the flash borrow to the entry's lifetime),
    // and `raw` has to be free again afterwards to move into the singleton.
    let stats = inspect_partitions(&mut raw, &mut scratch.table);

    let Some((offset, size)) = stats else {
        error!(
            "storage: no usable '{}' partition, history disabled (nothing will be written)",
            STATS_LABEL
        );
        disable();
        return None;
    };

    // The compile-time constants above and the table on the chip are two
    // independent copies of the same decision, so a `partitions.csv` edit that
    // was flashed but not rebuilt (or vice versa) has to be caught. The
    // `debug_assert!` is the loud, immediate signal while developing; the
    // runtime check next to it is what protects a release build, where the
    // assert is compiled out.
    debug_assert!(
        offset == STATS_OFFSET && size == STATS_SIZE,
        "the flashed partition table disagrees with STATS_OFFSET/STATS_SIZE"
    );
    if offset != STATS_OFFSET || size != STATS_SIZE {
        error!(
            "storage: '{}' is at 0x{=u32:08x}+0x{=u32:08x} but this build expects \
             0x{=u32:08x}+0x{=u32:08x}; history disabled (reflash the partition table)",
            STATS_LABEL, offset, size, STATS_OFFSET, STATS_SIZE
        );
        disable();
        return None;
    }

    // Same class of failure, different cause: a too-small header would make
    // every ring operation fail with `OutOfBounds` one sector at a time
    // instead of once, here, with an explanation.
    if (capacity as u64) < u64::from(offset) + u64::from(size) {
        error!(
            "storage: flash header says {=usize} bytes, too small for '{}' ending at \
             0x{=u32:08x}; history disabled (is espflash.toml's flash size pinned to 8MB?)",
            capacity,
            STATS_LABEL,
            offset + size
        );
        disable();
        return None;
    }

    let shared: &'static SharedFlash =
        FLASH_CELL.init(Mutex::new(YieldingAsync::new(BlockingAsync::new(raw))));

    // A flash error while opening a ring is a layout-level failure — the
    // identity sector is the very first thing anything here touches — so it
    // disables the history outright rather than spending the
    // consecutive-error budget on it.
    let Ok(queues) = open_rings(shared, offset, &mut scratch.identity).await else {
        disable();
        return None;
    };

    HEALTH.store(Health::Ok as u8, Ordering::Relaxed);
    CONSECUTIVE_ERRORS.store(0, Ordering::Relaxed);
    info!(
        "storage: rings ready ({=usize} + {=usize} + {=usize} pages of {=u32} B, {=usize} B of \
         queue cache)",
        HOURLY_PAGES,
        BASELINE_PAGES,
        EVENTS_PAGES,
        SECTOR_SIZE,
        core::mem::size_of::<Queues>()
    );

    Some(Rings(QUEUES.init(Mutex::new(queues))))
}

/// Opens all three rings, in [`Ring`] order, and builds a queue over each.
///
/// Bails on the first one that cannot be opened: a ring that fails its identity
/// read means the whole `stats` region is suspect, and the point of failing here
/// is to write nowhere at all.
async fn open_rings(
    shared: &'static SharedFlash,
    stats_offset: u32,
    scratch: &mut Identity,
) -> Result<Queues, RingError> {
    let hourly = open_ring(shared, Ring::Hourly, stats_offset, scratch).await?;
    let baseline = open_ring(shared, Ring::Baseline, stats_offset, scratch).await?;
    let events = open_ring(shared, Ring::Events, stats_offset, scratch).await?;

    Ok(Queues {
        regions: [hourly.0.clone(), baseline.0.clone(), events.0.clone()],
        hourly: queue(hourly.1),
        baseline: queue(baseline.1),
        events: queue(events.1),
        buf: RecordBuf([0; MAX_LEN.next_multiple_of(4)]),
    })
}

/// Wraps one ring's usable range in a queue with its own warm-from-empty cache.
///
/// The range is `PAGES` whole erase units starting at the view's own zero — the
/// view already excludes the identity sector — so the page count the cache is
/// built with is the queue's range by construction, and
/// [`CalculatedPageStates::new`]'s panic-on-undercount cannot fire.
fn queue<const PAGES: usize>(usable: RingPartition) -> RingQueue<PAGES> {
    let size = PAGES as u32 * SECTOR_SIZE;
    debug_assert_eq!(size, usable.size(), "ring page count disagrees with its view");
    QueueStorage::new(
        usable,
        QueueConfig::new(0..size),
        Cache::new(
            CalculatedPageStates::new(PAGES),
            ArrayPagePointers::new(),
            Uncached,
        ),
    )
}

/// Reads and logs the partition table, the slot this boot actually came from
/// and its OTA state, and returns the `stats` partition's `(offset, size)`.
///
/// The logging half is OTA plan step 1: knowing which slot is running is the
/// prerequisite for every later OTA step, and it is free here because the
/// table is already parsed.
///
/// `raw` and `buf` share one lifetime because they have to: the returned
/// entries borrow `buf`, and turning an entry into a readable region borrows
/// `raw` for that same lifetime.
fn inspect_partitions<'a>(
    raw: &'a mut FlashStorage<'static>,
    buf: &'a mut [u8],
) -> Option<(u32, u32)> {
    let table = match read_partition_table(raw, buf) {
        Ok(table) => table,
        Err(e) => {
            error!("storage: cannot read the partition table: {}", e);
            return None;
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
    // esp-bootloader-esp-idf 0.5.0 — see OTA.md's API caveat).
    match table.booted_partition() {
        Ok(Some(booted)) => info!(
            "storage: booted from '{}' at 0x{=u32:08x}",
            booted.label_as_str(),
            booted.offset()
        ),
        Ok(None) => warn!("storage: no partition matches the mapped flash address"),
        Err(e) => warn!("storage: cannot determine the booted partition: {}", e),
    }

    let stats = table
        .iter()
        .find(|entry| entry.label_as_str() == STATS_LABEL)
        .map(|entry| (entry.offset(), entry.len()));

    // Done before the `otadata` borrow below, because that one holds `raw` for
    // as long as the entry it came from is alive.
    match table.find_partition(PartitionType::Data(DataPartitionSubType::Ota)) {
        Ok(Some(otadata)) => {
            let region = otadata.as_embedded_storage(raw);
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

    stats
}

/// Checks `ring`'s identity sector, erasing and re-stamping the whole region if
/// it does not match, and returns `(whole region, usable range past the identity
/// sector)`.
///
/// See the module docs for why the identity lives in its own sector and why the
/// queue's view excludes it. The region view is kept only for `/history.bin`,
/// which dumps raw bytes and *wants* to see the identity record.
async fn open_ring(
    shared: &'static SharedFlash,
    ring: Ring,
    stats_offset: u32,
    scratch: &mut Identity,
) -> Result<(RingPartition, RingPartition), RingError> {
    let region_offset = stats_offset + ring.offset();
    // Covers the identity sector too — this view exists only to manage it.
    let mut region: RingPartition = Partition::new(shared, region_offset, ring.size());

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
    let usable = Partition::new(
        shared,
        region_offset + SECTOR_SIZE,
        ring.size() - SECTOR_SIZE,
    );
    Ok((region, usable))
}

/// Reads `ring`'s identity record and, if it is not the expected one, erases
/// the whole region and writes it.
async fn stamp_identity(
    region: &mut RingPartition,
    ring: Ring,
    region_offset: u32,
    scratch: &mut Identity,
) -> Result<(), RingError> {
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

impl Rings {
    /// Encodes `record` and pushes it into the ring its kind belongs to.
    ///
    /// The whole path — encode, push, account — happens under one lock, so the
    /// shared [`RecordBuf`] needs no lock of its own. The lock is *not* held
    /// across anything else: a push is a couple of word writes plus, every page
    /// or so, one sector erase, and [`YieldingAsync`] yields between each.
    ///
    /// Callers are expected to have checked [`health`] first (see
    /// [`crate::history`]); this does not second-guess them, so a deliberate
    /// write still goes through on a faulted ring.
    pub async fn push_record(self, record: &Record<'_>) -> Result<(), PushFailure> {
        let ring = Ring::from_record(record.ring());
        let mut queues = self.0.lock().await;
        // Reborrowed so the buffer and the queue can be borrowed at once: they
        // are disjoint fields of the same struct.
        let queues = &mut *queues;

        let len = match record.encode(&mut queues.buf.0) {
            Ok(len) => len,
            Err(e) => {
                // Not a flash failure — nothing was written and nothing is
                // wrong with the ring — so this counts but does not spend the
                // consecutive-error budget.
                error!("storage: {} record does not encode: {}", ring, e);
                note_push_error(PushFailure::Encode);
                return Err(PushFailure::Encode);
            }
        };

        let result = push_into(queues, ring, len).await;
        account(ring, result)
    }

    /// Pushes already-encoded bytes into `ring`.
    ///
    /// The primitive [`Rings::push_record`] is built on, for callers that have
    /// bytes rather than a [`Record`] — step 6's tooling, and anything that
    /// wants to replay a captured dump back onto the chip.
    ///
    /// `data` may be at most [`RecordBuf`]'s length, i.e. the codec's own worst
    /// case; anything longer is refused as [`PushFailure::TooBig`] without
    /// touching flash. (`sequential-storage` itself would take up to a page, but
    /// nothing this firmware writes is allowed to be that big — a record that
    /// does not fit the static buffer is a layout bug, not a large record.)
    pub async fn push(self, ring: Ring, data: &[u8]) -> Result<(), PushFailure> {
        let mut queues = self.0.lock().await;
        let queues = &mut *queues;
        if data.len() > queues.buf.0.len() {
            error!(
                "storage: {} push of {=usize} B exceeds the record buffer",
                ring,
                data.len()
            );
            note_push_error(PushFailure::TooBig);
            return Err(PushFailure::TooBig);
        }
        // Copied through the aligned buffer rather than pushed straight from
        // `data`: an unaligned source sends esp-storage's write down its 4 KiB
        // stack-frame path, and this API cannot constrain its callers'
        // alignment.
        queues.buf.0[..data.len()].copy_from_slice(data);
        let result = push_into(queues, ring, data.len()).await;
        account(ring, result)
    }

    /// Reads every stored record back, oldest first, and hands each one to
    /// `apply`.
    ///
    /// This is STATS.md's step 6, and the *only* read path into the rings.
    /// Three things about it are load-bearing:
    ///
    /// - **The baseline ring goes first.** Anchor records live there, and they
    ///   are what dates the hourly and event records a boot wrote before its
    ///   first SNTP sync. Feeding them in first means the aggregate almost
    ///   never has to hold an undatable record at all (it copes either way —
    ///   see `coffee_core::history::History::replay_record` — but the buffer it
    ///   would need is bounded, and this keeps it nearly empty).
    /// - **It yields between items.** `YieldingAsync` yields after *writes* and
    ///   between erased sectors, but not after a read — so an unyielded replay
    ///   of ~17,000 items would be one uninterruptible poll, and the MWDT feeder
    ///   ([`crate::wdt`], 8 s timeout, feeds every 2 s) would never run. This is
    ///   also why replay happens where it does in `main`: after the feeder task
    ///   is spawned, before either radio exists.
    /// - **An undecodable item is counted and skipped, never fatal.** A
    ///   half-erased page can hand back CRC-valid bytes from the ring's previous
    ///   cycle (STATS.md, "Failure model"), and
    ///   `coffee_core::record::RecordView::decode` is written to survive
    ///   arbitrary input.
    ///
    /// A ring whose iteration fails outright gives up on *that* ring, spends one
    /// consecutive-error credit, and lets the other two carry on: the records
    /// are independent by construction, so two thirds of a history is two thirds
    /// of a history.
    pub async fn replay<F>(self, mut apply: F) -> Replay
    where
        F: FnMut(record::Ring, RecordView<'_>),
    {
        let started = Instant::now();
        let mut replay = Replay::default();
        let mut queues = self.0.lock().await;
        // Reborrowed so a queue and the shared buffer can be borrowed at once:
        // they are disjoint fields of the same struct.
        let queues = &mut *queues;

        // Baseline first; see the doc comment.
        replay_ring(
            &mut queues.baseline,
            &mut queues.buf,
            record::Ring::Baseline,
            &mut apply,
            &mut replay,
        )
        .await;
        replay_ring(
            &mut queues.hourly,
            &mut queues.buf,
            record::Ring::Hourly,
            &mut apply,
            &mut replay,
        )
        .await;
        replay_ring(
            &mut queues.events,
            &mut queues.buf,
            record::Ring::Events,
            &mut apply,
            &mut replay,
        )
        .await;

        replay.millis = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
        REPLAY_ITEMS.store(replay.items, Ordering::Relaxed);
        REPLAY_CORRUPT.store(replay.corrupt, Ordering::Relaxed);
        REPLAY_MILLIS.store(replay.millis, Ordering::Relaxed);
        REPLAY_DONE.store(true, Ordering::Relaxed);
        replay
    }

    /// Reads raw bytes out of `ring`'s **whole region**, identity sector
    /// included, for `GET /history.bin`.
    ///
    /// `offset` is relative to the region start; both it and `buf.len()` must be
    /// multiples of 4 (esp-storage's `READ_SIZE`), and `buf` should be
    /// `align(4)` or the read takes esp-storage's 4 KiB-stack-frame fallback.
    /// The caller is expected to chunk: one call is one interrupt-off ROM read
    /// with the flash mutex held, and nothing here yields.
    pub async fn read_region(
        self,
        ring: Ring,
        offset: u32,
        buf: &mut [u8],
    ) -> Result<(), RingError> {
        let mut queues = self.0.lock().await;
        queues.regions[ring.index()].read(offset, buf).await
    }
}

/// Walks one ring oldest-to-newest, decoding into `apply` and accounting into
/// `replay`.
///
/// Generic over the page count because each ring's cache is a different type;
/// there is nothing per-ring in the body itself.
///
/// `buf` is the same aligned scratch a push encodes through, reused rather than
/// duplicated: it is sized for the codec's worst case, which is also the largest
/// item this firmware ever wrote. An item claiming to be *bigger* than that
/// cannot have come from us — it is a header-CRC collision on garbage — and
/// `sequential-storage` reports it as `BufferTooSmall`, which ends this ring's
/// replay rather than being skippable (the iterator cannot step over an item it
/// could not read). That is the one loss this path accepts, and it is logged.
async fn replay_ring<const PAGES: usize, F>(
    queue: &mut RingQueue<PAGES>,
    buf: &mut RecordBuf,
    ring: record::Ring,
    apply: &mut F,
    replay: &mut Replay,
) where
    F: FnMut(record::Ring, RecordView<'_>),
{
    let mut iterator: QueueIterator<'_, _, _> = match queue.iter().await {
        Ok(iterator) => iterator,
        Err(e) => {
            error!("storage: {} ring cannot be iterated: {}", ring.as_str(), e);
            note_flash_error();
            return;
        }
    };

    let (mut items, mut corrupt) = (0u32, 0u32);
    loop {
        // The borrow of both `iterator` and `buf` ends with this iteration, so
        // the next `next()` may take them again.
        match iterator.next(&mut buf.0).await {
            Ok(Some(entry)) => match RecordView::decode(&entry) {
                Ok(view) => {
                    items += 1;
                    apply(ring, view);
                }
                Err(e) => {
                    corrupt += 1;
                    debug!(
                        "storage: {} ring item is not a record ({}), skipping",
                        ring.as_str(),
                        e
                    );
                }
            },
            Ok(None) => break,
            Err(e) => {
                error!(
                    "storage: {} ring replay stopped after {=u32} items: {}",
                    ring.as_str(),
                    items,
                    e
                );
                note_flash_error();
                break;
            }
        }
        // Not optional: nothing below here yields, and the watchdog feeder has
        // to get a turn. See `Rings::replay`.
        yield_now().await;
    }

    if items > 0 || corrupt > 0 {
        info!(
            "storage: {} ring replayed {=u32} records ({=u32} unreadable)",
            ring.as_str(),
            items,
            corrupt
        );
        note_flash_success();
    }
    replay.items += items;
    replay.corrupt += corrupt;
}

/// Pushes `queues.buf[..len]` into `ring`, with ring semantics: when the queue
/// is full the oldest page is erased to make room, which is what makes this a
/// ring rather than a queue that stops accepting history.
async fn push_into(
    queues: &mut Queues,
    ring: Ring,
    len: usize,
) -> Result<(), QueueError<RingError>> {
    let data = &queues.buf.0[..len];
    match ring {
        Ring::Hourly => queues.hourly.push(data, true).await,
        Ring::Baseline => queues.baseline.push(data, true).await,
        Ring::Events => queues.events.push(data, true).await,
    }
}

/// Turns a push result into counters, health and a log line.
fn account(ring: Ring, result: Result<(), QueueError<RingError>>) -> Result<(), PushFailure> {
    match result {
        Ok(()) => {
            PUSHES[ring.index()].fetch_add(1, Ordering::Relaxed);
            note_flash_success();
            Ok(())
        }
        Err(e) => {
            let reason = classify(&e);
            error!("storage: {} push failed ({}): {}", ring, reason, e);
            note_push_error(reason);
            note_flash_error();
            Err(reason)
        }
    }
}

/// Maps `sequential-storage`'s error onto the exposition's `reason` label.
///
/// [`QueueError::Corrupted`] is the interesting one: the library has *already*
/// tried to repair the page and failed, so this is corruption that outlived the
/// recovery path, not the routine half-erased page STATS.md's failure model
/// budgets for.
fn classify(error: &QueueError<RingError>) -> PushFailure {
    match error {
        QueueError::Storage { .. } => PushFailure::Storage,
        QueueError::FullStorage => PushFailure::Full,
        QueueError::Corrupted { .. } => PushFailure::Corrupted,
        QueueError::ItemTooBig => PushFailure::TooBig,
        // `LogicBug`, `BufferTooBig`, `BufferTooSmall` and
        // `SerializationError` are not reachable from `push`; they belong to
        // the read and `map` paths.
        _ => PushFailure::Other,
    }
}

/// Counts one failed push by reason.
fn note_push_error(reason: PushFailure) {
    PUSH_ERRORS[reason.index()].fetch_add(1, Ordering::Relaxed);
}

/// Records written per ring since boot, exported as
/// `jura_stats_pushes_total{ring=..}`.
static PUSHES: [AtomicU32; Ring::ALL.len()] = [const { AtomicU32::new(0) }; Ring::ALL.len()];

/// Failed pushes per reason, exported as
/// `jura_stats_push_errors_total{reason=..}`.
static PUSH_ERRORS: [AtomicU32; PushFailure::ALL.len()] =
    [const { AtomicU32::new(0) }; PushFailure::ALL.len()];

/// Records written per ring since boot, in [`Ring::ALL`] order.
pub fn pushes() -> [u32; Ring::ALL.len()] {
    PUSHES.each_ref().map(|c| c.load(Ordering::Relaxed))
}

/// Failed pushes per reason, in [`PushFailure::ALL`] order.
pub fn push_errors() -> [u32; PushFailure::ALL.len()] {
    PUSH_ERRORS.each_ref().map(|c| c.load(Ordering::Relaxed))
}

/// What the boot replay read back, or `None` if [`Rings::replay`] never ran —
/// no usable partition, or a build without the `history` feature.
pub fn replay() -> Option<Replay> {
    REPLAY_DONE.load(Ordering::Relaxed).then(|| Replay {
        items: REPLAY_ITEMS.load(Ordering::Relaxed),
        corrupt: REPLAY_CORRUPT.load(Ordering::Relaxed),
        millis: REPLAY_MILLIS.load(Ordering::Relaxed),
    })
}

/// Whether the on-flash history is usable; see [`Health`].
pub fn health() -> Health {
    Health::from_repr(HEALTH.load(Ordering::Relaxed))
}

/// SPI flash size in bytes as recorded in the flashed bootloader header, or 0
/// before [`init`] has run. Exported as `jura_flash_capacity_bytes`; see
/// [`init`] for why a wrong value here is worth alerting on.
pub fn capacity() -> usize {
    CAPACITY_BYTES.load(Ordering::Relaxed) as usize
}

/// Records a successful flash operation, clearing the consecutive-error
/// streak.
pub fn note_flash_success() {
    CONSECUTIVE_ERRORS.store(0, Ordering::Relaxed);
}

/// Records a failed flash operation; trips [`health`] to [`Health::Faulted`]
/// once [`MAX_CONSECUTIVE_ERRORS`] have failed in a row.
///
/// Deliberately one-way: nothing here promotes `Faulted` back to `Ok`. A ring
/// that started failing has an explanation somewhere (wrong layout, worn
/// sector, a header that says 4 MB) and retrying it forever would keep paying
/// interrupt-off windows for nothing. A reboot re-runs [`init`], which is the
/// right place to decide the storage works again.
pub fn note_flash_error() {
    let errors = CONSECUTIVE_ERRORS.fetch_add(1, Ordering::Relaxed) + 1;
    if errors < MAX_CONSECUTIVE_ERRORS {
        return;
    }
    // Only `Ok` trips, and only once: `Disabled` means the rings were never
    // handed out, which is a stronger statement than `Faulted` and must not be
    // overwritten by a stray error report.
    if HEALTH
        .compare_exchange(
            Health::Ok as u8,
            Health::Faulted as u8,
            Ordering::Relaxed,
            Ordering::Relaxed,
        )
        .is_ok()
    {
        error!(
            "storage: {=u32} consecutive flash errors, history disabled until the next boot",
            errors
        );
    }
}

/// Marks the history as never having been usable this boot.
fn disable() {
    HEALTH.store(Health::Disabled as u8, Ordering::Relaxed);
}
