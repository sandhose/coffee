//! The coffee-log pusher: every brew, care event and alert/status transition
//! goes to the backend `backend/README.md` describes.
//!
//! The decisions live in [`coffee_core::push`], where they are host-tested.
//! This module is the I/O around them: the statics the other tasks feed, the
//! ring read, the connection, the timers.
//!
//! # Who reads the Events ring, and when
//!
//! Only the history task writes the rings. After it writes a record it calls
//! [`note_written`], which nudges this task for an event record and teaches
//! the [`Ledger`] a baseline's machine serial. This task then reads the Events
//! ring from its oldest record through [`Rings::read_events`], which holds the
//! same mutex the writer's `push_record` takes: a read and an append never
//! interleave, and the `sequential-storage` iterator sees a ring that does not
//! move under it. The read yields after every record, so the executor (and the
//! watchdog feeder) keeps running; the history writer waits for the read to
//! end, a fraction of a second per pass over a full ring.
//!
//! Brews are only ever sent from the ring. A live event is the newest record,
//! so it goes out after every older unsent one, and its `boot`, `flags`, `t`,
//! `total` and `code` are the stored ones, which the backend's dedupe needs.
//!
//! # Machine serial
//!
//! Event records carry no serial. The ledger is filled from the Baseline ring
//! at boot ([`note_replayed`], called from the history replay) and from every
//! baseline written since. With one serial on record every event gets it; the
//! machine in range ([`crate::metrics::snapshot`]) stands in while the ledger
//! is empty.
//!
//! # Heartbeat
//!
//! With nothing to send, the task still talks to the backend when a
//! [`Heartbeat`] is due, so that a silent board can be told from a quiet
//! machine. It names the machine in range, or else the last one on record.
//!
//! # Memory
//!
//! A drain session borrows [`crate::scratch`]'s buffer, the one `/metrics`
//! renders into, and divides it as [`coffee_core::push::arena`] says: the
//! batch in flight, the ring pass and the response parser ([`Work`]), the TCP
//! socket's buffers, the TLS record buffers and the request. It is taken when
//! the session starts and released when it ends, so the pusher holds it
//! neither while idle nor while backing off. A scrape that arrives meanwhile
//! is let in between two requests (see [`crate::scratch`]).
//!
//! What stays static is small: the signal queue ([`SIGNAL_QUEUE`] entries),
//! the ledger, the statistics and the task's future, which holds the delivery
//! state and the session's futures but no buffer.
//!
//! # Watchdog, OTA and the network
//!
//! The task is not on the watchdog's list: a backend that is down must not
//! reboot the board. Every await is bounded ([`CONNECT_TIMEOUT`],
//! [`EXCHANGE_TIMEOUT`]) and the ring read yields per record, so the task never
//! holds the executor. It waits for an IPv4 lease like the other network tasks
//! and never touches flash except to read the Events ring, which an OTA write
//! interleaves with at sector granularity. A reboot between a request and its
//! answer is harmless: the next boot reads the backend's cursor and resends from
//! there.

pub mod connector;
pub mod tls;

use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use coffee_core::push::arena::{self, HEAD_LEN, Work};
use coffee_core::push::delivery::{Delivery, Result as Outcome, ScanOutcome, State, Stats};
use coffee_core::push::endpoint::{Endpoint, Scheme};
use coffee_core::push::heartbeat::{Facts, Heartbeat};
use coffee_core::push::http::{self, Request, ResponseParser};
use coffee_core::push::json::{self, Ack};
use coffee_core::push::ledger::Ledger;
use coffee_core::push::service::ServiceHold;
use coffee_core::push::signal::{AlertEdges, SignalItem, SignalKind, SignalQueue, StatusFilter};
use coffee_core::push::{Identity, delivery::BATCH_SIGNALS};
use coffee_core::record::{Record, RecordView, Ring};
use coffee_core::render::BufWriter;
use critical_section::Mutex as CsMutex;
use defmt::{info, warn};
use embassy_futures::select::select;
use embassy_net::Stack;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Timer, with_timeout};
use esp_hal::rng::Rng;

