//! An HTTP/1.1 server exposing [`crate::metrics`], built on [`edge_http`].
//!
//! This replaced a hand-rolled server that ran [`WORKERS`] independent
//! [`embassy_net::tcp::TcpSocket`]s, each looping over
//! `accept` -> serve one request -> `abort`. That worked, but it conflated two
//! jobs — *being available to accept* and *serving a request* — in one socket:
//! while a listener was writing a response its socket was not listening, so a
//! browser opening the page plus a favicon plus a retried tab could still
//! outrun the pool and collect RSTs. smoltcp (and therefore `embassy-net`) has
//! no kernel accept backlog: a SYN that arrives with no socket sitting in
//! `accept` is refused, not queued.
//!
//! [`edge_http`]'s [`Server::run_with_socket_queue`] separates the two:
//!
//! - [`SOCKET_QUEUE`] *acceptor* tasks each sit in `accept()` on [`PORT`],
//!   which is the software accept backlog smoltcp lacks. An acceptor hands the
//!   accepted socket to a queue and is done with it.
//! - [`WORKERS`] *worker* tasks pull sockets off that queue and run the
//!   request/response cycle. A busy worker no longer costs us a listening
//!   socket, so a burst is absorbed (queued) instead of refused.
//! - A worker signals *the acceptor that produced the socket* once it is done,
//!   and only then does that acceptor accept again. That is what caps the
//!   number of live sockets at [`SOCKET_QUEUE`] rather than
//!   `SOCKET_QUEUE + WORKERS` — see `SOCKET_COUNT` in [`crate::net`], which
//!   must provision for exactly that peak or `TcpSocket::new` panics at boot.
//!
//! Everything runs inside a single [`serve`] task; `run_with_socket_queue`
//! multiplexes the acceptor and worker futures itself, so there is no task
//! pool and no per-instance `id` any more.
//!
//! # Routing
//!
//! - `GET /metrics` and `GET /` both render [`crate::metrics::render`]. The
//!   scraper only ever asks for `/metrics` (and that is what the DNS-SD `path`
//!   TXT key advertises, see [`crate::mdns`]); `/` is there so that typing
//!   `http://coffee.local/` into a browser shows something useful.
//! - `GET /history.bin` dumps the brew-history rings as raw flash bytes; see
//!   [`serve_history`]. Registered only when a token was compiled in.
//! - Any other path: `404`, with a one-line body.
//! - A known path with a method other than `GET`: `405` plus `Allow: GET`.
//! - A query string is ignored on the metrics paths (`/metrics?debug=1` still
//!   serves metrics); `/history.bin` reads `?ring=` out of it.
//!
//! # `GET /history.bin`
//!
//! A debugging endpoint, and deliberately the dumbest thing that works: it
//! copies the three ring regions out of flash byte for byte, so the on-flash
//! layout can be verified with a hex editor and an offline decoder *before* any
//! decoder runs on the device at boot (STATS.md's step 5 gates step 6 on
//! exactly this).
//!
//! ```text
//! GET /history.bin                 -> all three rings, in Ring order
//! GET /history.bin?ring=hourly     -> just that one (hourly|baseline|events)
//! Authorization: Bearer $HISTORY_TOKEN
//! ```
//!
//! The body is a concatenation of `(header, contents)` pairs, one per ring, all
//! integers little-endian:
//!
//! ```text
//! 0..4    magic         "JRB1" — the framing's own version, not the records'
//! 4       ring id       0 hourly, 1 baseline, 2 events (`storage::Ring`)
//! 5       layout        `storage::LAYOUT_VERSION`, i.e. which sub-layout wrote it
//! 6..8    reserved      0
//! 8..12   flash offset  absolute address of the region on the chip
//! 12..16  length        bytes of region content that follow
//! ```
//!
//! The dumped region **includes each ring's identity sector**, so the first
//! 4 KiB of every ring is the identity record followed by erased flash and the
//! ring proper starts at `+0x1000`. That is on purpose: the identity is what
//! says which layout version wrote the bytes, and an offline decoder wants to
//! check it before believing anything after it.
//!
//! Auth is mandatory and compile-time: the token comes from
//! `option_env!("HISTORY_TOKEN")`, and with it unset the route is not registered
//! at all (`404`), the same rule OTA.md sets for `POST /update`. The endpoint
//! binds the same `0.0.0.0:80` as everything else, i.e. it is LAN-exposed, and
//! half a megabyte of flash contents is not something to hand out unauthenticated.
//! `initiate_response` drains the request body before writing the response —
//! a `GET` has none, so unlike a future `POST /update` this needs no care.
//!
//! Streaming is chunked through one small `align(4)` static, taking the flash
//! lock per chunk and yielding between chunks. Holding it for the whole ~1.5 s
//! response would starve the history task's pushes and, worse, pin interrupts
//! off for far longer than any single ROM call needs to be.
//!
//! Responses carry `Connection: Close`: with [`WORKERS`] workers, letting a
//! keep-alive connection idle in a worker would starve the next client for
//! more than it saves a 30-second scraper in handshakes.
//!
//! # Dual stack, one listener
//!
//! The stack runs IPv4 and IPv6 side by side (see [`crate::net`]), and this
//! server answers on both without a second acceptor, a second buffer pool or a
//! second `embassy-net` socket slot. The reason is in the two layers under it:
//!
//! - `edge-nal-embassy`'s `to_emb_bind_socket` maps *any* unspecified bind
//!   address — `0.0.0.0` as much as `::` — to an
//!   `embassy_net::IpListenEndpoint` with `addr: None`, i.e. a port-only
//!   listen endpoint.
//! - smoltcp's `TcpSocket::accepts` treats `addr: None` as "any destination
//!   address", so a SYN to the DHCPv4 address and one to the SLAAC address
//!   both match the same listening socket.
//!
//! So the family really is not chosen here at all; what would need a second
//! listener is binding a *specific* address, which this server has no reason
//! to do. IPv6 costs nothing beyond the wider `IpAddress` enum smoltcp uses
//! once `proto-ipv6` is on.
//!
//! # Buffers
//!
//! All buffers are `static` rather than task-local, to keep the [`serve`]
//! task's future small:
//!
//! - [`SOCKET_QUEUE`] x ([`RX_BUF_LEN`] + [`TX_BUF_LEN`]) of TCP buffers, in
//!   the [`TcpBuffers`] pool `edge-nal-embassy` allocates sockets from.
//! - [`WORKERS`] x [`HEADER_BUF_LEN`] of request-header work area, owned by
//!   [`Server`].
//! - One [`BODY_LEN`] response body, shared behind a mutex rather than one per
//!   worker: it saves `(WORKERS - 1) * BODY_LEN` of `.bss`, and the lock is
//!   only held for a render plus a write, which the acceptor's IO timeout
//!   bounds.
//!
//! # Watchdog liveness
//!
//! [`Metrics::handle`] stamps [`crate::wdt::stamp_http`] once per request, so
//! the watchdog feeder's notion of "the HTTP server is alive" is really "the
//! HTTP server has answered a request recently" — indistinguishable from
//! "nobody has scraped `/metrics` in a while". `wdt::HTTP_GRACE_SECS` is kept
//! generous specifically so a quiet scrape target does not reboot the board
//! on its own; there is no cheap alternative liveness signal to stamp from
//! instead, since [`serve`] spends essentially all of its time inside
//! `run_with_socket_queue`, with no periodic checkpoint of its own to hook.

