//! Which screen is up and when it is redrawn: the display's decisions, with no
//! frame, no lock and no panel in them.
//!
//! [`Director`] is fed every [`Input`] the display task wakes for and answers
//! with the selected [`Screen`], the next deadline and what to do now. The task
//! (`firmware::display`) owns the `select`, builds the views, draws the frames
//! and talks to the panel. Times are [`Uptime`], so the whole policy runs under
//! a host test's clock.
//!
//! # Screens, and the one button
//!
//! [`Screen`] is which of them is up, and it is display-task-local state: all
//! that leaves is whether the card screen is up, which the card reader paces its
//! RF duty cycle from. The button task turns a BOOT press into a queued event
//! and has no opinion beyond that; the display task drains the queue when it wakes and folds
//! however many presses it finds into that many [`Screen::next`] advances and
//! one redraw — pressing three times is one refresh, not three.
//!
//! A card presented to the reader also selects [`Screen::Nfc`], on exactly the
//! terms a press does — same arming, same [`AUTO_RETURN`] — because somebody
//! holding a card at the board is asking the same question a press asks. Only
//! a card does that: the reader publishes on its own failures and retries too
//! (see [`Attention`]), and those arm a redraw without touching which
//! screen is up.
//!
//! # The three screens that take the glass without being asked
//!
//! [`Screen::Provisioning`], [`Screen::Care`] and [`Screen::Brewing`], and they
//! are the reason the cycle is not the whole story. All three appear because
//! the board decided something was worth looking at, and all three are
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
//! a brew a card at the reader as well — is dismissed: that brew, or that
//! programme, never takes the glass again, and only the next one may. Otherwise
//! pressing BOOT during a pour would be a button that undoes itself a second
//! later.
//!
//! A switch is the one thing that always reaches the glass: the redraw gate
//! carries the screen, so identical content on a different screen is still a change,
//! and the refresh that follows is forced to a flashing full one (the
//! esp32-epaper "entering" rule — a DU diff between two unrelated screens is
//! what leaves the previous one ghosting under the new one). Everything else
//! about the schedule below is unchanged by which screen is up.
//!
//! [`AUTO_RETURN`] then brings any other screen back to
//! [`Screen::Dashboard`] on its own.
//!
//! # When the glass is refreshed
//!
//! Nine inputs, one deadline. Eight kinds of [`Input`] arm a redraw rather than
//! performing one, and only the ninth, [`Input::Deadline`], asks for a draw:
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
//! - a change in the card reader's published state arms one [`SCAN_DEBOUNCE`]
//!   out, which covers a card, a reader that failed to start and a reader that
//!   stopped answering alike;
//! - a change in the published [`SystemStatus`] — the level the status LED
//!   renders, and the only signal here that a person has already seen react —
//!   arms one [`STATUS_DEBOUNCE`] out, on every screen and in either mode. It is
//!   what makes "the LED went orange" and "the glass says so" the same event
//!   rather than two events forty seconds apart;
//! - the alert mask is polled every [`ALERT_POLL`] and a change that survives
//!   two consecutive polls arms one [`ALERT_DEBOUNCE`] out — again
//!   [`GRAY_PUBLISH_DEBOUNCE`] on a 4-gray screen — which is what carries the
//!   detail the status watch cannot: the advisory [`AlertKind::Info`] bits ("no
//!   beans", "descale due"), and a blocking bit coming or going while another
//!   one holds the aggregate at [`SystemStatus::MachineAlert`]. Slow because
//!   that mask flickers seventeen times in twelve minutes around a brew, and
//!   none of those may cost a flash;
//! - while [`Screen::Status`] is up, the same poll compares the network facts
//!   that screen draws ([`Network`]) and a change arms one
//!   [`NETWORK_DEBOUNCE`] out; on every other screen a change only updates
//!   the comparison;
//! - a clock step arms one immediately, because the date, every ticker stamp
//!   and both day windows appear at once when it lands;
//! - a BOOT press arms one for now, because the reader is standing there
//!   with their finger on the button;
//! - and [`REDRAW_FLOOR`] bounds how stale the "updated HH:MM" stamp and the
//!   ages beside it can get.

use core::time::Duration;

use coffee_core::brew::Brew;
use coffee_core::care::Programme;
use coffee_core::clock::Uptime;
use coffee_core::reader::{Health, State};
use coffee_core::status::SystemStatus;
use jura_protocol::status::{AlertKind, alert_ef562};

use crate::view::{Network, SetupReason};

// -- the schedule ------------------------------------------------------------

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
/// read from `mode_of(screen)` fresh at arm time, never stored — see
/// `redraw_debounce` for why a screen switch between a publish and its
/// deadline cannot leave the two disagreeing.
///
/// [`Nfc`]: Screen::Nfc
/// [`Provisioning`]: Screen::Provisioning
pub const PUBLISH_DEBOUNCE: Duration = Duration::from_secs(5);

