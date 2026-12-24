//! Just enough HTTP/1.1 for the API's requests: the request head, and a response
//! parser fed whatever slices the connection hands back.
//!
//! The parser keeps the status, the framing (`Content-Length`, chunked, or
//! until close), whether the connection may be reused, and the first
//! [`BODY_CAP`] bytes of the body. Header lines longer than [`LINE_CAP`] are
//! skipped whole; none of the headers it reads is that long. Workers set
//! `Content-Length` on these responses, and chunked framing is decoded anyway
//! in case a proxy on the way re-frames them.

use core::fmt::{self, Write as _};

use heapless::Vec;

use super::endpoint::Endpoint;
use super::heartbeat::Facts;
use super::json::Overflow;

/// Response body bytes kept. The success bodies are under 128 bytes.
pub const BODY_CAP: usize = 256;

/// Longest header line inspected.
pub const LINE_CAP: usize = 80;

/// Which API call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request<'a> {
    /// `POST /v1/events` with a JSON body of this many bytes.
    Events {
        /// Body length.
        content_length: usize,
    },
    /// `GET /v1/cursor?machine=<serial>`.
    Cursor {
        /// Machine serial.
        machine: u16,
    },
    /// The same `GET /v1/cursor`, with what the board says about itself.
    Heartbeat {
        /// Machine serial.
        machine: u16,
        /// The other query parameters.
        facts: Facts<'a>,
    },
    /// `POST /v1/snapshots` with a JSON body of this many bytes.
    Snapshot {
        /// Body length.
        content_length: usize,
    },
    /// `POST /v1/readings` with a JSON body of this many bytes.
    Reading {
        /// Body length.
        content_length: usize,
    },
    /// `GET /v1/snapshots/cursor?machine=<serial>`.
    SnapshotCursor {
        /// Machine serial.
        machine: u16,
    },
}

struct Out<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl fmt::Write for Out<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.len + s.len();
        let dst = self.buf.get_mut(self.len..end).ok_or(fmt::Error)?;
        dst.copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// Writes the request head (request line, headers and the blank line) into
/// `buf`, returning its length. `token` is the device bearer token.
pub fn write_head(
    buf: &mut [u8],
    endpoint: &Endpoint<'_>,
    request: Request<'_>,
    token: &str,
) -> Result<usize, Overflow> {
    let mut out = Out { buf, len: 0 };
    let result = (|| -> fmt::Result {
        match request {
            Request::Events { .. } => write!(out, "POST {}/v1/events", endpoint.prefix)?,
            Request::Cursor { machine } => {
                write!(out, "GET {}/v1/cursor?machine={machine}", endpoint.prefix)?
            }
            Request::Heartbeat { machine, facts } => {
                write!(out, "GET {}/v1/cursor?machine={machine}", endpoint.prefix)?;
                facts.write_query(&mut out)?;
            }
            Request::Snapshot { .. } => write!(out, "POST {}/v1/snapshots", endpoint.prefix)?,
            Request::Reading { .. } => write!(out, "POST {}/v1/readings", endpoint.prefix)?,
            Request::SnapshotCursor { machine } => write!(
                out,
                "GET {}/v1/snapshots/cursor?machine={machine}",
                endpoint.prefix
            )?,
        }
        write!(out, " HTTP/1.1\r\nHost: {}", endpoint.authority_host)?;
        if !endpoint.port_is_default() {
            write!(out, ":{}", endpoint.port)?;
        }
        write!(out, "\r\nAuthorization: Bearer {token}\r\n")?;
        if let Request::Events { content_length }
        | Request::Snapshot { content_length }
        | Request::Reading { content_length } = request
        {
            write!(
                out,
                "Content-Type: application/json\r\nContent-Length: {content_length}\r\n"
            )?;
        }
        out.write_str("\r\n")
    })();
    result.map_err(|_| Overflow)?;
    Ok(out.len)
}

