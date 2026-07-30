//! Shared counter snapshot and its Prometheus text rendering.
//!
//! The BLE polling loop in `src/bin/main.rs` owns the data; the HTTP server in
//! [`crate::http`] only reads it. The two live on the same executor but in
//! different tasks, so the snapshot goes through a
//! [`critical_section::Mutex<RefCell<..>>`]: the BLE side calls [`publish`] /
//! [`record_round`], the HTTP side calls [`render`], and neither can observe a
//! half-updated snapshot.
//!
//! Critical sections are kept as short as possible: [`render`] clones the
//! snapshot out (a bit over half a kilobyte) and formats it with interrupts
//! enabled again, rather than formatting a few kilobytes of text with
//! interrupts masked.
//!
//! # Exposed metrics
//!
//! ```text
//! jura_brews_total{code="0x02",product="espresso",machine=..,serial=..}  counter
//! jura_machine_total_counter{machine=..,serial=..}     counter, machine block 0
//! jura_care_total{kind="descaling",machine=..,serial=..}  counter, maintenance ops
//! jura_ble_last_success_age_seconds                  gauge, data freshness
//! jura_ble_rounds_total{result="ok"|"failed"}         counter, polling rounds
//! jura_machine_info{article=..,machine=..,serial=..}  gauge, always 1
//! ```
//!
//! The `machine`/`serial` labels identify the physical machine so that a
//! machine swap (loaner during repair) starts new series instead of
//! corrupting counter history.
//!
//! Everything that depends on having actually talked to the machine
//! (`jura_brews_total`, `jura_machine_total_counter`,
//! `jura_ble_last_success_age_seconds`, `jura_machine_info`) is omitted
//! entirely until the first successful round: an absent series is honest,
//! whereas a zero would look like a machine that has never brewed anything.

use core::cell::RefCell;
use core::fmt::Write as _;

use critical_section::Mutex;
use defmt::warn;
use embassy_time::Instant;
use heapless::{String, Vec};
use jura_protocol as jura;

/// How many per-product counters a snapshot can hold. Product codes are `u8`
/// and the observed EF562 blob has far fewer set slots than this.
pub const MAX_COUNTERS: usize = 64;

/// Capacity of the sanitized product label buffer.
const MAX_LABEL: usize = 40;

/// Label value used for product codes this firmware has no name for.
const UNKNOWN_PRODUCT: &str = "unknown";

/// Machine identity, as reported by the advertisement's manufacturer data or
/// the About characteristic.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MachineId {
    /// JURA article number (15154 = X6 / EF562 family).
    pub article: u16,
    /// Machine number.
    pub machine: u16,
    /// Serial number.
    pub serial: u16,
}

impl From<jura::MachineInfo> for MachineId {
    fn from(info: jura::MachineInfo) -> Self {
        Self {
            article: info.article_number,
            machine: info.machine_number,
            serial: info.serial_number,
        }
    }
}

/// Everything `/metrics` can report about the machine and the BLE link.
#[derive(Clone)]
pub struct Snapshot {
    /// The machine's own total counter (statistics block 0).
    pub total: Option<u32>,
    /// Per-product lifetime counters as `(product code, count)`, block 0
    /// excluded. Ordered by product code, as the machine reports them.
    pub counters: Vec<(u8, u32), MAX_COUNTERS>,
    /// Maintenance counters in [`jura::stats::MAINTENANCE_KINDS`] order;
    /// `None` until the first successful maintenance read.
    pub care: Option<[u16; 6]>,
    /// Machine identity, once an advertisement or About read provided it.
    pub machine: Option<MachineId>,
    /// When the counters were last refreshed; `None` until the first success.
    pub last_success: Option<Instant>,
    /// Polling rounds that completed.
    pub rounds_ok: u32,
    /// Polling rounds that failed (no dongle, connect error, timeout, ...).
    pub rounds_failed: u32,
}

impl Snapshot {
    /// An empty snapshot: nothing polled yet, no rounds counted.
    const fn new() -> Self {
        Self {
            total: None,
            counters: Vec::new(),
            care: None,
            machine: None,
            last_success: None,
            rounds_ok: 0,
            rounds_failed: 0,
        }
    }
}

impl Default for Snapshot {
    fn default() -> Self {
        Self::new()
    }
}

static SNAPSHOT: Mutex<RefCell<Snapshot>> = Mutex::new(RefCell::new(Snapshot::new()));

