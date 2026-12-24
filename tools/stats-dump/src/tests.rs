use super::*;
use coffee_core::record::{Baseline, BrewTiming, Event, ProductCount, ProductDelta, Stamp};

/// 2026-08-13T22:00Z, midnight in Paris, in unix minutes.
const MIDNIGHT: u32 = 29_777_640;

/// A `stats` partition with `baselines` and `events` pushed the way the
/// firmware does, recycling the oldest page when a ring is full.
fn partition(baselines: &[Vec<u8>], events: &[Vec<u8>]) -> Vec<u8> {
    let mut dump = vec![0xFF; 0x20_0000];
    for (ring, records) in [(Ring::Baseline, baselines), (Ring::Events, events)] {
        let Region { offset, size } = layout::region(ring);
        let identity = layout::identity(ring);
        dump[offset as usize..][..identity.len()].copy_from_slice(&identity);
        let len = size - SECTOR_SIZE;
        let mut queue = QueueStorage::new(
            Image(vec![0xFF; len as usize]),
            QueueConfig::new(0..len),
            Cache::new_uncached(),
        );
        for record in records {
            block_on(queue.push(record, true)).unwrap();
        }
        let (image, _) = queue.destroy();
        dump[(offset + SECTOR_SIZE) as usize..][..len as usize].copy_from_slice(&image.0);
    }
    dump
}

fn baseline(record: Baseline<'_>) -> Vec<u8> {
    let mut buf = [0u8; MAX_LEN];
    let len = record.encode(&mut buf).unwrap();
    buf[..len].to_vec()
}

fn event(record: Event) -> Vec<u8> {
    let mut buf = [0u8; MAX_LEN];
    let len = record.encode(&mut buf).unwrap();
    buf[..len].to_vec()
}

#[test]
fn records_come_out_as_json_lines() {
    let counters = [ProductCount::new(2, 512), ProductCount::new(3, 4010)];
    let dump = partition(
        &[
            baseline(Baseline::anchor(9, 10, 29_000, MIDNIGHT + 10)),
            baseline(
                Baseline::new(Stamp::Unix(MIDNIGHT), 17, 29_481, &counters)
                    .with_care([12, 0, 7, 0, 3714, 0])
                    .with_machine_serial(100),
            ),
        ],
        &[
            event(Event::new(Stamp::Uptime(4), 9, 29_482, ProductDelta::new(3, 1)).approx()),
            event(
                Event::new(
                    Stamp::Unix(MIDNIGHT + 600),
                    17,
                    29_483,
                    ProductDelta::new(2, 1),
                )
                .with_brew_detail(Some(45), Some(16))
                .with_timing(BrewTiming::new(42, Some(31))),
            ),
        ],
    );
    let (lines, report) = decode(&dump);
    assert_eq!(
        lines,
        [
            r#"{"ring":"baseline","local":"2026-08-14T00:10:00+02:00","boot":9,"flags":16,"t":10,"total":29000,"anchor":"2026-08-14T00:10:00+02:00"}"#,
            r#"{"ring":"baseline","local":"2026-08-14T00:00:00+02:00","boot":17,"flags":1,"t":29777640,"total":29481,"machine":100,"counters":{"2":512,"3":4010},"care":[12, 0, 7, 0, 3714, 0]}"#,
            r#"{"ring":"events","local":"2026-08-14T00:04:00+02:00","boot":9,"flags":8,"t":4,"total":29482,"approx":true,"code":3,"name":"Coffee","n":1}"#,
            r#"{"ring":"events","local":"2026-08-14T10:00:42+02:00","boot":17,"flags":1,"t":29778240,"total":29483,"approx":false,"code":2,"name":"Espresso","n":1,"ml":45,"strength":16,"dur":31}"#,
        ]
    );
    assert_eq!(
        report[0].as_ref().unwrap(),
        "baseline: 2 records, \"2026-08-14T00:00:00+02:00\" to \"2026-08-14T00:10:00+02:00\"; \
         1 with counters, \"2026-08-14T00:00:00+02:00\" to \"2026-08-14T00:00:00+02:00\""
    );
}

#[test]
fn a_ring_that_wrapped_reads_oldest_first() {
    let counters: Vec<_> = (1..=20).map(|c| ProductCount::new(c, 1000)).collect();
    let days = 1500;
    let records: Vec<_> = (0..days)
        .map(|day| {
            baseline(Baseline::new(
                Stamp::Unix(MIDNIGHT + day * 1440),
                1,
                day,
                &counters,
            ))
        })
        .collect();
    let read = read_ring(&partition(&records, &[]), Ring::Baseline).unwrap();
    assert!(read.error.is_none());
    assert!(read.items.len() > 800 && read.items.len() < days as usize);
    assert_eq!(read.items[..], records[records.len() - read.items.len()..]);
}

#[test]
fn a_dump_may_be_any_partition_size_that_holds_the_rings() {
    let counters = [ProductCount::new(2, 512)];
    let whole = partition(
        &[baseline(Baseline::new(
            Stamp::Unix(MIDNIGHT),
            1,
            9,
            &counters,
        ))],
        &[event(Event::new(
            Stamp::Unix(MIDNIGHT + 1),
            1,
            10,
            ProductDelta::new(2, 1),
        ))],
    );
    let (lines, report) = decode(&whole);
    assert_eq!(lines.len(), 2);
    assert!(report.iter().all(Result::is_ok));
    for size in [layout::SIZE, layout::SIZE + 0x3_0000] {
        assert_eq!(
            decode(&whole[..size as usize]),
            (lines.clone(), report.clone())
        );
    }
}

#[test]
fn a_dump_of_something_else_is_refused() {
    let (lines, report) = decode(&vec![0xFF; 0x20_0000]);
    assert!(lines.is_empty());
    assert!(
        report
            .iter()
            .all(|r| r.as_ref().unwrap_err().contains("no identity"))
    );
    assert!(
        decode(&[0; 100]).1[0]
            .as_ref()
            .unwrap_err()
            .contains("ends before")
    );
}
