//! The pusher's `https://` connector: rustls's unbuffered client over an
//! embassy-net TCP socket, with every buffer carved from the scratch buffer.
//!
//! [`provider`], `rsa`, [`stream`] and the parts of [`crate::crypto`] they
//! use are portable and shared with the host proof in `tools/tls-proof`; this
//! module is the board's side: the RNG, the clock, the watchdog, the heap
//! check and the `/metrics` figures. The provider's primitives come from
//! `backend`, which here is [`crate::crypto`].
//!
//! # What runs where
//!
//! The handshake's public-key operations are synchronous and run inside the
//! pusher's `poll`, so every other task on the executor waits for them. A
//! full handshake runs three signature verifications within one
//! `process_tls_records` call, the longest the executor is held: two over
//! P-256, whose scalar multiplications run on the ECC accelerator
//! ([`crate::crypto::ecc`]) and the rest in software, and one over P-384, entirely in
//! software. The BLE controller runs in the radio's own higher-priority
//! thread, so its 5 s supervision timeout is not at stake; the HTTP server,
//! the display and the BLE host just run late. The watchdog is fed before each
//! public-key operation ([`crate::wdt::feed_now`]), and the stream yields
//! after every `process_tls_records` call. A resumed handshake costs one P-256
//! key exchange, two multiplications on the accelerator. The
//! `crypto-selftest` feature logs the time of one multiplication on each
//! backend and of one P-256 verification at boot.
//!
//! # Preconditions
//!
//! [`TlsConnector::ready`] holds the pusher back, in a visible state, while:
//!
//! - the wall clock is unknown: rustls refuses every certificate without it;
//! - the RNG's entropy source is off: `esp_hal::rng::Rng` is only a TRNG while
//!   an RF subsystem or the ADC source runs;
//! - free heap is under [`HEAP_FLOOR`].
//!
//! # Heap
//!
//! Kept from the first connection on: the client configuration with the
//! roots (1.3 KiB on a 64-bit host) and the session store with at
//! most one ticket (3 KiB, since a ticket keeps a copy of the server's
//! certificate chain). Per connection, rustls's own state on top: 12.2 KiB at
//! the peak of a full handshake on the host and 9.1 KiB resumed, measured by
//! `tools/tls-proof`; the spike measured 12.6 KiB on the board. A failed
//! allocation panics, and the panic handler's spin lets the watchdog reboot
//! the board.

pub mod provider;
pub(crate) mod rsa;
pub mod stream;

// `provider` names these through its parent, which the host proof in
// `tools/tls-proof` replaces with its own modules.
use crate::crypto as backend;
use crate::crypto::{ecdsa, rsa_verify};

extern crate alloc;

use alloc::sync::Arc;
use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use coffee_core::push::endpoint::Scheme;
use coffee_core::push::tls::{TlsError, TlsStats};
use critical_section::Mutex as CsMutex;
use defmt::{Format, info, warn};
use embassy_net::tcp::TcpSocket;
use embassy_time::{Duration, Instant, with_timeout};
use rustls::ClientConfig;
use rustls::pki_types::ServerName;

use self::provider::TicketStore;
use self::stream::{Error, TlsStream};
use super::connector::{ConnectError, Connection, Connector, NetBuffers, NotReady, TcpConnector};
use crate::clock;

/// Free heap below which no handshake starts, in bytes.
///
/// A full handshake takes about 12.6 KiB on the board; the rest, over 5 KiB,
/// is left for Wi-Fi and BLE buffers, which allocate while it runs (the spike
/// came through a low of 4.2 KiB free). The board idles at 26 to 29 KiB free,
/// less the 4 to 5 KiB this connector keeps once it has connected.
pub const HEAP_FLOOR: usize = 18 * 1024;

/// How long [`TlsConn::close`] waits for the FIN to go out.
const FIN_WAIT: Duration = Duration::from_secs(2);

static PLATFORM: provider::Platform = provider::Platform {
    before_op: crate::wdt::feed_now,
    fill_random,
    unix_now,
};

