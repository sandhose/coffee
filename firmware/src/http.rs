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
//! - `POST /update` takes a firmware image, `POST /update/revert` asks for the
//!   previous slot back; see [`serve_update`] and [`crate::ota`]. Registered
//!   only when an OTA token is configured *and* the device has OTA slots.
//! - `GET /config` lists the runtime configuration, `POST /config` stores it
//!   and `POST /reboot` puts it into effect; see below and [`crate::config`].
//!   Registered on the same OTA token the update routes use.
//! - Any other path: `404`, with a one-line body.
//! - A known path with the wrong method: `405` plus the `Allow` header for
//!   that path.
//! - A query string is ignored on the metrics paths (`/metrics?debug=1` still
//!   serves metrics).
//!
//! # `POST /update`
//!
//! The upload half of OTA.md's step 3. The engine — pre-checks, sector writes,
//! read-back verification, otadata — is [`crate::ota`]; what lives here is the
//! request: the token, the length, and the awkward business of *refusing*
//! politely.
//!
//! ```text
//! POST /update         body = the espflash `save-image` output
//! POST /update/revert  no body; marks the running slot invalid and reboots
//! Authorization: Bearer $OTA_TOKEN
//! ```
//!
//! Auth is mandatory: the token comes from [`crate::config`] (`nvs`, or
//! `option_env!("OTA_TOKEN")` as the fallback) and with it unset the routes
//! are not registered at all. An endpoint that hands the LAN arbitrary code
//! execution has no business existing by default (see docs/archive/TAILNET.md — the
//! tailnet reaches this port through a subnet router).
//!
//! ## Why rejections bypass `initiate_response`
//!
//! `Connection::initiate_response` **drains what is left of the request body**
//! through a 64-byte buffer before it writes a single byte of the status line
//! — so answering `401` to a megabyte upload would read the whole megabyte
//! first, at 64 bytes a go. Returning `Err` from the handler does not help
//! either: `edge-http` then calls `complete_err`, which drains it just the same
//! on its way to a `500`.
//!
//! So [`refuse`] does the one thing that skips both: [`Connection::unbind`]
//! releases the raw socket (dropping the connection's request state), the
//! status line and body are written to it directly, and the handler returns
//! `Ok`. `edge-http`'s `complete()` then sees a connection in neither request
//! nor response state, does nothing, and closes the socket because
//! `needs_close()` is true for anything unbound. The client gets a real,
//! complete HTTP response and the upload is cut off mid-flight — which is
//! precisely what a rejected upload should look like, and what `curl` reports
//! as the status it was given.
//!
//! Success takes the ordinary path: by then the body has been read to the last
//! byte, so the drain inside `initiate_response` finds nothing and returns
//! immediately.
//!
//! ## The reboot
//!
//! The handler does not reset the board; it asks [`crate::ota::rebooter`] to,
//! and returns. Resetting inside the handler would cut off the very response
//! that says the update worked — `edge-http` writes the body, finishes the
//! response and closes the socket only *after* `handle` returns.
//!
//! # `/config` and `/reboot`
//!
//! The runtime configuration store's HTTP face (CONFIG.md, [`crate::config`]).
//! All three routes are gated on the *OTA* token rather than a fourth one:
//! whoever can push arbitrary firmware can already set any of these values, so
//! a separate token would be a second thing to lose rather than a second wall.
//!
//! ```text
//! GET  /config    Authorization: Bearer $OTA_TOKEN
//! POST /config    Authorization: Bearer $OTA_TOKEN
//!                 body = plain-text `key=value` lines
//! POST /reboot    Authorization: Bearer $OTA_TOKEN
//! ```
//!
//! `GET /config` answers with one line per key, plus where the value in force
//! came from — flash or the compile-time fallback. Secrets are `(set)` or
//! `(unset)` and never their contents; [`crate::config::describe`] is what
//! decides that, so the rule lives with the keys rather than here.
//!
//! `POST /config` takes the dumbest format that survives `curl --data-binary`:
//! one `key=value` per line, split on the *first* `=`, `\r` tolerated, blank
//! lines and `#` comments skipped, and `key=` with nothing after it clearing
//! the key so the compile-time fallback shows through again. **A value
//! therefore cannot contain a newline** — nor any other control character,
//! which [`crate::config::check`] rejects outright. Nothing this configures
//! (an SSID, a passphrase, a hex token, a DNS label) can, and the alternative
//! is a JSON parser in `.bss` for the privilege.
//!
//! The whole body is validated before *anything* is written, so a typo in the
//! third line does not leave the first two applied. It is bounded by
//! [`CONFIG_BODY_MAX`] and requires a `Content-Length`, for the same reason
//! `/update` does — a body that cannot be sized cannot be refused cheaply.
//!
//! Stored values **do not affect the running firmware**; they are read at boot.
//! `POST /reboot` is how that is made to happen without a power cycle, and it
//! goes through the very same [`crate::ota::rebooter`] an `/update` uses — the
//! reset is signalled and performed out of band so the response drains first.
//! It touches no otadata and changes no slot state — the only thing it does
//! besides the reset is what any deliberate reboot does, let the brew history
//! write the record that says when it happened (see [`crate::ota::rebooter`]) —
//! so a board that reboots this way comes back on exactly the image it was
//! running.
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
//!   worker: it saves `(WORKERS - 1) * BODY_LEN` — 24 KiB of `.bss` at three
//!   workers, against a measured worst-case exposition of ~9.4 KiB.
//!
//! The shared buffer is the reason [`RESPONSE_TIMEOUT`] exists. `WithTimeout`
//! bounds a *single* IO operation, not a response: a client that reads a few
//! bytes every nine seconds keeps every individual `write_all` inside
//! [`IO_TIMEOUT_MS`] while holding the body lock for as long as it likes, and
//! the other [`WORKERS`] workers block on that lock. So the whole response
//! phase gets its own deadline, and the lock is released when it expires. One
//! misbehaving client can still delay a scrape by up to `WORKERS *
//! RESPONSE_TIMEOUT`, which is why the number is much smaller than the
//! watchdog's patience.
//!
//! # Watchdog liveness
//!
//! [`crate::wdt::stamp_http`] answers "is the HTTP server alive?", and the
//! honest signal for that is **the acceptor completing an accept**, not a
//! request being served. [`Heartbeat`] wraps the acceptor and stamps on every
//! completed `accept()` — including the ones that time out with no client in
//! sight, since a server sitting in `accept` with nothing to accept is exactly
//! as healthy as a busy one.
//!
//! This used to be stamped from the request handler instead, which made "nobody
//! has scraped `/metrics` in `wdt::HTTP_GRACE_SECS`" indistinguishable from
//! "the server is wedged" — so a Prometheus outage rebooted the board, and
//! during an OTA trial boot that reboot rolled back a perfectly good image.
//!
//! A genuinely wedged server still trips the watchdog, because the stamp
//! requires the acceptor futures to be polled *and* to reach an accept: if
//! [`serve`] stops being polled, or if all [`SOCKET_QUEUE`] slots are parked
//! waiting for workers that never finish, nothing stamps and the MWDT fires.

