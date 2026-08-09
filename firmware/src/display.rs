//! The e-paper stats display: what reaches the glass, and when.
//!
//! DISPLAY.md is the design; this module is that design with the numbers
//! filled in. It owns one task, which owns the panel and a single 16.8 KiB
//! [`BwFrame`], and it reads the rest of the firmware through the seams
//! docs/archive/STATS.md already reserved for it: [`crate::history`]'s two
//! statics, [`crate::metrics`]'s publish watch, [`crate::clock`]'s receiver,
//! and [`crate::net::rssi_dbm`] — plus, for the status screen, the accessors
//! [`crate::config`], [`crate::ota`], [`crate::storage`] and [`crate::status`]
//! already expose to `/metrics`, and, for the NFC screen,
//! [`crate::nfc::snapshot`]. It writes nothing anywhere except [`SCREENS`],
//! which says which screen is up and is read by exactly one consumer for
//! exactly one purpose (see below).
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
//! [`history::with_detail`] closure that *copies out* the seven typical-week
//! sums, the twenty-four hour cells and the ticker, plus a
//! [`metrics::snapshot`] and a clock read — and everything after that draws
//! from the copy. The 17 KiB `DETAIL` lock is therefore never held anywhere
//! near an SPI transfer, which is the one hard rule the read API has: a panel
//! refresh is two seconds of DMA and the history task must not wait on it.
//!
//! # Screens, and the one button
//!
//! [`Screen`] is which of them is up, and it is very nearly display-task-local
//! state: the one thing published outward is [`screens`], a read-only
//! announcement [`crate::nfc`] paces its RF duty cycle from and can do nothing
//! else with. [`crate::button`] turns a BOOT press into a queued event and has
//! no opinion beyond that; the task drains the queue when it wakes and folds
//! however many presses it finds into that many [`Screen::next`] advances and
//! *one* redraw — pressing three times is one refresh, not three.
//!
//! A card presented to the reader also selects [`Screen::Nfc`], on exactly the
//! terms a press does — same arming, same [`AUTO_RETURN`] — because somebody
//! holding a card at the board is asking the same question a press asks. Only
//! a *card* does that: the reader publishes on its own failures and retries too
//! (see the scan arm in [`run`]), and those arm a redraw without touching which
//! screen is up.
//!
//! # The two screens that take the glass without being asked
//!
//! [`Screen::Provisioning`] is one and [`Screen::Brewing`] is the other, and
//! they are the reason the cycle is not the whole story. Both appear because
//! the *board* decided something was worth looking at, and both are outside
//! [`Screen::next`] — nothing in the cycle leads to either.
//!
//! They differ in how they end. Provisioning never does: a board asking to be
//! given a network keeps asking, so [`home`] moves with it. A brew ends by
//! itself, so the brewing screen carries its own two deadlines
//! ([`BREW_DONE_BEAT`] once the coffee is in the cup, [`BREW_SCREEN_MAX`] as
//! the backstop for a brew that never admits to finishing) and hands the glass
//! back to [`home`] on its own. Provisioning outranks it: a board that cannot
//! join a network has a problem somebody must fix, and a coffee being poured
//! does not.
//!
//! A brew the reader navigates away from — a BOOT press, a card at the reader —
//! is *dismissed*: that brew never takes the glass again, and only the next one
//! may. Otherwise pressing BOOT during a pour would be a button that undoes
//! itself a second later.
//!
//! A switch is the one thing that always reaches the glass: [`Stamp`] carries
//! the screen, so identical content on a different screen is still a change,
//! and the refresh that follows is forced to [`RefreshMode::Full`] (the
//! esp32-epaper "entering" rule — a DU diff between two unrelated screens is
//! what leaves the previous one ghosting under the new one). Everything else
//! about the schedule below is unchanged by which screen is up.
//!
//! [`AUTO_RETURN`] then brings any other screen back to
//! [`Screen::Dashboard`] on its own.
//!
//! # When the glass is refreshed
//!
//! Seven inputs, one deadline. The task selects on the publish watch, the
//! reader watch, the setup watch, the brew watch, the clock watch, the button
//! queue and a timer — the first four share an arm, for the reason [`run`]
//! gives there — and every path ends in *arming* a redraw rather than
//! performing one:
//!
//! - a publish arms one [`PUBLISH_DEBOUNCE`] out, and further publishes inside
//!   that window do not re-arm it — a morning rush is one update;
//! - a brew arms one immediately and, while [`Screen::Brewing`] is up, keeps
//!   arming one every [`BREW_TICK`] — the only animated screen on this panel,
//!   and the only place the schedule is a frame rate rather than a debounce;
//! - a change in [`crate::nfc`]'s published state arms one [`SCAN_DEBOUNCE`]
//!   out, which covers a card, a reader that failed to start and a reader that
//!   stopped answering alike;
//! - the alert mask is polled every [`ALERT_POLL`] and a change that survives
//!   two consecutive polls arms one [`ALERT_DEBOUNCE`] out, which is what gets
//!   "fill water" in front of a person at the machine without letting the
//!   dongle's documented-noisy first seconds flicker the strip;
//! - a clock step arms one immediately, because the date, every ticker stamp
//!   and both day windows appear at once when it lands;
//! - a BOOT press arms one for *now*, because the reader is standing there
//!   with their finger on the button;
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
//! [`Screen::Brewing`]'s repeat frames are the one exception, and they are a
//! different *shape* of refresh rather than a different waveform: a tick that
//! stays on the screen redraws [`brewing::stage`] alone, through
//! [`show_window`], and does not count towards [`FULL_EVERY`] at all. Its own
//! bound is [`WINDOWS_PER_FULL`], which explains why the two are separate
//! counters.
//!
//! # Why the panel stays awake between renders
//!
//! No [`Epd3in7::sleep`] between renders: [`init_bw`](Epd3in7::init_bw) only
//! ever runs once, on the first render or after a driver error, not before
//! every one. [`RefreshMode::Fast`] renders go through `display_partial`
//! (see [`run`]'s doc comment), which keeps the panel's two RAM banks
//! honestly diffed from one render to the next — that is what makes DU work
//! at all. Deep sleep wipes those banks, so waking is a full hardware reset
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
//! A panel that is not plugged in (which is the state this code ships in) draws
//! into a driver whose `BUSY` pin reads low — see `main`'s pull-down, which
//! exists because the driver's busy wait deliberately has no timeout — and
//! every driver error is logged and retried from a fresh `init_bw` on the next
//! render rather than ending the task.

use core::net::Ipv4Addr;

use coffee_core::brew::Brew;
use coffee_core::clock::Uptime;
use coffee_core::history::{TICKER_LEN, TickerEntry, WeekdayStat};
use coffee_core::snapshot::MachineId;
use coffee_core::time::{self, SECS_PER_HOUR};
use coffee_l10n::L10n;
use defmt::{Debug2Format, debug, info, warn};
use embassy_embedded_hal::shared_bus::asynch::spi::SpiDeviceWithConfig;
use embassy_futures::select::{Either4, select4};
use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, NoopRawMutex};
use embassy_sync::watch::{self, Watch};
use embassy_time::{Delay, Duration, Instant, Timer};
use epd3in7::{BwFrame, Epd3in7, PartialFrame, RefreshMode, Rotation};
use esp_hal::Async;
use esp_hal::gpio::{Input, Output};
use esp_hal::spi::master::SpiDmaBus;
use jura_protocol::status::{AlertKind, alert_ef562};

use crate::status::SystemStatus;
use crate::{BUILD_ID, VERSION, clock, config, history, metrics, net, ota, storage};

mod band;
mod brewing;
mod nfc;
mod provisioning;
mod qr;
mod screen;
mod status;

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
/// not re-arm it, so a burst coalesces into one update. The board is
/// mains-powered and a Fast/DU refresh is cheap, so this is kept short: the
/// dashboard reacts within seconds of a counter publish rather than sitting
/// on one for minutes.
const PUBLISH_DEBOUNCE: Duration = Duration::from_secs(5);

/// How often the alert mask is sampled. This also doubles as the display
/// task's idle wake period — the wake deadline is `due.min(next_poll)` — so
/// the task now wakes every 5 s for a cheap snapshot compare. The
/// two-consecutive-polls alert hold (see [`ALERT_DEBOUNCE`]) costs about
/// twice this, which is the point: "fill water" should reach the glass while
/// the person is still standing at the machine.
const ALERT_POLL: Duration = Duration::from_secs(5);

/// How far out a *held* alert change arms a redraw — short, because the reader
/// of an alert is standing at the machine.
const ALERT_DEBOUNCE: Duration = Duration::from_secs(5);