use self::connector::{AnyConnector, Connection, Connector, NetBuffers};
use crate::scratch::{self, Placed};
use crate::status::SystemStatus;
use crate::storage::Rings;
use crate::{clock, config, history, metrics};

/// Signals held while they wait to be sent.
pub const SIGNAL_QUEUE: usize = 12;

/// DNS, TCP connect and (with TLS) the handshake.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// Writing one request and reading its whole response.
const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(30);

/// Closing a connection once the backlog is drained.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);

/// How often an idle pusher looks at the ring without being nudged: picks up
/// a machine serial that became known, and anything a missed nudge left.
const RESCAN_INTERVAL: Duration = Duration::from_secs(600);

/// How often an offline pusher checks for an IPv4 lease.
const OFFLINE_POLL: Duration = Duration::from_secs(5);

/// How long the pusher waits before looking again when its connector is not
/// ready (no clock, no entropy, low memory).
const NOT_READY_SECS: u32 = 30;

/// Raised when there may be something new to send.
static NUDGE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Machine-serial changes, from the Baseline ring.
static LEDGER: CsMutex<RefCell<Ledger>> = CsMutex::new(RefCell::new(Ledger::new()));

/// Unsent alert and status transitions.
static SIGNALS: CsMutex<RefCell<SignalQueue<SIGNAL_QUEUE>>> =
    CsMutex::new(RefCell::new(SignalQueue::new()));

/// Keeps the service requests set while the machine starts, stops or runs a
/// programme.
static SERVICE: CsMutex<RefCell<ServiceHold>> = CsMutex::new(RefCell::new(ServiceHold::new()));

/// Turns alert masks into per-bit transitions.
static ALERTS: CsMutex<RefCell<AlertEdges>> = CsMutex::new(RefCell::new(AlertEdges::new()));

/// Turns published statuses into the status transitions to send.
static STATUS: CsMutex<RefCell<StatusFilter>> = CsMutex::new(RefCell::new(StatusFilter::new()));

/// This boot's signal run id, drawn from the hardware RNG when the task
/// starts (the radios are up by then, so the RNG has its entropy source).
static RUN: AtomicU32 = AtomicU32::new(0);

/// Whether the endpoint is `https://`, so `/metrics` carries the TLS figures.
static TLS: AtomicBool = AtomicBool::new(false);

/// What `/metrics` shows.
static STATS: CsMutex<RefCell<Stats>> = CsMutex::new(RefCell::new(Stats::new(State::Disabled)));

/// Feeds one record of the boot replay to the ledger. Call from the replay
/// closure, in ring order.
pub fn note_replayed(ring: Ring, view: RecordView<'_>) {
    critical_section::with(|cs| LEDGER.borrow_ref_mut(cs).observe(ring, view));
}

/// Tells the pusher the history task wrote `record`.
pub fn note_written(record: &Record<'_>) {
    match record {
        Record::Baseline(baseline) => critical_section::with(|cs| {
            LEDGER
                .borrow_ref_mut(cs)
                .observe_baseline(&baseline.prefix, baseline.machine_serial)
        }),
        Record::Event(_) => NUDGE.signal(()),
        Record::Hourly(_) => {}
    }
}

/// Queues the alert bits that changed, after [`ServiceHold`]. Call with every
/// trusted alert mask; a mask equal to the last one queues nothing.
pub fn observe_alerts(mask: u64) {
    let now = clock::now_uptime();
    let queued = critical_section::with(|cs| {
        let mask = SERVICE.borrow_ref_mut(cs).observe(mask);
        let mut signals = SIGNALS.borrow_ref_mut(cs);
        let mut queued = false;
        for (bit, on) in ALERTS.borrow_ref_mut(cs).observe(mask) {
            signals.push(now, SignalKind::Alert { bit, on });
            queued = true;
        }
        queued
    });
    if queued {
        NUDGE.signal(());
    }
}

