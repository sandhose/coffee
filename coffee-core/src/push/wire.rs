//! Every key the board can put in a request, and where the backend keeps it.
//!
//! The backend answers `400` to a JSON key it does not know, and the board then
//! drops the batch for good, so a key has to be deployed there first.
//! `tools/push-fixtures` exports these tables; the backend's tests hold its
//! validator to them, and that crate's tests hold [`super::json`] and
//! [`super::heartbeat`] to them.

/// One JSON key or query parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    /// The key as sent.
    pub name: &'static str,
    /// Whether some requests leave it out.
    pub optional: bool,
    /// The `table.column` its value is stored in, or `None` for a container.
    pub stored: Option<&'static str>,
    /// The migration in `backend/migrations` that defines the column, without
    /// its extension.
    pub migration: Option<&'static str>,
}

const fn key(name: &'static str, stored: &'static str, migration: &'static str) -> Key {
    Key {
        name,
        optional: false,
        stored: Some(stored),
        migration: Some(migration),
    }
}

const fn container(name: &'static str) -> Key {
    Key {
        name,
        optional: false,
        stored: None,
        migration: None,
    }
}

impl Key {
    const fn optional(mut self) -> Self {
        self.optional = true;
        self
    }
}

const BASE: &str = "0002_board_dated_cursor";
const CONTACTS: &str = "0003_contacts";
const RECIPE: &str = "0004_recipe_detail";
const SNAPSHOTS: &str = "0005_snapshots";
const READINGS: &str = "0007_readings";
const MEMORY: &str = "0008_memory_marks";
const SECOND_STRENGTH: &str = "0009_strength2_raw";

/// The `POST /v1/events` body. `machine` is stored with each item.
pub const BATCH: &[Key] = &[
    container("machine").optional(),
    container("events").optional(),
    container("signals").optional(),
];

/// One element of `events`.
pub const EVENT: &[Key] = &[
    key("boot", "events.boot", BASE),
    key("flags", "events.flags", BASE),
    key("t", "events.t", BASE),
    key("total", "events.total", BASE),
    key("code", "events.code", BASE),
    key("n", "events.n", BASE),
    key("ml", "events.volume_ml", BASE).optional(),
    key("strength", "events.strength", BASE).optional(),
    key("dur", "events.duration_s", BASE).optional(),
    key("raw", "events.strength_raw", RECIPE).optional(),
    key("raw2", "events.strength2_raw", SECOND_STRENGTH).optional(),
    key("target", "events.target_ml", RECIPE).optional(),
    key("at", "events.at", BASE).optional(),
    key("exact", "events.exact", BASE).optional(),
];

/// One element of `signals`.
pub const SIGNAL: &[Key] = &[
    key("run", "signals.run", BASE),
    key("seq", "signals.seq", BASE),
    key("boot", "signals.boot", BASE),
    key("at", "signals.at", BASE).optional(),
    key("alert", "signals.bit", BASE).optional(),
    key("on", "signals.active", BASE).optional(),
    key("status", "signals.status", BASE).optional(),
];

/// The `POST /v1/snapshots` body.
pub const SNAPSHOT: &[Key] = &[
    key("machine", "snapshots.machine", SNAPSHOTS),
    key("boot", "snapshots.boot", SNAPSHOTS),
    key("flags", "snapshots.flags", SNAPSHOTS),
    key("t", "snapshots.t", SNAPSHOTS),
    key("total", "snapshots.total", SNAPSHOTS),
    key("at", "snapshots.at", SNAPSHOTS).optional(),
    key("counters", "snapshots.counters", SNAPSHOTS),
    key("care", "snapshots.care", SNAPSHOTS).optional(),
];

/// The `POST /v1/readings` body.
pub const READING: &[Key] = &[
    key("machine", "readings.machine", READINGS),
    key("run", "readings.run", READINGS),
    key("seq", "readings.seq", READINGS),
    key("at", "readings.at", READINGS).optional(),
    key("total", "readings.total", READINGS),
    container("wear"),
];

/// The `wear` object of a reading. Each key is stored as the `kind` of a row.
pub const WEAR: &[Key] = &[
    key("cleaning", "readings.value", READINGS).optional(),
    key("filter_change", "readings.value", READINGS).optional(),
    key("descaling", "readings.value", READINGS).optional(),
];

/// The query of a `GET /v1/cursor` heartbeat. The backend ignores a parameter
/// it does not know.
pub const HEARTBEAT: &[Key] = &[
    key("machine", "contacts.machine", CONTACTS),
    key("run", "contacts.run", CONTACTS),
    key("boot", "board_runs.boot", CONTACTS),
    key("up", "board_runs.started_ms", CONTACTS),
    key("heap", "contacts.heap", CONTACTS),
    key("heap_min", "contacts.heap_min", MEMORY),
    key("stack_min", "contacts.stack_min", MEMORY),
    key("rssi", "contacts.rssi", CONTACTS).optional(),
    key("fw", "board_runs.fw", CONTACTS),
];