use core::fmt::{Debug, Display, Write as _};
use core::net::{IpAddr, Ipv4Addr, SocketAddr};
use core::pin::pin;
use core::sync::atomic::{AtomicBool, Ordering};

use defmt::{Debug2Format, Display2Format, debug, info, warn};
use edge_http::Method;
use edge_http::io::Error as HttpError;
use edge_http::io::server::{Connection, Handler, Server};
use edge_nal::{TcpBind, TcpSplit, WithTimeout};
use edge_nal_embassy::{Tcp, TcpBuffers};
use embassy_futures::select::{Either, select};
use embassy_net::Stack;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_time::{Duration, Timer, with_timeout};
use embedded_io_async::{Read, Write};
use heapless::String;
use static_cell::ConstStaticCell;

use crate::config;
use crate::metrics;
use crate::ota::{self, Reject, Updater};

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
/// Rendered response body, shared by all workers (see the module docs).
/// [`metrics::render`] truncates and warns rather than overflowing it.
///
/// The size is `coffee_core::render`'s to choose and not this module's, because
/// that crate is where it can be measured against a rendered body
/// (`the_body_fits_the_firmware_buffer`, which prints both figures) — this is
/// only where the 12 KiB of `.bss`, against 512 KiB of HP SRAM, is spent.
const BODY_LEN: usize = coffee_core::render::BODY_LEN;
/// Per-worker work area `edge-http` parses the request head into. The whole
/// header block must fit; 2 KiB (the crate default) holds a chatty browser's
/// request with room to spare.
const HEADER_BUF_LEN: usize = 2048;
/// Per-worker header-table size. `edge-http` defaults to 64, which is 2 KiB of
/// `(&str, &str)` per worker future for no benefit: a scrape sends ~5 headers
/// and Chrome ~18. Exceeding it fails the request, so keep real headroom.
const MAX_HEADERS: usize = 32;

/// Longest request path we log, and the ceiling on any request-supplied string
/// echoed back in an error body (see [`clamp`]).
const MAX_LOGGED_PATH: usize = 96;

/// Largest `POST /config` body accepted. Every key at its maximum, spelled out
/// with its name, is 392 bytes (60 of names, 320 of values, 12 of `=` and
/// newlines); this leaves room for comments and a repeated key without letting
/// the endpoint become a place to park a kilobyte.
const CONFIG_BODY_MAX: usize = 512;
/// `key=value` lines one request may carry. [`config::Key::ALL`] plus slack — a
/// request that repeats a key is a client bug, not a use case.
const CONFIG_MAX_ENTRIES: usize = 8;
// "Plus slack" as a fact rather than a claim: a body that sets every key at
// once must fit, or the endpoint would refuse the one request that configures a
// board from scratch.
const _: () = assert!(CONFIG_MAX_ENTRIES >= config::Key::ALL.len());
/// Rendered `GET /config` listing. One line per key plus a header, each at most
/// ~95 bytes; the writer reports truncation rather than overflowing (see
/// [`serve_config`]).
const CONFIG_LISTING_LEN: usize = 768;
/// Longest error body `POST /config` builds. One clamped key name plus a
/// sentence.
const CONFIG_ERROR_LEN: usize = 224;

/// Per-IO-operation timeout on an accepted socket, via [`WithTimeout`]. Drops a
/// connection that stops making progress rather than pinning a worker forever.
///
/// Note what this does *not* bound: a client that makes a little progress on
/// every operation renews it indefinitely. [`RESPONSE_TIMEOUT`] is the bound
/// that matters for the shared body buffer.
const IO_TIMEOUT_MS: u32 = 10_000;
/// Deadline on the whole `/metrics` response phase — status line plus body —
/// and therefore on how long one client can hold [`BODY`] against the other
/// workers. See the module docs for why [`IO_TIMEOUT_MS`] is not enough.
///
/// Ten seconds is the same order as the per-operation timeout and orders of
/// magnitude more than the healthy case: ~9.4 KiB through a [`TX_BUF_LEN`]
/// window on a LAN is a handful of round trips. A response that has not
/// finished by then is not going to.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long [`Heartbeat`] waits in `accept()` before stamping the watchdog and
/// waiting again. Comfortably inside `wdt::HTTP_GRACE_SECS` so an idle server
/// stamps several times per grace period, and long enough that an idle board
/// wakes for this a negligible number of times.
const ACCEPT_HEARTBEAT: Duration = Duration::from_secs(15);
/// How long a connection may sit without sending a request before it is closed.
/// Since every response says `Connection: Close`, this only ever applies to the
/// first request, which is exactly the "connected and went quiet" case worth
/// reaping.
const IDLE_TIMEOUT_MS: u32 = 5_000;
/// Backoff before restarting the server, so a persistent failure cannot spin.
const RESTART_DELAY: Duration = Duration::from_secs(1);

