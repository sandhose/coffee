//! The e-paper stats display: what reaches the glass, and when.
//!
//! DISPLAY.md is the design; this module is that design with the numbers
//! filled in. It owns one task, which owns the panel, a 16.8 KiB [`BwFrame`]
//! and a 32.8 KiB [`Gray4Frame`] — one buffer per panel mode, because which of
//! the two a screen is drawn in is a property of the screen ([`mode_of`]) —
//! and it reads the rest of the firmware through the seams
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
//! # The three screens that take the glass without being asked
//!
//! [`Screen::Provisioning`], [`Screen::Care`] and [`Screen::Brewing`], and they
//! are the reason the cycle is not the whole story. All three appear because
//! the *board* decided something was worth looking at, and all three are
//! outside [`Screen::next`] — nothing in the cycle leads to any of them.
//!
//! They differ in how they end. Provisioning never does: a board asking to be
//! given a network keeps asking, so [`home`] moves with it. A brew ends by
//! itself, so the brewing screen carries its own two deadlines
//! ([`BREW_DONE_BEAT`] once the coffee is in the cup, [`BREW_SCREEN_MAX`] as
//! the backstop for a brew that never admits to finishing) and hands the glass
//! back to [`home`] on its own. A care programme ends by itself too, and the
//! linger that shows the finished one is the tracker's rather than the panel's:
//! [`coffee_core::care::Programme::Done`] stays published for
//! [`DONE_LINGER_SECS`](coffee_core::care::DONE_LINGER_SECS), so this screen
//! draws the end of the programme and leaves on the idle that follows it, with
//! [`CARE_SCREEN_MAX`] behind that as the backstop.
//!
//! Provisioning outranks both, for the reason it outranks anything: a board
//! that cannot join a network has a problem somebody must fix, and a machine
//! busy with itself does not. Care over brewing is a tie-break and decides
//! nothing — the machine cannot pour a coffee and descale itself at the same
//! time, and the wire says so.
//!
//! A brew or a programme the reader navigates away from — a BOOT press, and for
//! a brew a card at the reader as well — is *dismissed*: that brew, or that
//! programme, never takes the glass again, and only the next one may. Otherwise
//! pressing BOOT during a pour would be a button that undoes itself a second
//! later.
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
//! Nine inputs, one deadline. The task selects on the publish watch, the
//! reader watch, the setup watch, the brew watch, the care watch, the status
//! watch, the clock watch, the button queue and a timer — the first six share
//! an arm, for the reason [`run`] gives there — and every path ends in *arming*
//! a redraw rather than performing one:
//!
//! - a publish arms one [`PUBLISH_DEBOUNCE`] out — [`GRAY_PUBLISH_DEBOUNCE`]
//!   instead while a 4-gray screen is up, because every redraw there is a
//!   ~2.5 s flash rather than a quiet DU one — and further publishes inside
//!   that window do not re-arm it — a morning rush is one update, one flash;
//! - a brew arms one immediately and, while [`Screen::Brewing`] is up, keeps
//!   arming one every [`BREW_TICK`]; a care programme does the same, at the
//!   slower [`CARE_TICK`] and while [`Screen::Care`] is up — the two animated
//!   screens on this panel, and the only place the schedule is a frame rate
//!   rather than a debounce;
//! - a change in [`crate::nfc`]'s published state arms one [`SCAN_DEBOUNCE`]
//!   out, which covers a card, a reader that failed to start and a reader that
//!   stopped answering alike;
//! - a change in the published [`SystemStatus`] — the level the status LED
//!   renders, and the only signal here that a *person* has already seen react —
//!   arms one [`STATUS_DEBOUNCE`] out, on every screen and in either mode. It is
//!   what makes "the LED went orange" and "the glass says so" the same event
//!   rather than two events forty seconds apart;
//! - the alert mask is polled every [`ALERT_POLL`] and a change that survives
//!   two consecutive polls arms one [`ALERT_DEBOUNCE`] out — again
//!   [`GRAY_PUBLISH_DEBOUNCE`] on a 4-gray screen — which is what carries the
//!   detail the status watch cannot: the advisory [`AlertKind::Info`] bits ("no
//!   beans", "descale due"), and a blocking bit coming or going while another
//!   one holds the aggregate at [`SystemStatus::MachineAlert`]. Slow on purpose:
//!   that mask flickers seventeen times in twelve minutes around a brew, and
//!   none of those may cost a flash;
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
//! # Two panel modes, one per screen
//!
//! Which of the panel's two modes a screen is drawn in is a property of the
//! screen and of nothing else ([`mode_of`]). The two the kitchen looks at for
//! hours — [`Screen::Dashboard`] and [`Screen::Status`] — are drawn in the
//! real four-level [`Mode::Gray4`], where the shadows, lips and hairlines
//! DISPLAY.md calls the furniture are actual greys instead of paper. (Trays used
//! to be on that list; the footer's Faint one is gone — see `dashboard`'s
//! "Where the greys go", which now ends at hairlines, shadows and lips, none of
//! them with type sitting on top.) The four that have somebody standing in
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
//! a different *shape* of refresh rather than a different waveform: a tick that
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
//! every driver error is logged and retried from a fresh init on the next
//! render rather than ending the task.