/// How far out a publish, or a held alert change, arms a redraw while the
/// current screen is drawn in [`Mode::Gray4`] — [`Screen::Dashboard`] or
/// [`Screen::Status`] ([`mode_of`]).
///
/// Every 4-gray redraw is the panel's ~2.5 s GC flash: 4-gray has one
/// waveform and it is that one (see the module docs' "Two panel modes"
/// section) — there is no DU refresh to make a quiet update out of, the way
/// [`PUBLISH_DEBOUNCE`]'s five seconds assumes. At thirty seconds a burst of
/// publishes (or alert-mask changes) on a gray screen coalesces into one flash
/// every half a minute rather than chaining a flash to every counter publish
/// in a morning rush. [`REDRAW_FLOOR`] is unaffected — it bounds staleness,
/// not this debounce.
pub const GRAY_PUBLISH_DEBOUNCE: Duration = Duration::from_secs(30);

/// How often the alert mask is sampled. This also doubles as the display
/// task's idle wake period — the wake deadline is `due.min(next_poll)` — so
/// the task wakes every 5 s for a cheap snapshot compare. The
/// two-consecutive-polls alert hold (see [`ALERT_DEBOUNCE`]) costs about
/// twice this, short enough that "fill water" reaches the glass while the
/// person is still standing at the machine.
pub const ALERT_POLL: Duration = Duration::from_secs(5);

/// How far out a held alert change arms a redraw while the current screen
/// is drawn in [`Mode::Bw`] — short, because the reader of an alert is
/// standing at the machine. [`GRAY_PUBLISH_DEBOUNCE`] takes over on a
/// [`Mode::Gray4`] screen, for the same reason it takes over from
/// [`PUBLISH_DEBOUNCE`]: a badge is still worth a redraw, just not a flash
/// for every mask change the poll's own two-consecutive-polls hold lets
/// through.
pub const ALERT_DEBOUNCE: Duration = Duration::from_secs(5);

/// How far out a change in the status screen's network facts arms a redraw,
/// while that screen is up.
///
/// The facts are sampled every [`ALERT_POLL`] against a heartbeat that samples
/// them every 5 s, and after an association they step through no address,
/// IPv4, an IPv6 address and then its route within a few seconds. Ten seconds
/// usually lands past that run, so it is drawn once; a value that keeps
/// flapping costs at most one flash per ten seconds, and only for the
/// [`AUTO_RETURN`] the status screen stays up after a press.
pub const NETWORK_DEBOUNCE: Duration = Duration::from_secs(10);

/// How far out a change in the published [`SystemStatus`] arms a redraw — the
/// arm the status LED and the glass share.
///
/// Three seconds, and not routed through `redraw_debounce`: this is the one
/// debounce a 4-gray screen does not stretch to [`GRAY_PUBLISH_DEBOUNCE`].
/// Through that stretch a blocking alert that lights the LED at once would
/// take the alert poll's two consecutive samples plus a thirty-second gray
/// window (up to forty seconds) to reach the dashboard, and the panel would
/// read "the machine is fine" while the LED beside it said otherwise. A
/// publish is bookkeeping nobody is waiting for; a status change is the one
/// event on this task somebody has already seen.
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
/// The two mechanisms overlap and cannot compound, because `arm` is
/// earliest-wins and a render consumes the pending deadline (`armed = None`):
///
/// - Status change while a gray publish/alert window is pending. The poll
///   armed `now + 30 s`; the status change arms `now + 3 s`, which wins. The
///   render at +3 s draws everything that has moved — the publish's counters
///   too — and clears the arm; it does not draw at +3 s and again at +30 s.
///   The cost of a status change is therefore at most one extra flash, never a
///   pair.
/// - The poll's hold coming due after a status-driven render. `stable !=
///   held` fires whenever it fires and arms its own `now + 30 s` from there, so
///   the advisory half of the strip keeps its own budget. A status change does
///   not shorten that window for the next publish; it only pre-empts the
///   pending one it happens to overlap.
/// - The hold mid-flight when the status changes. A blocking flip would
///   otherwise be armed by this and still draw the old mask, because the badge
///   strip's content is `held` and `held` is up to two polls behind — so the
///   status arm collapses the hold onto a fresh sample before arming (see
///   [`Director::on`]). That is safe because the mask has already been trust-gated at
///   its source (`ble::session` publishes no alerts until its
///   `STATUS_TRUST_AFTER_MS` settling window has passed) and because a status flip
///   is a single event, not the stream of info-level edges the hold exists for.
///
/// What keeps all of this from costing flashes it has not earned is the content
/// gate, not another timer: a status change the dashboard does not render —
/// `Scanning` → `Connecting` on a board nobody is standing at — hashes to the
/// same stamp and is skipped outright. The screens that do show it (the
/// state row on [`Screen::Status`], the badge strip and the band's link mark on
/// the dashboard) are the screens that should.
pub const STATUS_DEBOUNCE: Duration = Duration::from_secs(3);