use core::fmt::{Debug, Display, Write as _};
use core::net::{IpAddr, Ipv4Addr, SocketAddr};

use defmt::{Debug2Format, Display2Format, info, warn};
use edge_http::Method;
use edge_http::io::Error as HttpError;
use edge_http::io::server::{Connection, Handler, Server};
use edge_nal::{TcpBind, TcpSplit, WithTimeout};
use edge_nal_embassy::{Tcp, TcpBuffers};
use embassy_futures::yield_now;
use embassy_net::Stack;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_time::{Duration, Timer};
use embedded_io_async::{Read, Write};
use heapless::String;
use static_cell::ConstStaticCell;

use crate::metrics;
use crate::storage::{self, Ring, Rings};

/// Port the metrics endpoint listens on.
pub const PORT: u16 = 80;

/// Worker tasks running the request/response cycle, i.e. how many requests are
/// served concurrently.
///
/// Three, as many as the old listener pool had sockets: one for the scraper and
/// two for whatever a human's browser does alongside it. Each worker future
/// costs a [`HEADER_BUF_LEN`] work area plus its own `MAX_HEADERS`-entry
/// header table, so this is the expensive knob; the cheap one is
/// [`SOCKET_QUEUE`].
pub const WORKERS: usize = 3;

/// Acceptor tasks, queue depth, **and** the peak number of live TCP sockets —
/// `edge-http` uses one number for all three.
///
/// Eight (the crate's own default) buys the accept backlog smoltcp does not
/// have: five connections can sit queued while [`WORKERS`] are being served,
/// so a browser burst is delayed rather than refused. The cost is
/// [`RX_BUF_LEN`] + [`TX_BUF_LEN`] of `.bss` per slot and one `embassy-net`
/// socket slot per slot.
///
/// Must be `>= WORKERS` (otherwise the queue cannot decouple anything) and
/// `<=` the stack's socket pool (`SOCKET_COUNT` in [`crate::net`] provisions
/// for it); `run_with_socket_queue` documents both as hard requirements.
pub const SOCKET_QUEUE: usize = 8;