/// Paths that serve metrics.
const METRICS_PATHS: [&str; 2] = ["/metrics", "/"];
/// Firmware upload (see the module docs and [`crate::ota`]).
const UPDATE_PATH: &str = "/update";
/// Manual rollback to the other slot.
const REVERT_PATH: &str = "/update/revert";
/// The runtime configuration store (see the module docs and [`crate::config`]).
const CONFIG_PATH: &str = "/config";
/// A plain restart, so stored configuration takes effect.
const REBOOT_PATH: &str = "/reboot";
/// Prometheus text format v0.0.4.
const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";
/// What every short response here is, and what a [`Response`] is unless the
/// caller says otherwise. `crate::provisioning` serves HTML through the same
/// pair of writers and passes its own.
pub(crate) const PLAIN: &str = "text/plain; charset=utf-8";
/// This module's log prefix. A field on [`Response`] rather than a literal in
/// the format string because [`crate::provisioning`] answers on a different
/// server and its lines say `setup[..]`.
const TAG: &str = "http";
const NOT_FOUND_BODY: &str = "not found; try /metrics\n";
const NOT_ALLOWED_BODY: &str = "method not allowed\n";
const UNAUTHORIZED_BODY: &str = "unauthorized\n";
const UPDATED_BODY: &str = "image written and verified; rebooting into it\n";
const REVERTING_BODY: &str = "this slot marked invalid; rebooting into the other one\n";
const REBOOTING_BODY: &str = "rebooting; stored configuration takes effect on the way up\n";
const NO_CONFIG_BODY: &str = "no usable config partition on this device\n";
const CONFIG_NO_LENGTH_BODY: &str = "a Content-Length is required\n";
const CONFIG_TOO_LARGE_BODY: &str = "the body is larger than the config store accepts\n";
const CONFIG_TRUNCATED_BODY: &str = "the body ended before Content-Length\n";
const CONFIG_NOT_UTF8_BODY: &str = "the body is not valid UTF-8\n";
const CONFIG_TOO_MANY_BODY: &str = "too many key=value lines in one request\n";
const CONFIG_STORAGE_BODY: &str = "the config partition could not be written\n";

/// Whether an acceptor is bound and listening on [`PORT`].
///
/// Read by [`crate::ota::self_test`], which will not confirm a trial boot
/// without it — an image that cannot serve HTTP cannot be updated again, and
/// is exactly the kind that has to roll itself back. Set once [`TcpBind::bind`]
/// has succeeded, i.e. before any request has been served; "somebody has
/// scraped us" is a different (and much later) signal, and it is the one
/// [`crate::wdt::stamp_http`] carries.
static LISTENING: AtomicBool = AtomicBool::new(false);

/// Whether the metrics server has bound its port; see [`LISTENING`].
pub fn is_listening() -> bool {
    LISTENING.load(Ordering::Relaxed)
}

/// The one response body, shared by all [`WORKERS`] workers.
///
/// A [`CriticalSectionRawMutex`] because this is a `static` and therefore has
/// to be `Sync`; it is only ever contended between tasks on the one executor,
/// so the cost is a disabled-interrupt window around the lock bookkeeping.
static BODY: Mutex<CriticalSectionRawMutex, [u8; BODY_LEN]> = Mutex::new([0; BODY_LEN]);

/// Where a `POST /config` body is read before it is parsed.
///
/// A `static` like every other buffer here, so the worker future stays small,
/// and shared behind a mutex because two concurrent config writes would be
/// contending for the one flash map anyway. No alignment needed: nothing hands
/// this to esp-storage — [`crate::config`] copies values through its own
/// aligned scratch.
static CONFIG_BUF: Mutex<CriticalSectionRawMutex, [u8; CONFIG_BODY_MAX]> =
    Mutex::new([0; CONFIG_BODY_MAX]);

/// What a request resolved to, decided while the request headers are still
/// borrowed and carried out afterwards.
#[derive(Clone, Copy)]
enum Route {
    /// `/metrics` or `/`.
    Metrics,
    /// `/update` or `/update/revert`: the engine, which of the two, the
    /// declared body length, and whether the request may have any of it.
    Update {
        updater: Updater,
        revert: bool,
        /// The parsed `Content-Length`, or `None` when the header was absent
        /// or unparseable — checked *before* the body, which is the entire
        /// reason it is resolved here.
        length: Option<u32>,
        authorized: bool,
    },
    /// `/config`: the write handle (absent when there is no usable `nvs`
    /// partition — reading still works, it comes out of `.bss`), the declared
    /// body length for the `POST`, and whether the request may have any of it.
    Config {
        config: Option<config::Config>,
        length: Option<u32>,
        authorized: bool,
    },
    /// `/reboot`: nothing but the verdict. The reset itself needs no handle —
    /// [`crate::ota::request_reset`] is a signal to a task that always runs.
    Reboot { authorized: bool },
    /// Anything else — including the token-gated paths on a build with no
    /// token or no OTA slots.
    Unknown,
}

