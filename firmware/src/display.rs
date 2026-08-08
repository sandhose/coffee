//! The e-paper stats display: what reaches the glass, and when.
//!
//! DISPLAY.md is the design; this module is that design with the numbers
//! filled in. It owns one task, which owns the panel and a single 16.8 KiB
//! [`BwFrame`], and it reads the rest of the firmware through the seams STATS.md
//! already reserved for it: [`crate::history`]'s two statics, [`crate::metrics`]'s
//! publish watch, [`crate::clock`]'s receiver, and [`crate::net::rssi_dbm`].
//! It writes nothing anywhere.
//!
//! # One pass over the data, then no locks at all
//!
//! [`View`] is the whole screen as plain `Copy` data. It is built in one
//! [`build`] call — a ~200-byte [`history::summary`] clone, one short
//! [`history::with_detail`] closure that *copies out* the seven typical-week
//! sums, the twenty-four hour cells and the ticker, plus a
//! [`metrics::snapshot`] and a clock read — and everything after that draws
//! from the copy. The 17 KiB `DETAIL` lock is therefore never held anywhere
//! near an SPI transfer, which is the one hard rule the read API has: a panel
//! refresh is two seconds of DMA and the history task must not wait on it.
//!
//! # When the glass is refreshed
//!
//! Four inputs, one deadline. The task selects on the publish watch, the clock
//! watch and a timer, and every path ends in *arming* a redraw rather than
//! performing one:
//!
//! - a publish arms one [`PUBLISH_DEBOUNCE`] out, and further publishes inside
//!   that window do not re-arm it — a morning rush is one update;
//! - the alert mask is polled every [`ALERT_POLL`] and a change that survives
//!   two consecutive polls arms one [`ALERT_DEBOUNCE`] out, which is what gets
//!   "fill water" in front of a person at the machine without letting the
//!   dongle's documented-noisy first seconds flicker the strip;
//! - a clock step arms one immediately, because the date, every ticker stamp
//!   and both day windows appear at once when it lands;
//! - and [`REDRAW_FLOOR`] bounds how stale the "updated HH:MM" stamp and the
//!   ages beside it can get.
//!
//! A redraw that comes due still has to get past the [`Stamp`] gate: a 64-bit
//! projection of exactly the values that appear on the glass, plus a
//! [`REDRAW_FLOOR`]-wide epoch so the floor itself always counts as a change.
//! Equal stamps mean the refresh is skipped outright.
//!
//! Waveform hygiene follows the driver's own guidance: [`RefreshMode::Fast`]
//! (DU, no flash) normally, [`RefreshMode::Full`] on the first draw and then
//! every [`FULL_EVERY`] refreshes or [`FULL_AFTER`], whichever comes first.
//!
//! # Why the panel sleeps between renders
//!
//! [`Epd3in7::sleep`] after each render, [`Epd3in7::wake`] before the next.
//! Deep sleep wipes the controller's registers, so `wake` is a full hardware
//! reset plus the init sequence — about a second, three or four times an hour.
//! It is worth it here and it is *free of risk* for a specific reason in the
//! driver: `display_bw` writes the frame into **both** B/W RAM banks before the
//! refresh and again afterwards, and the init sequence `wake` runs fills both
//! banks itself. So the DU waveform sees exactly the same RAM state whether or
//! not the panel slept in between — sleeping cannot introduce the artefacts it
//! usually would with a differential waveform, because there is no incremental
//! bank state to lose. Against that, the driver's own hygiene note says not to
//! leave the panel powered and un-refreshed for long periods, and this screen
//! is un-refreshed for twenty minutes at a time.
//!
//! # Failure is quiet
//!
//! Nothing here panics and nothing here is required for the firmware to work.
//! A panel that is not plugged in (which is the state this code ships in) draws
//! into a driver whose `BUSY` pin reads low — see `main`'s pull-down, which
//! exists because the driver's busy wait deliberately has no timeout — and
//! every driver error is logged and retried from a fresh `init_bw` on the next
//! render rather than ending the task.