/// TCP receive buffer, per queued socket. A scrape request is a few hundred
/// bytes at most.
const RX_BUF_LEN: usize = 1024;
/// TCP transmit buffer, per queued socket. Smaller than a full response is
/// fine: writes block until the window frees up.
const TX_BUF_LEN: usize = 2048;
/// Rendered response body. The alert gauge alone is ~20 always-rendered series
/// at ~85 bytes each on top of the counters, which no longer leaves 64 product
/// counters room in 4 KiB; [`metrics::render`] truncates and warns rather than
/// overflowing. Shared by all workers (see the module docs).
///
/// Measured (`coffee_core::render`'s `the_body_fits_the_firmware_buffer`):
/// ~7.3 KiB for a three-product machine, ~8.4 KiB at 24 products, of which
/// ~1.2 KiB is the derived history block added in STATS.md's step 4 and ~0.8 KiB
/// the ring push/error counters added in step 5. 8 KiB therefore *just* held a
/// realistic machine and had nothing left for the 63 the stats blob can carry.
/// 12 KiB is 4 KiB of `.bss` against 512 KiB of HP SRAM, and it buys back the
/// margin — worth it, because the failure mode here is a silently incomplete
/// exposition rather than an error. ~3.6 KiB of that margin is still unspent.
const BODY_LEN: usize = 12_288;
/// Per-worker work area `edge-http` parses the request head into. The whole
/// header block must fit; 2 KiB (the crate default) holds a chatty browser's
/// request with room to spare.
const HEADER_BUF_LEN: usize = 2048;
/// Per-worker header-table size. `edge-http` defaults to 64, which is 2 KiB of
/// `(&str, &str)` per worker future for no benefit: a scrape sends ~5 headers
/// and Chrome ~18. Exceeding it fails the request, so keep real headroom.
const MAX_HEADERS: usize = 32;

/// Longest request path we log.
const MAX_LOGGED_PATH: usize = 96;

/// Per-IO-operation timeout on an accepted socket, via [`WithTimeout`]. Drops a
/// connection that stops making progress rather than pinning a worker (and the
/// shared body buffer) forever.
const IO_TIMEOUT_MS: u32 = 10_000;
/// How long a connection may sit without sending a request before it is closed.
/// Since every response says `Connection: Close`, this only ever applies to the
/// first request, which is exactly the "connected and went quiet" case worth
/// reaping.
const IDLE_TIMEOUT_MS: u32 = 5_000;
/// Backoff before restarting the server, so a persistent failure cannot spin.
const RESTART_DELAY: Duration = Duration::from_secs(1);

/// Paths that serve metrics.
const METRICS_PATHS: [&str; 2] = ["/metrics", "/"];
/// The raw ring dump (see the module docs).
const HISTORY_PATH: &str = "/history.bin";
/// Prometheus text format v0.0.4.
const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";
const NOT_FOUND_BODY: &str = "not found; try /metrics\n";
const NOT_ALLOWED_BODY: &str = "method not allowed; GET only\n";
const UNAUTHORIZED_BODY: &str = "unauthorized\n";
const BAD_RING_BODY: &str = "unknown ring; try ?ring=hourly|baseline|events\n";

