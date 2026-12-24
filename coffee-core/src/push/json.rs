//! The JSON the pusher writes and reads.
//!
//! The request body is rendered by hand into a caller-supplied buffer, compact
//! and in a fixed key order. Only fields the backend defines are written: it
//! rejects unknown ones. The response bodies are flat objects of non-negative
//! integers; [`parse_ack`], [`parse_cursor`] and [`parse_snapshot_cursor`] read
//! them without allocating.

use core::fmt::{self, Write as _};

use super::readings::Reading;
use super::signal::{SignalItem, SignalKind};
use super::snapshots::{SnapshotId, SnapshotItem};
use super::{EventItem, Identity};

/// The earliest `at` the backend accepts: 2024-01-01T00:00Z.
pub const MIN_AT: i64 = 1_704_067_200;

/// The latest `at` the backend accepts.
pub const MAX_AT: i64 = u32::MAX as i64;

/// Whether the backend accepts this `at`. It refuses the whole request over one
/// that it does not, so an item goes without instead.
fn sendable(at: &i64) -> bool {
    (MIN_AT..=MAX_AT).contains(at)
}

/// The body did not fit the buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Overflow;

/// A `fmt::Write` over a byte buffer that latches overflow.
struct Out<'a> {
    buf: &'a mut [u8],
    len: usize,
    overflow: bool,
}

impl fmt::Write for Out<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.len + s.len();
        if end > self.buf.len() {
            self.overflow = true;
            return Err(fmt::Error);
        }
        self.buf[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// Renders one `POST /v1/events` body into `buf` and returns its length.
///
/// `machine` is required by the backend whenever `events` is non-empty.
pub fn render_batch(
    buf: &mut [u8],
    machine: Option<u16>,
    events: &[EventItem],
    signals: &[SignalItem],
) -> Result<usize, Overflow> {
    let mut out = Out {
        buf,
        len: 0,
        overflow: false,
    };
    if write_batch(&mut out, machine, events, signals).is_err() || out.overflow {
        return Err(Overflow);
    }
    Ok(out.len)
}

fn write_batch(
    out: &mut Out<'_>,
    machine: Option<u16>,
    events: &[EventItem],
    signals: &[SignalItem],
) -> fmt::Result {
    out.write_char('{')?;
    let mut first = true;
    let mut sep = |out: &mut Out<'_>| {
        if !core::mem::take(&mut first) {
            out.write_char(',')?;
        }
        Ok::<_, fmt::Error>(())
    };
    if let Some(machine) = machine {
        sep(out)?;
        write!(out, "\"machine\":{machine}")?;
    }
    if !events.is_empty() {
        sep(out)?;
        out.write_str("\"events\":[")?;
        for (i, e) in events.iter().enumerate() {
            if i > 0 {
                out.write_char(',')?;
            }
            write_event(out, e)?;
        }
        out.write_char(']')?;
    }
    if !signals.is_empty() {
        sep(out)?;
        out.write_str("\"signals\":[")?;
        for (i, s) in signals.iter().enumerate() {
            if i > 0 {
                out.write_char(',')?;
            }
            write_signal(out, s)?;
        }
        out.write_char(']')?;
    }
    out.write_char('}')
}

fn write_event(out: &mut Out<'_>, e: &EventItem) -> fmt::Result {
    write!(
        out,
        "{{\"boot\":{},\"flags\":{},\"t\":{},\"total\":{},\"code\":{},\"n\":{}",
        e.boot, e.flags, e.t, e.total, e.code, e.n
    )?;
    if let Some(ml) = e.ml {
        write!(out, ",\"ml\":{ml}")?;
    }
    if let Some(strength) = e.strength {
        write!(out, ",\"strength\":{strength}")?;
    }
    if let Some(dur) = e.timing.and_then(|t| t.duration_secs()) {
        write!(out, ",\"dur\":{dur}")?;
    }
    if let Some(raw) = e.recipe.strength_byte() {
        write!(out, ",\"raw\":{raw}")?;
    }
    if let Some(raw2) = e.recipe.second_byte() {
        write!(out, ",\"raw2\":{raw2}")?;
    }
    if let Some(target) = e.recipe.target_ml() {
        write!(out, ",\"target\":{target}")?;
    }
    if let Some((at, exact)) = e.at.filter(|(at, _)| sendable(at)) {
        write!(out, ",\"at\":{at},\"exact\":{exact}")?;
    }
    out.write_char('}')
}

