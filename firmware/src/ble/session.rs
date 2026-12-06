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

use core::cell::Cell;

use defmt::{debug, info, warn};
use embassy_time::{Duration, Instant, Timer};
use jura_protocol as jura;
use jura_protocol::progress::BrewProgress;
use trouble_host::prelude::*;

use crate::ble::{MAX_SERVICES, Peer, log_machine_info, uuid};
use crate::metrics::{self, MachineId, Rejected, Trigger};
use crate::{status, wdt};

/// The dongle drops an unattended connection ~20 s after it was established
/// and wants a heartbeat at least every ~10 s; stay well inside that.
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(6);
/// How long after a heartbeat write that failed non-fatally before trying
/// again.
///
/// Without it the retry would be immediate — the write leaves
/// `last_heartbeat` untouched precisely so the dongle still sees one every
/// [`HEARTBEAT_INTERVAL`], which also means the deadline stays in the past —
/// and the tick loop would spin on an error that comes back instantly (an
/// empty packet pool does). One second is short against the dongle's ~10 s
/// tolerance and long enough not to be a busy loop.
const HEARTBEAT_RETRY_INTERVAL: Duration = Duration::from_secs(1);
/// How often the machine status (the alert bitfield) is re-read inside a
/// session while nothing is being dispensed.
///
/// This is now the sample rate the live brew screen is built on, not just an
/// alert-freshness knob: [`crate::brew::observe`] runs off every read, and a
/// slower poll would show a pour catching up in jumps rather than sliding.
/// 1 Hz is what the Jutta-Proto reference implementation's heartbeat thread
/// polls at, and it was validated for ~12 min against this dongle on
/// 2026-08-09 without a single dropped or malformed read.
const STATUS_INTERVAL: Duration = Duration::from_secs(1);
/// The same read, while the PROGRESS payload says a brew is running.
///
/// A pour is the only part of a session where the *resolution* of the sampling
/// matters: byte 5 counts dispensed volume in 5 ml quanta and the terminal
/// payload clears the recipe bytes in the same read that ends the brew, so at
/// 1 Hz the last quantum of a step can be live for less than one poll period
/// and never be seen (a 2026-08-13 2 Espressi recorded 10 ml a cup against a
/// 15 ml recipe that way). Twice the rate halves that window, and it puts a
/// moving percentage on the glass twice as often while somebody is standing
/// there watching it.
///
/// 2 Hz and not more, deliberately. Nothing is known about polling this dongle
/// faster than the 2026-08-09 capture's 1 Hz; the BlueFrog is an old BLE module
/// whose connection establishment already fails transiently at a 15 ms interval
/// (see `crate::ble::app`'s `RequestedConnParams`, 30-50 ms), each poll is two
/// GATT round trips rather than one (STATUS then PROGRESS), and this radio is
/// shared with Wi-Fi under coex. So this buys the resolution that was actually
/// missing and leaves the rest of the headroom alone — the honest fix for the
/// missed quantum is [`coffee_core::brew::Tracker`] trusting the recipe target
/// at a completed step, not out-sampling the machine.
const BREW_STATUS_INTERVAL: Duration = Duration::from_millis(500);
/// How often the lifetime (per-product) counters are re-read when nothing
/// happens at the machine. Each handshake occupies the link for ~10 s and the
/// counters only move when somebody brews — which the alert bitfield now
/// announces within seconds (see [`EVENT_REFRESH_DELAY`]) — so the background
/// cadence only has to bound how stale a brew that produced no alert edge can
/// get. Both metrics are served from their last snapshot in between.
const BACKGROUND_STATS_INTERVAL: Duration = Duration::from_secs(300);
/// First retry delay for a refresh that timed out or was discarded, doubled
/// per consecutive failure of the same query and capped at
/// [`BACKGROUND_STATS_INTERVAL`] (30/60/120/240/300 s — see
/// [`Schedule::retry`]).
///
/// Sized to cover the dongle's ~20 s cleanup of a session that died without
/// disconnecting: reboot the chip mid-session and the next session's first
/// refresh regularly times out against a dongle still tearing the old one
/// down. Without a retry that costs a whole background interval — five
/// minutes with no `jura_brews_total` at all — for a problem that clears
/// itself in twenty seconds.
const STATS_RETRY_INITIAL: Duration = Duration::from_secs(30);
/// How long after a brew/care alert edge the matching refresh is run. The
/// machine shows "enjoy your product" (and the ready screen returns) a moment
/// before it commits the counter, so querying immediately would read the
/// pre-brew value — and then keep it until the next background refresh.
const EVENT_REFRESH_DELAY: Duration = Duration::from_secs(10);
/// Gap enforced between two refreshes that fall due together: lifetime runs
/// first and maintenance is pushed out by this much. Measured from the start
/// of the first handshake, which itself takes ~10 s, so the link gets a few
/// seconds of quiet in between — back-to-back queries are exactly what the
/// sticky-0x0E pipeline hazard feeds on (see 5e).
const STATS_STAGGER: Duration = Duration::from_secs(15);
/// Background lifetime refreshes after which the maintenance counters are
/// re-read even though no care event was seen (~20 min at
/// [`BACKGROUND_STATS_INTERVAL`]). Rinses and cleaning cycles normally
/// announce themselves in the alert bitfield; this is the safety net for the
/// ones that do not, and the reason maintenance needs no cadence of its own.
const MAINTENANCE_FALLBACK_EVERY: u32 = 4;
/// How long after connecting before status reads are trusted enough to
/// publish: the dongle serves a stale alert snapshot for the first seconds of
/// a session (truth observed at t+7 s on the EF562M, see docs/archive/RESEARCH.md).
const STATUS_TRUST_AFTER: Duration = Duration::from_secs(10);
/// Settle time between writing the statistics query and the first read-back.
///
/// The EF562M takes ~5 s to answer (docs/archive/RESEARCH.md); at the old 1.2 s every first
/// read-back still showed the *previous* command's completion marker, which is
/// how the maintenance response ended up being parsed as lifetime counters.
const STATS_SETTLE: Duration = Duration::from_millis(4000);
const STATS_POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Read-backs during which a 0x0E completion marker is still assumed to belong
/// to the *previous* command (phase 1 of the readiness poll, see 5e).
const STATS_ACK_ATTEMPTS: usize = 6;
/// Read-backs spent waiting for this command's completion marker (phase 2).
const STATS_POLL_ATTEMPTS: usize = 20;
/// How often the data characteristic is re-read when the blob it returns does
/// not have the shape the query asked for.
const STATS_DATA_ATTEMPTS: usize = 3;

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
/// - `Timeout` — the 30 s ATT transaction timeout. trouble-host has already
///   asked for a disconnect when it returns this, so the session ends through
///   `client.task()` and the link watcher rather than through this function.
///
/// Everything else is fatal, and — since `BleHostError::Controller(_)` and the
/// link-state variants cannot reach a GATT client operation at all — a branch
/// that should stay unreachable. If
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
                | Error::Timeout
        ),
    }
}