/// Queues the status transition [`StatusFilter`] reports, if any. Called by
/// [`crate::status::set`] on every publish.
///
/// A session feeds the care tracker and then publishes its status from the
/// same poll, so [`crate::care::snapshot`] is current here every second.
pub fn observe_status(status: SystemStatus) {
    let now = clock::now_uptime();
    let pushed = status.pushed(crate::care::snapshot());
    let queued = critical_section::with(|cs| {
        let (at, pushed) = STATUS.borrow_ref_mut(cs).observe(now, pushed)?;
        SIGNALS
            .borrow_ref_mut(cs)
            .push(at, SignalKind::Status(pushed.wire_name()));
        Some(())
    });
    if queued.is_some() {
        NUDGE.signal(());
    }
}

/// Appends the `jura_push_*` series to a `/metrics` body.
pub fn render_metrics(out: &mut BufWriter<'_>) {
    let stats = critical_section::with(|cs| *STATS.borrow_ref(cs));
    coffee_core::push::metrics::render(out, &stats, clock::now_uptime());
}

fn publish(delivery: &Delivery) {
    let dropped = critical_section::with(|cs| SIGNALS.borrow_ref(cs).dropped());
    let mut stats = *delivery.stats();
    stats.signals_dropped = dropped;
    if TLS.load(Ordering::Relaxed) {
        stats.tls = Some(tls::stats());
    }
    critical_section::with(|cs| *STATS.borrow_ref_mut(cs) = stats);
}

fn set_state(state: State) {
    critical_section::with(|cs| STATS.borrow_ref_mut(cs).state = state);
}

/// Pushes to the provisioned backend for as long as the board runs.
///
/// Returns at once, leaving a state on `/metrics`, when nothing is provisioned
/// (`disabled`) or the URL does not parse (`bad_endpoint`). `http://` URLs go
/// over plain TCP, `https://` ones over [`tls`]. Spawn once, after the radios.
#[embassy_executor::task]
pub async fn run(stack: Stack<'static>, rings: Option<Rings>) {
    RUN.store(Rng::new().random(), Ordering::Relaxed);

    let (Some(url), Some(token)) = (config::push_url(), config::push_token()) else {
        info!("push: push_url or push_token unset, not pushing");
        set_state(State::Disabled);
        return;
    };
    let Ok(endpoint) = Endpoint::parse(url) else {
        warn!("push: push_url does not parse, not pushing");
        set_state(State::BadEndpoint);
        return;
    };
    TLS.store(endpoint.scheme == Scheme::Https, Ordering::Relaxed);
    let mut connector = AnyConnector::new(stack, endpoint.scheme);
    info!(
        "push: pushing to {}:{}{}",
        endpoint.host, endpoint.port, endpoint.prefix
    );
    let mut pusher = Pusher {
        delivery: Delivery::new(),
        endpoint,
        token,
        heartbeat: Heartbeat::new(),
        rings,
        rng: Rng::new(),
    };
    pusher.run(stack, &mut connector).await;
}

/// What a drain session ended with.
enum End {
    /// Nothing left to send.
    Drained,
    /// Start another session at once: the server closed the connection, or a
    /// scrape is waiting for the buffer.
    Again,
    /// Wait this long before the next attempt.
    Wait(u32),
}

/// One request to make.
#[derive(Clone, Copy)]
enum Job {
    /// `GET /v1/cursor` for this machine.
    Cursor(u16),
    /// `POST /v1/events` with the batch in [`Work::batch`].
    Batch,
    /// Tell the backend the board is alive.
    Heartbeat {
        machine: u16,
        /// Free heap when the job was made: a TLS session takes its share of
        /// the heap before the request is rendered.
        heap: u32,
    },
}

struct Pusher {
    delivery: Delivery,
    heartbeat: Heartbeat,
    endpoint: Endpoint<'static>,
    token: &'static str,
    rings: Option<Rings>,
    rng: Rng,
}