use coffee_core::history::{TICKER_LEN, TickerEntry};
use coffee_core::time::{self, SECS_PER_HOUR};
use defmt::{Debug2Format, debug, info, warn};
use embassy_embedded_hal::shared_bus::asynch::spi::SpiDeviceWithConfig;
use embassy_futures::select::{Either3, select3};
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_time::{Delay, Duration, Instant, Timer};
use epd3in7::{BwFrame, Epd3in7, RefreshMode, Rotation};
use esp_hal::Async;
use esp_hal::gpio::{Input, Output};
use esp_hal::spi::master::SpiDmaBus;
use jura_protocol::status::{AlertKind, alert_ef562};

use crate::clock;
use crate::history;
use crate::metrics;

mod screen;

/// The shared SPI2 bus, as `main` builds it.
///
/// Public because `main` owns the [`static_cell::StaticCell`] it lives in — the
/// bus outlives this task and will carry the PN532 alongside it (WIRING.md).
pub type Bus = embassy_sync::mutex::Mutex<NoopRawMutex, SpiDmaBus<'static, Async>>;

/// The panel's slice of that bus: its own CS and its own `Config`, re-applied
/// per transaction so a second, differently-configured device can share the
/// pins without either knowing about the other.
pub type Device =
    SpiDeviceWithConfig<'static, NoopRawMutex, SpiDmaBus<'static, Async>, Output<'static>>;

/// The e-paper driver as it is instantiated here.
pub type Panel = Epd3in7<Device, Input<'static>, Output<'static>, Output<'static>>;

// -- refresh policy ----------------------------------------------------------

/// How far out a publish arms a redraw. Further publishes inside the window do
/// not re-arm it, so a burst coalesces into one update.
const PUBLISH_DEBOUNCE: Duration = Duration::from_secs(120);

/// How often the alert mask is sampled.
const ALERT_POLL: Duration = Duration::from_secs(30);

/// How far out a *held* alert change arms a redraw — short, because the reader
/// of an alert is standing at the machine.
const ALERT_DEBOUNCE: Duration = Duration::from_secs(5);

/// How far out the arrival of a clock (or a step) arms a redraw. Not zero: the
/// history task is re-anchoring on the same signal, and letting it republish
/// first means one redraw instead of two.
const CLOCK_DEBOUNCE: Duration = Duration::from_secs(3);

/// Longest the glass may go without a redraw. Bounds how stale the "updated
/// HH:MM" stamp and the ages next to it can be.
const REDRAW_FLOOR: Duration = Duration::from_secs(20 * 60);

/// The [`Stamp`] epoch's width. Equal to [`REDRAW_FLOOR`] on purpose: the
/// floor's whole job is to move the clock on the screen along, so the floor
/// firing must always be a stamp change rather than something the gate skips.
const EPOCH_SECS: u64 = REDRAW_FLOOR.as_secs();

/// Fast refreshes between two flashing full ones (driver's hygiene note).
const FULL_EVERY: u32 = 5;

/// Longest a fast refresh may follow the last full one.
const FULL_AFTER: Duration = Duration::from_secs(60 * 60);

/// Alert bits worth a badge, as a mask over [`alert_ef562`]'s table.
///
/// [`AlertKind::Block`] and [`AlertKind::Info`] only: `State` bits are
/// transient by definition (heating up, rinsing, "enjoy your product") and a
/// badge for one would be gone before the next refresh, leaving a lie on the
/// glass for twenty minutes. Unnamed bits are excluded for the same reason
/// [`jura_protocol::status::mask_has_blocking`] excludes them — an unknown bit
/// is far more likely a family-specific state than a real alert.
fn badge_worthy(mask: u64) -> u64 {
    let mut out = 0u64;
    for bit in 0..64u8 {
        if mask & (1 << bit) == 0 {
            continue;
        }
        if matches!(
            alert_ef562(bit),
            Some((_, AlertKind::Block | AlertKind::Info))
        ) {
            out |= 1 << bit;
        }
    }
    out
}

// -- the view model ----------------------------------------------------------

/// What one hour of today turned out to be.
///
/// Three states, not two, because STATS.md's central honesty rule is that a
/// gap is not a zero: an hour nobody watched and an hour in which nobody brewed
/// are different facts and the screen draws them differently (see
/// [`screen`]).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HourCell {
    /// Not yet: this hour has not happened.
    Future,
    /// Unobserved — the machine was out of range, or the board was off.
    Gap,
    /// Observed, and this is what it counted (which may be zero).
    Count(u8),
}

