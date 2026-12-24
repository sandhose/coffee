//! The Worker's answers to the requests, as `backend/test/firmware.test.ts`
//! captured them, through the firmware's response parser and delivery state.
//!
//! The runtime frames a response after the Worker returns it, so the framing
//! here is written by the test.

use std::collections::BTreeMap;

use coffee_core::clock::Uptime;
use coffee_core::push::delivery::{
    BACKOFF_BASE_SECS, BATCH_EVENTS, Batch, Delivery, REFUSED_SECS, Result, ScanOutcome,
};
use coffee_core::push::heartbeat::Heartbeat;
use coffee_core::push::http::ResponseParser;
use coffee_core::push::json::{
    Item, Refusal, parse_ack, parse_cursor, parse_refusal, parse_snapshot_cursor,
};
use coffee_core::push::readings::{Reading, ReadingQueue};
use coffee_core::push::snapshots::{SnapshotDelivery, SnapshotId};
use coffee_core::push::{EventItem, Identity};
use coffee_core::record::RecipeDetail;
use push_fixtures::{Case, Sent, corpus, dir};
use serde::Deserialize;

const NOW: Uptime = Uptime::from_secs(100);

#[derive(Deserialize)]
struct Response {
    request: String,
    situation: String,
    status: u16,
    headers: BTreeMap<String, String>,
    body: String,
}

/// A captured answer, with the request that drew it.
struct Exchange {
    case: Case,
    response: Response,
}

impl Exchange {
    fn name(&self) -> String {
        format!("{} ({})", self.case.name, self.response.situation)
    }

    /// Whether the request got through, the first time or again.
    fn accepted(&self) -> bool {
        matches!(self.response.situation.as_str(), "first" | "replay")
    }
}

fn exchanges() -> Vec<Exchange> {
    let path = dir().join("responses.jsonl");
    let text = std::fs::read_to_string(path).unwrap();
    let corpus = corpus();
    text.lines()
        .map(|line| {
            let response: Response = serde_json::from_str(line).unwrap();
            let case = corpus.iter().find(|case| case.name == response.request);
            let case = case.unwrap_or_else(|| panic!("no request named {}", response.request));
            Exchange {
                case: case.clone(),
                response,
            }
        })
        .collect()
}

/// The answer as the firmware reads it, however the connection splits it.
fn parse(response: &Response) -> ResponseParser {
    let mut head = format!("HTTP/1.1 {} Status\r\n", response.status);
    for (name, value) in &response.headers {
        head += &format!("{name}: {value}\r\n");
    }
    let (body, len) = (&response.body, response.body.len());
    let framed = [
        format!("{head}Content-Length: {len}\r\n\r\n{body}"),
        format!("{head}Transfer-Encoding: chunked\r\n\r\n{len:x}\r\n{body}\r\n0\r\n\r\n"),
    ];
    let mut parsers = framed.iter().flat_map(|raw| {
        [1, 7, raw.len()].map(|step| {
            let mut parser = ResponseParser::new();
            for bytes in raw.as_bytes().chunks(step) {
                assert_eq!(parser.feed(bytes), Ok(bytes.len()));
            }
            assert!(parser.is_done() && parser.reusable());
            assert_eq!(parser.status(), response.status);
            assert_eq!(parser.body(), response.body.as_bytes());
            parser
        })
    });
    parsers.next().unwrap()
}

/// The records past the position of `delivery` in a ring holding `events`.
fn pending(delivery: &Delivery, events: &[EventItem]) -> u32 {
    let mut outcome = ScanOutcome::default();
    let mut scan = delivery.scan(&mut outcome).unwrap();
    for event in events {
        scan.offer_item(*event);
    }
    outcome.pending
}

/// A delivery that knows its position: nothing sent yet.
fn delivery(batch: &Batch) -> Delivery {
    let mut delivery = Delivery::new();
    let machine = batch.machine.unwrap_or(1);
    while let Some(machine) = delivery.cursor_needed([machine].into_iter()) {
        delivery.cursor_read(machine, Ok(None), NOW, 0);
    }
    delivery
}

#[test]
fn every_situation_was_captured() {
    let exchanges = exchanges();
    for situation in ["first", "replay"] {
        let captured = exchanges
            .iter()
            .filter(|e| e.response.situation == situation);
        let names: Vec<_> = captured.map(|e| e.case.name.clone()).collect();
        let sent: Vec<_> = corpus().into_iter().map(|case| case.name).collect();
        assert_eq!(names, sent, "{situation}");
    }
    for status in [400, 401, 404, 405, 413, 415, 500, 503] {
        assert!(
            exchanges.iter().any(|e| e.response.status == status),
            "{status}"
        );
    }
}