impl Pusher {
    async fn run<C: Connector>(&mut self, stack: Stack<'static>, connector: &mut C) -> ! {
        loop {
            if stack.config_v4().is_none() {
                self.delivery.set_state(State::Offline);
                publish(&self.delivery);
                while stack.config_v4().is_none() {
                    Timer::after(OFFLINE_POLL).await;
                }
            }
            self.delivery.set_state(State::Sending);
            publish(&self.delivery);
            let end = self.session(connector).await;
            match end {
                End::Drained => {
                    if self.delivery.stats().state == State::Sending {
                        self.delivery.set_state(State::Idle);
                    }
                    publish(&self.delivery);
                    let _ = select(NUDGE.wait(), Timer::after(self.idle_wait())).await;
                }
                End::Again => publish(&self.delivery),
                End::Wait(secs) => {
                    publish(&self.delivery);
                    Timer::after(Duration::from_secs(u64::from(secs))).await;
                }
            }
        }
    }

    /// How long an idle pusher sleeps unless nudged.
    fn idle_wait(&self) -> Duration {
        match heartbeat_machine() {
            Some(machine) => {
                let due = self.heartbeat.due_in(machine, clock::now_uptime());
                RESCAN_INTERVAL.min(Duration::from_secs(u64::from(due.max(1))))
            }
            None => RESCAN_INTERVAL,
        }
    }

    /// The heartbeat to send, if one is due.
    fn heartbeat_job(&self) -> Option<Job> {
        let machine = heartbeat_machine()?;
        (self.heartbeat.due_in(machine, clock::now_uptime()) == 0).then(|| Job::Heartbeat {
            machine,
            heap: u32::try_from(esp_alloc::HEAP.free()).unwrap_or(u32::MAX),
        })
    }

    /// Sends request after request over one connection until there is
    /// nothing left, the connection ends, a scrape wants the buffer, or a
    /// failure asks for a wait. Holds the scratch buffer throughout.
    async fn session<C: Connector>(&mut self, connector: &mut C) -> End {
        let mut lent = scratch::for_push().await;
        let Some(regions) = arena::carve(&mut lent.0) else {
            unreachable!("the scratch buffer is BODY_LEN long");
        };
        let Ok(mut work) = Placed::new(regions.work, Work::default()) else {
            unreachable!("the work region is 8-aligned and WORK_LEN long");
        };
        let request = regions.request;

        let Some(mut job) = self.next_job(&mut work).await else {
            return End::Drained;
        };
        if let Err(not_ready) = connector.ready() {
            info!("push: not connecting yet: {}", not_ready);
            self.delivery.set_state(not_ready.state());
            return End::Wait(NOT_READY_SECS);
        }
        let buffers = NetBuffers {
            tcp_rx: regions.tcp_rx,
            tcp_tx: regions.tcp_tx,
            tls_in: regions.tls_in,
            tls_out: regions.tls_out,
        };
        let connecting = connector.connect(self.endpoint.host, self.endpoint.port, buffers);
        let mut conn = match with_timeout(CONNECT_TIMEOUT, connecting).await {
            Ok(Ok(conn)) => conn,
            Ok(Err(e)) => {
                warn!("push: cannot connect: {}", e);
                return End::Wait(self.failed(job, &work, Outcome::NetworkError));
            }
            Err(_) => {
                warn!("push: connect timed out");
                return End::Wait(self.failed(job, &work, Outcome::NetworkError));
            }
        };
        loop {
            let Some(rendered) = self.render(job, &work, request) else {
                return End::Wait(self.failed(job, &work, Outcome::ProtocolError));
            };
            work.parser = ResponseParser::new();
            let exchanged = with_timeout(
                EXCHANGE_TIMEOUT,
                exchange(&mut conn, request, rendered, &mut work.parser),
            )
            .await;
            let reusable = match exchanged {
                Ok(Ok(reusable)) => reusable,
                Ok(Err(outcome)) => return End::Wait(self.failed(job, &work, outcome)),
                Err(_) => {
                    warn!("push: request timed out");
                    return End::Wait(self.failed(job, &work, Outcome::NetworkError));
                }
            };
            let wait = self.answered(job, &work);
            publish(&self.delivery);
            if wait > 0 {
                let _ = with_timeout(CLOSE_TIMEOUT, conn.close()).await;
                return End::Wait(wait);
            }
            if !reusable || scratch::scrape_waiting() {
                let _ = with_timeout(CLOSE_TIMEOUT, conn.close()).await;
                return End::Again;
            }
            match self.next_job(&mut work).await {
                Some(next) => job = next,
                None => {
                    let _ = with_timeout(CLOSE_TIMEOUT, conn.close()).await;
                    return End::Drained;
                }
            }
        }
    }

