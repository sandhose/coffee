//! The committed requests are current, and leave out nothing the board can send.

use std::collections::BTreeSet;

use coffee_core::push::delivery::{BATCH_EVENTS, BATCH_SIGNALS};
use coffee_core::push::signal::{PushedStatus, SignalItem, SignalKind};
use coffee_core::push::snapshots::SnapshotItem;
use coffee_core::push::wire::{self, Key};
use coffee_core::push::{EventItem, Identity};
use coffee_core::record::{Flags, MAX_PRODUCTS};
use push_fixtures::{Case, Sent, corpus, dir, files};
use serde_json::Value;

#[test]
fn the_committed_fixtures_are_current() {
    for (name, contents) in files() {
        let path = dir().join(name);
        let committed = std::fs::read_to_string(&path).unwrap_or_default();
        let differs = committed
            .lines()
            .zip(contents.lines())
            .find(|(a, b)| a != b);
        assert!(
            committed == contents,
            "{} is out of date: run `cargo run -p push-fixtures`, then the backend's tests \
             (backend/README.md, \"Wire fixtures\")\nfirst difference: {differs:#?}",
            path.display()
        );
    }
}

#[test]
fn requests_are_named_once_and_framed() {
    let mut names = BTreeSet::new();
    for case in corpus() {
        assert!(names.insert(case.name.clone()), "{} twice", case.name);
        let (method, _, headers) = case.head_parts();
        let length = headers.get("content-length").map(|l| l.parse().unwrap());
        let expected = (method == "POST").then_some(case.body.len());
        assert_eq!(length, expected, "{}", case.name);
    }
}

fn batches() -> Vec<coffee_core::push::delivery::Batch> {
    let sent = corpus().into_iter().map(|case| case.sent);
    sent.filter_map(|sent| match sent {
        Sent::Batch(batch) => Some(*batch),
        _ => None,
    })
    .collect()
}

/// Whether some of `values` are present and others absent.
fn varies<T>(values: impl Iterator<Item = Option<T>>) -> bool {
    let seen: BTreeSet<bool> = values.map(|value| value.is_some()).collect();
    seen.len() == 2
}

#[test]
fn every_optional_field_is_sent_and_left_out() {
    let events: Vec<EventItem> = batches().iter().flat_map(|b| b.events.to_vec()).collect();
    // No `..` in these patterns: a new field needs a case in the corpus.
    let field = |of: fn(&EventItem) -> [bool; 7]| events.iter().map(of).collect::<Vec<_>>();
    let present = field(|event| {
        let EventItem {
            boot: _,
            flags: _,
            t: _,
            total: _,
            code: _,
            n: _,
            ml,
            strength,
            timing,
            recipe,
            at,
        } = event;
        [
            ml.is_some(),
            strength.is_some(),
            timing.and_then(|t| t.duration_secs()).is_some(),
            recipe.strength_byte().is_some(),
            recipe.second_byte().is_some(),
            recipe.target_ml().is_some(),
            at.is_some(),
        ]
    });
    for i in 0..7 {
        assert!(varies(present.iter().map(|p| p[i].then_some(()))), "{i}");
    }
    let exact: BTreeSet<_> = events.iter().filter_map(|e| Some(e.at?.1)).collect();
    assert_eq!(exact.len(), 2);

    let signals: Vec<SignalItem> = batches().iter().flat_map(|b| b.signals.to_vec()).collect();
    assert!(varies(signals.iter().map(
        |SignalItem {
             run: _,
             seq: _,
             boot: _,
             at,
             kind: _,
         }| *at
    )));

    let snapshots = corpus().into_iter().filter_map(|case| match case.sent {
        Sent::Snapshot(item) => Some((item, case.body)),
        _ => None,
    });
    let (care, at): (Vec<_>, Vec<_>) = snapshots
        .map(|(item, body)| {
            let SnapshotItem {
                prefix: _,
                counters: _,
                care,
                serial: _,
            } = *item;
            (care, body.contains("\"at\":").then_some(()))
        })
        .unzip();
    assert!(varies(care.into_iter()));
    assert!(varies(at.into_iter()));
}

#[test]
fn every_flag_of_an_event_is_sent() {
    let sent = batches()
        .iter()
        .flat_map(|b| b.events.to_vec())
        .fold(0, |flags, event| flags | event.flags);
    let expected = Flags::TIME_VALID.with(Flags::APPROX).with(Flags::PARTIAL);
    assert_eq!(sent, expected.bits());
}