/// Replaces the stored counters with a freshly read set and marks the data as
/// current.
///
/// `counters` is expected to be [`jura_protocol::stats::counters`]'s output:
/// block 0 is the machine's total, blocks 1.. are per-product counters. Any
/// counter beyond [`MAX_COUNTERS`] is dropped (with a warning) rather than
/// growing the snapshot.
///
/// `machine` only overwrites the stored identity when it is `Some`, so a round
/// that could not read it keeps whatever an earlier round learned.
///
/// This does not touch the round counters; call [`record_round`] for those.
pub fn publish<I>(counters: I, machine: Option<MachineId>, at: Instant)
where
    I: Iterator<Item = (u8, u32)>,
{
    let mut dropped = 0u32;

    critical_section::with(|cs| {
        let mut snapshot = SNAPSHOT.borrow_ref_mut(cs);

        snapshot.total = None;
        snapshot.counters.clear();
        for (code, count) in counters {
            if code == 0 {
                snapshot.total = Some(count);
            } else if snapshot.counters.push((code, count)).is_err() {
                dropped += 1;
            }
        }

        if machine.is_some() {
            snapshot.machine = machine;
        }
        snapshot.last_success = Some(at);
    });

    if dropped > 0 {
        warn!(
            "metrics: dropped {=u32} counters, snapshot holds at most {}",
            dropped, MAX_COUNTERS
        );
    }
}

/// Stores freshly read maintenance counters.
///
/// Separate from [`publish`] so a round whose maintenance query fails still
/// delivers its product counters (and vice versa keeps the last good care
/// values).
pub fn publish_care(values: [u16; 6]) {
    critical_section::with(|cs| {
        SNAPSHOT.borrow_ref_mut(cs).care = Some(values);
    });
}

/// Counts one polling round as succeeded or failed.
///
/// Call this exactly once per round, including for rounds that never got as
/// far as reading counters.
pub fn record_round(ok: bool) {
    critical_section::with(|cs| {
        let mut snapshot = SNAPSHOT.borrow_ref_mut(cs);
        if ok {
            snapshot.rounds_ok = snapshot.rounds_ok.saturating_add(1);
        } else {
            snapshot.rounds_failed = snapshot.rounds_failed.saturating_add(1);
        }
    });
}

/// Returns a copy of the current snapshot.
pub fn snapshot() -> Snapshot {
    critical_section::with(|cs| SNAPSHOT.borrow_ref(cs).clone())
}

/// Renders the current snapshot as Prometheus text format v0.0.4 into `buf`,
/// returning how many bytes were written.
///
/// The body is truncated (with a warning) if `buf` is too small; see
/// [`crate::http`] for the buffer this is called with.
pub fn render(buf: &mut [u8]) -> usize {
    let snapshot = snapshot();
    let mut out = BufWriter::new(buf);
    render_into(&mut out, &snapshot);

    if out.overflowed {
        warn!(
            "metrics: response truncated at {} bytes, grow the body buffer",
            out.len
        );
    }
    out.finish()
}

