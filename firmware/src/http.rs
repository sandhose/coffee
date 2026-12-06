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
//!
//! [`Server::run_with_socket_queue`]: edge_http::io::server::Server::run_with_socket_queue
//! [`serve_update`]: update::serve_update
//! [`Connection::unbind`]: edge_http::io::server::Connection::unbind
//! [`TcpBuffers`]: edge_nal_embassy::TcpBuffers
//! [`Server`]: edge_http::io::server::Server

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_time::Duration;

use crate::config;

mod response;
mod routes;
mod scrape;
mod server;
mod settings;
mod update;

pub(crate) use response::{Response, refuse, respond};
pub(crate) use server::Heartbeat;
pub use server::{is_listening, serve};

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
/// for it); `run_with_socket_queue` panics when the second does not hold.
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
///
/// [`metrics::render`]: crate::metrics::render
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
///
/// [`clamp`]: routes::clamp
const MAX_LOGGED_PATH: usize = 96;

/// Largest `POST /config` body accepted. Every key at its maximum, spelled out
/// with its name, is 239 bytes (39 of names, 192 of values, 8 of `=` and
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
///
/// [`serve_config`]: settings::serve_config
const CONFIG_LISTING_LEN: usize = 512;
/// Longest error body `POST /config` builds. One clamped key name plus a
/// sentence.
const CONFIG_ERROR_LEN: usize = 224;

/// Per-IO-operation timeout on an accepted socket, via [`WithTimeout`]. Drops a
/// connection that stops making progress rather than pinning a worker forever.
///
/// Note what this does *not* bound: a client that makes a little progress on
/// every operation renews it indefinitely. [`RESPONSE_TIMEOUT`] is the bound
/// that matters for the shared body buffer.
///
/// [`WithTimeout`]: edge_nal::WithTimeout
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

/// The one response body, shared by all [`WORKERS`] workers.
///
/// A [`CriticalSectionRawMutex`] because this is a `static` and therefore has
/// to be `Sync`; it is only ever contended between tasks on the one executor,
/// so the cost is a disabled-interrupt window around the lock bookkeeping.
static BODY: Mutex<CriticalSectionRawMutex, [u8; BODY_LEN]> = Mutex::new([0; BODY_LEN]);
