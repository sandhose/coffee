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
//! # Memory
//!
//! No heap. About 6 KiB of `.bss`, which comes off the CPU0 stack (see the
//! table in `bsp::init`): the request buffer ([`REQUEST_LEN`]: head plus the
//! worst-case body), the response parser (384 B), the TCP socket's two 512 B
//! buffers, the signal queue ([`SIGNAL_QUEUE`] entries) and the task's future
//! (about 2 KiB), which holds the batch in flight and either a ring pass or
//! its outcome.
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

use core::cell::RefCell;
use core::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use coffee_core::push::delivery::{Batch, Delivery, Result as Outcome, ScanOutcome, State, Stats};
use coffee_core::push::endpoint::Endpoint;
use coffee_core::push::http::{self, Request, ResponseParser};
use coffee_core::push::json::{self, Ack};
use coffee_core::push::ledger::Ledger;
use coffee_core::push::signal::{AlertEdges, SignalItem, SignalKind, SignalQueue};
use coffee_core::push::{Identity, delivery::BATCH_SIGNALS, delivery::WORST_BODY};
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
use static_cell::ConstStaticCell;

use self::connector::{Connection, Connector, TcpConnector};
use crate::status::SystemStatus;
use crate::storage::Rings;
use crate::{clock, config, history, metrics};

/// Signals held while they wait to be sent.
pub const SIGNAL_QUEUE: usize = 12;

/// Room for the request head: request line, `Host`, the bearer token (at most
/// 64 bytes, see [`config::Key::max_len`]) and the two content headers.
const HEAD_LEN: usize = 320;

/// The request buffer: head, then body. The response is read through it too.
pub const REQUEST_LEN: usize = HEAD_LEN + WORST_BODY;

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

/// Raised when there may be something new to send.
static NUDGE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Machine-serial changes, from the Baseline ring.
static LEDGER: CsMutex<RefCell<Ledger>> = CsMutex::new(RefCell::new(Ledger::new()));

/// Unsent alert and status transitions.
static SIGNALS: CsMutex<RefCell<SignalQueue<SIGNAL_QUEUE>>> =
    CsMutex::new(RefCell::new(SignalQueue::new()));

/// Turns alert masks into per-bit transitions.
static ALERTS: CsMutex<RefCell<AlertEdges>> = CsMutex::new(RefCell::new(AlertEdges::new()));

/// The last status queued, as `SystemStatus as u8`; [`NO_STATUS`] before the
/// first.
static LAST_STATUS: AtomicU8 = AtomicU8::new(NO_STATUS);
const NO_STATUS: u8 = u8::MAX;

/// This boot's signal run id, drawn from the hardware RNG when the task
/// starts (the radios are up by then, so the RNG has its entropy source).
static RUN: AtomicU32 = AtomicU32::new(0);

/// What `/metrics` shows.
static STATS: CsMutex<RefCell<Stats>> = CsMutex::new(RefCell::new(Stats::new(State::Disabled)));

/// The request buffer and the response parser.
struct Buffers {
    request: [u8; REQUEST_LEN],
    parser: ResponseParser,
}

static BUFFERS: ConstStaticCell<Buffers> = ConstStaticCell::new(Buffers {
    request: [0; REQUEST_LEN],
    parser: ResponseParser::new(),
});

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

