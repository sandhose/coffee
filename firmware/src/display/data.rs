//! The data the screens are built from, gathered in one pass per render.

use coffee_core::history::{TICKER_LEN, WeekdayStat};
use coffee_core::snapshot::MachineId;
use coffee_core::time::{self, SECS_PER_HOUR};
use coffee_screens::view::{Band, CareKind, CareStep, Cell, Network, Status, StatusView, View};
use embassy_time::Instant;

use super::CARE_TICK;
use crate::status::SystemStatus;
use crate::{BUILD_ID, VERSION, clock, config, history, metrics, net, ota, storage};

/// The machine-link facts every screen's band is built from.
///
/// Its own `#[inline(never)]` function so the ~600-byte [`metrics::Snapshot`]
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
    let snapshot = metrics::snapshot();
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
    let now_unix = band.now_unix;

    let mut view = View {
        // Only ever shown while a machine is in range; see [`View::alerts`].
        alerts: if band.connected { alerts } else { 0 },
        band,
        machine_total,
        today: summary.and_then(|s| s.today),
        gap_hours: summary.map_or(0, |s| s.gap_hours_today),
        observed_hours: summary.map_or(0, |s| s.observed_hours_today),
        volume_today_ml: summary.and_then(|s| s.volume_today_ml),
        this_week: summary.and_then(|s| s.this_week),
        since_descale: summary.and_then(|s| s.cups_since_care[DESCALE]),
        weekdays: [WeekdayStat::default(); 7],
        weekday: now_unix.map(time::local_weekday_index),
        hours: [Cell::Gap; 24],
        ticker: [None; TICKER_LEN],
    };

    // A day the board watched and on which nothing was brewed only gets a
    // daily slot at the next local midnight, so on the board's first morning
    // `today` is absent while `observed_hours` already counts real, empty
    // hours. Every observed hour of today is a measured zero (had any of them
    // counted, the slot would exist), so the reading is "nobody brewed, over
    // the hours we watched": the figure is a plain count and the caption
    // carries the day's one hedge, a `0` under "brews today" when the board
    // watched the whole day and a `0` under "N h missed" when it did not (see
    // `dashboard::today_metric` and `today_caption`).
    //
    // `observed_hours` is the input to that decision and — uniquely on `View` —
    // is not itself drawn anywhere; it stays plumbed through here because this
    // is the promotion that reads it.
    if view.today.is_none() && view.observed_hours > 0 {
        view.today = Some(0);
    }

    history::with_detail(|history| {
        let detail = history.detail();
        // The typical week, straight from the aggregate's own averaging — which
        // divides each weekday by the days that fed it and leaves the ones it
        // has never seen absent. Needs a clock to know which days are which;
        // without one the array stays default, which is "nothing known about
        // any weekday" and is what puts the screen in its first-day face.
        if let Some(unix) = now_unix {
            view.weekdays = detail.weekday_profile(unix);
        }

        // Today by hour, walking the local day's real UTC hour marks — the
        // same walk `Summary` does for its observed/gap counts, so the row and
        // the caption beside it can never disagree.
        if let Some(unix) = now_unix {
            let start = time::local_day_start(unix);
            for (index, cell) in view.hours.iter_mut().enumerate() {
                let at = start + index as i64 * SECS_PER_HOUR;
                if at > unix {
                    *cell = Cell::Future;
                    continue;
                }
                let slot = time::heatmap_slot(at);
                let hour = time::utc(at).hour as usize;
                let day = slot.index as usize;
                *cell = match detail.heatmap_cell(day, hour, unix) {
                    Some(count) if !detail.is_gap(day, hour) => Cell::Count(u16::from(count)),
                    _ => Cell::Gap,
                };
            }
        }

        // Newest first: the aggregate keeps the ticker oldest-first (and hands
        // out a plain `Iterator`, so this reverses the copy rather than the
        // iteration), and the line reads right to left in time.
        let mut filled = 0;
        for entry in detail.ticker().take(TICKER_LEN) {
            view.ticker[filled] = Some(*entry);
            filled += 1;
        }
        view.ticker[..filled].reverse();
    })
    .await;

    view
}

/// Index of `descaling` in [`jura_protocol::stats::MAINTENANCE_KINDS`] — the
/// one care counter the screen has room for.
const DESCALE: usize = 2;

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
        boots: metrics::boot_count(),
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

/// How many [`CARE_TICK`]s the care screen has been up for.
///
/// Counted off the instant the screen was entered rather than off the renders
/// since, so the scene keeps the pace the clock sets whatever the stamp gate
/// does with any one frame — and off the screen rather than off the programme,
/// which is what [`CareView::beat`] asks for: a descale the board joined twenty
/// minutes in starts its animation at the beginning rather than mid-stride.
///
/// [`CareView::beat`]: coffee_screens::view::CareView::beat
pub(super) fn care_beat(entered: Option<Instant>, now: Instant) -> u32 {
    let ticks = entered.map_or(0, |at| {
        now.saturating_duration_since(at).as_secs() / CARE_TICK.as_secs()
    });
    ticks as u32
}

/// The tracker's programme, in the screen's own vocabulary.
///
/// Two enums rather than one across the seam, so that renaming a step on the
/// glass is not a change to the state machine that reads the wire — and this
/// function plus [`care_step`] are the whole of where they meet.
pub(super) const fn care_kind(kind: coffee_core::care::Kind) -> CareKind {
    match kind {
        coffee_core::care::Kind::Descaling => CareKind::Descaling,
        coffee_core::care::Kind::Cleaning => CareKind::Cleaning,
        coffee_core::care::Kind::Unknown => CareKind::Unknown,
    }
}

/// The tracker's step, in the screen's own vocabulary. See [`care_kind`].
pub(super) const fn care_step(step: coffee_core::care::Step) -> CareStep {
    match step {
        coffee_core::care::Step::Solution => CareStep::Solution,
        coffee_core::care::Step::TrayAndWater => CareStep::TrayAndWater,
        coffee_core::care::Step::Rinse => CareStep::Rinse,
        coffee_core::care::Step::Done => CareStep::Done,
    }
}
