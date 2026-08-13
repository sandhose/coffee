//! The JSON one brew goes out as.
//!
//! [`crate::event::BrewEvent`] is the fact; this is the only place that decides
//! what that fact looks like on a wire nobody here controls. The firmware side
//! of it is `firmware::mqtt`, which owns the broker, the topics and the
//! reconnect loop and nothing about the bytes.
//!
//! # Why hand-rolled
//!
//! For the same reason the Prometheus exposition next door is: there is no
//! serde in this tree, the object has ten fields and four of them are omitted
//! more often than not, and a `core::fmt::Write` into a caller-supplied buffer
//! is both smaller than a derive and testable to the byte. [`write_brew`] is a
//! pure function of its arguments — which is what lets the golden tests below
//! assert whole payloads rather than a shape.
//!
//! # Absent is absent
//!
//! Every optional field is **omitted entirely** when there is nothing to say,
//! never sent as `null` and never as zero. That is [`crate::event`]'s rule
//! carried onto the wire: a synthetic event has no volume because nobody
//! measured one, and a consumer that sees `volume_ml` missing has learned
//! exactly that. A `0` would be a measurement.
//!
//! The two timestamps follow the same rule for the same reason, and they arrive
//! **already resolved** in [`Stamps`]: dating an [`crate::clock::Uptime`] needs
//! the anchor the firmware holds, and it may have none (`jura_time_synced 0`).
//! Passing `Option<i64>` in rather than an anchor keeps this function pure and
//! keeps "the clock is unset" a single decision made in one place — the
//! firmware's — instead of a clamp invented here.
//!
//! # Totality
//!
//! [`write_brew`] never panics and never writes a partial object: a buffer that
//! cannot hold the payload is an `Err`, and the string escaping is total for any
//! `&str` it could be handed. Product names come from
//! [`jura_protocol::stats::product_name_ef562`], i.e. a static ASCII table that
//! needs no escaping at all (asserted by `the_product_table_needs_no_escaping`),
//! so [`write_json_str`] is belt and braces rather than a code path a real
//! machine reaches.

use core::fmt::Write as _;

use jura_protocol as jura;

use crate::event::BrewEvent;
use crate::render::BufWriter;

/// Longest payload [`write_brew`] can produce, so a caller can size a buffer
/// once instead of guessing.
///
/// The maximum is an event with every field present, the longest name in the
/// product table (`"Hotwater Portion (Green tea)"`, 28 bytes), every integer at
/// its type's widest decimal form and both timestamps at `i64::MIN` — 216 bytes
/// (`the_widest_payload_fits`, which prints the figure). 256 is that with room
/// for a field this format has not grown yet.
pub const MAX_PAYLOAD_LEN: usize = 256;

/// The payload did not fit the buffer it was written into.
///
/// Not a transient condition: every event this crate can build fits
/// [`MAX_PAYLOAD_LEN`], so this means the caller's buffer is too small and the
/// caller should say so out loud rather than retry.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct PayloadTooLong;

/// Wall-clock stamps for one event, resolved by whoever owns the clock.
///
/// `None` means "this device does not know what time it is", which is a real
/// and ordinary state on a board that has been up for ten seconds — see the
/// module docs for why that is not a zero.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Stamps {
    /// Unix seconds for [`BrewEvent::at`], i.e. when the brew completed.
    pub at: Option<i64>,
    /// Unix seconds for [`BrewEvent::started`]. `None` both when the clock is
    /// unset and when the event has no start instant at all (every synthetic
    /// one).
    pub started: Option<i64>,
}

/// Writes `event` into `buf` as one JSON object, returning how many bytes that
/// took.
///
/// ```text
/// {"product":"Espresso","code":2,"count":1,"source":"live","volume_ml":45,
///  "strength":6,"duration_secs":31,"ts":1755100000,"started_ts":1755099969}
/// ```
///
/// `product` is the machine's name for [`BrewEvent::code`] and is **omitted**
/// when the code is not one this build has a name for; `code` is always
/// present, so an unnamed product is still fully identified and a name added
/// later is not a schema change. Every other optional field is omitted when
/// absent (module docs), which is why the object is a series of `write!`s and
/// not one format string.
///
/// Nothing is truncated on failure: the buffer may hold a partial object when
/// this returns `Err`, and the caller must not send those bytes.
pub fn write_brew(
    buf: &mut [u8],
    event: &BrewEvent,
    stamps: Stamps,
) -> Result<usize, PayloadTooLong> {
    let mut out = BufWriter::new(buf);

    // `let _ =` throughout: `BufWriter` latches the overflow, so one check
    // after the last field is both sufficient and the only honest place to
    // make it — a mid-object bail would report a shorter payload than the
    // event really needs.
    if let Some(name) = jura::stats::product_name_ef562(event.code) {
        let _ = out.write_str("{\"product\":");
        let _ = write_json_str(&mut out, name);
        let _ = out.write_str(",\"code\":");
    } else {
        let _ = out.write_str("{\"code\":");
    }
    let _ = write!(out, "{}", event.code);
    let _ = write!(out, ",\"count\":{}", event.count);
    let _ = write!(out, ",\"source\":\"{}\"", event.source.as_str());
    if let Some(volume_ml) = event.volume_ml {
        let _ = write!(out, ",\"volume_ml\":{volume_ml}");
    }
    if let Some(strength) = event.strength {
        let _ = write!(out, ",\"strength\":{strength}");
    }
    if let Some(strength2) = event.strength2 {
        let _ = write!(out, ",\"strength2\":{strength2}");
    }
    if let Some(duration_secs) = event.duration_secs {
        let _ = write!(out, ",\"duration_secs\":{duration_secs}");
    }
    if let Some(at) = stamps.at {
        let _ = write!(out, ",\"ts\":{at}");
    }
    if let Some(started) = stamps.started {
        let _ = write!(out, ",\"started_ts\":{started}");
    }
    let _ = out.write_str("}");

    if out.overflowed() {
        return Err(PayloadTooLong);
    }
    Ok(out.len())
}