/// How far out the arrival of a clock (or a step) arms a redraw. Not zero: the
/// history task is re-anchoring on the same signal, and letting it republish
/// first means one redraw instead of two.
const CLOCK_DEBOUNCE: Duration = Duration::from_secs(3);

/// How far out a change in [`crate::nfc`]'s published state arms a redraw.
///
/// Short, and for the same reason [`ALERT_DEBOUNCE`] is: whoever is looking at
/// a card screen is standing at the board with a card in their hand. Not zero
/// like a BOOT press, because unlike a press a reader-state change can also be
/// the reader talking to itself — a bring-up that failed, a poll that errored,
/// a backoff that expired — and none of those has anybody waiting on it.
const SCAN_DEBOUNCE: Duration = Duration::from_secs(1);

/// Longest the glass may go without a redraw. Bounds how stale the "updated
/// HH:MM" stamp and the ages next to it can be.
const REDRAW_FLOOR: Duration = Duration::from_secs(20 * 60);

/// The [`Stamp`] epoch's width. Equal to [`REDRAW_FLOOR`] on purpose: the
/// floor's whole job is to move the clock on the screen along, so the floor
/// firing must always be a stamp change rather than something the gate skips.
const EPOCH_SECS: u64 = REDRAW_FLOOR.as_secs();

/// How long a non-dashboard screen stays up with nobody pressing anything.
///
/// Two minutes. The dashboard is what this panel is *for* — it is what the
/// kitchen sees all day — and every other screen is something somebody walked
/// over to check. A status check should therefore not need undoing: the reader
/// presses BOOT, reads the address or the build id, walks away, and the glass
/// is back to brews before they have finished their coffee. Long enough to read
/// twenty rows twice without the screen moving under you, short enough that
/// nobody comes back to a board that "is showing the wrong thing".
///
/// Any press restarts it, so holding a screen means pressing the whole way
/// round the cycle rather than waiting.
const AUTO_RETURN: Duration = Duration::from_secs(120);

/// How long [`Screen::Brewing`] lingers after the coffee is in the cup.
///
/// Six seconds: long enough to read "enjoy" and the time the brew took while
/// picking the cup up, short enough that nobody is still watching a finished
/// brew when they walk away. Deliberately shorter than
/// [`coffee_core::brew::DONE_LINGER_SECS`], which is the *tracker's* linger and
/// is sized against the machine's own `coffee_ready` bit — this one is sized
/// against a person.
const BREW_DONE_BEAT: Duration = Duration::from_secs(6);

/// Longest [`Screen::Brewing`] may hold the glass, whatever the tracker says.
///
/// Four minutes, against a tracker that already gives up on a wedged brew after
/// [`coffee_core::brew::MAX_BREW_SECS`] (three). It is therefore not the normal
/// way this screen ends and is not meant to be: it is the backstop for the one
/// case the tracker cannot cover, a link that drops mid-brew so that no further
/// sample — not even the idle one — ever arrives to say the pour is over.
const BREW_SCREEN_MAX: Duration = Duration::from_secs(240);

/// The brewing screen's frame period.
///
/// One second, which is also the session's poll cadence, so the animation and
/// the data behind it move at the same rate and no frame is drawn from a
/// sample the previous one already showed.
const BREW_TICK: Duration = Duration::from_secs(1);

/// Ticks in one cycle of the brewing screen's indeterminate animation.
///
/// Four. It is in the [`Stamp`] through [`BrewingView::beat`] and it is what
/// makes the fallback stage move at all — with no percentage to redraw, a frame
/// index is the only thing about the composition that changes.
const BREW_BEATS: u64 = 4;

/// Fast refreshes between two flashing full ones (driver's hygiene note).
const FULL_EVERY: u32 = 5;

/// Longest a fast refresh may follow the last full one.
const FULL_AFTER: Duration = Duration::from_secs(60 * 60);

/// Windowed animation ticks between two full-screen refreshes.
///
/// The brewing screen's own hygiene bound, and deliberately *not* [`FULL_EVERY`]
/// — a windowed tick does not touch that counter at all. The two are answers to
/// different questions:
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
const WINDOWS_PER_FULL: u32 = 40;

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

// -- screens -----------------------------------------------------------------

/// Which screen the BOOT button currently selects.
///
/// Nearly task-local: [`crate::button`] emits presses, not screen names, so
/// the cycle can grow without any other module being told. The one exception is
/// [`screens`], a read-only announcement for [`crate::nfc`]'s poll pacing —
/// which observes and never decides. Another screen is one arm here, one arm
/// in [`run`]'s render match, and one composition module beside [`screen`],
/// [`status`], [`nfc`] and [`brewing`]; every match is exhaustive, so the
/// compiler names each place that still has to grow.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Screen {
    /// The brew statistics — DISPLAY.md's screen, drawn by [`screen`].
    Dashboard,
    /// Network, machine, firmware and data-quality diagnostics, drawn by
    /// [`status`].
    Status,
    /// What the card reader last saw, drawn by [`nfc`].
    Nfc,
    /// How to get the board onto a network, drawn by [`provisioning`]. Not a
    /// member of the button cycle — see [`Screen::next`] and [`home`].
    Provisioning,
    /// A brew as it happens, drawn by [`brewing`]. Not a member of the button
    /// cycle either, and for the same reason — the board selects it, nobody
    /// presses their way to it.
    Brewing,
}

impl Screen {
    /// The next screen in the cycle: what one BOOT press selects.
    ///
    /// The cycle always comes back round to [`Screen::Dashboard`], and
    /// [`AUTO_RETURN`] sends it to whatever [`home`] is — so a reader who
    /// keeps pressing and a reader who walks away both end up in the same
    /// place.
    ///
    /// [`Screen::Provisioning`] is deliberately **not** in the cycle: it is
    /// selected by the board, not by a press. Pressing while it is up goes to
    /// [`Screen::Status`] rather than round to the dashboard, which is the
    /// point — somebody pressing BOOT on the setup screen is debugging a board
    /// that will not join a network, and the status screen is the link
    /// diagnostics. The auto-return brings the setup screen back.
    ///
    /// [`Screen::Brewing`] is not in the cycle either, and leaves in the other
    /// direction: a press there means "not this, thank you", so it goes
    /// straight to the dashboard rather than one step further into the cycle.
    /// Nothing brings it back — the press also dismisses that brew (see
    /// [`run`]).
    const fn next(self) -> Self {
        match self {
            Self::Dashboard | Self::Provisioning => Self::Status,
            Self::Status => Self::Nfc,
            Self::Nfc | Self::Brewing => Self::Dashboard,
        }
    }

    /// This screen's name for the log, so a trace reads as a sequence of
    /// screens rather than of enum discriminants.
    const fn name(self) -> &'static str {
        match self {
            Self::Dashboard => "dashboard",
            Self::Status => "status",
            Self::Nfc => "nfc",
            Self::Provisioning => "provisioning",
            Self::Brewing => "brewing",
        }
    }
}

/// The screen the panel returns to when nobody has pressed anything for
/// [`AUTO_RETURN`].
///
/// The dashboard, except while the setup access point is up — a board asking
/// to be given a network has to keep asking, and a kitchen dashboard that ate
/// the instructions two minutes after somebody walked over to read them would
/// be the panel actively getting in the way. Provisioning never turns itself
/// off (see [`crate::net`]), so this only ever changes once, in one direction.
const fn home(provisioning: Option<net::Provisioning>) -> Screen {
    match provisioning {
        Some(_) => Screen::Provisioning,
        None => Screen::Dashboard,
    }
}

/// Receiver slots on [`SCREENS`]: exactly one, held by [`crate::nfc`].
///
/// Not a number with room to grow, on purpose. This watch exists for one
/// consumer and one purpose — pacing a poll loop — and a second observer of
/// "which screen is up" would almost certainly be a module making a rendering
/// decision from outside the render task, which is the thing this shape is
/// meant to prevent. Raising it should take an argument.
const SCREEN_SLOTS: usize = 1;

/// The selected screen, published for [`crate::nfc`].
///
/// Deliberately *not* a receiver on anything richer: pacing is not rendering,
/// and handing the scan loop a view model would invite it to have opinions
/// about what is drawn. A one-byte [`Screen`] also costs nothing to observe,
/// where a view would cost a copy per poll.
static SCREENS: Watch<CriticalSectionRawMutex, Screen, SCREEN_SLOTS> = Watch::new();

/// Subscribes to screen changes. `None` once the one slot is taken.
pub(crate) fn screens()
-> Option<watch::Receiver<'static, CriticalSectionRawMutex, Screen, SCREEN_SLOTS>> {
    SCREENS.receiver()
}