/// Bearer token for [`HISTORY_PATH`], baked in at build time:
///
/// ```sh
/// HISTORY_TOKEN=$(openssl rand -hex 16) cargo build --release
/// ```
///
/// `None` — the default — means the route does not exist at all, which is the
/// only safe default for an endpoint that hands out flash contents on a
/// co-working LAN. (Like `WIFI_SSID`, this is not wired to a
/// `cargo:rerun-if-env-changed`, so `touch src/http.rs` after changing it.)
const HISTORY_TOKEN: Option<&str> = option_env!("HISTORY_TOKEN");

/// Bytes of [`serve_history`]'s per-ring header (see the module docs).
const DUMP_HEADER_LEN: usize = 16;
/// Magic word starting each per-ring header. Bump the digit if the framing
/// changes; it is the dump's own version, unrelated to the record format's.
const DUMP_MAGIC: [u8; 4] = *b"JRB1";
/// Flash bytes per read while streaming a dump.
///
/// A multiple of 4 because esp-storage's `READ_SIZE` is 4 and both the offset
/// and the length must respect it. Big enough that a 256 KiB ring is 256 reads
/// rather than thousands, small enough that one read is one short interrupt-off
/// ROM window — the property the whole storage module is arranged around.
const DUMP_CHUNK_LEN: usize = 1024;

/// The one response body, shared by all [`WORKERS`] workers.
///
/// A [`CriticalSectionRawMutex`] because this is a `static` and therefore has
/// to be `Sync`; it is only ever contended between tasks on the one executor,
/// so the cost is a disabled-interrupt window around the lock bookkeeping.
static BODY: Mutex<CriticalSectionRawMutex, [u8; BODY_LEN]> = Mutex::new([0; BODY_LEN]);

/// Staging buffer for [`serve_history`]'s flash reads.
///
/// `align(4)` so esp-storage reads straight into it instead of bouncing through
/// its hidden 4 KiB `FlashSectorBuffer` stack frame. Its own (much smaller)
/// static rather than a slice of [`BODY`], because a `[u8; N]` static has no
/// alignment guarantee at all and because a dump must not lock out `/metrics`.
static DUMP_BUF: Mutex<CriticalSectionRawMutex, DumpBuf> = Mutex::new(DumpBuf([0; DUMP_CHUNK_LEN]));

/// See [`DUMP_BUF`].
#[repr(align(4))]
struct DumpBuf([u8; DUMP_CHUNK_LEN]);

/// Which rings a `/history.bin` request asked for.
#[derive(Clone, Copy)]
enum Selection {
    /// No `ring=` parameter: every ring, in [`Ring::ALL`] order.
    All,
    /// One named ring.
    One(Ring),
    /// A `ring=` value that names nothing — a `400`, not a silent "all".
    Unknown,
}

/// What a request resolved to, decided while the request headers are still
/// borrowed and carried out afterwards.
#[derive(Clone, Copy)]
enum Route {
    /// `/metrics` or `/`.
    Metrics,
    /// `/history.bin`: the rings to read (carried here so the response path has
    /// no impossible `None` to handle), what was asked for, and whether the
    /// request may have it.
    History {
        rings: Rings,
        selection: Selection,
        authorized: bool,
    },
    /// Anything else — including `/history.bin` on a build with no token, or
    /// with no usable rings.
    Unknown,
}