/// Everything the screen shows, as one flat `Copy` snapshot.
///
/// Built once per render by [`build`] and never re-read from a lock afterwards.
/// Every field here is on the glass; nothing on the glass comes from anywhere
/// else. That equivalence is what makes [`Stamp`] able to gate a whole refresh.
pub(crate) struct View {
    /// A machine is in range right now.
    pub connected: bool,
    /// Seconds since the last successful read, when there has ever been one.
    pub machine_age: Option<u64>,
    /// Wall clock, or `None` before the first sync.
    pub now_unix: Option<i64>,
    /// Wi-Fi staircase height, 0-4.
    pub bars: u8,
    /// Alert bits that have held across two polls *and* are worth a badge.
    /// Always zero while disconnected: a stale alert about a machine we cannot
    /// see is a lie.
    pub alerts: u64,

    /// No aggregates yet — a fresh flash, before the first publish.
    pub warming: bool,
    /// Brews today, or `None` when no clock or no data can vouch for a number.
    pub today: Option<u16>,
    /// Hours of today that nobody observed.
    pub gap_hours: u8,
    /// Hours of today that somebody did.
    pub observed_hours: u8,
    /// Brews since Monday.
    pub this_week: Option<u16>,
    /// Consecutive days with a brew, ending today or yesterday.
    pub streak: u16,
    /// Cups since the last descale, when the counter has been seen to move.
    pub since_descale: Option<u32>,

    /// Typical-week columns: brews per weekday averaged over the weeks seen,
    /// Monday first.
    pub typical: [u16; 7],
    /// Today's column, 0 = Monday, or `None` without a clock.
    pub weekday: Option<usize>,
    /// The busiest local hour of the typical week, and its total.
    pub peak_hour: Option<(u8, u16)>,
    /// Today by local hour. The hour we are in is the last one that is not
    /// [`HourCell::Future`], so "now" needs no field of its own.
    pub hours: [HourCell; 24],
    /// The last few events, **newest first** (the aggregate stores them the
    /// other way round).
    pub ticker: [Option<TickerEntry>; TICKER_LEN],
}

impl View {
    /// The values on the glass, folded into one number (FNV-1a).
    ///
    /// Deliberately omits [`View::machine_age`] and [`View::now_unix`]: both
    /// change every second, and letting them into the gate would make it
    /// useless. What they render to is bounded by [`Stamp::epoch`] instead —
    /// which is exactly the trade the "updated HH:MM" stamp on the status bar
    /// exists to disclose.
    #[inline(never)]
    fn content(&self) -> u64 {
        let mut hash = Fnv::new();
        hash.byte(u8::from(self.connected));
        hash.byte(u8::from(self.now_unix.is_some()));
        hash.byte(self.bars);
        hash.word(self.alerts);
        hash.byte(u8::from(self.warming));
        hash.word(self.today.map_or(u64::MAX, u64::from));
        hash.byte(self.gap_hours);
        hash.byte(self.observed_hours);
        hash.word(self.this_week.map_or(u64::MAX, u64::from));
        hash.word(u64::from(self.streak));
        hash.word(self.since_descale.map_or(u64::MAX, u64::from));
        for value in &self.typical {
            hash.word(u64::from(*value));
        }
        hash.word(self.weekday.map_or(u64::MAX, |day| day as u64));
        hash.word(match self.peak_hour {
            Some((hour, count)) => (u64::from(hour) << 32) | u64::from(count),
            None => u64::MAX,
        });
        for cell in &self.hours {
            hash.byte(match *cell {
                HourCell::Future => 0xFE,
                HourCell::Gap => 0xFF,
                HourCell::Count(count) => count.min(0xFD),
            });
        }
        for entry in &self.ticker {
            match entry {
                Some(entry) => {
                    hash.byte(entry.code);
                    hash.byte(entry.delta);
                    hash.byte(u8::from(entry.approx));
                    hash.word(entry.at_unix.unwrap_or(0) as u64);
                    hash.word(entry.uptime.as_secs());
                }
                None => hash.byte(0),
            }
        }
        hash.0
    }
}

