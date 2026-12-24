//! Replays the captures in `docs/captures/` through the trackers.
//!
//! Each BLE session was sampled about once a second. It is fed through the
//! same steps as the firmware's status poll, with the same trust window after
//! a connect. The expected tables are what the board would have recorded.

use std::path::PathBuf;

use coffee_core::brew::{self, Brew};
use coffee_core::care::{self, Programme};
use coffee_core::clock::Uptime;
use jura_protocol::progress::BrewProgress;
use jura_protocol::status::alert_mask;

/// `STATUS_TRUST_AFTER` in `firmware/src/ble/session/poll.rs`.
const TRUST_AFTER_MS: u64 = 10_000;

/// A silence this long between two records of a capture is a dropped link.
const LINK_GAP_MS: u64 = 3_000;

struct Record {
    /// Milliseconds since midnight of the capture's day.
    at: u64,
    char: String,
    decoded: Vec<u8>,
}

/// The value of a string field of a one-line JSON object. The captures' own
/// strings carry escapes only in `note`, which nothing here reads.
fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let start = line.find(&format!("\"{key}\": \""))? + key.len() + 5;
    let rest = &line[start..];
    Some(&rest[..rest.find('"')?])
}

fn millis(stamp: &str) -> u64 {
    let time = stamp.split_once('T').expect("an ISO timestamp").1;
    let part = |range: core::ops::Range<usize>| time[range].parse::<u64>().expect("digits");
    ((part(0..2) * 60 + part(3..5)) * 60 + part(6..8)) * 1000 + part(9..12)
}

fn capture(name: &str) -> Vec<Record> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../docs/captures")
        .join(name);
    let text = std::fs::read_to_string(&path).expect("the capture is in the repository");
    text.lines()
        .map(|line| {
            let hex = field(line, "decoded").unwrap_or_default();
            Record {
                at: millis(field(line, "t").expect("every record is stamped")),
                char: field(line, "char").expect("every record is named").into(),
                decoded: (0..hex.len() / 2)
                    .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).expect("hex"))
                    .collect(),
            }
        })
        .collect()
}