/// Serves the metrics endpoint on [`PORT`] forever.
///
/// Runs independently of the BLE polling loop: it answers from the last
/// published snapshot, whatever the machine or the Wi-Fi link are doing.
///
/// `updater` is [`crate::ota::init`]'s handle, used only by `/update`; a `None`
/// (no OTA slots) simply takes that route off the table.
///
/// The bearer token is read **once, here**, out of [`crate::config`] — it is
/// a per-boot fact like every other configured value, and re-reading it per
/// request would mean a `POST /config` silently re-keying the connection that
/// issued it.
#[embassy_executor::task]
pub async fn serve(
    stack: Stack<'static>,
    updater: Option<Updater>,
    config: Option<config::Config>,
) {
    let ota_token = crate::config::ota_token();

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
             {=usize} queued sockets), updates {}, config {}",
            PORT,
            WORKERS,
            SOCKET_QUEUE,
            enabled(updater.is_some() && ota_token.is_some()),
            enabled(ota_token.is_some())
        );
        // Only now: the self-test treats this as "the board can be updated
        // again", which is not true until something is actually accepting.
        LISTENING.store(true, Ordering::Relaxed);

        // `WithTimeout` on the acceptor is how the accepted sockets get their
        // per-operation timeout: it waits for a connection indefinitely, then
        // hands back an already-wrapped socket. [`Heartbeat`] goes on the
        // outside, where it can see every accept — including the waits that
        // never produce one, which is the whole point (see the module docs).
        let result = server
            .run_with_socket_queue::<_, _, SOCKET_QUEUE>(
                Some(IDLE_TIMEOUT_MS),
                Heartbeat::new(
                    WithTimeout::new(IO_TIMEOUT_MS, acceptor),
                    crate::wdt::stamp_http,
                ),
                Routes {
                    updater,
                    config,
                    ota_token,
                },
            )
            .await;

        LISTENING.store(false, Ordering::Relaxed);

        // Neither the acceptors nor the workers ever finish on their own, so
        // getting here at all is news.
        match result {
            Ok(()) => warn!("http: server stopped, restarting"),
            Err(e) => warn!("http: server failed: {}, restarting", Debug2Format(&e)),
        }
        Timer::after(RESTART_DELAY).await;
    }
}

/// An acceptor that calls `stamp` every time it finishes waiting for a
/// connection — whether one arrived or not.
///
/// This is the whole of the watchdog wiring for HTTP (see the module docs). It
/// sits *outside* [`WithTimeout`] and passes its socket type straight through,
/// so it changes nothing about the accepted connections; it only turns
/// `edge-http`'s acceptor tasks into a periodic checkpoint the feeder can see.
///
/// The tick is a `select` against a *pinned* accept future rather than an
/// `embassy_time::with_timeout` around it, which matters: `with_timeout` drops
/// the loser, and `edge-nal-embassy` builds its `TcpSocket` **inside**
/// `accept()`, so dropping the future every [`ACCEPT_HEARTBEAT`] would return
/// the socket to the pool and reset any connection that happened to be
/// completing its handshake right then. Keeping one accept future alive across
/// ticks means the listening socket is never torn down at all.
///
/// The stamp is a parameter rather than a hardcoded [`crate::wdt::stamp_http`]
/// because [`crate::provisioning`] runs a second, unrelated server on the
/// softAP stack and has its own watchdog facet: the mechanism is the same, the
/// thing being vouched for is not.
pub(crate) struct Heartbeat<A> {
    acceptor: A,
    stamp: fn(),
}

impl<A> Heartbeat<A> {
    /// Wraps `acceptor`, stamping through `stamp`.
    pub(crate) const fn new(acceptor: A, stamp: fn()) -> Self {
        Self { acceptor, stamp }
    }
}

impl<A> edge_nal::TcpAccept for Heartbeat<A>
where
    A: edge_nal::TcpAccept,
{
    type Error = A::Error;

    type Socket<'a>
        = A::Socket<'a>
    where
        Self: 'a;

    async fn accept(&self) -> Result<(SocketAddr, Self::Socket<'_>), Self::Error> {
        let mut accept = pin!(self.acceptor.accept());

        loop {
            match select(accept.as_mut(), Timer::after(ACCEPT_HEARTBEAT)).await {
                // Alive, and it has a client.
                Either::First(accepted) => {
                    (self.stamp)();
                    return accepted;
                }
                // Alive with nobody knocking — the normal state of a scrape
                // target between scrapes, and just as healthy.
                Either::Second(()) => (self.stamp)(),
            }
        }
    }
}

/// "enabled"/"disabled", for the one log line that says which optional routes
/// this build actually has.
fn enabled(yes: bool) -> &'static str {
    if yes { "enabled" } else { "disabled" }
}

/// The one and only route table (see the module docs).
struct Routes {
    /// The update engine, for `/update`.
    updater: Option<Updater>,
    /// Write access to the configuration store, for `POST /config`. `None`
    /// (no usable `nvs` partition) makes that route a `503`; `GET /config`
    /// does not need it, since the values in force live in `.bss`.
    config: Option<config::Config>,
    /// Bearer token for [`UPDATE_PATH`], [`REVERT_PATH`], [`CONFIG_PATH`] and
    /// [`REBOOT_PATH`], from [`crate::config`].
    ///
    /// `None` means none of those routes exists. This one guards remote code
    /// execution and the board's own credentials, so the only safe default is
    /// for the routes not to exist at all. Note that `ota.sh` uses this *one*
    /// value for both halves of an update: the token the running image holds
    /// is the token the *next* update has to present, so changing it over
    /// `POST /config` takes effect at the same reboot the rest of the
    /// configuration does.
    ota_token: Option<&'static str>,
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
        // Note what is *not* here: the watchdog stamp. Serving a request proves
        // a client showed up, not that the server works; [`Heartbeat`] on the
        // acceptor carries that signal instead (see the module docs).

