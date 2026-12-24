//! What the board's HTTP servers read out of a request: its path, its bearer
//! token, its declared length, and the `key=value` body of `POST /config`.
//!
//! [`bearer_matches`] and [`content_length`] guard `POST /update`, the only way
//! to replace the firmware of a board nobody is standing next to. The setup
//! form's body is [`crate::setup`]'s.
//!
//! Nothing here knows the configuration keys: a caller passes in how a name
//! becomes a key and what values a key accepts, because both live with the
//! store.

use core::fmt;

use heapless::Vec;

/// Longest request-supplied string repeated in a log line or an error body.
/// See [`clamp`].
pub const MAX_ECHOED: usize = 96;

/// Strips a query string off a request target, so `/metrics?debug=1` still
/// matches the plain path.
pub fn strip_query(target: &str) -> &str {
    match target.split_once('?') {
        Some((path, _)) => path,
        None => target,
    }
}

/// Whether an `Authorization` header carries exactly `Bearer <expected>`.
///
/// The comparison is constant-time in the token's contents: it walks every
/// byte and accumulates differences instead of returning at the first mismatch,
/// so a timing oracle cannot be used to guess the token one byte at a time. The
/// token's length is not hidden — that is the standard trade, and the tokens
/// this is used with are fixed-length random hex anyway.
///
/// An empty `expected` matches nothing.
pub fn bearer_matches(header: Option<&str>, expected: &str) -> bool {
    let Some(offered) = header.and_then(|value| value.strip_prefix("Bearer ")) else {
        return false;
    };
    if expected.is_empty() || offered.len() != expected.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in offered.bytes().zip(expected.bytes()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// Parses a `Content-Length` header value.
///
/// `None` for a missing, empty, non-numeric or oversized value — all of which
/// a route answers with the same `411`, because none of them lets it decide
/// whether to accept the body before reading it.
pub fn content_length(header: Option<&str>) -> Option<u32> {
    header?.trim().parse::<u32>().ok()
}

/// Why a body is refused on its declared length alone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LengthRefusal {
    /// No usable `Content-Length`: a `411`.
    Missing,
    /// More than the route's buffer holds: a `413`. Carries the declared
    /// length.
    TooLarge(u32),
}

/// The number of body bytes to read, given a [`content_length`] and the size
/// of the buffer they go into.
///
/// # Errors
///
/// [`LengthRefusal`], decided before a byte of the body is read.
pub fn body_length(declared: Option<u32>, max: usize) -> Result<usize, LengthRefusal> {
    let declared = declared.ok_or(LengthRefusal::Missing)?;
    if declared as usize > max {
        return Err(LengthRefusal::TooLarge(declared));
    }
    Ok(declared as usize)
}

/// Whether a request announces a body, given its `Content-Length` and
/// `Transfer-Encoding` headers.
///
/// An unparseable `Content-Length` counts as a body. The framing layer drains
/// a body, however long, before it writes a response, so a route that takes
/// none must refuse such a request without draining it.
pub fn declares_body(content_length: Option<&str>, transfer_encoding: Option<&str>) -> bool {
    transfer_encoding.is_some() || content_length.is_some_and(|value| value.trim() != "0")
}

/// How long a connection may live on no data at all, from its first read.
pub const PACE_GRACE_MS: u64 = 15_000;

/// The average rate, in bytes per second, a client must keep up once
/// [`PACE_GRACE_MS`] has passed. A firmware upload runs at tens of kilobytes
/// per second, flash writes included.
pub const PACE_MIN_RATE: u64 = 512;

/// Whether a client sends fast enough to keep its connection.
///
/// A timeout per read is renewed by every byte, so a client sending one byte
/// at a time could hold a worker for hours. This bounds the whole request
/// instead, in proportion to what was received, so that a firmware upload is
/// not cut off.
#[derive(Clone, Copy, Default, Debug)]
pub struct Pace {
    started_ms: Option<u32>,
    received: u32,
}

impl Pace {
    /// A connection nothing was read from yet.
    pub const fn new() -> Self {
        Self {
            started_ms: None,
            received: 0,
        }
    }

    /// Whether another read may start at `now_ms`. The first call starts the
    /// clock, so the time a connection spent queued does not count.
    pub fn allows(&mut self, now_ms: u64) -> bool {
        // Truncated: only the difference counts, and it stays far below 49 days.
        let now = now_ms as u32;
        let started = *self.started_ms.get_or_insert(now);
        let earned = u64::from(self.received) * 1000 / PACE_MIN_RATE;
        u64::from(now.wrapping_sub(started)) <= PACE_GRACE_MS + earned
    }

    /// Records the outcome of a read.
    pub fn received(&mut self, bytes: usize) {
        let bytes = u32::try_from(bytes).unwrap_or(u32::MAX);
        self.received = self.received.saturating_add(bytes);
    }
}

/// A request-supplied string, clamped to [`MAX_ECHOED`] bytes on a UTF-8
/// boundary.
pub fn clamp(text: &str) -> &str {
    if text.len() <= MAX_ECHOED {
        return text;
    }

    let mut end = MAX_ECHOED;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }

    &text[..end]
}

