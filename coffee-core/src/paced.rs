//! The socket wrapper that holds a client of the board's HTTP servers to
//! [`Pace`].

use edge_nal::{Close, Readable, TcpShutdown, TcpSplit};
use embedded_io_async::{ErrorType, Read, Write};

use crate::request::Pace;

/// A socket that reports the end of the stream once its client falls behind
/// [`Pace`].
///
/// Goes around [`edge_nal::WithTimeout`], which bounds the one read this cannot
/// interrupt. Only reads through the whole socket are paced: `edge-http` splits
/// one only for a protocol upgrade, which no handler of the board's does.
pub struct Paced<T> {
    socket: T,
    pace: Pace,
    now_ms: fn() -> u64,
    cut: fn(),
}

impl<T> Paced<T> {
    /// Wraps a socket nothing was read from yet. `now_ms` is a monotonic
    /// clock, and `cut` is called for every read the pace refuses.
    pub const fn new(socket: T, now_ms: fn() -> u64, cut: fn()) -> Self {
        Self {
            socket,
            pace: Pace::new(),
            now_ms,
            cut,
        }
    }
}

impl<T: ErrorType> ErrorType for Paced<T> {
    type Error = T::Error;
}

impl<T: Read> Read for Paced<T> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        if !self.pace.allows((self.now_ms)()) {
            (self.cut)();
            return Ok(0);
        }
        let n = self.socket.read(buf).await?;
        self.pace.received(n);
        Ok(n)
    }
}

impl<T: Write> Write for Paced<T> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        self.socket.write(buf).await
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        self.socket.flush().await
    }
}

impl<T: Readable> Readable for Paced<T> {
    async fn readable(&mut self) -> Result<(), Self::Error> {
        self.socket.readable().await
    }
}

impl<T: TcpSplit> TcpSplit for Paced<T> {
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

impl<T: TcpShutdown> TcpShutdown for Paced<T> {
    async fn close(&mut self, what: Close) -> Result<(), Self::Error> {
        self.socket.close(what).await
    }

    async fn abort(&mut self) -> Result<(), Self::Error> {
        self.socket.abort().await
    }
}
