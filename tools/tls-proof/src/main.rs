//! Host proof of the pusher's connection path.
//!
//! Runs the firmware's TLS provider, verifier, pinned roots and stream
//! (`firmware/src/push/tls/{provider,stream}.rs` and the portable parts of
//! `firmware/src/crypto`, included by path, over the software backend
//! `crypto/soft.rs`), with the
//! record buffer sizes of `coffee_core::push::arena`, and coffee-core's own
//! request renderer and response parser, over a blocking `TcpStream`. A
//! counting global allocator reports the heap the TLS side takes.
//!
//! ```sh
//! # TLS: two connections, full then resumed, each sending
//! # `GET /v1/cursor?machine=1` with an empty bearer token; expects 401.
//! cargo run --release -- tls <host>
//!
//! # The same, advertising only the RSA signature schemes, against any host
//! # with an RSA chain to a pinned root; prints the status without checking it.
//! cargo run --release -- tls <host> rsa
//!
//! # Known-answer tests of the RSA verifier and the software modexp.
//! cargo test
//!
//! # Plain HTTP against the backend's `pnpm dev`: one keep-alive connection carrying a
//! # cursor read, a batch of BATCH_EVENTS events and a second cursor read.
//! cargo run --release -- plain <host:port> <token>
//! ```
//!
//! Host figures are for a 64-bit target; the board's pointers are half the
//! size, so its heap use is somewhat lower.

use std::alloc::{GlobalAlloc, Layout, System};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use coffee_core::push::EventItem;
use coffee_core::push::arena::{HEAD_LEN, REQUEST_LEN, TLS_IN, TLS_OUT};
use coffee_core::push::delivery::{BATCH_EVENTS, BATCH_SIGNALS};
use coffee_core::push::endpoint::Endpoint;
use coffee_core::push::http::{Request, ResponseParser, write_head};
use coffee_core::push::json::{parse_ack, parse_cursor, render_batch};
use coffee_core::push::signal::{SignalItem, SignalKind};
use embedded_io_async::{Read, Write};
use rustls::pki_types::ServerName;

#[path = "../../../firmware/src/crypto/soft.rs"]
mod backend;
#[path = "../../../firmware/src/crypto/ecdsa.rs"]
mod ecdsa;
#[allow(dead_code)]
#[path = "../../../firmware/src/push/tls/provider.rs"]
mod provider;
#[path = "../../../firmware/src/push/tls/rsa.rs"]
mod rsa;
#[cfg(test)]
mod rsa_tests;
#[path = "../../../firmware/src/crypto/rsa_verify.rs"]
mod rsa_verify;
#[path = "../../../firmware/src/push/tls/stream.rs"]
mod stream;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod wycheproof;

// The names `ecdsa` and `rsa_verify` take from their parent module.
use backend::{Sha256, p256_mul, rsa_public};

struct Counting;

static CUR: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let now = CUR.fetch_add(l.size(), Relaxed) + l.size();
        PEAK.fetch_max(now, Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        CUR.fetch_sub(l.size(), Relaxed);
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static A: Counting = Counting;

static PLATFORM: provider::Platform = provider::Platform {
    before_op: || {},
    fill_random: |buf| getrandom::fill(buf).expect("OS randomness"),
    unix_now: || Some(SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs()),
};

/// A blocking `TcpStream` behind the async traits.
struct Blocking(TcpStream);

#[derive(Debug)]
struct IoError(#[allow(dead_code)] std::io::Error);

impl std::fmt::Display for IoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for IoError {}

impl embedded_io_async::Error for IoError {
    fn kind(&self) -> embedded_io_async::ErrorKind {
        embedded_io_async::ErrorKind::Other
    }
}

impl embedded_io_async::ErrorType for Blocking {
    type Error = IoError;
}

impl Read for Blocking {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, IoError> {
        std::io::Read::read(&mut self.0, buf).map_err(IoError)
    }
}

impl Write for Blocking {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, IoError> {
        std::io::Write::write(&mut self.0, buf).map_err(IoError)
    }

    async fn flush(&mut self) -> Result<(), IoError> {
        std::io::Write::flush(&mut self.0).map_err(IoError)
    }
}

fn connect(host: &str, port: u16) -> Blocking {
    let addr = (host, port)
        .to_socket_addrs()
        .expect("resolve")
        .find(|a| a.is_ipv4())
        .expect("an IPv4 address");
    let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(10)).expect("connect");
    tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    tcp.set_nodelay(true).unwrap();
    Blocking(tcp)
}

/// Writes the rendered request in `buf` (head at 0, body at `HEAD_LEN`) and
/// reads the response, the way the firmware's `push::exchange` does.
/// Returns whether the connection may carry another request.
async fn exchange<S: Read + Write>(
    stream: &mut S,
    buf: &mut [u8],
    head_len: usize,
    body_len: usize,
    parser: &mut ResponseParser,
) -> bool
where
    S::Error: std::fmt::Debug,
{
    stream
        .write_all(&buf[..head_len])
        .await
        .expect("write head");
    stream
        .write_all(&buf[HEAD_LEN..HEAD_LEN + body_len])
        .await
        .expect("write body");
    stream.flush().await.expect("flush");
    loop {
        let n = stream.read(buf).await.expect("read");
        if n == 0 {
            parser.finish().expect("complete response");
            return false;
        }
        let used = parser.feed(&buf[..n]).expect("parsable response");
        if parser.is_done() {
            return parser.reusable() && used == n;
        }
    }
}

fn render(endpoint: &Endpoint<'_>, request: Request, token: &str, buf: &mut [u8]) -> usize {
    write_head(&mut buf[..HEAD_LEN], endpoint, request, token).expect("head fits")
}

/// Wraps a `TlsStream` in the async traits, as the firmware's `TlsConn` does.
struct Tls<'b>(stream::TlsStream<'b, Blocking>);