        // Decided up front, and nothing borrowed from `conn` is kept: the
        // response below needs `conn` mutably. That includes the token
        // comparison, which is the only thing that ever looks at a header.
        let (method, route) = {
            let headers = conn.headers()?;
            let path = strip_query(headers.path);

            info!(
                "http[{}]: {} {}",
                Display2Format(&task_id),
                method_name(headers.method),
                clamp(path)
            );

            // A missing token, or a missing handle, means the route simply does
            // not exist: a 404 rather than a 401, so a prober cannot tell a
            // build with the updater compiled in from one without it.
            let route = match path {
                p if METRICS_PATHS.contains(&p) => Route::Metrics,
                UPDATE_PATH | REVERT_PATH => match (self.updater, self.ota_token) {
                    (Some(updater), Some(token)) => Route::Update {
                        updater,
                        revert: path == REVERT_PATH,
                        length: content_length(headers.headers.get("Content-Length")),
                        authorized: bearer_matches(headers.headers.get("Authorization"), token),
                    },
                    _ => Route::Unknown,
                },
                // Gated on the *OTA* token alone, and deliberately not on
                // `self.config`: a device with no `nvs` partition still has a
                // configuration worth reading, it just cannot be changed.
                CONFIG_PATH => match self.ota_token {
                    Some(token) => Route::Config {
                        config: self.config,
                        length: content_length(headers.headers.get("Content-Length")),
                        authorized: bearer_matches(headers.headers.get("Authorization"), token),
                    },
                    None => Route::Unknown,
                },
                REBOOT_PATH => match self.ota_token {
                    Some(token) => Route::Reboot {
                        authorized: bearer_matches(headers.headers.get("Authorization"), token),
                    },
                    None => Route::Unknown,
                },
                _ => Route::Unknown,
            };

            (headers.method, route)
        };

        match (route, method) {
            (Route::Metrics, Method::Get) => serve_metrics(task_id, conn).await,
            // Checked before the method, so an unauthenticated `POST` learns
            // nothing a `GET` would not; and the reason `refuse` exists rather
            // than `respond`: this one may be holding back a megabyte that
            // must not be drained (see the module docs).
            (
                Route::Update {
                    authorized: false, ..
                },
                _,
            ) => {
                warn!("http[{}]: update refused", Display2Format(&task_id));
                refuse(
                    conn,
                    Response::new(TAG, 401, "Unauthorized", UNAUTHORIZED_BODY),
                )
                .await
            }
            (
                Route::Update {
                    updater,
                    revert,
                    length,
                    ..
                },
                Method::Post,
            ) => serve_update(task_id, conn, updater, revert, length).await,
            (Route::Update { .. }, _) => {
                respond(
                    task_id,
                    conn,
                    Response::new(TAG, 405, "Method Not Allowed", NOT_ALLOWED_BODY)
                        .with_headers(&[("Allow", "POST")]),
                )
                .await
            }
            // The `GET` has no body, so it can afford the ordinary 401 with a
            // challenge header; the `POST` may be holding one, and gets the
            // same drain-free treatment `/update` does.
            (
                Route::Config {
                    authorized: false, ..
                },
                Method::Get,
            ) => {
                respond(
                    task_id,
                    conn,
                    Response::new(TAG, 401, "Unauthorized", UNAUTHORIZED_BODY)
                        .with_detail("config listing refused")
                        .with_headers(&[("WWW-Authenticate", "Bearer")]),
                )
                .await
            }
            (
                Route::Config {
                    authorized: false, ..
                }
                | Route::Reboot { authorized: false },
                _,
            ) => {
                warn!("http[{}]: config change refused", Display2Format(&task_id));
                refuse(
                    conn,
                    Response::new(TAG, 401, "Unauthorized", UNAUTHORIZED_BODY),
                )
                .await
            }
            (Route::Config { .. }, Method::Get) => serve_config(task_id, conn).await,
            (Route::Config { config: None, .. }, Method::Post) => {
                warn!(
                    "http[{}]: no config partition, nothing to store into",
                    Display2Format(&task_id)
                );
                refuse(
                    conn,
                    Response::new(TAG, 503, "Service Unavailable", NO_CONFIG_BODY),
                )
                .await
            }
            (
                Route::Config {
                    config: Some(config),
                    length,
                    ..
                },
                Method::Post,
            ) => store_config(task_id, conn, config, length).await,
            (Route::Config { .. }, _) => {
                respond(
                    task_id,
                    conn,
                    Response::new(TAG, 405, "Method Not Allowed", NOT_ALLOWED_BODY)
                        .with_headers(&[("Allow", "GET, POST")]),
                )
                .await
            }
            (Route::Reboot { .. }, Method::Post) => serve_reboot(task_id, conn).await,
            (Route::Reboot { .. }, _) => {
                respond(
                    task_id,
                    conn,
                    Response::new(TAG, 405, "Method Not Allowed", NOT_ALLOWED_BODY)
                        .with_headers(&[("Allow", "POST")]),
                )
                .await
            }
            (Route::Metrics, _) => {
                respond(
                    task_id,
                    conn,
                    Response::new(TAG, 405, "Method Not Allowed", NOT_ALLOWED_BODY)
                        .with_headers(&[("Allow", "GET")]),
                )
                .await
            }
            (Route::Unknown, _) => {
                respond(
                    task_id,
                    conn,
                    Response::new(TAG, 404, "Not Found", NOT_FOUND_BODY),
                )
                .await
            }
        }
    }
}