/// How far out the arrival of a clock (or a step) arms a redraw. Not zero: the
/// history task is re-anchoring on the same signal, and letting it republish
/// first means one redraw instead of two.
pub const CLOCK_DEBOUNCE: Duration = Duration::from_secs(3);

/// How far out a change in the card reader's published state arms a redraw.
///
/// Short, and for the same reason [`ALERT_DEBOUNCE`] is: whoever is looking at
/// a card screen is standing at the board with a card in their hand. Not zero
/// like a BOOT press, because unlike a press a reader-state change can also be
/// the reader talking to itself — a bring-up that failed, a poll that errored,
/// a backoff that expired — and none of those has anybody waiting on it.
pub const SCAN_DEBOUNCE: Duration = Duration::from_secs(1);

/// Longest the glass may go without a redraw. Bounds how stale the "updated
/// HH:MM" stamp and the ages next to it can be.
pub const REDRAW_FLOOR: Duration = Duration::from_secs(20 * 60);

/// How long a non-dashboard screen stays up with nobody pressing anything.
///
/// Two minutes. The dashboard is what this panel is for — it is what the
/// kitchen sees all day — and every other screen is something somebody walked
/// over to check. A status check should therefore not need undoing: the reader
/// presses BOOT, reads the address or the build id, walks away, and the glass
/// is back to brews before they have finished their coffee. Long enough to read
/// twenty rows twice without the screen moving under you, short enough that
/// nobody comes back to a board that "is showing the wrong thing".
///
/// Any press restarts it, so holding a screen means pressing the whole way
/// round the cycle rather than waiting.
pub const AUTO_RETURN: Duration = Duration::from_secs(120);

/// How long [`Screen::Brewing`] lingers after the coffee is in the cup.
///
/// Six seconds: long enough to read "enjoy" and the time the brew took while
/// picking the cup up, short enough that nobody is still watching a finished
/// brew when they walk away. Shorter than
/// [`coffee_core::brew::DONE_LINGER_SECS`], which is the tracker's linger and
/// is sized against the machine's own `coffee_ready` bit — this one is sized
/// against a person.
pub const BREW_DONE_BEAT: Duration = Duration::from_secs(6);

/// Longest [`Screen::Brewing`] may hold the glass, whatever the tracker says.
///
/// Four minutes, against a tracker that already gives up on a wedged brew after
/// [`coffee_core::brew::MAX_BREW_SECS`] (three). It is therefore not the normal
/// way this screen ends and is not meant to be: it is the backstop for the one
/// case the tracker cannot cover, a link that drops mid-brew so that no further
/// sample — not even the idle one — ever arrives to say the pour is over.
pub const BREW_SCREEN_MAX: Duration = Duration::from_secs(240);

/// The brewing screen's frame period.
///
/// One second, which is the session's idle poll cadence. A pour is sampled
/// twice that fast, but a value that moved already wakes this loop through the
/// brew watch; an animation frame twice a second would buy nothing but partial
/// refreshes, most of which the stamp gate would throw away (the DU refresh
/// alone costs ~0.5 s).
pub const BREW_TICK: Duration = Duration::from_secs(1);

/// Longest [`Screen::Care`] may hold the glass, whatever the tracker says.
///
/// Eighty minutes, against a tracker that already abandons a programme that
/// never ends after [`coffee_core::care::MAX_PROGRAMME_SECS`] (seventy-five),
/// and a descale that takes forty. Like [`BREW_SCREEN_MAX`] it is therefore not
/// the normal way this screen ends: it is the backstop for a link that drops
/// mid-programme, so that no further sample — not even the idle one — ever
/// arrives to say the descale is over.
pub const CARE_SCREEN_MAX: Duration = Duration::from_secs(80 * 60);

/// The care screen's frame period.
///
/// Three seconds, where the brewing screen's is one, because the two screens
/// are watched for different lengths of time and say things that move at
/// different speeds. A descale takes about forty minutes and both figures on
/// this screen are drawn in whole minutes, so a 1 Hz tick would buy nothing but
/// partial refreshes — some two and a half thousand of them per programme.
///
/// What is left to animate is the scene and the checklist's marker, and
/// [`CareView`](crate::view::CareView) paces both off this tick: it holds a picture for three of them
/// and blinks the marker on alternate ones. At three seconds that is a frame
/// every nine — about as often as somebody walking past would notice one move —
/// and a blink slow enough to read as a blink rather than as a flicker. The
/// effective period is nearer 3.5 s, the DU refresh's half second on top.
pub const CARE_TICK: Duration = Duration::from_secs(3);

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

// -- the screens -------------------------------------------------------------