// -- the view model ----------------------------------------------------------

/// The inverted band across the top, which every screen wears.
///
/// The one part of the glass that is the same on all of them, and deliberately
/// so: it is what says how much the rest of the screen can be trusted (is
/// there a machine, is there a clock, is there a network), and that question
/// does not change because the reader pressed a button. [`band`] paints it.
#[derive(Clone, Copy)]
pub(crate) struct Band {
    /// A short screen name at the head of the left cluster, or `None` on the
    /// dashboard — which needs no label, being what the panel shows by
    /// default.
    pub title: Option<&'static str>,
    /// A machine is in range right now.
    pub connected: bool,
    /// Seconds since the last successful read, when there has ever been one.
    pub machine_age: Option<u64>,
    /// Wall clock, or `None` before the first sync.
    pub now_unix: Option<i64>,
    /// Wi-Fi staircase height, 0-4.
    pub bars: u8,
    /// Whether this image fabricates its data (the `sim` feature), which the
    /// band says out loud. A field rather than a `cfg!` in [`band`] because
    /// the band is handed everything it draws, and a screen module that reads
    /// a build flag is a screen module that cannot be drawn anywhere else.
    pub sim: bool,
}

impl Band {
    /// The band as it looks right now, for `title`.
    ///
    /// Every field here is read from a cheap accessor except the machine link,
    /// which the caller has already paid a [`metrics::snapshot`] for and hands
    /// in rather than making this take a second one.
    fn of(title: Option<&'static str>, connected: bool, machine_age: Option<u64>) -> Self {
        Self {
            title,
            connected,
            machine_age,
            now_unix: clock::now_unix(),
            bars: coffee_core::label::signal_bars(net::rssi_dbm()),
            sim: cfg!(feature = "sim"),
        }
    }

    /// Folds the band into a content hash.
    ///
    /// [`Band::machine_age`] and the *value* of [`Band::now_unix`] stay out,
    /// for the reason [`View::content`] gives: both move every second, and the
    /// band already discloses that it is a render stamp rather than a clock.
    /// The RSSI enters only as [`Band::bars`], i.e. quantised to the staircase
    /// step actually on the glass. [`Band::sim`] stays out for the reason
    /// [`StatusView`]'s two build strings do: it is a compile-time constant,
    /// and hashing one is spelling it out twice.
    fn hash(&self, hash: &mut Fnv) {
        hash.byte(match self.title {
            // The titles are `&'static str` chosen from a closed set here, so
            // their *presence* plus the screen already in the stamp identifies
            // them; hashing the bytes would be spelling out a constant.
            Some(_) => 1,
            None => 0,
        });
        hash.byte(u8::from(self.connected));
        hash.byte(u8::from(self.now_unix.is_some()));
        hash.byte(self.bars);
    }
}

/// What one slot of a bar row turned out to be.
///
/// Three states, not two, because docs/archive/STATS.md's central honesty rule is that a
/// gap is not a zero: a slot nobody watched and a slot in which nobody brewed
/// are different facts and the screen draws them differently (see
/// [`screen`]).
///
/// One type for both of the dashboard's rows — an hour of today, and a weekday
/// of the typical week — because the distinction it carries is the same one in
/// both, and so is the vocabulary of shapes [`screen`] draws it with. A reader
/// who has learnt what a hollow box means on the hour row already knows what it
/// means on the week row.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cell {
    /// Not yet: this slot has not happened. Only the hour row has these; every
    /// weekday of a typical week has happened.
    Future,
    /// Unobserved — the machine was out of range, the board was off, or (on the
    /// week row) no such weekday has been recorded yet.
    Gap,
    /// Observed, and this is what it counted (which may be zero).
    Count(u16),
}

/// Everything the screen shows, as one flat `Copy` snapshot.
///
/// Built once per render by [`build_dashboard`] and never re-read from a lock
/// afterwards.
/// Every field here is on the glass; nothing on the glass comes from anywhere
/// else. That equivalence is what makes [`Stamp`] able to gate a whole refresh.
pub(crate) struct View {
    /// The band across the top.
    pub band: Band,
    /// Alert bits that have held across two polls *and* are worth a badge.
    /// Always zero while disconnected: a stale alert about a machine we cannot
    /// see is a lie.
    pub alerts: u64,

    /// The machine's own lifetime counter, as last read.
    ///
    /// The one real number this display has from its very first BLE refresh,
    /// and the reason the first day in a kitchen is not a screen full of
    /// dashes: every breakdown below needs days to build, and this needs
    /// seconds. It survives the machine going out of range, because it is a
    /// statement about the counter rather than about right now.
    pub machine_total: Option<u32>,
    /// Brews today, or `None` when no clock or no data can vouch for a number.
    pub today: Option<u16>,
    /// Hours of today that nobody observed.
    pub gap_hours: u8,
    /// Hours of today that somebody did.
    pub observed_hours: u8,
    /// Brews since Monday.
    pub this_week: Option<u16>,
    /// Cups since the last descale, when the counter has been seen to move.
    pub since_descale: Option<u32>,

    /// The typical week, Monday first: what each weekday averages, and over how
    /// many days ([`coffee_core::history::Detail::weekday_profile`]).
    ///
    /// The sample counts travel with the averages because the screen needs
    /// both: a weekday with no days behind it draws as unknown rather than as
    /// zero, and the total across the seven is how much history this board has
    /// — which is what decides whether the row may call itself *typical* at
    /// all, and whether the body draws its first-day face.
    pub weekdays: [WeekdayStat; 7],
    /// Today's column, 0 = Monday, or `None` without a clock.
    pub weekday: Option<usize>,
    /// Today by local hour. The hour we are in is the last one that is not
    /// [`Cell::Future`], so "now" needs no field of its own.
    pub hours: [Cell; 24],
    /// The last few events, **newest first** (the aggregate stores them the
    /// other way round).
    pub ticker: [Option<TickerEntry>; TICKER_LEN],
}