#[test]
fn an_accepted_batch_settles_with_its_counts_and_cursor() {
    for exchange in exchanges().iter().filter(|e| e.accepted()) {
        let Sent::Batch(batch) = &exchange.case.sent else {
            continue;
        };
        let name = exchange.name();
        let ack = parse_ack(parse(&exchange.response).body()).expect(&name);
        let items = (batch.events.len() + batch.signals.len()) as u32;
        let counts = match exchange.response.situation.as_str() {
            "first" => (items, 0),
            _ => (0, items),
        };
        assert_eq!((ack.inserted, ack.duplicates), counts, "{name}");
        if let Some(last) = batch.events.last() {
            assert_eq!(ack.cursor, Some(last.identity()), "{name}");
        }

        let mut delivery = delivery(batch);
        assert_eq!(pending(&delivery, &batch.events), batch.events.len() as u32);
        let settled = delivery.settle(batch, Ok(ack), NOW, 0);
        assert_eq!(settled.wait_secs, 0, "{name}");
        assert_eq!(settled.signals_through, batch.signals.last().map(|s| s.seq));
        assert_eq!(pending(&delivery, &batch.events), 0, "{name}");
    }
}

#[test]
fn cursors_read_as_the_last_record_accepted() {
    let exchanges = exchanges();
    let find = |name: &str| {
        let mut all = exchanges.iter();
        let found = all.find(|e| e.case.name == name && e.response.situation == "first");
        parse(&found.unwrap().response)
    };
    assert_eq!(parse_cursor(find("cursor-empty").body()), Some(None));
    let empty = find("snapshot-cursor-empty");
    assert_eq!(parse_snapshot_cursor(empty.body()), Some(None));

    let machine_of = |name: &str| {
        let case = corpus().into_iter().find(|case| case.name == name);
        match case.unwrap().sent {
            Sent::Cursor(machine) | Sent::SnapshotCursor(machine) => machine,
            _ => panic!("{name} is not a cursor read"),
        }
    };
    let (mut event, mut snapshot): (Option<Identity>, Option<SnapshotId>) = (None, None);
    for case in corpus() {
        match case.sent {
            Sent::Batch(b) if b.machine == Some(machine_of("cursor-after")) => {
                event = b.events.last().map(EventItem::identity).or(event);
            }
            Sent::Snapshot(s) if s.serial == Some(machine_of("snapshot-cursor-after")) => {
                snapshot = Some(s.id());
            }
            _ => {}
        }
    }
    assert!(event.is_some() && snapshot.is_some());
    assert_eq!(parse_cursor(find("cursor-after").body()), Some(event));
    let after = find("snapshot-cursor-after");
    assert_eq!(parse_snapshot_cursor(after.body()), Some(snapshot));
}

#[test]
fn an_accepted_snapshot_is_stepped_past() {
    for exchange in exchanges().iter().filter(|e| e.accepted()) {
        let Sent::Snapshot(item) = &exchange.case.sent else {
            continue;
        };
        let parser = parse(&exchange.response);
        assert_eq!(Result::of_status(parser.status()), Result::Ok);
        let named = parse_snapshot_cursor(parser.body());
        assert_eq!(named, Some(Some(item.id())), "{}", exchange.name());
    }
}

/// A queue holding only `reading`, as the first of its boot.
fn reading_queue(reading: &Reading) -> ReadingQueue<1> {
    let mut queue = ReadingQueue::new();
    let Reading {
        at,
        machine,
        total,
        wear,
        ..
    } = *reading;
    assert!(queue.observe(at, machine, total, wear));
    queue
}

#[test]
fn an_accepted_reading_settles_with_its_counts() {
    for exchange in exchanges().iter().filter(|e| e.accepted()) {
        let Sent::Reading { reading, .. } = &exchange.case.sent else {
            continue;
        };
        let name = exchange.name();
        let parser = parse(&exchange.response);
        let ack = parse_ack(parser.body()).expect(&name);
        let wear = reading.wear;
        let values = [wear.cleaning, wear.filter_change, wear.descaling];
        let values = values.iter().flatten().count() as u32;
        let counts = match exchange.response.situation.as_str() {
            "first" => (values, 0),
            _ => (0, values),
        };
        assert_eq!((ack.inserted, ack.duplicates), counts, "{name}");
        let mut queue = reading_queue(reading);
        queue.settle(reading.seq, Result::of_status(parser.status()), NOW, 0);
        assert_eq!(queue.wait_secs(NOW), None, "{name}");
    }
}

/// What the firmware is to make of each refusal: only one that names the batch
/// itself may cost the batch.
fn expected(situation: &str) -> Result {
    match situation {
        "unknown-key" | "too-large" | "bad-event" | "bad-signal" | "unknown-event-key" => {
            Result::Dropped
        }
        "wrong-token" | "wrong-path" | "wrong-method" | "wrong-type" => Result::Refused,
        "database-down" | "no-secret" => Result::ServerError,
        other => panic!("no expectation for {other}"),
    }
}

