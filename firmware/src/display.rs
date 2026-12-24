//! The e-paper stats display: what reaches the glass, and when.
//!
//! DISPLAY.md is the design; this module is that design with the numbers
//! filled in. It owns one task, which owns the panel, a 16.4 KiB [`BwFrame`]
//! and a 32.8 KiB [`Gray4Frame`] — one buffer per panel mode, because which of
//! the two a screen is drawn in is a property of the screen ([`mode_of`]) —
//! and it reads the rest of the firmware through these seams: [`crate::history`]'s two
//! statics, [`crate::metrics`]'s publish watch, [`crate::clock`]'s receiver,
//! and [`crate::net::rssi_dbm`] — plus, for the status screen,
//! [`crate::net::net_info`] and the accessors [`crate::config`],
//! [`crate::ota`], [`crate::storage`] and [`crate::status`] already expose to
//! `/metrics`, and, for the NFC screen,
//! [`crate::nfc::snapshot`]. The only thing it tells the rest of the
//! firmware is [`crate::nfc::set_foreground`].
//!
//! # One pass over the data, then no locks at all
//!
//! A screen is one plain `Copy` snapshot — [`View`] for the dashboard,
//! [`StatusView`] for the status screen, [`NfcView`] for the reader's,
//! [`BrewingView`] for a brew in progress — built in one call
//! ([`build_dashboard`], [`build_status`]; the last two need no builder at all,
//! because [`crate::nfc`] and [`crate::brew`] already publish records designed
//! to be copied whole). For the two that do: a ~200-byte
//! [`history::summary`] clone, one short
//! [`history::with_detail`] closure that copies out the seven typical-week
//! sums, the twenty-four hour cells and the ticker, plus a
//! [`metrics::snapshot`] and a clock read — and everything after that draws
//! from the copy. The 18 KiB `DETAIL` lock is therefore never held anywhere
//! near an SPI transfer, which is the one hard rule the read API has: a panel
//! refresh is two seconds of DMA and the history task must not wait on it.
//!
//! # What is up, and when it is drawn
//!
//! [`Director`] decides both. This task selects on the publish watch, the
//! reader watch, the setup watch, the brew watch, the care watch, the status
//! watch, the clock watch, the button queue and a timer, turns whichever fired
//! into an [`Input`], and draws when the [`Effects`] that come back say so.
//! `coffee_screens::director` documents the policy.
//!
//! A redraw that comes due still has to get past the [`Stamp`] gate: a 64-bit
//! projection of exactly the values that appear on the glass, plus a
//! [`REDRAW_FLOOR`]-wide epoch so the floor itself always counts as a change.
//! Equal stamps mean the refresh is skipped outright.
//!
//! # Two panel modes, one per screen
//!
//! Which of the panel's two modes a screen is drawn in is a property of the
//! screen and of nothing else ([`mode_of`]). The two the kitchen looks at for
//! hours — [`Screen::Dashboard`] and [`Screen::Status`] — are drawn in the
//! real four-level [`Mode::Gray4`], where the shadows, lips and hairlines
//! DISPLAY.md calls the furniture are actual greys instead of paper (see
//! `dashboard`'s "Where the greys go"). The four that have somebody standing in
//! front of them — a card, a setup hotspot, a pour, a machine that has taken
//! itself out of service — stay in [`Mode::Bw`], because 4-gray has exactly one
//! waveform and it is the flashing ~2.5 s one: no DU, no partial window, and
//! those two are what those screens are made of.
//!
//! The price of a switch is a full re-init (hardware reset plus the register
//! sequence, one to two seconds), which also wipes the controller's diff base
//! — so the first refresh after one is always [`RefreshMode::Full`]. That
//! costs nothing extra in practice: a mode change can only happen on a screen
//! change, and a screen change already forces `Full` on its own ("entering",
//! below).
//!
//! # When the glass is flashed
//!
//! On the black-and-white screens, waveform hygiene follows the driver's own
//! guidance: [`RefreshMode::Fast`] (DU, no flash) normally,
//! [`RefreshMode::Full`] on the first draw and then every [`FULL_EVERY`]
//! refreshes or [`FULL_AFTER`], whichever comes first. On the 4-gray ones
//! there is nothing to schedule — every render is the GC flash — so a 4-gray
//! render simply resets the counters below and the black-and-white screen that
//! comes after it starts from a clean slate it was going to get anyway.
//!
//! The two animated screens' repeat frames are the one exception, and they are
//! a different shape of refresh rather than a different waveform: a tick that
//! stays on the screen redraws the stage alone — [`brewing::stage`], which
//! [`care`] reuses constant for constant — through [`show_window`], and does
//! not count towards [`FULL_EVERY`] at all. Their own bound is
//! [`WINDOWS_PER_FULL`], which explains why the two are separate counters.
//!
//! # Why the panel stays awake between renders
//!
//! No [`Epd3in7::sleep`] between renders: an init runs on the first render, on
//! a mode change and after a driver error, not before every one.
//! [`RefreshMode::Fast`] renders go through `display_partial`
//! (see `panel::show`), which keeps the panel's two RAM banks
//! diffed from one render to the next — that is what makes DU work at all.
//! Deep sleep wipes those banks, so waking is a full hardware reset
//! plus the init sequence, and doing that before every render would force
//! every refresh back to a flashing [`RefreshMode::Full`] instead of the
//! quiet [`RefreshMode::Fast`] one. The driver's own hygiene note says not to
//! leave the panel powered and un-refreshed for long periods;
//! [`REDRAW_FLOOR`]'s twenty-minute ceiling is what stands in for deep sleep
//! here.
//!
//! # Failure is quiet
//!
//! Nothing here panics and nothing here is required for the firmware to work.
//! A board with no panel plugged in draws into a driver whose `BUSY` pin reads
//! low — see `bsp`'s pull-down, which exists because the driver's busy wait has
//! no timeout — and every driver error is logged and retried from a fresh init
//! on the next render rather than ending the task.
//!
//! [`View`]: coffee_screens::view::View
//! [`StatusView`]: coffee_screens::view::StatusView
//! [`history::summary`]: crate::history::summary
//! [`history::with_detail`]: crate::history::with_detail

