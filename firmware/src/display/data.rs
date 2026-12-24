//! The data the screens are built from, gathered in one pass per render.

use coffee_core::snapshot::MachineId;
use coffee_screens::view::{Band, Network, Status, StatusView, View};

use crate::status::SystemStatus;
use crate::{BUILD_ID, VERSION, boot, clock, config, history, machine, net, ota, storage};

/// The machine-link facts every screen's band is built from.
///
/// Its own `#[inline(never)]` function so the ~600-byte [`machine::Snapshot`]
/// clone lives in a frame that is gone before anything in the render path is
/// on one.
///
/// Returns `(connected, seconds since the last accepted read, identity, the
/// machine's lifetime counter)`.
///
/// The counter is in here rather than in the aggregates because that is where
/// it arrives first: it is on the very first accepted BLE refresh, minutes
/// before any bucket has a day to sit in, which is exactly what makes it the
/// dashboard's answer to hour zero.
#[inline(never)]
pub(super) fn link() -> (bool, Option<u64>, Option<MachineId>, Option<u32>) {
    let snapshot = machine::snapshot();
    let now_uptime = clock::now_uptime();
    (
        snapshot.connected,
        snapshot
            .last_success
            .map(|at| now_uptime.as_secs().saturating_sub(at.as_secs())),
        snapshot.machine,
        snapshot.total,
    )
}

/// The status screen's NETWORK facts, from one [`net::net_info`] copy so the
/// address, gateway and route all come from the same heartbeat sample.
///
/// Its own `#[inline(never)]` function so the full `NetInfo` (resolvers,
/// association record) is copied in a frame of its own and only the
/// on-glass projection is returned.
#[inline(never)]
pub(super) fn network() -> Network {
    let info = net::net_info();
    Network {
        associated: info.wifi.is_some(),
        ipv4: info.ipv4.map(|v4| v4.address),
        gateway: info.ipv4.and_then(|v4| v4.gateway),
        ipv6: info.ipv6.map(|v6| v6.address),
        ipv6_route: info.ipv6.is_some_and(|v6| v6.gateway.is_some()),
    }
}

/// Builds the whole dashboard's data in one pass.
///
/// The `with_detail` closure is the only place the 18 KiB aggregate is touched,
/// it copies rather than borrows, and it awaits nothing inside — which is the
/// contract [`history::with_detail`] documents and the reason the lock cannot
/// end up held across an SPI transfer.
#[inline(never)]
pub(super) async fn build_dashboard(band: Band, alerts: u64, machine_total: Option<u32>) -> View {
    let summary = history::summary();
    let mut view = View::new(band, alerts, machine_total, summary.as_ref());
    history::with_detail(|history| view.fill(history.detail())).await;
    view
}

/// Builds the status screen's data in one pass.
///
/// Every figure here comes from an accessor that is a load off an atomic or a
/// `&'static str`, with one exception: the four data-quality counters live
/// behind the same 18 KiB lock the dashboard reads, so they are copied out in
/// one short closure that awaits nothing — the contract
/// [`history::with_detail`] documents, and the reason the lock cannot end up
/// held across an SPI transfer.
#[inline(never)]
pub(super) async fn build_status(
    band: Band,
    system: Option<SystemStatus>,
    machine: Option<MachineId>,
    publish_age: Option<u64>,
) -> StatusView {
    let heap = esp_alloc::HEAP.stats();

    let mut view = StatusView {
        band,
        hostname: config::hostname(),
        ssid: config::wifi_ssid(),
        network: network(),
        rssi: net::rssi_dbm(),
        // Flattened here rather than on the glass: the wording and the weight
        // belong to the state (see [`Status`]), and the screen only draws them.
        system: system.map(|status| Status {
            label: status.label(),
            alarming: status.alarming(),
        }),
        machine,
        publish_age,
        version: VERSION,
        build_id: BUILD_ID,
        ota: ota::state().label(),
        slot: storage::booted_slot().map(storage::Slot::label),
        synced: clock::is_synced(),
        sync_age: clock::last_sync_age_secs(),
        boots: boot::boot_count(),
        heap_used: heap.current_usage,
        heap_total: heap.size,
        health: storage::health().label(),
        // Summed across rings and across reasons: the per-ring and per-reason
        // breakdowns are what `/metrics` is for, and what this screen has to
        // answer is "did anything fail to be written down".
        pushes: storage::pushes().iter().copied().sum(),
        push_errors: storage::push_errors().iter().copied().sum(),
        implausible_deltas: 0,
        implausible_buckets: 0,
        dropped_events: 0,
        epoch_breaks: 0,
    };

    history::with_detail(|history| {
        let detail = history.detail();
        view.implausible_deltas = detail.implausible_deltas();
        view.implausible_buckets = detail.implausible_buckets();
        view.dropped_events = detail.dropped_events();
        view.epoch_breaks = detail.epoch_breaks();
    })
    .await;

    view
}
