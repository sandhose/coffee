//! Pins the delivery order of the firmware's fan-out, `firmware/src/observe.rs`.
//!
//! The firmware crate cannot run host tests, so its file is compiled here
//! against consumers that record who was called.

use std::cell::RefCell;

use coffee_core::record::{
    Event, HourlyDelta, MAX_LEN, ProductDelta, Record, RecordView, Ring, Stamp,
};
use coffee_core::status::SystemStatus;
use jura_protocol::progress::{BrewProgress, Payload, encode};
use jura_protocol::stats::Wear;

#[path = "../../firmware/src/observe.rs"]
mod observe;

thread_local! {
    static CALLS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn record(call: String) {
    CALLS.with_borrow_mut(|calls| calls.push(call));
}

/// Everything recorded since the last call.
fn calls() -> Vec<String> {
    CALLS.take()
}

mod machine {
    pub fn set_connected(connected: bool) {
        super::record(format!("machine connected={connected}"));
    }

    pub fn publish_alerts(mask: u64) {
        super::record(format!("machine alerts {mask:#x}"));
    }

    /// Knows its machine from a cleaning percentage of 10 on.
    pub fn publish_wear(wear: super::Wear) -> Option<(u16, u32)> {
        super::record(format!("machine wear {:?}", wear.cleaning));
        (wear.cleaning >= Some(10)).then_some((100, 7))
    }
}

mod status {
    pub fn set(status: super::SystemStatus) {
        super::record(format!("status {status:?}"));
    }
}

mod push {
    pub fn observe_status(status: super::SystemStatus) {
        super::record(format!("push status {status:?}"));
    }

    pub fn observe_session_end() {
        super::record("push session end".into());
    }

    pub fn observe_alerts(mask: u64) {
        super::record(format!("push alerts {mask:#x}"));
    }

    pub fn observe_wear(machine: u16, total: u32, wear: super::Wear) {
        super::record(format!("push wear {machine} {total} {:?}", wear.cleaning));
    }

    pub fn observe_replayed(ring: super::Ring, view: super::RecordView<'_>) {
        let total = view.prefix().total;
        super::record(format!("push replayed {ring:?} {total}"));
    }

    pub fn observe_written(record: &super::Record<'_>) {
        let (ring, total) = (record.ring(), record.prefix().total);
        super::record(format!("push written {ring:?} {total}"));
    }
}

mod brew {
    use super::BrewProgress;

    pub fn observe(mask: u64, progress: Option<&BrewProgress>) {
        let product = progress.map(|p| p.product);
        super::record(format!("brew {mask:#x} {product:?}"));
    }

    pub fn observe_settling(progress: &BrewProgress) {
        super::record(format!("brew settling {}", progress.product));
    }

    pub fn reset() {
        super::record("brew reset".into());
    }
}

mod care {
    use super::BrewProgress;

    pub fn observe(mask: u64, progress: Option<&BrewProgress>) {
        let product = progress.map(|p| p.product);
        super::record(format!("care {mask:#x} {product:?}"));
    }

    pub fn reset() {
        super::record("care reset".into());
    }
}

fn finished(product: u8) -> BrewProgress {
    BrewProgress::parse(&encode(&Payload::finished(product))).unwrap()
}

#[test]
fn a_status_reaches_the_level_then_the_push() {
    observe::status(SystemStatus::Scanning);
    assert_eq!(calls(), ["status Scanning", "push status Scanning"]);
}

#[test]
fn a_new_session_only_raises_the_connected_flag() {
    observe::connected();
    assert_eq!(calls(), ["machine connected=true"]);
}

#[test]
fn a_session_end_is_judged_before_the_trackers_forget() {
    observe::disconnected();
    assert_eq!(
        calls(),
        [
            "machine connected=false",
            "push session end",
            "brew reset",
            "care reset",
        ]
    );
}

#[test]
fn alerts_reach_the_snapshot_then_the_push_and_no_tracker() {
    observe::alerts(0x2000);
    assert_eq!(calls(), ["machine alerts 0x2000", "push alerts 0x2000"]);
}

#[test]
fn a_sample_reaches_the_brew_tracker_then_the_care_tracker() {
    observe::sample(0x2000, Some(&finished(3)));
    assert_eq!(calls(), ["brew 0x2000 Some(3)", "care 0x2000 Some(3)"]);

    observe::sample(0x2000, None);
    assert_eq!(calls(), ["brew 0x2000 None", "care 0x2000 None"]);
}

#[test]
fn a_settling_payload_reaches_the_brew_tracker_alone() {
    observe::settling(&finished(3));
    assert_eq!(calls(), ["brew settling 3"]);
}

#[test]
fn a_synthetic_poll_reaches_neither_the_push_nor_the_care_tracker() {
    observe::synthetic(0x2000, &finished(3));
    assert_eq!(calls(), ["machine alerts 0x2000", "brew 0x2000 Some(3)"]);
}

#[test]
fn wear_reaches_the_push_once_its_machine_is_known() {
    let wear = |cleaning| Wear {
        cleaning: Some(cleaning),
        filter_change: None,
        descaling: None,
    };
    observe::wear(wear(0));
    assert_eq!(calls(), ["machine wear Some(0)"]);
    observe::wear(wear(10));
    assert_eq!(
        calls(),
        ["machine wear Some(10)", "push wear 100 7 Some(10)"]
    );
}

#[test]
fn a_replayed_record_reaches_the_push_with_its_ring() {
    let mut buf = [0; MAX_LEN];
    let len = HourlyDelta::new(Stamp::Unix(29_000_000), 1, 7, &[])
        .encode(&mut buf)
        .unwrap();
    let view = RecordView::decode(&buf[..len]).unwrap();
    observe::record_replayed(Ring::Hourly, view);
    observe::record_replayed(Ring::Events, view);
    assert_eq!(
        calls(),
        ["push replayed Hourly 7", "push replayed Events 7"]
    );
}

#[test]
fn a_written_record_reaches_the_push() {
    let event = Event::new(Stamp::Unix(29_000_000), 1, 8, ProductDelta::new(2, 1));
    observe::record_written(&Record::Event(event));
    assert_eq!(calls(), ["push written Events 8"]);
}