use coffee_l10n::L10n;
use coffee_screens::director::{
    self, Attention, Director, Effects, Initial, Input, REDRAW_FLOOR, Sample, Screen, mode_of,
};
use coffee_screens::view::{
    BREWING_TITLE, Band, BrewingView, CARE_TITLE, CareView, NFC_TITLE, NfcView, ProvisioningView,
    SETUP_TITLE, STATUS_TITLE, SetupReason,
};
use coffee_screens::{brewing, care, dashboard, nfc, provisioning, status};
use defmt::{debug, info, warn};
use embassy_embedded_hal::shared_bus::asynch::spi::SpiDeviceWithConfig;
use embassy_futures::select::{Either4, Either6, select4, select6};
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_time::{Duration, Instant, Timer};
use epd3in7::{BwFrame, Epd3in7, Gray4Frame, Mode, PartialFrame, RefreshMode, Rotation};
use esp_hal::Async;
use esp_hal::gpio::{self, Output};
use esp_hal::spi::master::SpiDma;

use crate::{clock, config, metrics, net};

mod data;
mod panel;
mod qr;
mod schedule;

use data::{build_dashboard, build_status, care_kind, care_step, link};
use panel::{PanelState, Surface, show, show_window};
use schedule::Stamp;

/// The shared SPI2 bus, as `main` builds it.
///
/// Public because `main` owns the [`static_cell::StaticCell`] it lives in — the
/// bus outlives this task and will carry the PN532 alongside it (WIRING.md).
pub type Bus = embassy_sync::mutex::Mutex<NoopRawMutex, SpiDma<'static, Async>>;

/// The panel's slice of that bus: its own CS and its own `Config`, re-applied
/// per transaction so a second, differently-configured device can share the
/// pins without either knowing about the other.
pub type Device =
    SpiDeviceWithConfig<'static, NoopRawMutex, SpiDma<'static, Async>, Output<'static>>;

/// The e-paper driver as it is instantiated here.
pub type Panel = Epd3in7<Device, gpio::Input<'static>, Output<'static>, Output<'static>>;

// -- refresh policy ----------------------------------------------------------

/// The [`Stamp`] epoch's width. Equal to [`REDRAW_FLOOR`] so that the floor,
/// which exists to move the clock on the screen along, always fires as a stamp
/// change rather than something the gate skips.
const EPOCH_SECS: u64 = REDRAW_FLOOR.as_secs();