impl View {
    /// The values on the glass, folded into one number (FNV-1a).
    ///
    /// Deliberately omits [`Band::machine_age`] and [`Band::now_unix`]: both
    /// change every second, and letting them into the gate would make it
    /// useless. What they render to is bounded by [`Stamp::epoch`] instead —
    /// which is exactly the trade the "updated HH:MM" stamp on the status bar
    /// exists to disclose.
    #[inline(never)]
    fn content(&self) -> u64 {
        let mut hash = Fnv::new();
        self.band.hash(&mut hash);
        hash.word(self.alerts);
        hash.word(self.machine_total.map_or(u64::MAX, u64::from));
        hash.word(self.today.map_or(u64::MAX, u64::from));
        hash.byte(self.gap_hours);
        hash.byte(self.observed_hours);
        hash.word(self.this_week.map_or(u64::MAX, u64::from));
        hash.word(self.since_descale.map_or(u64::MAX, u64::from));
        for stat in &self.weekdays {
            hash.byte(stat.days);
            hash.word(u64::from(stat.total));
        }
        hash.word(self.weekday.map_or(u64::MAX, |day| day as u64));
        for cell in &self.hours {
            hash.word(match *cell {
                Cell::Future => u64::MAX,
                Cell::Gap => u64::MAX - 1,
                Cell::Count(count) => u64::from(count),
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

/// What the board says it is doing, as the badge on the status screen needs it.
///
/// [`crate::status::SystemStatus`] flattened to the two things a renderer can
/// use — the wording and whether it is worth a solid pill — so that [`status`]
/// is handed a badge rather than a firmware enum it would have to match on.
/// Both come from the state itself ([`SystemStatus::label`],
/// [`SystemStatus::alarming`]), which is where the wording belongs; this is
/// only the projection that travels to the glass.
#[derive(Clone, Copy)]
pub(crate) struct Status {
    /// A short, lowercase name for a human.
    pub label: &'static str,
    /// Whether somebody should do something about it.
    pub alarming: bool,
}

/// Everything the status screen shows, as one flat `Copy` snapshot.
///
/// The same contract [`View`] has — every field is on the glass and nothing on
/// the glass comes from anywhere else — with one documented exception:
/// [`StatusView::version`] and [`StatusView::build_id`] are copied from
/// [`crate::VERSION`] and [`crate::BUILD_ID`], which are compile-time
/// constants, and are deliberately left out of [`StatusView::content`] for the
/// same reason [`Band::sim`] is. A constant cannot change between two renders,
/// so putting it through the gate would only be spelling it out twice.
///
/// This is the first consumer of the counters the aggregates have been keeping
/// all along ([`StatusView::implausible_deltas`] and its three neighbours).
/// They are shown whatever they read, zeros included: a row of zeros is the
/// good state, and a screen that only showed the counters once they were
/// non-zero would be a screen nobody could trust when they were.
pub(crate) struct StatusView {
    /// The band across the top.
    pub band: Band,

    /// The name this board answers to over DHCP and mDNS.
    pub hostname: &'static str,
    /// The network it is configured to join, up or not, or `None` when the
    /// board has no Wi-Fi credentials at all (see
    /// [`crate::config::wifi_configured`]).
    pub ssid: Option<&'static str>,
    /// The DHCPv4 address, or `None` with no lease.
    pub ip: Option<Ipv4Addr>,
    /// Link strength in dBm, or `None` while the link is down. The staircase
    /// beside it is [`Band::bars`], i.e. the same reading quantised.
    pub rssi: Option<i32>,

    /// What the rest of the firmware last said it was doing, or `None` before
    /// anything has (which cannot outlast `main`'s first line).
    pub system: Option<Status>,
    /// The machine's own identity, once a session has ever published one.
    pub machine: Option<MachineId>,
    /// Seconds since the last accepted counter read.
    pub publish_age: Option<u64>,

    /// The firmware's human-readable version, i.e. [`crate::VERSION`].
    pub version: &'static str,
    /// The build that actually identifies this image, i.e. [`crate::BUILD_ID`].
    pub build_id: &'static str,
    /// What otadata says about the running image ([`ota::State::label`]).
    pub ota: &'static str,
    /// Which app slot this boot came out of ([`storage::Slot::label`]).
    pub slot: Option<&'static str>,
    /// Whether the wall clock has ever been set from the network.
    pub synced: bool,
    /// Seconds since the last SNTP answer.
    pub sync_age: Option<u64>,
    /// Boots since the counter was last lost (i.e. since a power cycle).
    pub boots: u32,
    /// Allocator usage and size, in bytes.
    pub heap_used: usize,
    /// See [`StatusView::heap_used`].
    pub heap_total: usize,
    /// Whether the on-flash history is usable ([`storage::Health::label`]).
    pub health: &'static str,
    /// Records written across all three rings since boot.
    pub pushes: u32,
    /// Failed pushes across all reasons since boot.
    pub push_errors: u32,

    /// Counter movements the aggregates refused as impossible.
    pub implausible_deltas: u32,
    /// Hour buckets refused for the same reason.
    pub implausible_buckets: u32,
    /// Ticker entries dropped because the ring was already full.
    pub dropped_events: u32,
    /// Times the clock moved far enough to break the aggregates' epoch.
    pub epoch_breaks: u32,
}

impl StatusView {
    /// The values on the glass, folded into one number (FNV-1a).
    ///
    /// Quantised where [`View::content`] merely omits, because this screen is
    /// made of numbers that never sit still. Every volatile value enters at
    /// the resolution it is *drawn* at and no finer:
    ///
    /// - the heap in KiB, since that is what the row says and a single
    ///   allocation must not cost a two-second refresh;
    /// - the two ages in minutes, since [`coffee_l10n::L10n::write_ago`] does
    ///   not resolve below one;
    /// - the RSSI only through [`Band::bars`], i.e. the staircase step, so the
    ///   dBm figure beside it is allowed to wobble within its 10 dB band —
    ///   which it does, constantly, on a board nobody has moved.
    ///
    /// The strings are hashed rather than skipped even though they are
    /// effectively constant: they come from [`config`], which a `POST /config`
    /// can change under a running board, and the point of the gate is that it
    /// never has to be told what changed.
    ///
    /// The four state fields enter as the wording on the glass rather than as
    /// the discriminant behind it, which is the same projection: every label
    /// in [`ota::State::label`], [`storage::Slot::label`],
    /// [`storage::Health::label`] and [`SystemStatus::label`] is distinct, so
    /// two states can no more collide here than their discriminants could.
    #[inline(never)]
    fn content(&self) -> u64 {
        let mut hash = Fnv::new();
        self.band.hash(&mut hash);

        hash.bytes(self.hostname.as_bytes());
        match self.ssid {
            Some(ssid) => hash.bytes(ssid.as_bytes()),
            None => hash.byte(0xFF),
        }
        hash.word(self.ip.map_or(u64::MAX, |ip| u64::from(ip.to_bits())));

        hash.bytes(self.system.map_or("", |status| status.label).as_bytes());
        hash.word(match self.machine {
            Some(id) => {
                (u64::from(id.article) << 32) | (u64::from(id.machine) << 16) | u64::from(id.serial)
            }
            None => u64::MAX,
        });
        hash.word(minutes(self.publish_age));

        hash.bytes(self.ota.as_bytes());
        hash.bytes(self.slot.unwrap_or("").as_bytes());
        hash.byte(u8::from(self.synced));
        hash.word(minutes(self.sync_age));
        hash.word(u64::from(self.boots));
        hash.word((self.heap_used / 1024) as u64);
        hash.word((self.heap_total / 1024) as u64);
        hash.bytes(self.health.as_bytes());
        hash.word(u64::from(self.pushes));
        hash.word(u64::from(self.push_errors));

        hash.word(u64::from(self.implausible_deltas));
        hash.word(u64::from(self.implausible_buckets));
        hash.word(u64::from(self.dropped_events));
        hash.word(u64::from(self.epoch_breaks));
        hash.0
    }
}

/// Everything the NFC screen shows, as one flat `Copy` snapshot.
///
/// Thinner than its two siblings because [`crate::nfc`] has already done the
/// work: its [`State`](crate::nfc::State) is designed to be copied whole by a
/// renderer that must never wait on the reader, so this is that copy plus the
/// two things only the display knows — the band, and the instant every age on
/// the screen is measured from.
pub(crate) struct NfcView {
    /// The band across the top.
    pub band: Band,
    /// The reader's own published state, copied whole.
    pub reader: crate::nfc::State,
    /// Uptime at render, converted once at the build site — `crate::nfc`'s
    /// `Scan::at` and `Seen::at` are both [`Uptime`] now, so this is that same
    /// clock rather than `Instant`. One instant for the whole screen, so the
    /// hero's age and the recent list's ages cannot disagree by the
    /// microseconds it takes to compose them.
    pub now: Uptime,
}

impl NfcView {
    /// Seconds since `at`, from this render's single instant.
    pub fn age(&self, at: Uptime) -> u64 {
        self.now.saturating_secs_since(at)
    }

    /// The values on the glass, folded into one number (FNV-1a).
    ///
    /// Quantised where [`StatusView::content`] is, and for the same reason:
    /// every age here is drawn through [`coffee_l10n::L10n::write_ago`], which
    /// does not resolve below a minute, so a minute is the resolution the gate
    /// compares them at. A *new* scan changes the hash whatever the clock says
    /// — the identifier itself is in here — and so does the end of a tag-hold,
    /// which is what makes both halves of the hold reach the glass.
    #[inline(never)]
    fn content(&self) -> u64 {
        let mut hash = Fnv::new();
        self.band.hash(&mut hash);

        match self.reader.health {
            crate::nfc::Health::Starting => hash.byte(0),
            crate::nfc::Health::Absent => hash.byte(1),
            crate::nfc::Health::Ready { version, revision } => {
                hash.byte(2);
                hash.byte(version);
                hash.byte(revision);
            }
        }
        hash.word(u64::from(self.reader.scans));
        hash.word(u64::from(self.reader.errors));
        hash.byte(u8::from(self.reader.holding));

        match self.reader.last {
            Some(scan) => {
                hash.byte(1);
                hash.byte(scan.family as u8);
                hash.bytes(scan.id.as_bytes());
                hash.word(scan.atqa.map_or(u64::MAX, u64::from));
                hash.word(scan.sak.map_or(u64::MAX, u64::from));
                hash.bytes(scan.label.unwrap_or("").as_bytes());
                hash.byte(u8::from(scan.certain));
                hash.word(minutes(Some(self.age(scan.at))));
            }
            None => hash.byte(0),
        }

        for entry in &self.reader.recent {
            match entry {
                Some(seen) => {
                    hash.byte(seen.family as u8);
                    hash.bytes(seen.id.as_bytes());
                    hash.word(u64::from(seen.count));
                    hash.word(minutes(Some(self.age(seen.at))));
                }
                None => hash.byte(0xFF),
            }
        }
        hash.0
    }
}

/// Why the setup screen is up, as the screen needs it.
///
/// [`net::Provisioning`] with the radio's half of the story left behind — the
/// two are the same two cases and always will be, because the question the
/// screen answers ("no credentials" versus "cannot reach the stored network")
/// is the question [`crate::net`] enters provisioning on. Its own enum so that
/// [`provisioning`] matches on something that belongs to the glass.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SetupReason {
    /// The board has never been given a network.
    NoCredentials,
    /// It has one and cannot join it.
    Unreachable,
}

/// Everything the setup screen shows, as one flat snapshot.
///
/// Every field is effectively constant for the life of the boot — the reason
/// never changes (provisioning is one-way, see [`crate::net`]), both SSIDs are
/// read-only after `config::load`, and the hotspot's address and passphrase
/// are constants. It is a view all the same, so that [`provisioning`] is
/// handed its data the way every other screen module is and cannot reach for
/// an accessor mid-paint.
pub(crate) struct ProvisioningView {
    /// The band across the top.
    pub band: Band,
    /// Why the hotspot is up. Printed, in words.
    pub reason: SetupReason,
    /// The network the *station* cannot reach, when that is the reason.
    pub ssid: Option<&'static str>,
    /// The hotspot's own name, i.e. what the join QR advertises.
    pub ap_ssid: heapless::String<32>,
    /// The name this board answers to, offered as `<hostname>.local` beside
    /// the literal address.
    pub hostname: &'static str,
    /// The hotspot's passphrase, i.e. [`net::AP_PASSPHRASE`].
    pub ap_passphrase: &'static str,
    /// The address the setup page is served on, i.e. [`net::AP_ADDRESS`].
    /// Formatted here rather than written out, so the glass cannot disagree
    /// with the radio.
    pub ap_address: Ipv4Addr,
}

impl ProvisioningView {
    /// The values on the glass, folded into one number (FNV-1a).
    ///
    /// Constant in practice, which is the point: once this screen is up the
    /// only thing that moves it is [`REDRAW_FLOOR`] through [`Stamp::epoch`],
    /// so a board sitting in a hallway waiting to be configured spends three
    /// refreshes an hour rather than one per wake.
    ///
    /// [`ProvisioningView::ap_passphrase`] and
    /// [`ProvisioningView::ap_address`] stay out, for the reason
    /// [`StatusView`]'s two build strings do: they are compile-time constants.
    /// The hostname does not — it comes from [`config`], which a `POST /config`
    /// can change under a running board.
    #[inline(never)]
    fn content(&self) -> u64 {
        let mut hash = Fnv::new();
        self.band.hash(&mut hash);
        hash.byte(match self.reason {
            SetupReason::NoCredentials => 0,
            SetupReason::Unreachable => 1,
        });
        hash.bytes(self.ssid.unwrap_or("").as_bytes());
        hash.bytes(self.ap_ssid.as_bytes());
        hash.bytes(self.hostname.as_bytes());
        hash.0
    }
}

/// Everything the brewing screen shows, as one flat `Copy` snapshot.
///
/// No builder, for the reason [`NfcView`] has none: [`crate::brew`] publishes a
/// [`Brew`] designed to be rendered, so composing the view is the copy. Nothing
/// behind a lock is read here at all.
pub(crate) struct BrewingView {
    /// The band across the top.
    pub band: Band,
    /// The brew being drawn, as the watch last published it.
    pub brew: Brew,
    /// Uptime at render, which every reading on this screen is measured from —
    /// one instant, so the elapsed time and the animation's beat cannot be
    /// derived from two different "now"s.
    pub now: Instant,
}

impl BrewingView {
    /// How long the brew has been running, in whole seconds — frozen at its
    /// final duration once it is [`Brew::Done`] (see
    /// [`Brew::elapsed_secs`]), which is what makes the celebration say how
    /// long the coffee took rather than how long ago it was.
    pub fn elapsed(&self) -> u64 {
        self.brew
            .elapsed_secs(clock::uptime(self.now))
            .unwrap_or_default()
    }

    /// Where the indeterminate animation is in its [`BREW_BEATS`]-tick cycle.
    ///
    /// Derived from the elapsed time rather than counted, which has one
    /// property worth the arithmetic: [`Brew::Done`] freezes the elapsed time,
    /// so it freezes the beat too — the finished screen stops moving without
    /// anything having to tell it to.
    pub fn beat(&self) -> u32 {
        (self.elapsed() % BREW_BEATS) as u32
    }

    /// The values on the glass, folded into one number (FNV-1a).
    ///
    /// The one projection on this panel that leaves the [`Band`] out entirely.
    /// That is not an oversight and not the usual "it moves every second"
    /// argument the other three make: this screen lives for about a minute, the
    /// band cannot meaningfully change inside it, and — the real reason — a
    /// repeat frame refreshes only [`brewing::stage`], which does not contain
    /// the band. A gate that could fire on a band change would be a gate that
    /// promised a redraw the window cannot deliver.
    ///
    /// Everything inside the stage is here at the resolution it is drawn at:
    /// the variant, the phase word, the percentage, both millilitre counts, the
    /// product behind the headline, the elapsed second, and the beat.
    #[inline(never)]
    fn content(&self) -> u64 {
        let mut hash = Fnv::new();
        match self.brew {
            Brew::Idle => hash.byte(0),
            Brew::Active {
                phase,
                product,
                percent,
                dispensed_ml,
                target_ml,
                ..
            } => {
                hash.byte(1);
                hash.bytes(phase.label().as_bytes());
                hash.word(product.map_or(u64::MAX, u64::from));
                hash.word(percent.map_or(u64::MAX, u64::from));
                hash.word(dispensed_ml.map_or(u64::MAX, u64::from));
                hash.word(target_ml.map_or(u64::MAX, u64::from));
            }
            Brew::Done { product, .. } => {
                hash.byte(2);
                hash.word(product.map_or(u64::MAX, u64::from));
            }
        }
        hash.word(self.elapsed());
        hash.word(u64::from(self.beat()));
        hash.0
    }
}

/// An age in whole minutes, or a sentinel for "never".
///
/// The resolution every age on the status screen is drawn at, so it is also
/// the resolution the gate compares them at.
fn minutes(age: Option<u64>) -> u64 {
    age.map_or(u64::MAX, |secs| secs / 60)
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

    /// A string's bytes, length included — so `"ab"` followed by `"c"` and
    /// `"a"` followed by `"bc"` are different hashes, which is what keeps two
    /// adjacent configuration fields from swapping unnoticed.
    fn bytes(&mut self, value: &[u8]) {
        self.word(value.len() as u64);
        for byte in value {
            self.byte(*byte);
        }
    }
}

/// The projection a refresh is decided on.
///
/// `screen` is what makes a switch always reach the glass: two screens can
/// hash to the same `content` (an empty dashboard and an empty anything do),
/// and skipping *that* refresh would leave the reader pressing a button that
/// visibly does nothing. `epoch` is the [`REDRAW_FLOOR`]-wide slot the render
/// falls in, so the floor is expressed as part of the gate rather than as a
/// second rule beside it; `content` is the selected screen's own projection.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    screen: Screen,
    epoch: u64,
    content: u64,
}

impl Stamp {
    const fn new(screen: Screen, content: u64, at: Instant) -> Self {
        Self {
            screen,
            epoch: at.as_secs() / EPOCH_SECS,
            content,
        }
    }
}

/// What the status screen calls itself, in its band's left cluster.
const STATUS_TITLE: &str = "SYSTEM";

/// The same, for the card reader's screen.
const NFC_TITLE: &str = "NFC";

/// The same, for the setup screen.
const SETUP_TITLE: &str = "SETUP";

/// The same, for the screen a brew puts up.
const BREWING_TITLE: &str = "BREWING";

/// The machine-link facts every screen's band is built from.
///
/// Its own `#[inline(never)]` function so the ~600-byte [`metrics::Snapshot`]
/// clone lives in a frame that is gone before anything in the render path is
/// on one — the reason the previous shape of this code scoped it inside a
/// block, kept now that there are two builders wanting the same three values.
///
/// Returns `(connected, seconds since the last accepted read, identity, the
/// machine's lifetime counter)`.
///
/// The counter is in here rather than in the aggregates because that is where
/// it arrives first: it is on the very first accepted BLE refresh, minutes
/// before any bucket has a day to sit in, which is exactly what makes it the
/// dashboard's answer to hour zero.
#[inline(never)]
fn link() -> (bool, Option<u64>, Option<MachineId>, Option<u32>) {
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

/// Builds the whole dashboard's data in one pass.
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
    future for the duration of one `await`. The part that really would sit on \
    a stack — the 632-byte `Snapshot` clone — is scoped out into `link`."
)]
async fn build_dashboard(band: Band, alerts: u64, machine_total: Option<u32>) -> View {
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
        this_week: summary.and_then(|s| s.this_week),
        since_descale: summary.and_then(|s| s.cups_since_care[DESCALE]),
        weekdays: [WeekdayStat::default(); 7],
        weekday: now_unix.map(time::local_weekday_index),
        hours: [Cell::Gap; 24],
        ticker: [None; TICKER_LEN],
    };

    // A day the board watched and on which nothing was brewed only gets a
    // daily slot at the *next* local midnight, so on the board's first morning
    // `today` is absent while `observed_hours` already counts real, empty
    // hours. Absent is under-claiming there: every observed hour of today is a
    // measured zero (had any of them counted, the slot would exist), so the
    // honest reading is "at least zero, over the hours we watched" — which is
    // exactly what the screen's `~` plus its "N h observed" caption say. The
    // alternative is a `-` on a board that has been watching an empty kitchen
    // all morning and knows perfectly well what it saw.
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

        // Today by hour, walking the *local* day's real UTC hour marks — the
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
/// behind the same 17 KiB lock the dashboard reads, so they are copied out in
/// one short closure that awaits nothing — the contract
/// [`history::with_detail`] documents, and the reason the lock cannot end up
/// held across an SPI transfer.
#[inline(never)]
async fn build_status(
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
        ip: net::ip_v4(),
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

// -- the task ----------------------------------------------------------------

/// Draws whichever screen is selected, forever.
///
/// Spawn once with a constructed [`Panel`]; it needs neither radio, waits for
/// nothing at start-up, and paints its first frame — the hour-zero one, if that
/// is all it has — before the network is up. The BOOT presses it reacts
/// to come from [`crate::button`], which may or may not have been spawned — a
/// board with no button task simply never leaves [`Screen::Dashboard`].
#[embassy_executor::task]
#[allow(
    clippy::large_stack_frames,
    reason = "an `embassy_executor::task` future lives in the task pool's \
    static allocation, not on a stack, and this one nests `build`'s and \
    `show`'s. See `show` for where the kilobytes actually come from."
)]
pub async fn run(mut panel: Panel) {
    let mut frame = BwFrame::with_rotation(Rotation::Rotate90);
    // The brewing screen's animated band, as its own small buffer: 112 / 8 =
    // 14 bytes per native row over 480 rows, so 6 720 bytes beside the frame's
    // 16.8 KiB, against a 128 KiB heap (`main`'s two `heap_allocator!` calls).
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
    // `expect` rather than a degraded mode, and it is not a gamble: the only
    // way this fails is an image whose `coffee-l10n/data` does not carry the
    // locale the code asks for, which every host test run already proves it
    // does. A screen that silently drew no dates would be the worse outcome.
    let l10n = L10n::new().expect("display: coffee-l10n has no en-GB data in this image");
    let mut published = metrics::published();
    let mut clock_steps = clock::receiver();
    // Held for the whole task rather than taken per render: a `Watch` receiver
    // is a cursor, and `crate::status`'s slot count is what decides whether
    // there is one to be had at all.
    let mut system = crate::status::receiver();
    // The reader's wake half. Its *content* half is `crate::nfc::snapshot`,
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
    let presses = crate::button::presses();
    if published.is_none() {
        // The screen still works — it just loses the publish debounce and
        // falls back to the redraw floor. Worth a line, not worth returning.
        warn!("display: no publish receiver left, falling back to the redraw floor");
    }
    if system.is_none() {
        // Same bargain: the status screen's state row degrades to "unknown"
        // and everything else on it is unaffected.
        warn!("display: no status receiver left, the status screen loses its state row");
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

    // The one thing this task tells the rest of the firmware: which screen is
    // up, for `crate::nfc`'s poll pacing. Sent here and at every change below.
    let announce = SCREENS.sender();

    let mut panel_state = PanelState::Fresh;
    let mut painted: Option<Stamp> = None;
    let mut fast_since_full = 0u32;
    // Consecutive windowed pushes since the glass last saw a whole frame. Its
    // own counter beside `fast_since_full` rather than a share of it — see
    // `WINDOWS_PER_FULL` for why the two bounds are different bounds — and
    // reset by *any* full-screen refresh, whichever screen paid for it.
    let mut windows_since_full = 0u32;
    let mut last_full = Instant::now();
    let mut last_draw = Instant::now();

    // Whether the board is asking to be given a network, and why. Read once
    // here rather than only awaited below, because the no-credentials path
    // sets it inside `net::start` — long before this task is spawned.
    let mut provisioning = net::provisioning();

    // Which screen is up, and when it gives up on being up. `return_at` is
    // `None` on whatever `home` is, which is the screen there is nothing to
    // return from.
    let mut screen = home(provisioning);
    let mut return_at: Option<Instant> = None;
    announce.send(screen);

    // The brew being drawn, when one is. Kept rather than re-read at render
    // time because the watch's published value *is* the view — see `brews`
    // above — and because the screen has to keep drawing the finished brew for
    // `BREW_DONE_BEAT` after the tracker has stopped talking about it.
    let mut brew = crate::brew::snapshot();
    // When the brewing screen gives up the glass: `BREW_DONE_BEAT` past a
    // completion, `BREW_SCREEN_MAX` past an entry. The brewing screen's own
    // deadline, kept apart from `return_at` because it is not an auto-return —
    // a press does not restart it, it *cancels* it.
    let mut brew_leave: Option<Instant> = None;
    // The `since` of a brew the reader has navigated away from. Compared rather
    // than counted, so a dismissal is exactly as long-lived as the brew that
    // earned it: the next brew has a different start instant and takes the
    // glass normally.
    let mut dismissed: Option<Uptime> = None;
    // What the reader looked like the last time this task considered it.
    // Compared rather than remembered as a flag, so a card that lands while a
    // refresh is on the wire is still noticed on the next pass round the loop.
    let mut last_attention = Attention::of(&crate::nfc::snapshot());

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
            match (provisioning, setups.as_mut()) {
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
        // Four watches on one arm, and not because anything stops at four —
        // `embassy_futures` has `select5` and `select6`, and this used to say
        // otherwise. The grouping is a statement of meaning: every one of these
        // says "something upstream moved, arm a redraw", and they differ only
        // in how far out and in whether the screen should come to meet it. The
        // other three arms of the outer select — the clock, the button and the
        // deadline — are a different sentence.
        let upstream = async {
            match select4(publish, scan, setup, brewed).await {
                Either4::First(()) => Woke::Publish,
                Either4::Second(()) => Woke::Scan,
                Either4::Third(reason) => Woke::Provisioning(reason),
                Either4::Fourth(update) => Woke::Brew(update),
            }
        };

        match select4(upstream, step, presses.receive(), Timer::at(wake)).await {
            // Arming takes the *earlier* of the two deadlines, which is what
            // gives a publish its debounce for free: a second publish inside
            // the window asks for `now + 5 s`, which is always later than
            // what the first one asked for, so the window does not recede. A
            // burst of publishes inside five seconds is one update.
            Either4::First(Woke::Publish) => {
                arm(&mut armed, Instant::now() + PUBLISH_DEBOUNCE);
                continue;
            }
            // The reader published something. What that is worth is decided
            // here, from a three-value projection rather than from the
            // publication itself, and both halves of that matter.
            //
            // *Whether to redraw soon* is [`Attention`]: a card, a hold that
            // expired, or the reader changing state. Deliberately not the whole
            // record — a PN532 that comes up and dies in a loop publishes a
            // rising error count every backoff cycle, and a panel that spent a
            // flashing refresh on each of them would burn its refresh budget
            // reporting a number nobody is waiting for. That number still
            // reaches the glass on the next scheduled redraw, and at once if
            // somebody presses BOOT to go and look.
            //
            // *Whether to switch screens* is narrower still: only a card. The
            // same broken reader would otherwise take the kitchen's dashboard
            // away every minute, forever.
            Either4::First(Woke::Scan) => {
                // Non-blocking, and never a wait on the reader task; see
                // `crate::nfc`'s module docs.
                let attention = Attention::of(&crate::nfc::snapshot());
                if attention == last_attention {
                    continue;
                }
                let presented = attention.scans != last_attention.scans;
                last_attention = attention;

                let now = Instant::now();
                arm(&mut armed, now + SCAN_DEBOUNCE);
                if !presented {
                    continue;
                }

                // A card wins over a pour, and taking the glass off the brewing
                // screen dismisses that brew exactly as a press does: somebody
                // is holding a card at the board, and having the panel snap back
                // to the coffee a second later would make the reader unusable
                // for as long as the machine is running.
                if screen == Screen::Brewing {
                    dismissed = brew.started();
                    brew_leave = None;
                }

                // Auto-show, on exactly the terms a BOOT press gets: the same
                // `arm`, the same `AUTO_RETURN`, so the kitchen still gets its
                // dashboard back two minutes later with nobody touching the
                // board. Restarted on every card, as a press restarts it —
                // somebody working through a handful of cards should not have
                // the screen taken away mid-stack.
                if screen != Screen::Nfc {
                    screen = Screen::Nfc;
                    announce.send(screen);
                    debug!("display: card presented, screen -> {}", screen.name());
                }
                return_at = Some(now + AUTO_RETURN);
                arm(&mut armed, now + AUTO_RETURN);
                continue;
            }
            // The board has put up its setup hotspot. That is the one event
            // that takes the screen without asking and does not give it back
            // on a timer: `home` moves with it, so a press still leaves and
            // the auto-return still comes back here. Armed for *now* because
            // whoever is going to fix this is standing at the machine.
            Either4::First(Woke::Provisioning(reason)) => {
                provisioning = Some(reason);
                screen = Screen::Provisioning;
                return_at = None;
                arm(&mut armed, Instant::now());
                announce.send(screen);
                info!("display: provisioning started, screen -> {}", screen.name());
                continue;
            }
            // The brew tracker moved. Every arm of this stores the new value
            // first — the render reads it, and a state this task declines to
            // change screens for is still a state the glass may have to draw —
            // and every arm ends in an `arm` for *now*, because a phase, a
            // percentage or a completion is a thing somebody is watching for
            // and must not wait out the next tick.
            Either4::First(Woke::Brew(update)) => {
                let now = Instant::now();
                brew = update;
                match update {
                    // A brew nobody is showing yet. Provisioning outranks it,
                    // and so does a reader who has already said no to this
                    // particular brew.
                    Brew::Active { since, .. } if screen != Screen::Brewing => {
                        if provisioning.is_none() && dismissed != Some(since) {
                            screen = Screen::Brewing;
                            // Not an auto-return: this screen ends on its own
                            // deadline, which the entry sets here as a backstop
                            // in case no further sample ever arrives.
                            return_at = None;
                            brew_leave = Some(now + BREW_SCREEN_MAX);
                            arm(&mut armed, now);
                            announce.send(screen);
                            info!("display: brew started, screen -> {}", screen.name());
                        }
                    }
                    // Already up: a phase or a percentage moved, and the frame
                    // showing it should not wait for the animation's next tick.
                    Brew::Active { .. } => arm(&mut armed, now),
                    // The coffee is in the cup. The screen stays for a beat to
                    // say so — `Brew::Done` freezes the elapsed time, so what it
                    // says is how long the brew took.
                    Brew::Done { .. } if screen == Screen::Brewing => {
                        brew_leave = Some(now + BREW_DONE_BEAT);
                        arm(&mut armed, now);
                    }
                    // Aborted, timed out, or the link dropped. Nothing to
                    // celebrate and nothing left to draw, so the glass goes
                    // back at once rather than sitting on a frozen pour.
                    Brew::Idle if screen == Screen::Brewing => {
                        screen = home(provisioning);
                        brew_leave = None;
                        arm(&mut armed, now);
                        announce.send(screen);
                        debug!("display: brew ended, back to {}", screen.name());
                    }
                    Brew::Done { .. } | Brew::Idle => {}
                }
                continue;
            }
            // The clock changes the date, both day windows and every ticker
            // stamp at once, so it is worth its own short debounce.
            Either4::Second(()) => {
                debug!("display: clock stepped, redrawing shortly");
                arm(&mut armed, Instant::now() + CLOCK_DEBOUNCE);
                continue;
            }
            // A press, plus whatever else has queued up behind it while the
            // last refresh was on the wire. Every one of them advances the
            // cycle — three presses land three screens on — but only one
            // redraw follows, because the loop arms rather than draws.
            Either4::Third(()) => {
                // Pressing while a brew is on the glass means "not now": this
                // brew is dismissed and cannot come back, or the press would be
                // undone by the next PROGRESS sample a second later. Only the
                // *next* brew, with a different start instant, may take the
                // glass again.
                if screen == Screen::Brewing {
                    dismissed = brew.started();
                    brew_leave = None;
                }
                screen = screen.next();
                while presses.try_receive().is_ok() {
                    screen = screen.next();
                }
                let now = Instant::now();
                // The reader is standing at the panel with a finger on the
                // button, so this arms for *now*; the auto-return goes through
                // the same earliest-wins schedule, so nothing has to poll for it.
                arm(&mut armed, now);
                // Keyed on `home` rather than on a variant, unlike every
                // other match on `Screen` in this file: the rule is "anything
                // that is not the screen this panel belongs on comes back to
                // it", and which screen that is depends on whether the board
                // is waiting to be configured.
                return_at = if screen == home(provisioning) {
                    None
                } else {
                    Some(now + AUTO_RETURN)
                };
                if let Some(at) = return_at {
                    arm(&mut armed, at);
                }
                announce.send(screen);
                debug!("display: screen -> {}", screen.name());
                continue;
            }
            Either4::Fourth(()) => {}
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

        // Nobody has pressed anything for two minutes: back to what the
        // kitchen expects to see. Re-armed and looped rather than drawn from
        // here, so the deadline this iteration computed cannot be the stale
        // one a switch has just invalidated.
        if return_at.is_some_and(|at| now >= at) {
            screen = home(provisioning);
            return_at = None;
            arm(&mut armed, now);
            announce.send(screen);
            debug!("display: idle, back to {}", screen.name());
            continue;
        }

        // The brewing screen's own deadline, beside the auto-return and on the
        // same terms: re-armed and looped rather than drawn from here. It is a
        // beat past a completion and `BREW_SCREEN_MAX` past an entry, and it
        // always hands the glass back to `home` — which is what makes the
        // provisioning screen reappear underneath a brew that was poured while
        // the setup hotspot was up.
        if brew_leave.is_some_and(|at| now >= at) {
            brew_leave = None;
            screen = home(provisioning);
            return_at = None;
            arm(&mut armed, now);
            announce.send(screen);
            debug!("display: brew over, back to {}", screen.name());
            continue;
        }

        if now < due {
            continue;
        }
        armed = None;
        // Except the auto-return, which survives the render it may well have
        // caused: without this the pending deadline would be thrown away with
        // everything else here, and the return would only be noticed at the
        // next `ALERT_POLL` — a two-minute promise kept up to thirty seconds
        // late. Re-arming is enough because `arm` is earliest-wins.
        if let Some(at) = return_at {
            arm(&mut armed, at);
        }
        // And the animation's next frame, which is armed *here* — before the
        // stamp gate below, not after it. This is the whole trick of an
        // animated screen on a schedule built for still ones: a frame that
        // hashes identical to the last (a phase that has not moved inside the
        // same second, a percentage the machine has not updated) is skipped by
        // the gate with a `continue`, and a `BREW_TICK` armed on the far side
        // of that gate would never be reached — the animation would stop dead
        // at the first unchanged frame and stay stopped until `REDRAW_FLOOR`
        // twenty minutes later. Arming first costs one wake per second on a
        // screen that is up for well under a minute.
        if screen == Screen::Brewing {
            arm(&mut armed, now + BREW_TICK);
        }
        // Set before the stamp gate below, not after it: a redraw that turns
        // out to change nothing has still *been considered*, and re-arming the
        // floor from here is what keeps the loop from spinning on a deadline
        // that has already passed.
        last_draw = now;

        // One arm per screen, each of them build, gate and draw. Written out
        // rather than routed through one `enum` of views, because the two
        // views differ by 250 bytes and a union of them would carry the larger
        // one through every render of the smaller — and because neither view
        // ever crosses an `await` this way.
        let (connected, machine_age, machine, machine_total) = link();
        let stamp = match screen {
            Screen::Dashboard => {
                let view =
                    build_dashboard(Band::of(None, connected, machine_age), held, machine_total)
                        .await;
                let stamp = Stamp::new(Screen::Dashboard, view.content(), now);
                if painted == Some(stamp) {
                    continue;
                }
                screen::draw(&mut frame, &l10n, &view);
                stamp
            }
            Screen::Status => {
                // The status read is non-blocking, and `None` only before
                // `main`'s very first `set` — which the screen prints honestly
                // rather than guessing a state.
                let view = build_status(
                    Band::of(Some(STATUS_TITLE), connected, machine_age),
                    system.as_mut().and_then(|receiver| receiver.try_get()),
                    machine,
                    machine_age,
                )
                .await;
                let stamp = Stamp::new(Screen::Status, view.content(), now);
                if painted == Some(stamp) {
                    continue;
                }
                status::draw(&mut frame, &l10n, &view);
                stamp
            }
            // No `build_` step and nothing awaited: `crate::nfc` publishes a
            // record designed to be copied, so composing the view is the copy.
            Screen::Nfc => {
                let view = NfcView {
                    band: Band::of(Some(NFC_TITLE), connected, machine_age),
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
                let Some(reason) = provisioning else {
                    screen = Screen::Dashboard;
                    announce.send(screen);
                    continue;
                };
                let view = ProvisioningView {
                    band: Band::of(Some(SETUP_TITLE), connected, machine_age),
                    reason: match reason {
                        net::Provisioning::NoCredentials => SetupReason::NoCredentials,
                        net::Provisioning::Unreachable => SetupReason::Unreachable,
                    },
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
            // `stage` and pushed as a partial window, which is 6.7 KiB of SPI
            // over one band of glass instead of 16.8 KiB over all of it, and
            // which is what makes a 1 Hz animation affordable at all. Nothing
            // outside that band can have moved: `brewing`'s layout puts every
            // animated thing inside the stage, and `BrewingView::content`
            // leaves the band out of the gate precisely so that the gate
            // cannot promise a change the window is unable to deliver.
            //
            // Every other case falls through to the full-screen path below:
            // entering the screen (no diff base for *this* composition), a
            // panel that is not `Ready`, a windowed push that failed, and the
            // `WINDOWS_PER_FULL`-th tick. That path resets the window budget,
            // and — through `WINDOWS_PER_FULL` in the mode decision — the last
            // of those cases is a flashing `Full` rather than a quiet one.
            Screen::Brewing => {
                let view = BrewingView {
                    band: Band::of(Some(BREWING_TITLE), connected, machine_age),
                    brew,
                    now,
                };
                let stamp = Stamp::new(Screen::Brewing, view.content(), now);
                if painted == Some(stamp) {
                    continue;
                }
                if painted.is_some_and(|painted| painted.screen == Screen::Brewing)
                    && panel_state == PanelState::Ready
                    && windows_since_full < WINDOWS_PER_FULL
                {
                    brewing::draw_window(&mut stage, &view);
                    if show_window(&mut panel, &mut panel_state, &stage)
                        .await
                        .is_some()
                    {
                        windows_since_full += 1;
                        painted = Some(stamp);
                        // Deliberately without touching `fast_since_full` or
                        // `last_full`: a windowed tick is not one of the
                        // refreshes those two bound. See `WINDOWS_PER_FULL`.
                        continue;
                    }
                }
                brewing::draw(&mut frame, &l10n, &view);
                stamp
            }
        };

        // Full on the first draw, on entering a screen, and then on the
        // driver's hygiene schedule. "Entering" is the esp32-epaper rule and it
        // is not optional: DU drives only the pixels where the panel's two RAM
        // banks differ, so a Fast refresh between two unrelated compositions
        // leaves the outgoing screen ghosting under the incoming one wherever
        // they happen to agree.
        let entering = painted.is_none_or(|painted| painted.screen != stamp.screen);
        let mode = if entering
            || windows_since_full >= WINDOWS_PER_FULL
            || fast_since_full >= FULL_EVERY
            || now.saturating_duration_since(last_full) >= FULL_AFTER
        {
            RefreshMode::Full
        } else {
            RefreshMode::Fast
        };

        // `show` may upgrade a Fast render to Full (a fresh panel has no diff
        // base) — the hygiene counters track what actually ran on the glass.
        let Some(ran) = show(&mut panel, &mut panel_state, &frame, mode).await else {
            continue;
        };

        painted = Some(stamp);
        // A whole frame has been on the wire, whichever waveform carried it, so
        // the animation's budget starts again from here.
        windows_since_full = 0;
        match ran {
            RefreshMode::Full => {
                fast_since_full = 0;
                last_full = now;
            }
            _ => fast_since_full += 1,
        }
    }
}

/// The part of [`crate::nfc::State`] that is worth waking the panel for.
///
/// The reader publishes every time anything about it moves, which is right —
/// it has no idea what a refresh costs. Deciding what a refresh is *worth*
/// belongs here, and this is that decision, written as a projection so the
/// comparison is one `==` and the rule is one struct to read.
///
/// What is in it: cards presented, whether one is currently being held up, and
/// the reader's own state. What is not: the error count, the identifier, the
/// timestamps. Those are all on the screen and all reach it through the
/// ordinary schedule — the point is only that none of them, on their own,
/// justifies a two-second flashing refresh in an empty kitchen.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Attention {
    /// [`crate::nfc::State::scans`]. The only field that also moves a screen.
    scans: u32,
    /// [`crate::nfc::State::holding`], so both ends of a tag hold are drawn.
    holding: bool,
    /// [`crate::nfc::State::health`], so "no reader found" does not wait out
    /// the redraw floor.
    health: crate::nfc::Health,
}

impl Attention {
    /// Project a published reader state.
    const fn of(state: &crate::nfc::State) -> Self {
        Self {
            scans: state.scans,
            holding: state.holding,
            health: state.health,
        }
    }
}

/// Which of the four watches sharing [`run`]'s first `select4` arm fired.
///
/// Named variants rather than a bare `Either` at the match site: `First` and
/// `Second` nested two deep read as an index into nothing, and these want
/// visibly different handling — one arms a debounce, one may change which
/// screen is up, one takes the glass outright and one both changes the screen
/// and carries the value that screen draws.
enum Woke {
    /// A counter publication was accepted ([`metrics::published`]).
    Publish,
    /// The card reader's state changed ([`crate::nfc::receiver`]).
    Scan,
    /// The setup access point came up ([`crate::net::provisioning_active`]),
    /// carrying why. Fires at most once per boot.
    Provisioning(net::Provisioning),
    /// The brew tracker published a new state ([`crate::brew::receiver`]),
    /// carrying it. The only one of these whose payload reaches the glass
    /// unchanged.
    Brew(Brew),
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

/// Push one partial window, or refuse.
///
/// [`show`]'s small sibling, and the animation's ordinary path: it refreshes
/// the rectangle `window` describes and leaves the rest of the glass entirely
/// alone. Returns the mode that ran, or `None` if the window never reached the
/// panel — the caller's cue to compose a whole frame and go through [`show`]
/// instead.
///
/// Two things it will not do, both deliberate:
///
/// - **It refuses a panel that is not [`PanelState::Ready`].** Every waveform
///   a window can use drives the *difference* between the controller's two RAM
///   banks, and a `Fresh` panel's banks hold whatever `init_bw` auto-filled
///   them with. [`show`] can rescue that case by upgrading itself to a full
///   frame; a window covering one band of the glass cannot create a diff base
///   for the rest of it, so it declines and lets the caller do it properly.
/// - **It uses [`RefreshMode::Fast`] (DU), never [`RefreshMode::Turbo`] (A2).**
///   A2 is the obvious choice for a 1 Hz animation and it is the wrong one: the
///   driver's own hygiene note calls the fastest waveform the worst for
///   ghosting, and everything else on this panel is tuned around DU. The cost
///   is that a tick settles in about half a second, so the animation's real
///   period is nearer 1.5 s than the 1 s [`BREW_TICK`] arms — which is fine for
///   dashes moving down a pour stream, and would not be for anything claiming
///   to be a clock.
///
/// `#[inline(never)]` for the reason [`show`] is: the DMA transaction futures
/// inside it are around a kilobyte each and must not land in [`run`]'s frame.
#[inline(never)]
#[allow(
    clippy::large_stack_frames,
    reason = "as `show`: the figure is the async state machine's, and the SPI \
    transaction futures dominate it — a windowed refresh writes the window \
    three times over (the update, then both banks)."
)]
async fn show_window(
    panel: &mut Panel,
    state: &mut PanelState,
    window: &PartialFrame,
) -> Option<RefreshMode> {
    if *state != PanelState::Ready {
        return None;
    }

    if let Err(error) = panel.display_partial_frame(window, RefreshMode::Fast).await {
        // The same error path `show` takes, and it has to be: a controller that
        // failed mid-window is in an unknown state, and dropping to `Fresh` is
        // what makes the next render re-run `init_bw` and repaint all of it.
        warn!("display: window refresh failed ({})", Debug2Format(&error));
        *state = PanelState::Fresh;
        return None;
    }

    debug!("display: stage window on the glass");
    Some(RefreshMode::Fast)
}
