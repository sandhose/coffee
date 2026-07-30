//! A single-connection HTTP/1.0 server exposing [`crate::metrics`].
//!
//! Deliberately hand-rolled on [`embassy_net::tcp::TcpSocket`]: the only client
//! is a Prometheus scraper doing `GET /metrics`, which needs no routing, no
//! keep-alive and no request body handling, so a framework would be all
//! overhead.
//!
//! Behaviour:
//!
//! - One connection at a time; the next one waits in the TCP backlog of the
//!   single listening socket.
//! - Any request gets the metrics body. The request line is logged and
//!   otherwise ignored — this endpoint has nothing else to serve, and answering
//!   a scrape is strictly more useful than a 404 pedantry.
//! - `Connection: close` and a `Content-Length`, so the client never waits for
//!   a second response on the same socket.
//! - Any socket error aborts the connection and goes back to accepting.
//!
//! All buffers are `static` (via [`ConstStaticCell`]) rather than task-local,
//! to keep the task's future small.

use core::fmt::Write as _;

use defmt::{info, warn};
use embassy_net::Stack;
use embassy_net::tcp::TcpSocket;
use embassy_time::{Duration, Timer, with_timeout};
use embedded_io_async::Write as _;
use heapless::String;
use static_cell::ConstStaticCell;

use crate::metrics;

/// Port the metrics endpoint listens on.
pub const PORT: u16 = 80;

/// TCP receive buffer. A scrape request is a few hundred bytes at most.
const RX_BUF_LEN: usize = 1024;
/// TCP transmit buffer. Smaller than a full response is fine: writes block
/// until the window frees up.
const TX_BUF_LEN: usize = 2048;
/// Rendered response body. 64 counters at ~50 bytes each fit with room to
/// spare; [`metrics::render`] truncates and warns rather than overflowing.
const BODY_LEN: usize = 4096;
/// Scratch buffer for the request line and for draining the request after
/// responding.
const REQ_BUF_LEN: usize = 512;
/// Longest request line we log.
const MAX_LOGGED_REQUEST_LINE: usize = 96;

/// Drop a connection that stops making progress rather than pinning the only
/// socket forever.
const SOCKET_TIMEOUT: Duration = Duration::from_secs(10);
/// How long to wait for the client to close its side after our response.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
/// Backoff after a failed `accept`, so a persistent failure cannot spin.
const ACCEPT_RETRY_DELAY: Duration = Duration::from_secs(1);

/// Serves the metrics endpoint on [`PORT`] forever.
///
/// Runs independently of the BLE polling loop: it answers from the last
/// published snapshot, whatever the machine or the Wi-Fi link are doing.
#[embassy_executor::task]
pub async fn serve(stack: Stack<'static>) {
    // `ConstStaticCell` rather than `StaticCell`: the buffers are const-initialized, so they live
    // in .bss from the start instead of being built on the stack and moved in.
    static RX_BUF: ConstStaticCell<[u8; RX_BUF_LEN]> = ConstStaticCell::new([0; RX_BUF_LEN]);
    static TX_BUF: ConstStaticCell<[u8; TX_BUF_LEN]> = ConstStaticCell::new([0; TX_BUF_LEN]);
    static BODY_BUF: ConstStaticCell<[u8; BODY_LEN]> = ConstStaticCell::new([0; BODY_LEN]);
    static REQ_BUF: ConstStaticCell<[u8; REQ_BUF_LEN]> = ConstStaticCell::new([0; REQ_BUF_LEN]);

    let rx_buf = RX_BUF.take();
    let tx_buf = TX_BUF.take();
    let body_buf = BODY_BUF.take();
    let req_buf = REQ_BUF.take();

    // The socket is created once and re-armed after every connection: its
    // buffers are `&'static mut`, so it cannot be rebuilt per iteration.
    let mut socket = TcpSocket::new(stack, rx_buf, tx_buf);
    socket.set_timeout(Some(SOCKET_TIMEOUT));

    info!("http: metrics endpoint listening on port {=u16}", PORT);

    loop {
        if let Err(e) = socket.accept(PORT).await {
            warn!("http: accept failed: {:?}", e);
            reset(&mut socket, req_buf).await;
            Timer::after(ACCEPT_RETRY_DELAY).await;
            continue;
        }
        info!("http: connection from {:?}", socket.remote_endpoint());

        if let Err(e) = handle(&mut socket, req_buf, body_buf).await {
            warn!("http: connection failed: {:?}", e);
        }

        reset(&mut socket, req_buf).await;
    }
}

/// Reads the request (far enough to log it), then writes the metrics response.
async fn handle(
    socket: &mut TcpSocket<'_>,
    req_buf: &mut [u8],
    body_buf: &mut [u8],
) -> Result<(), embassy_net::tcp::Error> {
    // A single read is enough: everything past the request line is ignored, and
    // whatever is still in flight gets drained by `reset`.
    let n = socket.read(req_buf).await?;
    if n == 0 {
        warn!("http: client closed before sending a request");
        return Ok(());
    }
    info!("http: request {=str}", request_line(&req_buf[..n]));

    let body_len = metrics::render(body_buf);

    let mut head: String<160> = String::new();
    // Cannot overflow: the fixed text plus a 4-digit length is well under 160.
    let _ = write!(
        head,
        "HTTP/1.0 200 OK\r\n\
         Content-Type: text/plain; version=0.0.4; charset=utf-8\r\n\
         Content-Length: {body_len}\r\n\
         Connection: close\r\n\
         \r\n"
    );

    socket.write_all(head.as_bytes()).await?;
    socket.write_all(&body_buf[..body_len]).await?;
    socket.flush().await?;
    info!("http: served {} bytes of metrics", body_len);

    Ok(())
}

/// The request's first line, clamped and sanitized for logging.
fn request_line(request: &[u8]) -> &str {
    let line = request
        .iter()
        .position(|&b| b == b'\r' || b == b'\n')
        .map_or(request, |end| &request[..end]);
    let line = &line[..line.len().min(MAX_LOGGED_REQUEST_LINE)];

    core::str::from_utf8(line).unwrap_or("<not utf-8>")
}

/// Closes the connection and returns the socket to a state where [`accept`] can
/// be called again.
///
/// [`accept`]: TcpSocket::accept
async fn reset(socket: &mut TcpSocket<'_>, scratch: &mut [u8]) {
    // FIN first: with `Connection: close` the client reads until EOF, so it
    // must see the FIN and not the RST that `abort` sends.
    socket.close();
    // Wait for the client to close its own half, discarding anything it still
    // sends (e.g. the tail of a request we only half-read). Once its FIN is in,
    // it has consumed the response and the RST below cannot truncate it.
    let _ = with_timeout(CLOSE_TIMEOUT, async {
        while matches!(socket.read(&mut scratch[..]).await, Ok(n) if n > 0) {}
    })
    .await;
    // smoltcp would otherwise sit in TIME-WAIT, and `accept` needs a closed
    // socket; force it back now.
    socket.abort();
    let _ = socket.flush().await;
}