/// Which screen the BOOT button currently selects.
///
/// The button emits presses, not screen names, so the cycle can grow without
/// any other module being told. Another screen is one arm here, one arm in the
/// display task's render match, and one composition module beside [`dashboard`],
/// [`status`], [`nfc`], [`brewing`] and [`care`]; every match is exhaustive, so
/// the compiler names each place that still has to grow.
///
/// [`dashboard`]: crate::dashboard
/// [`status`]: crate::status
/// [`nfc`]: crate::nfc
/// [`brewing`]: crate::brewing
/// [`care`]: crate::care
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// The brew statistics — DISPLAY.md's screen, drawn by [`dashboard`].
    ///
    /// [`dashboard`]: crate::dashboard
    Dashboard,
    /// Network, machine, firmware and data-quality diagnostics, drawn by
    /// [`status`].
    ///
    /// [`status`]: crate::status
    Status,
    /// What the card reader last saw, drawn by [`nfc`].
    ///
    /// [`nfc`]: crate::nfc
    Nfc,
    /// How to get the board onto a network, drawn by [`provisioning`]. Not a
    /// member of the button cycle — see [`Screen::next`] and [`home`].
    ///
    /// [`provisioning`]: crate::provisioning
    Provisioning,
    /// A brew as it happens, drawn by [`brewing`]. Not a member of the button
    /// cycle either, and for the same reason — the board selects it, nobody
    /// presses their way to it.
    ///
    /// [`brewing`]: crate::brewing
    Brewing,
    /// A descale or a clean as it happens, drawn by [`care`]. Selected by the
    /// board on the same terms a brew is, and it outranks one: the machine
    /// makes nothing for the forty minutes this is up, which is the fact
    /// somebody walking in with a mug needs.
    ///
    /// [`care`]: crate::care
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
    /// [`Screen::Provisioning`] is not in the cycle: it is selected by the
    /// board, not by a press. Pressing while it is up goes to
    /// [`Screen::Status`] rather than round to the dashboard, because somebody
    /// pressing BOOT on the setup screen is debugging a board
    /// that will not join a network, and the status screen is the link
    /// diagnostics. The auto-return brings the setup screen back.
    ///
    /// [`Screen::Brewing`] is not in the cycle either, and leaves in the other
    /// direction: a press there means "not this, thank you", so it goes
    /// straight to the dashboard rather than one step further into the cycle.
    /// Nothing brings it back — the press also dismisses that brew (see
    /// [`Director::on`]). [`Screen::Care`] leaves the same way and dismisses the
    /// programme the same way.
    pub const fn next(self) -> Self {
        match self {
            Self::Dashboard | Self::Provisioning => Self::Status,
            Self::Status => Self::Nfc,
            Self::Nfc | Self::Brewing | Self::Care => Self::Dashboard,
        }
    }

    /// This screen's name for the log, so a trace reads as a sequence of
    /// screens rather than of enum discriminants.
    pub const fn name(self) -> &'static str {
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
/// off (see `firmware::net`), so this only ever changes once, in one direction.
pub const fn home(provisioning: Option<SetupReason>) -> Screen {
    match provisioning {
        Some(_) => Screen::Provisioning,
        None => Screen::Dashboard,
    }
}

/// The panel's two drawing modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// 1 bit per pixel, with a quiet partial waveform.
    Bw,
    /// Four levels, and only the flashing full refresh.
    Gray4,
}

/// Which panel mode a screen is drawn in.
///
/// The whole of the two-mode decision, in one total match, and a function of
/// the screen and nothing else: no counter, no deadline and no
/// hardware state feeds into it, so "which mode is the panel in" is always
/// answerable from "which screen is up" — which is what lets the display task pick the
/// buffer after the render match rather than threading a mode out of every arm.
///
/// The split follows from the panel: [`Mode::Gray4`] has one waveform, the
/// flashing GC one, and neither DU nor a partial window. The screens that get
/// it are the ones nobody is waiting in front of and that hold the glass for
/// hours, where two and a half seconds once every few minutes buys real greys
/// under the furniture. The screens that do not are the ones where a person is
/// watching the panel — a card just presented, a hotspot to join, coffee coming
/// out of a spout at 1 Hz, a machine working its way through a descale — and
/// every one of those is built out of exactly the two things 4-gray cannot do.
pub const fn mode_of(screen: Screen) -> Mode {
    match screen {
        Screen::Dashboard | Screen::Status => Mode::Gray4,
        Screen::Nfc | Screen::Provisioning | Screen::Brewing | Screen::Care => Mode::Bw,
    }
}

// -- the redraw deadline -----------------------------------------------------

/// `at` plus one of the schedule's intervals.
const fn after(at: Uptime, interval: Duration) -> Uptime {
    Uptime::from_millis(at.as_millis() + interval.as_millis() as u64)
}