/// Serves the metrics endpoint on [`PORT`] forever.
///
/// Runs independently of the BLE polling loop: it answers from the last
/// published snapshot, whatever the machine or the Wi-Fi link are doing.
///
/// `rings` is [`crate::storage::init`]'s handle, used only by `/history.bin`;
/// `None` (no usable `stats` partition) simply takes that route off the table.
#[embassy_executor::task]
pub async fn serve(stack: Stack<'static>, rings: Option<Rings>) {
    // `ConstStaticCell` rather than `StaticCell`: both are const-initialized,
    // so they live in .bss from the start instead of being built on the stack
    // and moved in. A cell rather than a bare `static` because neither type is
    // `Sync` (`TcpBuffers` is a single-threaded pool of `Cell`s, `Server` hands
    // out `&mut` into its buffer array).
    static SOCKET_BUFS: ConstStaticCell<TcpBuffers<SOCKET_QUEUE, TX_BUF_LEN, RX_BUF_LEN>> =
        ConstStaticCell::new(TcpBuffers::new());
    static SERVER: ConstStaticCell<Server<WORKERS, HEADER_BUF_LEN, MAX_HEADERS>> =
        ConstStaticCell::new(Server::new());

    let tcp = Tcp::new(stack, SOCKET_BUFS.take());
    let server = SERVER.take();
    // Unspecified because `embassy-net` has exactly one interface, so there is
    // nothing to pick between — and because an unspecified bind address is
    // what makes this a dual-stack listener (see the module docs). Spelled
    // `0.0.0.0` rather than `::` purely because it is the same thing one layer
    // down and this is the family that matters most; neither commits the
    // acceptor to one family.
    let local = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), PORT);

    loop {
        // Nothing is bound yet at this point: `edge-nal-embassy` only records
        // the address here and creates a socket per `accept()`. It can only
        // fail on an address family the stack was not built with.
        let acceptor = match tcp.bind(local).await {
            Ok(acceptor) => acceptor,
            Err(e) => {
                warn!("http: could not bind port {=u16}: {}", PORT, e);
                Timer::after(RESTART_DELAY).await;
                continue;
            }
        };

        info!(
            "http: metrics endpoint listening on port {=u16}, IPv4 + IPv6 ({=usize} workers, \
             {=usize} queued sockets), history dump {}",
            PORT,
            WORKERS,
            SOCKET_QUEUE,
            if rings.is_some() && HISTORY_TOKEN.is_some() {
                "enabled"
            } else {
                "disabled"
            }
        );

        // `WithTimeout` on the acceptor is how the accepted sockets get their
        // per-operation timeout: it waits for a connection indefinitely, then
        // hands back an already-wrapped socket.
        let result = server
            .run_with_socket_queue::<_, _, SOCKET_QUEUE>(
                Some(IDLE_TIMEOUT_MS),
                WithTimeout::new(IO_TIMEOUT_MS, acceptor),
                Routes { rings },
            )
            .await;

        // Neither the acceptors nor the workers ever finish on their own, so
        // getting here at all is news.
        match result {
            Ok(()) => warn!("http: server stopped, restarting"),
            Err(e) => warn!("http: server failed: {}, restarting", Debug2Format(&e)),
        }
        Timer::after(RESTART_DELAY).await;
    }
}

/// The one and only route table (see the module docs).
struct Routes {
    /// The history rings, for `/history.bin`.
    rings: Option<Rings>,
}

impl Handler for Routes {
    type Error<E>
        = HttpError<E>
    where
        E: Debug;

    async fn handle<T, const N: usize>(
        &self,
        task_id: impl Display + Copy,
        conn: &mut Connection<'_, T, N>,
    ) -> Result<(), Self::Error<T::Error>>
    where
        T: Read + Write + TcpSplit,
    {
        crate::wdt::stamp_http();

        // Decided up front, and nothing borrowed from `conn` is kept: the
        // response below needs `conn` mutably. That includes the token
        // comparison, which is the only thing that ever looks at a header.
        let (method, route) = {
            let headers = conn.headers()?;
            let (path, query) = split_query(headers.path);

            info!(
                "http[{}]: {} {}",
                Display2Format(&task_id),
                method_name(headers.method),
                clamp_path(path)
            );

            // A missing token, or missing rings, means the route simply does
            // not exist: a 404 rather than a 401, so a prober cannot tell a
            // build with the dump compiled in from one without it.
            let route = match (path, self.rings, HISTORY_TOKEN) {
                (p, _, _) if METRICS_PATHS.contains(&p) => Route::Metrics,
                (HISTORY_PATH, Some(rings), Some(token)) => Route::History {
                    rings,
                    selection: ring_param(query),
                    authorized: bearer_matches(headers.headers.get("Authorization"), token),
                },
                _ => Route::Unknown,
            };

            (headers.method, route)
        };

        match (route, method) {
            (Route::Metrics, Method::Get) => serve_metrics(task_id, conn).await,
            // Checked before the method, so an unauthenticated `POST` learns
            // nothing a `GET` would not.
            (
                Route::History {
                    authorized: false, ..
                },
                _,
            ) => {
                warn!("http[{}]: history dump refused", Display2Format(&task_id));
                respond(
                    conn,
                    401,
                    "Unauthorized",
                    &[("WWW-Authenticate", "Bearer")],
                    UNAUTHORIZED_BODY,
                )
                .await
            }
            (
                Route::History {
                    selection: Selection::Unknown,
                    ..
                },
                Method::Get,
            ) => respond(conn, 400, "Bad Request", &[], BAD_RING_BODY).await,
            (
                Route::History {
                    rings, selection, ..
                },
                Method::Get,
            ) => serve_history(task_id, conn, rings, selection).await,
            (Route::Metrics | Route::History { .. }, _) => {
                respond(
                    conn,
                    405,
                    "Method Not Allowed",
                    &[("Allow", "GET")],
                    NOT_ALLOWED_BODY,
                )
                .await
            }
            (Route::Unknown, _) => respond(conn, 404, "Not Found", &[], NOT_FOUND_BODY).await,
        }
    }
}

