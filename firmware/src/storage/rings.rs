//! The three history rings: their layout, the queues over them, and the push
//! and replay paths with their counters.
//!
//! # The rings themselves
//!
//! Each usable range carries one [`sequential_storage`] queue: a CRC'd,
//! power-fail-tolerant FIFO whose pages are recycled oldest-first, which is what
//! makes it a ring. [`Rings`] is the handle the rest of the firmware gets — a
//! `Copy` reference to the one [`Mutex`] holding all three queues, their
//! [`Cache`]s and the shared encode buffer.
//!
//! Three things about that shape matter:
//!
//! - The caches are mandatory. With `Cache::new_uncached()` every push
//!   re-scans every page of the ring, i.e. hundreds of interrupt-off ROM reads
//!   per record. [`CalculatedPageStates`] + [`ArrayPagePointers`] cost ~1.1 KiB
//!   of `.bss` in total and turn that into a handful of reads.
//!   `CalculatedPageStates::new(n)` panics if `n` is smaller than the real
//!   page count, so the page counts here are derived from [`Ring::size`] by
//!   [`ring_pages`] and cross-checked against the queue's own range at compile
//!   time — never written down twice.
//! - A cache belongs to its flash range forever. Both the queue and its
//!   cache live in the same static for the whole run; nothing re-creates one
//!   without the other, which is the invariant `sequential-storage`'s own docs
//!   spell out. [`Rings::replay`] iterates the same [`Queues`] and inherits it.
//! - The encode buffer is a static, not a local. esp-storage's write path
//!   takes a hidden 4 KiB `FlashSectorBuffer` stack frame whenever its source
//!   slice is not word-aligned, and `sequential-storage` hands our slice
//!   straight to `NorFlash::write`. So [`RecordBuf`] is `#[repr(align(4))]` and
//!   lives inside [`Queues`], where the mutex that guards the queues guards it
//!   too.
//!
//! Only plain `NorFlash` is needed: `MultiwriteNorFlash` is what `pop` wants,
//! and these rings are never popped — they are read by iteration
//! ([`Rings::replay`]) and recycled by overwrite.
//!
//! # What is not observable: auto-repair
//!
//! docs/archive/STATS.md asks for a `jura_stats_flash_repairs_total`, and
//! `sequential-storage` cannot provide one. Its `run_with_auto_repair!` macro
//! catches the internal `Corrupted` error, re-erases the half-erased page and
//! retries the operation; a repair that works is therefore indistinguishable
//! from a plain success at the API boundary, and the repair entry points
//! (`try_repair`, `try_general_repair`) are private. What is observable is the
//! strictly worse
//! event: corruption that survived the repair, which surfaces as
//! `jura_stats_push_errors_total{reason="corrupted"}`. See
//! [`coffee_core::render::PushFailure`].

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use coffee_core::layout;
use coffee_core::record::{self, MAX_LEN, Record, RecordView};
use coffee_core::render::{PushFailure, Replay};
use defmt::{debug, error, info};
use embassy_futures::yield_now;
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_time::Instant;
use sequential_storage::Error as QueueError;
use sequential_storage::cache::page_pointers::ArrayPagePointers;
use sequential_storage::cache::page_states::CalculatedPageStates;
use sequential_storage::cache::{Cache, Uncached};
use sequential_storage::queue::{QueueConfig, QueueIterator, QueueStorage};
use static_cell::StaticCell;

use super::health::{
    CONSECUTIVE_ERRORS, HEALTH, Health, disable, note_flash_error, note_flash_success,
};
use super::identity::{Identity, SCRATCH, open_ring};
use super::partitions::Layout;
use super::{
    FlashError, FlashPartition, SECTOR_SIZE, STATS_LABEL, STATS_OFFSET, STATS_SIZE, SharedFlash,
};