use coffee_core::brew::Brew;
use coffee_core::care::Programme;
use coffee_core::clock::Uptime;
use coffee_core::history::{TICKER_LEN, WeekdayStat};
use coffee_core::snapshot::MachineId;
use coffee_core::time::{self, SECS_PER_HOUR};
use coffee_l10n::L10n;
use defmt::{Debug2Format, debug, info, warn};
use embassy_embedded_hal::shared_bus::asynch::spi::SpiDeviceWithConfig;
use embassy_futures::select::{Either4, Either6, select4, select6};
use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, NoopRawMutex};
use embassy_sync::watch::{self, Watch};
use embassy_time::{Delay, Duration, Instant, Timer};
use coffee_screens::view::{
    BREWING_TITLE, Band, BrewingView, CARE_TITLE, CareKind, CareStep, CareView, Cell, NFC_TITLE,
    NfcView, ProvisioningView, SETUP_TITLE, STATUS_TITLE, SetupReason, Status, StatusView, View,
};
use coffee_screens::{brewing, care, dashboard, nfc, provisioning, status};
use epd3in7::{BwFrame, Epd3in7, Gray4Frame, Mode, PartialFrame, RefreshMode, Rotation};
use esp_hal::Async;
use esp_hal::gpio::{Input, Output};
use esp_hal::spi::master::SpiDmaBus;
use jura_protocol::status::{AlertKind, alert_ef562};

use crate::status::SystemStatus;
use crate::{BUILD_ID, VERSION, clock, config, history, metrics, net, ota, storage};

mod qr;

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

/// How far out a publish arms a redraw, while the current screen is drawn in
/// [`Mode::Bw`] ([`mode_of`]). Further publishes inside the window do not
/// re-arm it, so a burst coalesces into one update. The board is
/// mains-powered and a Fast/DU refresh is cheap, so this is kept short: the
/// brewing screen — the only [`Mode::Bw`] screen a publish reaches; [`Nfc`]
/// and [`Provisioning`] arm their own redraws elsewhere — reacts within
/// seconds of a counter publish rather than sitting on one for minutes.
///
/// [`GRAY_PUBLISH_DEBOUNCE`] is this same debounce's other half, for the two
/// screens [`mode_of`] draws in [`Mode::Gray4`]. Which of the two applies is
/// read from `mode_of(screen)` fresh at arm time, never stored — see the
/// call site in [`run`] and [`redraw_debounce`] for why a screen switch
/// between a publish and its deadline cannot leave the two disagreeing.
///
/// [`Nfc`]: Screen::Nfc
/// [`Provisioning`]: Screen::Provisioning
const PUBLISH_DEBOUNCE: Duration = Duration::from_secs(5);

/// How far out a publish, or a held alert change, arms a redraw while the
/// current screen is drawn in [`Mode::Gray4`] — [`Screen::Dashboard`] or
/// [`Screen::Status`] ([`mode_of`]).
///
/// Every 4-gray redraw is the panel's ~2.5 s GC flash: 4-gray has one
/// waveform and it is that one (see the module docs' "Two panel modes"
/// section) — there is no DU refresh to make a quiet update out of, the way
/// [`PUBLISH_DEBOUNCE`]'s five seconds assumes. Five seconds was tuned for
/// screens where that duration buys a cheap Fast refresh; on the two the
/// kitchen looks at for hours, it would mean chaining a flash to every
/// counter publish in a morning rush. Thirty seconds instead: a burst of
/// publishes (or alert-mask changes) on a gray screen must coalesce into one
/// flash every half a minute, not one every five seconds. [`REDRAW_FLOOR`] is
/// unaffected by any of this — it bounds staleness, not this debounce.
const GRAY_PUBLISH_DEBOUNCE: Duration = Duration::from_secs(30);

/// How often the alert mask is sampled. This also doubles as the display
/// task's idle wake period — the wake deadline is `due.min(next_poll)` — so
/// the task now wakes every 5 s for a cheap snapshot compare. The
/// two-consecutive-polls alert hold (see [`ALERT_DEBOUNCE`]) costs about
/// twice this, which is the point: "fill water" should reach the glass while
/// the person is still standing at the machine.
const ALERT_POLL: Duration = Duration::from_secs(5);

/// How far out a *held* alert change arms a redraw while the current screen
/// is drawn in [`Mode::Bw`] — short, because the reader of an alert is
/// standing at the machine. [`GRAY_PUBLISH_DEBOUNCE`] takes over on a
/// [`Mode::Gray4`] screen, for the same reason it takes over from
/// [`PUBLISH_DEBOUNCE`]: a badge is still worth a redraw, just not a flash
/// for every mask change the poll's own two-consecutive-polls hold lets
/// through.
const ALERT_DEBOUNCE: Duration = Duration::from_secs(5);

