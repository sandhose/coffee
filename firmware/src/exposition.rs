//! The `/metrics` body: gathers what every subsystem publishes and hands it to
//! [`coffee_core::render`], which owns the exposition format and lists the
//! metrics and the rules about which of them are always present.
//!
//! [`render`] takes its own copy of each input, so the formatting of a few
//! kilobytes of text happens with interrupts enabled.

use coffee_core::netinfo::Ipv6;
use coffee_core::render::{Diagnostics, render_into};
use coffee_core::text::BufWriter;
use defmt::warn;
use esp_hal::rtc_cntl::reset_reason;
use esp_hal::system::Cpu;

use crate::{boot, clock, machine, ota, storage};

/// Everything on `/metrics` that is read off the chip rather than out of the
/// snapshot, gathered so that the rendering itself stays pure.
fn diagnostics() -> Diagnostics {
    let heap = esp_alloc::HEAP.stats();
    let link = crate::net::sample();
    let (ra_lifetime_zero, ra_lifetime_nonzero) = crate::net::router_advertisements();
    Diagnostics {
        reset_reason: reset_reason(Cpu::ProCpu)
            .map(boot::reset_reason_label)
            .unwrap_or("unknown"),
        boot_count: boot::boot_count(),
        ota_state: ota::state() as u8,
        ota_slot: storage::booted_slot().map(|slot| slot as u8),
        heap_used: heap.current_usage,
        heap_total: heap.size,
        flash_capacity_bytes: storage::capacity(),
        history_health: storage::health() as u8,
        ring_pushes: storage::pushes(),
        push_errors: storage::push_errors(),
        replay: storage::replay(),
        time_synced: clock::is_synced(),
        clock_last_sync_age_seconds: clock::last_sync_age_secs(),
        ipv6: Ipv6::new(ra_lifetime_zero, ra_lifetime_nonzero, &link.info),
        net: link.info,
        wifi_rssi_dbm: link.rssi_dbm,
        now: clock::now_uptime(),
        brewing: crate::brew::snapshot().active(),
        last_brew_seconds: crate::brew::last_duration_secs(),
        brew_aborts: crate::brew::aborted(),
        care: match crate::care::snapshot() {
            coffee_core::care::Programme::Running { kind, step, .. } => Some((kind, step)),
            _ => None,
        },
    }
}

/// Renders the current snapshot as Prometheus text format v0.0.4 into `buf`,
/// returning how many bytes were written.
///
/// The body is truncated (with a warning) if `buf` is too small; see
/// [`crate::http`] for the buffer this is called with.
pub fn render(buf: &mut [u8]) -> usize {
    let snapshot = machine::snapshot();
    let diagnostics = diagnostics();
    // Cloned out of its own critical section: ~200 bytes, rather than the
    // ~18 KiB aggregate it is derived from.
    let summary = crate::history::summary();

    let mut out = BufWriter::new(buf);
    render_into(&mut out, &snapshot, summary.as_ref(), &diagnostics);
    crate::push::render_metrics(&mut out);
    #[cfg(feature = "crypto-selftest")]
    crate::crypto::report::render(&mut out);

    if out.overflowed() {
        warn!(
            "metrics: response truncated at {} bytes, grow the body buffer",
            out.len()
        );
    }
    out.finish()
}