/// Strips a query string off a request target, so `/metrics?debug=1` still
/// matches the plain path.
fn strip_query(target: &str) -> &str {
    match target.split_once('?') {
        Some((path, _)) => path,
        None => target,
    }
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
    // Held across the write, so the body is never copied — the alternative is a
    // `BODY_LEN` buffer per worker, which at three workers is 24 KiB of `.bss`
    // to serve a ~9.4 KiB exposition.
    //
    // What makes that affordable is `RESPONSE_TIMEOUT` below, not
    // `IO_TIMEOUT_MS`: the per-operation timeout is renewed by every byte the
    // client accepts, so it cannot bound the hold at all (see the module docs).
    let mut body = BODY.lock().await;
    let len = metrics::render(body.as_mut_slice());

    let mut content_length: String<20> = String::new();
    // Infallible: 20 digits is more than a `usize` on this chip can need.
    let _ = write!(content_length, "{len}");

    // One deadline over the status line and the body together: the lock is
    // released the moment this returns, whatever the client is doing.
    let response = async {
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
        conn.write_all(&body[..len]).await
    };

    let Ok(written) = with_timeout(RESPONSE_TIMEOUT, response).await else {
        // The `Content-Length` is already on the wire, so there is no correcting
        // this: drop the connection and let the client see a short body.
        // `IncompleteBody` is what makes `edge-http` close the socket instead
        // of trying to finish the response.
        warn!(
            "http[{}]: dropping a client that took over {=u64} s to read {=usize} bytes",
            Display2Format(&task_id),
            RESPONSE_TIMEOUT.as_secs(),
            len
        );
        return Err(HttpError::IncompleteBody);
    };
    written?;

    info!(
        "http[{}]: 200, {=usize} bytes of metrics",
        Display2Format(&task_id),
        len
    );

    Ok(())
}

/// Parses a `Content-Length` header value.
///
/// `None` for a missing, empty, non-numeric or oversized value — all of which
/// [`serve_update`] turns into the same `411`, because none of them lets it
/// decide whether the body fits the slot before reading it.
fn content_length(header: Option<&str>) -> Option<u32> {
    header?.trim().parse::<u32>().ok()
}

/// Takes a firmware image (or a revert request) and, if everything checks out,
/// asks for a reboot into it.
///
/// The order of operations is the whole design; see [`crate::ota`] for it, and
/// the module docs above for why the failure paths go through [`refuse`] rather
/// than through [`respond`].
async fn serve_update<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
    updater: Updater,
    revert: bool,
    length: Option<u32>,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    // The lock is the in-progress guard: an update already running means this
    // one is refused outright rather than queued behind ten seconds of flash
    // writes. Taken before the body is touched, so a rejected second upload
    // costs nothing.
    let mut update = match updater.begin() {
        Ok(update) => update,
        Err(reject) => return reject_update(task_id, conn, reject).await,
    };

    if revert {
        return match update.revert().await {
            Ok(slot) => {
                ota::request_reset("revert requested over HTTP");
                // A revert has no body to worry about, so it can answer the
                // ordinary way.
                respond(task_id, conn, Response::new(TAG, 200, "OK", REVERTING_BODY))
                    .await
                    .inspect(|()| {
                        info!(
                            "http[{}]: 200, {} marked invalid, rebooting",
                            Display2Format(&task_id),
                            slot
                        );
                    })
            }
            Err(reject) => reject_update(task_id, conn, reject).await,
        };
    }

    // Both of these run before a single byte is read, which is the point of
    // resolving the length up in the routing table.
    let Some(length) = length else {
        return reject_update(task_id, conn, Reject::NoLength).await;
    };
    if let Err(reject) = update.check_length(length) {
        return reject_update(task_id, conn, reject).await;
    }

    match update.apply(conn, length).await {
        Ok(slot) => {
            ota::request_reset("update applied over HTTP");
            info!(
                "http[{}]: 200, {=u32} bytes written to {}, rebooting",
                Display2Format(&task_id),
                length,
                slot
            );
            // The ordinary path: the body has been read to the last byte, so
            // `initiate_response`'s drain finds nothing to drain.
            respond(task_id, conn, Response::new(TAG, 200, "OK", UPDATED_BODY)).await
        }
        Err(reject) => reject_update(task_id, conn, reject).await,
    }
}

/// Answers `GET /config` with the plain-text listing.
///
/// The listing itself is [`crate::config::describe`]'s: the one place that
/// knows which keys are secret is the one place that formats them.
async fn serve_config<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    let mut body: String<CONFIG_LISTING_LEN> = String::new();
    // A `heapless::String` that fills up stops writing and reports it, so the
    // failure mode is a short listing rather than a wrong one. Only reachable
    // by adding a key without growing the buffer, which is exactly what this
    // line is here to make obvious.
    if crate::config::describe(&mut body).is_err() {
        warn!(
            "http[{}]: the config listing does not fit {=usize} bytes",
            Display2Format(&task_id),
            CONFIG_LISTING_LEN
        );
    }

    respond(task_id, conn, Response::new(TAG, 200, "OK", &body))
        .await
        .inspect(|()| {
            info!(
                "http[{}]: 200, {=usize} bytes of config",
                Display2Format(&task_id),
                body.len()
            );
        })
}