/// Ask for a redraw no later than `at`.
///
/// Earliest-wins, and every path into the schedule goes through it: an alert
/// that comes up while a publish is waiting out its debounce must not have
/// to wait for it, and a publish must never push an already-armed redraw
/// further out.
///
/// That same earliest-wins rule is what makes [`redraw_debounce`] safe to
/// read fresh at every call rather than fix once per redraw: a publish that
/// arrives while [`Screen::Dashboard`] is up arms `now +
/// GRAY_PUBLISH_DEBOUNCE`, and if the reader presses BOOT to
/// [`Screen::Brewing`] before that deadline, the press's own `arm(&mut
/// armed, now)` (see [`Director::on`]) wins outright — `now` is always earlier. The
/// pending deadline never fires as the wrong duration for the wrong
/// screen; it only ever fires as "redraw whatever is up right now", which is
/// what every arm here already means.
fn arm(armed: &mut Option<Uptime>, at: Uptime) {
    *armed = Some(armed.map_or(at, |already| already.min(at)));
}

/// Which debounce a publish, or a held alert change, should arm — read from
/// which screen is up right now, not from which one was up when the event
/// that is arming a redraw fired.
///
/// One function rather than the same `match mode_of(screen)` inlined at both
/// call sites ([`Input::Publish`] and the alert poll), so the rule — 4-gray screens get [`GRAY_PUBLISH_DEBOUNCE`], everything else
/// gets whichever black-and-white debounce the caller is arming
/// ([`PUBLISH_DEBOUNCE`] or [`ALERT_DEBOUNCE`]) — is stated once. See
/// [`arm`] for why reading `screen` at arm time rather than freezing it is
/// safe even though the screen can change before the deadline: earliest-wins
/// arming means a later switch either fires sooner (and redraws the new
/// screen) or not before this deadline (and the redraw was for
/// this screen after all).
const fn redraw_debounce(screen: Screen, bw: Duration) -> Duration {
    match mode_of(screen) {
        Mode::Gray4 => GRAY_PUBLISH_DEBOUNCE,
        Mode::Bw => bw,
    }
}

// -- the director ------------------------------------------------------------

/// The part of the reader's [`State`] that is worth waking the panel for.
///
/// The reader publishes every time anything about it moves; it has no idea what
/// a refresh costs. Deciding what a refresh is worth belongs here, and this is
/// that decision, written as a projection so the comparison is one `==`.
///
/// What is in it: cards presented, whether one is currently being held up, and
/// the reader's own state. What is not: the error count, the identifier, the
/// timestamps. Those are all on the screen and all reach it through the
/// ordinary schedule, but none of them on its own justifies a two-second
/// flashing refresh in an empty kitchen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attention {
    /// [`State::scans`]. The only field that also moves a screen.
    scans: u32,
    /// [`State::holding`], so both ends of a tag hold are drawn.
    holding: bool,
    /// [`State::health`], so "no reader found" does not wait out the redraw
    /// floor.
    health: Health,
}

impl Attention {
    /// Project a published reader state.
    pub const fn of(state: &State) -> Self {
        Self {
            scans: state.scans,
            holding: state.holding,
            health: state.health,
        }
    }
}

/// What an alert poll read, every [`ALERT_POLL`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    /// The machine's raw alert mask, zero when it has reported none.
    pub alerts: u64,
    /// The network facts the status screen draws.
    pub network: Network,
}

/// Something that woke the display task.
#[derive(Debug, Clone, Copy)]
pub enum Input {
    /// A counter publication was accepted.
    Publish,
    /// The card reader published a state, projected.
    Scan(Attention),
    /// The setup access point came up, with why. At most once per boot.
    Provisioning(SetupReason),
    /// The brew tracker published a new state.
    Brew(Brew),
    /// The care tracker published a new state.
    Care(Programme),
    /// A system status was published. A live session republishes the same level
    /// about once a second, so only a changed value counts as an event.
    Status {
        /// The published level.
        status: SystemStatus,
        /// The machine's raw alert mask as it stands now, zero for none.
        alerts: u64,
    },
    /// The wall clock was set or stepped.
    Clock,
    /// The BOOT button was pressed this many times since the last wake.
    Button {
        /// At least one.
        presses: u32,
    },
    /// The deadline from [`Director::wake_at`] passed. Carries a [`Sample`]
    /// when [`Director::poll_due`] asked for one.
    Deadline(Option<Sample>),
}

/// Why a screen was selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// The setup access point came up.
    Provisioning,
    /// A brew started.
    BrewStarted,
    /// The brew on the glass went away without completing.
    BrewEnded,
    /// The brewing screen's own deadline passed.
    BrewOver,
    /// A care programme started.
    CareStarted,
    /// The care programme on the glass is over.
    CareOver,
    /// [`CARE_SCREEN_MAX`] passed with the programme still running.
    CareUnheard,
    /// A card was presented.
    Card,
    /// The button was pressed.
    Press,
    /// Nobody pressed anything for [`AUTO_RETURN`].
    Idle,
}

impl Cause {
    /// The log line's words, up to the screen's name.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Provisioning => "provisioning started, screen ->",
            Self::BrewStarted => "brew started, screen ->",
            Self::BrewEnded => "brew ended, back to",
            Self::BrewOver => "brew over, back to",
            Self::CareStarted => "care programme started, screen ->",
            Self::CareOver => "care programme over, back to",
            Self::CareUnheard => "care programme unheard from, back to",
            Self::Card => "card presented, screen ->",
            Self::Press => "screen ->",
            Self::Idle => "idle, back to",
        }
    }

    /// Whether the board took the glass without being asked.
    pub const fn unasked(self) -> bool {
        matches!(
            self,
            Self::Provisioning | Self::BrewStarted | Self::CareStarted
        )
    }
}

