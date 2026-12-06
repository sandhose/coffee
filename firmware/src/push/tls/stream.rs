//! A TLS client stream over rustls's unbuffered API and any
//! `embedded_io_async` byte stream, with record buffers the caller owns.
//!
//! Portable, shared with the host proof like `provider`. rustls decrypts in
//! place in `incoming`, so `incoming` must hold the largest record the server
//! sends ([`Error::RecordTooLarge`] otherwise); `outgoing` must hold the
//! largest handshake flight and one encrypted record of up to its own length
//! less [`RECORD_OVERHEAD`] of plaintext.
//!
//! rustls 0.23 then queues each application-data record's plaintext on the
//! heap until it is read, so a buffer passed to [`TlsStream::read`] must hold
//! a whole record's payload; `incoming.len()` bytes always do. The only
//! allocation made here is the boxed connection state.

extern crate alloc;

use alloc::boxed::Box;
use alloc::sync::Arc;
use core::future::Future;

use embedded_io_async::{Read, Write};
use rustls::client::UnbufferedClientConnection;
use rustls::pki_types::ServerName;
use rustls::unbuffered::{ConnectionState, EncodeError, EncryptError, UnbufferedStatus};
use rustls::{ClientConfig, HandshakeKind};

/// What a TLS 1.3 record adds to its plaintext: the 5-byte header, the inner
/// content type and the 16-byte AES-GCM tag.
pub const RECORD_OVERHEAD: usize = 5 + 1 + 16;

/// Why a TLS operation failed.
pub enum Error<E> {
    /// The underlying stream failed.
    Io(E),
    /// The underlying stream ended mid-handshake or mid-record.
    Eof,
    /// rustls refused the peer or the data.
    Tls(rustls::Error),
    /// A record did not fit `incoming`; carries its length.
    RecordTooLarge(usize),
    /// `outgoing` was too small for a flight.
    OutgoingTooSmall,
    /// The buffer given to [`TlsStream::read`] was shorter than a record's
    /// payload; carries the payload's length.
    ReadBufferTooSmall(usize),
    /// The connection was not in a state to send application data: the peer
    /// closed it, or sent data nobody had asked for.
    NotWritable,
}

impl<E> From<rustls::Error> for Error<E> {
    fn from(e: rustls::Error) -> Self {
        Error::Tls(e)
    }
}

impl<E> From<EncodeError> for Error<E> {
    fn from(_: EncodeError) -> Self {
        Error::OutgoingTooSmall
    }
}

impl<E> From<EncryptError> for Error<E> {
    fn from(_: EncryptError) -> Self {
        Error::OutgoingTooSmall
    }
}

/// How the handshake went.
#[derive(Clone, Copy, Debug)]
pub struct Handshake {
    /// Whether a stored session was resumed.
    pub resumed: bool,
}

/// An open TLS connection.
pub struct TlsStream<'b, S> {
    io: S,
    tls: Box<UnbufferedClientConnection>,
    incoming: &'b mut [u8],
    /// Bytes of `incoming` received and not yet discarded.
    used: usize,
    outgoing: &'b mut [u8],
    /// Encoded bytes waiting in `outgoing` for a `TransmitTlsData` state.
    pending_out: usize,
    peer_closed: bool,
}

impl<'b, S: Read + Write> TlsStream<'b, S> {
    /// Runs the handshake over `io`, an open byte stream, for `name`.
    ///
    /// `idle` is awaited after every `process_tls_records` call, so other
    /// tasks get the executor between the synchronous crypto steps.
    pub async fn connect<F: Future<Output = ()>>(
        config: Arc<ClientConfig>,
        name: ServerName<'static>,
        io: S,
        incoming: &'b mut [u8],
        outgoing: &'b mut [u8],
        mut idle: impl FnMut() -> F,
    ) -> Result<(Self, Handshake), Error<S::Error>> {
        let tls = Box::new(UnbufferedClientConnection::new(config, name)?);
        let mut stream = Self {
            io,
            tls,
            incoming,
            used: 0,
            outgoing,
            pending_out: 0,
            peer_closed: false,
        };
        loop {
            let UnbufferedStatus { discard, state } = stream
                .tls
                .process_tls_records(&mut stream.incoming[..stream.used]);
            let mut need_read = false;
            let mut done = false;
            match state? {
                ConnectionState::EncodeTlsData(mut state) => {
                    stream.pending_out +=
                        state.encode(&mut stream.outgoing[stream.pending_out..])?;
                }
                ConnectionState::TransmitTlsData(state) => {
                    let out = &stream.outgoing[..stream.pending_out];
                    stream.io.write_all(out).await.map_err(Error::Io)?;
                    stream.io.flush().await.map_err(Error::Io)?;
                    stream.pending_out = 0;
                    state.done();
                }
                ConnectionState::WriteTraffic(_) | ConnectionState::ReadTraffic(_) => done = true,
                ConnectionState::PeerClosed | ConnectionState::Closed => return Err(Error::Eof),
                _ => need_read = true,
            }
            stream.drop_front(discard);
            idle().await;
            if done {
                break;
            }
            if need_read && !stream.receive().await? {
                return Err(Error::Eof);
            }
        }
        let resumed = stream.tls.handshake_kind() == Some(HandshakeKind::Resumed);
        Ok((stream, Handshake { resumed }))
    }