/// Parses a `POST /config` body and stores every value in it.
///
/// Two passes on purpose (see the module docs): the whole body is parsed and
/// validated first, and only then does anything touch flash, so a bad third
/// line does not leave the first two applied. Values are never logged.
async fn store_config<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
    config: config::Config,
    length: Option<u32>,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    // Both of these run before a byte is read, and both go through `refuse` for
    // the same reason `/update`'s do: `initiate_response` would drain whatever
    // the client is still sending first.
    let Some(length) = length else {
        return refuse(
            conn,
            Response::new(TAG, 411, "Length Required", CONFIG_NO_LENGTH_BODY),
        )
        .await;
    };
    if length as usize > CONFIG_BODY_MAX {
        warn!(
            "http[{}]: config body of {=u32} B exceeds {=usize}",
            Display2Format(&task_id),
            length,
            CONFIG_BODY_MAX
        );
        return refuse(
            conn,
            Response::new(TAG, 413, "Payload Too Large", CONFIG_TOO_LARGE_BODY),
        )
        .await;
    }

    let mut buf = CONFIG_BUF.lock().await;
    let body = &mut buf[..length as usize];
    if conn.read_exact(body).await.is_err() {
        warn!(
            "http[{}]: config body ended before {=u32} B",
            Display2Format(&task_id),
            length
        );
        return refuse(
            conn,
            Response::new(TAG, 400, "Bad Request", CONFIG_TRUNCATED_BODY),
        )
        .await;
    }

    // From here on the body has been read to the last byte, so the ordinary
    // response path is free: `initiate_response`'s drain finds nothing.
    let Ok(text) = core::str::from_utf8(body) else {
        return respond(
            task_id,
            conn,
            Response::new(TAG, 400, "Bad Request", CONFIG_NOT_UTF8_BODY)
                .with_detail("body is not UTF-8"),
        )
        .await;
    };

    let mut entries: heapless::Vec<(config::Key, &str), CONFIG_MAX_ENTRIES> = heapless::Vec::new();
    for line in text.split('\n') {
        // CRLF from a client that thinks plain text means network newlines, and
        // blank lines and comments from a human writing a file to `--data-binary
        // @`. None of the three is worth a 400.
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        // Split on the *first* `=`: a base64 token or a passphrase may contain
        // more, and the key name never can.
        let Some((name, value)) = line.split_once('=') else {
            return reject_config(task_id, conn, "expected key=value", None).await;
        };
        let Some(key) = config::Key::from_name(name) else {
            return reject_config(task_id, conn, "unknown key", Some(name)).await;
        };
        // An empty value is a clear, not a value, so it skips validation.
        if !value.is_empty()
            && let Err(e) = config::check(key, value)
        {
            return reject_config(task_id, conn, e.message(), Some(key.name())).await;
        }
        if entries.push((key, value)).is_err() {
            return respond(
                task_id,
                conn,
                Response::new(TAG, 400, "Bad Request", CONFIG_TOO_MANY_BODY)
                    .with_detail("too many key=value lines"),
            )
            .await;
        }
    }

    for &(key, value) in &entries {
        let stored = if value.is_empty() {
            config.clear(key).await
        } else {
            config.set(key, value).await
        };
        // A failure here really is partial: the entries before this one are on
        // flash. Saying so is more useful than pretending otherwise, and the
        // client's remedy (send the same body again) is the same either way.
        if stored.is_err() {
            return respond(
                task_id,
                conn,
                Response::new(TAG, 500, "Internal Server Error", CONFIG_STORAGE_BODY)
                    .with_detail("the config partition could not be written"),
            )
            .await;
        }
    }

    let mut body: String<CONFIG_ERROR_LEN> = String::new();
    // Infallible: the buffer holds far more than this sentence plus one digit.
    let _ = writeln!(
        body,
        "stored {} value(s); they take effect on the next boot (POST /reboot)",
        entries.len()
    );
    info!(
        "http[{}]: 200, {=usize} config value(s) stored",
        Display2Format(&task_id),
        entries.len()
    );
    respond(task_id, conn, Response::new(TAG, 200, "OK", &body)).await
}

/// Answers a `POST /config` line that cannot be applied, naming the key.
///
/// `key` is echoed back clamped ([`clamp`]) because it comes off the wire; the
/// *value* never is, since half of them are secrets.
async fn reject_config<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
    reason: &str,
    key: Option<&str>,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    let mut body: String<CONFIG_ERROR_LEN> = String::new();
    let _ = match key {
        Some(key) => writeln!(
            body,
            "{}: {}; GET /config lists the keys this build accepts",
            clamp(key),
            reason
        ),
        None => writeln!(body, "{reason}"),
    };
    respond(
        task_id,
        conn,
        Response::new(TAG, 400, "Bad Request", &body).with_detail(reason),
    )
    .await
}

/// Asks for a plain restart, so stored configuration takes effect.
///
/// Reuses [`crate::ota::request_reset`] rather than calling `software_reset()`
/// here, for the reason the module docs give for `/update`: the response is
/// only written after this handler returns. It is the *only* thing this does —
/// no otadata, no slot selection — so the board comes back on the image it was
/// already running. Sharing that path is also what gets a user-requested restart
/// the same shutdown record an update gets: a reboot somebody asked for is
/// exactly as graceful as one an update pushed.
async fn serve_reboot<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    ota::request_reset("reboot requested over HTTP");
    respond(task_id, conn, Response::new(TAG, 200, "OK", REBOOTING_BODY))
        .await
        .inspect(|()| info!("http[{}]: 200, rebooting", Display2Format(&task_id)))
}

/// Logs a refused update and answers it without draining the body.
async fn reject_update<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
    reject: Reject,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    let (status, reason) = reject.status();
    warn!(
        "http[{}]: update rejected, {=u16} {}",
        Display2Format(&task_id),
        status,
        reason
    );
    refuse(conn, Response::new(TAG, status, reason, reject.message())).await
}

/// One short response: everything about it except the connection it goes out
/// on.
///
/// A struct rather than a parameter list because both servers in this firmware
/// send these — [`crate::provisioning`] serves HTML, and a per-call
/// `content_type` plus the existing `detail` and `extra_headers` is more
/// positional arguments than a reader (or clippy) will accept.
pub(crate) struct Response<'a> {
    /// Which server is answering: the `http[..]`/`setup[..]` log prefix.
    tag: &'a str,
    /// Status code.
    status: u16,
    /// Reason phrase, sent on the status line.
    reason: &'a str,
    /// One extra clause for the log line, never for the client. `None` means
    /// the status and the already-logged request line say everything.
    detail: Option<&'a str>,
    /// `Content-Type`; [`PLAIN`] unless the caller says otherwise.
    content_type: &'a str,
    /// `Allow`, `Location`, `WWW-Authenticate`: at most one, which is what the
    /// header list below is sized for.
    extra_headers: &'a [(&'a str, &'a str)],
    /// The body, and — whether or not it is written — what `Content-Length`
    /// reports.
    body: &'a str,
    /// The request was a `HEAD`: send the head and none of the body.
    head_only: bool,
}