/// Queues the alert bits that changed. Call with every trusted alert mask;
/// a mask equal to the last one queues nothing.
pub fn observe_alerts(mask: u64) {
    let now = clock::now_uptime();
    let queued = critical_section::with(|cs| {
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

/// Queues a status transition. Called by [`crate::status::set`] on every
/// publish; a status equal to the last one queues nothing.
pub fn observe_status(status: SystemStatus) {
    if LAST_STATUS.swap(status as u8, Ordering::Relaxed) == status as u8 {
        return;
    }
    let now = clock::now_uptime();
    critical_section::with(|cs| {
        SIGNALS
            .borrow_ref_mut(cs)
            .push(now, SignalKind::Status(status.wire_name()))
    });
    NUDGE.signal(());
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
    critical_section::with(|cs| *STATS.borrow_ref_mut(cs) = stats);
}

fn set_state(state: State) {
    critical_section::with(|cs| STATS.borrow_ref_mut(cs).state = state);
}

/// Pushes to the provisioned backend for as long as the board runs.
///
/// Returns at once, leaving a state on `/metrics`, when nothing is provisioned
/// (`disabled`), the URL does not parse (`bad_endpoint`) or no connector
/// serves its scheme (`no_connector`). Spawn once, after the radios.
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
    let mut connector = TcpConnector::new(stack);
    if connector.scheme() != endpoint.scheme {
        warn!(
            "push: no connector for {} in this build, not pushing",
            endpoint.scheme
        );
        set_state(State::NoConnector);
        return;
    }
    info!(
        "push: pushing to {}:{}{}",
        endpoint.host, endpoint.port, endpoint.prefix
    );
    let buffers = BUFFERS.take();
    let mut pusher = Pusher {
        delivery: Delivery::new(),
        batch: Batch::default(),
        endpoint,
        token,
        rings,
        rng: Rng::new(),
    };
    pusher.run(stack, &mut connector, buffers).await;
}

/// What a drain session ended with.
enum End {
    /// Nothing left to send.
    Drained,
    /// Start another session at once (the server closed the connection).
    Again,
    /// Wait this long before the next attempt.
    Wait(u32),
}

/// One request to make.
#[derive(Clone, Copy)]
enum Work {
    /// `GET /v1/cursor` for this machine.
    Cursor(u16),
    /// `POST /v1/events` with [`Pusher::batch`].
    Batch,
}

struct Pusher {
    delivery: Delivery,
    /// The batch in flight, which [`Work::Batch`] refers to.
    batch: Batch,
    endpoint: Endpoint<'static>,
    token: &'static str,
    rings: Option<Rings>,
    rng: Rng,
}

impl Pusher {
    async fn run<C: Connector>(
        &mut self,
        stack: Stack<'static>,
        connector: &mut C,
        buffers: &mut Buffers,
    ) -> ! {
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
            let end = self.session(connector, buffers).await;
            match end {
                End::Drained => {
                    if self.delivery.stats().state == State::Sending {
                        self.delivery.set_state(State::Idle);
                    }
                    publish(&self.delivery);
                    let _ = select(NUDGE.wait(), Timer::after(RESCAN_INTERVAL)).await;
                }
                End::Again => publish(&self.delivery),
                End::Wait(secs) => {
                    publish(&self.delivery);
                    Timer::after(Duration::from_secs(u64::from(secs))).await;
                }
            }
        }
    }

    /// Sends request after request over one connection until there is
    /// nothing left, the connection ends, or a failure asks for a wait.
    async fn session<C: Connector>(&mut self, connector: &mut C, buffers: &mut Buffers) -> End {
        let Some(mut work) = self.next_work().await else {
            return End::Drained;
        };
        let connecting = connector.connect(self.endpoint.host, self.endpoint.port);
        let mut conn = match with_timeout(CONNECT_TIMEOUT, connecting).await {
            Ok(Ok(conn)) => conn,
            Ok(Err(e)) => {
                warn!("push: cannot connect: {}", e);
                return End::Wait(self.failed(work, Outcome::NetworkError));
            }
            Err(_) => {
                warn!("push: connect timed out");
                return End::Wait(self.failed(work, Outcome::NetworkError));
            }
        };
        loop {
            let Some(request) = self.render(work, &mut buffers.request) else {
                return End::Wait(self.failed(work, Outcome::ProtocolError));
            };
            buffers.parser = ResponseParser::new();
            let exchanged = with_timeout(
                EXCHANGE_TIMEOUT,
                exchange(
                    &mut conn,
                    &mut buffers.request,
                    request,
                    &mut buffers.parser,
                ),
            )
            .await;
            let reusable = match exchanged {
                Ok(Ok(reusable)) => reusable,
                Ok(Err(outcome)) => return End::Wait(self.failed(work, outcome)),
                Err(_) => {
                    warn!("push: request timed out");
                    return End::Wait(self.failed(work, Outcome::NetworkError));
                }
            };
            let wait = self.answered(work, &buffers.parser);
            publish(&self.delivery);
            if wait > 0 {
                let _ = with_timeout(CLOSE_TIMEOUT, conn.close()).await;
                return End::Wait(wait);
            }
            if !reusable {
                let _ = with_timeout(CLOSE_TIMEOUT, conn.close()).await;
                return End::Again;
            }
            match self.next_work().await {
                Some(next) => work = next,
                None => {
                    let _ = with_timeout(CLOSE_TIMEOUT, conn.close()).await;
                    return End::Drained;
                }
            }
        }
    }

    /// The next request: a cursor read while the position is unknown, else
    /// the next batch, or `None` when there is nothing to send.
    async fn next_work(&mut self) -> Option<Work> {
        let live = metrics::snapshot().machine.map(|m| m.serial);
        let mut machines: heapless::Vec<u16, 9> =
            critical_section::with(|cs| LEDGER.borrow_ref(cs).machines().collect());
        if let Some(live) = live
            && !machines.contains(&live)
        {
            let _ = machines.push(live);
        }
        if let Some(machine) = self.delivery.cursor_needed(machines.iter().copied()) {
            return Some(Work::Cursor(machine));
        }

        let mut scan = self.read_ring().await;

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
        let batch = &mut self.batch;
        history::with_detail(|history| {
            if let Some(scan) = scan.as_mut() {
                for candidate in scan.candidates.iter_mut() {
                    candidate.date(history);
                }
            }
            critical_section::with(|cs| {
                let ledger = LEDGER.borrow_ref(cs);
                *batch = delivery.prepare(
                    scan.as_ref(),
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
        (!self.batch.is_empty()).then_some(Work::Batch)
    }

    /// Reads the Events ring from the position, when there is one to read
    /// from. Its own future, so that the task's memory never holds the pass
    /// and its outcome at once.
    async fn read_ring(&mut self) -> Option<ScanOutcome> {
        let rings = self.rings?;
        let mut pass = self.delivery.scan()?;
        if rings.read_events(|view| pass.offer(view)).await {
            Some(pass.finish())
        } else {
            warn!("push: the events ring could not be read");
            None
        }
    }

    /// Renders `work` into `buf`: the head at the front, the body from
    /// [`HEAD_LEN`]. `None` if it does not fit, which the sizes rule out.
    fn render(&self, work: Work, buf: &mut [u8; REQUEST_LEN]) -> Option<Rendered> {
        let (head, body) = buf.split_at_mut(HEAD_LEN);
        let (request, body_len) = match work {
            Work::Cursor(machine) => (Request::Cursor { machine }, 0),
            Work::Batch => {
                let batch = &self.batch;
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
    fn failed(&mut self, work: Work, outcome: Outcome) -> u32 {
        let now = clock::now_uptime();
        let random = self.rng.random();
        let wait = match work {
            Work::Cursor(machine) => self
                .delivery
                .cursor_read(machine, Err(outcome), now, random),
            Work::Batch => {
                self.delivery
                    .settle(&self.batch, Err(outcome), now, random)
                    .wait_secs
            }
        };
        publish(&self.delivery);
        wait
    }

    /// Settles a request from its parsed response; returns the wait.
    fn answered(&mut self, work: Work, parser: &ResponseParser) -> u32 {
        let status = parser.status();
        let outcome = Outcome::of_status(status);
        if outcome != Outcome::Ok {
            warn!("push: backend answered {=u16}", status);
        }
        let now = clock::now_uptime();
        let random = self.rng.random();
        match work {
            Work::Cursor(machine) => {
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
            Work::Batch => {
                let answer: core::result::Result<Ack, Outcome> = match outcome {
                    // A 2xx means stored whatever its body says.
                    Outcome::Ok => Ok(json::parse_ack(parser.body()).unwrap_or_else(|| {
                        warn!("push: unreadable 2xx body");
                        Ack::default()
                    })),
                    other => Err(other),
                };
                let settled = self.delivery.settle(&self.batch, answer, now, random);
                if let Some(seq) = settled.signals_through {
                    critical_section::with(|cs| SIGNALS.borrow_ref_mut(cs).settle_through(seq));
                }
                settled.wait_secs
            }
        }
    }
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
    buf: &mut [u8; REQUEST_LEN],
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
