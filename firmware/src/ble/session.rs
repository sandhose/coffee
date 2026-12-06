//! One BLE session: everything between a GATT client being handed over and
//! the link going away.
//!
//! [`Session::open`] does the discovery, the first heartbeat and the About
//! read; [`Session::run`] is the loop that keeps the alert bitfield and the
//! counters fresh for as long as the link lives. The caller (`src/bin/main.rs`)
//! owns the scan, the connection and the GATT client, and races [`Session::run`]
//! against `client.task()` and its own link watcher.
//!
//! # Error containment
//!
//! The dongle tolerates a single central at a time and re-establishing a
//! session is expensive — a disconnect costs the retry interval, a 20 s scan
//! and a reconnect, ~35 s of no data at all. So a session must not end over a
//! single flaky ATT exchange: [`is_fatal`] splits the errors a GATT call can
//! return into the ones that end the session (the caller reconnects) and the
//! ones that mean *this request failed* — logged, counted where they map onto
//! a metric, and the loop carries on to the next tick. That is the same
//! instinct the status decode path always had (a garbage read is logged and
//! the previous values stay published), applied to the transport errors too.
//!
//! What makes that split safe is that a dying link is *not* one of those
//! errors: see [`is_fatal`] for why the session can never observe one, and why
//! the caller's link watcher is what actually ends a session.

use embassy_time::{Duration, Instant};
use trouble_host::prelude::*;

use crate::ble::MAX_SERVICES;
use crate::metrics::MachineId;

mod open;
mod poll;
mod refresh;
mod run;
mod schedule;

use schedule::Schedule;

/// Largest statistics blob we are prepared to read.
const STATS_BUF_LEN: usize = 256;
/// Largest machine-status value we are prepared to read (the EF562 answers
/// with 8 bytes; only the first 9 can carry alerts anyway).
const STATUS_BUF_LEN: usize = 32;
/// Largest PROGRESS value we are prepared to read (hardware sends 20 bytes,
/// see `jura_protocol::progress`); sized like [`STATUS_BUF_LEN`] for headroom.
const PROGRESS_BUF_LEN: usize = 32;

/// Whether an error from a GATT call ends the session, or is just this one
/// request failing.
///
/// **A dead link is not an error here.** Read against trouble-host 0.8.0:
/// `GattClient::request` pushes the ATT PDU into the host's outbound queue —
/// `Connection::send` returns `()`, and the host's TX runner *drops* the
/// packet with a warning once the connection is gone — and then awaits a
/// plain `embassy_sync::Channel` that only `GattClient::task` ever feeds.
/// Neither has close semantics, so a read or write issued on (or outliving) a
/// dead link parks until the 30 s ATT transaction timeout rather than
/// returning `Disconnected`. That is why the caller races this session against
/// `client.task()` and its own link watcher; ending a session is *their* job,
/// and this function never sees the case. (`GattClient::new`'s MTU exchange
/// does return `Disconnected` once the link is gone; `GATT_SETUP_TIMEOUT` in
/// `app.rs` covers a peer that never answers it.)
///
/// What is left is per-request faults, and every one of them is survivable:
///
/// - `Att(_)` — the *peer* answered with an ATT error response. The link is
///   healthy; this one request was refused.
/// - `UnexpectedGattResponse` — a response that does not match the request.
///   The dongle is an old BLE module; this is exactly the class of hiccup that
///   used to cost a whole reconnect.
/// - `InvalidValue` / `InsufficientSpace` — the codec failed to encode the
///   request or decode the response (trouble maps `codec::Error` onto these
///   two).
/// - `OutOfMemory` — the packet pool was empty when the request wanted a
///   buffer. Transient local pressure, not a dead link.
///
/// `Timeout` is fatal: it is the 30 s ATT transaction timeout, and
/// trouble-host requests a disconnect before returning it, so the link is
/// already leaving `Connected`. Everything else is fatal too, and — since
/// `BleHostError::Controller(_)` and the link-state variants cannot reach a
/// GATT client operation at all — a branch that should stay unreachable. If
/// one of them ever does turn up, tearing the session down and reconnecting is
/// the safe answer.
fn is_fatal<E>(err: &BleHostError<E>) -> bool {
    match err {
        // Only ever built from controller I/O inside the host runner — never
        // on a GATT client path.
        BleHostError::Controller(_) => true,
        BleHostError::BleHost(e) => !matches!(
            e,
            Error::Att(_)
                | Error::UnexpectedGattResponse
                | Error::InvalidValue
                | Error::InsufficientSpace
                | Error::OutOfMemory
        ),
    }
}

/// A live conversation with one dongle.
pub struct Session<'a, 'd, C: Controller, P: PacketPool> {
    client: &'a GattClient<'d, C, P, MAX_SERVICES>,
    /// The codec key, from the About characteristic or the advertisement.
    key: u8,
    p_mode: Characteristic<[u8]>,
    status: Characteristic<[u8]>,
    stats_cmd: Characteristic<[u8]>,
    stats_data: Characteristic<[u8]>,
    /// PROGRESS characteristic, when this dongle serves it (see
    /// [`Session::open`]'s discovery). `None` on a dongle that doesn't, in
    /// which case brew tracking runs on the status bitfield alone.
    progress: Option<Characteristic<[u8]>>,
    /// Who we are talking to, as `/metrics` labels it. Fixed for the session:
    /// About wins over the advertisement, and neither changes underneath us.
    machine: Option<MachineId>,
    last_heartbeat: Instant,
    /// Set when a heartbeat write failed non-fatally; see
    /// [`HEARTBEAT_RETRY_INTERVAL`].
    ///
    /// [`HEARTBEAT_RETRY_INTERVAL`]: run::HEARTBEAT_RETRY_INTERVAL
    heartbeat_retry: Option<Instant>,
    session_start: Instant,
    last_alerts: Option<u64>,
    /// The last mask read *after* the trust window, i.e. the only one an edge
    /// may be computed against (see 5a).
    last_trusted: Option<u64>,
    /// The two inputs to the session's LED status. They are combined by
    /// [`status::session_status`] (MachineAlert > Degraded > Connected) and
    /// republished after every status read and every refresh outcome, so
    /// neither call site can clobber the other's finding.
    ///
    /// [`status::session_status`]: crate::status::session_status
    blocking_alert: bool,
    refresh_failed: bool,
    /// Set once a PROGRESS read or decode has failed non-fatally, so repeats
    /// warn only once per session instead of at every status poll.
    progress_warned: bool,
    /// The status cadence in force: [`STATUS_INTERVAL`], or
    /// [`BREW_STATUS_INTERVAL`] while the last payload showed a brew running.
    /// Session-local like every other cadence here, and it starts slow — a
    /// session opens with nothing observed, which is not a pour.
    ///
    /// [`STATUS_INTERVAL`]: poll::STATUS_INTERVAL
    /// [`BREW_STATUS_INTERVAL`]: poll::BREW_STATUS_INTERVAL
    status_interval: Duration,
    /// Last decoded PROGRESS payload, for the change-only capture log in
    /// [`Session::read_progress`] (byte 1's phase enum is only partially
    /// mapped; this is how future values get captured).
    last_progress: [u8; PROGRESS_BUF_LEN],
    last_progress_len: usize,
    /// Whether `last_progress` was an active brew, so the payload that
    /// finally goes idle still gets logged once.
    last_progress_active: bool,
    sched: Schedule,
}