/// Whether [`Rings::replay`] has run, and the three counters it publishes.
///
/// Separate atomics rather than a mutex because [`crate::metrics::render`] is a
/// plain `fn`; they are written once, at boot, before anything can read them.
static REPLAY_DONE: AtomicBool = AtomicBool::new(false);
static REPLAY_ITEMS: AtomicU32 = AtomicU32::new(0);
static REPLAY_CORRUPT: AtomicU32 = AtomicU32::new(0);
static REPLAY_MILLIS: AtomicU32 = AtomicU32::new(0);

/// One of the three history rings. The discriminant goes into the ring's
/// identity record, so a future layout that renumbers or reorders the rings
/// invalidates their contents rather than silently reinterpreting them.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
#[repr(u8)]
pub enum Ring {
    /// Hourly delta records, 256 KiB (~15 months).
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
    pub const fn offset(self) -> u32 {
        layout::region(self.record()).offset
    }

    /// Size of this ring's region, identity sector included.
    pub const fn size(self) -> u32 {
        layout::region(self.record()).size
    }

    /// The core crate's name for this ring.
    pub(super) const fn record(self) -> record::Ring {
        match self {
            Self::Hourly => record::Ring::Hourly,
            Self::Baseline => record::Ring::Baseline,
            Self::Events => record::Ring::Events,
        }
    }

    /// Which ring a [`coffee_core::record::Record`] belongs in.
    ///
    /// The two enums are separate (this one is `repr(u8)` and formats for the
    /// log), but their orders are pinned to each other by a `const` assertion
    /// just below, because `jura_stats_pushes_total`'s `ring` labels are
    /// indexed by the core crate's numbering.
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
    assert!(SECTOR_SIZE == layout::SECTOR_SIZE);
    while i < Ring::ALL.len() {
        let ring = Ring::ALL[i];
        assert!(ring.size().is_multiple_of(SECTOR_SIZE));
        assert!(ring.size() > SECTOR_SIZE);
        assert!(ring_pages(ring) as u32 * SECTOR_SIZE == ring.size() - SECTOR_SIZE);
        i += 1;
    }
};

// What the board in service was formatted with. A build that disagrees with any
// of these erases the stored history at boot, or reads it from the wrong place.
const _: () = {
    const fn pinned(ring: record::Ring, start: u32, size: u32, identity: [u8; 8]) -> bool {
        let region = layout::region(ring);
        STATS_OFFSET + region.offset == start
            && region.size == size
            && u64::from_le_bytes(layout::identity(ring)) == u64::from_le_bytes(identity)
    }
    assert!(pinned(
        record::Ring::Hourly,
        0x41_0000,
        0x4_0000,
        [0x52, 0xEE, 0xFF, 0xC0, 1, 0, 0xFF, 0xFF]
    ));
    assert!(pinned(
        record::Ring::Baseline,
        0x45_0000,
        0x2_0000,
        [0x52, 0xEE, 0xFF, 0xC0, 1, 1, 0xFF, 0xFF]
    ));
    assert!(pinned(
        record::Ring::Events,
        0x47_0000,
        0x2_0000,
        [0x52, 0xEE, 0xFF, 0xC0, 1, 2, 0xFF, 0xFF]
    ));
    assert!(HOURLY_PAGES == 63 && BASELINE_PAGES == 31 && EVENTS_PAGES == 31);
    assert!(STATS_SIZE == 0x20_0000);
};

/// A ring's queue: the [`Partition`] view past the identity sector, plus the
/// cache that keeps a push from re-scanning every page.
///
/// `Uncached` for the key half because a queue has no keys — that generic
/// parameter only exists for `sequential-storage`'s `map` API.
///
/// [`Partition`]: embassy_embedded_hal::flash::partition::Partition
type RingQueue<const PAGES: usize> =
    QueueStorage<FlashPartition, Cache<CalculatedPageStates, ArrayPagePointers<PAGES>, Uncached>>;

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
///
/// [`Partition`]: embassy_embedded_hal::flash::partition::Partition
struct Queues {
    hourly: RingQueue<HOURLY_PAGES>,
    baseline: RingQueue<BASELINE_PAGES>,
    events: RingQueue<EVENTS_PAGES>,
    buf: RecordBuf,
}