#[test]
fn a_refusal_costs_the_batch_only_when_it_is_about_the_batch() {
    for exchange in exchanges().iter().filter(|e| !e.accepted()) {
        let name = exchange.name();
        let result = Result::of_status(parse(&exchange.response).status());
        assert_eq!(result, expected(&exchange.response.situation), "{name}");
        let waits = |secs: u32| match result {
            Result::Refused => secs == REFUSED_SECS,
            _ => (1..=BACKOFF_BASE_SECS).contains(&secs),
        };
        match &exchange.case.sent {
            Sent::Batch(batch) => {
                let mut delivery = delivery(batch);
                let kept = |delivery: &Delivery| pending(delivery, &batch.events);
                if result == Result::Dropped {
                    let refusal = parse_refusal(parse(&exchange.response).body());
                    let settled = delivery.refused(batch, refusal, NOW);
                    // Only an item refused alone is given up.
                    let left = if batch.len() == 1 {
                        0
                    } else {
                        batch.events.len()
                    };
                    assert_eq!(settled.wait_secs, 0, "{name}");
                    assert_eq!(kept(&delivery), left as u32, "{name}");
                } else {
                    let settled = delivery.settle(batch, Err(result), NOW, 0);
                    assert!(waits(settled.wait_secs), "{name}");
                    assert_eq!(kept(&delivery), batch.events.len() as u32, "{name}");
                }
            }
            Sent::Cursor(machine) => {
                let mut delivery = Delivery::new();
                assert!(waits(delivery.cursor_read(*machine, Err(result), NOW, 0)));
                assert_eq!(
                    delivery.cursor_needed([*machine].into_iter()),
                    Some(*machine)
                );
            }
            Sent::Heartbeat(machine) => {
                let mut heartbeat = Heartbeat::new();
                heartbeat.failed(result, NOW, 0);
                assert!(waits(heartbeat.due_in(*machine, NOW)), "{name}");
            }
            Sent::Snapshot(item) => {
                let mut delivery = SnapshotDelivery::new();
                delivery.settle(item.id(), result, NOW, 0);
                let wait = delivery.wait_secs(NOW).unwrap();
                assert!(if result == Result::Dropped {
                    wait == 0
                } else {
                    waits(wait)
                });
            }
            Sent::Reading { reading, .. } => {
                let mut queue = reading_queue(reading);
                queue.settle(reading.seq, result, NOW, 0);
                let wait = queue.wait_secs(NOW);
                assert!(
                    if result == Result::Dropped {
                        wait.is_none()
                    } else {
                        waits(wait.unwrap())
                    },
                    "{name}"
                );
            }
            Sent::SnapshotCursor(machine) => {
                let mut delivery = SnapshotDelivery::new();
                delivery.cursor_read(*machine, Err(result), NOW, 0);
                assert!(waits(delivery.wait_secs(NOW).unwrap()), "{name}");
            }
        }
    }
}

/// The answer to a refused batch of several items, by its situation.
fn refused(situation: &str) -> (Box<Batch>, String) {
    let mut all = exchanges().into_iter();
    let found = all.find(|e| e.response.situation == situation).unwrap();
    let Sent::Batch(batch) = found.case.sent else {
        panic!("{situation} is not about a batch");
    };
    (batch, found.response.body)
}

#[test]
fn a_refused_batch_goes_again_up_to_the_item_the_answer_names() {
    for (situation, item, sent_next) in [
        ("bad-event", Item::Event(3), (3, 0)),
        ("bad-signal", Item::Signal(1), (BATCH_EVENTS, 1)),
    ] {
        let (batch, body) = refused(situation);
        let refusal = parse_refusal(body.as_bytes());
        let expected = Refusal {
            item: Some(item),
            optional_key: false,
        };
        assert_eq!(refusal, expected, "{situation}");

        let mut delivery = delivery(&batch);
        let settled = delivery.refused(&batch, refusal, NOW);
        assert_eq!((settled.signals_through, settled.wait_secs), (None, 0));
        let mut outcome = ScanOutcome::default();
        let mut scan = delivery.scan(&mut outcome).unwrap();
        batch.events.iter().for_each(|e| scan.offer_item(*e));
        let signals = batch.signals.iter().copied();
        let next = delivery.prepare(Some(&outcome), |_| batch.machine, signals, batch.machine);
        assert_eq!((next.events.len(), next.signals.len()), sent_next);
    }
}

/// The answer of a backend that predates an optional key is the one to an
/// unknown key, with the other name.
#[test]
fn a_batch_goes_again_without_the_optional_keys_a_backend_does_not_know() {
    let (batch, body) = refused("unknown-event-key");
    assert!(!parse_refusal(body.as_bytes()).optional_key);
    for key in ["raw", "raw2", "target"] {
        let refusal = parse_refusal(body.replace("later", key).as_bytes());
        assert!(refusal.optional_key, "{key}");

        let mut delivery = delivery(&batch);
        delivery.refused(&batch, refusal, NOW);
        let mut outcome = ScanOutcome::default();
        let mut scan = delivery.scan(&mut outcome).unwrap();
        batch.events.iter().for_each(|e| scan.offer_item(*e));
        let next = delivery.prepare(
            Some(&outcome),
            |_| batch.machine,
            std::iter::empty(),
            batch.machine,
        );
        assert_eq!(next.events.len(), batch.events.len(), "{key}");
        assert!(next.events.iter().all(|e| e.recipe == RecipeDetail::NONE));
    }
}
