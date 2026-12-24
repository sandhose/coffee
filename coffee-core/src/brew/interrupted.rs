//! What is known of a brew the link dropped in the middle of.

use jura_protocol::progress::BrewProgress;

use super::{MAX_BREW_SECS, secs_between, total_strength};
use crate::clock::Uptime;
use crate::record::RecipeDetail;

/// How long after its start an interrupted brew can still explain a counter
/// that moved: a reconnect, plus the 5 minutes to the next background counter
/// read when the session's first one came too early, plus some failed rounds.
pub const INTERRUPTED_MAX_SECS: u64 = 600;

/// A brew seen to start whose end was not seen, because the link was lost.
///
/// It ends one of two ways. Either the next session finds the same brew still
/// running and the tracker resumes it ([`Interrupted::resumed_by`]), or the
/// machine's counter reveals that it finished and
/// [`crate::history::History::on_publish`] fills the inferred event with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Interrupted {
    /// Product code, in the statistics code space.
    pub code: u8,
    /// When the brew was first observed to be running.
    pub started: Uptime,
    /// Whether the brew was already pouring when it was first seen, so that
    /// `started` is late.
    pub partial: bool,
    /// The recipe as the machine reported it.
    pub recipe: RecipeDetail,
    /// Millilitres the whole product pours if it completes its last recipe.
    pub volume_ml: Option<u16>,
    /// Shot 1 strength in half-bean units, as [`super::Brew::Done`] has it.
    pub strength: Option<u8>,
    /// Shot 2 strength, likewise.
    pub strength2: Option<u8>,
    /// Whether the brew may still be running: cleared by the first payload that
    /// shows the machine not brewing.
    pub(super) resumable: bool,
    /// The last payload's percentage.
    pub(super) percent: u8,
    /// The tracker's volume latches, to resume the measurement.
    pub(super) banked_ml: u16,
    pub(super) step_ml: u16,
    pub(super) step_target_ml: u16,
}

impl Interrupted {
    /// Whether an active payload is this brew, still running.
    ///
    /// The percentage never falls within a brew, so a lower one is another cup
    /// of the same product.
    pub(super) fn resumed_by(&self, payload: &BrewProgress, now: Uptime) -> bool {
        self.resumable
            && payload.product == self.code
            && payload.percent >= self.percent
            && secs_between(self.started, now) < MAX_BREW_SECS
    }

    /// Whether the brew is too old to explain a counter read at `now`.
    pub const fn expired(&self, now: Uptime) -> bool {
        secs_between(self.started, now) >= INTERRUPTED_MAX_SECS
    }

    /// The ground coffee in half-bean units, summed across its shots.
    pub const fn total_strength(&self) -> Option<u8> {
        total_strength(self.strength, self.strength2)
    }

    /// When the brew probably completed: its start plus the usual duration for
    /// its volume, 10 s plus 0.22 s per millilitre over the coffees recorded in
    /// December 2026, and no later than `latest`.
    pub fn estimated_end(&self, latest: Uptime) -> Uptime {
        let usual_secs = 10 + u64::from(self.volume_ml.unwrap_or(0)) * 22 / 100;
        let end = self.started.as_millis().saturating_add(usual_secs * 1000);
        Uptime::from_millis(end.min(latest.as_millis()))
    }
}
