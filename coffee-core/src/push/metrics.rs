//! The `jura_push_*` series on `/metrics`, and the reasons behind
//! `jura_stats_push_errors_total`.
//!
//! `dropped` items are events and signals in batches a `4xx` refused plus
//! signals the full queue let go.
//!
//! While the pusher is disabled (nothing provisioned) only `jura_push_state`
//! is rendered: the counters would be a block of zeroes on every board that
//! does not push.

use core::fmt::Write as _;

use super::delivery::{Result, State, Stats};
use super::tls::TlsStats;
use crate::clock::Uptime;
use crate::text::BufWriter;

/// Why a record never reached its ring, as the `reason` label of
/// `jura_stats_push_errors_total`.
///
/// The firmware maps `sequential_storage`'s error enum (and its own encoder's)
/// onto these; this crate owns the label vocabulary because the exposition
/// format is its contract, and it does no flash I/O to produce it.
///
/// There is no repair counter because sequential-storage 8.0.2 does not make
/// one possible: its `run_with_auto_repair!` catches the internal `Corrupted`
/// error, re-erases the half-erased page and retries, so a *successful* repair
/// is indistinguishable from a plain success at the API boundary. What is
/// observable is the failure past that point —
/// [`PushFailure::Corrupted`] means the library repaired and still could not
/// proceed, which is the strictly worse event and the one worth alerting on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum PushFailure {
    /// The record could not be encoded at all (a bug in the caller, not in the
    /// flash): too many entries, a reserved product code, a buffer too small.
    Encode,
    /// The flash itself refused the operation — an `OutOfBounds` range check or
    /// a failed ROM call. This is the one that trips
    /// `jura_history_health` to 2 once it repeats.
    Storage,
    /// The ring had no room even after making room. Not expected: the rings are
    /// pushed with overwrite-oldest semantics.
    Full,
    /// Corruption that survived the library's own repair pass (see the type
    /// docs).
    Corrupted,
    /// The record does not fit one flash page and never will. A layout bug.
    TooBig,
    /// Anything else the storage layer can name but this endpoint does not
    /// break out.
    Other,
}

impl PushFailure {
    /// Every reason, in the order [`PushFailure::index`] numbers them — which
    /// is the index into [`crate::render::Diagnostics::push_errors`]. Append only.
    pub const ALL: [Self; 6] = [
        Self::Encode,
        Self::Storage,
        Self::Full,
        Self::Corrupted,
        Self::TooBig,
        Self::Other,
    ];

    /// Prometheus `reason` label value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Encode => "encode",
            Self::Storage => "storage",
            Self::Full => "full",
            Self::Corrupted => "corrupted",
            Self::TooBig => "too_big",
            Self::Other => "other",
        }
    }

    /// Position in [`PushFailure::ALL`].
    pub const fn index(self) -> usize {
        match self {
            Self::Encode => 0,
            Self::Storage => 1,
            Self::Full => 2,
            Self::Corrupted => 3,
            Self::TooBig => 4,
            Self::Other => 5,
        }
    }
}