impl<'a> Response<'a> {
    /// A `text/plain` response with nothing extra.
    pub(crate) const fn new(tag: &'a str, status: u16, reason: &'a str, body: &'a str) -> Self {
        Self {
            tag,
            status,
            reason,
            detail: None,
            content_type: PLAIN,
            extra_headers: &[],
            body,
            head_only: false,
        }
    }

    /// Adds the log-only clause. See [`Response::detail`].
    pub(crate) const fn with_detail(mut self, detail: &'a str) -> Self {
        self.detail = Some(detail);
        self
    }

    /// Adds the response headers beyond the three every response carries.
    pub(crate) const fn with_headers(mut self, headers: &'a [(&'a str, &'a str)]) -> Self {
        self.extra_headers = headers;
        self
    }

    /// Overrides [`PLAIN`].
    pub(crate) const fn with_content_type(mut self, content_type: &'a str) -> Self {
        self.content_type = content_type;
        self
    }

    /// Suppresses the body, for a `HEAD`.
    pub(crate) const fn head_only(mut self, head_only: bool) -> Self {
        self.head_only = head_only;
        self
    }
}

/// Writes a complete, minimal HTTP response straight to the socket, bypassing
/// the connection state machine — and therefore bypassing the body drain that
/// [`Connection::initiate_response`] performs first.
///
/// See the module docs for why that matters and why it is sound. Only for
/// requests whose body is (or may be) large and unwanted; everything else
/// should use [`respond`], which comes back here on its own for a `HEAD`.
///
/// Deliberately silent: [`respond`] logs, and this one's callers have already
/// said why they are refusing.
pub(crate) async fn refuse<T, const N: usize>(
    conn: &mut Connection<'_, T, N>,
    response: Response<'_>,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    // `unbind` drops the request state (buffered body included) and hands back
    // the raw socket. From here on `edge-http`'s own `complete()` is a no-op
    // and the connection is closed, which is exactly the intent: the client is
    // still sending a body nobody wants.
    let socket = conn.unbind()?;

    let mut head: String<256> = String::new();
    // Infallible for every response either server builds: the longest status
    // line plus the three fixed headers is ~130 bytes with the longest content
    // type, and the one extra header any caller adds is a `Location` of ~30. A
    // `heapless::String` that did run out would leave a *truncated* head on the
    // wire, so the headroom is deliberate rather than generous.
    let _ = write!(
        head,
        "HTTP/1.1 {} {}\r\n\
         Content-Type: {}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n",
        response.status,
        response.reason,
        response.content_type,
        response.body.len()
    );
    for (name, value) in response.extra_headers {
        let _ = write!(head, "{name}: {value}\r\n");
    }
    let _ = head.push_str("\r\n");

    socket
        .write_all(head.as_bytes())
        .await
        .map_err(HttpError::Io)?;
    // `Content-Length` still describes the body a `GET` would have got, which
    // is what makes a `HEAD` answer worth anything.
    if !response.head_only {
        socket
            .write_all(response.body.as_bytes())
            .await
            .map_err(HttpError::Io)?;
    }
    socket.flush().await.map_err(HttpError::Io)?;

    Ok(())
}

/// Sends a short response with an explicit status.
///
/// This is also where every short response is logged, once.
/// [`Response::detail`] is the only thing a caller has to add — a `None` means
/// the status line and the already-logged request line say everything there is
/// to say, which is true of the 404s and the 405s. Callers that used to log
/// their own line alongside this one pass their reason here instead, so one
/// refused request is one log entry.
///
/// The level follows the status: an error is a `warn!`, a success is a `debug!`.
/// A 200 is the *expected* outcome on a box whose whole job is answering
/// `/metrics` every 30 s, and the handlers that have something quantitative to
/// say (bytes rendered, values stored) log it themselves at `info!`.
pub(crate) async fn respond<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
    response: Response<'_>,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    let (tag, status, reason, detail) = (
        response.tag,
        response.status,
        response.reason,
        response.detail.unwrap_or(""),
    );

    if response.head_only {
        // Through the unbind path, not `initiate_response`: `edge-http` sizes
        // the response body from the `Content-Length` we declare and then
        // fails `complete()` with `IncompleteBody` if fewer bytes are written,
        // and writing none of them is the whole point of answering a `HEAD`.
        refuse(conn, response).await?;
    } else {
        let mut content_length: String<20> = String::new();
        // Infallible, as above.
        let _ = write!(content_length, "{}", response.body.len());

        // `heapless::Vec` rather than a slice concatenation: `initiate_response`
        // wants one contiguous header list, and the only callers with extras have
        // exactly one.
        let mut headers: heapless::Vec<(&str, &str), 4> = heapless::Vec::new();
        // Infallible: three fixed headers plus at most one extra.
        let _ = headers.push(("Content-Type", response.content_type));
        let _ = headers.push(("Content-Length", &content_length));
        let _ = headers.push(("Connection", "Close"));
        let _ = headers.extend_from_slice(response.extra_headers);

        conn.initiate_response(status, Some(reason), &headers)
            .await?;
        conn.write_all(response.body.as_bytes()).await?;
    }

    if status >= 400 {
        warn!(
            "{=str}[{}]: {=u16} {} {}",
            tag,
            Display2Format(&task_id),
            status,
            reason,
            detail
        );
    } else {
        debug!(
            "{=str}[{}]: {=u16} {} {}",
            tag,
            Display2Format(&task_id),
            status,
            reason,
            detail
        );
    }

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

/// A request-supplied string, clamped to [`MAX_LOGGED_PATH`] on a UTF-8
/// boundary — for the request-line log, and for the one error body that echoes
/// a key name back.
fn clamp(text: &str) -> &str {
    if text.len() <= MAX_LOGGED_PATH {
        return text;
    }

    let mut end = MAX_LOGGED_PATH;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }

    &text[..end]
}