    /// Reads one record's application data into `buf`; 0 once the peer has
    /// closed.
    pub async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error<S::Error>> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.peer_closed {
                return Ok(0);
            }
            let UnbufferedStatus { mut discard, state } = self
                .tls
                .process_tls_records(&mut self.incoming[..self.used]);
            let mut need_read = false;
            let mut read = 0;
            match state? {
                ConnectionState::ReadTraffic(mut state) => {
                    if let Some(len) = state.peek_len()
                        && len.get() > buf.len()
                    {
                        return Err(Error::ReadBufferTooSmall(len.get()));
                    }
                    if let Some(record) = state.next_record() {
                        let record = record?;
                        discard += record.discard;
                        read = record.payload.len();
                        buf[..read].copy_from_slice(record.payload);
                    }
                }
                ConnectionState::EncodeTlsData(mut state) => {
                    self.pending_out += state.encode(&mut self.outgoing[self.pending_out..])?;
                }
                ConnectionState::TransmitTlsData(state) => {
                    let out = &self.outgoing[..self.pending_out];
                    self.io.write_all(out).await.map_err(Error::Io)?;
                    self.io.flush().await.map_err(Error::Io)?;
                    self.pending_out = 0;
                    state.done();
                }
                ConnectionState::PeerClosed | ConnectionState::Closed => self.peer_closed = true,
                _ => need_read = true,
            }
            self.drop_front(discard);
            if read > 0 {
                return Ok(read);
            }
            if need_read && !self.receive().await? {
                return Err(Error::Eof);
            }
        }
    }

    /// Encrypts and sends up to `outgoing.len() - RECORD_OVERHEAD` bytes of
    /// `buf` as one record; returns how many were sent.
    pub async fn write(&mut self, buf: &[u8]) -> Result<usize, Error<S::Error>> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let UnbufferedStatus { discard, state } = self
                .tls
                .process_tls_records(&mut self.incoming[..self.used]);
            match state? {
                ConnectionState::WriteTraffic(mut state) => {
                    let n = buf
                        .len()
                        .min(self.outgoing.len().saturating_sub(RECORD_OVERHEAD));
                    let len = state.encrypt(&buf[..n], self.outgoing)?;
                    self.drop_front(discard);
                    self.io
                        .write_all(&self.outgoing[..len])
                        .await
                        .map_err(Error::Io)?;
                    return Ok(n);
                }
                ConnectionState::EncodeTlsData(mut state) => {
                    self.pending_out += state.encode(&mut self.outgoing[self.pending_out..])?;
                }
                ConnectionState::TransmitTlsData(state) => {
                    let out = &self.outgoing[..self.pending_out];
                    self.io.write_all(out).await.map_err(Error::Io)?;
                    self.pending_out = 0;
                    state.done();
                }
                _ => return Err(Error::NotWritable),
            }
            self.drop_front(discard);
        }
    }

    /// Flushes the underlying stream.
    pub async fn flush(&mut self) -> Result<(), Error<S::Error>> {
        self.io.flush().await.map_err(Error::Io)
    }

    /// Sends `close_notify` if the connection can still send, and returns the
    /// underlying stream for the caller to close.
    pub async fn close(mut self) -> S {
        let UnbufferedStatus { state, .. } = self
            .tls
            .process_tls_records(&mut self.incoming[..self.used]);
        if let Ok(ConnectionState::WriteTraffic(mut state)) = state
            && let Ok(len) = state.queue_close_notify(self.outgoing)
        {
            let _ = self.io.write_all(&self.outgoing[..len]).await;
            let _ = self.io.flush().await;
        }
        self.io
    }

    /// Reads more bytes from the stream into `incoming`; `false` at its end.
    async fn receive(&mut self) -> Result<bool, Error<S::Error>> {
        if self.used == self.incoming.len() {
            let len = usize::from(u16::from_be_bytes([self.incoming[3], self.incoming[4]])) + 5;
            return Err(Error::RecordTooLarge(len));
        }
        let n = self
            .io
            .read(&mut self.incoming[self.used..])
            .await
            .map_err(Error::Io)?;
        self.used += n;
        Ok(n > 0)
    }

    fn drop_front(&mut self, n: usize) {
        if n != 0 {
            self.incoming.copy_within(n..self.used, 0);
            self.used -= n;
        }
    }
}