fn write_signal(out: &mut Out<'_>, s: &SignalItem) -> fmt::Result {
    write!(
        out,
        "{{\"run\":{},\"seq\":{},\"boot\":{}",
        s.run, s.seq, s.boot
    )?;
    if let Some(at) = s.at.filter(sendable) {
        write!(out, ",\"at\":{at}")?;
    }
    match s.kind {
        SignalKind::Alert { bit, on } => write!(out, ",\"alert\":{bit},\"on\":{on}}}"),
        SignalKind::Status(name) => write!(out, ",\"status\":\"{name}\"}}"),
    }
}

/// Renders one `POST /v1/snapshots` body into `buf` and returns its length.
/// `at` is the record's completion in unix seconds, if anything dates it.
pub fn render_snapshot(
    buf: &mut [u8],
    machine: u16,
    item: &SnapshotItem,
    at: Option<i64>,
) -> Result<usize, Overflow> {
    let mut out = Out {
        buf,
        len: 0,
        overflow: false,
    };
    if write_snapshot(&mut out, machine, item, at).is_err() || out.overflow {
        return Err(Overflow);
    }
    Ok(out.len)
}

fn write_snapshot(
    out: &mut Out<'_>,
    machine: u16,
    item: &SnapshotItem,
    at: Option<i64>,
) -> fmt::Result {
    let prefix = &item.prefix;
    write!(
        out,
        "{{\"machine\":{machine},\"boot\":{},\"flags\":{},\"t\":{},\"total\":{}",
        prefix.boot_id,
        prefix.flags.bits(),
        prefix.time,
        prefix.total
    )?;
    if let Some(at) = at.filter(sendable) {
        write!(out, ",\"at\":{at}")?;
    }
    for (i, counter) in item.counters.iter().enumerate() {
        out.write_str(if i == 0 { ",\"counters\":{" } else { "," })?;
        write!(out, "\"{}\":{}", counter.code, counter.count)?;
    }
    out.write_char('}')?;
    if let Some(care) = item.care {
        for (i, count) in care.iter().enumerate() {
            out.write_str(if i == 0 { ",\"care\":[" } else { "," })?;
            write!(out, "{count}")?;
        }
        out.write_char(']')?;
    }
    out.write_char('}')
}

/// Renders one `POST /v1/readings` body into `buf` and returns its length.
/// `run` is the run id the signals carry, `at` the reading's time in unix
/// seconds if the clock can date it.
pub fn render_reading(
    buf: &mut [u8],
    run: u32,
    reading: &Reading,
    at: Option<i64>,
) -> Result<usize, Overflow> {
    let mut out = Out {
        buf,
        len: 0,
        overflow: false,
    };
    if write_reading(&mut out, run, reading, at).is_err() || out.overflow {
        return Err(Overflow);
    }
    Ok(out.len)
}

fn write_reading(out: &mut Out<'_>, run: u32, r: &Reading, at: Option<i64>) -> fmt::Result {
    write!(
        out,
        "{{\"machine\":{},\"run\":{run},\"seq\":{}",
        r.machine, r.seq
    )?;
    if let Some(at) = at.filter(sendable) {
        write!(out, ",\"at\":{at}")?;
    }
    write!(out, ",\"total\":{},\"wear\":{{", r.total)?;
    let mut first = true;
    for (kind, percent) in [
        ("cleaning", r.wear.cleaning),
        ("filter_change", r.wear.filter_change),
        ("descaling", r.wear.descaling),
    ] {
        if let Some(percent) = percent {
            if !core::mem::take(&mut first) {
                out.write_char(',')?;
            }
            write!(out, "\"{kind}\":{percent}")?;
        }
    }
    out.write_str("}}")
}