/// Why a `POST /config` body cannot be applied. Every variant is a `400`.
///
/// Carries key names and never values, since half of the values are secrets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ConfigRefusal<'a> {
    /// A line with no `=` in it.
    NotAPair,
    /// A name that is no key, as it appeared on the wire.
    UnknownKey(&'a str),
    /// A value its key does not accept.
    BadValue {
        /// The key's name.
        key: &'a str,
        /// The store's reason.
        reason: &'static str,
    },
    /// More pairs than one request may carry.
    TooMany,
    /// Pairs that may not be stored without another one, with the store's
    /// reason.
    Incomplete(&'static str),
}

impl ConfigRefusal<'_> {
    /// The reason alone, for the log line.
    pub const fn reason(&self) -> &'static str {
        match self {
            Self::NotAPair => "expected key=value",
            Self::UnknownKey(_) => "unknown key",
            Self::BadValue { reason, .. } => reason,
            Self::TooMany => "too many key=value lines",
            Self::Incomplete(reason) => reason,
        }
    }

    /// Writes the response body, newline included.
    ///
    /// # Errors
    ///
    /// The writer's own.
    pub fn write_body(&self, out: &mut impl fmt::Write) -> fmt::Result {
        match self {
            Self::NotAPair | Self::Incomplete(_) => writeln!(out, "{}", self.reason()),
            Self::UnknownKey(key) | Self::BadValue { key, .. } => writeln!(
                out,
                "{}: {}; GET /config lists the keys this build accepts",
                clamp(key),
                self.reason()
            ),
            Self::TooMany => out.write_str("too many key=value lines in one request\n"),
        }
    }
}