/// FNV-1a, 64-bit. Three lines of hashing rather than a dependency, and no
/// cryptographic claim: a collision costs one skipped refresh out of a few
/// thousand a year.
struct Fnv(u64);

impl Fnv {
    const fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn byte(&mut self, value: u8) {
        self.0 = (self.0 ^ u64::from(value)).wrapping_mul(0x100_0000_01b3);
    }

    fn word(&mut self, value: u64) {
        for byte in value.to_le_bytes() {
            self.byte(byte);
        }
    }
}

/// The projection a refresh is decided on.
///
/// `epoch` is the [`REDRAW_FLOOR`]-wide slot the render falls in, so the floor
/// is expressed as part of the gate rather than as a second rule beside it;
/// `content` is [`View::content`].
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    epoch: u64,
    content: u64,
}

impl Stamp {
    fn of(view: &View, at: Instant) -> Self {
        Self {
            epoch: at.as_secs() / EPOCH_SECS,
            content: view.content(),
        }
    }
}

/// Builds the whole screen's data in one pass.
///
/// The `with_detail` closure is the only place the 17 KiB aggregate is touched,
/// it copies rather than borrows, and it awaits nothing inside — which is the
/// contract [`history::with_detail`] documents and the reason the lock cannot
/// end up held across an SPI transfer.
#[inline(never)]
#[allow(
    clippy::large_stack_frames,
    reason = "the figure is the size of the generated async state machine, not \
    of a stack frame: it holds the `View` being filled in plus the mutex-lock \
    future for the duration of one `await`. The parts that really would sit on \
    a stack — the 632-byte `Snapshot` clone — are scoped out above."
)]
async fn build(alerts: u64) -> View {
    // Scoped so the ~600-byte `Snapshot` clone is gone before the `await`
    // below rather than riding the whole task future across it: two `bool`s and
    // an age are all the screen wants from it.
    let (connected, machine_age) = {
        let snapshot = metrics::snapshot();
        let now_uptime = clock::now_uptime();
        (
            snapshot.connected,
            snapshot
                .last_success
                .map(|at| now_uptime.as_secs().saturating_sub(at.as_secs())),
        )
    };
    let summary = history::summary();
    let now_unix = clock::now_unix();

    let mut view = View {
        connected,
        machine_age,
        now_unix,
        bars: coffee_core::label::signal_bars(crate::net::rssi_dbm()),
        // Only ever shown while a machine is in range; see [`View::alerts`].
        alerts: if connected { alerts } else { 0 },
        warming: summary.is_none(),
        today: summary.and_then(|s| s.today),
        gap_hours: summary.map_or(0, |s| s.gap_hours_today),
        observed_hours: summary.map_or(0, |s| s.observed_hours_today),
        this_week: summary.and_then(|s| s.this_week),
        streak: summary.map_or(0, |s| s.current_streak),
        since_descale: summary.and_then(|s| s.cups_since_care[DESCALE]),
        typical: [0; 7],
        weekday: now_unix.map(time::local_weekday_index),
        peak_hour: summary.and_then(|s| s.peak_hour),
        hours: [HourCell::Gap; 24],
        ticker: [None; TICKER_LEN],
    };

    history::with_detail(|history| {
        let detail = history.detail();
        // Typical week: the stored columns are sums over every week seen, so
        // the number a reader can compare against today is the average. Never
        // divides by zero, and a single week seen is its own average.
        let weeks = u32::from(detail.weeks_seen().max(1));
        for (day, slot) in view.typical.iter_mut().enumerate() {
            let sum: u32 = (0..24)
                .map(|hour| u32::from(detail.typical(day, hour)))
                .sum();
            *slot = (sum / weeks).min(u32::from(u16::MAX)) as u16;
        }

        // Today by hour, walking the *local* day's real UTC hour marks — the
        // same walk `Summary` does for its observed/gap counts, so the row and
        // the caption beside it can never disagree.
        if let Some(unix) = now_unix {
            let start = time::local_day_start(unix);
            for (index, cell) in view.hours.iter_mut().enumerate() {
                let at = start + index as i64 * SECS_PER_HOUR;
                if at > unix {
                    *cell = HourCell::Future;
                    continue;
                }
                let slot = time::heatmap_slot(at);
                let hour = time::utc(at).hour as usize;
                let day = slot.index as usize;
                *cell = match detail.heatmap_cell(day, hour, unix) {
                    Some(count) if !detail.is_gap(day, hour) => HourCell::Count(count),
                    _ => HourCell::Gap,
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

// -- the task ----------------------------------------------------------------

/// Draws the stats screen, forever.
///
/// Spawn once with a constructed [`Panel`]; it needs neither radio, waits for
/// nothing at start-up, and paints its first frame (an honest "warming up" one,
/// if that is all it has) before the network is up.
#[embassy_executor::task]
#[allow(
    clippy::large_stack_frames,
    reason = "an `embassy_executor::task` future lives in the task pool's \
    static allocation, not on a stack, and this one nests `build`'s and \
    `show`'s. See `show` for where the kilobytes actually come from."
)]
pub async fn run(mut panel: Panel) {
    let mut frame = BwFrame::with_rotation(Rotation::Rotate90);
    let mut published = metrics::published();
    let mut clock_steps = clock::receiver();
    if published.is_none() {
        // The screen still works — it just loses the publish debounce and
        // falls back to the redraw floor. Worth a line, not worth returning.
        warn!("display: no publish receiver left, falling back to the redraw floor");
    }

    let mut panel_state = PanelState::Fresh;
    let mut painted: Option<Stamp> = None;
    let mut fast_since_full = 0u32;
    let mut last_full = Instant::now();
    let mut last_draw = Instant::now();

    // The alert strip's two-poll hold: `seen` is the previous poll and `held`
    // is the intersection, i.e. exactly the bits that have survived both.
    let mut seen = 0u64;
    let mut held = 0u64;
    let mut next_poll = Instant::now();
    // Armed at zero so the first frame goes up immediately.
    let mut armed = Some(Instant::now());

    info!(
        "display: 480x280 B/W, redraw floor {} s",
        REDRAW_FLOOR.as_secs()
    );

    loop {
        let due = armed.unwrap_or(last_draw + REDRAW_FLOOR);
        let wake = due.min(next_poll);

        let publish = async {
            match published.as_mut() {
                Some(receiver) => {
                    receiver.changed().await;
                }
                None => core::future::pending().await,
            }
        };
        let step = async {
            match clock_steps.as_mut() {
                Some(receiver) => {
                    receiver.changed().await;
                }
                None => core::future::pending().await,
            }
        };

        match select3(publish, step, Timer::at(wake)).await {
            // Arming takes the *earlier* of the two deadlines, which is what
            // gives a publish its debounce for free: a second publish inside
            // the window asks for `now + 120 s`, which is always later than
            // what the first one asked for, so the window does not recede. A
            // morning rush is one update.
            Either3::First(()) => {
                arm(&mut armed, Instant::now() + PUBLISH_DEBOUNCE);
                continue;
            }
            // The clock changes the date, both day windows and every ticker
            // stamp at once, so it is worth its own short debounce.
            Either3::Second(()) => {
                debug!("display: clock stepped, redrawing shortly");
                arm(&mut armed, Instant::now() + CLOCK_DEBOUNCE);
                continue;
            }
            Either3::Third(()) => {}
        }

        let now = Instant::now();
        if now >= next_poll {
            next_poll = now + ALERT_POLL;
            let mask = badge_worthy(metrics::snapshot().alerts.unwrap_or(0));
            let stable = mask & seen;
            seen = mask;
            if stable != held {
                debug!("display: alert mask held at {=u64:#x}", stable);
                held = stable;
                arm(&mut armed, now + ALERT_DEBOUNCE);
            }
        }

        if now < due {
            continue;
        }
        armed = None;
        // Set before the stamp gate below, not after it: a redraw that turns
        // out to change nothing has still *been considered*, and re-arming the
        // floor from here is what keeps the loop from spinning on a deadline
        // that has already passed.
        last_draw = now;

        let view = build(held).await;
        let stamp = Stamp::of(&view, now);
        if painted == Some(stamp) {
            continue;
        }

        // Full on the first draw, then on the driver's hygiene schedule.
        let mode = if painted.is_none()
            || fast_since_full >= FULL_EVERY
            || now.saturating_duration_since(last_full) >= FULL_AFTER
        {
            RefreshMode::Full
        } else {
            RefreshMode::Fast
        };

        screen::draw(&mut frame, &view);
        // `show` may upgrade a Fast render to Full (a fresh panel has no diff
        // base) — the hygiene counters track what actually ran on the glass.
        let Some(ran) = show(&mut panel, &mut panel_state, &frame, mode).await else {
            continue;
        };

        painted = Some(stamp);
        match ran {
            RefreshMode::Full => {
                fast_since_full = 0;
                last_full = now;
            }
            _ => fast_since_full += 1,
        }
    }
}

/// Ask for a redraw no later than `at`.
///
/// Earliest-wins, and every path into the schedule goes through it: an alert
/// that comes up while a publish is waiting out its two minutes must not have
/// to wait for it, and a publish must never push an already-armed redraw
/// further out.
fn arm(armed: &mut Option<Instant>, at: Instant) {
    *armed = Some(armed.map_or(at, |already| already.min(at)));
}

/// Whether the panel's RAM banks can be trusted as a diff base.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PanelState {
    /// Never initialised, or the last attempt failed — needs `init_bw`, and
    /// the first refresh after it must be `Full` (init auto-fills both RAM
    /// banks with a fixed pattern, so there is nothing valid to diff against).
    Fresh,
    /// Initialised, awake, and both RAM banks hold what is on the glass.
    Ready,
}

/// Initialise the panel if needed and push `frame`.
///
/// Returns the refresh mode that actually ran, or `None` if the frame never
/// reached the glass. Every failure drops the panel back to
/// [`PanelState::Fresh`], so the next render re-runs the full init rather than
/// talking to a controller in an unknown state — which is also what makes a
/// panel that is plugged in halfway through a session start working on its own.
///
/// Two hardware facts shape this function, both learned on the panel (see
/// DISPLAY.md's as-built notes):
///
/// - `display_bw` writes the frame to *both* RAM banks before refreshing, so
///   with the DU waveform ([`RefreshMode::Fast`]) the diff it drives is empty —
///   a visual no-op. Fast frames therefore go through `display_partial` with a
///   full-screen window, the path that keeps `0x26` holding the previous frame.
/// - The panel is *not* deep-slept between renders: waking re-runs init, which
///   wipes the banks and would force every render back to a flashing `Full`.
///   The redraw floor refreshes the glass at least every 20 minutes, which is
///   the periodic-refresh hygiene the deep-sleep advice exists to protect.
///
/// Split out of [`run`] and `#[inline(never)]` for the reason every SPI helper
/// in this tree is: one esp-hal DMA transaction future is around a kilobyte, and
/// the whole point of `deny(large_stack_frames)` is that they do not all pile
/// into one frame.
#[inline(never)]
#[allow(
    clippy::large_stack_frames,
    reason = "one esp-hal DMA SPI transaction future is around a kilobyte on \
    its own, and a refresh nests several (both RAM banks, twice over, plus the \
    LUT upload). Async state machine, not a stack frame — which is exactly why \
    it is `#[inline(never)]` and not folded into `run`'s."
)]
async fn show(
    panel: &mut Panel,
    state: &mut PanelState,
    frame: &BwFrame,
    mode: RefreshMode,
) -> Option<RefreshMode> {
    let mut delay = Delay;

    let mode = match state {
        PanelState::Fresh => {
            if let Err(error) = panel.init_bw(&mut delay).await {
                warn!("display: panel init failed ({})", Debug2Format(&error));
                return None;
            }
            RefreshMode::Full
        }
        PanelState::Ready => mode,
    };

    let pushed = match mode {
        RefreshMode::Full => panel.display_bw(frame.buffer(), RefreshMode::Full).await,
        fast => {
            panel
                .display_partial(frame.buffer(), 0, 0, epd3in7::WIDTH, epd3in7::HEIGHT, fast)
                .await
        }
    };
    if let Err(error) = pushed {
        warn!("display: refresh failed ({})", Debug2Format(&error));
        *state = PanelState::Fresh;
        return None;
    }

    *state = PanelState::Ready;
    debug!("display: frame on the glass ({})", Debug2Format(&mode));
    Some(mode)
}