/// An item of a batch, by its index in the array it was sent in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    /// `events[i]`.
    Event(usize),
    /// `signals[i]`.
    Signal(usize),
}

/// What a `4xx` body says about the refused batch. The default says nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Refusal {
    /// The item the backend objects to: the first bad one, events first.
    pub item: Option<Item>,
    /// The objection is that it does not know a key the board can leave out
    /// ([`RecipeDetail`](crate::record::RecipeDetail)'s `raw`, `raw2` or `target`).
    pub optional_key: bool,
}

/// Reads an error body, `{"error":…,"message":…,"at":"events[3].raw"}`.
///
/// Searched for rather than parsed: the message may hold escapes, and a quote
/// inside it is escaped, so neither pattern can match there.
pub fn parse_refusal(body: &[u8]) -> Refusal {
    let Some(at) = after(body, b"\"at\":\"") else {
        return Refusal::default();
    };
    let (item, rest) = if let Some(rest) = at.strip_prefix(b"events[") {
        let (index, rest) = array_index(rest);
        (index.map(Item::Event), rest)
    } else if let Some(rest) = at.strip_prefix(b"signals[") {
        let (index, rest) = array_index(rest);
        (index.map(Item::Signal), rest)
    } else {
        (None, at)
    };
    Refusal {
        item,
        optional_key: matches!(item, Some(Item::Event(_)))
            && after(body, b"\"error\":\"unknown_field\"").is_some()
            && [&b".raw\""[..], b".raw2\"", b".target\""]
                .iter()
                .any(|key| rest.starts_with(key)),
    }
}

/// What follows the first `pattern` in `body`.
fn after<'a>(body: &'a [u8], pattern: &[u8]) -> Option<&'a [u8]> {
    let at = body.windows(pattern.len()).position(|w| w == pattern)?;
    Some(&body[at + pattern.len()..])
}

/// Splits `3].raw` into 3 and `.raw`.
fn array_index(s: &[u8]) -> (Option<usize>, &[u8]) {
    let mut p = Parser { s, i: 0 };
    match (p.uint(), p.next()) {
        (Some(index), Some(b']')) => (usize::try_from(index).ok(), &s[p.i..]),
        _ => (None, &[]),
    }
}

/// A `200` answer to `POST /v1/events`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Ack {
    /// Events plus signals newly stored.
    pub inserted: u32,
    /// Events plus signals the backend already had.
    pub duplicates: u32,
    /// The backend's cursor for the batch's machine, if it sent one.
    pub cursor: Option<Identity>,
}

/// The values a response object may carry, each `None` until seen.
#[derive(Default)]
struct Fields {
    inserted: Option<u32>,
    duplicates: Option<u32>,
    boot: Option<u32>,
    clock: Option<u32>,
    t: Option<u32>,
    total: Option<u32>,
    code: Option<u32>,
}

impl Fields {
    fn cursor(&self) -> Option<Identity> {
        Some(Identity {
            boot: u16::try_from(self.boot?).ok()?,
            clock: u8::try_from(self.clock?).ok().filter(|c| *c <= 1)?,
            t: self.t?,
            total: self.total?,
            code: u8::try_from(self.code?).ok()?,
        })
    }
}

/// Parses a flat JSON object whose values are non-negative integers. Unknown
/// keys are skipped; a value of another type makes the whole body unreadable.
fn parse_fields(body: &[u8]) -> Option<Fields> {
    let mut fields = Fields::default();
    let mut p = Parser { s: body, i: 0 };
    p.ws();
    p.eat(b'{')?;
    p.ws();
    if p.peek() == Some(b'}') {
        p.i += 1;
    } else {
        loop {
            p.ws();
            let key = p.string()?;
            p.ws();
            p.eat(b':')?;
            p.ws();
            let value = p.uint()?;
            match key {
                b"inserted" => fields.inserted = Some(value),
                b"duplicates" => fields.duplicates = Some(value),
                b"boot" => fields.boot = Some(value),
                b"clock" => fields.clock = Some(value),
                b"t" => fields.t = Some(value),
                b"total" => fields.total = Some(value),
                b"code" => fields.code = Some(value),
                _ => {}
            }
            p.ws();
            match p.next()? {
                b',' => continue,
                b'}' => break,
                _ => return None,
            }
        }
    }
    p.ws();
    (p.i == body.len()).then_some(fields)
}