/// Splits a request target into its path and its raw query string.
fn split_query(target: &str) -> (&str, Option<&str>) {
    match target.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (target, None),
    }
}

/// Reads `ring=` out of a query string.
///
/// A hand-rolled scan rather than a query parser: this is one optional
/// parameter on one debugging endpoint, and percent-decoding cannot matter
/// because the only accepted values are three ASCII words.
fn ring_param(query: Option<&str>) -> Selection {
    let Some(query) = query else {
        return Selection::All;
    };
    let mut selection = Selection::All;
    for pair in query.split('&') {
        let Some(value) = pair.strip_prefix("ring=") else {
            continue;
        };
        selection = match Ring::from_label(value) {
            Some(ring) => Selection::One(ring),
            None => Selection::Unknown,
        };
    }
    selection
}

/// Whether an `Authorization` header carries exactly `Bearer <expected>`.
///
/// The comparison is constant-time in the token's *contents*: it walks every
/// byte and accumulates differences instead of returning at the first mismatch,
/// so a timing oracle cannot be used to guess the token one byte at a time. The
/// token's *length* is not hidden — that is the standard trade, and the tokens
/// this is used with are fixed-length random hex anyway.
fn bearer_matches(header: Option<&str>, expected: &str) -> bool {
    let Some(offered) = header.and_then(|value| value.strip_prefix("Bearer ")) else {
        return false;
    };
    if offered.len() != expected.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in offered.bytes().zip(expected.bytes()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// Renders the snapshot into the shared [`BODY`] buffer and writes it out.
async fn serve_metrics<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    // Held across the write, so the body is never copied: the acceptor's
    // `IO_TIMEOUT_MS` is what stops a client that stops reading from holding it
    // against the other workers.
    let mut body = BODY.lock().await;
    let len = metrics::render(body.as_mut_slice());

    let mut content_length: String<20> = String::new();
    // Infallible: 20 digits is more than a `usize` on this chip can need.
    let _ = write!(content_length, "{len}");

    conn.initiate_response(
        200,
        Some("OK"),
        &[
            ("Content-Type", CONTENT_TYPE),
            ("Content-Length", &content_length),
            ("Connection", "Close"),
        ],
    )
    .await?;
    conn.write_all(&body[..len]).await?;

    info!(
        "http[{}]: 200, {=usize} bytes of metrics",
        Display2Format(&task_id),
        len
    );

    Ok(())
}

/// Streams the raw contents of the selected rings (see the module docs for the
/// framing).
///
/// Nothing here parses a record: the point of this endpoint is to get the bytes
/// off the device *before* trusting any decoder with them, so the only thing it
/// knows about the rings is where they are and how long they are.
async fn serve_history<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
    rings: Rings,
    selection: Selection,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    let selected: &[Ring] = match selection {
        Selection::All => &Ring::ALL,
        // `Selection::Unknown` never reaches here: the caller answers it 400.
        Selection::One(ref ring) => core::slice::from_ref(ring),
        Selection::Unknown => &[],
    };

    let total: usize = selected
        .iter()
        .map(|ring| DUMP_HEADER_LEN + ring.size() as usize)
        .sum();

    let mut content_length: String<20> = String::new();
    // Infallible: 20 digits is more than a `usize` on this chip can need.
    let _ = write!(content_length, "{total}");

    conn.initiate_response(
        200,
        Some("OK"),
        &[
            ("Content-Type", "application/octet-stream"),
            ("Content-Length", &content_length),
            ("Connection", "Close"),
        ],
    )
    .await?;

    // Held for the whole response, unlike the flash lock inside the loop: this
    // buffer is only ever wanted by another dump, and two dumps at once would
    // be two competing streams of interrupt-off reads anyway.
    let mut chunk = DUMP_BUF.lock().await;

    for &ring in selected {
        conn.write_all(&dump_header(ring)).await?;

        let mut at = 0;
        while at < ring.size() {
            let len = DUMP_CHUNK_LEN.min((ring.size() - at) as usize);
            // One lock, one ROM read, one release — the per-operation locking
            // the storage module is built for. A failure mid-body cannot be
            // corrected (the Content-Length is already out), so the connection
            // is dropped and the client sees a truncated body, which is the
            // honest signal.
            if let Err(e) = rings.read_region(ring, at, &mut chunk.0[..len]).await {
                warn!(
                    "http[{}]: {} dump failed at +0x{=u32:06x}: {}",
                    Display2Format(&task_id),
                    ring,
                    at,
                    e
                );
                return Err(HttpError::IncompleteBody);
            }
            conn.write_all(&chunk.0[..len]).await?;
            at += len as u32;
            // `YieldingAsync` yields after a write and between erased sectors,
            // but *not* after a read, so a few hundred reads back to back would
            // be one uninterruptible poll without this.
            yield_now().await;
        }
    }

    info!(
        "http[{}]: 200, {=usize} bytes of raw history",
        Display2Format(&task_id),
        total
    );

    Ok(())
}

