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
//! into a driver whose `BUSY` pin reads low — see `bsp`'s pull-down, which
//! exists because the driver's busy wait deliberately has no timeout — and
//! every driver error is logged and retried from a fresh init on the next
//! render rather than ending the task.
//!
//! [`View`]: coffee_screens::view::View
//! [`StatusView`]: coffee_screens::view::StatusView
//! [`history::summary`]: crate::history::summary
//! [`history::with_detail`]: crate::history::with_detail
//! [`SystemStatus`]: crate::status::SystemStatus
//! [`SystemStatus::MachineAlert`]: crate::status::SystemStatus::MachineAlert

use coffee_core::brew::Brew;
use coffee_core::care::Programme;
use coffee_core::clock::Uptime;
use coffee_l10n::L10n;
use defmt::{debug, info, warn};
use embassy_embedded_hal::shared_bus::asynch::spi::SpiDeviceWithConfig;
use embassy_futures::select::{Either4, Either6, select4, select6};
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_time::{Duration, Instant, Timer};
use coffee_screens::view::{
    BREWING_TITLE, Band, BrewingView, CARE_TITLE, CareView, NFC_TITLE, NfcView, ProvisioningView,
    SETUP_TITLE, STATUS_TITLE, SetupReason,
};
use coffee_screens::{brewing, care, dashboard, nfc, provisioning, status};
use epd3in7::{BwFrame, Epd3in7, Gray4Frame, Mode, PartialFrame, RefreshMode, Rotation};
use esp_hal::Async;
use esp_hal::gpio::{Input, Output};
use esp_hal::spi::master::SpiDma;
use jura_protocol::status::{AlertKind, alert_ef562};

use crate::{clock, config, metrics, net};

mod data;
mod panel;
mod qr;
mod schedule;
mod screen;

use data::{build_dashboard, build_status, care_beat, care_kind, care_step, link};
use panel::{PanelState, Surface, show, show_window};
use schedule::{Attention, Stamp, Woke, arm, redraw_debounce};
use screen::{SCREENS, home, mode_of};
pub(crate) use screen::{Screen, screens};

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
///
/// [`SystemStatus`]: crate::status::SystemStatus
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
    // 16.8 and the stage's 8.4 — 58 KiB of the 160 KiB heap, held for the life
    // of the task. This buffer is why that heap is 160 and not 128 KiB; see
    // `bsp::init`'s `heap_allocator!` calls for what paid for the difference.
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
    // 16.8 KiB, against a 160 KiB heap (`bsp::init`'s two `heap_allocator!` calls).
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