/// Reads a `POST /v1/events` success body. `None` when it is not one.
pub fn parse_ack(body: &[u8]) -> Option<Ack> {
    let fields = parse_fields(body)?;
    Some(Ack {
        inserted: fields.inserted?,
        duplicates: fields.duplicates?,
        cursor: fields.cursor(),
    })
}

/// Reads a `GET /v1/cursor` body: `Some(None)` for the empty object (the
/// backend has nothing for that machine), `None` when it is not a cursor body.
pub fn parse_cursor(body: &[u8]) -> Option<Option<Identity>> {
    let fields = parse_fields(body)?;
    let any = fields.boot.is_some()
        || fields.clock.is_some()
        || fields.t.is_some()
        || fields.total.is_some()
        || fields.code.is_some();
    match fields.cursor() {
        Some(cursor) => Some(Some(cursor)),
        None if !any => Some(None),
        None => None,
    }
}

/// Reads a `GET /v1/snapshots/cursor` body, as [`parse_cursor`] does.
pub fn parse_snapshot_cursor(body: &[u8]) -> Option<Option<SnapshotId>> {
    let fields = parse_fields(body)?;
    if let (None, None, None, None) = (fields.boot, fields.clock, fields.t, fields.total) {
        return Some(None);
    }
    Some(Some(SnapshotId {
        boot: u16::try_from(fields.boot?).ok()?,
        clock: u8::try_from(fields.clock?).ok().filter(|c| *c <= 1)?,
        t: fields.t?,
        total: fields.total?,
    }))
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn next(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.i += 1;
        Some(b)
    }

    fn eat(&mut self, b: u8) -> Option<()> {
        (self.next()? == b).then_some(())
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.i += 1;
        }
    }

    /// A string without escapes; keys this parser cares about have none.
    fn string(&mut self) -> Option<&'a [u8]> {
        self.eat(b'"')?;
        let start = self.i;
        loop {
            match self.next()? {
                b'"' => return Some(&self.s[start..self.i - 1]),
                b'\\' => return None,
                _ => {}
            }
        }
    }

    fn uint(&mut self) -> Option<u32> {
        let start = self.i;
        let mut value: u32 = 0;
        while let Some(d @ b'0'..=b'9') = self.peek() {
            value = value.checked_mul(10)?.checked_add(u32::from(d - b'0'))?;
            self.i += 1;
        }
        (self.i > start).then_some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::push::signal::SignalKind;
    use crate::record::{BrewTiming, RecipeDetail};

    fn strip(s: &str) -> std::string::String {
        s.chars().filter(|c| !c.is_whitespace()).collect()
    }

    fn render(
        machine: Option<u16>,
        events: &[EventItem],
        signals: &[SignalItem],
    ) -> std::string::String {
        let mut buf = [0u8; 4096];
        let len = render_batch(&mut buf, machine, events, signals).unwrap();
        std::string::String::from_utf8(buf[..len].to_vec()).unwrap()
    }

    fn example_events() -> [EventItem; 3] {
        let base = EventItem {
            boot: 17,
            flags: 1,
            t: 29_942_520,
            total: 10_234,
            code: 3,
            n: 1,
            ml: Some(115),
            strength: Some(16),
            timing: Some(BrewTiming::new(42, Some(31))),
            recipe: RecipeDetail::new(16, 100).with_second_byte(16),
            at: Some((29_942_520 * 60 + 42, true)),
        };
        [
            base,
            EventItem {
                flags: 9,
                t: 29_942_583,
                total: 10_235,
                code: 2,
                ml: None,
                strength: None,
                timing: None,
                recipe: RecipeDetail::NONE,
                at: Some((29_942_583 * 60, false)),
                ..base
            },
            EventItem {
                boot: 1,
                flags: 0,
                t: 4,
                total: 10_236,
                code: 130,
                ml: None,
                strength: None,
                timing: None,
                recipe: RecipeDetail::NONE,
                at: None,
                ..base
            },
        ]
    }

    fn example_signals() -> [SignalItem; 2] {
        [
            SignalItem {
                run: 3_735_928_559,
                seq: 7,
                boot: 1,
                at: Some(1_796_555_012),
                kind: SignalKind::Alert { bit: 33, on: false },
            },
            SignalItem {
                run: 3_735_928_559,
                seq: 8,
                boot: 1,
                at: None,
                kind: SignalKind::Status("connected"),
            },
        ]
    }

    /// The request example in `backend/README.md`, the contract.
    fn readme_example() -> &'static str {
        let readme = include_str!("../../../backend/README.md");
        let start = readme.find("{\"machine\":4660,").unwrap();
        let end = start + readme[start..].find("```").unwrap();
        &readme[start..end]
    }

    #[test]
    fn the_readme_example_renders_byte_for_byte() {
        assert_eq!(
            render(Some(4660), &example_events(), &example_signals()),
            strip(readme_example())
        );
    }

    #[test]
    fn optional_parts_are_left_out() {
        assert_eq!(
            render(None, &[], &example_signals()[1..]),
            r#"{"signals":[{"run":3735928559,"seq":8,"boot":1,"status":"connected"}]}"#
        );
        let mut early = example_events()[0];
        early.at = Some((MIN_AT - 1, false));
        early.timing = Some(BrewTiming::new(42, None));
        assert_eq!(
            render(Some(1), &[early], &[]),
            r#"{"machine":1,"events":[{"boot":17,"flags":1,"t":29942520,"total":10234,"code":3,"n":1,"ml":115,"strength":16,"raw":16,"raw2":16,"target":100}]}"#
        );
    }

    #[test]
    fn a_time_the_backend_would_refuse_is_left_out() {
        let sent = |at| {
            let [mut event, ..] = example_events();
            event.at = Some((at, false));
            let [mut signal, _] = example_signals();
            signal.at = Some(at);
            let reading = Reading {
                seq: 0,
                at: crate::clock::Uptime::ZERO,
                machine: 1,
                total: 2,
                wear: jura_protocol::stats::Wear {
                    cleaning: Some(0),
                    filter_change: None,
                    descaling: None,
                },
            };
            let mut buf = [0u8; 256];
            let snapshot = render_snapshot(&mut buf, 1, &SnapshotItem::new(), Some(at)).unwrap();
            let snapshot = buf[..snapshot].to_vec();
            let reading = render_reading(&mut buf, 1, &reading, Some(at)).unwrap();
            [
                render(Some(1), &[event], &[]),
                render(None, &[], &[signal]),
                std::string::String::from_utf8(snapshot).unwrap(),
                std::string::String::from_utf8(buf[..reading].to_vec()).unwrap(),
            ]
            .map(|body| body.contains("\"at\":"))
        };
        assert_eq!(sent(MIN_AT - 1), [false; 4]);
        assert_eq!(sent(MIN_AT), [true; 4]);
        assert_eq!(sent(MAX_AT), [true; 4]);
        assert_eq!(sent(MAX_AT + 1), [false; 4]);
    }

    #[test]
    fn a_body_that_does_not_fit_is_refused_not_truncated() {
        let mut buf = [0u8; 64];
        assert_eq!(
            render_batch(&mut buf, Some(4660), &example_events(), &[]),
            Err(Overflow)
        );
    }

    #[test]
    fn acks_parse_with_and_without_a_cursor() {
        assert_eq!(
            parse_ack(br#"{"inserted":2,"duplicates":3,"boot":812,"clock":1,"t":29942600,"total":10235,"code":130}"#),
            Some(Ack {
                inserted: 2,
                duplicates: 3,
                cursor: Some(Identity {
                    boot: 812,
                    clock: 1,
                    t: 29_942_600,
                    total: 10_235,
                    code: 130
                }),
            })
        );
        assert_eq!(
            parse_ack(b" { \"duplicates\" : 0 ,\n\"inserted\":1 } "),
            Some(Ack {
                inserted: 1,
                duplicates: 0,
                cursor: None
            })
        );
        assert_eq!(
            parse_ack(br#"{"inserted":1,"duplicates":0,"extra":5}"#)
                .unwrap()
                .inserted,
            1
        );
        assert_eq!(parse_ack(br#"{"inserted":1}"#), None);
        assert_eq!(parse_ack(br#"{"inserted":-1,"duplicates":0}"#), None);
        assert_eq!(parse_ack(br#"{"inserted":1,"duplicates":0"#), None);
        assert_eq!(
            parse_ack(br#"{"inserted":99999999999,"duplicates":0}"#),
            None
        );
        assert_eq!(parse_ack(br#"{"error":"bad_json","message":"x"}"#), None);
    }

    #[test]
    fn refusals_name_the_item_and_the_optional_key() {
        let parse = |body: &str| parse_refusal(body.as_bytes());
        let refusal = |item, optional_key| Refusal { item, optional_key };
        assert_eq!(
            parse(
                r#"{"error":"unknown_field","message":"unknown field \"raw\"","at":"events[24].raw"}"#
            ),
            refusal(Some(Item::Event(24)), true)
        );
        assert_eq!(
            parse(
                r#"{"error":"unknown_field","message":"unknown field \"raw2\"","at":"events[0].raw2"}"#
            ),
            refusal(Some(Item::Event(0)), true)
        );
        assert_eq!(
            parse(
                r#"{"error":"unknown_field","message":"unknown field \"x\"","at":"events[0].x"}"#
            ),
            refusal(Some(Item::Event(0)), false)
        );
        assert_eq!(
            parse(
                r#"{"error":"out_of_range","message":"raw must be in 0..254","at":"events[2].raw"}"#
            ),
            refusal(Some(Item::Event(2)), false)
        );
        assert_eq!(
            parse(
                r#"{"error":"bad_dating","message":"\"at\" and \"exact\" come together","at":"events[1]"}"#
            ),
            refusal(Some(Item::Event(1)), false)
        );
        assert_eq!(
            parse(r#"{"error":"bad_type","message":"m","at":"signals[3].status"}"#),
            refusal(Some(Item::Signal(3)), false)
        );
        for silent in [
            "",
            "<html>",
            r#"{"error":"too_large","message":"m"}"#,
            r#"{"error":"missing_field","message":"m","at":"machine"}"#,
            r#"{"error":"bad_type","message":"m","at":"events"}"#,
            r#"{"error":"bad_type","message":"m","at":"events[1"#,
            r#"{"error":"bad_type","message":"m","at":"events[99999999999]"}"#,
        ] {
            assert_eq!(parse(silent), Refusal::default(), "{silent}");
        }
    }

    #[test]
    fn cursor_bodies_parse() {
        assert_eq!(parse_cursor(b"{}"), Some(None));
        assert_eq!(
            parse_cursor(br#"{"boot":17,"clock":0,"t":3,"total":10,"code":2}"#),
            Some(Some(Identity {
                boot: 17,
                clock: 0,
                t: 3,
                total: 10,
                code: 2
            }))
        );
        assert_eq!(
            parse_cursor(br#"{"boot":17,"clock":0,"t":3,"total":10}"#),
            None
        );
        assert_eq!(
            parse_cursor(br#"{"boot":70000,"clock":0,"t":3,"total":10,"code":2}"#),
            None
        );
        assert_eq!(
            parse_cursor(br#"{"boot":1,"clock":2,"t":3,"total":10,"code":2}"#),
            None
        );
        assert_eq!(parse_cursor(b"[]"), None);
    }
}