/// How far out a change in the published [`SystemStatus`] arms a redraw — the
/// arm the status LED and the glass share.
///
/// Three seconds, and deliberately **not** routed through [`redraw_debounce`]:
/// this is the one debounce a 4-gray screen does not get to stretch to
/// [`GRAY_PUBLISH_DEBOUNCE`]. The complaint it answers is exactly that stretch —
/// a blocking alert lit the LED at once and took the alert poll's two
/// consecutive samples plus a thirty-second gray window (up to forty seconds) to
/// reach the dashboard, so a person read "the machine is fine" off the panel
/// while the LED beside it said otherwise. A publish is bookkeeping nobody is
/// waiting for; a status change is the one event on this task somebody has
/// already *seen*.
///
/// Not zero either, for two reasons that both point at three seconds. A 4-gray
/// render is a ~2.5 s flash, so nothing shorter is perceptible next to the LED —
/// the redraw would still be settling. And [`SystemStatus`] moves in short runs:
/// a session teardown publishes `Scanning` immediately after clearing
/// `connected`, and the way back up walks `Scanning` → `Connecting` →
/// `Connected` with a GATT handshake between the last two. Three seconds draws
/// the end of such a run once instead of drawing each step of it, which is the
/// same bargain [`CLOCK_DEBOUNCE`] makes for the same duration.
///
/// # How this composes with the alert poll
///
/// The two mechanisms overlap on purpose and cannot compound, because [`arm`] is
/// earliest-wins and a render *consumes* the pending deadline (`armed = None`):
///
/// - **Status change while a gray publish/alert window is pending.** The poll
///   armed `now + 30 s`; the status change arms `now + 3 s`, which wins. The
///   render at +3 s draws everything that has moved — the publish's counters
///   too — and clears the arm; it does not draw at +3 s *and* again at +30 s.
///   The cost of a status change is therefore at most one extra flash, never a
///   pair.
/// - **The poll's hold coming due after a status-driven render.** `stable !=
///   held` fires whenever it fires and arms its own `now + 30 s` from there, so
///   the advisory half of the strip keeps its own budget. A status change does
///   not shorten that window for the *next* publish; it only pre-empts the
///   pending one it happens to overlap.
/// - **The hold mid-flight when the status changes.** A blocking flip would
///   otherwise be armed by this and still draw the *old* mask, because the badge
///   strip's content is `held` and `held` is up to two polls behind — so the
///   status arm collapses the hold onto a fresh sample before arming (see
///   [`run`]). That is safe because the mask has already been trust-gated at
///   its source (`ble::session` publishes no alerts until its
///   `STATUS_TRUST_AFTER` settling window has passed) and because a status flip
///   is a single event, not the stream of info-level edges the hold exists for.
///
/// What keeps all of this from costing flashes it has not earned is the content
/// gate, not another timer: a status change the dashboard does not render —
/// `Scanning` → `Connecting` on a board nobody is standing at — hashes to the
/// same [`Stamp`] and is skipped outright. The screens that *do* show it (the
/// state row on [`Screen::Status`], the badge strip and the band's link mark on
/// the dashboard) are the screens that should.
const STATUS_DEBOUNCE: Duration = Duration::from_secs(3);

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
/// One second, which is the session's idle poll cadence; a pour is now sampled
/// twice that fast, and this deliberately does not follow it. What a faster poll
/// buys is a *value* that moves sooner, and a value that moved already wakes
/// this loop through the brew watch — an animation frame twice a second buys
/// nothing but partial refreshes, and the stamp gate would throw most of them
/// away anyway (the DU refresh alone costs ~0.5 s).
const BREW_TICK: Duration = Duration::from_secs(1);

/// Longest [`Screen::Care`] may hold the glass, whatever the tracker says.
///
/// Eighty minutes, against a tracker that already abandons a programme that
/// never ends after [`coffee_core::care::MAX_PROGRAMME_SECS`] (seventy-five),
/// and a descale that takes forty. Like [`BREW_SCREEN_MAX`] it is therefore not
/// the normal way this screen ends: it is the backstop for a link that drops
/// mid-programme, so that no further sample — not even the idle one — ever
/// arrives to say the descale is over.
const CARE_SCREEN_MAX: Duration = Duration::from_secs(80 * 60);

/// The care screen's frame period.
///
/// Three seconds, where the brewing screen's is one, because the two screens
/// are watched for different lengths of time and say things that move at
/// different speeds. A descale takes about forty minutes and both figures on
/// this screen are drawn in whole minutes, so a 1 Hz tick would buy nothing but
/// partial refreshes — some two and a half thousand of them per programme.
///
/// What is left to animate is the scene and the checklist's marker, and
/// [`CareView`] paces both off this tick: it holds a picture for three of them
/// and blinks the marker on alternate ones. At three seconds that is a frame
/// every nine — about as often as somebody walking past would notice one move —
/// and a blink slow enough to read as a blink rather than as a flicker. The
/// effective period is nearer 3.5 s, the DU refresh's half second on top; see
/// [`show_window`].
const CARE_TICK: Duration = Duration::from_secs(3);

/// Fast refreshes between two flashing full ones (driver's hygiene note).
const FULL_EVERY: u32 = 5;

/// Longest a fast refresh may follow the last full one.
const FULL_AFTER: Duration = Duration::from_secs(60 * 60);

