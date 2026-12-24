//! The requests the board sends to the coffee-log backend, built by the
//! firmware's own push code, one per situation the backend has to handle.
//!
//! [`corpus`] is deterministic and in the order a board would send it: the
//! backend's tests replay it as is. `cargo run -p push-fixtures` writes it to
//! [`dir`].

mod corpus;

use std::collections::BTreeMap;
use std::path::PathBuf;

use coffee_core::push::wire::{self, Key};
use serde::Serialize;

pub use corpus::{Case, Sent, TOKEN, corpus};

/// Where the fixtures are committed.
pub fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../backend/test/fixtures")
}

/// Every generated fixture file, as `(name, contents)`.
pub fn files() -> [(&'static str, String); 2] {
    [
        ("requests.jsonl", requests(&corpus())),
        ("wire-keys.json", wire_keys()),
    ]
}

/// One line of `requests.jsonl`.
#[derive(Serialize)]
struct Line<'a> {
    name: &'a str,
    method: &'a str,
    path: &'a str,
    headers: BTreeMap<String, &'a str>,
    body: Option<&'a str>,
}

fn requests(cases: &[Case]) -> String {
    let mut out = String::new();
    for case in cases {
        let (method, path, headers) = case.head_parts();
        let line = Line {
            name: &case.name,
            method,
            path,
            headers,
            body: (!case.body.is_empty()).then_some(&case.body),
        };
        out += &serde_json::to_string(&line).expect("strings serialize");
        out.push('\n');
    }
    out
}

#[derive(Serialize)]
struct WireKey {
    name: &'static str,
    optional: bool,
    stored: Option<&'static str>,
    migration: Option<&'static str>,
}

fn wire_keys() -> String {
    let table = |keys: &[Key]| -> Vec<WireKey> {
        keys.iter()
            .map(|key| WireKey {
                name: key.name,
                optional: key.optional,
                stored: key.stored,
                migration: key.migration,
            })
            .collect()
    };
    let tables = BTreeMap::from([
        ("batch", table(wire::BATCH)),
        ("event", table(wire::EVENT)),
        ("signal", table(wire::SIGNAL)),
        ("snapshot", table(wire::SNAPSHOT)),
        ("reading", table(wire::READING)),
        ("wear", table(wire::WEAR)),
        ("heartbeat", table(wire::HEARTBEAT)),
    ]);
    serde_json::to_string_pretty(&tables).expect("strings serialize") + "\n"
}
