//! How the pusher gets a byte stream to the backend.
//!
//! The pusher speaks HTTP/1.1 over any [`Connection`]: an
//! `embedded-io-async` stream with a polite close. A [`Connector`] turns a host
//! and port into one. [`TcpConnector`] is plain TCP over embassy-net, for
//! `http://` endpoints; [`TlsConnector`] wraps a TCP stream in TLS for
//! `https://`. [`AnyConnector`] picks one by the URL's scheme.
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
//!   closed once the backlog is drained.
//! - Every buffer comes from the caller ([`NetBuffers`], carved from the
//!   buffer the pusher borrows from `/metrics`), so a connection holds memory
//!   only while it is open.
//! - `flush` sends everything written so far (for TLS: the pending record).
//! - [`Connector::ready`] says whether a connection could be attempted at all
//!   right now; the pusher waits in a visible state while it cannot.

use core::net::IpAddr;

use coffee_core::push::delivery::State;
use coffee_core::push::endpoint::Scheme;
use defmt::{Format, debug};
use embassy_net::dns::DnsQueryType;
use embassy_net::tcp::TcpSocket;
use embassy_net::{IpAddress, Stack};
use embassy_time::{Duration, with_timeout};

use super::tls::{TlsConn, TlsConnector};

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

/// The buffers one connection may use.
pub struct NetBuffers<'a> {
    /// TCP receive window.
    pub tcp_rx: &'a mut [u8],
    /// TCP send buffer.
    pub tcp_tx: &'a mut [u8],
    /// TLS inbound records; unused by plain TCP.
    pub tls_in: &'a mut [u8],
    /// TLS outbound records; unused by plain TCP.
    pub tls_out: &'a mut [u8],
}

/// Why no connection can be attempted right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Format)]
pub enum NotReady {
    /// The wall clock is unknown.
    Clock,
    /// The RNG has no entropy source.
    Entropy,
    /// Free heap is under what a handshake needs.
    LowMemory,
}

impl NotReady {
    /// The pusher state shown while waiting.
    pub const fn state(self) -> State {
        match self {
            Self::Clock => State::NoClock,
            Self::Entropy => State::NoEntropy,
            Self::LowMemory => State::LowMemory,
        }
    }
}

/// Why a connection could not be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Format)]
pub enum ConnectError {
    /// The host name did not resolve.
    Dns,
    /// The TCP connection was refused, timed out or had no route.
    Tcp,
    /// The TLS handshake failed.
    Tls(coffee_core::push::tls::TlsError),
}

/// Opens connections to the backend.
#[allow(
    async_fn_in_trait,
    reason = "single-threaded executor; nothing needs the futures to be Send"
)]
pub trait Connector {
    /// The stream `connect` returns, borrowing the buffers it was given.
    type Conn<'a>: Connection;

    /// The URL scheme this connector serves.
    fn scheme(&self) -> Scheme;

    /// Whether a connection can be attempted now.
    fn ready(&self) -> Result<(), NotReady> {
        Ok(())
    }

    /// Connects to `host` (a DNS name or an IP literal) on `port`.
    async fn connect<'a>(
        &mut self,
        host: &str,
        port: u16,
        buffers: NetBuffers<'a>,
    ) -> Result<Self::Conn<'a>, ConnectError>;
}

/// How long a TCP connect may take. The pusher holds the scratch buffer
/// meanwhile, so an unreachable backend must not keep scrapes out for long.
const TCP_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Silence after which smoltcp itself gives up on the connection.
const TCP_TIMEOUT: Duration = Duration::from_secs(30);

/// How long [`TcpConn::close`] waits for the FIN to go out.
const FIN_WAIT: Duration = Duration::from_secs(2);

/// Plain TCP over embassy-net.
pub struct TcpConnector {
    stack: Stack<'static>,
}

impl TcpConnector {
    /// The connector.
    pub fn new(stack: Stack<'static>) -> Self {
        Self { stack }
    }

