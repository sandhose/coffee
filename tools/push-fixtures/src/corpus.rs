//! The situations, each driven through the record codec, the ring scan, the
//! dating, the delivery and the request writers.

use std::collections::BTreeMap;

use coffee_core::anchors::BootAnchors;
use coffee_core::brew::Brew;
use coffee_core::care::{Kind, Programme, Step};
use coffee_core::clock::Uptime;
use coffee_core::push::arena::{HEAD_LEN, REQUEST_LEN};
use coffee_core::push::delivery::{
    BATCH_EVENTS, BATCH_SIGNALS, Batch, Delivery, Result as Outcome, ScanOutcome,
};
use coffee_core::push::endpoint::Endpoint;
use coffee_core::push::heartbeat::Facts;
use coffee_core::push::http::{Request, write_head};
use coffee_core::push::json::{Ack, render_batch, render_reading, render_snapshot};
use coffee_core::push::readings::{Reading, ReadingQueue};
use coffee_core::push::report::Reporter;
use coffee_core::push::signal::{COFFEE_READY, PLEASE_WAIT, SignalItem, SignalKind};
use coffee_core::push::snapshots::{SnapshotDelivery, SnapshotItem};
use coffee_core::record::{
    Baseline, BrewTiming, CARE_CODE_BASE, CARE_KINDS, Event, MAX_LEN, MAX_PRODUCTS, ProductCount,
    ProductDelta, RecipeDetail, RecordView, STRENGTH_UNKNOWN, Stamp, VOLUME_UNKNOWN,
};
use coffee_core::status::SystemStatus;
use jura_protocol::stats::{Wear, product_name_ef562};

/// The device token of the backend's test configuration.
pub const TOKEN: &str = "test-device-token";

const URL: &str = "https://coffee-log.test";
const MACHINE: u16 = 4660;
/// The machine whose requests carry the largest values.
const LARGEST_MACHINE: u16 = u16::MAX;
/// A machine of which only one reading is sent.
const LOANER: u16 = 5;
const BOOT: u16 = 17;
const RUN: u32 = 0xdead_beef;
/// 2026-12-06T10:00Z, in unix minutes.
const T0: u32 = 29_942_520;
/// The last unix minute whose seconds the backend stores: its `at` has 32 bits.
const LAST_MINUTE: u32 = u32::MAX / 60 - 1;

/// What a request was built from.
#[derive(Debug, Clone)]
pub enum Sent {
    /// `GET /v1/cursor` for this machine.
    Cursor(u16),
    /// The same with the board's facts.
    Heartbeat(u16),
    /// `POST /v1/events`.
    Batch(Box<Batch>),
    /// `GET /v1/snapshots/cursor` for this machine.
    SnapshotCursor(u16),
    /// `POST /v1/snapshots`.
    Snapshot(Box<SnapshotItem>),
    /// `POST /v1/readings`.
    Reading {
        /// The run id.
        run: u32,
        /// The reading.
        reading: Reading,
        /// Its time in unix seconds.
        at: Option<i64>,
    },
}

/// One request.
#[derive(Debug, Clone)]
pub struct Case {
    /// Unique, and what the captured responses refer to.
    pub name: String,
    /// What it carries.
    pub sent: Sent,
    /// The request line and headers, as written to the connection.
    pub head: String,
    /// The body, empty for a `GET`.
    pub body: String,
}

impl Case {
    /// The method, the path with its query, and the headers by lowercase name.
    pub fn head_parts(&self) -> (&str, &str, BTreeMap<String, &str>) {
        let mut lines = self.head.split("\r\n");
        let mut request = lines.next().expect("a request line").split(' ');
        let method = request.next().expect("a method");
        let path = request.next().expect("a path");
        let headers = lines
            .take_while(|line| !line.is_empty())
            .map(|line| line.split_once(": ").expect("a header"))
            .map(|(name, value)| (name.to_ascii_lowercase(), value))
            .collect();
        (method, path, headers)
    }
}

/// Every request, in the order the board would send them.
pub fn corpus() -> Vec<Case> {
    let mut corpus = Corpus::default();
    corpus.start_up();
    corpus.watched_brews();
    corpus.counted_brews();
    corpus.uptime_brews();
    corpus.far_future();
    corpus.every_code();
    corpus.signals();
    corpus.snapshots();
    corpus.readings();
    corpus.largest();
    corpus.cursors("after");
    corpus.0
}

#[derive(Default)]
struct Corpus(Vec<Case>);