impl embedded_io_async::ErrorType for Tls<'_> {
    type Error = embedded_io_async::ErrorKind;
}

fn kind<E: std::fmt::Debug>(e: stream::Error<E>) -> embedded_io_async::ErrorKind {
    let what = match &e {
        stream::Error::Io(e) => format!("io {e:?}"),
        stream::Error::Eof => "eof".into(),
        stream::Error::Tls(e) => format!("tls {e:?}"),
        stream::Error::RecordTooLarge(n) => format!("record of {n} B"),
        stream::Error::OutgoingTooSmall => "outgoing too small".into(),
        stream::Error::ReadBufferTooSmall(n) => format!("read buffer under {n} B"),
        stream::Error::NotWritable => "not writable".into(),
    };
    eprintln!("stream error: {what}");
    embedded_io_async::ErrorKind::Other
}

impl Read for Tls<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        self.0.read(buf).await.map_err(kind)
    }
}

impl Write for Tls<'_> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        self.0.write(buf).await.map_err(kind)
    }
    async fn flush(&mut self) -> Result<(), Self::Error> {
        self.0.flush().await.map_err(kind)
    }
}

#[derive(Debug)]
struct HostClock;

impl rustls::time_provider::TimeProvider for HostClock {
    fn current_time(&self) -> Option<rustls::pki_types::UnixTime> {
        (PLATFORM.unix_now)()
            .map(|secs| rustls::pki_types::UnixTime::since_unix_epoch(Duration::from_secs(secs)))
    }
}

/// `provider::client_config` with only the RSA schemes in the client's
/// `signature_algorithms`.
fn rsa_only_config(
    store: Arc<provider::TicketStore>,
) -> Result<Arc<rustls::ClientConfig>, rustls::Error> {
    let mut provider = provider::provider();
    let algs = &mut provider.signature_verification_algorithms;
    algs.mapping = algs
        .mapping
        .iter()
        .filter(|(scheme, _)| {
            !matches!(
                scheme,
                rustls::SignatureScheme::ECDSA_NISTP256_SHA256
                    | rustls::SignatureScheme::ECDSA_NISTP384_SHA384
            )
        })
        .copied()
        .collect::<Vec<_>>()
        .leak();
    let roots = provider::ROOTS
        .iter()
        .map(|(_, der)| webpki::anchor_from_trusted_cert(der).expect("root parses"))
        .collect();
    let mut config =
        rustls::ClientConfig::builder_with_details(Arc::new(provider), Arc::new(HostClock))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_root_certificates(rustls::RootCertStore { roots })
            .with_no_client_auth();
    config.resumption = rustls::client::Resumption::store(store);
    config.alpn_protocols = Vec::from([b"http/1.1".to_vec()]);
    Ok(Arc::new(config))
}