/// Writes `s` as a quoted JSON string, escaping what RFC 8259 requires.
///
/// The two mandatory escapes (`"` and `\`) plus every control character below
/// 0x20, which goes out as `\u00XX`. The short forms (`\n`, `\t`, …) are
/// deliberately not special-cased: the `\u` form is equally valid, nothing this
/// module sends contains a control character at all (see the module docs), and
/// one branch is one branch less to get wrong. Everything else, non-ASCII UTF-8
/// included, is already a legal JSON string character and goes through
/// untouched.
fn write_json_str(out: &mut impl core::fmt::Write, s: &str) -> core::fmt::Result {
    out.write_char('"')?;
    for c in s.chars() {
        match c {
            '"' => out.write_str("\\\"")?,
            '\\' => out.write_str("\\\\")?,
            c if (c as u32) < 0x20 => write!(out, "\\u{:04x}", c as u32)?,
            c => out.write_char(c)?,
        }
    }
    out.write_char('"')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::Uptime;
    use crate::event::BrewSource;

    /// Renders into a generous buffer and hands back the payload as a `&str`,
    /// which is what the goldens below compare against.
    fn payload(event: &BrewEvent, stamps: Stamps) -> heapless::String<MAX_PAYLOAD_LEN> {
        let mut buf = [0u8; MAX_PAYLOAD_LEN];
        let len = write_brew(&mut buf, event, stamps).expect("MAX_PAYLOAD_LEN is the bound");
        core::str::from_utf8(&buf[..len])
            .expect("the formatter only ever writes UTF-8")
            .try_into()
            .expect("len <= MAX_PAYLOAD_LEN by construction")
    }

    fn live() -> BrewEvent {
        BrewEvent {
            code: 0x30,
            count: 1,
            source: BrewSource::Live,
            volume_ml: Some(45),
            strength: Some(6),
            strength2: Some(8),
            duration_secs: Some(31),
            started: Some(Uptime::from_secs(100)),
            at: Uptime::from_secs(131),
        }
    }

    #[test]
    fn a_live_brew_with_a_clock_says_everything_it_knows() {
        assert_eq!(
            payload(
                &live(),
                Stamps {
                    at: Some(1_755_100_000),
                    started: Some(1_755_099_969),
                }
            )
            .as_str(),
            "{\"product\":\"Espresso Doppio\",\"code\":48,\"count\":1,\"source\":\"live\",\
             \"volume_ml\":45,\"strength\":6,\"strength2\":8,\"duration_secs\":31,\
             \"ts\":1755100000,\"started_ts\":1755099969}"
        );
    }

    /// The synthetic case, which is also the no-clock case: a counter delta
    /// knows the product and the count, so those two fields plus `source` are
    /// the whole object. Nothing is `null` and nothing is zero.
    #[test]
    fn a_synthetic_brew_on_an_unsynced_board_says_only_what_it_knows() {
        let event = BrewEvent::synthetic(0x02, 3, Uptime::from_secs(900));
        assert_eq!(
            payload(&event, Stamps::default()).as_str(),
            "{\"product\":\"Espresso\",\"code\":2,\"count\":3,\"source\":\"synthetic\"}"
        );
    }

    /// A live event on a board whose clock never came up keeps its measured
    /// quantities and loses only the two timestamps — the fields are
    /// independent, and `duration_secs` is a difference of uptimes and
    /// therefore still true.
    #[test]
    fn an_undatable_live_brew_keeps_its_quantities() {
        let text = payload(&live(), Stamps::default());
        assert!(!text.contains("\"ts\""), "{text}");
        assert!(!text.contains("started_ts"), "{text}");
        assert!(text.contains("\"duration_secs\":31"), "{text}");
    }

    /// `started_ts` alone can be absent: a live event whose start predates the
    /// clock's floor is datable at completion and not at its beginning.
    #[test]
    fn a_missing_start_stamp_drops_only_that_field() {
        let text = payload(
            &live(),
            Stamps {
                at: Some(1_755_100_000),
                started: None,
            },
        );
        assert!(text.ends_with(",\"ts\":1755100000}"), "{text}");
    }

    /// An unnamed code keeps `code` and drops `product`, so the series is still
    /// identified and adding the name later is additive.
    #[test]
    fn an_unknown_product_code_is_still_a_payload() {
        let event = BrewEvent::synthetic(0x7f, 1, Uptime::ZERO);
        assert_eq!(
            payload(&event, Stamps::default()).as_str(),
            "{\"code\":127,\"count\":1,\"source\":\"synthetic\"}"
        );
    }

    /// Every buffer shorter than the payload is an `Err` and nothing else — no
    /// panic, no half object reported as a length. The full-size case is the
    /// loop's last iteration, so this also pins the boundary: exactly enough
    /// bytes succeeds.
    #[test]
    fn a_short_buffer_is_an_error_and_never_a_panic() {
        let event = live();
        let stamps = Stamps {
            at: Some(1_755_100_000),
            started: Some(1_755_099_969),
        };
        let full = payload(&event, stamps).len();

        for len in 0..=full {
            let mut buf = [0u8; MAX_PAYLOAD_LEN];
            let result = write_brew(&mut buf[..len], &event, stamps);
            if len < full {
                assert_eq!(result, Err(PayloadTooLong), "{len} bytes must not suffice");
            } else {
                assert_eq!(result, Ok(full), "{full} bytes is exactly enough");
            }
        }
    }

    /// The bound [`MAX_PAYLOAD_LEN`] claims, measured rather than asserted: the
    /// widest event this crate can build is the longest product name, every
    /// optional field present at its widest, and both stamps at `i64::MIN`.
    #[test]
    fn the_widest_payload_fits() {
        // 0x2D is "Hotwater Portion (Green tea)", the longest name in the
        // table — checked here so that a longer one added upstream fails this
        // test rather than silently eating the margin.
        let longest = (0u8..=255)
            .filter_map(|code| jura::stats::product_name_ef562(code).map(|name| (name.len(), code)))
            .max()
            .expect("the product table is not empty");
        assert_eq!(longest, (28, 0x2D));

        let event = BrewEvent {
            code: 0x2D,
            count: u8::MAX,
            source: BrewSource::Synthetic,
            volume_ml: Some(u16::MAX),
            strength: Some(u8::MAX),
            strength2: Some(u8::MAX),
            duration_secs: Some(u16::MAX),
            started: Some(Uptime::ZERO),
            at: Uptime::ZERO,
        };
        let stamps = Stamps {
            at: Some(i64::MIN),
            started: Some(i64::MIN),
        };
        let mut buf = [0u8; MAX_PAYLOAD_LEN];
        let len = write_brew(&mut buf, &event, stamps).expect("the widest payload must fit");
        assert!(
            len <= MAX_PAYLOAD_LEN,
            "the widest payload is {len} bytes against a {MAX_PAYLOAD_LEN}-byte bound"
        );
        // Prints on failure only; the number is the one the constant's doc
        // comment quotes.
        assert_eq!(len, 216, "the widest payload's size changed");
    }

    /// What makes [`write_json_str`] belt and braces rather than load-bearing:
    /// no name in the product table contains anything JSON would need escaped.
    #[test]
    fn the_product_table_needs_no_escaping() {
        for code in 0u8..=255 {
            let Some(name) = jura::stats::product_name_ef562(code) else {
                continue;
            };
            assert!(
                name.chars()
                    .all(|c| c != '"' && c != '\\' && (c as u32) >= 0x20),
                "0x{code:02x} = {name:?} would need escaping"
            );
        }
    }

    /// The escaping itself, exercised directly because nothing public can reach
    /// it (the test above is why).
    #[test]
    fn the_string_writer_escapes_what_json_requires() {
        let mut buf = [0u8; 64];
        let mut out = BufWriter::new(&mut buf);
        write_json_str(&mut out, "a\"b\\c\td\u{00e9}").expect("64 bytes is plenty");
        let len = out.len();
        assert_eq!(
            core::str::from_utf8(&buf[..len]).unwrap(),
            "\"a\\\"b\\\\c\\u0009d\u{00e9}\""
        );
    }

    /// A sink with no room at all: the escaper reports the failure instead of
    /// writing past the end.
    #[test]
    fn the_string_writer_survives_a_full_sink() {
        let mut buf = [0u8; 2];
        let mut out = BufWriter::new(&mut buf);
        assert!(write_json_str(&mut out, "abc").is_err());
        assert!(out.overflowed());
    }
}