    /// Resolves `host` and opens a TCP socket to it over `rx` and `tx`. A TLS
    /// connector runs its handshake over this socket.
    pub async fn open<'a>(
        &self,
        host: &str,
        port: u16,
        rx: &'a mut [u8],
        tx: &'a mut [u8],
    ) -> Result<TcpSocket<'a>, ConnectError> {
        let address = resolve(self.stack, host).await?;
        let mut socket = TcpSocket::new(self.stack, rx, tx);
        socket.set_timeout(Some(TCP_TIMEOUT));
        match with_timeout(TCP_CONNECT_TIMEOUT, socket.connect((address, port))).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                debug!("push: tcp connect failed: {}", e);
                return Err(ConnectError::Tcp);
            }
            Err(_) => return Err(ConnectError::Tcp),
        }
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

    async fn connect<'a>(
        &mut self,
        host: &str,
        port: u16,
        buffers: NetBuffers<'a>,
    ) -> Result<TcpConn<'a>, ConnectError> {
        Ok(TcpConn(
            self.open(host, port, buffers.tcp_rx, buffers.tcp_tx)
                .await?,
        ))
    }
}

/// The connector for the provisioned URL's scheme.
pub enum AnyConnector {
    /// `http://`.
    Plain(TcpConnector),
    /// `https://`.
    Tls(TlsConnector),
}

impl AnyConnector {
    /// The connector serving `scheme`.
    pub fn new(stack: Stack<'static>, scheme: Scheme) -> Self {
        let tcp = TcpConnector::new(stack);
        match scheme {
            Scheme::Http => Self::Plain(tcp),
            Scheme::Https => Self::Tls(TlsConnector::new(tcp)),
        }
    }
}

/// A connection from [`AnyConnector`].
pub enum AnyConn<'a> {
    /// Plain TCP.
    Plain(TcpConn<'a>),
    /// TLS.
    Tls(TlsConn<'a>),
}

impl embedded_io_async::ErrorType for AnyConn<'_> {
    type Error = embedded_io_async::ErrorKind;
}

impl embedded_io_async::Read for AnyConn<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        use embedded_io_async::Error as _;
        match self {
            Self::Plain(conn) => conn.read(buf).await.map_err(|e| e.kind()),
            Self::Tls(conn) => conn.read(buf).await.map_err(|e| e.kind()),
        }
    }
}

impl embedded_io_async::Write for AnyConn<'_> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        use embedded_io_async::Error as _;
        match self {
            Self::Plain(conn) => conn.write(buf).await.map_err(|e| e.kind()),
            Self::Tls(conn) => conn.write(buf).await.map_err(|e| e.kind()),
        }
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        use embedded_io_async::Error as _;
        match self {
            Self::Plain(conn) => conn.flush().await.map_err(|e| e.kind()),
            Self::Tls(conn) => conn.flush().await.map_err(|e| e.kind()),
        }
    }
}

impl Connection for AnyConn<'_> {
    async fn close(self) {
        match self {
            Self::Plain(conn) => conn.close().await,
            Self::Tls(conn) => conn.close().await,
        }
    }
}

impl Connector for AnyConnector {
    type Conn<'a> = AnyConn<'a>;

    fn scheme(&self) -> Scheme {
        match self {
            Self::Plain(c) => c.scheme(),
            Self::Tls(c) => c.scheme(),
        }
    }

    fn ready(&self) -> Result<(), NotReady> {
        match self {
            Self::Plain(c) => c.ready(),
            Self::Tls(c) => c.ready(),
        }
    }

    async fn connect<'a>(
        &mut self,
        host: &str,
        port: u16,
        buffers: NetBuffers<'a>,
    ) -> Result<AnyConn<'a>, ConnectError> {
        match self {
            Self::Plain(c) => Ok(AnyConn::Plain(c.connect(host, port, buffers).await?)),
            Self::Tls(c) => Ok(AnyConn::Tls(c.connect(host, port, buffers).await?)),
        }
    }
}