/// What an [`Input`] asks of the display task.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Effects {
    /// [`Director::screen`] was selected, for this reason.
    pub selected: Option<Cause>,
    /// The badge strip's mask changed to this at an alert poll.
    pub held: Option<u64>,
    /// The published system status moved to this.
    pub status: Option<SystemStatus>,
    /// The network facts moved while the status screen is up.
    pub network: bool,
    /// Build the selected screen's view now, and draw it if it changed.
    pub draw: bool,
}

impl Effects {
    fn selected(cause: Cause) -> Self {
        Self {
            selected: Some(cause),
            ..Self::default()
        }
    }
}

/// What the rest of the firmware had already published when the display task
/// started.
#[derive(Debug, Clone, Copy)]
pub struct Initial {
    /// Why the setup access point is up, if it is. The no-credentials path
    /// raises it before the display task is spawned.
    pub provisioning: Option<SetupReason>,
    /// The brew tracker's state.
    pub brew: Brew,
    /// The care tracker's state.
    pub programme: Programme,
    /// The card reader's state, projected.
    pub attention: Attention,
    /// The network facts.
    pub network: Network,
    /// The system status, if one has been published.
    pub status: Option<SystemStatus>,
}

/// The display's decisions: which screen is up, and when it is next drawn.
///
/// The display task feeds it every [`Input`] and waits until
/// [`Director::wake_at`] in between. Nothing here touches a frame, a lock or
/// the panel.
pub struct Director {
    screen: Screen,
    /// When a screen somebody selected gives way to [`home`]; `None` on `home`
    /// itself and on the screens that end on their own.
    return_at: Option<Uptime>,
    provisioning: Option<SetupReason>,
    /// The brew being drawn, kept because the finished one stays on the glass
    /// for [`BREW_DONE_BEAT`] after the tracker stops publishing it.
    brew: Brew,
    /// When the brewing screen gives up the glass: [`BREW_DONE_BEAT`] past a
    /// completion, [`BREW_SCREEN_MAX`] past an entry. A press cancels it rather
    /// than restarting it, which is why it is not `return_at`.
    brew_leave: Option<Uptime>,
    /// The start of a brew the reader navigated away from. The next brew has a
    /// different start and takes the glass normally.
    dismissed: Option<Uptime>,
    programme: Programme,
    /// When the care screen was entered: the origin of its animation, and of
    /// [`CARE_SCREEN_MAX`].
    care_since: Option<Uptime>,
    /// `dismissed`, for a care programme.
    care_dismissed: Option<Uptime>,
    last_attention: Attention,
    /// The badge-worthy mask as of the previous alert poll.
    seen: u64,
    /// The badge-worthy bits that survived two consecutive polls.
    held: u64,
    next_poll: Uptime,
    /// Tracked on every screen, so that entering the status screen is not
    /// itself a change.
    last_network: Network,
    last_status: Option<SystemStatus>,
    /// The pending redraw, if one is armed before the floor.
    armed: Option<Uptime>,
    last_draw: Uptime,
}

impl Director {
    /// Starts on [`home`], with the first draw due immediately.
    pub fn new(initial: Initial, now: Uptime) -> Self {
        Self {
            screen: home(initial.provisioning),
            return_at: None,
            provisioning: initial.provisioning,
            brew: initial.brew,
            brew_leave: None,
            dismissed: None,
            programme: initial.programme,
            care_since: None,
            care_dismissed: None,
            last_attention: initial.attention,
            seen: 0,
            held: 0,
            next_poll: now,
            last_network: initial.network,
            last_status: initial.status,
            armed: Some(now),
            last_draw: now,
        }
    }

    /// The selected screen.
    pub const fn screen(&self) -> Screen {
        self.screen
    }

    /// Why the setup access point is up, if it is.
    pub const fn provisioning(&self) -> Option<SetupReason> {
        self.provisioning
    }

    /// The brew the brewing screen draws.
    pub const fn brew(&self) -> Brew {
        self.brew
    }

    /// The care programme the care screen draws.
    pub const fn programme(&self) -> Programme {
        self.programme
    }

    /// The alert mask the badge strip draws.
    pub const fn held(&self) -> u64 {
        self.held
    }

    /// How many [`CARE_TICK`]s the care screen has been up for.
    ///
    /// Counted from the instant the screen was entered rather than from the
    /// programme's start, which is what [`CareView::beat`] asks for: a descale
    /// the board joined twenty minutes in starts its animation at the
    /// beginning.
    ///
    /// [`CareView::beat`]: crate::view::CareView::beat
    pub fn care_beat(&self, now: Uptime) -> u32 {
        let ticks = self.care_since.map_or(0, |since| {
            now.saturating_secs_since(since) / CARE_TICK.as_secs()
        });
        ticks as u32
    }

