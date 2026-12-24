//! Pins what the firmware does to the `stats` partition: which flash
//! operations, in which order, with which bytes.
//!
//! The firmware crate cannot run host tests, so the ring files of
//! `firmware/src/storage/` are compiled here over a flash in memory that logs
//! every operation.

use core::convert::Infallible;

use coffee_core::layout;
use coffee_core::record::{
    Baseline, Event, HourlyDelta, MAX_LEN, ProductCount, ProductDelta, Record, Ring, Stamp,
};
use embassy_embedded_hal::flash::partition;
use embassy_futures::block_on;
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::mutex::Mutex;
use embedded_storage_async::nor_flash::{ErrorType, NorFlash, ReadNorFlash};

// The included files name these crates; the items below stand in for them.
extern crate self as defmt;
extern crate self as embassy_time;

/// `derive(defmt::Format)` becomes `derive(Debug)`.
pub use std::fmt::Debug as Format;
pub use std::time::Instant;

/// Evaluates a log line's arguments and prints nothing.
macro_rules! log {
    ($format:literal $(, $arg:expr)* $(,)?) => {{ $(let _ = &$arg;)* }};
}
pub(crate) use {log as debug, log as error, log as info, log as warn};

const SECTOR: u32 = 0x1000;
const STATS: u32 = 0x41_0000;
const STATS_END: u32 = 0x61_0000;

/// Each ring's region in absolute addresses and its identity, in the order
/// they are opened.
const REGIONS: [(u32, u32, [u8; 8]); 3] = [
    (
        0x41_0000,
        0x45_0000,
        [0x52, 0xEE, 0xFF, 0xC0, 1, 0, 0xFF, 0xFF],
    ),
    (
        0x45_0000,
        0x47_0000,
        [0x52, 0xEE, 0xFF, 0xC0, 1, 1, 0xFF, 0xFF],
    ),
    (
        0x47_0000,
        0x49_0000,
        [0x52, 0xEE, 0xFF, 0xC0, 1, 2, 0xFF, 0xFF],
    ),
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    Read(u32, usize),
    Write(u32, Vec<u8>),
    Erase(u32, u32),
}

/// The whole chip in memory, behind the traits the firmware's `Flash` has.
pub struct Chip {
    bytes: Vec<u8>,
    ops: Vec<Op>,
}

impl ErrorType for Chip {
    type Error = Infallible;
}

impl ReadNorFlash for Chip {
    const READ_SIZE: usize = 4;

    async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Infallible> {
        let at = offset as usize;
        bytes.copy_from_slice(&self.bytes[at..at + bytes.len()]);
        self.ops.push(Op::Read(offset, bytes.len()));
        Ok(())
    }

    fn capacity(&self) -> usize {
        self.bytes.len()
    }
}

impl NorFlash for Chip {
    const WRITE_SIZE: usize = 4;
    const ERASE_SIZE: usize = SECTOR as usize;

    async fn erase(&mut self, from: u32, to: u32) -> Result<(), Infallible> {
        self.bytes[from as usize..to as usize].fill(0xFF);
        self.ops.push(Op::Erase(from, to));
        Ok(())
    }

    async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Infallible> {
        // esp-storage takes a 4 KiB stack buffer for an unaligned source.
        assert!(bytes.as_ptr().addr().is_multiple_of(4));
        // A write can only clear bits.
        for (stored, byte) in self.bytes[offset as usize..].iter_mut().zip(bytes) {
            *stored &= byte;
        }
        self.ops.push(Op::Write(offset, bytes.to_vec()));
        Ok(())
    }
}

type SharedChip = Mutex<NoopRawMutex, Chip>;