/// Why a response could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ParseError {
    /// The status line is not `HTTP/1.x NNN ...`.
    StatusLine,
    /// A malformed `Content-Length` or chunk size.
    Framing,
    /// The connection ended before the response did.
    Truncated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    StatusLine,
    Headers,
    Body { remaining: u64 },
    UntilClose,
    ChunkSize,
    ChunkData { remaining: u64 },
    ChunkDataEnd,
    Trailers,
    Done,
}

/// An incremental HTTP/1.1 response parser.
#[derive(Debug)]
pub struct ResponseParser {
    state: State,
    line: Vec<u8, LINE_CAP>,
    line_overflow: bool,
    status: u16,
    content_length: Option<u64>,
    chunked: bool,
    close: bool,
    body: Vec<u8, BODY_CAP>,
    body_truncated: bool,
}

impl Default for ResponseParser {
    fn default() -> Self {
        Self::new()
    }
}

impl ResponseParser {
    /// Ready for a status line.
    pub const fn new() -> Self {
        Self {
            state: State::StatusLine,
            line: Vec::new(),
            line_overflow: false,
            status: 0,
            content_length: None,
            chunked: false,
            close: false,
            body: Vec::new(),
            body_truncated: false,
        }
    }

    /// Feeds bytes read from the connection. Returns how many were consumed:
    /// fewer than `input.len()` only once the response is complete (the rest
    /// belongs to whatever follows it).
    pub fn feed(&mut self, input: &[u8]) -> Result<usize, ParseError> {
        let mut i = 0;
        while i < input.len() && self.state != State::Done {
            match self.state {
                State::Body { remaining } | State::ChunkData { remaining } => {
                    let take =
                        (input.len() - i).min(usize::try_from(remaining).unwrap_or(usize::MAX));
                    self.keep(&input[i..i + take]);
                    i += take;
                    let remaining = remaining - take as u64;
                    self.state = match (self.state, remaining) {
                        (State::Body { .. }, 0) => State::Done,
                        (State::Body { .. }, r) => State::Body { remaining: r },
                        (_, 0) => State::ChunkDataEnd,
                        (_, r) => State::ChunkData { remaining: r },
                    };
                }
                State::UntilClose => {
                    self.keep(&input[i..]);
                    i = input.len();
                }
                _ => {
                    let b = input[i];
                    i += 1;
                    if b == b'\n' {
                        self.end_line()?;
                    } else if b != b'\r' && self.line.push(b).is_err() {
                        self.line_overflow = true;
                    }
                }
            }
        }
        Ok(i)
    }

    /// Tells the parser the connection closed. Completes a body framed by the
    /// close; anything else unfinished is [`ParseError::Truncated`].
    pub fn finish(&mut self) -> Result<(), ParseError> {
        match self.state {
            State::Done => Ok(()),
            State::UntilClose => {
                self.state = State::Done;
                Ok(())
            }
            _ => Err(ParseError::Truncated),
        }
    }

    /// Whether the whole response has been read.
    pub fn is_done(&self) -> bool {
        self.state == State::Done
    }

    /// The status code (0 before the status line).
    pub fn status(&self) -> u16 {
        self.status
    }

    /// The kept start of the body.
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// Whether the body was longer than [`BODY_CAP`].
    pub fn body_truncated(&self) -> bool {
        self.body_truncated
    }

    /// Whether the connection may carry another request once this response is
    /// done.
    pub fn reusable(&self) -> bool {
        self.state == State::Done && !self.close
    }

    fn keep(&mut self, bytes: &[u8]) {
        let room = BODY_CAP - self.body.len();
        if bytes.len() > room {
            self.body_truncated = true;
        }
        let _ = self.body.extend_from_slice(&bytes[..bytes.len().min(room)]);
    }