/// Fast refreshes between two flashing full ones (driver's hygiene note).
const FULL_EVERY: u32 = 5;

/// Longest a fast refresh may follow the last full one.
const FULL_AFTER: Duration = Duration::from_secs(60 * 60);

/// Windowed animation ticks between two full-screen refreshes.
///
/// The animated screens' own hygiene bound, and not
/// [`FULL_EVERY`] — a windowed tick does not touch that counter at all. The two
/// are answers to different questions:
///
/// - [`FULL_EVERY`] bounds ghosting on screens that hold the glass for hours. A
///   dashboard is entered once and then refreshed by a schedule with no end, so
///   the only thing that can ever clear it is a count of its own refreshes.
/// - This one bounds ghosting on a screen that lives for about a minute and is
///   bracketed by two flashing `Full`s it cannot avoid: entering it is a screen
///   change and so is leaving it, and the "entering" rule forces `Full` on
///   both. Everything in between is one small band of glass being redrawn at
///   1 Hz, which is exactly the pattern the driver's "roughly every 5 partials"
///   note is written about — but the note is about a panel that may never see a
///   full frame again, and here one is at most a minute away by construction.
///
/// Forty, i.e. about a minute of [`BREW_TICK`]s (the effective period is nearer
/// 1.5 s — a 1 s arm plus the DU refresh's ~0.5 s — so the real bound is a
/// minute of glass rather than of ticks). A normal brew never reaches it; what
/// does is the pathological one the tracker's own
/// [`MAX_BREW_SECS`](coffee_core::brew::MAX_BREW_SECS) and [`BREW_SCREEN_MAX`]
/// exist for, and those brews get a mid-pour flash rather than four minutes of
/// accumulating partials.
///
/// [`Screen::Care`] is the case the second bullet does not describe: it holds
/// the glass for as long as the descale does, so forty windows is not a
/// backstop there but the schedule itself — a flash every forty [`CARE_TICK`]s,
/// i.e. about every two minutes of a forty-minute descale. The bound is the
/// same one; what is different is that this screen reaches it, twenty times
/// over, where a brew never does.
const WINDOWS_PER_FULL: u32 = 40;

/// Tells the card reader whether its screen is up, for its poll pacing. Called
/// at every screen change.
fn announce(screen: Screen) {
    crate::nfc::set_foreground(screen == Screen::Nfc);
}

/// The machine's raw alert mask, zero while it has reported none.
///
/// Its own `#[inline(never)]` function so the snapshot clone never lands in the
/// task's frame.
#[inline(never)]
fn alerts() -> u64 {
    metrics::snapshot().alerts.unwrap_or(0)
}

/// Why the setup screen is up, in the screen's vocabulary.
const fn setup_reason(reason: net::Provisioning) -> SetupReason {
    match reason {
        net::Provisioning::NoCredentials => SetupReason::NoCredentials,
        net::Provisioning::Unreachable => SetupReason::Unreachable,
    }
}

/// Logs what an input changed.
fn trace(effects: &Effects, director: &Director) {
    if let Some(status) = effects.status {
        debug!("display: status -> {}, redrawing shortly", status);
    }
    if let Some(held) = effects.held {
        debug!("display: alert mask held at {=u64:#x}", held);
    }
    if effects.network {
        debug!("display: network changed, redrawing status shortly");
    }
    if let Some(cause) = effects.selected {
        let screen = director.screen().name();
        if cause.unasked() {
            info!("display: {=str} {=str}", cause.label(), screen);
        } else {
            debug!("display: {=str} {=str}", cause.label(), screen);
        }
    }
}

// -- the task ----------------------------------------------------------------