    /// The next request: a cursor read while the position is unknown, else
    /// the next batch, else a heartbeat if one is due, or `None` when there is
    /// nothing to send.
    async fn next_job(&mut self, work: &mut Work) -> Option<Job> {
        let live = metrics::snapshot().machine.map(|m| m.serial);
        let mut machines: heapless::Vec<u16, 9> =
            critical_section::with(|cs| LEDGER.borrow_ref(cs).machines().collect());
        if let Some(live) = live
            && !machines.contains(&live)
        {
            let _ = machines.push(live);
        }
        if let Some(machine) = self.delivery.cursor_needed(machines.iter().copied()) {
            return Some(Job::Cursor(machine));
        }

        let scanned = self.read_ring(&mut work.scan).await;

        let run = RUN.load(Ordering::Relaxed);
        let boot = metrics::boot_count() as u16;
        let anchor = clock::anchor();
        let signals: heapless::Vec<SignalItem, BATCH_SIGNALS> = critical_section::with(|cs| {
            SIGNALS
                .borrow_ref(cs)
                .iter()
                .take(BATCH_SIGNALS)
                .map(|s| s.item(run, boot, |at| anchor.and_then(|a| a.unix_at(at))))
                .collect()
        });

        let delivery = &mut self.delivery;
        let Work { batch, scan, .. } = work;
        history::with_detail(|history| {
            if scanned {
                for candidate in scan.candidates.iter_mut() {
                    candidate.date(history);
                }
            }
            critical_section::with(|cs| {
                let ledger = LEDGER.borrow_ref(cs);
                delivery.prepare_into(
                    batch,
                    scanned.then_some(&*scan),
                    |event| {
                        ledger
                            .machine_for(event.at.map(|(unix, _)| unix), |prefix| {
                                history.date_record(prefix, None).0
                            })
                            .or(live)
                    },
                    signals.into_iter(),
                    live,
                );
            });
        })
        .await;
        if work.batch.is_empty() {
            self.heartbeat_job()
        } else {
            Some(Job::Batch)
        }
    }

    /// Reads the Events ring from the position into `outcome`, when there is
    /// a position and a ring to read from; returns whether it did.
    async fn read_ring(&mut self, outcome: &mut ScanOutcome) -> bool {
        let Some(rings) = self.rings else {
            return false;
        };
        let Some(mut pass) = self.delivery.scan(outcome) else {
            return false;
        };
        if rings.read_events(|view| pass.offer(view)).await {
            true
        } else {
            warn!("push: the events ring could not be read");
            false
        }
    }

    /// Renders `job` into `buf`: the head at the front, the body from
    /// [`HEAD_LEN`]. `None` if it does not fit, which the sizes rule out.
    fn render(&self, job: Job, work: &Work, buf: &mut [u8]) -> Option<Rendered> {
        let (head, body) = buf.split_at_mut(HEAD_LEN);
        let (request, body_len) = match job {
            Job::Cursor(machine) => (Request::Cursor { machine }, 0),
            Job::Heartbeat { machine, heap } => {
                let facts = Facts {
                    run: RUN.load(Ordering::Relaxed),
                    boot: metrics::boot_count() as u16,
                    up: clock::now_uptime().as_secs() as u32,
                    heap,
                    rssi: crate::net::rssi_dbm(),
                    fw: crate::BUILD_ID,
                };
                (Request::Heartbeat { machine, facts }, 0)
            }
            Job::Batch => {
                let batch = &work.batch;
                let len =
                    json::render_batch(body, batch.machine, &batch.events, &batch.signals).ok()?;
                (
                    Request::Events {
                        content_length: len,
                    },
                    len,
                )
            }
        };
        let head_len = http::write_head(head, &self.endpoint, request, self.token).ok()?;
        Some(Rendered { head_len, body_len })
    }

