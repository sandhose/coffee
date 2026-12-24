//! A firmware upload through the parts of the board's HTTP server that can cut
//! it off: `edge-http`'s connection loop over [`Paced`] over
//! [`edge_nal::WithTimeout`], on a clock the test advances.
//!
//! The socket's timing and the flash's are made up; the handler reads the body
//! the way the firmware's `ota::Update::apply` does, a sector at a time.

use std::cell::RefCell;
use std::convert::Infallible;
use std::fmt::{Debug, Display};
use std::future::{Future, pending};
use std::pin::pin;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

use coffee_core::paced::Paced;
use coffee_core::request::content_length;
use edge_http::io::Error as HttpError;
use edge_http::io::server::{Connection, Handler, handle_connection};
use edge_nal::{Close, Readable, TcpShutdown, TcpSplit, WithTimeout};
use embassy_time::{Duration, Instant, MockDriver, Timer};
use embedded_io_async::{ErrorType, Read, Write};

/// The firmware's `http::IO_TIMEOUT_MS`.
const IO_TIMEOUT_MS: u32 = 10_000;
/// The firmware's `http::IDLE_TIMEOUT_MS`.
const IDLE_TIMEOUT_MS: u32 = 5_000;
/// The firmware's `http::RX_BUF_LEN`, the most that arrives between two reads.
const RX_BUF_LEN: usize = 1024;
/// The firmware's `http::HEADER_BUF_LEN` and `http::MAX_HEADERS`.
const HEADER_BUF_LEN: usize = 2048;
const MAX_HEADERS: usize = 32;
const SECTOR: usize = 4096;
/// Erasing and writing one sector.
const FLASH: Duration = Duration::from_millis(55);
const IMAGE_LEN: usize = 1_950_000;

/// What the client sends, and when.
#[derive(Clone, Copy)]
struct Link {
    /// Bytes per arrival.
    segment: usize,
    /// Time before each arrival.
    gap_ms: u64,
    /// Longer waits, by the offset in the request they come before.
    stalls: &'static [(usize, u64)],
}

struct Client<'a> {
    link: Link,
    request: &'a [u8],
    arrived: usize,
    read: usize,
    next_stall: usize,
    response: &'a RefCell<Vec<u8>>,
}

impl ErrorType for Client<'_> {
    type Error = Infallible;
}

impl Read for Client<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Infallible> {
        if self.read == self.arrived {
            if self.arrived == self.request.len() {
                // The client keeps the connection open for the response.
                return pending().await;
            }
            let mut wait = self.link.gap_ms;
            if let Some(&(at, ms)) = self.link.stalls.get(self.next_stall)
                && self.arrived >= at
            {
                self.next_stall += 1;
                wait += ms;
            }
            Timer::after_millis(wait).await;
            self.arrived = self.request.len().min(self.arrived + self.link.segment);
        }
        // `edge-http` reads the head a byte at a time.
        let waiting = &self.request[self.read..self.arrived];
        let n = buf.len().min(waiting.len());
        buf[..n].copy_from_slice(&waiting[..n]);
        self.read += n;
        Ok(n)
    }
}

impl Write for Client<'_> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Infallible> {
        self.response.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }

    async fn flush(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

impl Readable for Client<'_> {
    async fn readable(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

impl TcpSplit for Client<'_> {
    type Read<'a>
        = Self
    where
        Self: 'a;
    type Write<'a>
        = Self
    where
        Self: 'a;

    fn split(&mut self) -> (Self::Read<'_>, Self::Write<'_>) {
        unreachable!("only a protocol upgrade splits the socket")
    }
}

impl TcpShutdown for Client<'_> {
    async fn close(&mut self, _: Close) -> Result<(), Infallible> {
        Ok(())
    }

    async fn abort(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

/// Reads the body into `flash`.
struct Upload<'a> {
    flash: &'a RefCell<Vec<u8>>,
}

impl Handler for Upload<'_> {
    type Error<E>
        = HttpError<E>
    where
        E: Debug;

    async fn handle<T, const N: usize>(
        &self,
        _: impl Display + Copy,
        conn: &mut Connection<'_, T, N>,
    ) -> Result<(), Self::Error<T::Error>>
    where
        T: Read + Write + TcpSplit,
    {
        let length = content_length(conn.headers()?.headers.get("Content-Length")).unwrap();
        let mut left = length as usize;
        let mut sector = [0; SECTOR];
        while left > 0 {
            let chunk = &mut sector[..left.min(SECTOR)];
            if conn.read_exact(chunk).await.is_err() {
                let socket = conn.unbind()?;
                return socket
                    .write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n")
                    .await
                    .map_err(HttpError::Io);
            }
            Timer::after(FLASH).await;
            self.flash.borrow_mut().extend_from_slice(chunk);
            left -= chunk.len();
        }
        conn.initiate_response(200, Some("OK"), &[("Connection", "Close")])
            .await?;
        conn.write_all(b"rebooting\n").await
    }
}