/// `HH:MM:SS` of a capture time.
fn clock(at: u64) -> String {
    let secs = at / 1000;
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

/// What the board would have logged for a capture: completed brews, aborted
/// ones, brews and programmes cut by a dropped link, and finished programmes.
///
/// With `cut`, the records between the two times of day are missing, as if the
/// link had dropped.
fn replay(name: &str, cut: Option<(u64, u64)>) -> Vec<String> {
    let mut brews = brew::Tracker::new();
    let mut programmes = care::Tracker::new();
    let mut log = Vec::new();
    let mut opened = None;
    let mut last = 0;
    let mut mask = None;

    for record in capture(name) {
        if cut.is_some_and(|(from, to)| (from..to).contains(&record.at)) {
            continue;
        }
        let dropped = record.char == "ABOUT" || record.at.saturating_sub(last) > LINK_GAP_MS;
        last = record.at;
        if dropped || opened.is_none() {
            opened = Some(record.at);
            mask = None;
            if brews.state().active() {
                log.push(format!("{} brew lost with the link", clock(record.at)));
            }
            if programmes.programme().running() {
                log.push(format!("{} programme lost with the link", clock(record.at)));
            }
            brews.link_lost();
            programmes.reset();
        }
        if record.decoded.len() != 20 {
            continue;
        }
        match record.char.as_str() {
            "STATUS" => mask = Some(alert_mask(&record.decoded)),
            "PROGRESS" => {
                let trusted = opened.is_some_and(|at| record.at - at >= TRUST_AFTER_MS);
                let now = Uptime::from_millis(record.at);
                let progress = BrewProgress::parse(&record.decoded);
                let was_brewing = brews.state().active();
                let was_running = programmes.programme().running();
                let settled = mask.filter(|_| trusted);
                let change = match settled {
                    Some(mask) => brews.observe(mask, progress.as_ref(), now),
                    None => progress.and_then(|p| brews.observe_settling(&p, now)),
                };
                match change {
                    Some(Brew::Done { .. }) => {
                        let e = brews.completed().expect("PROGRESS names the product");
                        log.push(format!(
                            "{} brew 0x{:02x} {} ml {}+{} half-beans {} s{}",
                            clock(record.at),
                            e.code,
                            e.volume_ml.unwrap_or(0),
                            e.strength.unwrap_or(0),
                            e.strength2.unwrap_or(0),
                            e.duration_secs.unwrap_or(0),
                            if e.partial { ", partial" } else { "" },
                        ));
                    }
                    Some(Brew::Idle) if was_brewing => {
                        log.push(format!("{} brew aborted", clock(record.at)));
                    }
                    _ => {}
                }
                let Some(mask) = settled else { continue };
                let programme = programmes.observe(mask, progress.as_ref(), now);
                if let Programme::Done { since, at, kind } = programme
                    && was_running
                {
                    log.push(format!(
                        "{} {} done after {} s",
                        clock(record.at),
                        kind.label(),
                        at.saturating_secs_since(since)
                    ));
                }
            }
            _ => {}
        }
    }
    if let Some(kept) = brews.interrupted() {
        log.push(format!(
            "kept 0x{:02x} {} ml from {}",
            kept.code,
            kept.volume_ml.unwrap_or(0),
            clock(kept.started.as_millis())
        ));
    }
    log
}

#[test]
fn captures_replay_to_the_brews_and_programmes_that_were_made() {
    let expected: [(&str, &[&str]); 6] = [
        (
            "bluefrog-20260809.jsonl",
            &[
                "19:53:56 brew 0x03 115 ml 8+0 half-beans 39 s",
                "19:56:12 brew 0x0d 120 ml 0+0 half-beans 30 s",
                "19:59:46 brew 0x30 90 ml 2+2 half-beans 70 s",
            ],
        ),
        (
            "bluefrog-probe-20260814.jsonl",
            &[
                "11:11:34 brew 0x03 100 ml 5+0 half-beans 33 s",
                "11:14:04 brew 0x12 30 ml 0+0 half-beans 22 s",
                "11:15:14 brew 0x13 120 ml 0+0 half-beans 38 s",
            ],
        ),
        ("bluefrog-clean-20260821-111629.jsonl", &[]),
        (
            "bluefrog-clean-20260821-114047.jsonl",
            &["11:49:44 care programme done after 516 s"],
        ),
        (
            "bluefrog-clean-20260921-113145.jsonl",
            &["11:55:54 descaling done after 1405 s"],
        ),
        (
            "bluefrog-care-20261013-110201.jsonl",
            &[
                "11:02:18 brew 0x03 130 ml 3+0 half-beans 1 s, partial",
                "11:03:27 brew 0x2f 175 ml 8+0 half-beans 50 s",
                "11:15:05 programme lost with the link",
                "11:24:03 programme lost with the link",
                "11:44:36 descaling done after 1218 s",
                "11:55:30 cleaning done after 630 s",
            ],
        ),
    ];
    for (name, log) in expected {
        assert_eq!(replay(name, None), log, "{name}");
    }
}

/// The 2026-08-09 coffee (19:53:17 to 19:53:56) with the link dropped in it.
#[test]
fn a_link_dropped_mid_pour_keeps_the_captured_brew() {
    let cut = |from: &str, to: &str| {
        let at = |time: &str| millis(&format!("2026-08-09T{time}.000"));
        let mut log = replay("bluefrog-20260809.jsonl", Some((at(from), at(to))));
        log.retain(|line| line.contains("0x03") || line.contains("lost"));
        log
    };
    assert_eq!(
        cut("19:53:30", "19:53:45"),
        [
            "19:53:45 brew lost with the link",
            "19:53:56 brew 0x03 115 ml 8+0 half-beans 39 s",
        ],
        "back before the end: the same brew, timed from its start"
    );
    assert_eq!(
        cut("19:53:30", "19:54:05"),
        [
            "19:54:05 brew lost with the link",
            "kept 0x03 115 ml from 19:53:17",
        ],
        "back after the end: left for the counters"
    );
}
