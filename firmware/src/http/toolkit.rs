//! What the metrics server and the setup portal ([`crate::provisioning`])
//! share: the short-response writers, and the acceptor heartbeat, which
//! also holds every accepted connection to a minimum pace.

use core::fmt::{Display, Write as _};
use core::net::SocketAddr;
use core::pin::pin;

use coffee_core::request::Pace;
use defmt::{Display2Format, debug, warn};
use edge_http::Method;
use edge_http::io::Error as HttpError;
use edge_http::io::server::Connection;
use edge_nal::{Close, Readable, TcpShutdown, TcpSplit};
use embassy_futures::select::{Either, select};
use embassy_time::{Duration, Instant, Timer};
use embedded_io_async::{ErrorType, Read, Write};
use heapless::String;

/// What every short response here is, and what a [`Response`] is unless the
/// caller says otherwise. `crate::provisioning` serves HTML through the same
/// pair of writers and passes its own.
const PLAIN: &str = "text/plain; charset=utf-8";
/// How long [`Heartbeat`] waits in `accept()` before stamping the watchdog and
/// waiting again. Comfortably inside `wdt::HTTP_GRACE_SECS` so an idle server
/// stamps several times per grace period, and long enough that an idle board
/// wakes for this a negligible number of times.
const ACCEPT_HEARTBEAT: Duration = Duration::from_secs(15);

/// One short response: everything about it except the connection it goes out
/// on.
///
/// A struct rather than a parameter list because both servers in this firmware
/// send these — [`crate::provisioning`] serves HTML, and a per-call
/// `content_type` plus `detail` and `extra_headers` is more positional
/// arguments than a reader (or clippy) will accept.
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
}

/// Writes a complete, minimal HTTP response straight to the socket, bypassing
/// the connection state machine — and therefore bypassing the body drain that
/// [`Connection::initiate_response`] performs first.
///
/// See the [`crate::http`] module docs for why that matters and why it is
/// sound. Only for requests whose body is (or may be) large and unwanted;
/// everything else should use [`respond`].
///
/// Silent: [`respond`] logs, and this one's callers have already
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
    // `heapless::String` that did run out would leave a truncated head on the
    // wire, hence the headroom.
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
    socket
        .write_all(response.body.as_bytes())
        .await
        .map_err(HttpError::Io)?;
    socket.flush().await.map_err(HttpError::Io)?;

    Ok(())
}

/// Sends a short response with an explicit status.
///
/// This is also where every short response is logged, once.
/// [`Response::detail`] is the only thing a caller has to add — a `None` means
/// the status line and the already-logged request line say everything there is
/// to say, which is true of the 404s and the 405s. Callers pass their reason
/// here rather than logging their own line, so one refused request is one log
/// entry.
///
/// The level follows the status: an error is a `warn!`, a success is a `debug!`.
/// A 200 is the expected outcome on a box whose whole job is answering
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

    // A `HEAD` is answered with the headers a `GET` would get, `Content-Length`
    // included; `edge-http` sends them as given and rejects any body after them.
    let head = conn.headers()?.method == Method::Head;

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
    if !head {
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

/// An acceptor that calls `stamp` every time it finishes waiting for a
/// connection — whether one arrived or not.
///
/// This is the whole of the watchdog wiring for HTTP (see the `http` module
/// docs): it turns `edge-http`'s acceptor tasks into a periodic checkpoint the
/// feeder can see. It sits outside [`edge_nal::WithTimeout`], and hands the
/// accepted connections on as [`PacedSocket`]s; a wrapper of its own for that
/// would add an accept future to every acceptor task.
///
/// The tick is a `select` against a pinned accept future rather than an
/// `embassy_time::with_timeout` around it: `with_timeout` drops
/// the loser, and `edge-nal-embassy` builds its `TcpSocket` inside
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
        = PacedSocket<A::Socket<'a>>
    where
        Self: 'a;

    async fn accept(&self) -> Result<(SocketAddr, Self::Socket<'_>), Self::Error> {
        let mut accept = pin!(self.acceptor.accept());

        loop {
            match select(accept.as_mut(), Timer::after(ACCEPT_HEARTBEAT)).await {
                // Alive, and it has a client.
                Either::First(accepted) => {
                    (self.stamp)();
                    return accepted.map(|(peer, socket)| {
                        let pace = Pace::new();
                        (peer, PacedSocket { socket, pace })
                    });
                }
                // Alive with nobody knocking — the normal state of a scrape
                // target between scrapes, and just as healthy.
                Either::Second(()) => (self.stamp)(),
            }
        }
    }
}

/// A socket that reports the end of the stream once its client falls behind
/// [`Pace`].
///
/// Goes around [`edge_nal::WithTimeout`], which bounds the one read this cannot
/// interrupt. Only reads through the whole socket are paced: `edge-http` splits
/// one only for a protocol upgrade, which no handler here does.
pub(crate) struct PacedSocket<T> {
    socket: T,
    pace: Pace,
}

impl<T: ErrorType> ErrorType for PacedSocket<T> {
    type Error = T::Error;
}

impl<T: Read> Read for PacedSocket<T> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        if !self.pace.allows(Instant::now().as_millis()) {
            warn!("http: dropping a client that sends too slowly");
            return Ok(0);
        }
        let n = self.socket.read(buf).await?;
        self.pace.received(n);
        Ok(n)
    }
}

impl<T: Write> Write for PacedSocket<T> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        self.socket.write(buf).await
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        self.socket.flush().await
    }
}

impl<T: Readable> Readable for PacedSocket<T> {
    async fn readable(&mut self) -> Result<(), Self::Error> {
        self.socket.readable().await
    }
}

impl<T: TcpSplit> TcpSplit for PacedSocket<T> {
    type Read<'a>
        = T::Read<'a>
    where
        Self: 'a;
    type Write<'a>
        = T::Write<'a>
    where
        Self: 'a;

    fn split(&mut self) -> (Self::Read<'_>, Self::Write<'_>) {
        self.socket.split()
    }
}

impl<T: TcpShutdown> TcpShutdown for PacedSocket<T> {
    async fn close(&mut self, what: Close) -> Result<(), Self::Error> {
        self.socket.close(what).await
    }

    async fn abort(&mut self) -> Result<(), Self::Error> {
        self.socket.abort().await
    }
}