/// Parses a `POST /config` body: one `key=value` per line, in order.
///
/// A `\r` before the newline is dropped, and blank lines and `#` comments are
/// skipped, because the body is as likely a file a human wrote as a script's
/// output. A value may contain `=`. An empty value means "clear this key" and
/// is not passed to `check`. A key may repeat; the last one wins once the
/// caller stores them in order.
///
/// `lookup` resolves a name to a key, and `check` says whether a key accepts a
/// value.
///
/// # Errors
///
/// The first thing wrong with the body, reading from the top.
pub fn parse_config<'a, K: Copy, const N: usize>(
    body: &'a str,
    lookup: impl Fn(&str) -> Option<K>,
    check: impl Fn(K, &str) -> Result<(), &'static str>,
) -> Result<Vec<(K, &'a str), N>, ConfigRefusal<'a>> {
    let mut entries = Vec::new();
    for line in body.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        // The first `=`: a base64 token or a passphrase may contain more, and
        // a key name never can.
        let (name, value) = line.split_once('=').ok_or(ConfigRefusal::NotAPair)?;
        let key = lookup(name).ok_or(ConfigRefusal::UnknownKey(name))?;
        if !value.is_empty() {
            check(key, value).map_err(|reason| ConfigRefusal::BadValue { key: name, reason })?;
        }
        entries
            .push((key, value))
            .map_err(|_| ConfigRefusal::TooMany)?;
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn a_query_string_is_not_part_of_the_path() {
        assert_eq!(strip_query("/metrics?debug=1"), "/metrics");
        assert_eq!(strip_query("/update?a?b"), "/update");
        assert_eq!(strip_query("/update/revert"), "/update/revert");
        assert_eq!(strip_query("?"), "");
        assert_eq!(strip_query(""), "");
    }

    #[test]
    fn the_exact_bearer_token_is_accepted() {
        assert!(bearer_matches(
            Some("Bearer 0123456789abcdef0123456789abcdef"),
            TOKEN
        ));
    }

    #[test]
    fn an_empty_expected_token_matches_nothing() {
        for header in [
            None,
            Some(""),
            Some("Bearer"),
            Some("Bearer "),
            Some("Bearer x"),
        ] {
            assert!(!bearer_matches(header, ""));
        }
    }

    #[test]
    fn a_missing_or_foreign_authorization_header_is_refused() {
        assert!(!bearer_matches(None, TOKEN));
        for header in [
            "",
            "Bearer",
            "Bearer ",
            TOKEN,
            "Basic 0123456789abcdef0123456789abcdef",
            "bearer 0123456789abcdef0123456789abcdef",
            "BEARER 0123456789abcdef0123456789abcdef",
            "Bearer\t0123456789abcdef0123456789abcdef",
            "Bearer0123456789abcdef0123456789abcdef",
        ] {
            assert!(!bearer_matches(Some(header), TOKEN), "{header:?}");
        }
    }

    #[test]
    fn whitespace_around_the_token_is_not_trimmed() {
        for header in [
            " Bearer 0123456789abcdef0123456789abcdef",
            "Bearer  0123456789abcdef0123456789abcdef",
            "Bearer 0123456789abcdef0123456789abcdef ",
            "Bearer 0123456789abcdef0123456789abcdef\r",
        ] {
            assert!(!bearer_matches(Some(header), TOKEN), "{header:?}");
        }
    }

    #[test]
    fn a_token_of_another_length_is_refused() {
        // A prefix of the token, and the token with something after it.
        assert!(!bearer_matches(
            Some("Bearer 0123456789abcdef0123456789abcde"),
            TOKEN
        ));
        assert!(!bearer_matches(
            Some("Bearer 0123456789abcdef0123456789abcdef0"),
            TOKEN
        ));
    }

    #[test]
    fn one_wrong_bit_anywhere_in_the_token_is_refused() {
        for at in 0..TOKEN.len() {
            for bit in 0..7 {
                let mut offered = TOKEN.as_bytes().to_vec();
                offered[at] ^= 1 << bit;
                let header = format!("Bearer {}", std::str::from_utf8(&offered).unwrap());
                assert!(!bearer_matches(Some(&header), TOKEN), "{header:?}");
            }
        }
    }

    #[test]
    fn differences_that_cancel_out_are_still_differences() {
        // Both bytes differ from the token's by the same bits.
        assert!(!bearer_matches(Some("Bearer ba"), "ab"));
        assert!(!bearer_matches(Some("Bearer bb"), "aa"));
    }

    #[test]
    fn a_decimal_content_length_is_accepted() {
        assert_eq!(content_length(Some("0")), Some(0));
        assert_eq!(content_length(Some("2015648")), Some(2_015_648));
        assert_eq!(content_length(Some(" 42 ")), Some(42));
        assert_eq!(content_length(Some("007")), Some(7));
        assert_eq!(content_length(Some("+7")), Some(7));
        assert_eq!(content_length(Some("4294967295")), Some(u32::MAX));
    }

    #[test]
    fn any_other_content_length_reads_as_missing() {
        assert_eq!(content_length(None), None);
        for header in [
            "",
            " ",
            "-1",
            "abc",
            "12abc",
            "1 2",
            "1,1",
            "0x10",
            "1.0",
            "4294967296",
        ] {
            assert_eq!(content_length(Some(header)), None, "{header:?}");
        }
    }

    #[test]
    fn a_body_is_accepted_up_to_and_including_the_limit() {
        assert_eq!(body_length(Some(0), 512), Ok(0));
        assert_eq!(body_length(Some(512), 512), Ok(512));
        assert_eq!(
            body_length(Some(513), 512),
            Err(LengthRefusal::TooLarge(513))
        );
        assert_eq!(
            body_length(Some(u32::MAX), 512),
            Err(LengthRefusal::TooLarge(u32::MAX))
        );
        assert_eq!(body_length(None, 512), Err(LengthRefusal::Missing));
    }

    #[test]
    fn a_body_is_declared_by_either_framing_header() {
        assert!(!declares_body(None, None));
        assert!(!declares_body(Some("0"), None));
        assert!(!declares_body(Some(" 0 "), None));
        for length in ["1", "4294967296", "abc", "", "-1", "00"] {
            assert!(declares_body(Some(length), None), "{length:?}");
        }
        assert!(declares_body(None, Some("chunked")));
        assert!(declares_body(Some("0"), Some("chunked")));
    }

    /// Reads `chunk` bytes every `every_ms` and returns how many were read
    /// before the pace refused, up to `total`.
    fn read_at(chunk: usize, every_ms: u64, total: usize) -> usize {
        let mut pace = Pace::new();
        let mut now = 1_000_000;
        let mut read = 0;
        while read < total && pace.allows(now) {
            now += every_ms;
            pace.received(chunk);
            read += chunk;
        }
        read
    }

    #[test]
    fn a_firmware_upload_keeps_pace() {
        const IMAGE: usize = 2 * 1024 * 1024;
        // One flash sector at a time, on the LAN, over a bad link, and with
        // the longest gap the per-read timeout lets through.
        for every_ms in [80, 1_000, 7_900] {
            assert_eq!(read_at(4096, every_ms, IMAGE), IMAGE, "{every_ms}");
        }
        assert_eq!(read_at(536, 1_000, IMAGE / 536 * 536), IMAGE / 536 * 536);
    }

    #[test]
    fn a_stall_during_an_upload_is_forgiven() {
        let mut pace = Pace::new();
        assert!(pace.allows(0));
        pace.received(1024 * 1024);
        assert!(pace.allows(20 * 60 * 1000));
    }

    #[test]
    fn a_trickle_is_cut_off_soon_after_the_grace() {
        for (chunk, every_ms) in [(1, 9_000), (1, 100), (64, 1_000), (0, 1_000)] {
            let mut pace = Pace::new();
            let mut now = 0;
            while pace.allows(now) {
                now += every_ms;
                pace.received(chunk);
            }
            assert!(
                now <= PACE_GRACE_MS + 9_000,
                "{chunk} B every {every_ms} ms: {now}"
            );
        }
    }

    #[test]
    fn the_pace_clock_starts_at_the_first_read() {
        let mut pace = Pace::new();
        assert!(pace.allows(1_000_000));
        assert!(pace.allows(1_000_000 + PACE_GRACE_MS));
        assert!(!pace.allows(1_000_001 + PACE_GRACE_MS));
    }

    #[test]
    fn the_pace_survives_the_millisecond_counter_wrapping() {
        let start = u64::from(u32::MAX) - 1_000;
        let mut pace = Pace::new();
        assert!(pace.allows(start));
        assert!(pace.allows(start + PACE_GRACE_MS));
        assert!(!pace.allows(start + PACE_GRACE_MS + 1));
    }

    #[test]
    fn clamping_cuts_on_a_character_boundary() {
        let fits = "a".repeat(MAX_ECHOED);
        assert_eq!(clamp(&fits), fits);
        assert_eq!(clamp(&format!("{fits}b")), fits);
        // The two-byte character straddles the limit, so it goes entirely.
        let straddling = format!("{}é", "a".repeat(MAX_ECHOED - 1));
        assert_eq!(clamp(&straddling), "a".repeat(MAX_ECHOED - 1));
    }

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Key {
        Host,
        Token,
    }

    fn lookup(name: &str) -> Option<Key> {
        match name {
            "host" => Some(Key::Host),
            "token" => Some(Key::Token),
            _ => None,
        }
    }

    fn check(_: Key, value: &str) -> Result<(), &'static str> {
        assert!(!value.is_empty(), "an empty value is a clear");
        if value.chars().any(char::is_control) {
            return Err("not allowed");
        }
        if value.len() > 8 {
            return Err("too long");
        }
        Ok(())
    }

    fn parse(body: &str) -> Result<Vec<(Key, &str), 3>, ConfigRefusal<'_>> {
        parse_config(body, lookup, check)
    }

    fn body_of(refusal: ConfigRefusal<'_>) -> String {
        let mut body = String::new();
        refusal.write_body(&mut body).unwrap();
        body
    }

    #[test]
    fn config_lines_are_read_in_order() {
        assert_eq!(
            parse("token=a=b=\nhost=bar\n").unwrap().as_slice(),
            [(Key::Token, "a=b="), (Key::Host, "bar")]
        );
    }

    #[test]
    fn config_skips_blank_lines_comments_and_carriage_returns() {
        assert_eq!(
            parse("# a comment\r\n\r\n\nhost=bar\r\n#token=x\n")
                .unwrap()
                .as_slice(),
            [(Key::Host, "bar")]
        );
        assert!(parse("").unwrap().is_empty());
    }

    #[test]
    fn config_drops_one_carriage_return_only() {
        assert_eq!(
            parse("host=a\r\r\n"),
            Err(ConfigRefusal::BadValue {
                key: "host",
                reason: "not allowed"
            })
        );
    }

    #[test]
    fn config_takes_spaces_literally() {
        assert_eq!(parse(" host=a"), Err(ConfigRefusal::UnknownKey(" host")));
        assert_eq!(parse("host =a"), Err(ConfigRefusal::UnknownKey("host ")));
        assert_eq!(parse(" # a"), Err(ConfigRefusal::NotAPair));
        assert_eq!(parse("host= a ").unwrap().as_slice(), [(Key::Host, " a ")]);
    }

    #[test]
    fn an_empty_config_value_is_kept_and_not_checked() {
        assert_eq!(parse("host=").unwrap().as_slice(), [(Key::Host, "")]);
        assert_eq!(parse("host=\r\n").unwrap().as_slice(), [(Key::Host, "")]);
    }

    #[test]
    fn a_repeated_config_key_is_kept_twice() {
        assert_eq!(
            parse("host=a\nhost=b").unwrap().as_slice(),
            [(Key::Host, "a"), (Key::Host, "b")]
        );
    }

    #[test]
    fn a_config_line_without_an_equals_sign_is_refused() {
        let refusal = parse("host=a\nhost").unwrap_err();
        assert_eq!(refusal, ConfigRefusal::NotAPair);
        assert_eq!(refusal.reason(), "expected key=value");
        assert_eq!(body_of(refusal), "expected key=value\n");
    }

    #[test]
    fn an_unknown_config_key_is_refused_by_name() {
        for name in ["", "HOST", "nope"] {
            let body = format!("{name}=secret");
            let refusal = parse(&body).unwrap_err();
            assert_eq!(refusal, ConfigRefusal::UnknownKey(name));
            assert_eq!(refusal.reason(), "unknown key");
            assert_eq!(
                body_of(refusal),
                format!("{name}: unknown key; GET /config lists the keys this build accepts\n")
            );
        }
    }

    #[test]
    fn a_long_unknown_key_is_echoed_clamped() {
        let body = format!("{}=x", "k".repeat(300));
        assert_eq!(
            body_of(parse(&body).unwrap_err()),
            format!(
                "{}: unknown key; GET /config lists the keys this build accepts\n",
                "k".repeat(MAX_ECHOED)
            )
        );
    }

    #[test]
    fn a_refused_config_value_is_not_echoed() {
        let refusal = parse("token=supersecret").unwrap_err();
        assert_eq!(refusal.reason(), "too long");
        assert_eq!(
            body_of(refusal),
            "token: too long; GET /config lists the keys this build accepts\n"
        );
    }

    #[test]
    fn too_many_config_lines_are_refused() {
        assert_eq!(parse("host=a\nhost=a\nhost=a\n").unwrap().len(), 3);
        let refusal = parse("host=a\nhost=a\nhost=a\nhost=a").unwrap_err();
        assert_eq!(refusal, ConfigRefusal::TooMany);
        assert_eq!(refusal.reason(), "too many key=value lines");
        assert_eq!(
            body_of(refusal),
            "too many key=value lines in one request\n"
        );
    }

    #[test]
    fn an_incomplete_config_is_refused_with_its_reason() {
        let refusal = ConfigRefusal::Incomplete("a needs b");
        assert_eq!(refusal.reason(), "a needs b");
        assert_eq!(body_of(refusal), "a needs b\n");
    }

    #[test]
    fn the_first_config_problem_from_the_top_is_the_one_reported() {
        assert_eq!(
            parse("nope=a\nhost"),
            Err(ConfigRefusal::UnknownKey("nope"))
        );
        // The value of the line that would not fit is still checked first.
        assert_eq!(
            parse("host=a\nhost=a\nhost=a\nhost=waytoolong"),
            Err(ConfigRefusal::BadValue {
                key: "host",
                reason: "too long"
            })
        );
    }
}