/// Appends the series for `stats` to `out`; `now` dates the last success.
pub fn render(out: &mut BufWriter<'_>, stats: &Stats, now: Uptime) {
    let _ = out.write_str(
        "# HELP jura_push_state Pusher state; always 1.\n\
         # TYPE jura_push_state gauge\n",
    );
    let _ = writeln!(
        out,
        "jura_push_state{{state=\"{}\"}} 1",
        stats.state.label()
    );
    if stats.state == State::Disabled {
        return;
    }

    let _ = out.write_str(
        "# HELP jura_push_items_total Events and signals by outcome.\n\
         # TYPE jura_push_items_total counter\n",
    );
    for (label, value) in [
        ("inserted", stats.inserted),
        ("duplicate", stats.duplicates),
        (
            "dropped",
            stats.dropped.saturating_add(stats.signals_dropped),
        ),
    ] {
        let _ = writeln!(out, "jura_push_items_total{{result=\"{label}\"}} {value}");
    }

    let _ = out.write_str(
        "# HELP jura_push_requests_total Requests by outcome.\n\
         # TYPE jura_push_requests_total counter\n",
    );
    for result in Result::ALL {
        let _ = writeln!(
            out,
            "jura_push_requests_total{{result=\"{}\"}} {}",
            result.label(),
            stats.requests[result.index()]
        );
    }

    let _ = out.write_str(
        "# HELP jura_push_backlog Ring records not yet sent.\n\
         # TYPE jura_push_backlog gauge\n",
    );
    let _ = writeln!(out, "jura_push_backlog {}", stats.backlog);

    if let Some(at) = stats.last_success {
        let _ = out.write_str(
            "# HELP jura_push_last_success_age_seconds Seconds since the last 2xx.\n\
             # TYPE jura_push_last_success_age_seconds gauge\n",
        );
        let _ = writeln!(
            out,
            "jura_push_last_success_age_seconds {}",
            now.saturating_secs_since(at)
        );
    }

    if let Some(tls) = &stats.tls {
        render_tls(out, tls);
    }
}

fn render_tls(out: &mut BufWriter<'_>, tls: &TlsStats) {
    let _ = out.write_str(
        "# HELP jura_push_tls_handshakes_total Completed TLS handshakes.\n\
         # TYPE jura_push_tls_handshakes_total counter\n",
    );
    let _ = writeln!(
        out,
        "jura_push_tls_handshakes_total{{kind=\"full\"}} {}\n\
         jura_push_tls_handshakes_total{{kind=\"resumed\"}} {}",
        tls.full, tls.resumed
    );
    if let Some(ms) = tls.last_handshake_ms {
        let _ = out.write_str("# TYPE jura_push_tls_handshake_ms gauge\n");
        let _ = writeln!(out, "jura_push_tls_handshake_ms {ms}");
    }
    if let Some(error) = tls.last_error {
        let _ = out.write_str(
            "# HELP jura_push_tls_error The last TLS connection's failure.\n\
             # TYPE jura_push_tls_error gauge\n",
        );
        let _ = writeln!(out, "jura_push_tls_error{{class=\"{}\"}} 1", error.label());
    }
    if let Some(free) = tls.heap_free_min {
        let _ = out.write_str(
            "# HELP jura_push_tls_heap_free_min_bytes Lowest free heap while TLS ran.\n\
             # TYPE jura_push_tls_heap_free_min_bytes gauge\n",
        );
        let _ = writeln!(out, "jura_push_tls_heap_free_min_bytes {free}");
    }
}