    fn end_line(&mut self) -> Result<(), ParseError> {
        let overflow = core::mem::take(&mut self.line_overflow);
        let line = core::mem::take(&mut self.line);
        match self.state {
            State::StatusLine => {
                let rest = line
                    .strip_prefix(b"HTTP/1.")
                    .ok_or(ParseError::StatusLine)?;
                let (minor, rest) = rest.split_first().ok_or(ParseError::StatusLine)?;
                let code = rest
                    .strip_prefix(b" ")
                    .and_then(|r| r.get(..3))
                    .filter(|c| c.iter().all(u8::is_ascii_digit))
                    .ok_or(ParseError::StatusLine)?;
                if rest.len() > 4 && rest[4] != b' ' {
                    return Err(ParseError::StatusLine);
                }
                self.status = code
                    .iter()
                    .fold(0u16, |acc, d| acc * 10 + u16::from(d - b'0'));
                self.close = *minor == b'0';
                self.state = State::Headers;
            }
            State::Headers if line.is_empty() => self.end_headers(),
            State::Headers if !overflow => self.header(&line)?,
            State::Headers => {}
            State::ChunkSize => {
                let digits = line.split(|b| *b == b';').next().unwrap_or(&[]);
                let size = parse_hex(digits).ok_or(ParseError::Framing)?;
                self.state = if size == 0 {
                    State::Trailers
                } else {
                    State::ChunkData { remaining: size }
                };
            }
            State::ChunkDataEnd if line.is_empty() => self.state = State::ChunkSize,
            State::ChunkDataEnd => return Err(ParseError::Framing),
            State::Trailers if line.is_empty() => self.state = State::Done,
            State::Trailers => {}
            State::Body { .. } | State::ChunkData { .. } | State::UntilClose | State::Done => {}
        }
        Ok(())
    }

    fn header(&mut self, line: &[u8]) -> Result<(), ParseError> {
        let Some(colon) = line.iter().position(|b| *b == b':') else {
            return Ok(());
        };
        let (name, value) = line.split_at(colon);
        let value = trim(&value[1..]);
        if name.eq_ignore_ascii_case(b"content-length") {
            let len = parse_dec(value).ok_or(ParseError::Framing)?;
            if self.content_length.is_some_and(|l| l != len) {
                return Err(ParseError::Framing);
            }
            self.content_length = Some(len);
        } else if name.eq_ignore_ascii_case(b"transfer-encoding") {
            self.chunked = value
                .rsplit(|b| *b == b',')
                .next()
                .is_some_and(|last| trim(last).eq_ignore_ascii_case(b"chunked"));
        } else if name.eq_ignore_ascii_case(b"connection") {
            for token in value.split(|b| *b == b',') {
                let token = trim(token);
                if token.eq_ignore_ascii_case(b"close") {
                    self.close = true;
                } else if token.eq_ignore_ascii_case(b"keep-alive") {
                    self.close = false;
                }
            }
        }
        Ok(())
    }

    fn end_headers(&mut self) {
        if (100..200).contains(&self.status) {
            // An interim response; the real one follows.
            *self = Self::new();
            return;
        }
        self.state = if matches!(self.status, 204 | 304) {
            State::Done
        } else if self.chunked {
            State::ChunkSize
        } else {
            match self.content_length {
                Some(0) => State::Done,
                Some(remaining) => State::Body { remaining },
                None => {
                    self.close = true;
                    State::UntilClose
                }
            }
        };
    }
}

fn trim(mut s: &[u8]) -> &[u8] {
    while let [b' ' | b'\t', rest @ ..] = s {
        s = rest;
    }
    while let [rest @ .., b' ' | b'\t'] = s {
        s = rest;
    }
    s
}

fn parse_dec(s: &[u8]) -> Option<u64> {
    if s.is_empty() || s.len() > 15 {
        return None;
    }
    s.iter().try_fold(0u64, |acc, d| {
        d.is_ascii_digit().then(|| acc * 10 + u64::from(d - b'0'))
    })
}