#[test]
fn every_signal_is_sent() {
    let mut levels = BTreeSet::new();
    let mut statuses = BTreeSet::new();
    for signal in batches().iter().flat_map(|b| &b.signals) {
        match signal.kind {
            SignalKind::Alert { bit, on } => drop(levels.insert((bit, on))),
            SignalKind::Status(name) => drop(statuses.insert(name)),
        }
    }
    // `coffee_ready`, bit 13, is never reported.
    let bits = (0..64).filter(|bit| *bit != 13);
    assert_eq!(
        levels,
        bits.flat_map(|bit| [(bit, false), (bit, true)]).collect()
    );

    // A new status fails to compile here until it is listed.
    let listed = |status| match status {
        PushedStatus::Booting
        | PushedStatus::Away
        | PushedStatus::MachineOff
        | PushedStatus::Connected
        | PushedStatus::MachineAlert
        | PushedStatus::Descaling
        | PushedStatus::Cleaning
        | PushedStatus::Care => status.wire_name(),
    };
    let expected = [
        PushedStatus::Booting,
        PushedStatus::Away,
        PushedStatus::MachineOff,
        PushedStatus::Connected,
        PushedStatus::MachineAlert,
        PushedStatus::Descaling,
        PushedStatus::Cleaning,
        PushedStatus::Care,
    ];
    assert_eq!(statuses, expected.map(listed).into());
}

#[test]
fn the_largest_requests_are_full() {
    let corpus = corpus();
    let find = |name| &corpus.iter().find(|c| c.name == name).unwrap().sent;
    let Sent::Batch(batch) = find("largest") else {
        panic!("not a batch");
    };
    assert_eq!(batch.events.len(), BATCH_EVENTS);
    assert_eq!(batch.signals.len(), BATCH_SIGNALS);
    let ids: Vec<Identity> = batch.events.iter().map(EventItem::identity).collect();
    assert!((1..ids.len()).all(|i| !ids[..i].contains(&ids[i])));
    let Sent::Snapshot(item) = find("snapshot-largest") else {
        panic!("not a snapshot");
    };
    assert_eq!(item.counters.len(), MAX_PRODUCTS);
}

/// Holds the keys of each of `objects` to `table`: none missing, none unknown,
/// and every one in use.
fn check(what: &str, table: &[Key], objects: &[Vec<String>]) {
    let mut used = BTreeSet::new();
    for object in objects {
        for key in table.iter().filter(|key| !key.optional) {
            assert!(object.iter().any(|k| k == key.name), "{what} {object:?}");
        }
        used.extend(object.iter().map(String::as_str));
    }
    let listed: BTreeSet<&str> = table.iter().map(|key| key.name).collect();
    assert_eq!(used, listed, "{what}: sent, and listed in push::wire");
    for key in table.iter().filter(|key| key.optional) {
        let left_out = |object: &Vec<String>| !object.iter().any(|k| k == key.name);
        assert!(objects.iter().any(left_out), "{what}.{}", key.name);
    }
}

fn keys(object: &Value) -> Vec<String> {
    object.as_object().unwrap().keys().cloned().collect()
}

#[test]
fn the_keys_sent_are_the_ones_listed() {
    let corpus = corpus();
    let bodies = |wanted: fn(&Sent) -> bool| -> Vec<Value> {
        let cases = corpus.iter().filter(|case| wanted(&case.sent));
        cases
            .map(|case: &Case| serde_json::from_str(&case.body).unwrap())
            .collect()
    };
    let batches = bodies(|sent| matches!(sent, Sent::Batch(_)));
    let items = |list: &str| -> Vec<Vec<String>> {
        let lists = batches.iter().filter_map(|batch| batch[list].as_array());
        lists.flatten().map(keys).collect()
    };
    let all = |objects: &[Value]| objects.iter().map(keys).collect::<Vec<_>>();
    check("batch", wire::BATCH, &all(&batches));
    check("event", wire::EVENT, &items("events"));
    check("signal", wire::SIGNAL, &items("signals"));
    let snapshots = bodies(|sent| matches!(sent, Sent::Snapshot(_)));
    check("snapshot", wire::SNAPSHOT, &all(&snapshots));
    let readings = bodies(|sent| matches!(sent, Sent::Reading { .. }));
    check("reading", wire::READING, &all(&readings));
    let wear: Vec<_> = readings.iter().map(|r| keys(&r["wear"])).collect();
    check("wear", wire::WEAR, &wear);

    let heartbeats: Vec<Vec<String>> = corpus
        .iter()
        .filter(|case| matches!(case.sent, Sent::Heartbeat(_)))
        .map(|case| {
            let (_, query) = case.head_parts().1.split_once('?').unwrap();
            let parameters = query.split('&').map(|p| p.split_once('=').unwrap().0);
            parameters.map(str::to_owned).collect()
        })
        .collect();
    check("heartbeat", wire::HEARTBEAT, &heartbeats);
}