/// Formats `snapshot` into `out`. Write errors are the buffer running out of
/// room, which [`BufWriter`] already latches, so they are ignored here.
fn render_into(out: &mut BufWriter<'_>, snapshot: &Snapshot) {
    // Machine identity goes on the counter series themselves, not only on
    // jura_machine_info: a swapped machine (e.g. a loaner while the real
    // one is repaired) reports unrelated lifetime counters, which must
    // become a new series rather than a counter reset on the old one. Both
    // 16-bit fields are included since neither alone is a guaranteed
    // discriminator (their semantics are reverse-engineered folklore).
    let mut identity: String<32> = String::new();
    match snapshot.machine {
        Some(m) => {
            let _ = write!(identity, "machine=\"{}\",serial=\"{}\"", m.machine, m.serial);
        }
        None => {
            let _ = identity.push_str("machine=\"unknown\",serial=\"unknown\"");
        }
    }

    // Anything derived from an actual read stays absent until there has been
    // one; a fabricated zero would be indistinguishable from a real reading.
    if let Some(last_success) = snapshot.last_success {
        let _ = out.write_str(
            "# HELP jura_brews_total Lifetime brew counter per product, as reported by the machine.\n\
             # TYPE jura_brews_total counter\n",
        );
        for &(code, count) in snapshot.counters.iter() {
            let _ = writeln!(
                out,
                "jura_brews_total{{code=\"0x{code:02x}\",product=\"{}\",{}}} {count}",
                product_label(code).as_str(),
                identity.as_str()
            );
        }

        if let Some(total) = snapshot.total {
            let _ = out.write_str(
                "# HELP jura_machine_total_counter Lifetime total counter reported by the machine \
                 (statistics block 0).\n\
                 # TYPE jura_machine_total_counter counter\n",
            );
            let _ = writeln!(
                out,
                "jura_machine_total_counter{{{}}} {total}",
                identity.as_str()
            );
        }

        let _ = out.write_str(
            "# HELP jura_ble_last_success_age_seconds Seconds since the last successful BLE \
             polling round.\n\
             # TYPE jura_ble_last_success_age_seconds gauge\n",
        );
        let _ = writeln!(
            out,
            "jura_ble_last_success_age_seconds {}",
            last_success.elapsed().as_secs()
        );
    }

    if let Some(care) = snapshot.care {
        let _ = out.write_str(
            "# HELP jura_care_total Maintenance operations counter, as reported by the machine.\n\
             # TYPE jura_care_total counter\n",
        );
        for (kind, count) in jura::stats::MAINTENANCE_KINDS.iter().zip(care) {
            let _ = writeln!(
                out,
                "jura_care_total{{kind=\"{kind}\",{}}} {count}",
                identity.as_str()
            );
        }
    }

    let _ = out.write_str(
        "# HELP jura_ble_rounds_total BLE polling rounds by outcome since boot.\n\
         # TYPE jura_ble_rounds_total counter\n",
    );
    let _ = writeln!(
        out,
        "jura_ble_rounds_total{{result=\"ok\"}} {}",
        snapshot.rounds_ok
    );
    let _ = writeln!(
        out,
        "jura_ble_rounds_total{{result=\"failed\"}} {}",
        snapshot.rounds_failed
    );

    if let Some(machine) = snapshot.machine {
        let _ = out.write_str(
            "# HELP jura_machine_info Machine identity reported by the dongle; always 1.\n\
             # TYPE jura_machine_info gauge\n",
        );
        let _ = writeln!(
            out,
            "jura_machine_info{{article=\"{}\",machine=\"{}\",serial=\"{}\"}} 1",
            machine.article, machine.machine, machine.serial
        );
    }
}

/// Product name for `code`, lowercased and snake_cased for use as a label
/// value: runs of non-alphanumeric ASCII collapse into a single `_`, and
/// leading/trailing separators are dropped. `"Hotwater Portion (Green tea)"`
/// becomes `"hotwater_portion_green_tea"`.
///
/// Codes with no known name render as [`UNKNOWN_PRODUCT`], so a label is always
/// present and the series stays stable if a name is added later.
fn product_label(code: u8) -> String<MAX_LABEL> {
    let mut label = String::new();

    let Some(name) = jura::stats::product_name_ef562(code) else {
        // Cannot overflow: UNKNOWN_PRODUCT is far shorter than MAX_LABEL.
        let _ = label.push_str(UNKNOWN_PRODUCT);
        return label;
    };

    for c in name.chars() {
        let c = if c.is_ascii_alphanumeric() {
            c.to_ascii_lowercase()
        } else {
            '_'
        };
        // Collapse separator runs and skip a leading one.
        if c == '_' && (label.is_empty() || label.ends_with('_')) {
            continue;
        }
        if label.push(c).is_err() {
            break;
        }
    }
    while label.ends_with('_') {
        label.pop();
    }

    label
}

/// A [`core::fmt::Write`] sink over a byte buffer that stops at capacity
/// instead of panicking, latching the fact that it did.
struct BufWriter<'a> {
    buf: &'a mut [u8],
    /// Bytes written so far.
    len: usize,
    /// Set once a write did not fit.
    overflowed: bool,
}

impl<'a> BufWriter<'a> {
    fn new(buf: &'a mut [u8]) -> Self {
        Self {
            buf,
            len: 0,
            overflowed: false,
        }
    }

    /// Number of bytes to serve.
    ///
    /// A truncated body is cut back to the last complete line: `write!` emits a
    /// line in several fragments, so stopping wherever capacity ran out would
    /// leave a partial sample that no Prometheus parser accepts. Dropping the
    /// tail keeps the body a valid (if incomplete) exposition.
    fn finish(self) -> usize {
        if !self.overflowed {
            return self.len;
        }
        self.buf[..self.len]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1)
    }
}

impl core::fmt::Write for BufWriter<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let bytes = s.as_bytes();
        // All-or-nothing, so the buffer never ends mid-UTF-8-sequence.
        if bytes.len() > self.buf.len() - self.len {
            self.overflowed = true;
            return Err(core::fmt::Error);
        }
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }
}