fn parse_hex(s: &[u8]) -> Option<u64> {
    let s = trim(s);
    if s.is_empty() || s.len() > 12 {
        return None;
    }
    s.iter().try_fold(0u64, |acc, d| {
        (*d as char).to_digit(16).map(|v| acc * 16 + u64::from(v))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::push::arena::HEAD_LEN;

    fn head(request: Request<'_>, url: &str) -> std::string::String {
        let endpoint = Endpoint::parse(url).unwrap();
        let mut buf = [0u8; 512];
        let len = write_head(&mut buf, &endpoint, request, "tok").unwrap();
        std::string::String::from_utf8(buf[..len].to_vec()).unwrap()
    }

    #[test]
    fn request_heads() {
        assert_eq!(
            head(
                Request::Events { content_length: 42 },
                "https://coffee-log.sandhose.workers.dev"
            ),
            "POST /v1/events HTTP/1.1\r\nHost: coffee-log.sandhose.workers.dev\r\n\
             Authorization: Bearer tok\r\nContent-Type: application/json\r\n\
             Content-Length: 42\r\n\r\n"
        );
        assert_eq!(
            head(Request::Cursor { machine: 4660 }, "http://[::1]:8787/log/"),
            "GET /log/v1/cursor?machine=4660 HTTP/1.1\r\nHost: [::1]:8787\r\n\
             Authorization: Bearer tok\r\n\r\n"
        );
        assert!(
            head(Request::Snapshot { content_length: 7 }, "http://h/log").starts_with(
                "POST /log/v1/snapshots HTTP/1.1\r\nHost: h\r\nAuthorization: Bearer tok\r\n\
                 Content-Type: application/json\r\nContent-Length: 7\r\n\r\n"
            )
        );
        assert!(
            head(Request::Reading { content_length: 7 }, "http://h").starts_with(
                "POST /v1/readings HTTP/1.1\r\nHost: h\r\nAuthorization: Bearer tok\r\n\
                 Content-Type: application/json\r\nContent-Length: 7\r\n\r\n"
            )
        );
        assert!(
            head(Request::SnapshotCursor { machine: 5 }, "http://h")
                .starts_with("GET /v1/snapshots/cursor?machine=5 HTTP/1.1\r\n")
        );
        let endpoint = Endpoint::parse("http://h").unwrap();
        assert_eq!(
            write_head(
                &mut [0u8; 20],
                &endpoint,
                Request::Cursor { machine: 1 },
                "t"
            ),
            Err(Overflow)
        );
    }

    #[test]
    fn the_longest_heartbeat_fits_the_head() {
        let facts = Facts {
            run: u32::MAX,
            boot: u16::MAX,
            up: u32::MAX,
            heap: u32::MAX,
            heap_min: u32::MAX,
            stack_min: u32::MAX,
            rssi: Some(-128),
            fw: &"f".repeat(100),
        };
        // The configuration store holds 64 bytes per value.
        let url = std::format!("https://{}", "h".repeat(56));
        let endpoint = Endpoint::parse(&url).unwrap();
        let mut buf = [0u8; HEAD_LEN];
        let request = Request::Heartbeat {
            machine: u16::MAX,
            facts,
        };
        let len = write_head(&mut buf, &endpoint, request, &"t".repeat(64)).unwrap();
        let head = core::str::from_utf8(&buf[..len]).unwrap();
        assert!(head.starts_with(
            "GET /v1/cursor?machine=65535&run=4294967295&boot=65535&up=4294967295\
             &heap=4294967295&heap_min=4294967295&stack_min=4294967295&rssi=-128&fw=ffff"
        ));
        assert!(head.ends_with("\r\n\r\n"));
    }

    /// Feeds `bytes` `step` at a time, as a socket might.
    fn parse(bytes: &[u8], step: usize) -> (ResponseParser, usize) {
        let mut p = ResponseParser::new();
        let mut used = 0;
        for chunk in bytes.chunks(step) {
            used += p.feed(chunk).unwrap();
            if p.is_done() {
                break;
            }
        }
        (p, used)
    }

    const CLOUDFLARE: &[u8] = b"HTTP/1.1 200 OK\r\n\
        Date: Sun, 06 Dec 2026 10:00:00 GMT\r\n\
        Content-Type: application/json\r\n\
        Content-Length: 35\r\n\
        Connection: keep-alive\r\n\
        Report-To: {\"endpoints\":[{\"url\":\"https:\\/\\/a.nel.cloudflare.com\\/report\\/v4?s=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\"}],\"group\":\"cf-nel\",\"max_age\":604800}\r\n\
        cache-control: no-store\r\n\
        Server: cloudflare\r\n\
        CF-RAY: 8f00000000000000-CDG\r\n\
        \r\n\
        {\"inserted\":1,\"duplicates\":0,\"t\":5}HTTP/1.1";

    #[test]
    fn a_cloudflare_response_parses_at_any_split() {
        for step in [1, 2, 7, 64, 4096] {
            let (p, used) = parse(CLOUDFLARE, step);
            assert!(p.is_done(), "step {step}");
            assert_eq!(p.status(), 200);
            assert_eq!(p.body(), br#"{"inserted":1,"duplicates":0,"t":5}"#);
            assert!(p.reusable());
            assert_eq!(used, CLOUDFLARE.len() - b"HTTP/1.1".len(), "step {step}");
        }
    }

    #[test]
    fn chunked_bodies_are_decoded() {
        let raw = b"HTTP/1.1 400 Bad Request\r\nTransfer-Encoding: chunked\r\n\r\n\
            5;ext=1\r\n{\"err\r\nA\r\nor\":\"x\"}  \r\n0\r\nX-Trailer: y\r\n\r\n";
        for step in [1, 3, 100] {
            let (p, used) = parse(raw, step);
            assert!(p.is_done());
            assert_eq!(p.status(), 400);
            assert_eq!(p.body(), b"{\"error\":\"x\"}  ");
            assert!(p.reusable());
            assert_eq!(used, raw.len());
        }
    }

    #[test]
    fn a_body_without_length_runs_to_the_close() {
        let mut p = ResponseParser::new();
        p.feed(b"HTTP/1.0 503 Service Unavailable\r\n\r\n{}")
            .unwrap();
        assert!(!p.is_done());
        p.finish().unwrap();
        assert!(p.is_done());
        assert_eq!(p.status(), 503);
        assert_eq!(p.body(), b"{}");
        assert!(!p.reusable());
    }

    #[test]
    fn connection_close_and_interim_responses() {
        let (p, _) = parse(
            b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n",
            5,
        );
        assert!(p.is_done());
        assert_eq!(p.status(), 204);
        assert!(!p.reusable());
    }

    #[test]
    fn long_bodies_are_cut_and_flagged() {
        let mut raw = std::vec::Vec::from(&b"HTTP/1.1 200 OK\r\nContent-Length: 300\r\n\r\n"[..]);
        raw.extend(core::iter::repeat_n(b'x', 300));
        let (p, _) = parse(&raw, 50);
        assert!(p.is_done());
        assert_eq!(p.body().len(), BODY_CAP);
        assert!(p.body_truncated());
    }

    #[test]
    fn malformed_responses_are_errors() {
        let mut p = ResponseParser::new();
        assert_eq!(p.feed(b"SSH-2.0-OpenSSH\r\n"), Err(ParseError::StatusLine));
        let mut p = ResponseParser::new();
        assert_eq!(
            p.feed(b"HTTP/1.1 200 OK\r\nContent-Length: 1x\r\n"),
            Err(ParseError::Framing)
        );
        let mut p = ResponseParser::new();
        assert_eq!(
            p.feed(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n"),
            Err(ParseError::Framing)
        );
        let mut p = ResponseParser::new();
        p.feed(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc")
            .unwrap();
        assert_eq!(p.finish(), Err(ParseError::Truncated));
        let mut p = ResponseParser::new();
        assert_eq!(
            p.feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n"),
            Err(ParseError::Framing)
        );
    }
}