/// The longest rendering: every series present, every counter at its widest.
pub fn worst_case() -> Stats {
    Stats {
        state: State::NoConnector,
        inserted: u32::MAX,
        duplicates: u32::MAX,
        dropped: u32::MAX,
        requests: [u32::MAX; Result::ALL.len()],
        backlog: u32::MAX,
        last_success: Some(Uptime::ZERO),
        signals_dropped: u32::MAX,
        tls: Some(TlsStats::worst_case()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rendered(stats: &Stats, now: Uptime) -> std::string::String {
        let mut buf = [0u8; 4096];
        let mut out = BufWriter::new(&mut buf);
        render(&mut out, stats, now);
        assert!(!out.overflowed());
        let len = out.finish();
        std::string::String::from_utf8(buf[..len].to_vec()).unwrap()
    }

    #[test]
    fn a_disabled_pusher_renders_its_state_only() {
        assert_eq!(
            rendered(&Stats::new(State::Disabled), Uptime::ZERO),
            "# HELP jura_push_state Pusher state; always 1.\n\
             # TYPE jura_push_state gauge\n\
             jura_push_state{state=\"disabled\"} 1\n"
        );
    }

    #[test]
    fn golden_body() {
        let mut stats = Stats::new(State::Idle);
        stats.inserted = 40;
        stats.duplicates = 3;
        stats.dropped = 1;
        stats.signals_dropped = 2;
        stats.requests = [6, 1, 0, 2, 5, 0];
        stats.backlog = 0;
        stats.last_success = Some(Uptime::from_secs(100));
        assert_eq!(
            rendered(&stats, Uptime::from_secs(130)),
            "# HELP jura_push_state Pusher state; always 1.\n\
             # TYPE jura_push_state gauge\n\
             jura_push_state{state=\"idle\"} 1\n\
             # HELP jura_push_items_total Events and signals by outcome.\n\
             # TYPE jura_push_items_total counter\n\
             jura_push_items_total{result=\"inserted\"} 40\n\
             jura_push_items_total{result=\"duplicate\"} 3\n\
             jura_push_items_total{result=\"dropped\"} 3\n\
             # HELP jura_push_requests_total Requests by outcome.\n\
             # TYPE jura_push_requests_total counter\n\
             jura_push_requests_total{result=\"ok\"} 6\n\
             jura_push_requests_total{result=\"dropped\"} 1\n\
             jura_push_requests_total{result=\"refused\"} 0\n\
             jura_push_requests_total{result=\"server_error\"} 2\n\
             jura_push_requests_total{result=\"network_error\"} 5\n\
             jura_push_requests_total{result=\"protocol_error\"} 0\n\
             # HELP jura_push_backlog Ring records not yet sent.\n\
             # TYPE jura_push_backlog gauge\n\
             jura_push_backlog 0\n\
             # HELP jura_push_last_success_age_seconds Seconds since the last 2xx.\n\
             # TYPE jura_push_last_success_age_seconds gauge\n\
             jura_push_last_success_age_seconds 30\n"
        );
    }

    #[test]
    fn tls_series_render_for_an_https_endpoint() {
        let mut stats = Stats::new(State::LowMemory);
        stats.tls = Some(TlsStats {
            full: 2,
            resumed: 7,
            last_handshake_ms: Some(133),
            last_error: Some(crate::push::tls::TlsError::Cert),
            heap_free_min: Some(12_345),
        });
        let body = rendered(&stats, Uptime::ZERO);
        assert!(
            body.contains("jura_push_state{state=\"low_memory\"} 1\n"),
            "{body}"
        );
        assert!(
            body.ends_with(
                "# HELP jura_push_tls_handshakes_total Completed TLS handshakes.\n\
             # TYPE jura_push_tls_handshakes_total counter\n\
             jura_push_tls_handshakes_total{kind=\"full\"} 2\n\
             jura_push_tls_handshakes_total{kind=\"resumed\"} 7\n\
             # TYPE jura_push_tls_handshake_ms gauge\n\
             jura_push_tls_handshake_ms 133\n\
             # HELP jura_push_tls_error The last TLS connection's failure.\n\
             # TYPE jura_push_tls_error gauge\n\
             jura_push_tls_error{class=\"cert\"} 1\n\
             # HELP jura_push_tls_heap_free_min_bytes Lowest free heap while TLS ran.\n\
             # TYPE jura_push_tls_heap_free_min_bytes gauge\n\
             jura_push_tls_heap_free_min_bytes 12345\n"
            ),
            "{body}"
        );
    }

    #[test]
    fn a_fresh_tls_connector_renders_only_its_counters() {
        let mut stats = Stats::new(State::Idle);
        stats.tls = Some(TlsStats::default());
        let body = rendered(&stats, Uptime::ZERO);
        assert!(
            body.ends_with("jura_push_tls_handshakes_total{kind=\"resumed\"} 0\n"),
            "{body}"
        );
        assert!(!body.contains("jura_push_tls_error"));
    }

    #[test]
    fn the_worst_case_is_the_longest_state() {
        let longest = State::ALL.iter().map(|s| s.label().len()).max().unwrap();
        assert_eq!(worst_case().state.label().len(), longest);
        std::println!(
            "push metrics, worst case: {} bytes",
            rendered(&worst_case(), Uptime::from_secs(u64::from(u32::MAX))).len()
        );
    }
}