/// Windowed animation ticks between two full-screen refreshes.
///
/// The animated screens' own hygiene bound, and deliberately *not*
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
/// in [`run`]'s render match, and one composition module beside [`dashboard`],
/// [`status`], [`nfc`], [`brewing`] and [`care`]; every match is exhaustive, so
/// the compiler names each place that still has to grow.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Screen {
    /// The brew statistics — DISPLAY.md's screen, drawn by [`dashboard`].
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
    /// A descale or a clean as it happens, drawn by [`care`]. Selected by the
    /// board on the same terms a brew is, and it outranks one: the machine
    /// makes nothing for the forty minutes this is up, which is the fact
    /// somebody walking in with a mug needs.
    Care,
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
    /// [`run`]). [`Screen::Care`] leaves the same way and dismisses the
    /// programme the same way.
    const fn next(self) -> Self {
        match self {
            Self::Dashboard | Self::Provisioning => Self::Status,
            Self::Status => Self::Nfc,
            Self::Nfc | Self::Brewing | Self::Care => Self::Dashboard,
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
            Self::Care => "care",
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

/// Which panel mode a screen is drawn in.
///
/// The whole of the two-mode decision, in one total match, and deliberately a
/// function of the screen and nothing else: no counter, no deadline and no
/// hardware state feeds into it, so "which mode is the panel in" is always
/// answerable from "which screen is up" — which is what lets [`run`] pick the
/// buffer after the render match rather than threading a mode out of every arm.
///
/// The split is the panel's, not a taste: [`Mode::Gray4`] has one waveform, the
/// flashing GC one, and neither DU nor a partial window. The screens that get
/// it are the ones nobody is waiting in front of and that hold the glass for
/// hours, where two and a half seconds once every few minutes buys real greys
/// under the furniture. The screens that do not are the ones where a person is
/// watching the panel — a card just presented, a hotspot to join, coffee coming
/// out of a spout at 1 Hz, a machine working its way through a descale — and
/// every one of those is built out of exactly the two things 4-gray cannot do.
const fn mode_of(screen: Screen) -> Mode {
    match screen {
        Screen::Dashboard | Screen::Status => Mode::Gray4,
        Screen::Nfc | Screen::Provisioning | Screen::Brewing | Screen::Care => Mode::Bw,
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

// -- the refresh gate ---------------------------------------------------------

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
        volume_today_ml: summary.and_then(|s| s.volume_today_ml),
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
    // honest reading is "nobody brewed, over the hours we watched" — and the
    // card can now say exactly that, because the figure is a plain count and
    // the caption carries the day's one hedge: a `0` under "brews today" when
    // the board watched the whole day, and a `0` under "N h missed" when it did
    // not (see `dashboard::today_metric` and `today_caption` — the old `~`
    // prefix and the "N h observed" caption are both gone). The alternative is a
    // `-` on a board that has been watching an empty kitchen all morning and
    // knows perfectly well what it saw.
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
    // The 4-gray buffer for the two screens `mode_of` sends there: 280 / 4 = 70
    // bytes per native row over 480 rows, so 32.8 KiB beside the `BwFrame`'s
    // 16.8 and the stage's 8.4 — 58 KiB of the 160 KiB heap, held for the life
    // of the task. This buffer is why that heap is 160 and not 128 KiB; see
    // `main`'s `heap_allocator!` calls for what paid for the difference.
    //
    // Two buffers rather than one converted at push time, and the same
    // rotation as the `BwFrame` above so that a screen composes identically
    // whichever it is drawn into (every screen draw is generic over the frame;
    // see `coffee_screens`). Allocated here, at task start, for the reason the
    // `BwFrame` and the stage are: this is the least fragmented the heap will
    // ever be, and a failure to find 32 KiB two hours in would take the
    // dashboard away rather than a screen nobody was looking at.
    let mut gray = Gray4Frame::with_rotation(Rotation::Rotate90);
    // The brewing screen's animated band, as its own small buffer: 176 / 8 =
    // 22 bytes per native row over 480 rows, so 10 560 bytes beside the frame's
    // 16.8 KiB, against a 160 KiB heap (`main`'s two `heap_allocator!` calls).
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
    //
    // Both halves of this one are used, unlike the reader's: the status screen
    // renders from `try_get` at draw time, *and* the schedule waits on
    // `changed()` below, which is what puts the panel on the same signal the
    // status LED is on.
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
        // Same bargain, and it now costs the schedule as well as the row: the
        // status screen's state row degrades to "unknown", and a blocking alert
        // or a link coming and going falls back to the alert poll and the redraw
        // floor — the pre-`STATUS_DEBOUNCE` behaviour, i.e. up to forty seconds
        // rather than three. Everything else on the glass is unaffected.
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

    // The care programme being drawn, kept for the reason `brew` is: the watch's
    // published value is the view, and `Programme::Done` has to stay on the
    // glass for as long as the tracker goes on publishing it.
    let mut programme = crate::care::snapshot();
    // When the care screen was entered. One piece of state where the brewing
    // screen has two, because it does both jobs: it is the origin `care_beat`
    // counts the animation's ticks from, and it is what `CARE_SCREEN_MAX` is
    // measured against. A programme needs no equivalent of `BREW_DONE_BEAT` —
    // the linger that shows the finished one is the tracker's.
    let mut care_since: Option<Instant> = None;
    // The `since` of a programme the reader has pressed away, on the same terms
    // as `dismissed` above and for the same reason.
    let mut care_dismissed: Option<Uptime> = None;
    // What the reader looked like the last time this task considered it.
    // Compared rather than remembered as a flag, so a card that lands while a
    // refresh is on the wire is still noticed on the next pass round the loop.
    let mut last_attention = Attention::of(&crate::nfc::snapshot());

    // The alert strip's two-poll hold: `seen` is the previous poll and `held`
    // is the intersection, i.e. exactly the bits that have survived both.
    let mut seen = 0u64;
    let mut held = 0u64;
    let mut next_poll = Instant::now();
    // The last published [`SystemStatus`] this task has acted on.
    //
    // Compared rather than trusted-as-a-notification, exactly as
    // `last_attention` is for the reader, and here it is not an optimisation but
    // the difference between a wake and a stampede: `crate::status` is a *level*
    // and `ble::session::publish_status` republishes it at the end of every
    // status read, so the watch fires once a second for the whole life of a
    // session with the same value in it. What this task means by "the status
    // changed" is the value moving.
    //
    // Seeded from the receiver rather than left `None` so that `main`'s
    // `Booting` — or whatever the radios have published by the time this task is
    // spawned — is not re-reported as a change on the first pass. The first
    // frame goes up regardless (`armed` below starts at zero).
    let mut last_state = system.as_mut().and_then(|receiver| receiver.try_get());
    // Armed at zero so the first frame goes up immediately.
    let mut armed = Some(Instant::now());

    info!(
        "display: 480x280, 4-gray dashboard and status, B/W elsewhere, redraw floor {} s",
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
        // moved, arm a redraw", and they differ only in how far out and in
        // whether the screen should come to meet it. The other three arms of the
        // outer select — the clock, the button and the deadline — are a
        // different sentence.
        let upstream = async {
            match select6(publish, scan, setup, brewed, cared, state).await {
                Either6::First(()) => Woke::Publish,
                Either6::Second(()) => Woke::Scan,
                Either6::Third(reason) => Woke::Provisioning(reason),
                Either6::Fourth(update) => Woke::Brew(update),
                Either6::Fifth(update) => Woke::Care(update),
                Either6::Sixth(state) => Woke::Status(state),
            }
        };

        match select4(upstream, step, presses.receive(), Timer::at(wake)).await {
            // Arming takes the *earlier* of the two deadlines, which is what
            // gives a publish its debounce for free: a second publish inside
            // the window asks for `now + <debounce>`, which is always later
            // than what the first one asked for, so the window does not
            // recede. A burst of publishes inside the window is one update —
            // and, while a 4-gray screen is up, one flash rather than one
            // every five seconds (`redraw_debounce`, `GRAY_PUBLISH_DEBOUNCE`).
            Either4::First(Woke::Publish) => {
                arm(
                    &mut armed,
                    Instant::now() + redraw_debounce(screen, PUBLISH_DEBOUNCE),
                );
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
                    // A brew nobody is showing yet. Provisioning outranks it, a
                    // care programme outranks it, and so does a reader who has
                    // already said no to this particular brew.
                    Brew::Active { since, .. } if screen != Screen::Brewing => {
                        if provisioning.is_none()
                            && !programme.running()
                            && dismissed != Some(since)
                        {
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
            // The care tracker moved, and the arm is the brew one's twin: the
            // new value is stored first because the render reads it, and every
            // path arms for *now*, because a step changing is the machine asking
            // the operator for something.
            Either4::First(Woke::Care(update)) => {
                let now = Instant::now();
                programme = update;
                match update {
                    // A programme nobody is showing yet. Provisioning outranks
                    // it, and so does a reader who has already pressed this
                    // particular programme away.
                    Programme::Running { since, .. } if screen != Screen::Care => {
                        if provisioning.is_none() && care_dismissed != Some(since) {
                            // A pour and a programme cannot overlap on the wire,
                            // so this is a tie-break rather than a contest — but
                            // if one is somehow on the glass its deadline has to
                            // go with it, or it would take the care screen away
                            // in the middle of a descale.
                            if screen == Screen::Brewing {
                                dismissed = brew.started();
                                brew_leave = None;
                            }
                            screen = Screen::Care;
                            // Not an auto-return: this screen leaves when the
                            // tracker says the programme is over, and
                            // `CARE_SCREEN_MAX` past this instant if it never
                            // does.
                            return_at = None;
                            care_since = Some(now);
                            arm(&mut armed, now);
                            announce.send(screen);
                            info!("display: care programme started, screen -> {}", screen.name());
                        }
                    }
                    // Already up: a step moved, and the frame saying so should
                    // not wait for the animation's next tick.
                    Programme::Running { .. } => arm(&mut armed, now),
                    // Over. The screen says so for as long as the tracker keeps
                    // publishing it — `DONE_LINGER_SECS`, a minute — which is
                    // what puts the finished checklist in front of whoever has
                    // to come back and put the tray in.
                    Programme::Done { .. } if screen == Screen::Care => arm(&mut armed, now),
                    // The linger expired, or the tracker gave up on a programme
                    // that never ended. Either way there is nothing left to
                    // draw.
                    Programme::Idle if screen == Screen::Care => {
                        screen = home(provisioning);
                        care_since = None;
                        arm(&mut armed, now);
                        announce.send(screen);
                        debug!("display: care programme over, back to {}", screen.name());
                    }
                    Programme::Done { .. } | Programme::Idle => {}
                }
                continue;
            }
            // The signal the status LED runs on, and now the glass with it. This
            // is the arm that answers "the LED went orange the moment the machine
            // said so, and the panel took most of a minute to agree".
            //
            // The value, not the notification, is the event: see `last_state` for
            // why (a live session republishes the same level once a second).
            Either4::First(Woke::Status(state)) => {
                if last_state == Some(state) {
                    continue;
                }
                last_state = Some(state);
                let now = Instant::now();
                // Collapse the alert strip's two-poll hold onto the mask as it
                // stands right now, and do it here rather than leaving it to the
                // poll below.
                //
                // Without this the arm would be honest and useless on the
                // dashboard: the badge strip draws `held`, `held` is up to two
                // `ALERT_POLL`s behind the bit that just lit the LED, so the
                // redraw three seconds from now would hash identically to the
                // frame already on the glass and be skipped — the whole
                // forty-second delay, minus nothing.
                //
                // It does not weaken the hold, because the hold is not what makes
                // this mask trustworthy: `ble::session` publishes no alerts at all
                // until its `STATUS_TRUST_AFTER` window has passed, precisely so
                // the dongle's stale opening snapshot never reaches anybody (and
                // `SystemStatus::MachineAlert` is computed from that same trusted
                // read). What the hold is for is the *stream* of info-level edges
                // a brew produces — seventeen in twelve minutes, measured — and a
                // status flip is not one of those: `SystemStatus` is a coarse
                // level that moves a handful of times an hour on a healthy board.
                // `seen` moves with `held` so the next poll differences against
                // what was actually promoted rather than re-firing on it.
                let mask = badge_worthy(metrics::snapshot().alerts.unwrap_or(0));
                seen = mask;
                held = mask;
                arm(&mut armed, now + STATUS_DEBOUNCE);
                debug!("display: status -> {}, redrawing shortly", state);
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
                // And the same for a programme, which needs it more: the care
                // watch publishes on every step, so a press that only moved the
                // screen on would be undone by the next one — minutes later, on
                // a screen nobody was expecting back.
                if screen == Screen::Care {
                    care_dismissed = programme.started();
                    care_since = None;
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
        // The badge strip's detail: bits that survive two consecutive polls. It
        // is no longer the *only* way a badge reaches the glass — a status change
        // collapses this hold onto a fresh sample and arms a short redraw of its
        // own — so what is left to this poll is what a `SystemStatus` cannot say:
        // the advisory `Info` bits, and a blocking bit moving while another holds
        // the aggregate at `MachineAlert`. The two do not fight, because `arm` is
        // earliest-wins and a render consumes the pending deadline;
        // `STATUS_DEBOUNCE` walks through every case of the overlap.
        if now >= next_poll {
            next_poll = now + ALERT_POLL;
            let mask = badge_worthy(metrics::snapshot().alerts.unwrap_or(0));
            let stable = mask & seen;
            seen = mask;
            if stable != held {
                debug!("display: alert mask held at {=u64:#x}", stable);
                held = stable;
                arm(&mut armed, now + redraw_debounce(screen, ALERT_DEBOUNCE));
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

        // The care screen's ceiling, and the only deadline it has: the ordinary
        // way out is the tracker's own idle, so this fires for a programme that
        // stopped being published at all — a link that dropped mid-descale.
        // Re-armed and looped like the two deadlines above it.
        if screen == Screen::Care && care_since.is_some_and(|at| now >= at + CARE_SCREEN_MAX) {
            care_since = None;
            screen = home(provisioning);
            return_at = None;
            arm(&mut armed, now);
            announce.send(screen);
            debug!("display: care programme unheard from, back to {}", screen.name());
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
        // twenty minutes later. Arming first costs one wake per tick, on the
        // two screens that animate and on nothing else.
        match screen {
            Screen::Brewing => arm(&mut armed, now + BREW_TICK),
            Screen::Care => arm(&mut armed, now + CARE_TICK),
            _ => {}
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
                    Band::of(None, connected, machine_age, band_now_unix, band_bars, band_sim),
                    held,
                    machine_total,
                )
                .await;
                let stamp = Stamp::new(Screen::Dashboard, view.content(), now);
                if painted == Some(stamp) {
                    continue;
                }
                // Into the 4-gray buffer, and by exactly the same call that
                // used to fill the black-and-white one: the screen is generic
                // over the frame, so the mode is chosen here and nowhere in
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
                let Some(reason) = provisioning else {
                    screen = Screen::Dashboard;
                    announce.send(screen);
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
            // `stage` and pushed as a partial window, which is 8.4 KiB of SPI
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
                    band: Band::of(
                        Some(BREWING_TITLE),
                        connected,
                        machine_age,
                        band_now_unix,
                        band_bars,
                        band_sim,
                    ),
                    brew,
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
                        // Deliberately without touching `fast_since_full` or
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
                let (Some(kind), Some(step)) = (programme.kind(), programme.step()) else {
                    screen = home(provisioning);
                    announce.send(screen);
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
                    beat: care_beat(care_since, now),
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
            Mode::Bw => Surface::Bw(&frame),
            Mode::Gray4 => Surface::Gray4(&gray),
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
            // flash. Saying `Full` here is not a policy choice dressed up as
            // one — it is what `display_gray4` is going to do whatever it is
            // handed, and `show` reports the same back.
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

/// Which of the six watches sharing [`run`]'s first `select6` arm fired.
///
/// Named variants rather than a bare `Either` at the match site: `First` and
/// `Second` nested two deep read as an index into nothing, and these want
/// visibly different handling — two arm a debounce, one may change which
/// screen is up, one takes the glass outright and two both change the screen
/// and carry the value that screen draws.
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
    /// The care tracker published a new state ([`crate::care::receiver`]),
    /// carrying it. [`Woke::Brew`]'s twin in every respect, including that the
    /// payload is the view model.
    Care(Programme),
    /// [`crate::status`] published a system status ([`crate::status::receiver`]),
    /// carrying it — a blocking alert flipping, a link coming or going, a
    /// refresh going stale. The payload is carried for one reason only: this
    /// watch republishes the same level once a second while a session is up, so
    /// the arm has to compare values to find out whether anything happened (see
    /// [`STATUS_DEBOUNCE`] and `last_state` in [`run`]).
    Status(SystemStatus),
}

/// Ask for a redraw no later than `at`.
///
/// Earliest-wins, and every path into the schedule goes through it: an alert
/// that comes up while a publish is waiting out its two minutes must not have
/// to wait for it, and a publish must never push an already-armed redraw
/// further out.
///
/// That same earliest-wins rule is what makes [`redraw_debounce`] safe to
/// read fresh at every call rather than fix once per redraw: a publish that
/// arrives while [`Screen::Dashboard`] is up arms `now +
/// GRAY_PUBLISH_DEBOUNCE`, and if the reader presses BOOT to
/// [`Screen::Brewing`] before that deadline, the press's own `arm(&mut
/// armed, now)` (see [`run`]) wins outright — `now` is always earlier. The
/// pending deadline never fires *as* the wrong duration for the wrong
/// screen; it only ever fires as "redraw whatever is up right now", which is
/// what every arm here already means.
fn arm(armed: &mut Option<Instant>, at: Instant) {
    *armed = Some(armed.map_or(at, |already| already.min(at)));
}

/// Which debounce a publish, or a held alert change, should arm — read from
/// which screen is up *right now*, not from which one was up when the event
/// that is arming a redraw fired.
///
/// One function rather than the same `match mode_of(screen)` inlined at both
/// call sites ([`run`]'s `Woke::Publish` arm and its alert-poll block), so
/// the rule — 4-gray screens get [`GRAY_PUBLISH_DEBOUNCE`], everything else
/// gets whichever black-and-white debounce the caller is arming
/// ([`PUBLISH_DEBOUNCE`] or [`ALERT_DEBOUNCE`]) — is stated once. See
/// [`arm`] for why reading `screen` at arm time rather than freezing it is
/// safe even though the screen can change before the deadline: earliest-wins
/// arming means a later switch either fires sooner (and redraws the new
/// screen, correctly) or not before this deadline (and the redraw was for
/// this screen after all).
const fn redraw_debounce(screen: Screen, bw: Duration) -> Duration {
    match mode_of(screen) {
        Mode::Gray4 => GRAY_PUBLISH_DEBOUNCE,
        Mode::Bw => bw,
    }
}

/// How many [`CARE_TICK`]s the care screen has been up for.
///
/// Counted off the instant the screen was entered rather than off the renders
/// since, so the scene keeps the pace the clock sets whatever the stamp gate
/// does with any one frame — and off the screen rather than off the programme,
/// which is what [`CareView::beat`] asks for: a descale the board joined twenty
/// minutes in starts its animation at the beginning rather than mid-stride.
fn care_beat(entered: Option<Instant>, now: Instant) -> u32 {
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
const fn care_kind(kind: coffee_core::care::Kind) -> CareKind {
    match kind {
        coffee_core::care::Kind::Descaling => CareKind::Descaling,
        coffee_core::care::Kind::Cleaning => CareKind::Cleaning,
        coffee_core::care::Kind::Unknown => CareKind::Unknown,
    }
}

/// The tracker's step, in the screen's own vocabulary. See [`care_kind`].
const fn care_step(step: coffee_core::care::Step) -> CareStep {
    match step {
        coffee_core::care::Step::Solution => CareStep::Solution,
        coffee_core::care::Step::TrayAndWater => CareStep::TrayAndWater,
        coffee_core::care::Step::Rinse => CareStep::Rinse,
        coffee_core::care::Step::Done => CareStep::Done,
    }
}

/// Whether the panel's RAM banks can be trusted as a diff base, and in which
/// mode.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PanelState {
    /// Never initialised, or the last attempt failed — needs an init, and the
    /// first refresh after it must be `Full` (init auto-fills both RAM banks
    /// with a fixed pattern, so there is nothing valid to diff against).
    Fresh,
    /// Initialised, awake, and both RAM banks hold what is on the glass — in
    /// this [`Mode`]. Against a frame wanting the other one this is worth
    /// exactly as much as [`PanelState::Fresh`]: the two init sequences differ
    /// by a single register, but only a reset gets from one to the other, and
    /// the reset wipes the banks.
    Ready(Mode),
}

/// A composed frame, and with it the mode the panel must be in to take it.
///
/// The one place the two buffers meet. [`show`] is a single function rather
/// than a pair because everything around the push — the init decision, the
/// error path back to [`PanelState::Fresh`], the mode it reports having run —
/// is the same for both, and only the two lines that stream the bytes differ.
#[derive(Clone, Copy)]
enum Surface<'a> {
    /// 1bpp: `display_bw` for a flash, `display_partial` for DU.
    Bw(&'a BwFrame),
    /// 2bpp: `display_gray4`, always a GC flash.
    Gray4(&'a Gray4Frame),
}

impl Surface<'_> {
    /// The panel mode this frame can be pushed in.
    const fn mode(self) -> Mode {
        match self {
            Self::Bw(_) => Mode::Bw,
            Self::Gray4(_) => Mode::Gray4,
        }
    }
}

/// Initialise the panel into `surface`'s mode if it is not already there, and
/// push `surface`.
///
/// Returns the refresh mode that actually ran, or `None` if the frame never
/// reached the glass. Every failure drops the panel back to
/// [`PanelState::Fresh`], so the next render re-runs the full init rather than
/// talking to a controller in an unknown state — which is also what makes a
/// panel that is plugged in halfway through a session start working on its own.
///
/// Three hardware facts shape this function, all learned on the panel (see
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
/// - A *mode* change is that same wake, spelled differently: the two init
///   sequences differ by one register but are reached only through a hardware
///   reset, so switching costs a second or two and wipes the diff base. Hence
///   `mode` being an argument the black-and-white path may still lose: an init,
///   whatever provoked it, forces the refresh that follows to `Full`.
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
    surface: Surface<'_>,
    mode: RefreshMode,
) -> Option<RefreshMode> {
    let mut delay = Delay;
    let want = surface.mode();

    // A panel that is not already in this frame's mode has to be reset into it,
    // and that leaves both RAM banks holding the init pattern rather than the
    // glass — so whatever the caller asked for, what runs next is `Full`.
    let mode = if *state == PanelState::Ready(want) {
        mode
    } else {
        let started = match want {
            Mode::Bw => panel.init_bw(&mut delay).await,
            Mode::Gray4 => panel.init_gray4(&mut delay).await,
        };
        if let Err(error) = started {
            warn!("display: panel init failed ({})", Debug2Format(&error));
            *state = PanelState::Fresh;
            return None;
        }
        // One line per re-init, and it is the only trace of the mode map there
        // is: a session that shows this on every screen change is the two-mode
        // panel working, and one that never shows it is a panel stuck in
        // whichever mode it booted into.
        info!("display: panel initialised for {}", Debug2Format(&want));
        RefreshMode::Full
    };

    let pushed = match surface {
        // No waveform argument to pass: 4-gray loads its own GC table, which is
        // why the `mode` above is not consulted here and `Full` is what this
        // reports back.
        Surface::Gray4(frame) => panel.display_gray4(frame.buffer()).await,
        Surface::Bw(frame) => match mode {
            RefreshMode::Full => panel.display_bw(frame.buffer(), RefreshMode::Full).await,
            fast => {
                panel
                    .display_partial(frame.buffer(), 0, 0, epd3in7::WIDTH, epd3in7::HEIGHT, fast)
                    .await
            }
        },
    };
    if let Err(error) = pushed {
        warn!("display: refresh failed ({})", Debug2Format(&error));
        *state = PanelState::Fresh;
        return None;
    }

    let ran = match surface {
        Surface::Gray4(_) => RefreshMode::Full,
        Surface::Bw(_) => mode,
    };
    *state = PanelState::Ready(want);
    debug!(
        "display: frame on the glass ({}, {})",
        Debug2Format(&want),
        Debug2Format(&ran)
    );
    Some(ran)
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
/// - **It refuses a panel that is not [`PanelState::Ready`] in [`Mode::Bw`].**
///   Every waveform a window can use drives the *difference* between the
///   controller's two RAM banks, and a `Fresh` panel's banks hold whatever the
///   init auto-filled them with. A `Gray4` panel is refused for a blunter
///   reason: the mode has no windowed refresh at all. [`show`] can rescue
///   either case by re-initialising and pushing a full frame; a window covering
///   one band of the glass cannot create a diff base for the rest of it, so it
///   declines and lets the caller do it properly.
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
    if *state != PanelState::Ready(Mode::Bw) {
        return None;
    }

    if let Err(error) = panel.display_partial_frame(window, RefreshMode::Fast).await {
        // The same error path `show` takes, and it has to be: a controller that
        // failed mid-window is in an unknown state, and dropping to `Fresh` is
        // what makes the next render re-run the init and repaint all of it.
        warn!("display: window refresh failed ({})", Debug2Format(&error));
        *state = PanelState::Fresh;
        return None;
    }

    debug!("display: stage window on the glass");
    Some(RefreshMode::Fast)
}
