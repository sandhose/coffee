//! The [`serve`] task, the acceptor heartbeat, and the listening flag the OTA
//! self-test reads.

use core::net::{IpAddr, Ipv4Addr, SocketAddr};
use core::pin::pin;
use core::sync::atomic::{AtomicBool, Ordering};

use defmt::{Debug2Format, info, warn};
use edge_http::io::server::Server;
use edge_nal::{TcpBind, WithTimeout};
use edge_nal_embassy::{Tcp, TcpBuffers};
use embassy_futures::select::{Either, select};
use embassy_net::Stack;
use embassy_time::Timer;
use static_cell::ConstStaticCell;

use super::routes::Routes;
use super::{
    ACCEPT_HEARTBEAT, HEADER_BUF_LEN, IDLE_TIMEOUT_MS, IO_TIMEOUT_MS, MAX_HEADERS, PORT,
    RESTART_DELAY, RX_BUF_LEN, SOCKET_QUEUE, TX_BUF_LEN, WORKERS,
};
use crate::config;
use crate::ota::Updater;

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
        // the address here and creates a socket per `accept()`, which is where
        // an address family the stack was not built with fails.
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