fn tls(host: &str, rsa_only: bool) {
    provider::install(&PLATFORM);
    let store = Arc::new(provider::TicketStore::default());
    let base = CUR.load(Relaxed);
    let config = if rsa_only {
        rsa_only_config(store.clone())
    } else {
        provider::client_config(store.clone())
    }
    .expect("config");
    let config_heap = CUR.load(Relaxed) - base;
    let url = format!("https://{host}");
    let endpoint = Endpoint::parse(&url).expect("endpoint");

    for attempt in ["first", "second"] {
        let socket = connect(host, 443);
        let mut incoming = vec![0u8; TLS_IN];
        let mut outgoing = vec![0u8; TLS_OUT];
        let mut request = vec![0u8; REQUEST_LEN];
        let mut parser = ResponseParser::new();

        let before = CUR.load(Relaxed);
        PEAK.store(before, Relaxed);
        let name = ServerName::try_from(host.to_owned()).expect("server name");
        let started = Instant::now();
        let (stream, handshake) = match embassy_futures::block_on(stream::TlsStream::connect(
            config.clone(),
            name,
            socket,
            &mut incoming,
            &mut outgoing,
            || core::future::ready(()),
        )) {
            Ok(ok) => ok,
            Err(e) => {
                kind(e);
                std::process::exit(1);
            }
        };
        let handshake_ms = started.elapsed().as_secs_f64() * 1e3;
        let mut conn = Tls(stream);

        let head = render(&endpoint, Request::Cursor { machine: 1 }, "", &mut request);
        let reusable =
            embassy_futures::block_on(exchange(&mut conn, &mut request, head, 0, &mut parser));
        let socket = embassy_futures::block_on(conn.0.close());
        drop(socket);
        let peak = PEAK.load(Relaxed) - before;
        let retained = CUR.load(Relaxed) as isize - before as isize;
        println!(
            "{attempt}: resumed={} handshake={handshake_ms:.1} ms status={} reusable={reusable} \
             | heap: config {config_heap} B kept, peak {peak} B over it, retained {retained} B \
             (ticket stored: {})",
            handshake.resumed,
            parser.status(),
            store.has_ticket(),
        );
        if !rsa_only {
            assert_eq!(
                parser.status(),
                401,
                "a request without a token must be refused"
            );
        }
    }
}

fn plain(authority: &str, token: &str) {
    let url = format!("http://{authority}");
    let endpoint = Endpoint::parse(&url).expect("endpoint");
    let mut socket = connect(endpoint.host, endpoint.port);
    let mut request = vec![0u8; REQUEST_LEN];
    let machine = 4660;

    let mut parser = ResponseParser::new();
    let head = render(&endpoint, Request::Cursor { machine }, token, &mut request);
    let reusable =
        embassy_futures::block_on(exchange(&mut socket, &mut request, head, 0, &mut parser));
    println!(
        "cursor: status={} body={:?} parsed={:?} reusable={reusable}",
        parser.status(),
        std::str::from_utf8(parser.body()).unwrap_or("?"),
        parse_cursor(parser.body()),
    );
    assert_eq!(parser.status(), 200);

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let minute = (now / 60) as u32;
    let events: Vec<EventItem> = (0..BATCH_EVENTS as u32)
        .map(|i| EventItem {
            boot: 1,
            flags: 1,
            t: minute - BATCH_EVENTS as u32 + i,
            total: 1000 + i,
            code: 3,
            n: 1,
            ml: Some(115),
            strength: Some(16),
            timing: None,
            recipe: Default::default(),
            at: Some((i64::from(minute - BATCH_EVENTS as u32 + i) * 60, false)),
        })
        .collect();
    let signals: Vec<SignalItem> = (0..BATCH_SIGNALS as u32)
        .map(|seq| SignalItem {
            run: 0xdead_beef,
            seq,
            boot: 1,
            at: Some(now as i64),
            kind: SignalKind::Status("connected"),
        })
        .collect();
    let body_len = render_batch(&mut request[HEAD_LEN..], Some(machine), &events, &signals)
        .expect("body fits");
    let mut parser = ResponseParser::new();
    let head = render(
        &endpoint,
        Request::Events {
            content_length: body_len,
        },
        token,
        &mut request,
    );
    assert!(reusable, "the cursor read should leave the connection open");
    let reusable = embassy_futures::block_on(exchange(
        &mut socket,
        &mut request,
        head,
        body_len,
        &mut parser,
    ));
    println!(
        "events: {} events + {} signals in {body_len} B: status={} ack={:?} reusable={reusable}",
        events.len(),
        signals.len(),
        parser.status(),
        parse_ack(parser.body()),
    );
    assert_eq!(parser.status(), 200);

    let mut parser = ResponseParser::new();
    let head = render(&endpoint, Request::Cursor { machine }, token, &mut request);
    embassy_futures::block_on(exchange(&mut socket, &mut request, head, 0, &mut parser));
    let cursor = parse_cursor(parser.body())
        .flatten()
        .expect("a cursor after a batch");
    println!("cursor after the batch: {cursor:?}");
    assert_eq!(cursor.total, 1000 + BATCH_EVENTS as u32 - 1);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["tls", host] => tls(host, false),
        ["tls", host, "rsa"] => tls(host, true),
        ["plain", authority, token] => plain(authority, token),
        _ => {
            eprintln!("usage: tls-proof tls <host> [rsa] | tls-proof plain <host:port> <token>");
            std::process::exit(2);
        }
    }
}