fn fill_random(buf: &mut [u8]) {
    esp_hal::rng::Rng::new().read(buf);
}

fn unix_now() -> Option<u64> {
    clock::now_unix().and_then(|t| u64::try_from(t).ok())
}

/// What `/metrics` shows.
static STATS: CsMutex<RefCell<TlsStats>> = CsMutex::new(RefCell::new(TlsStats {
    full: 0,
    resumed: 0,
    last_handshake_ms: None,
    last_error: None,
    heap_free_min: None,
}));

/// The TLS figures, for the pusher's statistics.
pub fn stats() -> TlsStats {
    let mut stats = critical_section::with(|cs| *STATS.borrow_ref(cs));
    let min = HEAP_FREE_MIN.load(Ordering::Relaxed);
    stats.heap_free_min = (min != u32::MAX).then_some(min);
    stats
}

fn record_error(error: TlsError) {
    critical_section::with(|cs| STATS.borrow_ref_mut(cs).last_error = Some(error));
}

/// The class of a failure, for `jura_push_tls_error`.
fn class<E>(error: &Error<E>) -> TlsError {
    match error {
        Error::Io(_) | Error::Eof => TlsError::Io,
        Error::RecordTooLarge(_) => TlsError::RecordTooLarge,
        Error::OutgoingTooSmall | Error::ReadBufferTooSmall(_) => TlsError::Other,
        Error::NotWritable => TlsError::Io,
        Error::Tls(e) => match e {
            rustls::Error::InvalidCertificate(_) => TlsError::Cert,
            rustls::Error::AlertReceived(_) => TlsError::Alert,
            rustls::Error::PeerIncompatible(_)
            | rustls::Error::PeerMisbehaved(_)
            | rustls::Error::InvalidMessage(_)
            | rustls::Error::DecryptError => TlsError::Peer,
            _ => TlsError::Other,
        },
    }
}

// ---------------------------------------------------------- heap low-water

/// Whether a TLS connection is open, so that allocations are watched.
static WATCHING: AtomicBool = AtomicBool::new(false);

/// The lowest free heap seen while [`WATCHING`]; `u32::MAX` before the first.
static HEAP_FREE_MIN: AtomicU32 = AtomicU32::new(u32::MAX);

/// Watches the free heap from creation to drop.
struct HeapWatch;

impl HeapWatch {
    fn start() -> Self {
        note_free(esp_alloc::HEAP.free());
        WATCHING.store(true, Ordering::Relaxed);
        Self
    }
}

impl Drop for HeapWatch {
    fn drop(&mut self) {
        WATCHING.store(false, Ordering::Relaxed);
    }
}

fn note_free(free: usize) {
    HEAP_FREE_MIN.fetch_min(u32::try_from(free).unwrap_or(u32::MAX), Ordering::Relaxed);
}

/// Called by esp-alloc after every allocation, from any context, outside its
/// lock.
#[unsafe(no_mangle)]
fn _esp_alloc_alloc(
    heap: &esp_alloc::EspHeap,
    _caps: esp_alloc::export::enumset::EnumSet<esp_alloc::MemoryCapability>,
    _ptr: usize,
    _size: usize,
) {
    if WATCHING.load(Ordering::Relaxed) {
        note_free(heap.free());
    }
}

#[unsafe(no_mangle)]
fn _esp_alloc_dealloc(_heap: &esp_alloc::EspHeap, _ptr: usize, _size: usize) {}

// --------------------------------------------------------------- connector

/// TLS over TCP, resuming sessions from one stored ticket.
pub struct TlsConnector {
    tcp: TcpConnector,
    store: Arc<TicketStore>,
    /// Built at the first connection and kept, so tickets resume.
    config: Option<Arc<ClientConfig>>,
}

impl TlsConnector {
    /// The connector. Call once: it installs the provider's platform hooks.
    pub fn new(tcp: TcpConnector) -> Self {
        provider::install(&PLATFORM);
        Self {
            tcp,
            store: Arc::new(TicketStore::default()),
            config: None,
        }
    }
}