/// Holds [`Queues`] for the rest of the program's life.
///
/// A [`StaticCell`] rather than a plain `static` for the same reason
/// [`FLASH_CELL`] is one — the queues borrow the flash singleton, which only
/// exists once `main` has handed over the `FLASH` peripheral — and because a
/// `Mutex<NoopRawMutex, _>` is not `Sync`, so it can only reach a `static`
/// through a cell that is.
///
/// [`FLASH_CELL`]: super::FLASH_CELL
static QUEUES: StaticCell<Mutex<NoopRawMutex, Queues>> = StaticCell::new();

/// Access to the three history rings, handed out by [`init`].
///
/// `Copy`, and a pointer's worth of data: every consumer (currently just the
/// history task) holds its own copy of the same handle. Its absence — `init`
/// returning `None` — is the "no usable storage at all" state, which is why
/// nothing here has to check for it.
///
/// [`init`]: super::init
#[derive(Clone, Copy)]
pub struct Rings(&'static Mutex<NoopRawMutex, Queues>);

/// Checks the `stats` partition against this build's expectations and opens the
/// three rings in it.
pub(super) async fn open_stats(
    shared: &'static SharedFlash,
    layout: &Layout,
    capacity: usize,
) -> Option<Rings> {
    let Some((offset, size)) = layout.stats else {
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

    let scratch = SCRATCH.init(Identity([0; 8]));

    // A flash error while opening a ring is a layout-level failure — the
    // identity sector is the very first thing anything here touches — so it
    // disables the history outright rather than spending the
    // consecutive-error budget on it.
    let Ok(queues) = open_rings(shared, offset, scratch).await else {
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
) -> Result<Queues, FlashError> {
    let hourly = open_ring(shared, Ring::Hourly, stats_offset, scratch).await?;
    let baseline = open_ring(shared, Ring::Baseline, stats_offset, scratch).await?;
    let events = open_ring(shared, Ring::Events, stats_offset, scratch).await?;

    Ok(Queues {
        hourly: queue(hourly),
        baseline: queue(baseline),
        events: queue(events),
        buf: RecordBuf([0; MAX_LEN.next_multiple_of(4)]),
    })
}

/// Wraps one ring's usable range in a queue with its own warm-from-empty cache.
///
/// The range is `PAGES` whole erase units starting at the view's own zero — the
/// view already excludes the identity sector — so the page count the cache is
/// built with is the queue's range by construction, and
/// [`CalculatedPageStates::new`]'s panic-on-undercount cannot fire.
fn queue<const PAGES: usize>(usable: FlashPartition) -> RingQueue<PAGES> {
    let size = PAGES as u32 * SECTOR_SIZE;
    debug_assert_eq!(
        size,
        usable.size(),
        "ring page count disagrees with its view"
    );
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

impl Rings {
    /// Encodes `record` and pushes it into the ring its kind belongs to.
    ///
    /// The whole path — encode, push, account — happens under one lock, so the
    /// shared [`RecordBuf`] needs no lock of its own. The lock is not held
    /// across anything else: a push is a couple of word writes plus, every page
    /// or so, one sector erase, and [`Flash`] yields between each.
    ///
    /// Callers are expected to have checked [`health`] first (see
    /// [`crate::history`]); this does not second-guess them, so a deliberate
    /// write still goes through on a faulted ring.
    ///
    /// [`Flash`]: super::Flash
    /// [`health`]: super::health::health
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

    /// Reads every stored record back, oldest first, and hands each one to
    /// `apply`.
    ///
    /// The only read path into the rings. Three things about it matter:
    ///
    /// - The baseline ring goes first. Anchor records live there, and they
    ///   are what dates the hourly and event records a boot wrote before its
    ///   first SNTP sync. Feeding them in first means the aggregate almost
    ///   never has to hold an undatable record at all (it copes either way —
    ///   see `coffee_core::history::History::replay_record` — but the buffer it
    ///   would need is bounded, and this keeps it nearly empty). The restored
    ///   product counters have no such fallback: an event replayed before its
    ///   baseline is left out of them.
    /// - It yields between items. [`Flash`] yields after writes and
    ///   between erased sectors, but not after a read — so an unyielded replay
    ///   of ~17,000 items would be one uninterruptible poll, and the MWDT feeder
    ///   ([`crate::wdt`], 8 s timeout, feeds every 2 s) would never run. This is
    ///   also why replay happens where it does in `main`: after the feeder task
    ///   is spawned, before either radio exists.
    /// - An undecodable item is counted and skipped, never fatal. A
    ///   half-erased page can hand back CRC-valid bytes from the ring's previous
    ///   cycle (docs/archive/STATS.md, "Failure model"), and
    ///   `coffee_core::record::RecordView::decode` is written to survive
    ///   arbitrary input.
    ///
    /// A ring whose iteration fails outright gives up on that ring, spends one
    /// consecutive-error credit, and lets the other two carry on: the records
    /// are independent by construction, so two thirds of a history is two thirds
    /// of a history.
    ///
    /// [`Flash`]: super::Flash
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

    /// Reads the Events ring, oldest record first, into `apply`. One of the
    /// pusher's two read paths (see [`crate::push`]).
    ///
    /// Holds the queues' mutex for the whole pass, so [`Rings::push_record`]
    /// waits rather than appending under the iterator, and yields after every
    /// item like [`Rings::replay`]. Undecodable items are skipped. Returns
    /// whether the whole ring was read; a failure is logged but not counted
    /// against the history's health, since a read the pusher retries later
    /// must not disable the writer.
    pub async fn read_events<F>(self, apply: F) -> bool
    where
        F: FnMut(RecordView<'_>),
    {
        let mut queues = self.0.lock().await;
        let queues = &mut *queues;
        read_ring(&mut queues.events, &mut queues.buf, Ring::Events, apply).await
    }

    /// Reads the Baseline ring as [`Rings::read_events`] reads the Events ring.
    pub async fn read_baselines<F>(self, apply: F) -> bool
    where
        F: FnMut(RecordView<'_>),
    {
        let mut queues = self.0.lock().await;
        let queues = &mut *queues;
        read_ring(&mut queues.baseline, &mut queues.buf, Ring::Baseline, apply).await
    }
}

/// The pass behind [`Rings::read_events`] and [`Rings::read_baselines`].
async fn read_ring<const PAGES: usize, F>(
    queue: &mut RingQueue<PAGES>,
    buf: &mut RecordBuf,
    ring: Ring,
    mut apply: F,
) -> bool
where
    F: FnMut(RecordView<'_>),
{
    let mut iterator: QueueIterator<'_, _, _> = match queue.iter().await {
        Ok(iterator) => iterator,
        Err(e) => {
            error!("storage: {} ring cannot be iterated: {}", ring, e);
            return false;
        }
    };
    loop {
        match iterator.next(&mut buf.0).await {
            Ok(Some(entry)) => {
                if let Ok(view) = RecordView::decode(&entry) {
                    apply(view);
                }
            }
            Ok(None) => return true,
            Err(e) => {
                error!("storage: {} ring read stopped: {}", ring, e);
                return false;
            }
        }
        yield_now().await;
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
/// item this firmware ever wrote. An item claiming to be bigger than that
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
) -> Result<(), QueueError<FlashError>> {
    let data = &queues.buf.0[..len];
    match ring {
        Ring::Hourly => queues.hourly.push(data, true).await,
        Ring::Baseline => queues.baseline.push(data, true).await,
        Ring::Events => queues.events.push(data, true).await,
    }
}

/// Turns a push result into counters, health and a log line.
fn account(ring: Ring, result: Result<(), QueueError<FlashError>>) -> Result<(), PushFailure> {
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
/// [`QueueError::Corrupted`] is the interesting one: the library has already
/// tried to repair the page and failed, so this is corruption that outlived the
/// recovery path, not the routine half-erased page docs/archive/STATS.md's failure model
/// budgets for.
fn classify(error: &QueueError<FlashError>) -> PushFailure {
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
