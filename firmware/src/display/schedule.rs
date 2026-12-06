//! When a redraw happens: what wakes the task, how a redraw is armed, and the
//! [`Stamp`] gate it has to pass.

use coffee_core::brew::Brew;
use coffee_core::care::Programme;
use embassy_time::{Duration, Instant};
use epd3in7::Mode;

use super::screen::{Screen, mode_of};
use super::{EPOCH_SECS, GRAY_PUBLISH_DEBOUNCE};
use crate::net;
use crate::status::SystemStatus;

/// The projection a refresh is decided on.
///
/// `screen` is what makes a switch always reach the glass: two screens can
/// hash to the same `content` (an empty dashboard and an empty anything do),
/// and skipping *that* refresh would leave the reader pressing a button that
/// visibly does nothing. `epoch` is the [`REDRAW_FLOOR`]-wide slot the render
/// falls in, so the floor is expressed as part of the gate rather than as a
/// second rule beside it; `content` is the selected screen's own projection.
///
/// [`REDRAW_FLOOR`]: super::REDRAW_FLOOR
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp {
    pub(super) screen: Screen,
    epoch: u64,
    content: u64,
}

impl Stamp {
    pub(super) const fn new(screen: Screen, content: u64, at: Instant) -> Self {
        Self {
            screen,
            epoch: at.as_secs() / EPOCH_SECS,
            content,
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
pub(super) struct Attention {
    /// [`crate::nfc::State::scans`]. The only field that also moves a screen.
    pub(super) scans: u32,
    /// [`crate::nfc::State::holding`], so both ends of a tag hold are drawn.
    holding: bool,
    /// [`crate::nfc::State::health`], so "no reader found" does not wait out
    /// the redraw floor.
    health: crate::nfc::Health,
}

impl Attention {
    /// Project a published reader state.
    pub(super) const fn of(state: &crate::nfc::State) -> Self {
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
///
/// [`run`]: super::run
pub(super) enum Woke {
    /// A counter publication was accepted ([`metrics::published`]).
    ///
    /// [`metrics::published`]: crate::metrics::published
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
    ///
    /// [`STATUS_DEBOUNCE`]: super::STATUS_DEBOUNCE
    /// [`run`]: super::run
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
///
/// [`run`]: super::run
pub(super) fn arm(armed: &mut Option<Instant>, at: Instant) {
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
///
/// [`run`]: super::run
/// [`PUBLISH_DEBOUNCE`]: super::PUBLISH_DEBOUNCE
/// [`ALERT_DEBOUNCE`]: super::ALERT_DEBOUNCE
pub(super) const fn redraw_debounce(screen: Screen, bw: Duration) -> Duration {
    match mode_of(screen) {
        Mode::Gray4 => GRAY_PUBLISH_DEBOUNCE,
        Mode::Bw => bw,
    }
}