    /// When the task has to wake if no other input arrives first.
    pub fn wake_at(&self) -> Uptime {
        self.due().min(self.next_poll)
    }

    /// Whether the [`Input::Deadline`] at `now` has to carry a [`Sample`].
    pub fn poll_due(&self, now: Uptime) -> bool {
        now >= self.next_poll
    }

    /// Folds in one input.
    pub fn on(&mut self, input: Input, now: Uptime) -> Effects {
        match input {
            Input::Publish => {
                self.arm(after(now, redraw_debounce(self.screen, PUBLISH_DEBOUNCE)));
                Effects::default()
            }
            Input::Clock => {
                self.arm(after(now, CLOCK_DEBOUNCE));
                Effects::default()
            }
            Input::Scan(attention) => self.on_scan(attention, now),
            Input::Provisioning(reason) => {
                self.provisioning = Some(reason);
                self.screen = Screen::Provisioning;
                self.return_at = None;
                self.arm(now);
                Effects::selected(Cause::Provisioning)
            }
            Input::Brew(update) => self.on_brew(update, now),
            Input::Care(update) => self.on_care(update, now),
            Input::Status { status, alerts } => self.on_status(status, alerts, now),
            Input::Button { presses } => self.on_button(presses, now),
            Input::Deadline(sample) => self.on_deadline(sample, now),
        }
    }

    /// Selects [`home`], for a selected screen that turns out to have nothing
    /// to draw.
    pub fn go_home(&mut self) {
        self.screen = home(self.provisioning);
    }

    fn arm(&mut self, at: Uptime) {
        arm(&mut self.armed, at);
    }

    fn due(&self) -> Uptime {
        self.armed
            .unwrap_or_else(|| after(self.last_draw, REDRAW_FLOOR))
    }

    fn dismiss_brew(&mut self) {
        self.dismissed = self.brew.started();
        self.brew_leave = None;
    }

    /// Any change in [`Attention`] arms a redraw; only a new card selects the
    /// screen. A reader that comes up and dies in a loop would otherwise take
    /// the dashboard away every minute.
    fn on_scan(&mut self, attention: Attention, now: Uptime) -> Effects {
        if attention == self.last_attention {
            return Effects::default();
        }
        let presented = attention.scans != self.last_attention.scans;
        self.last_attention = attention;
        self.arm(after(now, SCAN_DEBOUNCE));
        if !presented {
            return Effects::default();
        }

        // Somebody is holding a card at the board, so the pour must not take
        // the panel back at its next sample.
        if self.screen == Screen::Brewing {
            self.dismiss_brew();
        }
        let effects = if self.screen == Screen::Nfc {
            Effects::default()
        } else {
            self.screen = Screen::Nfc;
            Effects::selected(Cause::Card)
        };
        let return_at = after(now, AUTO_RETURN);
        self.return_at = Some(return_at);
        self.arm(return_at);
        effects
    }

    /// Everything that reaches the glass arms for now: a phase, a percentage
    /// or a completion is a thing somebody is watching for.
    fn on_brew(&mut self, update: Brew, now: Uptime) -> Effects {
        self.brew = update;
        match update {
            Brew::Active { since, .. } if self.screen != Screen::Brewing => {
                if self.provisioning.is_none()
                    && !self.programme.running()
                    && self.dismissed != Some(since)
                {
                    self.screen = Screen::Brewing;
                    self.return_at = None;
                    self.brew_leave = Some(after(now, BREW_SCREEN_MAX));
                    self.arm(now);
                    return Effects::selected(Cause::BrewStarted);
                }
            }
            Brew::Active { .. } => self.arm(now),
            Brew::Done { .. } if self.screen == Screen::Brewing => {
                self.brew_leave = Some(after(now, BREW_DONE_BEAT));
                self.arm(now);
            }
            // Aborted, timed out, or the link dropped: nothing left to draw.
            Brew::Idle if self.screen == Screen::Brewing => {
                self.go_home();
                self.brew_leave = None;
                self.arm(now);
                return Effects::selected(Cause::BrewEnded);
            }
            Brew::Done { .. } | Brew::Idle => {}
        }
        Effects::default()
    }