impl Corpus {
    fn push(&mut self, name: &str, sent: Sent, facts: Option<Facts<'_>>) {
        let endpoint = Endpoint::parse(URL).expect("a valid URL");
        let mut buf = vec![0u8; REQUEST_LEN];
        let (head, body) = buf.split_at_mut(HEAD_LEN);
        let mut content_length = 0;
        let request = match &sent {
            Sent::Cursor(machine) => Request::Cursor { machine: *machine },
            Sent::Heartbeat(machine) => Request::Heartbeat {
                machine: *machine,
                facts: facts.expect("a heartbeat has facts"),
            },
            Sent::Batch(batch) => {
                content_length = render_batch(body, batch.machine, &batch.events, &batch.signals)
                    .expect("a batch fits the request region");
                Request::Events { content_length }
            }
            Sent::SnapshotCursor(machine) => Request::SnapshotCursor { machine: *machine },
            Sent::Snapshot(item) => {
                let at = anchors().unix(&item.prefix);
                let machine = item.serial.expect("the corpus names the machine");
                content_length =
                    render_snapshot(body, machine, item, at).expect("a snapshot fits its region");
                Request::Snapshot { content_length }
            }
            Sent::Reading { run, reading, at } => {
                content_length =
                    render_reading(body, *run, reading, *at).expect("a reading fits its region");
                Request::Reading { content_length }
            }
        };
        let head_len = write_head(head, &endpoint, request, TOKEN).expect("the head fits");
        let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).expect("requests are ASCII");
        self.0.push(Case {
            name: name.to_owned(),
            head: text(&head[..head_len]),
            body: text(&body[..content_length]),
            sent,
        });
    }

    /// Drains a ring holding `records`, and `signals`, as one board would: one
    /// request, or several named `<name>-1`, `<name>-2` and so on.
    fn drain(
        &mut self,
        name: &str,
        machine: Option<u16>,
        records: &[Event],
        mut signals: &[SignalItem],
    ) {
        let mut delivery = Delivery::new();
        while let Some(machine) = delivery.cursor_needed(machine.into_iter()) {
            delivery.cursor_read(machine, Ok(None), Uptime::ZERO, 0);
        }
        let mut batches = Vec::new();
        loop {
            let mut outcome = ScanOutcome::default();
            let scanned = match delivery.scan(&mut outcome) {
                Some(mut scan) => {
                    for record in records {
                        let mut buf = [0u8; MAX_LEN];
                        let len = record.encode(&mut buf).expect("a valid record");
                        scan.offer(RecordView::decode(&buf[..len]).expect("a valid record"));
                    }
                    true
                }
                None => false,
            };
            for candidate in &mut outcome.candidates {
                candidate.date(&anchors());
            }
            let batch = delivery.prepare(
                scanned.then_some(&outcome),
                |_| machine,
                signals.iter().copied(),
                machine,
            );
            if batch.is_empty() {
                break;
            }
            delivery.settle(&batch, Ok(Ack::default()), Uptime::ZERO, 0);
            signals = &signals[batch.signals.len()..];
            batches.push(batch);
        }
        assert!(!batches.is_empty(), "{name} sends nothing");
        let several = batches.len() > 1;
        for (i, batch) in batches.into_iter().enumerate() {
            let name = if several {
                format!("{name}-{}", i + 1)
            } else {
                name.to_owned()
            };
            self.push(&name, Sent::Batch(Box::new(batch)), None);
        }
    }

    fn events(&mut self, name: &str, records: &[Event]) {
        self.drain(name, Some(MACHINE), records, &[]);
    }

    fn cursors(&mut self, when: &str) {
        self.push(&format!("cursor-{when}"), Sent::Cursor(MACHINE), None);
        self.push(
            &format!("snapshot-cursor-{when}"),
            Sent::SnapshotCursor(MACHINE),
            None,
        );
    }

    /// The first requests of a boot: nothing is known of the machine or the
    /// time yet.
    fn start_up(&mut self) {
        let mut reporter = Reporter::<1>::new();
        reporter.status(Uptime::ZERO, SystemStatus::Booting, Programme::Idle);
        let booting = reporter.queue().iter().map(|s| s.item(RUN, BOOT, |_| None));
        self.drain(
            "signal-booting-undated",
            None,
            &[],
            &booting.collect::<Vec<_>>(),
        );
        self.cursors("empty");
        let facts = Facts {
            run: RUN,
            boot: BOOT,
            up: 86_400,
            heap: 27_648,
            heap_min: 13_312,
            stack_min: 24_576,
            rssi: Some(-61),
            fw: "35a47aa7-dirty",
        };
        self.push("heartbeat", Sent::Heartbeat(MACHINE), Some(facts));
        let facts = Facts {
            rssi: None,
            run: RUN + 1,
            ..facts
        };
        self.push("heartbeat-no-rssi", Sent::Heartbeat(MACHINE), Some(facts));
        let facts = Facts {
            run: u32::MAX,
            boot: u16::MAX,
            up: u32::MAX,
            heap: u32::MAX,
            heap_min: u32::MAX,
            stack_min: u32::MAX,
            rssi: Some(-128),
            fw: &"f".repeat(100),
        };
        self.push(
            "heartbeat-largest",
            Sent::Heartbeat(LARGEST_MACHINE),
            Some(facts),
        );
    }

    fn watched_brews(&mut self) {
        let watched = |i: u32, code: u8| {
            brew(i, code)
                .with_brew_detail(Some(115), Some(16))
                .with_timing(BrewTiming::new(42, Some(31)))
        };
        let recipe = RecipeDetail::new(16, 100).with_second_byte(16);
        self.events("brew", &[watched(0, 0x03).with_recipe(recipe)]);
        self.events("brew-without-recipe", &[watched(1, 0x03)]);
        self.events(
            "brew-partial",
            &[watched(2, 0x03).with_recipe(recipe).partial()],
        );
        self.events(
            "brew-end-not-seen",
            &[watched(3, 0x02).with_recipe(recipe).approx()],
        );
        self.events(
            "brew-duration-unknown",
            &[watched(4, 0x03).with_timing(BrewTiming::new(0, None))],
        );
        self.events(
            "brew-without-strength",
            &[watched(5, 0x0d)
                .with_brew_detail(Some(220), None)
                .with_recipe(RecipeDetail::new(STRENGTH_UNKNOWN, 220))],
        );
        self.events(
            "brew-without-volume",
            &[watched(6, 0x03)
                .with_brew_detail(None, Some(8))
                .with_recipe(RecipeDetail::new(8, VOLUME_UNKNOWN))],
        );
        self.events(
            "brew-knob-turned",
            &[watched(9, 0x03).with_recipe(RecipeDetail::new(3, 100).with_second_byte(5))],
        );
        self.events(
            "brew-double",
            &[
                watched(7, 0x13)
                    .with_brew_detail(Some(200), None)
                    .with_recipe(RecipeDetail::new(0x80, 100).with_second_byte(0x80)),
                watched(8, 0x30)
                    .with_brew_detail(Some(90), Some(32))
                    .with_recipe(RecipeDetail::new(16, 45)),
            ],
        );
    }

    /// Brews known only from the machine's counters.
    fn counted_brews(&mut self) {
        self.events("brew-counted", &[brew(20, 0x03), brew(21, 0x02).approx()]);
        let mut several = brew(22, 0x03).approx();
        several.entry.delta = 3;
        self.events("brew-several", &[several]);
    }

    /// Records stamped before the clock was set.
    fn uptime_brews(&mut self) {
        let uptime = |boot, minutes, total| {
            Event::new(
                Stamp::Uptime(minutes),
                boot,
                total,
                ProductDelta::new(0x03, 1),
            )
        };
        let timing = BrewTiming::new(12, Some(29));
        self.events(
            "brew-uptime-undated",
            &[
                uptime(1, 4, 10_300),
                uptime(1, 5, 10_301).with_timing(timing),
            ],
        );
        self.events(
            "brew-uptime-anchored",
            &[
                uptime(BOOT, 4, 10_302),
                uptime(BOOT, 5, 10_303).with_timing(timing),
            ],
        );
        self.events(
            "brew-zeroes",
            &[uptime(0, 0, 0)
                .with_brew_detail(Some(0), Some(0))
                .with_timing(BrewTiming::new(0, Some(0)))
                .with_recipe(RecipeDetail::new(0, 0).with_second_byte(0))],
        );
    }

    /// A record whose stamp is past what the backend can store as a time.
    fn far_future(&mut self) {
        let stamp = Stamp::Unix(u32::MAX);
        let record = Event::new(stamp, BOOT, 10_304, ProductDelta::new(0x03, 1));
        self.events(
            "brew-far-future",
            &[record.with_timing(BrewTiming::new(12, Some(29)))],
        );
        self.snapshot(
            "snapshot-far-future",
            Baseline::new(stamp, BOOT, 10_304, &[ProductCount::new(3, 4040)])
                .with_machine_serial(MACHINE),
        );
    }

    fn every_code(&mut self) {
        let named = (1..CARE_CODE_BASE).filter(|code| product_name_ef562(*code).is_some());
        // The last product code there is, which the machine has no name for.
        let products = named.chain([CARE_CODE_BASE - 1]);
        let brews: Vec<Event> = (100..)
            .zip(products)
            .map(|(i, code)| brew(i, code))
            .collect();
        self.events("products", &brews);
        let programmes = CARE_CODE_BASE..CARE_CODE_BASE + CARE_KINDS as u8;
        let care: Vec<Event> = (200..)
            .zip(programmes)
            .map(|(i, code)| brew(i, code))
            .collect();
        self.events("care", &care);
    }

    /// Every alert going on and off, then every status.
    fn signals(&mut self) {
        let mut reporter = Reporter::<256>::new();
        // Takes `RUN`'s first sequence number, sent by `start_up`.
        reporter.status(Uptime::ZERO, SystemStatus::Booting, Programme::Idle);
        reporter.settle_through(0);

        reporter.alerts(Uptime::from_secs(5), u64::MAX);
        self.signal_batches("alerts-on", &mut reporter);
        reporter.alerts(Uptime::from_secs(65), COFFEE_READY);
        self.signal_batches("alerts-off", &mut reporter);

        let running = |kind| Programme::Running {
            since: Uptime::ZERO,
            kind,
            step: Step::Solution,
        };
        let mut now = 100;
        let mut hold = |reporter: &mut Reporter<256>, status, programme| {
            for _ in 0..3 {
                reporter.status(Uptime::from_secs(now), status, programme);
                now += 60;
            }
        };
        hold(&mut reporter, SystemStatus::NoDongle, Programme::Idle);
        hold(&mut reporter, SystemStatus::Connected, Programme::Idle);
        hold(&mut reporter, SystemStatus::MachineAlert, Programme::Idle);
        for kind in [Kind::Unknown, Kind::Descaling, Kind::Cleaning] {
            hold(&mut reporter, SystemStatus::Connected, running(kind));
        }
        reporter.session_ended(Brew::Idle, Programme::Idle);
        reporter.alerts(Uptime::from_secs(2000), PLEASE_WAIT);
        reporter.session_ended(Brew::Idle, Programme::Idle);
        hold(&mut reporter, SystemStatus::Scanning, Programme::Idle);
        self.signal_batches("statuses", &mut reporter);
    }

    fn signal_batches(&mut self, name: &str, reporter: &mut Reporter<256>) {
        let unix_at = |at: Uptime| Some(i64::from(T0) * 60 + at.as_secs() as i64);
        let items: Vec<SignalItem> = reporter
            .queue()
            .iter()
            .map(|s| s.item(RUN, BOOT, unix_at))
            .collect();
        self.drain(name, Some(MACHINE), &[], &items);
        reporter.settle_through(u32::MAX);
    }

    fn snapshot(&mut self, name: &str, baseline: Baseline<'_>) {
        let mut delivery = SnapshotDelivery::new();
        let machine = baseline.machine_serial;
        while let Some(machine) = delivery.cursor_needed(machine.into_iter()) {
            delivery.cursor_read(machine, Ok(None), Uptime::ZERO, 0);
        }
        let mut buf = [0u8; MAX_LEN];
        let len = baseline.encode(&mut buf).expect("a valid record");
        let mut item = SnapshotItem::new();
        let mut scan = delivery.scan(&mut item).expect("the position is known");
        scan.offer(RecordView::decode(&buf[..len]).expect("a valid record"));
        assert!(!item.is_empty(), "{name} sends nothing");
        self.push(name, Sent::Snapshot(Box::new(item)), None);
    }

    fn snapshots(&mut self) {
        let day = |i: u32, total, counters| {
            Baseline::new(Stamp::Unix(T0 + i * 1440), BOOT, total, counters)
                .with_machine_serial(MACHINE)
        };
        let counters = [ProductCount::new(3, 4010), ProductCount::new(2, 512)];
        self.snapshot(
            "snapshot",
            day(0, 10_234, &counters).with_care([12, 0, 7, 0, 3931, 0]),
        );
        let counters = [ProductCount::new(3, 4030), ProductCount::new(2, 530)];
        self.snapshot("snapshot-without-care", day(1, 10_272, &counters));
        let uptime = |boot, minutes| {
            Baseline::new(Stamp::Uptime(minutes), boot, 10_272, &counters)
                .boot(1)
                .with_machine_serial(MACHINE)
        };
        self.snapshot("snapshot-uptime-undated", uptime(1, 0));
        self.snapshot("snapshot-uptime-anchored", uptime(BOOT, 1).epoch_break());
    }

    /// The service percentages after the programmes of [`Corpus::every_code`],
    /// read every 100 minutes.
    fn readings(&mut self) {
        let wear = |cleaning, descaling| Wear {
            cleaning: Some(cleaning),
            filter_change: None,
            descaling: Some(descaling),
        };
        let mut queue = ReadingQueue::<8>::new();
        let read = [
            (10_440, wear(0, 0)),
            (10_458, wear(10, 0)),
            (10_460, wear(10, 0)),
            (10_476, wear(20, 10)),
        ];
        for (i, (total, wear)) in (3..).zip(read) {
            queue.observe(Uptime::from_secs(i * 6000), MACHINE, total, wear);
        }
        let mut number = 0;
        while let Some(reading) = queue.due(Uptime::from_secs(40_000)) {
            number += 1;
            let at = i64::from(T0) * 60 + reading.at.as_secs() as i64;
            let sent = Sent::Reading {
                run: RUN,
                reading,
                at: Some(at),
            };
            self.push(&format!("reading-{number}"), sent, None);
            queue.settle(reading.seq, Outcome::Ok, Uptime::from_secs(40_000), 0);
        }
        // Another machine, with a filter, before the clock was set.
        let filter = Wear {
            cleaning: None,
            filter_change: Some(7),
            descaling: None,
        };
        queue.observe(Uptime::from_secs(90), LOANER, 310, filter);
        let sent = Sent::Reading {
            run: RUN + 1,
            reading: queue.due(Uptime::from_secs(90)).expect("a new machine"),
            at: None,
        };
        self.push("reading-undated", sent, None);
    }

    /// The longest requests whose values the backend's integer ranges hold.
    fn largest(&mut self) {
        // An uptime stamp is the one that can have ten digits and still be
        // dated within 32 bits.
        let events: Vec<Event> = (0..BATCH_EVENTS as u32)
            .map(|i| {
                Event::new(
                    Stamp::Uptime(u32::MAX - i),
                    LARGEST_BOOT,
                    u32::MAX - i,
                    ProductDelta::new(u8::MAX, u8::MAX),
                )
                .with_brew_detail(Some(VOLUME_UNKNOWN - 1), Some(STRENGTH_UNKNOWN - 1))
                .with_timing(BrewTiming::new(59, Some(u16::MAX - 1)))
                .with_recipe(
                    RecipeDetail::new(STRENGTH_UNKNOWN - 1, VOLUME_UNKNOWN - 1)
                        .with_second_byte(STRENGTH_UNKNOWN - 1),
                )
                .approx()
                .partial()
            })
            .collect();
        let signals: Vec<SignalItem> = (0..BATCH_SIGNALS as u32)
            .map(|i| SignalItem {
                run: u32::MAX,
                seq: u32::MAX - 3 + i,
                boot: u16::MAX,
                at: Some(i64::from(u32::MAX)),
                kind: SignalKind::Status("machine_alert"),
            })
            .collect();
        self.drain("largest", Some(LARGEST_MACHINE), &events, &signals);

        let counters: Vec<ProductCount> = (0..MAX_PRODUCTS as u8)
            .map(|i| ProductCount::new(CARE_CODE_BASE - 1 - i, u32::MAX))
            .collect();
        self.snapshot(
            "snapshot-largest",
            Baseline::new(Stamp::Uptime(u32::MAX), LARGEST_BOOT, u32::MAX, &counters)
                .with_care([u16::MAX; CARE_KINDS])
                .with_machine_serial(LARGEST_MACHINE),
        );
        let reading = Reading {
            seq: u32::MAX,
            at: Uptime::ZERO,
            machine: LARGEST_MACHINE,
            total: u32::MAX,
            wear: Wear {
                cleaning: Some(254),
                filter_change: Some(254),
                descaling: Some(254),
            },
        };
        let sent = Sent::Reading {
            run: u32::MAX,
            reading,
            at: Some(i64::from(u32::MAX)),
        };
        self.push("reading-largest", sent, None);
    }
}

const LARGEST_BOOT: u16 = u16::MAX;

/// The boots of the corpus whose uptime stamps can be dated.
fn anchors() -> BootAnchors {
    let mut anchors = BootAnchors::new();
    anchors.register(BOOT, 6, T0 - 60);
    anchors.register(LARGEST_BOOT, u32::MAX, LAST_MINUTE);
    anchors
}

/// A brew of its own minute and total.
fn brew(i: u32, code: u8) -> Event {
    Event::new(
        Stamp::Unix(T0 + i),
        BOOT,
        10_234 + i,
        ProductDelta::new(code, 1),
    )
}