/// One boot of the board. The firmware keeps its rings in statics that can be
/// filled once, so each boot is its own copy of the modules.
macro_rules! boot {
    ($name:ident) => {
        #[path = "../../../firmware/src/storage"]
        #[allow(dead_code, unused_imports, clippy::duplicate_mod)]
        mod $name {
            pub mod health;
            pub mod identity;
            pub mod rings;

            pub mod partitions {
                pub struct Layout {
                    pub stats: Option<(u32, u32)>,
                }
            }

            pub use health::{Health, health, note_flash_error, note_flash_success};

            pub const SECTOR_SIZE: u32 = super::SECTOR;
            pub const STATS_LABEL: &str = "stats";
            const MAX_CONSECUTIVE_ERRORS: u32 = 5;

            type SharedFlash = super::SharedChip;
            pub type FlashPartition =
                super::partition::Partition<'static, super::NoopRawMutex, super::Chip>;
            pub type FlashError = super::partition::Error<core::convert::Infallible>;

            pub async fn open(chip: &'static SharedFlash) -> rings::Rings {
                let stats = (super::STATS, super::STATS_END - super::STATS);
                let rings = open_at(chip, stats).await.unwrap();
                assert!(health() == Health::Ok);
                rings
            }

            /// Opens a `stats` partition the table has at `(offset, size)`.
            pub async fn open_at(
                chip: &'static SharedFlash,
                stats: (u32, u32),
            ) -> Option<rings::Rings> {
                let layout = partitions::Layout { stats: Some(stats) };
                rings::open_stats(chip, &layout, 0x80_0000).await
            }
        }
    };
}

/// A chip whose every byte is `fill`.
fn chip(fill: u8) -> &'static SharedChip {
    Box::leak(Box::new(Mutex::new(Chip {
        bytes: vec![fill; 0x80_0000],
        ops: Vec::new(),
    })))
}

/// The operations since the last call.
async fn ops(chip: &SharedChip) -> Vec<Op> {
    std::mem::take(&mut chip.lock().await.ops)
}

/// What opening a ring with the wrong identity does.
fn stamping((start, end, identity): (u32, u32, [u8; 8])) -> Vec<Op> {
    let mut ops = vec![Op::Read(start, 8)];
    ops.extend(
        (start..end)
            .step_by(SECTOR as usize)
            .map(|at| Op::Erase(at, at + SECTOR)),
    );
    ops.push(Op::Write(start, identity.to_vec()));
    ops
}

/// FNV-1a, whose value does not depend on the toolchain.
fn digest(bytes: impl IntoIterator<Item = u8>) -> u64 {
    bytes.into_iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
    })
}

fn digest_ops(ops: &[Op]) -> u64 {
    digest(ops.iter().flat_map(|op| {
        let (kind, a, b, data) = match op {
            Op::Read(at, len) => (0u8, *at, *len as u32, &[][..]),
            Op::Write(at, data) => (1, *at, data.len() as u32, &data[..]),
            Op::Erase(from, to) => (2, *from, *to, &[][..]),
        };
        [&[kind][..], &a.to_le_bytes(), &b.to_le_bytes(), data].concat()
    }))
}

const MINUTE: u32 = 29_777_640;

fn hourly(n: u32, deltas: &[ProductDelta]) -> Record<'_> {
    Record::Hourly(HourlyDelta::new(Stamp::Unix(MINUTE + n * 60), 1, n, deltas))
}

fn baseline(n: u32, counters: &[ProductCount]) -> Record<'_> {
    Record::Baseline(Baseline::new(
        Stamp::Unix(MINUTE + n * 1440),
        1,
        n,
        counters,
    ))
}

fn event(n: u32) -> Record<'static> {
    Record::Event(Event::new(
        Stamp::Unix(MINUTE + n),
        1,
        n,
        ProductDelta::new(2, 1),
    ))
}

fn encoded(record: &Record<'_>) -> Vec<u8> {
    let mut buf = [0; MAX_LEN];
    let len = record.encode(&mut buf).unwrap();
    buf[..len].to_vec()
}

#[test]
fn the_layout_the_board_was_formatted_with() {
    for (ring, (start, end, identity)) in Ring::ALL.into_iter().zip(REGIONS) {
        let region = layout::region(ring);
        assert_eq!(STATS + region.offset, start);
        assert_eq!(STATS + region.offset + region.size, end);
        assert_eq!(layout::identity(ring), identity);
    }
}