    /// [`Director::on_brew`]'s twin: a step changing is the machine asking the
    /// operator for something, so it arms for now as well.
    fn on_care(&mut self, update: Programme, now: Uptime) -> Effects {
        self.programme = update;
        match update {
            Programme::Running { since, .. } if self.screen != Screen::Care => {
                if self.provisioning.is_none() && self.care_dismissed != Some(since) {
                    // The brewing screen's deadline has to go with it, or it
                    // would take the care screen away mid-programme.
                    if self.screen == Screen::Brewing {
                        self.dismiss_brew();
                    }
                    self.screen = Screen::Care;
                    self.return_at = None;
                    self.care_since = Some(now);
                    self.arm(now);
                    return Effects::selected(Cause::CareStarted);
                }
            }
            Programme::Running { .. } => self.arm(now),
            // Drawn for as long as the tracker keeps publishing it, which puts
            // the finished checklist in front of whoever comes back to the
            // machine.
            Programme::Done { .. } if self.screen == Screen::Care => self.arm(now),
            Programme::Idle if self.screen == Screen::Care => {
                self.go_home();
                self.care_since = None;
                self.arm(now);
                return Effects::selected(Cause::CareOver);
            }
            Programme::Done { .. } | Programme::Idle => {}
        }
        Effects::default()
    }

    /// Collapses the alert strip's two-poll hold onto the current mask: the
    /// strip draws `held`, which may be two polls behind the bit that lit the
    /// LED, and the redraw armed here would hash the same as the glass. `seen`
    /// moves with it so the next poll compares against what was promoted.
    ///
    /// The hold only filters the info-level edges a brew produces. The mask
    /// itself is trustworthy: the BLE session publishes no alerts until its
    /// settling window has passed.
    fn on_status(&mut self, status: SystemStatus, alerts: u64, now: Uptime) -> Effects {
        if self.last_status == Some(status) {
            return Effects::default();
        }
        self.last_status = Some(status);
        let mask = badge_worthy(alerts);
        self.seen = mask;
        self.held = mask;
        self.arm(after(now, STATUS_DEBOUNCE));
        Effects {
            status: Some(status),
            ..Effects::default()
        }
    }

    /// A press on a brew or a programme dismisses it, or the next sample would
    /// undo the press.
    fn on_button(&mut self, presses: u32, now: Uptime) -> Effects {
        if self.screen == Screen::Brewing {
            self.dismiss_brew();
        }
        if self.screen == Screen::Care {
            self.care_dismissed = self.programme.started();
            self.care_since = None;
        }
        for _ in 0..presses {
            self.screen = self.screen.next();
        }
        self.arm(now);
        self.return_at = if self.screen == home(self.provisioning) {
            None
        } else {
            Some(after(now, AUTO_RETURN))
        };
        if let Some(at) = self.return_at {
            self.arm(at);
        }
        Effects::selected(Cause::Press)
    }

    fn on_deadline(&mut self, sample: Option<Sample>, now: Uptime) -> Effects {
        // Read before the poll arms anything: a redraw that is already due
        // happens now, and takes what the poll found with it.
        let due = self.due();
        let mut effects = Effects::default();
        if let Some(sample) = sample {
            self.on_sample(sample, now, &mut effects);
        }

        // The three ways a screen runs out of time. Each arms a redraw for now
        // rather than drawing, so that `due` cannot be the deadline of the
        // screen it replaced.
        if self.return_at.is_some_and(|at| now >= at) {
            self.leave(now);
            effects.selected = Some(Cause::Idle);
            return effects;
        }
        if self.brew_leave.is_some_and(|at| now >= at) {
            self.brew_leave = None;
            self.leave(now);
            effects.selected = Some(Cause::BrewOver);
            return effects;
        }
        if self.screen == Screen::Care
            && self
                .care_since
                .is_some_and(|since| now >= after(since, CARE_SCREEN_MAX))
        {
            self.care_since = None;
            self.leave(now);
            effects.selected = Some(Cause::CareUnheard);
            return effects;
        }

        if now < due {
            return effects;
        }
        self.armed = None;
        // The auto-return survives the render it may have caused; otherwise it
        // would only be noticed at the next alert poll.
        if let Some(at) = self.return_at {
            self.arm(at);
        }
        // Armed whether or not the frame turns out to have changed, or the
        // animation would stop at the first unchanged frame.
        match self.screen {
            Screen::Brewing => self.arm(after(now, BREW_TICK)),
            Screen::Care => self.arm(after(now, CARE_TICK)),
            _ => {}
        }
        // A redraw that changes nothing also restarts the floor, or the task
        // would spin on a deadline that has already passed.
        self.last_draw = now;
        effects.draw = true;
        effects
    }

    /// Hands the glass back to [`home`].
    fn leave(&mut self, now: Uptime) {
        self.go_home();
        self.return_at = None;
        self.arm(now);
    }

    fn on_sample(&mut self, sample: Sample, now: Uptime, effects: &mut Effects) {
        self.next_poll = after(now, ALERT_POLL);
        let mask = badge_worthy(sample.alerts);
        let stable = mask & self.seen;
        self.seen = mask;
        if stable != self.held {
            self.held = stable;
            self.arm(after(now, redraw_debounce(self.screen, ALERT_DEBOUNCE)));
            effects.held = Some(stable);
        }
        if sample.network != self.last_network {
            self.last_network = sample.network;
            if self.screen == Screen::Status {
                self.arm(after(now, NETWORK_DEBOUNCE));
                effects.network = true;
            }
        }
    }
}

#[cfg(test)]
mod tests;