    /// Settles a request that got no usable answer; returns the wait.
    fn failed(&mut self, job: Job, work: &Work, outcome: Outcome) -> u32 {
        let now = clock::now_uptime();
        let random = self.rng.random();
        let wait = match job {
            Job::Cursor(machine) => self
                .delivery
                .cursor_read(machine, Err(outcome), now, random),
            Job::Batch => {
                self.delivery
                    .settle(&work.batch, Err(outcome), now, random)
                    .wait_secs
            }
            Job::Heartbeat { .. } => self.delivery.heartbeat_settled(outcome, now, random),
        };
        publish(&self.delivery);
        wait
    }

    /// Settles a request from its parsed response; returns the wait.
    fn answered(&mut self, job: Job, work: &Work) -> u32 {
        let parser = &work.parser;
        let status = parser.status();
        let outcome = Outcome::of_status(status);
        if outcome != Outcome::Ok {
            warn!("push: backend answered {=u16}", status);
        }
        let now = clock::now_uptime();
        let random = self.rng.random();
        match job {
            Job::Cursor(machine) => {
                let answer: core::result::Result<Option<Identity>, Outcome> = match outcome {
                    Outcome::Ok => json::parse_cursor(parser.body()).ok_or(Outcome::ProtocolError),
                    other => Err(other),
                };
                if let Ok(cursor) = answer {
                    info!(
                        "push: machine {=u16}: {}",
                        machine,
                        if cursor.is_some() {
                            "resuming after the backend's cursor"
                        } else {
                            "the backend has nothing yet"
                        }
                    );
                }
                self.delivery.cursor_read(machine, answer, now, random)
            }
            Job::Heartbeat { machine, .. } => {
                if outcome == Outcome::Ok {
                    self.heartbeat.answered(machine, now);
                    info!("push: heartbeat for machine {=u16}", machine);
                }
                self.delivery.heartbeat_settled(outcome, now, random)
            }
            Job::Batch => {
                let answer: core::result::Result<Ack, Outcome> = match outcome {
                    // A 2xx means stored whatever its body says.
                    Outcome::Ok => Ok(json::parse_ack(parser.body()).unwrap_or_else(|| {
                        warn!("push: unreadable 2xx body");
                        Ack::default()
                    })),
                    other => Err(other),
                };
                if answer.is_ok() {
                    self.heartbeat.batch_accepted(work.batch.machine, now);
                }
                let settled = self.delivery.settle(&work.batch, answer, now, random);
                if let Some(seq) = settled.signals_through {
                    critical_section::with(|cs| SIGNALS.borrow_ref_mut(cs).settle_through(seq));
                }
                settled.wait_secs
            }
        }
    }
}

/// The machine a heartbeat names: the one in range, else the last on record.
fn heartbeat_machine() -> Option<u16> {
    metrics::snapshot()
        .machine
        .map(|m| m.serial)
        .or_else(|| critical_section::with(|cs| LEDGER.borrow_ref(cs).newest()))
}

/// Lengths of a rendered request.
#[derive(Clone, Copy)]
struct Rendered {
    head_len: usize,
    body_len: usize,
}

/// Writes one rendered request and reads its response into `parser`.
/// Returns whether the connection may carry another request.
async fn exchange<S: Connection>(
    stream: &mut S,
    buf: &mut [u8],
    request: Rendered,
    parser: &mut ResponseParser,
) -> core::result::Result<bool, Outcome> {
    let io = |_| Outcome::NetworkError;
    stream
        .write_all(&buf[..request.head_len])
        .await
        .map_err(io)?;
    stream
        .write_all(&buf[HEAD_LEN..HEAD_LEN + request.body_len])
        .await
        .map_err(io)?;
    stream.flush().await.map_err(io)?;

    loop {
        let n = stream.read(&mut buf[..]).await.map_err(io)?;
        if n == 0 {
            parser.finish().map_err(|_| Outcome::NetworkError)?;
            return Ok(false);
        }
        let used = parser.feed(&buf[..n]).map_err(|e| {
            warn!("push: unreadable response: {}", e);
            Outcome::ProtocolError
        })?;
        if parser.is_done() {
            // Bytes past the response were not asked for.
            return Ok(parser.reusable() && used == n);
        }
    }
}