boot!(foreign);
boot!(formatted);
boot!(one_foreign_ring);

#[test]
fn foreign_rings_are_erased_and_stamped_and_the_rest_is_left_alone() {
    let chip = chip(0x5A);
    block_on(async {
        foreign::open(chip).await;
        let expected: Vec<Op> = REGIONS.into_iter().flat_map(stamping).collect();
        assert_eq!(ops(chip).await, expected);

        let reads = REGIONS.map(|(start, ..)| Op::Read(start, 8));
        formatted::open(chip).await;
        assert_eq!(ops(chip).await, reads);

        // The Baseline ring's id byte.
        chip.lock().await.bytes[0x45_0005] = 0;
        one_foreign_ring::open(chip).await;
        let mut expected = vec![reads[0].clone()];
        expected.extend(stamping(REGIONS[1]));
        expected.push(reads[2].clone());
        assert_eq!(ops(chip).await, expected);

        let bytes = &chip.lock().await.bytes;
        assert!(bytes[..STATS as usize].iter().all(|b| *b == 0x5A));
        assert!(bytes[0x49_0000..].iter().all(|b| *b == 0x5A));
    });
}

boot!(first_records);

#[test]
fn a_record_goes_to_the_ring_of_its_kind() {
    let chip = chip(0xFF);
    let deltas = [ProductDelta::new(3, 1)];
    let counters = [ProductCount::new(2, 512), ProductCount::new(3, 4010)];
    let records = [hourly(1, &deltas), baseline(2, &counters), event(3)];
    block_on(async {
        let rings = first_records::open(chip).await;
        ops(chip).await;
        for (record, (start, ..)) in records.iter().zip(REGIONS) {
            rings.push_record(record).await.unwrap();
            let writes: Vec<Op> = ops(chip)
                .await
                .into_iter()
                .filter(|op| !matches!(op, Op::Read(..)))
                .collect();
            let data = encoded(record);
            let whole = data.len() / 4 * 4;
            // The first page's open marker, the item's header, then the record.
            let page = start + SECTOR;
            assert!(matches!(writes[0], Op::Write(at, _) if at == page));
            assert!(matches!(writes[1], Op::Write(at, _) if at == page + 4));
            assert_eq!(writes[2], Op::Write(page + 12, data[..whole].to_vec()));
        }
        assert_eq!(first_records::rings::pushes(), [1, 1, 1]);
    });
}

boot!(before_the_move);
boot!(after_the_move);

#[test]
fn a_partition_copied_elsewhere_keeps_its_records() {
    const MOVED: u32 = 0x71_0000;
    let chip = chip(0x5A);
    block_on(async {
        let rings = before_the_move::open(chip).await;
        for n in 0..200 {
            rings.push_record(&event(n)).await.unwrap();
        }
        let old = STATS as usize..(STATS + layout::SIZE) as usize;
        chip.lock().await.bytes.copy_within(old, MOVED as usize);
        ops(chip).await;

        let moved = (MOVED, layout::SIZE);
        let rings = after_the_move::open_at(chip, moved).await.unwrap();
        let reads = REGIONS.map(|(start, ..)| Op::Read(start - STATS + MOVED, 8));
        assert_eq!(ops(chip).await, reads);
        let mut totals = Vec::new();
        assert!(rings.read_events(|v| totals.push(v.prefix().total)).await);
        assert_eq!(totals, (0..200).collect::<Vec<_>>());
        rings.push_record(&event(200)).await.unwrap();
        assert!(ops(chip).await.iter().all(|op| match op {
            Op::Read(at, _) | Op::Write(at, _) | Op::Erase(at, _) => *at >= MOVED,
        }));
    });
}

boot!(unusable);