/// How an upload ended.
struct Outcome {
    status: String,
    written: Vec<u8>,
    seconds: u64,
}

fn image() -> Vec<u8> {
    (0..IMAGE_LEN).map(|i| (i % 251) as u8).collect()
}

/// The tests share one mock clock.
fn clock() -> MutexGuard<'static, ()> {
    static CLOCK: Mutex<()> = Mutex::new(());
    CLOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Polls `future`, advancing the clock whenever it waits.
fn run(future: impl Future<Output = ()>) {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    while future.as_mut().poll(&mut context) == Poll::Pending {
        MockDriver::get().advance(Duration::from_millis(1));
    }
}

fn upload(image: &[u8], link: Link) -> Outcome {
    let _clock = clock();
    let mut request = format!(
        "POST /update HTTP/1.1\r\nHost: board\r\nUser-Agent: curl/8.7.1\r\nAccept: */*\r\n\
         Authorization: Bearer 0123456789abcdef0123456789abcdef\r\n\
         Content-Length: {}\r\nContent-Type: application/x-www-form-urlencoded\r\n\r\n",
        image.len()
    )
    .into_bytes();
    request.extend_from_slice(image);

    let (response, flash) = (RefCell::default(), RefCell::default());
    let client = Client {
        link,
        request: &request,
        arrived: 0,
        read: 0,
        next_stall: 0,
        response: &response,
    };
    let socket = Paced::new(
        WithTimeout::new(IO_TIMEOUT_MS, client),
        || Instant::now().as_millis(),
        || {},
    );
    let mut header_buf = [0; HEADER_BUF_LEN];
    let started = Instant::now();
    run(handle_connection::<_, _, MAX_HEADERS>(
        socket,
        &mut header_buf,
        Some(IDLE_TIMEOUT_MS),
        0,
        Upload { flash: &flash },
    ));

    let response = String::from_utf8(response.into_inner()).unwrap();
    Outcome {
        status: response.lines().next().unwrap_or_default().to_owned(),
        written: flash.into_inner(),
        seconds: started.elapsed().as_secs(),
    }
}

#[track_caller]
fn assert_uploaded(link: Link) -> Outcome {
    let image = image();
    let outcome = upload(&image, link);
    assert_eq!(outcome.status, "HTTP/1.1 200 OK");
    assert!(outcome.written == image, "the flash holds another image");
    outcome
}

#[test]
fn an_upload_over_the_lan_is_written_whole() {
    let outcome = assert_uploaded(Link {
        segment: RX_BUF_LEN,
        gap_ms: 5,
        stalls: &[],
    });
    assert!((20..60).contains(&outcome.seconds), "{}", outcome.seconds);
}

#[test]
fn an_upload_over_a_very_slow_link_is_written_whole() {
    let outcome = assert_uploaded(Link {
        segment: RX_BUF_LEN,
        gap_ms: 1_000,
        stalls: &[],
    });
    assert!(outcome.seconds > 30 * 60, "{}", outcome.seconds);
    // Tiny segments, at about 660 B/s.
    assert_uploaded(Link {
        segment: 100,
        gap_ms: 150,
        stalls: &[],
    });
}

#[test]
fn stalls_shorter_than_the_read_timeout_do_not_end_an_upload() {
    // Before the first byte, after the head, and in the middle.
    assert_uploaded(Link {
        segment: RX_BUF_LEN,
        gap_ms: 5,
        stalls: &[
            (0, 4_500),
            (1_024, 9_500),
            (900_000, 9_500),
            (901_000, 9_500),
        ],
    });
}

#[test]
fn a_stall_longer_than_the_read_timeout_ends_an_upload() {
    let outcome = upload(
        &image(),
        Link {
            segment: RX_BUF_LEN,
            gap_ms: 5,
            stalls: &[(900_000, 10_500)],
        },
    );
    assert_eq!(outcome.status, "HTTP/1.1 400 Bad Request");
    assert!(outcome.written.len() < 900_000);
}

#[test]
fn a_trickled_upload_is_cut_off_before_anything_is_written() {
    let outcome = upload(
        &image(),
        Link {
            segment: 16,
            gap_ms: 100,
            stalls: &[],
        },
    );
    assert_eq!(outcome.status, "HTTP/1.1 400 Bad Request");
    assert!(outcome.written.is_empty());
    assert!(outcome.seconds < 25, "{}", outcome.seconds);
}