/// The 16-byte header preceding a ring's contents (see the module docs).
fn dump_header(ring: Ring) -> [u8; DUMP_HEADER_LEN] {
    let mut header = [0u8; DUMP_HEADER_LEN];
    header[..4].copy_from_slice(&DUMP_MAGIC);
    header[4] = ring as u8;
    header[5] = storage::LAYOUT_VERSION;
    header[8..12].copy_from_slice(&(storage::STATS_OFFSET + ring.offset()).to_le_bytes());
    header[12..16].copy_from_slice(&ring.size().to_le_bytes());
    header
}

/// Sends a short `text/plain` response with an explicit status.
async fn respond<T, const N: usize>(
    conn: &mut Connection<'_, T, N>,
    status: u16,
    reason: &str,
    extra_headers: &[(&str, &str)],
    body: &str,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    let mut content_length: String<20> = String::new();
    // Infallible, as above.
    let _ = write!(content_length, "{}", body.len());

    // `heapless::Vec` rather than a slice concatenation: `initiate_response`
    // wants one contiguous header list, and the only caller with extras has
    // exactly one.
    let mut headers: heapless::Vec<(&str, &str), 4> = heapless::Vec::new();
    // Infallible: three fixed headers plus at most one extra.
    let _ = headers.push(("Content-Type", "text/plain; charset=utf-8"));
    let _ = headers.push(("Content-Length", &content_length));
    let _ = headers.push(("Connection", "Close"));
    let _ = headers.extend_from_slice(extra_headers);

    conn.initiate_response(status, Some(reason), &headers)
        .await?;
    conn.write_all(body.as_bytes()).await?;

    warn!("http: {=u16} {}", status, reason);

    Ok(())
}

/// `edge_http::Method::as_str` is private, and `defmt` cannot format a
/// `Display`-only type without going through [`Display2Format`]; the two
/// methods worth naming are cheaper spelled out.
fn method_name(method: Method) -> &'static str {
    match method {
        Method::Get => "GET",
        Method::Head => "HEAD",
        Method::Post => "POST",
        _ => "<other>",
    }
}

/// The request path, clamped for logging on a UTF-8 boundary.
fn clamp_path(path: &str) -> &str {
    if path.len() <= MAX_LOGGED_PATH {
        return path;
    }

    let mut end = MAX_LOGGED_PATH;
    while end > 0 && !path.is_char_boundary(end) {
        end -= 1;
    }

    &path[..end]
}