#[test]
fn a_partition_that_cannot_hold_the_rings_is_never_touched() {
    let chip = chip(0x5A);
    block_on(async {
        for stats in [
            (STATS, layout::SIZE - SECTOR),
            (STATS + 4, layout::SIZE),
            (0x80_0000 - layout::SIZE + SECTOR, layout::SIZE),
        ] {
            assert!(unusable::open_at(chip, stats).await.is_none());
            assert!(unusable::health() == unusable::Health::Disabled);
        }
        assert_eq!(ops(chip).await, []);
    });
}

boot!(filled);
boot!(rebooted);

/// Enough records to recycle pages in every ring, then a reboot that reads
/// them back.
///
/// The digests cover every flash operation and the resulting partition. They
/// may only change with `sequential-storage` itself; any other change means the
/// board would write its history differently.
#[test]
fn full_rings_recycle_their_oldest_page() {
    let chip = chip(0x00);
    let deltas = [ProductDelta::new(2, 1), ProductDelta::new(3, 2)];
    let counters: Vec<_> = (1..=20).map(|c| ProductCount::new(c, 1000)).collect();
    let pushed: Vec<Record<'_>> = (0..12_000)
        .flat_map(|n| {
            [
                Some(hourly(n, &deltas)),
                (n < 1_500).then(|| baseline(n, &counters)),
                Some(event(n)),
            ]
        })
        .flatten()
        .collect();
    block_on(async {
        let rings = filled::open(chip).await;
        for record in &pushed {
            rings.push_record(record).await.unwrap();
        }
        assert_eq!(filled::rings::pushes(), [12_000, 1_500, 12_000]);
        assert!(filled::rings::push_errors().iter().all(|n| *n == 0));

        // Past the opening, an erase is a page recycled, never an identity.
        let log = ops(chip).await;
        let opening: usize = REGIONS.into_iter().map(|r| stamping(r).len()).sum();
        let mut recycled = [0; 3];
        for op in &log[opening..] {
            if let Op::Erase(from, to) = op {
                assert_eq!(to - from, SECTOR);
                let ring = REGIONS
                    .iter()
                    .position(|(start, end, _)| *from > *start && *to <= *end);
                recycled[ring.unwrap()] += 1;
            }
        }
        assert_eq!(recycled, [20, 16, 40]);
        let image = digest(chip.lock().await.bytes[STATS as usize..STATS_END as usize].to_vec());
        assert_eq!(
            (log.len(), digest_ops(&log), image),
            (65_370, 0xfb5d_2a89_c790_ac43, 0xaf05_e9e7_97aa_17d1)
        );

        let rings = rebooted::open(chip).await;
        let mut read = Vec::new();
        let replay = rings
            .replay(|ring, view| read.push((ring, view.prefix().total)))
            .await;
        assert_eq!((replay.items as usize, replay.corrupt), (read.len(), 0));
        // Baselines first, and each ring from its oldest record to its newest.
        let count = |ring| read.iter().filter(|(r, _)| *r == ring).count();
        let mut expected = Vec::new();
        for ring in [Ring::Baseline, Ring::Hourly, Ring::Events] {
            let all: Vec<_> = pushed.iter().filter(|r| r.ring() == ring).collect();
            let lost = all.len() - count(ring);
            assert!(lost > 0);
            expected.extend(all[lost..].iter().map(|r| (ring, r.prefix().total)));
        }
        assert_eq!(read, expected);

        let (mut events, mut baselines) = (Vec::new(), Vec::new());
        assert!(rings.read_events(|v| events.push(v.prefix().total)).await);
        assert!(
            rings
                .read_baselines(|v| baselines.push(v.prefix().total))
                .await
        );
        let of = |ring| -> Vec<u32> {
            let of_ring = read.iter().filter(|(r, _)| *r == ring);
            of_ring.map(|(_, total)| *total).collect()
        };
        assert_eq!(events, of(Ring::Events));
        assert_eq!(baselines, of(Ring::Baseline));

        let log = ops(chip).await;
        assert!(log.iter().all(|op| matches!(op, Op::Read(..))));
        assert_eq!(
            (log.len(), digest_ops(&log)),
            (43_136, 0xaf57_758f_6a3d_e8b1)
        );
    });
}