/// Pulls a scheduled refresh in to `at`, keeping the earliest deadline
/// (`None` = nothing scheduled yet).
///
/// This is the coalescing rule for the event triggers: a second brew while a
/// refresh is already pending must not push that refresh further out, or a
/// steady stream of products would starve the counters indefinitely.
fn pull_in(slot: &mut Option<Instant>, at: Instant) {
    *slot = Some(slot.map_or(at, |current| current.min(at)));
}

/// When each of the session's cadences is next due, and what to blame it on.
///
/// Session-local by construction: a fresh link starts every deadline in the
/// past (so the session opens with one refresh of each) and every backoff at
/// [`STATS_RETRY_INITIAL`].
struct Schedule {
    next_status: Instant,
    /// The lifetime query is the primary refresh, so its deadline always
    /// exists; maintenance is only scheduled when something asks for it
    /// (`None` = nothing pending).
    next_lifetime: Instant,
    next_care: Option<Instant>,
    lifetime_trigger: Trigger,
    care_trigger: Trigger,
    /// Background lifetime refreshes since the last maintenance one; see
    /// [`MAINTENANCE_FALLBACK_EVERY`].
    lifetime_since_care: u32,
    /// Consecutive failed refreshes per query, driving the retry backoff (see
    /// [`Schedule::retry`]).
    lifetime_failures: u32,
    care_failures: u32,
}

impl Schedule {
    fn new() -> Self {
        Self {
            next_status: Instant::now(),
            next_lifetime: Instant::now(),
            next_care: Some(Instant::now()),
            lifetime_trigger: Trigger::Initial,
            care_trigger: Trigger::Initial,
            lifetime_since_care: 0,
            lifetime_failures: 0,
            care_failures: 0,
        }
    }

    /// Takes the refresh that is about to run off the schedule and returns
    /// what triggered it (5c).
    fn take(&mut self, lifetime: bool, now: Instant) -> Trigger {
        if lifetime {
            // Whatever maintenance was waiting for, it waits a
            // stagger longer — including a care event that landed
            // while this refresh was already due.
            if let Some(at) = self.next_care {
                self.next_care = Some(at.max(now + STATS_STAGGER));
            }
            let trigger = self.lifetime_trigger;
            self.next_lifetime = now + BACKGROUND_STATS_INTERVAL;
            self.lifetime_trigger = Trigger::Interval;
            // Only the background refreshes drive the fallback:
            // counting the event-triggered ones would re-read the
            // maintenance counters every four coffees.
            if trigger == Trigger::Interval {
                self.lifetime_since_care += 1;
            }
            if self.lifetime_since_care >= MAINTENANCE_FALLBACK_EVERY {
                pull_in(&mut self.next_care, now + STATS_STAGGER);
            }
            trigger
        } else {
            // Same stagger the other way round: an overdue
            // lifetime deadline (a brew during this handshake, or
            // one that simply came due meanwhile) must not fire
            // the moment the maintenance query returns.
            self.next_lifetime = self.next_lifetime.max(now + STATS_STAGGER);
            let trigger = self.care_trigger;
            self.next_care = None;
            self.care_trigger = Trigger::Interval;
            self.lifetime_since_care = 0;
            trigger
        }
    }