impl Connector for TlsConnector {
    type Conn<'a> = TlsConn<'a>;

    fn scheme(&self) -> Scheme {
        Scheme::Https
    }

    fn ready(&self) -> Result<(), NotReady> {
        if clock::now_unix().is_none() {
            return Err(NotReady::Clock);
        }
        if !esp_hal::rng::TrngSource::is_enabled() {
            return Err(NotReady::Entropy);
        }
        if esp_alloc::HEAP.free() < HEAP_FLOOR {
            return Err(NotReady::LowMemory);
        }
        Ok(())
    }

    async fn connect<'a>(
        &mut self,
        host: &str,
        port: u16,
        buffers: NetBuffers<'a>,
    ) -> Result<TlsConn<'a>, ConnectError> {
        let socket = self
            .tcp
            .open(host, port, buffers.tcp_rx, buffers.tcp_tx)
            .await?;
        let watch = HeapWatch::start();
        let failed = |error: TlsError| {
            record_error(error);
            ConnectError::Tls(error)
        };
        let name = ServerName::try_from(host)
            .map_err(|_| failed(TlsError::Other))?
            .to_owned();
        let config = match &self.config {
            Some(config) => config.clone(),
            None => {
                let config = provider::client_config(self.store.clone()).map_err(|_| {
                    warn!("push: the TLS configuration could not be built");
                    failed(TlsError::Other)
                })?;
                self.config = Some(config.clone());
                config
            }
        };
        let started = Instant::now();
        let (stream, handshake) = TlsStream::connect(
            config,
            name,
            socket,
            buffers.tls_in,
            buffers.tls_out,
            embassy_futures::yield_now,
        )
        .await
        .map_err(|e| failed(class(&e)))?;
        let ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
        info!(
            "push: TLS handshake in {=u32} ms, {}",
            ms,
            if handshake.resumed { "resumed" } else { "full" }
        );
        critical_section::with(|cs| {
            let mut stats = STATS.borrow_ref_mut(cs);
            if handshake.resumed {
                stats.resumed = stats.resumed.saturating_add(1);
            } else {
                stats.full = stats.full.saturating_add(1);
            }
            stats.last_handshake_ms = Some(ms);
            stats.last_error = None;
        });
        Ok(TlsConn {
            stream,
            _watch: watch,
        })
    }
}

/// An open TLS connection.
pub struct TlsConn<'a> {
    stream: TlsStream<'a, TcpSocket<'a>>,
    _watch: HeapWatch,
}

/// A failed read or write, by class.
#[derive(Debug, Clone, Copy, Format)]
pub struct TlsIoError(pub TlsError);

impl core::fmt::Display for TlsIoError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.0.label())
    }
}

impl core::error::Error for TlsIoError {}

impl embedded_io_async::Error for TlsIoError {
    fn kind(&self) -> embedded_io_async::ErrorKind {
        embedded_io_async::ErrorKind::Other
    }
}

fn io_error<E>(error: Error<E>) -> TlsIoError {
    let class = class(&error);
    record_error(class);
    TlsIoError(class)
}

impl embedded_io_async::ErrorType for TlsConn<'_> {
    type Error = TlsIoError;
}

impl embedded_io_async::Read for TlsConn<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, TlsIoError> {
        self.stream.read(buf).await.map_err(io_error)
    }
}

impl embedded_io_async::Write for TlsConn<'_> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, TlsIoError> {
        self.stream.write(buf).await.map_err(io_error)
    }

    async fn flush(&mut self) -> Result<(), TlsIoError> {
        self.stream.flush().await.map_err(io_error)
    }
}

impl Connection for TlsConn<'_> {
    async fn close(self) {
        let mut socket = self.stream.close().await;
        socket.close();
        let _ = with_timeout(FIN_WAIT, socket.flush()).await;
    }
}