/// Draws whichever screen is selected, forever.
///
/// Spawn once with a constructed [`Panel`]; it needs neither radio, waits for
/// nothing at start-up, and paints its first frame — the hour-zero one, if that
/// is all it has — before the network is up. The BOOT presses it reacts
/// to come from [`crate::button`], which may or may not have been spawned — a
/// board with no button task simply never leaves [`Screen::Dashboard`].
#[embassy_executor::task]
pub async fn run(mut panel: Panel) {
    let mut frame = BwFrame::with_rotation(Rotation::Rotate90);
    // The 4-gray buffer for the two screens `mode_of` sends there: 280 / 4 = 70
    // bytes per native row over 480 rows, so 32.8 KiB beside the `BwFrame`'s
    // 16.4 and the stage's 10.3 — ~60 KiB of the 160 KiB heap (`bsp::init`'s
    // two `heap_allocator!` calls), held for the life of the task.
    //
    // The same rotation as the `BwFrame` above so that a screen composes
    // identically whichever it is drawn into (every screen draw is generic over the frame;
    // see `coffee_screens`). Allocated here, at task start, for the reason the
    // `BwFrame` and the stage are: this is the least fragmented the heap will
    // ever be, and a failure to find 32 KiB two hours in would take the
    // dashboard away rather than a screen nobody was looking at.
    let mut gray = Gray4Frame::with_rotation(Rotation::Rotate90);
    // The brewing screen's animated band, as its own small buffer: 176 / 8 =
    // 22 bytes per native row over 480 rows, so 10 560 bytes beside the frame's
    // 16.4 KiB, against a 160 KiB heap (`bsp::init`'s two `heap_allocator!` calls).
    // Taken once here rather than per brew, and here rather than anywhere
    // later, for the reason the `BwFrame` above is: this is the least
    // fragmented the heap will ever be, and the moment somebody is standing at
    // the machine watching coffee pour is the worst possible time to discover
    // otherwise.
    //
    // `expect` on exactly the same bargain as `L10n::new` below. The four
    // arguments are compile-time constants; `new_landscape` refuses a window
    // that is empty, out of bounds, or whose `y` and `h` are not multiples of 8
    // (the byte-granular RAM addressing this rotation maps `y` onto), and
    // `brewing`'s own docs pin all three properties to those consts. A failure
    // here is an edit to `brewing`'s geometry that the next build would carry
    // into a screen that silently stopped animating instead.
    let mut stage = PartialFrame::new_landscape(
        brewing::STAGE_X,
        brewing::STAGE_Y,
        brewing::STAGE_W,
        brewing::STAGE_H,
    )
    .expect("display: the brewing stage is not a byte-aligned, in-bounds window");
    // Every date, clock, age and counter on the glass comes out of this, and
    // it is built exactly once: construction parses the baked en-GB patterns,
    // formatting through it allocates nothing.
    //
    // `expect` rather than a degraded mode: the only way this fails is an
    // image whose `coffee-l10n/data` does not carry the locale the code asks
    // for, which every host test run checks. A screen that silently drew no
    // dates would be the worse outcome.
    let l10n = L10n::new().expect("display: coffee-l10n has no en-GB data in this image");
    let mut published = metrics::published();
    let mut clock_steps = clock::receiver();
    // Held for the whole task rather than taken per render: a `Watch` receiver
    // is a cursor, and `crate::status`'s slot count is what decides whether
    // there is one to be had at all.
    //
    // Both halves of this one are used, unlike the reader's: the status screen
    // renders from `try_get` at draw time, and the schedule waits on
    // `changed()` below, which is what puts the panel on the same signal the
    // status LED is on.
    let mut system = crate::status::receiver();
    // The reader's wake half. Its content half is `crate::nfc::snapshot`,
    // which is a non-blocking read taken at render time — so this receiver is
    // only ever asked "has anything changed", never "what is it".
    let mut scans = crate::nfc::receiver();
    // The setup access point's wake half, held for the whole task rather than
    // taken per pass: the wait below is one arm of a `select` that is rebuilt
    // on every iteration, and a receiver acquired there would take and release
    // one of `net`'s counted slots each time round.
    let mut setups = net::provisioning_receiver();
    // The brew watch's wake half, and — unlike the reader's — also its content
    // half: `crate::brew` publishes a `Brew` small enough to keep, so the value
    // that woke this task is the value the next render draws, and there is no
    // second read that could disagree with it.
    let mut brews = crate::brew::receiver();
    // The care watch, on exactly the terms the brew one above is held: it is
    // both the wake and the content, because `crate::care` publishes a
    // `Programme` small enough to keep.
    let mut cares = crate::care::receiver();
    let presses = crate::button::presses();
    if published.is_none() {
        // The screen still works — it just loses the publish debounce and
        // falls back to the redraw floor. Worth a line, not worth returning.
        warn!("display: no publish receiver left, falling back to the redraw floor");
    }
    if system.is_none() {
        // Same bargain, but it costs the schedule as well as the row: the
        // status screen's state row degrades to "unknown", and a blocking alert
        // or a link coming and going falls back to the alert poll and the redraw
        // floor, up to forty seconds rather than `STATUS_DEBOUNCE`'s three.
        // Everything else on the glass is unaffected.
        warn!("display: no status receiver left, alerts fall back to the poll and the floor");
    }
    if scans.is_none() {
        // And again: the NFC screen still draws whatever `nfc::snapshot` says,
        // it just does not wake for a scan and has to wait for the next redraw
        // the schedule was going to do anyway.
        warn!("display: no reader receiver left, scans will not wake a redraw");
    }
    if setups.is_none() {
        // This one costs more than the others do: nothing else on this task
        // ever learns that the access point came up, so the setup screen would
        // not appear at all. `net::PROVISIONING_SLOTS` is counted so that it
        // cannot happen; the line is here to be believed if it ever does.
        warn!("display: no provisioning receiver left, the setup screen will never be shown");
    }
    if brews.is_none() {
        // Costs the same as the setup one does: nothing else on this task
        // learns that a brew started, so the brewing screen never appears. The
        // dashboard still counts the coffee afterwards, through the ordinary
        // publish path — this only loses the thirty seconds it was poured in.
        warn!("display: no brew receiver left, the brewing screen will never be shown");
    }
    if cares.is_none() {
        // And the same again for the care screen. The programme still runs and
        // the machine still counts it; what is lost is the sign saying so.
        warn!("display: no care receiver left, the care screen will never be shown");
    }

    let mut panel_state = PanelState::Fresh;
    let mut painted: Option<Stamp> = None;
    let mut fast_since_full = 0u32;
    // Consecutive windowed pushes since the glass last saw a whole frame. Its
    // own counter beside `fast_since_full` rather than a share of it — see
    // `WINDOWS_PER_FULL` for why the two bounds are different bounds — and
    // reset by any full-screen refresh, whichever screen paid for it.
    let mut windows_since_full = 0u32;
    let mut last_full = Instant::now();

    // Read once here rather than only awaited below: the no-credentials path
    // sets `provisioning` inside `net::start`, long before this task is
    // spawned. The status is seeded so that whatever the radios have published
    // by now is not reported as a change on the first pass.
    let mut director = Director::new(
        Initial {
            provisioning: net::provisioning().map(setup_reason),
            brew: crate::brew::snapshot(),
            programme: crate::care::snapshot(),
            attention: Attention::of(&crate::nfc::snapshot()),
            network: data::network(),
            status: system.as_mut().and_then(|receiver| receiver.try_get()),
        },
        clock::now_uptime(),
    );
    announce(director.screen());

    info!(
        "display: 480x280, 4-gray dashboard and status, B/W elsewhere, redraw floor {} s",
        REDRAW_FLOOR.as_secs()
    );

    loop {
        let wake = Instant::from_millis(director.wake_at().as_millis());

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
        let scan = async {
            match scans.as_mut() {
                Some(receiver) => {
                    receiver.changed().await;
                }
                None => core::future::pending().await,
            }
        };
        // Provisioning's wake, which resolves once and then never again —
        // hence the guard, which turns an already-fired watch into a `pending`
        // rather than into a re-wake on every pass. `get` rather than
        // `changed` because the no-credentials path enters provisioning inside
        // `net::start`, before this task is ever polled.
        let setup = async {
            match (director.provisioning(), setups.as_mut()) {
                (None, Some(receiver)) => receiver.get().await,
                _ => core::future::pending().await,
            }
        };
        // The brew watch. Unlike the three above it, what this arm carries is
        // used and not just noticed: the published `Brew` is the whole of the
        // brewing screen's view model.
        let brewed = async {
            match brews.as_mut() {
                Some(receiver) => receiver.changed().await,
                None => core::future::pending().await,
            }
        };
        // The care watch, and the brew arm's twin: what it carries is the whole
        // of the care screen's view model.
        let cared = async {
            match cares.as_mut() {
                Some(receiver) => receiver.changed().await,
                None => core::future::pending().await,
            }
        };
        // The status watch: the level the LED renders, and the reason this arm
        // exists at all. `changed()` here and `try_get` at draw time are the two
        // halves of one receiver — see `system` above.
        let state = async {
            match system.as_mut() {
                Some(receiver) => receiver.changed().await,
                None => core::future::pending().await,
            }
        };
        // Six watches on one arm, which is where `embassy_futures` does stop —
        // a seventh would have to nest a `select` inside this one. The grouping
        // is a statement of meaning: every one of these says "something upstream
        // moved". The other three arms of the outer select — the clock, the
        // button and the deadline — are a different sentence.
        let upstream = async {
            match select6(publish, scan, setup, brewed, cared, state).await {
                Either6::First(()) => Input::Publish,
                // Non-blocking, and never a wait on the reader task; see
                // `crate::nfc`'s module docs.
                Either6::Second(()) => Input::Scan(Attention::of(&crate::nfc::snapshot())),
                Either6::Third(reason) => Input::Provisioning(setup_reason(reason)),
                Either6::Fourth(update) => Input::Brew(update),
                Either6::Fifth(update) => Input::Care(update),
                Either6::Sixth(status) => Input::Status {
                    status,
                    alerts: alerts(),
                },
            }
        };

        let woke = select4(upstream, step, presses.receive(), Timer::at(wake)).await;
        let now = Instant::now();
        let input = match woke {
            Either4::First(input) => input,
            Either4::Second(()) => {
                debug!("display: clock stepped, redrawing shortly");
                Input::Clock
            }
            // A press, plus whatever else has queued up behind it while the
            // last refresh was on the wire.
            Either4::Third(()) => {
                let mut presses_seen = 1;
                while presses.try_receive().is_ok() {
                    presses_seen += 1;
                }
                Input::Button {
                    presses: presses_seen,
                }
            }
            Either4::Fourth(()) => {
                Input::Deadline(director.poll_due(clock::uptime(now)).then(|| Sample {
                    alerts: alerts(),
                    network: data::network(),
                }))
            }
        };

        let effects = director.on(input, clock::uptime(now));
        trace(&effects, &director);
        if effects.selected.is_some() {
            announce(director.screen());
        }
        if !effects.draw {
            continue;
        }
        let screen = director.screen();

        // One arm per screen, each of them build, gate and draw, rather than
        // one `enum` of views: the dashboard and status views differ by 250
        // bytes and a union would carry the larger one through every render of
        // the smaller, and neither of them crosses an `await` this way.
        let (connected, machine_age, machine, machine_total) = link();
        // The three values only the firmware can answer, for whichever
        // `Band::of` call below this render's screen makes — hoisted once
        // rather than repeated at each of the five call sites, since only one
        // of them ever runs.
        let band_now_unix = clock::now_unix();
        let band_bars = coffee_core::label::signal_bars(net::rssi_dbm());
        let band_sim = cfg!(feature = "sim");
        let stamp = match screen {
            Screen::Dashboard => {
                let view = build_dashboard(
                    Band::of(
                        None,
                        connected,
                        machine_age,
                        band_now_unix,
                        band_bars,
                        band_sim,
                    ),
                    director.held(),
                    machine_total,
                )
                .await;
                let stamp = Stamp::new(Screen::Dashboard, view.content(), now);
                if painted == Some(stamp) {
                    continue;
                }
                // Into the 4-gray buffer: the screen is generic over the
                // frame, so the mode is chosen here and nowhere in
                // `coffee_screens`.
                dashboard::draw(&mut gray, &l10n, &view);
                stamp
            }
            Screen::Status => {
                // The status read is non-blocking, and `None` only before
                // `main`'s very first `set` — which the screen prints honestly
                // rather than guessing a state.
                let view = build_status(
                    Band::of(
                        Some(STATUS_TITLE),
                        connected,
                        machine_age,
                        band_now_unix,
                        band_bars,
                        band_sim,
                    ),
                    system.as_mut().and_then(|receiver| receiver.try_get()),
                    machine,
                    machine_age,
                )
                .await;
                let stamp = Stamp::new(Screen::Status, view.content(), now);
                if painted == Some(stamp) {
                    continue;
                }
                status::draw(&mut gray, &l10n, &view);
                stamp
            }
            // No `build_` step and nothing awaited: `crate::nfc` publishes a
            // record designed to be copied, so composing the view is the copy.
            Screen::Nfc => {
                let view = NfcView {
                    band: Band::of(
                        Some(NFC_TITLE),
                        connected,
                        machine_age,
                        band_now_unix,
                        band_bars,
                        band_sim,
                    ),
                    reader: crate::nfc::snapshot(),
                    now: clock::uptime(now),
                };
                let stamp = Stamp::new(Screen::Nfc, view.content(), now);
                if painted == Some(stamp) {
                    continue;
                }
                nfc::draw(&mut frame, &l10n, &view);
                stamp
            }
            Screen::Provisioning => {
                // Only `home` and the wake arm above select this screen, and
                // both hold a reason; the fall-back exists so that the match
                // is total rather than because it can be reached.
                let Some(reason) = director.provisioning() else {
                    director.go_home();
                    announce(director.screen());
                    continue;
                };
                let view = ProvisioningView {
                    band: Band::of(
                        Some(SETUP_TITLE),
                        connected,
                        machine_age,
                        band_now_unix,
                        band_bars,
                        band_sim,
                    ),
                    reason,
                    ssid: config::wifi_ssid(),
                    ap_ssid: net::ap_ssid(),
                    hostname: config::hostname(),
                    ap_passphrase: net::AP_PASSPHRASE,
                    ap_address: net::AP_ADDRESS,
                };
                let stamp = Stamp::new(Screen::Provisioning, view.content(), now);
                if painted == Some(stamp) {
                    continue;
                }
                // The codes are memoised in `qr`, which is where the statics
                // live: composing them is a once-per-boot encode, and the
                // screen is only ever handed the result.
                provisioning::draw(&mut frame, &l10n, &view, qr::codes(view.ap_ssid.as_str()));
                stamp
            }
            // Like the NFC screen, no `build_` step and nothing awaited: the
            // brew watch already publishes the whole view model.
            //
            // The one screen with two ways onto the glass. A repeat frame —
            // this screen was already up, the panel has a diff base to work
            // from, and the window budget is not spent — is drawn into
            // `stage` and pushed as a partial window, which is 10.3 KiB of SPI
            // over one band of glass instead of 16.4 KiB over all of it, and
            // which is what makes a 1 Hz animation affordable at all. Nothing
            // outside that band can have moved: `brewing`'s layout puts every
            // animated thing inside the stage, and `BrewingView::content`
            // leaves the band out of the gate so that the gate
            // cannot promise a change the window is unable to deliver.
            //
            // Every other case falls through to the full-screen path below:
            // entering the screen (no diff base for this composition), a
            // panel that is not `Ready`, a windowed push that failed, and the
            // `WINDOWS_PER_FULL`-th tick. That path resets the window budget,
            // and — through `WINDOWS_PER_FULL` in the mode decision — the last
            // of those cases is a flashing `Full` rather than a quiet one.
            Screen::Brewing => {
                let view = BrewingView {
                    band: Band::of(
                        Some(BREWING_TITLE),
                        connected,
                        machine_age,
                        band_now_unix,
                        band_bars,
                        band_sim,
                    ),
                    brew: director.brew(),
                    now: clock::uptime(now),
                };
                let stamp = Stamp::new(Screen::Brewing, view.content(), now);
                if painted == Some(stamp) {
                    continue;
                }
                if painted.is_some_and(|painted| painted.screen == Screen::Brewing)
                    && panel_state == PanelState::Ready(Mode::Bw)
                    && windows_since_full < WINDOWS_PER_FULL
                {
                    brewing::draw_window(&mut stage, &view);
                    if show_window(&mut panel, &mut panel_state, &stage)
                        .await
                        .is_some()
                    {
                        windows_since_full += 1;
                        painted = Some(stamp);
                        // Without touching `fast_since_full` or
                        // `last_full`: a windowed tick is not one of the
                        // refreshes those two bound. See `WINDOWS_PER_FULL`.
                        continue;
                    }
                }
                brewing::draw(&mut frame, &l10n, &view);
                stamp
            }
            // The brewing arm's twin, window and all: `care` reuses that
            // screen's stage rectangle constant for constant, which is what
            // lets both screens animate through the one `PartialFrame` this
            // task allocates. Everything said above about the two ways onto the
            // glass holds here unchanged — `CareView::content` leaves the band
            // out of the gate for the same reason `BrewingView::content` does.
            Screen::Care => {
                // Both are `Some` for anything but `Programme::Idle`, and the
                // arm above gives the glass back on that; the fall-back is here
                // to keep the match total rather than because it can be
                // reached.
                let programme = director.programme();
                let (Some(kind), Some(step)) = (programme.kind(), programme.step()) else {
                    director.go_home();
                    announce(director.screen());
                    continue;
                };
                let elapsed = coffee_core::care::elapsed_secs(&programme, clock::uptime(now));
                let view = CareView {
                    band: Band::of(
                        Some(CARE_TITLE),
                        connected,
                        machine_age,
                        band_now_unix,
                        band_bars,
                        band_sim,
                    ),
                    kind: care_kind(kind),
                    step: care_step(step),
                    elapsed_secs: elapsed,
                    eta_secs: coffee_core::care::eta_secs(kind, step, elapsed),
                    beat: director.care_beat(clock::uptime(now)),
                };
                let stamp = Stamp::new(Screen::Care, view.content(), now);
                if painted == Some(stamp) {
                    continue;
                }
                if painted.is_some_and(|painted| painted.screen == Screen::Care)
                    && panel_state == PanelState::Ready(Mode::Bw)
                    && windows_since_full < WINDOWS_PER_FULL
                {
                    care::draw_window(&mut stage, &view);
                    if show_window(&mut panel, &mut panel_state, &stage)
                        .await
                        .is_some()
                    {
                        windows_since_full += 1;
                        painted = Some(stamp);
                        continue;
                    }
                }
                care::draw(&mut frame, &l10n, &view);
                stamp
            }
        };

        // Which buffer the arm above drew into, and so which mode the panel has
        // to be in to receive it. Read back from `mode_of` rather than carried
        // out of the match, because it is a function of the screen alone and
        // every arm has finished with its frame by the time it yields a stamp.
        let surface = match mode_of(screen) {
            director::Mode::Bw => Surface::Bw(&frame),
            director::Mode::Gray4 => Surface::Gray4(&gray),
        };

        // Full on the first draw, on entering a screen, and then on the
        // driver's hygiene schedule. "Entering" is the esp32-epaper rule and it
        // is not optional: DU drives only the pixels where the panel's two RAM
        // banks differ, so a Fast refresh between two unrelated compositions
        // leaves the outgoing screen ghosting under the incoming one wherever
        // they happen to agree.
        let entering = painted.is_none_or(|painted| painted.screen != stamp.screen);
        let refresh = match surface {
            // Nothing to decide: 4-gray has one waveform and it is the GC
            // flash, which `display_gray4` runs whatever it is handed; `show`
            // reports the same back.
            Surface::Gray4(_) => RefreshMode::Full,
            Surface::Bw(_) => {
                if entering
                    || windows_since_full >= WINDOWS_PER_FULL
                    || fast_since_full >= FULL_EVERY
                    || now.saturating_duration_since(last_full) >= FULL_AFTER
                {
                    RefreshMode::Full
                } else {
                    RefreshMode::Fast
                }
            }
        };

        // `show` may upgrade a Fast render to Full (a fresh panel, or one in
        // the other mode, has no diff base) — the hygiene counters track what
        // actually ran on the glass.
        let Some(ran) = show(&mut panel, &mut panel_state, surface, refresh).await else {
            continue;
        };

        painted = Some(stamp);
        // A whole frame has been on the wire, whichever waveform carried it, so
        // the animation's budget starts again from here.
        windows_since_full = 0;
        match ran {
            // Every 4-gray render lands here, and that is the whole of the
            // hygiene bookkeeping the two gray screens need: `fast_since_full`
            // and `last_full` bound DU ghosting, which is a black-and-white
            // concept, and a flash has just cleared the glass anyway. The B/W
            // screen that follows one therefore starts from zero — and would
            // have got a `Full` regardless, because arriving on it is both a
            // screen change and a mode change.
            RefreshMode::Full => {
                fast_since_full = 0;
                last_full = now;
            }
            _ => fast_since_full += 1,
        }
    }
}