    /// Puts a refresh that failed back on the schedule, on an exponential
    /// backoff, and returns the delay it picked (for the log line).
    ///
    /// 5c reschedules *before* the handshake, so a refresh that times out (5e)
    /// or is discarded (5f) would otherwise sit at a full
    /// [`BACKGROUND_STATS_INTERVAL`] — five minutes without counters after a
    /// boot whose first refresh lost the race with the dongle's stale-session
    /// cleanup. So the failing query's own deadline is pulled back in to
    /// [`STATS_RETRY_INITIAL`] doubled per consecutive failure, capped at the
    /// background cadence (past which the retry would be the slower of the
    /// two). The counter is reset when that query next publishes.
    ///
    /// Only ever pulls in, never pushes out (see [`pull_in`]): an event edge
    /// that lands during the failed handshake keeps its earlier deadline. The
    /// other query is left alone, so 5c's stagger — which is enforced when a
    /// refresh *runs*, not when it is scheduled — still keeps the two apart.
    ///
    /// The retry inherits whatever trigger is pending rather than the failed
    /// attempt's, because `record_refresh` counts attempts as they start and
    /// the failed one was already counted under its own trigger.
    fn retry(&mut self, lifetime: bool) -> Duration {
        let failures = if lifetime {
            &mut self.lifetime_failures
        } else {
            &mut self.care_failures
        };
        let delay = Duration::from_secs(
            STATS_RETRY_INITIAL
                .as_secs()
                .saturating_mul(1u64.checked_shl(*failures).unwrap_or(u64::MAX))
                .min(BACKGROUND_STATS_INTERVAL.as_secs()),
        );
        *failures = failures.saturating_add(1);

        let at = Instant::now() + delay;
        if lifetime {
            self.next_lifetime = self.next_lifetime.min(at);
        } else {
            pull_in(&mut self.next_care, at);
        }
        delay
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
    blocking_alert: bool,
    refresh_failed: bool,
    /// Set once a PROGRESS read or decode has failed non-fatally, so repeats
    /// warn only once per session instead of at every status poll.
    progress_warned: bool,
    /// The status cadence in force: [`STATUS_INTERVAL`], or
    /// [`BREW_STATUS_INTERVAL`] while the last payload showed a brew running.
    /// Session-local like every other cadence here, and it starts slow — a
    /// session opens with nothing observed, which is not a pour.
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

impl<'a, 'd, C, P> Session<'a, 'd, C, P>
where
    C: Controller,
    P: PacketPool,
    C::Error: defmt::Format,
{
    /// Discovers the BlueFrog service, heartbeats as early as possible and
    /// reads About (steps 3 and 4).
    ///
    /// Returns `None` when neither the advertisement nor About gave up a codec
    /// key, which is the one way this can fail without the link being at
    /// fault: there is nothing a session could do with the dongle then.
    ///
    /// Errors here are fatal by construction — without the characteristic
    /// handles or the key there is no session to contain an error *in*, so the
    /// caller reconnects.
    pub async fn open(
        client: &'a GattClient<'d, C, P, MAX_SERVICES>,
        peer: Peer,
    ) -> Result<Option<Self>, BleHostError<C::Error>> {
        let services = client.services_by_uuid(&uuid(jura::uuids::SERVICE)).await?;
        let service = services.first().ok_or(Error::NotFound)?;
        info!("[gatt] BlueFrog service at {:?}", service.handle_range());

        // -----------------------------------------------------------
        // 3. Heartbeat as early as possible: discover P-Mode first and
        //    write to it before doing the rest of the discovery (only
        //    possible when the advertisement already gave us a key).
        // -----------------------------------------------------------
        let p_mode: Characteristic<[u8]> = client
            .characteristic_by_uuid(service, &uuid(jura::uuids::P_MODE))
            .await?;

        let mut last_heartbeat = Instant::now();
        if let Some(info) = peer.info {
            client
                .write_characteristic(&p_mode, &jura::heartbeat(info.key))
                .await?;
            info!("[ble] heartbeat sent");
        }

        let about: Characteristic<[u8]> = client
            .characteristic_by_uuid(service, &uuid(jura::uuids::ABOUT))
            .await?;
        let status: Characteristic<[u8]> = client
            .characteristic_by_uuid(service, &uuid(jura::uuids::STATUS))
            .await?;
        let stats_cmd: Characteristic<[u8]> = client
            .characteristic_by_uuid(service, &uuid(jura::uuids::STATS_CMD))
            .await?;
        let stats_data: Characteristic<[u8]> = client
            .characteristic_by_uuid(service, &uuid(jura::uuids::STATS_DATA))
            .await?;

        // PROGRESS is optional: older dongles/firmware may not serve it, and
        // discovery for it runs last so a dongle that lacks it never delays
        // the heartbeat above. A missing characteristic surfaces as
        // `BleHostError::BleHost(Error::NotFound)`, which `is_fatal` treats
        // as fatal (rightly, for the required characteristics) — so this is
        // handled here rather than routed through it.
        let progress: Option<Characteristic<[u8]>> = match client
            .characteristic_by_uuid(service, &uuid(jura::uuids::PROGRESS))
            .await
        {
            Ok(characteristic) => {
                info!("[progress] characteristic present");
                Some(characteristic)
            }
            Err(BleHostError::BleHost(Error::NotFound)) => {
                info!(
                    "[progress] not served by this dongle, brew tracking falls back to status bits"
                );
                None
            }
            Err(e) if !is_fatal(&e) => {
                warn!(
                    "[progress] discovery failed: {:?}, brew tracking falls back to status bits",
                    e
                );
                None
            }
            Err(e) => return Err(e),
        };

        // -----------------------------------------------------------
        // 4. About (not encoded, authoritative key source).
        // -----------------------------------------------------------
        let mut about_buf = [0u8; 64];
        let about_len = client.read_characteristic(&about, &mut about_buf).await?;
        info!(
            "[about] {} bytes: {=[u8]:02x}",
            about_len,
            &about_buf[..about_len]
        );
        let about_info = jura::MachineInfo::parse(&about_buf[..about_len]);
        if let Some(info) = about_info {
            log_machine_info("about", &info);
        }

        let key = match about_info.or(peer.info).map(|i| i.key) {
            Some(key) => key,
            None => {
                warn!("[ble] no codec key from advertisement or About, giving up");
                return Ok(None);
            }
        };

        if peer.info.is_none() {
            // Could not heartbeat earlier for lack of a key.
            client
                .write_characteristic(&p_mode, &jura::heartbeat(key))
                .await?;
            last_heartbeat = Instant::now();
            info!("[ble] heartbeat sent");
        }

        Ok(Some(Self {
            client,
            key,
            p_mode,
            status,
            stats_cmd,
            stats_data,
            progress,
            machine: about_info
                .or(peer.info)
                .map(|info| MachineId::new(info, peer.addr.into_inner())),
            last_heartbeat,
            heartbeat_retry: None,
            session_start: Instant::now(),
            last_alerts: None,
            last_trusted: None,
            blocking_alert: false,
            refresh_failed: false,
            progress_warned: false,
            status_interval: STATUS_INTERVAL,
            last_progress: [0u8; PROGRESS_BUF_LEN],
            last_progress_len: 0,
            last_progress_active: false,
            sched: Schedule::new(),
        }))
    }

    // -----------------------------------------------------------
    // 5. Session loop.
    //
    // The dongle tolerates a single central at a time, so the
    // connection is held for as long as it survives: the alert
    // bitfield is then a few seconds fresh instead of up to a
    // minute stale. This is the only task touching the GATT
    // client, so the cadences below interleave sequentially and
    // cannot race — a status read falling due during the ~10 s
    // statistics handshake just waits for it.
    //
    // Scheduling, in one place:
    //
    // - status every STATUS_INTERVAL — BREW_STATUS_INTERVAL while
    //   the payload says a brew is running — and a heartbeat
    //   every HEARTBEAT_INTERVAL, both unconditional;
    // - the lifetime counters right away, then every
    //   BACKGROUND_STATS_INTERVAL — but the status read diffs the
    //   alert mask and pulls that deadline in to
    //   EVENT_REFRESH_DELAY whenever a brew-completion bit rises
    //   (5a), which is what actually keeps `jura_brews_total`
    //   fresh;
    // - the maintenance counters once at session start, then only
    //   on a care event or every MAINTENANCE_FALLBACK_EVERY
    //   background lifetime refresh. They move a handful of times
    //   a week, so a cadence of their own would be pure link
    //   traffic.
    //
    // A refresh whose deadline is pulled in is never *pushed* out
    // by a later trigger (see `pull_in`), and only one runs per
    // wake — lifetime first when both are due (5c). One that
    // fails puts itself back on the schedule sooner than the
    // background cadence, on a backoff (see `Schedule::retry`).
    // -----------------------------------------------------------
    /// Runs until the link dies; `refreshes` counts the statistics refreshes
    /// that published, which the caller reads after the session is gone.
    ///
    /// Only ever returns `Err`: nothing inside ends the session on its own.
    pub async fn run(&mut self, refreshes: &Cell<u32>) -> Result<(), BleHostError<C::Error>> {
        loop {
            // Sleep until the nearest deadline. They all start out in
            // the past, so the first iteration reads status and
            // statistics right away; a handshake that overruns a
            // deadline leaves it in the past too, and `Timer::at` then
            // returns at once rather than drifting.
            let mut wake = self
                .sched
                .next_status
                .min(self.sched.next_lifetime)
                .min(self.heartbeat_due_at());
            if let Some(at) = self.sched.next_care {
                wake = wake.min(at);
            }
            Timer::at(wake).await;
            wdt::stamp_ble();

            // 5a, on its own cadence — rescheduled before the read, so a read
            // that fails cannot come straight back.
            self.status_if_due().await?;

            // -------------------------------------------------------
            // 5b. Heartbeat, tracked across the whole session: only a
            // heartbeat write resets the timer, so the dongle keeps
            // seeing one every HEARTBEAT_INTERVAL no matter what else
            // the session was busy with.
            // -------------------------------------------------------
            self.heartbeat_if_due().await?;

            // -------------------------------------------------------
            // 5c. Statistics refresh: at most one query per wake, and
            // lifetime wins when both fall due.
            //
            // The two queries must never be sent back to back (they
            // used to be, 100 ms apart): the command characteristic
            // keeps reporting the *previous* command's completion
            // marker (see 5e), so every read handed back the other
            // query's answer — the maintenance blob parsed as lifetime
            // product counters, giving 1.6 M ristretti. Hence
            // STATS_STAGGER rather than "run the second one now".
            //
            // Rescheduling happens here, before the handshake, so no
            // refresh can retry itself in a tight loop: a failed one
            // comes back only because 5e/5f pull its deadline in
            // explicitly, on a backoff (see `Schedule::retry`).
            // -------------------------------------------------------
            let now = Instant::now();
            let lifetime = now >= self.sched.next_lifetime;
            let care_due = self.sched.next_care.is_some_and(|at| now >= at);
            if !lifetime && !care_due {
                // Nothing due: back to sleep.
                continue;
            }

            let trigger = self.sched.take(lifetime, now);
            metrics::record_refresh(trigger);

            let tag = if lifetime { "stats" } else { "care" };
            // The refresh's verdict also drives the LED: a session
            // that stays up but stops producing usable counters is
            // `Degraded`, not `Connected` (and not, on its own,
            // enough to clear a `MachineAlert`).
            if self.refresh(lifetime, trigger).await? {
                refreshes.set(refreshes.get() + 1);
                metrics::record_round(true);
                // This query is healthy again: the next failure starts
                // over at STATS_RETRY_INITIAL rather than at whatever the
                // backoff had climbed to.
                if lifetime {
                    self.sched.lifetime_failures = 0;
                } else {
                    self.sched.care_failures = 0;
                }
                self.refresh_failed = false;
            } else {
                metrics::record_round(false);
                let delay = self.sched.retry(lifetime);
                warn!("[{}] retrying in {=u64} s", tag, delay.as_secs());
                self.refresh_failed = true;
            }
            self.publish_status();
        }
    }

    /// When the next heartbeat write is allowed to happen.
    fn heartbeat_due_at(&self) -> Instant {
        let due = self.last_heartbeat + HEARTBEAT_INTERVAL;
        match self.heartbeat_retry {
            Some(at) => due.max(at),
            None => due,
        }
    }

    /// Writes a heartbeat if one is due (5b), the only thing that keeps the
    /// dongle from dropping the connection.
    ///
    /// Checked from the main tick and from both inner polling loops, so that a
    /// ~10 s statistics handshake cannot starve it.
    async fn heartbeat_if_due(&mut self) -> Result<(), BleHostError<C::Error>> {
        if Instant::now() < self.heartbeat_due_at() {
            return Ok(());
        }
        let written = self
            .client
            .write_characteristic(&self.p_mode, &jura::heartbeat(self.key))
            .await;
        match written {
            Ok(()) => {
                self.last_heartbeat = Instant::now();
                self.heartbeat_retry = None;
                info!("[ble] heartbeat sent");
                Ok(())
            }
            Err(e) if !is_fatal(&e) => {
                warn!(
                    "[ble] heartbeat write failed: {:?}, retrying in {=u64} s",
                    e,
                    HEARTBEAT_RETRY_INTERVAL.as_secs()
                );
                self.heartbeat_retry = Some(Instant::now() + HEARTBEAT_RETRY_INTERVAL);
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// Reads status if its deadline has passed. Checked from the main tick *and*
    /// from the stats handshake's polling loop, for the same reason
    /// `heartbeat_if_due` is: a ~10 s handshake must not starve the status poll
    /// a live brew screen is built on — a second coffee started right behind a
    /// first would otherwise go unseen until the handshake ends. (Those inner
    /// loops iterate every [`STATS_POLL_INTERVAL`], which is
    /// [`BREW_STATUS_INTERVAL`], so a brew that starts during a handshake is
    /// sampled at the fast cadence too.)
    async fn status_if_due(&mut self) -> Result<(), BleHostError<C::Error>> {
        if Instant::now() < self.sched.next_status {
            return Ok(());
        }
        self.sched.next_status = Instant::now() + self.status_interval;
        self.read_status().await
    }

    /// Republishes the session's LED status from its two inputs.
    fn publish_status(&self) {
        status::set(status::session_status(
            self.blocking_alert,
            self.refresh_failed,
        ));
    }

    // -------------------------------------------------------
    // 5a. Machine status: a plain encoded read, no handshake.
    // Byte 0 echoes the key, bytes 1.. are the alert bitfield.
    // -------------------------------------------------------
    async fn read_status(&mut self) -> Result<(), BleHostError<C::Error>> {
        let mut status_buf = [0u8; STATUS_BUF_LEN];
        let read = self
            .client
            .read_characteristic(&self.status, &mut status_buf)
            .await;
        let n = match read {
            Ok(n) => n,
            // Same rule as a garbage decode below: the session carries on
            // without touching the published alerts.
            Err(e) if !is_fatal(&e) => {
                warn!("[status] read failed: {:?}, not publishing alerts", e);
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        debug!("[status] {} bytes raw: {=[u8]:02x}", n, &status_buf[..n]);
        if n == 0 {
            warn!("[status] empty read, not publishing alerts");
            return Ok(());
        }
        if let Err(e) = jura::decode_read(&mut status_buf[..n], self.key) {
            // Garbage here must not cost us the counters: the session carries
            // on without touching the published alerts.
            warn!("[status] {:?}, not publishing alerts", e);
            return Ok(());
        }

        debug!("[status] decoded: {=[u8]:02x}", &status_buf[..n]);
        let mask = jura::status::alert_mask(&status_buf[..n]);
        // Log the alert list only when it actually moved: at one read every
        // few seconds, logging it every time would bury everything else.
        if self.last_alerts != Some(mask) {
            info!("[status] alerts changed, mask 0x{=u64:012x}", mask);
            for bit in jura::status::alert_bits(&status_buf[..n]) {
                match jura::status::alert_ef562(bit) {
                    Some((name, kind)) => {
                        info!("[status] alert {=u8}: {} ({})", bit, name, kind.as_str())
                    }
                    None => info!("[status] alert {=u8}: unknown", bit),
                }
            }
            self.last_alerts = Some(mask);
        }
        // The dongle serves a stale snapshot right after a connection is
        // established (observed on the EF562M: all-zeros at t+0 s with three
        // alerts physically active, truth at t+7 s — see docs/archive/RESEARCH.md).
        // Publishing it would clear real alerts for a scrape, so early reads
        // are logged but the previous session's values stay published.
        if self.session_start.elapsed() < STATUS_TRUST_AFTER {
            debug!("[status] dongle snapshot still settling, not publishing");
            return Ok(());
        }

        metrics::publish_alerts(mask);
        // Every status poll also reads PROGRESS when this dongle serves it:
        // it costs the same as the status read already happening on this
        // cadence, and 1 Hz was validated for ~12 min against the EF562M on
        // 2026-08-09 with zero failures. A dongle that doesn't serve it, or
        // a poll whose read/decode fails, falls back to the status bits
        // alone (`progress` stays `None` for that sample).
        let progress = self.read_progress().await?;
        crate::brew::observe(mask, progress.as_ref());
        crate::care::observe(mask, progress.as_ref());

        // Adaptive cadence (see `BREW_STATUS_INTERVAL`), decided by the
        // *payload* rather than by the tracker's published state, and that is
        // the load-bearing part: the tracker also reports `Active` for a brew
        // it started from the alert bits alone, whose start is confirmed by
        // counting polls (`coffee_core::brew::START_CONFIRM_POLLS` — a two-poll
        // hold that means ~2 s only because the polls are seconds apart), and
        // for `crate::demo`'s scripted brew, which has its own 1 Hz feeder.
        // Neither wants its clock rescaled; only the mode that gains resolution
        // from a faster poll asks for one.
        //
        // Dated from *after* the two reads rather than from the deadline they
        // were due at, so a fast cadence can never compound their latency into
        // a poll that is always overdue: what this promises is that much quiet
        // between polls, not that many polls a second.
        self.status_interval = if progress.as_ref().is_some_and(BrewProgress::active) {
            BREW_STATUS_INTERVAL
        } else {
            STATUS_INTERVAL
        };
        self.sched.next_status = Instant::now() + self.status_interval;

        // Event-triggered refreshes: the machine announces the end of a
        // dispense and its care routines in this bitfield, so the counters can
        // be re-read within seconds of moving instead of on the background
        // cadence.
        //
        // Edges are computed against the last *trusted* mask, never against
        // the opening snapshot the dongle serves stale: at t+7 s the real
        // alerts appear all at once, and half of them would look like brew
        // events. The first trusted read therefore only sets the baseline —
        // no refresh is lost, the session opens with one anyway.
        let rising = self.last_trusted.map_or(0, |prev| mask & !prev);
        self.last_trusted = Some(mask);

        if rising & jura::status::BREW_EVENT_BITS != 0 {
            info!(
                "[status] brew event (rising 0x{=u64:012x}), lifetime refresh in {=u64} s",
                rising & jura::status::BREW_EVENT_BITS,
                EVENT_REFRESH_DELAY.as_secs()
            );
            let at = Instant::now() + EVENT_REFRESH_DELAY;
            if at < self.sched.next_lifetime {
                self.sched.next_lifetime = at;
                self.sched.lifetime_trigger = Trigger::Event;
            }
        }
        if rising & jura::status::CARE_EVENT_BITS != 0 {
            info!(
                "[status] care event (rising 0x{=u64:012x}), maintenance refresh in {=u64} s",
                rising & jura::status::CARE_EVENT_BITS,
                EVENT_REFRESH_DELAY.as_secs()
            );
            self.refresh_care_soon();
        }
        // A programme the tracker watched end is an earlier cue than any of
        // those bits: the service alerts go quiet *inside* a programme and only
        // move once it is over, and on 2026-08-21 `cleaning_alert` rose three
        // seconds after the end phase.
        if crate::care::take_finished() {
            info!(
                "[care] programme finished, maintenance refresh in {=u64} s",
                EVENT_REFRESH_DELAY.as_secs()
            );
            self.refresh_care_soon();
        }

        // Same trust gate as the metrics: the stale opening snapshot must not
        // flash the LED orange (nor, worse, clear a real alert). Only
        // `block`-typed alerts escalate — `info` and `state` bits are advisory
        // or transient (see `jura::status::mask_has_blocking`).
        self.blocking_alert = jura::status::mask_has_blocking(mask);
        self.publish_status();
        Ok(())
    }

    /// Brings the maintenance refresh forward to [`EVENT_REFRESH_DELAY`] from
    /// now, and blames the event trigger for it. Coalescing is [`pull_in`]'s.
    fn refresh_care_soon(&mut self) {
        let at = Instant::now() + EVENT_REFRESH_DELAY;
        if self.sched.next_care.is_none_or(|current| at < current) {
            self.sched.care_trigger = Trigger::Event;
        }
        pull_in(&mut self.sched.next_care, at);
    }

    /// Reads and decodes PROGRESS, when this dongle serves it (5a's
    /// companion read). Same shape as [`Self::read_status`]'s plain encoded
    /// read: a non-fatal read failure or a key mismatch degrades to `None`
    /// for this poll rather than ending the session, and is only warned once
    /// per session (`progress_warned`) so a dongle stuck in that state does
    /// not spam a log line every second.
    async fn read_progress(&mut self) -> Result<Option<BrewProgress>, BleHostError<C::Error>> {
        let Some(characteristic) = &self.progress else {
            return Ok(None);
        };

        let mut buf = [0u8; PROGRESS_BUF_LEN];
        let read = self
            .client
            .read_characteristic(characteristic, &mut buf)
            .await;
        let n = match read {
            Ok(n) => n,
            Err(e) if !is_fatal(&e) => {
                if !self.progress_warned {
                    warn!(
                        "[progress] read failed: {:?}, brew tracking falls back to status bits",
                        e
                    );
                    self.progress_warned = true;
                }
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        if n == 0 {
            return Ok(None);
        }

        if let Err(e) = jura::decode_read(&mut buf[..n], self.key) {
            if !self.progress_warned {
                warn!(
                    "[progress] {:?}, brew tracking falls back to status bits",
                    e
                );
                self.progress_warned = true;
            }
            return Ok(None);
        }

        let parsed = BrewProgress::parse(&buf[..n]);

        // Change-only capture log: byte 1's phase enum is only partially
        // mapped (see `jura_protocol::progress::Phase`), so this is how
        // future values get captured for it. Idle payloads must not log —
        // only when the decoded bytes moved *and* the payload is active or
        // was active a moment ago (a brew going idle still gets its final
        // frame logged).
        let active = parsed.is_some_and(|p| p.active());
        if buf[..n] != self.last_progress[..self.last_progress_len]
            && (active || self.last_progress_active)
        {
            info!("[progress] {=[u8]:02x}", &buf[..n]);
        }
        self.last_progress[..n].copy_from_slice(&buf[..n]);
        self.last_progress_len = n;
        self.last_progress_active = active;

        Ok(parsed)
    }

    /// One statistics handshake (5c's query through 5f's verdict): writes the
    /// query, waits for the dongle to take it up, reads the answer back and
    /// publishes it if its shape matches what was asked for.
    ///
    /// Returns whether anything was published. A `false` is the caller's cue
    /// to count a failed round and reschedule on the backoff; the reason it
    /// failed has already been logged and counted here.
    async fn refresh(
        &mut self,
        lifetime: bool,
        trigger: Trigger,
    ) -> Result<bool, BleHostError<C::Error>> {
        let (tag, mut cmd) = if lifetime {
            ("stats", jura::stats::QUERY_LIFETIME_ALL)
        } else {
            ("care", jura::stats::QUERY_MAINTENANCE_COUNTERS)
        };
        // The query's mode selector (1 = lifetime per product,
        // 4 = maintenance counters).
        let mode = cmd[2];

        // Plaintext form of what we write, for the log: only byte
        // 0 carries the key. Do NOT put the key in the last byte
        // (as protocol-bt-cpp does): bytes 3-4 are the product
        // mask and clobbering the trailing 0xFF with the key makes
        // the machine omit some counters (verified on the EF562M:
        // 0x30/0x3F read 0 with `..FF 2A`, real values with
        // `..FF FF`).
        let mut plain = cmd;
        plain[0] = self.key;

        jura::encode_command(&mut cmd, self.key);
        info!(
            "[{}] refresh ({}): query plain {=[u8]:02x} encoded {=[u8]:02x}",
            tag,
            trigger.as_str(),
            &plain[..],
            &cmd[..]
        );
        let written = self
            .client
            .write_characteristic(&self.stats_cmd, &cmd)
            .await;
        if let Err(e) = written {
            if is_fatal(&e) {
                return Err(e);
            }
            // The query never left, so there is nothing to poll for; let the
            // caller retry it on the backoff.
            warn!("[{}] query write failed: {:?}, refresh abandoned", tag, e);
            return Ok(false);
        }

        // 5d. Let the machine work on it (~5 s on the EF562M).
        Timer::after(STATS_SETTLE).await;

        // -------------------------------------------------------
        // 5e. Two-phase readiness poll.
        //
        // A decoded read-back starting with 0x0E is the "command
        // completed" marker (verified on the EF562M 2026-07-30;
        // protocol-bt-cpp's code is right, its README has it
        // backwards) — but nothing clears it when a new command is
        // written, so it still describes the *previous* one until
        // the dongle picks ours up. Taking the first 0x0E at face
        // value is what made every refresh read the previous
        // query's blob.
        //
        // So: for the first STATS_ACK_ATTEMPTS reads only a
        // *non*-0x0E read-back counts (the dongle has left the
        // completed state, i.e. it is working on our command);
        // after that a 0x0E is accepted. Missing the transition is
        // possible — the dongle may finish before the first read,
        // and on the EF562M the care query regularly never shows a
        // non-0x0E poll at all (the sticky marker from the
        // lifetime query outlives all the ack attempts, so the
        // fallback below is load-bearing) — which is why the shape
        // check in 5f is what actually guards the metrics.
        // -------------------------------------------------------
        let mut acked = false;
        let mut ready = false;
        for attempt in 0..STATS_ACK_ATTEMPTS + STATS_POLL_ATTEMPTS {
            self.heartbeat_if_due().await?;
            // A status read is a different characteristic from `stats_cmd` and
            // writes nothing, so it perturbs the sticky-0x0E completion marker
            // no more than the heartbeat write already interleaved here; if
            // `jura_stats_rejected_total{reason="length"}` ever climbs after
            // this change, this is the commit to revert.
            self.status_if_due().await?;

            let mut buf = [0u8; 32];
            let read = self
                .client
                .read_characteristic(&self.stats_cmd, &mut buf)
                .await;
            let n = match read {
                Ok(n) => n,
                Err(e) if !is_fatal(&e) => {
                    // A read that failed is simply not evidence of anything:
                    // it neither acks the command nor completes it, so it
                    // costs one attempt out of the budget and no more.
                    warn!("[{}] poll {} failed: {:?}", tag, attempt, e);
                    Timer::after(STATS_POLL_INTERVAL).await;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let raw_first = if n > 0 { buf[0] } else { 0 };
            jura::decode_unchecked(&mut buf[..n], self.key);
            debug!(
                "[{}] poll {} -> {} bytes, raw[0]=0x{=u8:02x}, decoded {=[u8]:02x}",
                tag,
                attempt,
                n,
                raw_first,
                &buf[..n]
            );

            let complete = n > 0 && buf[0] == 0x0E;
            if !complete {
                if !acked {
                    info!("[{}] command taken up after {} poll(s)", tag, attempt + 1);
                }
                acked = true;
            } else {
                // Decoded byte 1 of a completion response does echo the
                // query's mode selector — confirmed by a 2026-08-09 host
                // capture (see docs/archive/RESEARCH.md, "STATS_CMD
                // read-back byte 1 echoes the query's mode"; earlier
                // revisions of this comment watched byte 2 speculatively
                // and were one byte off). Still only logged, not gated on:
                // the `0x0E`-plus-shape-check above stays the primary ready
                // condition, this is a cheap cross-check for whoever
                // tightens it later.
                if n > 1 {
                    debug!(
                        "[{}] completion byte1=0x{=u8:02x}, query mode 0x{=u8:02x}",
                        tag, buf[1], mode
                    );
                }
                if acked || attempt >= STATS_ACK_ATTEMPTS {
                    info!(
                        "[{}] completion marker 0x0E after {} poll(s) (ack seen: {})",
                        tag,
                        attempt + 1,
                        acked
                    );
                    ready = true;
                    break;
                }
            }
            Timer::after(STATS_POLL_INTERVAL).await;
        }
        if !ready {
            // Reading the data anyway is exactly how stale blobs
            // used to reach Prometheus; the previous values are
            // the honest answer.
            warn!(
                "[{}] no completion marker within the poll budget, keeping the previous values",
                tag
            );
            metrics::record_rejected(Rejected::Timeout);
            return Ok(false);
        }

        // -------------------------------------------------------
        // 5f. Read the answer, and publish it only once its shape
        // matches the query that was sent.
        //
        // Length does *not* discriminate: `5a401534` is a fixed
        // 200-byte buffer for both modes, only the meaningful
        // prefix differs (192 bytes of counter blocks vs. 12 bytes
        // of maintenance values, zero-padded). `jura::stats`
        // classifies on that content instead; a mismatch means the
        // dongle is still serving the previous command's answer,
        // so give it another poll interval and re-read a couple of
        // times before giving the refresh up.
        // -------------------------------------------------------
        let mut published = false;
        for attempt in 0..STATS_DATA_ATTEMPTS {
            self.heartbeat_if_due().await?;
            // Same caveat as the ack loop above: a status read shares no
            // characteristic with `stats_cmd`/`stats_data` and writes
            // nothing, so it is no more disruptive here than the heartbeat.
            self.status_if_due().await?;

            let mut data = [0u8; STATS_BUF_LEN];
            // `read_characteristic` falls back to blob reads when the
            // negotiated MTU cannot carry the whole value in one go.
            let read = self
                .client
                .read_characteristic(&self.stats_data, &mut data)
                .await;
            let n = match read {
                Ok(n) => n,
                // Not a rejected blob — no blob arrived at all — so this one
                // does not count as `Rejected::Length`, it just costs an
                // attempt.
                Err(e) if !is_fatal(&e) => {
                    warn!("[{}] data read {} failed: {:?}", tag, attempt, e);
                    Timer::after(STATS_POLL_INTERVAL).await;
                    continue;
                }
                Err(e) => return Err(e),
            };
            debug!("[{}] data {} bytes raw: {=[u8]:02x}", tag, n, &data[..n]);
            jura::decode_unchecked(&mut data[..n], self.key);
            info!(
                "[{}] data {} bytes decoded: {=[u8]:02x}",
                tag,
                n,
                &data[..n]
            );

            if lifetime {
                match jura::stats::validate_lifetime(&data[..n]) {
                    Ok(()) => {
                        for (code, count) in jura::stats::counters(&data[..n]) {
                            if code == 0 {
                                info!("[stats] block 0 (total) = {=u32}", count);
                            } else {
                                info!(
                                    "[stats] 0x{=u8:02x} {} = {=u32}",
                                    code,
                                    jura::stats::product_name_ef562(code).unwrap_or("?"),
                                    count
                                );
                            }
                        }

                        // Hand the counters to /metrics; the
                        // sanity window there can still turn them
                        // down, in which case re-reading the same
                        // blob would not help.
                        // `publish` signals the history task itself
                        // in its accepted branch (docs/archive/STATS.md, "Seam
                        // changes in metrics"), so there is nothing
                        // to remember to do here; what comes back
                        // is only whether the refresh counted.
                        published = metrics::publish(
                            jura::stats::counters(&data[..n]),
                            self.machine,
                            Instant::now(),
                        )
                        .is_some();
                        break;
                    }
                    Err(e) => warn!(
                        "[stats] read {} is not a lifetime response: {:?}",
                        attempt, e
                    ),
                }
            } else {
                match jura::stats::maintenance_values(&data[..n]) {
                    Ok(values) => {
                        for (kind, count) in jura::stats::maintenance_counters(&values) {
                            info!("[care] {} = {=u16}", kind, count);
                        }
                        metrics::publish_care(values);
                        published = true;
                        break;
                    }
                    Err(e) => warn!(
                        "[care] read {} is not a maintenance response: {:?}",
                        attempt, e
                    ),
                }
            }

            metrics::record_rejected(Rejected::Length);
            Timer::after(STATS_POLL_INTERVAL).await;
        }

        if !published {
            warn!("[{}] refresh discarded, previous values kept", tag);
        }
        Ok(published)
    }
}
