//! How the pusher gets a byte stream to the backend.
//!
//! The pusher speaks HTTP/1.1 over any [`Connection`]: an
//! `embedded-io-async` stream with a polite close. A [`Connector`] turns a host
//! and port into one. [`TcpConnector`] is plain TCP over embassy-net, for
//! `http://` endpoints; a TLS connector for `https://` wraps a TCP stream the
//! same way and reports [`Scheme::Https`].
//!
//! What the pusher expects of an implementation:
//!
//! - `connect` resolves the host itself (DNS over IPv4 on this network: ask
//!   for `A` records first) and returns a stream ready for the request bytes.
//!   For TLS that means the handshake is done and the server name verified.
//! - No timeouts are needed inside: the pusher bounds `connect`, every
//!   exchange and `close` with its own, and drops the future when one fires.
//!   Every await point must therefore be safe to cancel, leaving nothing
//!   behind once the connection value is dropped.
//! - One connection carries one request at a time, and is reused for the
//!   next request of the same drain while the server keeps it open. It is
//!   closed once the backlog is drained, so the TCP socket and any TLS buffers
//!   are held only while there is something to send.
//! - `flush` sends everything written so far (for TLS: the pending record).

use core::net::IpAddr;

use coffee_core::push::endpoint::Scheme;
use defmt::{Format, debug};
use embassy_net::dns::DnsQueryType;
use embassy_net::tcp::TcpSocket;
use embassy_net::{IpAddress, Stack};
use embassy_time::{Duration, with_timeout};
use static_cell::ConstStaticCell;

/// A byte stream to the backend.
#[allow(
    async_fn_in_trait,
    reason = "single-threaded executor; nothing needs the futures to be Send"
)]
pub trait Connection: embedded_io_async::Read + embedded_io_async::Write {
    /// Ends the connection cleanly (TLS `close_notify`, TCP FIN). The pusher
    /// bounds it with a timeout and drops the value either way.
    async fn close(self);
}

/// Why a connection could not be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Format)]
pub enum ConnectError {
    /// The host name did not resolve.
    Dns,
    /// The TCP connection was refused, timed out or had no route.
    Tcp,
    /// The TLS handshake failed.
    Tls,
}

/// Opens connections to the backend.
#[allow(
    async_fn_in_trait,
    reason = "single-threaded executor; nothing needs the futures to be Send"
)]
pub trait Connector {
    /// The stream `connect` returns; it may borrow the connector's buffers.
    type Conn<'a>: Connection
    where
        Self: 'a;

    /// The URL scheme this connector serves.
    fn scheme(&self) -> Scheme;

    /// Connects to `host` (a DNS name or an IP literal) on `port`.
    async fn connect<'a>(
        &'a mut self,
        host: &str,
        port: u16,
    ) -> Result<Self::Conn<'a>, ConnectError>;
}

/// TCP receive window. The response is parsed as it arrives, so the window
/// only bounds throughput, which a few hundred bytes per request do not need.
const TCP_RX: usize = 512;

/// TCP send buffer. A request is a few hundred bytes of head and up to
/// [`coffee_core::push::delivery::WORST_BODY`] of body, written in pieces.
const TCP_TX: usize = 512;

/// Silence after which smoltcp itself gives up on the connection.
const TCP_TIMEOUT: Duration = Duration::from_secs(30);

/// How long [`TcpConn::close`] waits for the FIN to go out.
const FIN_WAIT: Duration = Duration::from_secs(2);

static RX: ConstStaticCell<[u8; TCP_RX]> = ConstStaticCell::new([0; TCP_RX]);
static TX: ConstStaticCell<[u8; TCP_TX]> = ConstStaticCell::new([0; TCP_TX]);

/// Plain TCP over embassy-net, with one socket's buffers.
pub struct TcpConnector {
    stack: Stack<'static>,
    rx: &'static mut [u8; TCP_RX],
    tx: &'static mut [u8; TCP_TX],
}

impl TcpConnector {
    /// The connector. Call once: the buffers are a single static pair.
    pub fn new(stack: Stack<'static>) -> Self {
        Self {
            stack,
            rx: RX.take(),
            tx: TX.take(),
        }
    }

    /// Resolves `host` and opens a TCP socket to it. A TLS connector runs its
    /// handshake over this socket.
    pub async fn open<'a>(
        &'a mut self,
        host: &str,
        port: u16,
    ) -> Result<TcpSocket<'a>, ConnectError> {
        let address = resolve(self.stack, host).await?;
        let mut socket = TcpSocket::new(self.stack, &mut self.rx[..], &mut self.tx[..]);
        socket.set_timeout(Some(TCP_TIMEOUT));
        socket.connect((address, port)).await.map_err(|e| {
            debug!("push: tcp connect failed: {}", e);
            ConnectError::Tcp
        })?;
        Ok(socket)
    }
}

/// Resolves a host name or parses an IP literal. `A` first: DNS answers over
/// IPv4 here, and the IPv4 path is the primary one; `AAAA` when there is no
/// `A` record.
async fn resolve(stack: Stack<'static>, host: &str) -> Result<IpAddress, ConnectError> {
    if let Ok(literal) = host.parse::<IpAddr>() {
        return Ok(IpAddress::from(literal));
    }
    for kind in [DnsQueryType::A, DnsQueryType::Aaaa] {
        match stack.dns_query(host, kind).await {
            Ok(addresses) => {
                if let Some(address) = addresses.first() {
                    return Ok(*address);
                }
            }
            Err(e) => debug!("push: dns {} failed: {}", host, e),
        }
    }
    Err(ConnectError::Dns)
}

/// A plain TCP connection.
pub struct TcpConn<'a>(TcpSocket<'a>);

impl embedded_io_async::ErrorType for TcpConn<'_> {
    type Error = embassy_net::tcp::Error;
}

impl embedded_io_async::Read for TcpConn<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        self.0.read(buf).await
    }
}

impl embedded_io_async::Write for TcpConn<'_> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        self.0.write(buf).await
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        self.0.flush().await
    }
}

impl Connection for TcpConn<'_> {
    async fn close(mut self) {
        self.0.close();
        let _ = with_timeout(FIN_WAIT, self.0.flush()).await;
    }
}

impl Connector for TcpConnector {
    type Conn<'a> = TcpConn<'a>;

    fn scheme(&self) -> Scheme {
        Scheme::Http
    }

    async fn connect<'a>(&'a mut self, host: &str, port: u16) -> Result<TcpConn<'a>, ConnectError> {
        Ok(TcpConn(self.open(host, port).await?))
    }
}
