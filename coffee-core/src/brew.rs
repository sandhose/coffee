//! Brew tracking: turning what a session reads every second into "the machine
//! is grinding, 40% in, 45 of 115 ml".
//!
//! The session polls two things on its ~1 s cadence — twice that while the
//! PROGRESS payload says a brew is running: the alert bitfield
//! ([`jura_protocol::status`]) and, when the dongle serves the characteristic,
//! the PROGRESS payload ([`jura_protocol::progress`]). Neither is a brew *event*
//! — both are levels, sampled. [`Tracker`] is the edge detector that sits
//! between them and everything that renders a brew (the display's now-brewing
//! screen, the LED, a `coffee_brew_active` gauge): it consumes samples and
//! publishes a [`Brew`], and it only speaks up when that published state
//! actually moved.
//!
//! Pure, host-tested, and clocked through [`Uptime`] like the rest of this
//! crate — the firmware converts `embassy_time::Instant` at the seam.
//!
//! # PROGRESS is the authority, status bits are the fallback
//!
//! Everything worth knowing about a running brew — phase, product, percent,
//! millilitres, and above all *whether one is running* — is in the PROGRESS
//! payload, so when it is available it is the sole start/end authority and the
//! alert mask is not consulted at all. The status-bit machine below exists only
//! for dongles that do not serve `5a401527` (and for reads that fail): it can
//! say "something is being dispensed" and roughly what phase, and nothing else.
//! That is why every quantitative field of [`Brew::Active`] is an `Option` —
//! `None` is "this mode cannot know", not "zero".
//!
//! # Why the status-bit machine cannot be trusted alone
//!
//! With a cleaning alert pending, the machine blinks `coffee_ready` and the
//! PROGRESS idle flag at a ~2 s period to prompt for a rinse (EF562M X300,
//! 2026-08-09 capture). A naive "bit 13 fell, so a brew started" tracker sees
//! a brew start every two seconds, forever, until somebody presses the button.
//! PROGRESS-driven tracking is immune: the blink carries phase 0x70 with
//! `step_target == 0`, and [`BrewProgress::active`] requires a non-zero
//! target. The fallback machine needs a latch, a suppression list and a
//! two-poll hold for the same immunity — see [`Tracker::observe`].
//!
//! # Things this never does
//!
//! * **Never gate completion on `percent`.** The payload can clear from 90;
//!   percent reaching 100 is not guaranteed to be observable.
//! * **Never gate completion on `coffee_ready`.** It comes back 2-8 s after a
//!   brew — or never at all, when a blocking alert (an empty grounds bin, say)
//!   intervenes. A brew that ends into an alert still finished.
//! * **Never end a PROGRESS-driven brew on a blocking alert.** The machine can
//!   pause mid-brew (a nudged tray) and resume; PROGRESS keeps saying `active`
//!   throughout, and it is right.
//! * **Never end a PROGRESS-driven brew on a failed read.** One `None` sample
//!   is a dropped GATT read, not a finished coffee.

use jura_protocol::progress::{BrewProgress, Phase as ProgressPhase};
use jura_protocol::stats::{cup_count_ef562, strength2_is_genuine_ef562};
use jura_protocol::status::{BREW_EVENT_BITS, mask_has_blocking};

mod interrupted;

pub use interrupted::{INTERRUPTED_MAX_SECS, Interrupted};

use crate::clock::Uptime;
use crate::event::BrewEvent;
use crate::record::{RecipeDetail, STRENGTH_UNKNOWN};

/// How long a finished brew stays celebratory before falling back to
/// [`Brew::Idle`].
///
/// Ten seconds is chosen against the machine, not against taste: `coffee_ready`
/// returns 2-8 s after the payload clears (when it returns at all), so a linger
/// shorter than that would let the "enjoy" screen vanish *before* the machine
/// itself admits the coffee is done.
pub const DONE_LINGER_SECS: u64 = 10;

/// Backstop for an [`Brew::Active`] that never ends.
///
/// The longest real product observed pouring end-to-end was 70 s (a 250 ml hot
/// water portion); 31-70 s covers every capture. 180 s is therefore far outside
/// the normal range and only ever fires when the payload has wedged with the
/// link still alive — a state where believing the last sample forever would
/// pin a stale "brewing" on the display until the next reconnect.
pub const MAX_BREW_SECS: u64 = 180;

/// Consecutive fallback-mode observations that must agree before a brew is
/// declared started. At the ~1 s poll cadence this is a ~2 s hold, which is
/// exactly the period of the rinse-prompt blink — see the module docs.
///
/// Counted in polls rather than in seconds, so it means what it says only for as
/// long as fallback-mode polls stay a second apart. The firmware's faster
/// in-brew cadence (`BREW_STATUS_INTERVAL_MS`) is gated on the PROGRESS payload
/// being active for exactly this reason: a mode with no payload at all can never
/// ask for it, so this hold cannot silently shrink to one second and start
/// mistaking the blink for a brew.
pub const START_CONFIRM_POLLS: u8 = 2;

/// `coffee_ready` (alert bit 13): set on the ready screen, clear while
/// dispensing. Its *fall* is the fallback machine's start signal.
const READY_BIT: u64 = 1 << 13;

/// `heating_up` (bit 12) and `coffee_rinsing` (bit 18): the only two alert bits
/// that say anything about which phase a fallback-mode brew is in.
const HEATING_BIT: u64 = 1 << 12;
const RINSING_BIT: u64 = 1 << 18;

/// Alert bits during which a falling `coffee_ready` means something other than
/// "a human pressed a button".
///
/// These are all `State`-typed, so [`mask_has_blocking`] does not catch them,
/// yet each one drops the ready screen for its own reasons: `welcome` (11) and
/// `goodbye` (26) are power-up/power-down, `system_filling` (9) and
/// `system_emptying` (22) are the water circuit priming itself,
/// `remove_water_tank` (24) is a tank out of its socket, and `energy_save` (36)
/// is the machine asleep. Starting a brew on any of them would fabricate one
/// per power cycle.
const SUPPRESS_BITS: u64 = (1 << 9) | (1 << 11) | (1 << 22) | (1 << 24) | (1 << 26) | (1u64 << 36);

/// What the machine is doing inside a brew, coarse enough to put on glass.
///
/// Narrower than [`jura_protocol::progress::Phase`]: that type is
/// byte-faithful and has an `Other(u8)` escape for the ~70 states the machine
/// XML defines, which is the right shape for a protocol crate and the wrong one
/// for a renderer. Here every value has a word a person can read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Phase {
    /// Beans are being ground (coffee products only).
    Grinding,
    /// The machine is heating — the whole of a hot-water product's opening, and
    /// what the `heating_up` alert bit reports in fallback mode.
    Heating,
    /// Liquid is coming out. Also where every phase this crate does not
    /// recognise lands while a brew is active: an unnamed state
    /// mid-dispense is far more likely to be a pouring sub-state than anything
    /// worth inventing a word for.
    Pouring,
    /// The terminal state (raw phase 0x3e), and what [`Brew::Done`] renders.
    Finishing,
}

impl Phase {
    /// A short, lowercase name for a human.
    ///
    /// The words live on the type rather than in a screen for the same reason
    /// as the firmware's `SystemStatus::label`: the wording belongs to the
    /// state, and the display, the LED legend and any future consumer should
    /// not each invent their own.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Grinding => "grinding",
            Self::Heating => "heating up",
            Self::Pouring => "brewing",
            Self::Finishing => "enjoy",
        }
    }
}

/// The published brew state: what a renderer should show right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Brew {
    /// Nothing is being dispensed.
    Idle,
    /// A brew is running.
    ///
    /// Every quantitative field is `Option` because the status-bit fallback
    /// knows none of them: `None` means "not observable in this mode", never
    /// zero.
    Active {
        /// When the brew was first observed to be running.
        since: Uptime,
        /// What it is doing now.
        phase: Phase,
        /// Product code, in the same space as the statistics counters
        /// ([`jura_protocol::stats::product_name_ef562`]).
        product: Option<u8>,
        /// Whole-product completion, 0..100 and decile-rounded. May never
        /// visibly reach 100 — see the module docs.
        percent: Option<u8>,
        /// Millilitres dispensed *in the current step*. Resets to zero at the
        /// second shot of a double.
        dispensed_ml: Option<u16>,
        /// The current step's target volume in millilitres. Tracks the volume
        /// knob live, so it can move mid-pour.
        target_ml: Option<u16>,
    },
    /// A brew that finished cleanly, within the last [`DONE_LINGER_SECS`].
    ///
    /// Distinct from [`Brew::Idle`] so a renderer can celebrate; `since` and
    /// `at` bracket the brew, so its elapsed time is frozen rather than
    /// ticking on.
    ///
    /// This is also the whole-brew *measurement*: unlike the per-sample fields
    /// of [`Brew::Active`], which describe the current step, the three below
    /// describe the product that just came out of the machine — which is what
    /// makes a completed brew a first-class statistic
    /// ([`crate::event::BrewEvent`]) rather than something only a counter delta
    /// can speak for. All three are `None` in the status-bit fallback, for the
    /// usual reason: not observable in that mode, never zero.
    Done {
        /// When the brew started.
        since: Uptime,
        /// When it finished.
        at: Uptime,
        /// The product that was brewed, if it was observable.
        product: Option<u8>,
        /// Millilitres the whole product dispensed, summed across every step —
        /// so a doppio's two shots add up rather than the second replacing the
        /// first. Each completed step counts for the recipe the machine finished
        /// rather than for the last dispensed reading anybody saw
        /// (`Tracker::step_poured`); see `Tracker::accumulate` for how the
        /// step boundary is found, and `Tracker::measurements` for why a pair
        /// product's two cups are doubled rather than banked.
        volume_ml: Option<u16>,
        /// Shot 1 strength in half-bean units (value = beans × 2), exactly as
        /// [`BrewProgress::strength1`] delivers it. `None` for a product the
        /// strength does not apply to (hot water).
        strength: Option<u8>,
        /// Shot 2 strength, same units. `None` for every single-shot product —
        /// including the ones whose payload *did* report a second strength byte,
        /// which is a phantom the machine sets on products that have no second
        /// shot. `Tracker::measurements` is where it is dropped and why.
        strength2: Option<u8>,
    },
}

impl Brew {
    /// Whether a brew is running right now. [`Brew::Done`] is not: the coffee
    /// is in the cup.
    pub const fn active(self) -> bool {
        matches!(self, Self::Active { .. })
    }

    /// When the brew being shown started, for both the running and the just
    /// finished case.
    pub const fn started(self) -> Option<Uptime> {
        match self {
            Self::Idle => None,
            Self::Active { since, .. } | Self::Done { since, .. } => Some(since),
        }
    }

    /// How long the brew has been running, in whole seconds — frozen at its
    /// final duration once it is [`Brew::Done`], so the "enjoy" screen shows
    /// how long the coffee took rather than how long ago it was.
    pub const fn elapsed_secs(self, now: Uptime) -> Option<u64> {
        match self {
            Self::Idle => None,
            Self::Active { since, .. } => Some(secs_between(since, now)),
            Self::Done { since, at, .. } => Some(secs_between(since, at)),
        }
    }

    /// The ground coffee a finished brew used, in half-bean units, summed across
    /// its shots ([`total_strength`]). `None` for anything not yet finished.
    pub const fn strength_half_beans(self) -> Option<u8> {
        match self {
            Self::Done {
                strength,
                strength2,
                ..
            } => total_strength(strength, strength2),
            Self::Idle | Self::Active { .. } => None,
        }
    }
}

/// The ground coffee across a brew's shots, in half-bean units (value = beans ×
/// 2), or `None` when neither shot reported one.
///
/// One number per brew rather than one per shot, and this is the only place the
/// sum is made: it is what the flash record has room for
/// ([`crate::record::Event::strength`]), what the ticker stores
/// ([`crate::history::TickerEntry::strength_half_beans`]) and what the brewing
/// screen's celebration prints, so a doppio cannot end up described as `8` in one
/// of the three and as `4` in another.
///
/// Saturating: a machine reporting nonsense on both shots cannot wrap a doppio's
/// total round to a ristretto's. It cannot reach 255 either — each shot is
/// bounded by [`jura_protocol::progress::MAX_PLAUSIBLE_STRENGTH_HALF_BEANS`], so
/// the widest total is 48 and a sum can never be mistaken for the "unknown"
/// sentinel the ticker and the record share (see
/// `a_summed_strength_can_never_collide_with_the_unknown_sentinel`).
pub const fn total_strength(first: Option<u8>, second: Option<u8>) -> Option<u8> {
    match (first, second) {
        (Some(first), Some(second)) => Some(first.saturating_add(second)),
        (Some(only), None) | (None, Some(only)) => Some(only),
        (None, None) => None,
    }
}

/// Which stream started the brew currently being tracked.
///
/// Kept out of [`Brew`] because it is bookkeeping, not something to render, but
/// it decides one important thing: a PROGRESS-driven brew ignores the status
/// bits entirely, so a mid-brew read failure (which downgrades a single sample
/// to fallback mode) cannot abort it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Progress,
    Status,
}

/// The brew state machine: samples in, [`Brew`] transitions out.
///
/// One per session. It has no clock of its own — the caller passes the
/// [`Uptime`] of each sample. A dropped link means [`Tracker::link_lost`]:
/// everything the machine did while nobody was looking is unobserved, not idle,
/// so all that crosses into the next session is the [`Interrupted`] brew.
#[derive(Debug, Clone)]
pub struct Tracker {
    /// The published state, i.e. the last value [`Tracker::observe`] returned.
    state: Brew,
    /// Which stream owns `state` when it is [`Brew::Active`].
    source: Source,
    /// Whether the terminal phase (0x3e) was seen during the current brew.
    /// Checked when PROGRESS deactivates, to tell a completed brew from an
    /// abort.
    saw_terminal: bool,
    /// Whether `coffee_ready` has ever been seen *set* this session. Without
    /// this latch, a session that connects while the machine is already
    /// rinsing at power-up reads a permanently clear ready bit as a brew.
    saw_ready: bool,
    /// The previous sample's alert mask, for rising-edge detection. Updated on
    /// every observation in both modes, so a mode switch cannot fabricate an
    /// edge out of a gap.
    prev_mask: u64,
    /// When the fallback machine first saw its start condition, and for how
    /// many consecutive samples. Held [`START_CONFIRM_POLLS`] samples before a
    /// brew is declared; the recorded instant is the *first* of them, so the
    /// hold does not cost the brew two seconds of elapsed time.
    pending_since: Option<Uptime>,
    pending_polls: u8,
    /// Set when [`MAX_BREW_SECS`] fired, cleared when the machine is next
    /// observed not brewing. Without it, a wedged payload would restart the
    /// timed-out brew on the very next sample and flap forever.
    stalled: bool,
    /// Millilitres from the current brew's *completed* steps. A doppio's first
    /// shot lands here when the second one starts; a single-shot product never
    /// uses it.
    banked_ml: u16,
    /// The current step's dispensed volume as of the last sample.
    ///
    /// Kept because the terminal payload has already cleared it: the recipe
    /// bytes and phase 0x3e arrive together, so the last *active* sample is the
    /// only witness to how far the final step got.
    step_ml: u16,
    /// The current step's *target* volume as of the last sample, kept for the
    /// same reason and used the same way — see [`Tracker::step_poured`], which is
    /// where the two are reconciled into "what this step actually poured".
    ///
    /// Always non-zero while a brew is tracked: [`BrewProgress::active`] requires
    /// a non-zero target, and no inactive payload ever reaches either latch.
    step_target_ml: u16,
    /// The strengths the payload last reported for the current brew, for the
    /// same reason: they are cleared by the terminal payload too.
    ///
    /// Byte-for-byte what the payload said, phantom shot 2 included — whether
    /// the product has a second shot at all is [`Tracker::measurements`]'s
    /// question, not this latch's.
    strength: Option<u8>,
    strength2: Option<u8>,
    /// Byte 3 as the current brew last reported it, for a value `strength` has
    /// no reading for. [`STRENGTH_UNKNOWN`] until one arrives.
    strength_byte: u8,
    /// The target volume of the current brew's first sample, before the volume
    /// knob could move it. `None` for a brew that began in fallback mode.
    first_target_ml: Option<u16>,
    /// Byte 4 in the same sample.
    first_second_byte: u8,
    /// Whether the current brew's first sample was already pouring.
    partial: bool,
    /// The brew the last lost link cut, until it is resumed, accounted for by
    /// [`Tracker::forget_interrupted`] or replaced by another.
    interrupted: Option<Interrupted>,
}

impl Default for Tracker {
    fn default() -> Self {
        Self::new()
    }
}

impl Tracker {
    /// A tracker that has seen nothing: idle, with no ready latch and no mask
    /// history.
    pub const fn new() -> Self {
        Self {
            state: Brew::Idle,
            source: Source::Status,
            saw_terminal: false,
            saw_ready: false,
            prev_mask: 0,
            pending_since: None,
            pending_polls: 0,
            stalled: false,
            banked_ml: 0,
            step_ml: 0,
            step_target_ml: 0,
            strength: None,
            strength2: None,
            strength_byte: STRENGTH_UNKNOWN,
            first_target_ml: None,
            first_second_byte: STRENGTH_UNKNOWN,
            partial: false,
            interrupted: None,
        }
    }

    /// The current published state.
    pub const fn state(&self) -> Brew {
        self.state
    }

    /// Feed one PROGRESS payload read while the dongle's answers are still
    /// settling after a connect.
    ///
    /// The first reads of a session are the empty idle payload whatever the
    /// machine is doing, so an idle one says nothing. A running brew is real,
    /// and once one was seen the payload is live and may also end it. There is
    /// no mask to pass: the status bits are stale for the same seconds.
    pub fn observe_settling(&mut self, payload: &BrewProgress, now: Uptime) -> Option<Brew> {
        if payload.active() || self.state.active() {
            self.observe(0, Some(payload), now)
        } else {
            None
        }
    }

    /// The event the brew in [`Brew::Done`] stands for, with the recipe detail
    /// that state leaves out. `None` exactly when [`BrewEvent::from_done`] is.
    ///
    /// Ask right after the [`Tracker::observe`] that finished the brew: the next
    /// one may start another.
    pub fn completed(&self) -> Option<BrewEvent> {
        let mut event = BrewEvent::from_done(self.state)?;
        if self.first_target_ml.is_some() {
            event.recipe = self.recipe();
            event.partial = self.partial;
        }
        Some(event)
    }

    /// The current brew's recipe as the payload reported it, or
    /// [`RecipeDetail::NONE`] for a brew that began in fallback mode.
    fn recipe(&self) -> RecipeDetail {
        self.first_target_ml
            .map_or(RecipeDetail::NONE, |target_ml| {
                RecipeDetail::new(self.strength_byte, target_ml)
                    .with_second_byte(self.first_second_byte)
            })
    }

    /// Feed one sample: the alert mask, the PROGRESS payload if it could be
    /// read, and when they were taken.
    ///
    /// Returns `Some` only when the published state changed — a different
    /// variant, a new phase, a moved percent or millilitre count. An idle
    /// machine polled all afternoon returns `None` every time, which is what
    /// lets a caller drive a display refresh straight off the return value.
    ///
    /// Two rules govern which stream is believed:
    ///
    /// * With `progress` present, it is the whole story. A brew starts when
    ///   [`BrewProgress::active`] goes true (no hold needed: the rinse-prompt
    ///   blink carries a zero target, so `active` already filters it) and ends
    ///   when it goes false — into [`Brew::Done`] if the terminal phase was
    ///   reached, and straight into [`Brew::Idle`] if it was not, because a
    ///   user-cancelled or errored brew has nothing to celebrate.
    /// * With `progress` absent, the fallback machine watches
    ///   `coffee_ready`: it must have been seen set at least once this session,
    ///   must now be clear, must not be accompanied by a blocking alert or any
    ///   of `SUPPRESS_BITS`, and must stay that way for
    ///   [`START_CONFIRM_POLLS`] samples. It ends on the rising edge of any of
    ///   [`BREW_EVENT_BITS`], and aborts if a blocking or suppressing alert
    ///   appears. A brew started this way is *not* ended by a later `None`
    ///   sample's absence of evidence, only by these edges — or by
    ///   [`MAX_BREW_SECS`].
    pub fn observe(
        &mut self,
        mask: u64,
        progress: Option<&BrewProgress>,
        now: Uptime,
    ) -> Option<Brew> {
        let before = self.state;

        if let Brew::Done { at, .. } = self.state
            && secs_between(at, now) >= DONE_LINGER_SECS
        {
            self.state = Brew::Idle;
        }

        match progress {
            Some(payload) => self.observe_progress(payload, now),
            None => self.observe_status(mask, now),
        }

        if let Brew::Active { since, .. } = self.state
            && secs_between(since, now) >= MAX_BREW_SECS
        {
            self.state = Brew::Idle;
            self.stalled = true;
            self.saw_terminal = false;
            self.pending_since = None;
            self.pending_polls = 0;
        }

        // Both latches are maintained in either mode: a session that loses the
        // PROGRESS characteristic mid-brew must find the fallback machine's
        // history already warm rather than have to rebuild it.
        if mask & READY_BIT != 0 {
            self.saw_ready = true;
        }
        self.prev_mask = mask;

        (self.state != before).then_some(self.state)
    }

    /// [`Tracker::reset`] for a lost link, which first keeps what is known of a
    /// brew in progress as [`Tracker::interrupted`].
    ///
    /// Only a brew PROGRESS started was measured, so no other is kept.
    pub fn link_lost(&mut self) -> Option<Brew> {
        if let Brew::Active {
            since,
            product: Some(code),
            percent: Some(percent),
            ..
        } = self.state
            && self.source == Source::Progress
        {
            let (volume_ml, strength, strength2) = self.measurements(Some(code));
            self.interrupted = Some(Interrupted {
                code,
                started: since,
                partial: self.partial,
                recipe: self.recipe(),
                volume_ml,
                strength,
                strength2,
                resumable: true,
                percent,
                banked_ml: self.banked_ml,
                step_ml: self.step_ml,
                step_target_ml: self.step_target_ml,
            });
        }
        self.reset()
    }

    /// The brew the last lost link cut, if nothing has accounted for it yet.
    pub const fn interrupted(&self) -> Option<Interrupted> {
        self.interrupted
    }

    /// Drops [`Tracker::interrupted`], once a counter accounted for it.
    pub fn forget_interrupted(&mut self) {
        self.interrupted = None;
    }

    /// Drop everything but [`Tracker::interrupted`] and go idle. Returns
    /// `Some(Brew::Idle)` if that was a change.
    ///
    /// The ready latch goes too: after a reconnect the machine's state is
    /// unobserved, and re-deriving "a brew is running" from a ready bit that
    /// was never seen set in *this* session is precisely the mistake
    /// `Tracker::saw_ready` exists to prevent.
    pub fn reset(&mut self) -> Option<Brew> {
        let before = self.state;
        *self = Self {
            interrupted: self.interrupted,
            ..Self::new()
        };
        (self.state != before).then_some(self.state)
    }

    /// PROGRESS-driven tracking: the payload is the only witness.
    fn observe_progress(&mut self, payload: &BrewProgress, now: Uptime) {
        // Any sample that is not a running brew clears the wedge latch and the
        // fallback machine's candidate: both describe a situation the payload
        // has just contradicted.
        if !payload.active() {
            self.stalled = false;
            if let Some(brew) = &mut self.interrupted {
                brew.resumable = false;
            }
        }
        self.pending_since = None;
        self.pending_polls = 0;

        match self.state {
            Brew::Active { since, product, .. } => {
                if payload.active() {
                    self.saw_terminal |= payload.finished();
                    self.accumulate(payload);
                    self.publish_progress(payload, since);
                } else {
                    // The captured end sequence sets phase 0x3e and clears the
                    // recipe bytes in the same payload, so `finished()` here is
                    // the usual signal and `saw_terminal` only covers a machine
                    // that separates the two.
                    self.state = if payload.finished() || self.saw_terminal {
                        let (volume_ml, strength, strength2) = self.measurements(product);
                        Brew::Done {
                            since,
                            at: now,
                            product,
                            volume_ml,
                            strength,
                            strength2,
                        }
                    } else {
                        // An abort carries nothing: whatever was dispensed
                        // before the user cancelled is not a product, and
                        // reporting a partial volume would put it in the
                        // statistics as if it were one.
                        Brew::Idle
                    };
                    self.saw_terminal = false;
                }
            }
            Brew::Idle | Brew::Done { .. } => {
                if payload.active() && !self.stalled {
                    self.source = Source::Progress;
                    self.saw_terminal = payload.finished();
                    let resumed = self.interrupted.take_if(|b| b.resumed_by(payload, now));
                    let since = match resumed {
                        Some(brew) => {
                            self.resume_measuring(&brew, payload);
                            brew.started
                        }
                        None => {
                            self.begin_measuring(payload);
                            now
                        }
                    };
                    self.publish_progress(payload, since);
                }
            }
        }
    }

    /// Start a fresh measurement from the sample that opened the brew.
    ///
    /// Not [`Tracker::accumulate`]: that one reads `step_ml` as the previous
    /// sample of *this* brew, and at a start it still holds the last one's.
    fn begin_measuring(&mut self, payload: &BrewProgress) {
        self.banked_ml = 0;
        self.step_ml = payload.step_dispensed_ml();
        self.step_target_ml = payload.step_target_ml();
        self.strength = payload.strength1;
        self.strength2 = payload.strength2;
        self.strength_byte = payload.raw_strength1;
        self.first_target_ml = Some(payload.step_target_ml());
        self.first_second_byte = payload.raw_strength2;
        // A doppio's second grind has nothing dispensed in its step yet, but its
        // percent carries the first shot.
        self.partial = payload.phase == ProgressPhase::Pouring
            || payload.step_dispensed != 0
            || payload.percent != 0;
    }

    /// Carry an interrupted brew's measurement on with the first sample after the
    /// gap.
    fn resume_measuring(&mut self, brew: &Interrupted, payload: &BrewProgress) {
        self.banked_ml = brew.banked_ml;
        self.step_ml = brew.step_ml;
        self.step_target_ml = brew.step_target_ml;
        self.strength = brew.strength;
        self.strength2 = brew.strength2;
        self.partial = brew.partial;
        self.strength_byte = brew.recipe.strength_byte().unwrap_or(STRENGTH_UNKNOWN);
        self.first_target_ml = brew.recipe.target_ml();
        self.first_second_byte = brew.recipe.second_byte().unwrap_or(STRENGTH_UNKNOWN);
        self.accumulate(payload);
    }

    /// Fold one active sample into the running whole-product volume.
    ///
    /// The step boundary is `step_dispensed` falling back to the start
    /// ([`Tracker::step_ended`]): the machine zeroes it at the second shot of a
    /// double (docs/archive/RESEARCH.md), so the step that just ended is banked
    /// on that edge — at [`Tracker::step_poured`], which is what a *finished*
    /// step poured rather than what the last sample of it had seen — and the
    /// total is the bank plus the same reading of the step in progress.
    ///
    /// Both latches are updated *after* the bank: the payload that carries the
    /// reset is already the new step's, so the target banked with it has to be
    /// the old step's last-seen one.
    fn accumulate(&mut self, payload: &BrewProgress) {
        let step = payload.step_dispensed_ml();
        if self.step_ended(step) {
            self.banked_ml = self.banked_ml.saturating_add(self.step_poured());
        }
        self.step_ml = step;
        // Last word wins for the target as well as for the strengths below, and
        // for the same reason: the volume knob moves mid-pour (240 ml down to
        // 120 ml in the 2026-08-09 capture) and the machine honours the turn, so
        // the recipe that produced the coffee is the last one it reported.
        self.step_target_ml = payload.step_target_ml();
        // Same rule for the strengths: they follow the rotary knob mid-brew (a
        // doppio was captured going 4 beans -> 1).
        if payload.strength1.is_some() {
            self.strength = payload.strength1;
        }
        if payload.strength2.is_some() {
            self.strength2 = payload.strength2;
        }
        if payload.raw_strength1 != STRENGTH_UNKNOWN {
            self.strength_byte = payload.raw_strength1;
        }
    }

    /// Whether a dispensed reading of `step` means the step before it is over.
    ///
    /// A smaller reading alone does not: turning the volume knob down makes the
    /// machine report one quantum less for a sample (20 ml, then 15 ml, in both
    /// captured turns: 2026-08-09 hot water, 2026-08-14 2 Coffee). A step that
    /// ended had poured most of its target, and the next one starts near zero.
    const fn step_ended(&self, step: u16) -> bool {
        step < self.step_ml / 2 && self.step_ml > self.step_target_ml / 2
    }

    /// What a step that has just *ended* poured: the greater of the last
    /// dispensed reading and the last target the machine asked for.
    ///
    /// Only ever asked about a step the machine has finished with — a step-reset
    /// edge in [`Tracker::accumulate`], or the completion in
    /// [`Tracker::measurements`], which runs on a terminal payload alone.
    ///
    /// # Why the target is believed at all
    ///
    /// Mid-brew it is not: `step_target` tracks the volume knob live, so a knob
    /// turned during a pour moves it without any step having ended, which is why
    /// no *progress* reading is taken from it. That objection stops at the step
    /// boundary. A step the machine has closed is a recipe the machine has just
    /// demonstrated it completed, and the last target it reported is exactly that
    /// recipe — knob turns included, because the machine honours them (the
    /// 2026-08-09 capture's 240 -> 120 ml pour stopped at 120).
    ///
    /// # Why dispensed is the worse witness
    ///
    /// Byte 5 counts in 5 ml quanta, rounded down, sampled a couple of times a
    /// second, and the payload that ends a step clears the recipe bytes in the
    /// same read — so the final quantum of a step has an almost zero-width window
    /// in which to be seen (a 15 ml 2 Espressi read 10 ml a cup on 2026-08-13).
    ///
    /// # Why `max` and not the target alone
    ///
    /// One case has dispensed ahead of the target: a knob turned *below*
    /// what has already poured. The machine stops on the spot, so the cup holds
    /// the dispensed figure and the target is behind it. The greater of the two is
    /// the only reading that survives both that and the missed last quantum.
    const fn step_poured(&self) -> u16 {
        if self.step_target_ml > self.step_ml {
            self.step_target_ml
        } else {
            self.step_ml
        }
    }

    /// The whole-brew measurements for a brew that has just completed.
    ///
    /// Called for a *clean* completion — [`Tracker::observe_progress`] reaches it
    /// on the terminal phase (or a `saw_terminal` latched earlier), so an abort
    /// still publishes nothing — and for a brew the link cut
    /// ([`Tracker::link_lost`]), where the figures hold only if a counter later
    /// says that it completed. That is what licenses
    /// [`Tracker::step_poured`] to believe the last step's recipe target here: the
    /// machine says it finished, and a cancelled brew never gets this far.
    ///
    /// All `None` unless PROGRESS started this brew: a status-bit brew has no
    /// quantitative witness at all, and a brew that *began* in fallback mode
    /// and only later got a payload was already part-poured by then, so its
    /// bank would be a lower bound masquerading as a measurement.
    ///
    /// # The phantom second shot
    ///
    /// `strength2` survives only for a product whose byte 4 is proven to be a
    /// real second strength ([`strength2_is_genuine_ef562`], i.e. the doppio and
    /// nothing else). The payload's byte 4 cannot be believed on its own: the
    /// 2026-08-09 capture of a plain Coffee (0x03) has bytes 3 and 4 reading
    /// 0x08 for the whole brew, so summing them would describe a 4-bean coffee
    /// as "8 beans". On a doppio the same capture shows byte 4 following the
    /// knob across the shot boundary, so the filter has to be a product test
    /// rather than "ignore byte 4".
    ///
    /// The pairs are excluded even though they do brew twice: two cups from one
    /// grind setting is one strength, and their byte 4 has only ever been a
    /// phantom too — the 2026-08-13 2 Coffee (0x13) held a flat 0x00 there beside
    /// a byte 3 of 0xfe. So a pair reports shot 1, the knob setting that ground
    /// the beans.
    ///
    /// Discarded here rather than at latching time so that
    /// [`Tracker::begin_measuring`] and [`Tracker::accumulate`] stay a faithful
    /// copy of what the payload said (which is what makes them checkable against
    /// a capture), and the one judgement about what the bytes *mean* is made in
    /// the one place they become a measurement.
    ///
    /// An unknown product code drops it too: a code this crate cannot name
    /// cannot prove it has a second shot, and on the EF562 the phantom is what
    /// byte 4 usually is.
    ///
    /// # The pair products' second cup
    ///
    /// A pair ([`cup_count_ef562`]: 0x11, 0x12, 0x13, 0x3F) fills two cups from
    /// one press, and the payload reports per-cup volumes while it does — so
    /// the whole product is twice what bytes 5 and 6 add up to. On 2026-08-13 an
    /// X300 poured a 2 Coffee as 2 x 100 ml in 55 s while the payload's volumes
    /// came to 100 ml; a single 115 ml Coffee takes 31-39 s in the 2026-08-09
    /// capture, so two sequential cycles cannot fit in 55 s, and there was one
    /// brew event, no abort and no dispensed reset at 1 Hz.
    ///
    /// The multiplier is gated on `banked_ml == 0`. The observed mechanism is
    /// both cups filled in one pass, unwitnessed by [`Tracker::accumulate`]; a
    /// pair (or firmware) that pours its two cups as two banked cycles would
    /// already hold both in the bank, and multiplying would double-count — so a
    /// nonzero bank wins and no multiplier applies.
    ///
    /// # A doppio joined in its second shot
    ///
    /// The doppio always banks its first shot when both are watched, so an empty
    /// bank means the shot boundary went unseen. Both shots pour the same target,
    /// so the one that was seen stands for both.
    fn measurements(&self, product: Option<u8>) -> (Option<u16>, Option<u8>, Option<u8>) {
        if self.source != Source::Progress {
            return (None, None, None);
        }
        let strength2 = self
            .strength2
            .filter(|_| product.is_some_and(strength2_is_genuine_ef562));
        let poured = self.banked_ml.saturating_add(self.step_poured());
        let pours = match product {
            Some(_) if self.banked_ml != 0 => 1,
            Some(code) if strength2_is_genuine_ef562(code) => 2,
            Some(code) => cup_count_ef562(code),
            None => 1,
        };
        (
            Some(poured.saturating_mul(u16::from(pours))),
            self.strength,
            strength2,
        )
    }

    /// Republish an active brew from a fresh payload, keeping its start instant.
    /// Every field is re-read, so a knob turned mid-pour moves `target_ml` and
    /// a second shot resets `dispensed_ml`, both of which surface as a change.
    fn publish_progress(&mut self, payload: &BrewProgress, since: Uptime) {
        self.state = Brew::Active {
            since,
            phase: match payload.phase {
                ProgressPhase::Grinding => Phase::Grinding,
                ProgressPhase::Heating => Phase::Heating,
                ProgressPhase::Finished => Phase::Finishing,
                // Pouring, and anything unnamed while dispensing.
                // `Rinsing` cannot arrive here — a rinse leaves the
                // target volume at zero, so `BrewProgress::active` never lets
                // it reach a publish — but if the machine ever pairs that
                // phase with a real target, "something is coming out of the
                // spout" is the truthful reading of it.
                ProgressPhase::Pouring | ProgressPhase::Rinsing | ProgressPhase::Other(_) => {
                    Phase::Pouring
                }
            },
            product: Some(payload.product),
            percent: Some(payload.percent),
            dispensed_ml: Some(payload.step_dispensed_ml()),
            target_ml: Some(payload.step_target_ml()),
        };
    }

    /// Status-bit tracking, for the sample (or the dongle) that has no PROGRESS.
    fn observe_status(&mut self, mask: u64, now: Uptime) {
        let ready = mask & READY_BIT != 0;
        let barred = mask_has_blocking(mask) || mask & SUPPRESS_BITS != 0;

        match self.state {
            // A PROGRESS-driven brew is never ended by the alert bits: not by a
            // blocking alert (the machine can pause and resume mid-brew), and
            // not by this sample's missing payload.
            Brew::Active { .. } if self.source == Source::Progress => {}
            Brew::Active { since, .. } => {
                let rose = (mask & !self.prev_mask) & BREW_EVENT_BITS;
                self.state = if rose != 0 {
                    Brew::Done {
                        since,
                        at: now,
                        product: None,
                        volume_ml: None,
                        strength: None,
                        strength2: None,
                    }
                } else if barred {
                    // Nothing was dispensed as far as this mode can tell, so
                    // this is an abort, not a completion.
                    Brew::Idle
                } else {
                    Brew::Active {
                        since,
                        phase: status_phase(mask),
                        product: None,
                        percent: None,
                        dispensed_ml: None,
                        target_ml: None,
                    }
                };
            }
            Brew::Idle | Brew::Done { .. } => {
                if self.saw_ready && !ready && !barred && !self.stalled {
                    let since = *self.pending_since.get_or_insert(now);
                    self.pending_polls = self.pending_polls.saturating_add(1);
                    if self.pending_polls >= START_CONFIRM_POLLS {
                        self.source = Source::Status;
                        self.saw_terminal = false;
                        self.pending_since = None;
                        self.pending_polls = 0;
                        // Nothing here can measure, and the previous brew's
                        // bank must not be able to leak into this one's
                        // completion if a payload turns up mid-brew.
                        self.banked_ml = 0;
                        self.step_ml = 0;
                        self.step_target_ml = 0;
                        self.strength = None;
                        self.strength2 = None;
                        self.first_target_ml = None;
                        self.state = Brew::Active {
                            since,
                            phase: status_phase(mask),
                            product: None,
                            percent: None,
                            dispensed_ml: None,
                            target_ml: None,
                        };
                    }
                } else {
                    self.pending_since = None;
                    self.pending_polls = 0;
                    if ready {
                        self.stalled = false;
                    }
                }
            }
        }
    }
}

/// The most a bare alert mask can say about which phase a brew is in.
///
/// `coffee_rinsing` is checked first and *not* mapped to a phase of its own: a
/// rinse pours water, which is what a person sees, and inventing a fourth word
/// for it here would make the fallback mode's vocabulary richer than the
/// authoritative one's.
const fn status_phase(mask: u64) -> Phase {
    if mask & RINSING_BIT != 0 {
        Phase::Pouring
    } else if mask & HEATING_BIT != 0 {
        Phase::Heating
    } else {
        Phase::Pouring
    }
}

/// Whole seconds between two uptimes, saturating: a caller that hands over a
/// `now` older than the recorded instant gets 0, never a wrapped eternity.
const fn secs_between(from: Uptime, to: Uptime) -> u64 {
    to.as_millis().saturating_sub(from.as_millis()) / 1000
}

#[cfg(test)]
mod tests {
    use super::*;
    use jura_protocol::progress::MAX_PLAUSIBLE_STRENGTH_HALF_BEANS;

    /// The real coffee-pouring capture from `jura_protocol::progress`'s tests
    /// (EF562M, 2026-08-09, Coffee at 115 ml), as a base to mutate. Building
    /// every fixture through [`BrewProgress::parse`] tests against the real
    /// parser rather than against a hand-built struct.
    const COFFEE_POURING: [u8; 20] = [
        0x2a, 0x3c, 0x03, 0x08, 0x08, 0x09, 0x17, 0xff, 0xff, 0xff, 0xff, 0x11, 0xff, 0xff, 0x11,
        0x00, 0x28, 0x00, 0x00, 0x00,
    ];

    /// The all-idle payload: everything zero but the idle flag.
    const IDLE: [u8; 20] = [
        0x2a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x01, 0x00, 0x00, 0x00, 0x00,
    ];

    /// The terminal payload: phase 0x3e with the recipe bytes cleared.
    const TERMINAL: [u8; 20] = [
        0x2a, 0x3e, 0x30, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    /// The rinse-prompt blink, phase 0x70 with a zero target.
    const RINSE_PROMPT: [u8; 20] = [
        0x2a, 0x70, 0x24, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    /// Mutate the coffee capture: phase, dispensed and target (5 ml units) and
    /// percent, leaving every other byte exactly as the machine sent it.
    fn brewing(phase: u8, dispensed: u8, target: u8, percent: u8) -> BrewProgress {
        brewing_of(0x03, phase, dispensed, target, percent)
    }

    /// The same mutation on a chosen product code, for the two-shot products —
    /// the ones whose byte 4 is a real second shot rather than the phantom the
    /// machine repeats on a single (see [`Tracker::measurements`]).
    fn brewing_of(product: u8, phase: u8, dispensed: u8, target: u8, percent: u8) -> BrewProgress {
        let mut bytes = brewing_bytes(phase, dispensed, target, percent);
        bytes[2] = product;
        parse(&bytes)
    }

    /// [`brewing`]'s payload before parsing, for a test that sets more of it.
    fn brewing_bytes(phase: u8, dispensed: u8, target: u8, percent: u8) -> [u8; 20] {
        let mut bytes = COFFEE_POURING;
        bytes[1] = phase;
        bytes[5] = dispensed;
        bytes[6] = target;
        bytes[15] = 0x00;
        bytes[16] = percent;
        bytes
    }

    /// `bytes` parsed with `value` in both strength bytes.
    fn strength_byte(value: u8, mut bytes: [u8; 20]) -> BrewProgress {
        bytes[3] = value;
        bytes[4] = value;
        parse(&bytes)
    }

    fn parse(bytes: &[u8]) -> BrewProgress {
        BrewProgress::parse(bytes).expect("the captured payload parses")
    }

    /// Sets the idle flag on a payload without touching anything else, for the
    /// rinse-prompt blink, where the flag toggles under a constant phase.
    fn with_idle(bytes: &[u8; 20], idle: bool) -> BrewProgress {
        let mut copy = *bytes;
        copy[15] = u8::from(idle);
        parse(&copy)
    }

    /// A tracker plus a 1 Hz clock, matching the session's idle poll cadence
    /// (and its fallback-mode one, which never speeds up). A pour is sampled
    /// twice as often on the real thing; nothing here depends on that, since
    /// every deadline the tracker owns is measured in seconds off the [`Uptime`]
    /// it is handed rather than in polls.
    struct Sim {
        tracker: Tracker,
        secs: u64,
    }

    impl Sim {
        fn new() -> Self {
            Self {
                tracker: Tracker::new(),
                secs: 0,
            }
        }

        fn now(&self) -> Uptime {
            Uptime::from_secs(self.secs)
        }

        /// One poll with a PROGRESS payload and a quiet alert mask.
        fn tick(&mut self, payload: &BrewProgress) -> Option<Brew> {
            self.tick_with(0, Some(payload))
        }

        /// One poll with no PROGRESS payload (fallback mode, or a failed read).
        fn tick_mask(&mut self, mask: u64) -> Option<Brew> {
            self.tick_with(mask, None)
        }

        fn tick_with(&mut self, mask: u64, payload: Option<&BrewProgress>) -> Option<Brew> {
            self.secs += 1;
            let now = self.now();
            self.tracker.observe(mask, payload, now)
        }

        /// Poll `n` times with the same input, returning the last change seen.
        fn hold(&mut self, n: u64, mask: u64, payload: Option<&BrewProgress>) -> Option<Brew> {
            let mut last = None;
            for _ in 0..n {
                last = self.tick_with(mask, payload).or(last);
            }
            last
        }
    }

    /// The ordinary case end to end: idle, grind, pour, terminal payload,
    /// celebration, and back to idle after the linger.
    #[test]
    fn progress_drives_a_whole_brew() {
        let mut sim = Sim::new();
        let idle = parse(&IDLE);

        assert_eq!(sim.tick(&idle), None);
        assert_eq!(sim.tracker.state(), Brew::Idle);

        // The button is pressed: grinding, nothing dispensed yet.
        let change = sim.tick(&brewing(0x39, 0x00, 0x17, 0)).expect("a start");
        let started = sim.now();
        assert_eq!(
            change,
            Brew::Active {
                since: started,
                phase: Phase::Grinding,
                product: Some(0x03),
                percent: Some(0),
                dispensed_ml: Some(0),
                target_ml: Some(115),
            }
        );

        // Grinding on: identical payload, so nothing to republish.
        assert_eq!(sim.tick(&brewing(0x39, 0x00, 0x17, 0)), None);

        // Pouring, 45 of 115 ml, 40%.
        let change = sim.tick(&brewing(0x3c, 0x09, 0x17, 40)).expect("a change");
        assert!(matches!(
            change,
            Brew::Active {
                phase: Phase::Pouring,
                dispensed_ml: Some(45),
                target_ml: Some(115),
                percent: Some(40),
                ..
            }
        ));
        assert_eq!(change.started(), Some(started));

        // A 31 s pour, the shortest observed. Percent stops at 90 because the
        // payload can clear from there, and completion must not need 100.
        sim.hold(28, 0, Some(&brewing(0x3c, 0x15, 0x17, 90)));
        let elapsed = sim.tracker.state().elapsed_secs(sim.now());
        assert_eq!(elapsed, Some(30));

        // The terminal payload clears the recipe bytes in the same read.
        let done = sim.tick(&parse(&TERMINAL)).expect("a completion");
        assert_eq!(
            done,
            Brew::Done {
                since: started,
                at: sim.now(),
                product: Some(0x03),
                // The 115 ml recipe, not the 105 ml (0x15 × 5) that the last
                // sample before the terminal read had witnessed: the machine
                // reached its terminal phase, so it poured the step it was
                // asked for — see `Tracker::step_poured`.
                volume_ml: Some(115),
                strength: Some(8),
                // The capture's byte 4 also reads 0x08 here, and a Coffee has no
                // second shot — see `the_phantom_second_shot_of_a_single_is_dropped`.
                strength2: None,
            }
        );
        assert!(!done.active());
        // The duration freezes at the brew's length rather than ticking on.
        let frozen = done.elapsed_secs(sim.now());
        assert_eq!(frozen, Some(31));

        // The idle flag comes back a second later; the celebration holds.
        assert_eq!(sim.tick(&parse(&IDLE)), None);
        assert_eq!(sim.tracker.state(), done);
        assert_eq!(sim.tracker.state().elapsed_secs(sim.now()), frozen);

        // Nine seconds in, still celebrating; at ten it lapses.
        assert_eq!(sim.hold(8, 0, Some(&parse(&IDLE))), None);
        let back = sim.tick(&parse(&IDLE)).expect("the linger to lapse");
        assert_eq!(back, Brew::Idle);
        assert_eq!(back.elapsed_secs(sim.now()), None);
        assert_eq!(back.started(), None);
    }

    /// A doppio: two grind/pour cycles under one `Active`, with the step
    /// volume resetting and the whole-product percent carrying across.
    #[test]
    fn a_double_stays_one_brew_across_both_shots() {
        let mut sim = Sim::new();
        sim.tick(&parse(&IDLE));

        sim.tick(&brewing_of(0x30, 0x39, 0x00, 0x09, 0))
            .expect("a start");
        let started = sim.tracker.state().started().expect("a start instant");

        sim.tick(&brewing_of(0x30, 0x3c, 0x09, 0x09, 50))
            .expect("pouring");

        // Second shot: dispensed back to zero, percent still 50, phase back to
        // grinding — and it is the *same* brew, not a second one.
        let change = sim
            .tick(&brewing_of(0x30, 0x39, 0x00, 0x09, 50))
            .expect("shot two");
        assert_eq!(
            change,
            Brew::Active {
                since: started,
                phase: Phase::Grinding,
                product: Some(0x30),
                percent: Some(50),
                dispensed_ml: Some(0),
                target_ml: Some(45),
            }
        );

        sim.tick(&brewing_of(0x30, 0x3c, 0x09, 0x09, 90))
            .expect("pouring");
        let done = sim.tick(&parse(&TERMINAL)).expect("a completion");
        assert_eq!(done.started(), Some(started));
        // Both shots add up: 45 ml banked at the reset plus 45 ml in the second
        // step. A tracker that believed the last step alone would report a
        // doppio as an espresso.
        assert!(matches!(
            done,
            Brew::Done {
                volume_ml: Some(90),
                strength: Some(8),
                // A doppio's byte 4 is a real second shot, so it is kept and
                // summed: 16 half-beans, eight beans of grounds for two shots.
                strength2: Some(8),
                ..
            }
        ));
        assert_eq!(done.strength_half_beans(), Some(16));
    }

    /// From the 2026-08-09 capture: on a plain Coffee (0x03) the payload puts
    /// shot 1's strength in byte 4 as well, for every sample of the brew, so
    /// summing the two would report a 4-bean coffee as eight beans.
    ///
    /// The fixture is the capture's own shape — bytes 3 and 4 both 0x08
    /// throughout — so this fails if the phantom is believed.
    #[test]
    fn the_phantom_second_shot_of_a_single_is_dropped() {
        let mut sim = Sim::new();
        for byte in [3usize, 4] {
            assert_eq!(
                COFFEE_POURING[byte], 0x08,
                "the capture has 0x08 in byte {byte}"
            );
        }

        sim.tick(&brewing(0x39, 0x00, 0x17, 0)).expect("a start");
        sim.hold(20, 0, Some(&brewing(0x3c, 0x15, 0x17, 90)));
        let done = sim.tick(&parse(&TERMINAL)).expect("a completion");

        assert!(matches!(
            done,
            Brew::Done {
                product: Some(0x03),
                strength: Some(8),
                strength2: None,
                ..
            }
        ));
        // Eight half-beans — four beans — not the sixteen the two bytes hold.
        assert_eq!(done.strength_half_beans(), Some(8));
    }

    /// A product code this crate cannot name gets the same treatment: it cannot
    /// prove it has a second shot, and on the EF562 byte 4 is
    /// usually the phantom, so the sum stays shot 1's alone.
    #[test]
    fn an_unnamed_product_keeps_only_its_first_shot() {
        let mut sim = Sim::new();
        sim.tick(&brewing_of(0x77, 0x3c, 0x09, 0x17, 40))
            .expect("a start");
        let done = sim.tick(&parse(&TERMINAL)).expect("a completion");
        assert!(matches!(
            done,
            Brew::Done {
                product: Some(0x77),
                strength: Some(8),
                strength2: None,
                ..
            }
        ));
    }

    /// The doppio as the capture recorded it: the knob moved from 4 beans to 1
    /// during the first shot (byte 3 going 0x07 → 0x02 while byte 4 held 0x08),
    /// and the second shot's payload reported 0x02 in both bytes. Last word wins
    /// per shot, so the brew used 2 + 2 half-beans — the one product whose two
    /// shots are summed.
    #[test]
    fn a_doppios_two_shots_are_both_real_and_add_up() {
        let mut sim = Sim::new();
        let shot = |b3: u8, b4: u8, phase: u8, dispensed: u8, percent: u8| {
            let mut bytes = COFFEE_POURING;
            bytes[1] = phase;
            bytes[2] = 0x30;
            bytes[3] = b3;
            bytes[4] = b4;
            bytes[5] = dispensed;
            bytes[6] = 0x09;
            bytes[15] = 0x00;
            bytes[16] = percent;
            parse(&bytes)
        };

        // Shot 1, with the strength knob turned mid-grind.
        sim.tick(&shot(0x07, 0x08, 0x39, 0x00, 0)).expect("a start");
        sim.tick(&shot(0x02, 0x08, 0x39, 0x00, 10))
            .expect("the knob");
        sim.tick(&shot(0x02, 0x08, 0x3c, 0x09, 50))
            .expect("pouring");
        // Shot 2: the step volume resets and byte 4 follows the knob down too.
        sim.tick(&shot(0x02, 0x02, 0x39, 0x00, 50))
            .expect("shot two");
        sim.tick(&shot(0x02, 0x02, 0x3c, 0x09, 90))
            .expect("pouring");

        let done = sim.tick(&parse(&TERMINAL)).expect("a completion");
        assert!(matches!(
            done,
            Brew::Done {
                product: Some(0x30),
                volume_ml: Some(90),
                strength: Some(2),
                strength2: Some(2),
                ..
            }
        ));
        assert_eq!(done.strength_half_beans(), Some(4));
    }

    /// The 2026-08-13 2 Coffee (0x13) as the machine reported it: 2 x 100 ml in
    /// one pass, byte 3 at 0xfe for the whole brew and byte 4 at a flat 0x00,
    /// dispensed climbing to 20 (100 ml) with no reset anywhere.
    ///
    /// The volume is 200: per-cup figures, two cups
    /// ([`Tracker::measurements`]). The strength is 10 half-beans — five beans,
    /// the top of the knob — because 0xfe is read as the knob's maximum
    /// ([`jura_protocol::progress::KNOB_MAX_MARKER`]). Byte 4's zero
    /// contributes nothing: it is not believed on a pair
    /// ([`strength2_is_genuine_ef562`]), and a zero on a product whose byte 4
    /// is a phantom is not a reading of "no beans at all".
    #[test]
    fn the_live_2_coffee_reads_its_volume_and_its_maximum_strength() {
        let mut sim = Sim::new();
        let cup = |phase: u8, dispensed: u8, percent: u8| {
            let mut bytes = COFFEE_POURING;
            bytes[1] = phase;
            bytes[2] = 0x13;
            bytes[3] = 0xfe;
            bytes[4] = 0x00;
            bytes[5] = dispensed;
            // 100 ml a cup, the recipe volume the user had set.
            bytes[6] = 0x14;
            bytes[15] = 0x00;
            bytes[16] = percent;
            parse(&bytes)
        };

        // One pass over 55 s at the session's 1 Hz: dispensed only ever climbs,
        // so there is no step boundary to bank and `banked_ml` stays zero.
        sim.tick(&cup(0x39, 0x00, 0)).expect("a start");
        for (dispensed, percent) in [(0x05u8, 20u8), (0x0a, 50), (0x0f, 70), (0x14, 90)] {
            sim.hold(13, 0, Some(&cup(0x3c, dispensed, percent)));
        }
        let done = sim.tick(&parse(&TERMINAL)).expect("a completion");

        assert!(matches!(
            done,
            Brew::Done {
                product: Some(0x13),
                volume_ml: Some(200),
                strength: Some(10),
                strength2: None,
                ..
            }
        ));
        assert_eq!(
            done.strength_half_beans(),
            Some(10),
            "five beans, not the 127 that 254 half-beans read as"
        );
    }

    /// A pair with a believable byte 4, which is the shape that would fool a
    /// two-shot test: 0x08 in both bytes, 100 ml a cup. The volume doubles and
    /// the strength stays shot 1's alone — two cups from one grind setting, so
    /// summing byte 4 in would describe eight beans of grounds where four went.
    #[test]
    fn a_pair_doubles_its_volume_and_reports_one_strength() {
        let mut sim = Sim::new();
        let cup = |phase: u8, dispensed: u8, percent: u8| {
            let mut bytes = COFFEE_POURING;
            bytes[1] = phase;
            bytes[2] = 0x12;
            bytes[5] = dispensed;
            bytes[6] = 0x14;
            bytes[15] = 0x00;
            bytes[16] = percent;
            parse(&bytes)
        };
        assert_eq!(cup(0x3c, 0x00, 0).strength2, Some(8), "byte 4 looks real");

        sim.tick(&cup(0x39, 0x00, 0)).expect("a start");
        sim.hold(20, 0, Some(&cup(0x3c, 0x0a, 50)));
        sim.hold(20, 0, Some(&cup(0x3c, 0x14, 90)));
        let done = sim.tick(&parse(&TERMINAL)).expect("a completion");

        assert!(matches!(
            done,
            Brew::Done {
                product: Some(0x12),
                volume_ml: Some(200),
                strength: Some(8),
                strength2: None,
                ..
            }
        ));
        assert_eq!(done.strength_half_beans(), Some(8));
    }

    /// An unobserved case, and the reason the multiplier is guarded on an empty
    /// bank: a pair that pours its two cups as two *banked* cycles. Then
    /// [`Tracker::accumulate`] has already summed them, and doubling on top would
    /// report four cups. A nonzero bank wins, so a dispensed reset turns the
    /// doubling off.
    #[test]
    fn a_pair_that_banks_a_cycle_is_not_doubled() {
        let mut sim = Sim::new();
        let cup = |phase: u8, dispensed: u8, percent: u8| {
            let mut bytes = COFFEE_POURING;
            bytes[1] = phase;
            bytes[2] = 0x13;
            bytes[5] = dispensed;
            bytes[6] = 0x14;
            bytes[15] = 0x00;
            bytes[16] = percent;
            parse(&bytes)
        };

        // Cup one to 100 ml, then dispensed drops back to zero — the witnessed
        // second cycle — and cup two climbs to 100 ml again.
        sim.tick(&cup(0x39, 0x00, 0)).expect("a start");
        sim.hold(20, 0, Some(&cup(0x3c, 0x14, 50)));
        sim.tick(&cup(0x39, 0x00, 50)).expect("cup two");
        sim.hold(20, 0, Some(&cup(0x3c, 0x14, 90)));
        let done = sim.tick(&parse(&TERMINAL)).expect("a completion");

        // 100 banked plus 100 in the last step: the two cups, counted once each.
        assert!(matches!(
            done,
            Brew::Done {
                volume_ml: Some(200),
                ..
            }
        ));
    }

    /// The last line of the same defence: whatever the shots say, the total that
    /// reaches the ticker's `u8` slot and the flash record's strength byte can
    /// never *be* [`STRENGTH_UNKNOWN`], the "unknown" both spell with 0xFF.
    ///
    /// It holds because the parser bounds each shot, so the widest total is 48 —
    /// [`total_strength`]'s saturating add is the floor under that, not the
    /// thing keeping it true.
    #[test]
    fn a_summed_strength_can_never_collide_with_the_unknown_sentinel() {
        let max = MAX_PLAUSIBLE_STRENGTH_HALF_BEANS;
        assert_eq!(total_strength(Some(max), Some(max)), Some(48));
        for first in 0..=max {
            for second in 0..=max {
                let total = total_strength(Some(first), Some(second)).expect("both are readings");
                assert!(
                    total < STRENGTH_UNKNOWN,
                    "{first} + {second} half-beans reached the sentinel"
                );
            }
        }

        // And no payload can hand the tracker a shot above that bound — which is
        // what turns the arithmetic above into a fact about the real machine.
        for raw in 0u8..=u8::MAX {
            let mut bytes = COFFEE_POURING;
            bytes[3] = raw;
            bytes[4] = raw;
            let payload = parse(&bytes);
            for shot in [payload.strength1, payload.strength2] {
                assert!(
                    shot.is_none_or(|half_beans| half_beans <= max),
                    "byte {raw:#04x} parsed as a strength above the bound"
                );
            }
        }
    }

    /// A knob turned mid-pour moves `step_target`, and that must not read as a
    /// step boundary: the dispensed volume kept climbing throughout, so there is
    /// one step and nothing to bank.
    ///
    /// The volume is the *last* target, 120 ml, not the 75 ml the last sample of
    /// the pour had witnessed and not the 240 ml the brew was started with: one
    /// completed step, and the machine honours the turn (see
    /// [`Tracker::step_poured`]).
    #[test]
    fn a_knob_turn_mid_pour_does_not_bank_a_step() {
        let mut sim = Sim::new();
        sim.tick(&brewing(0x3c, 0x03, 0x30, 10)).expect("a start");
        // 240 ml down to 120 ml, as captured, while the pour goes on.
        sim.tick(&brewing(0x3c, 0x09, 0x18, 40)).expect("the knob");
        sim.tick(&brewing(0x3c, 0x0f, 0x18, 80))
            .expect("pouring on");

        let done = sim.tick(&parse(&TERMINAL)).expect("a completion");
        assert!(matches!(
            done,
            Brew::Done {
                volume_ml: Some(120),
                ..
            }
        ));
    }

    /// The dispensed reading slips back one quantum as the knob turns: the
    /// 2026-08-14 2 Coffee's samples, 100 ml a cup turned down to 60 ml.
    #[test]
    fn a_reading_that_slips_back_with_the_knob_is_not_a_new_step() {
        let mut sim = Sim::new();
        let cup = |dispensed: u8, target: u8, percent: u8| {
            let mut bytes = COFFEE_POURING;
            bytes[2] = 0x13;
            bytes[5] = dispensed;
            bytes[6] = target;
            bytes[15] = 0x00;
            bytes[16] = percent;
            parse(&bytes)
        };
        sim.tick(&cup(2, 20, 10)).expect("a start");
        sim.tick(&cup(4, 20, 20)).expect("pouring");
        sim.tick(&cup(3, 19, 20)).expect("the knob");
        sim.tick(&cup(4, 12, 40)).expect("still turning");
        sim.tick(&cup(12, 12, 100)).expect("the last sample");

        let done = sim.tick(&parse(&TERMINAL)).expect("a completion");
        assert!(matches!(
            done,
            Brew::Done {
                volume_ml: Some(120),
                ..
            }
        ));
    }

    /// The same slip on the first quantum of a pour, where it reaches zero.
    #[test]
    fn a_first_quantum_that_slips_back_to_zero_is_not_a_new_step() {
        let mut sim = Sim::new();
        sim.tick(&brewing(0x3c, 1, 48, 0)).expect("a start");
        sim.tick(&brewing(0x3c, 0, 40, 0)).expect("the knob");
        sim.tick(&brewing(0x3c, 24, 24, 100)).expect("poured");

        let done = sim.tick(&parse(&TERMINAL)).expect("a completion");
        assert!(matches!(
            done,
            Brew::Done {
                volume_ml: Some(120),
                ..
            }
        ));
    }

    /// The knob turned *below* what has already poured: 75 ml out, then a target
    /// of 50 ml, and the machine stops on the spot. This is the one case where
    /// dispensed is ahead of the recipe, so the reading has to be the dispensed
    /// one — which is why [`Tracker::step_poured`] takes the greater of the two
    /// rather than the target.
    #[test]
    fn a_knob_turned_below_what_poured_reports_what_poured() {
        let mut sim = Sim::new();
        sim.tick(&brewing(0x3c, 0x03, 0x30, 10)).expect("a start");
        sim.tick(&brewing(0x3c, 0x0f, 0x30, 60)).expect("pouring");
        // 240 ml down to 50 ml with 75 ml already in the cup.
        sim.tick(&brewing(0x3c, 0x0f, 0x0a, 100)).expect("the knob");

        let done = sim.tick(&parse(&TERMINAL)).expect("a completion");
        assert!(matches!(
            done,
            Brew::Done {
                volume_ml: Some(75),
                ..
            }
        ));
    }

    /// The missed last quantum, which is what the recipe rule exists for: byte 5
    /// counts in 5 ml steps and the payload that ends the brew clears it, so the
    /// last sample of a 115 ml Coffee can easily be 110. The cup still holds
    /// 115 ml.
    #[test]
    fn a_brew_one_quantum_short_at_the_end_reports_its_recipe() {
        let mut sim = Sim::new();
        sim.tick(&brewing(0x39, 0x00, 0x17, 0)).expect("a start");
        sim.hold(20, 0, Some(&brewing(0x3c, 0x16, 0x17, 90)));
        let done = sim.tick(&parse(&TERMINAL)).expect("a completion");
        assert!(matches!(
            done,
            Brew::Done {
                volume_ml: Some(115),
                ..
            }
        ));
    }

    /// The 2026-08-13 2 Espressi: a 15 ml-a-cup recipe whose last sample read
    /// 10 ml. The recipe rule and the pair doubling compose — 15 ml a cup,
    /// doubled to 30.
    #[test]
    fn a_pair_one_quantum_short_a_cup_doubles_its_recipe() {
        let mut sim = Sim::new();
        let cup = |phase: u8, dispensed: u8, percent: u8| {
            let mut bytes = COFFEE_POURING;
            bytes[1] = phase;
            bytes[2] = 0x12;
            bytes[5] = dispensed;
            // 15 ml a cup, the recipe the machine was set to.
            bytes[6] = 0x03;
            bytes[15] = 0x00;
            bytes[16] = percent;
            parse(&bytes)
        };

        sim.tick(&cup(0x39, 0x00, 0)).expect("a start");
        sim.hold(6, 0, Some(&cup(0x3c, 0x02, 90)));
        let done = sim.tick(&parse(&TERMINAL)).expect("a completion");
        assert!(matches!(
            done,
            Brew::Done {
                product: Some(0x12),
                volume_ml: Some(30),
                ..
            }
        ));
    }

    /// Hot water: the strengths do not apply, and `None` says so rather than
    /// reporting zero beans.
    #[test]
    fn a_product_without_a_strength_reports_none() {
        let mut sim = Sim::new();
        let pouring = parse(&[
            0x2a, 0x41, 0x0d, 0xff, 0xff, 0x09, 0x18, 0xff, 0xff, 0xff, 0xff, 0x22, 0xff, 0xff,
            0x00, 0x00, 0x28, 0x00, 0x00, 0x00,
        ]);
        sim.tick(&pouring).expect("a start");
        let done = sim.tick(&parse(&TERMINAL)).expect("a completion");
        assert!(matches!(
            done,
            Brew::Done {
                product: Some(0x0d),
                // The 120 ml portion it was asked for, not the 45 ml the one
                // pouring sample had seen.
                volume_ml: Some(120),
                strength: None,
                strength2: None,
                ..
            }
        ));
        // No beans at all is `None`, never a zero anybody could total up.
        assert_eq!(done.strength_half_beans(), None);
    }

    /// An abort carries no measurements at all, because it is not a product: the
    /// 45 ml that did come out belong to no cup anybody drank, and publishing
    /// them would put a brew in the statistics that never finished. This is
    /// also the case the recipe rule must not touch: the aborted brew had
    /// a 115 ml target and it goes nowhere near
    /// [`Tracker::measurements`] — [`Brew::Idle`] carries no volume field to fill
    /// in.
    #[test]
    fn an_abort_carries_no_measurements() {
        let mut sim = Sim::new();
        sim.tick(&brewing(0x3c, 0x09, 0x17, 40)).expect("a start");
        assert_eq!(sim.tick(&parse(&IDLE)), Some(Brew::Idle));

        // ... and the next brew starts from zero rather than inheriting them: it
        // reports its own 115 ml recipe, where an inherited bank would have made
        // that 160.
        sim.tick(&brewing(0x3c, 0x02, 0x17, 10)).expect("a start");
        let done = sim.tick(&parse(&TERMINAL)).expect("a completion");
        assert!(matches!(
            done,
            Brew::Done {
                volume_ml: Some(115),
                ..
            }
        ));
    }

    /// Fallback mode measures nothing, and a payload arriving mid-brew does not
    /// let it pretend otherwise: the brew was already part-poured by then, so a
    /// bank started there would be a lower bound dressed up as a measurement.
    #[test]
    fn a_fallback_brew_measures_nothing_even_if_a_payload_turns_up() {
        let mut sim = Sim::new();
        sim.tick_mask(READY_BIT);
        sim.tick_mask(0);
        assert!(sim.tick_mask(0).expect("a start").active());

        sim.tick(&brewing(0x3c, 0x09, 0x17, 40));
        let done = sim.tick(&parse(&TERMINAL)).expect("a completion");
        assert!(matches!(
            done,
            Brew::Done {
                volume_ml: None,
                strength: None,
                strength2: None,
                ..
            }
        ));
    }

    /// The volume knob turned mid-pour (240 ml down to 120 ml was the live
    /// capture): the target moves and that alone is a published change.
    #[test]
    fn a_knob_turn_mid_pour_is_a_change() {
        let mut sim = Sim::new();
        sim.tick(&brewing(0x3c, 0x09, 0x30, 20)).expect("a start");
        assert_eq!(sim.tick(&brewing(0x3c, 0x09, 0x30, 20)), None);

        let change = sim.tick(&brewing(0x3c, 0x09, 0x18, 20)).expect("a change");
        assert!(matches!(
            change,
            Brew::Active {
                target_ml: Some(120),
                dispensed_ml: Some(45),
                ..
            }
        ));
    }

    /// With a cleaning alert pending, `coffee_ready` and the PROGRESS
    /// idle flag both blink at ~2 s while phase 0x70 sits there with a zero
    /// target. Twenty polls of it must leave the tracker exactly where it
    /// started.
    #[test]
    fn the_rinse_prompt_blink_never_starts_a_brew() {
        let mut sim = Sim::new();
        // cleaning_alert (34) pending, ready (13) blinking with the idle flag.
        let cleaning = 1u64 << 34;
        for poll in 0..20 {
            let blink = poll % 4 < 2;
            let payload = with_idle(&RINSE_PROMPT, !blink);
            let mask = cleaning | if blink { READY_BIT } else { 0 };
            assert_eq!(sim.tick_with(mask, Some(&payload)), None, "poll {poll}");
        }
        assert_eq!(sim.tracker.state(), Brew::Idle);
    }

    /// A brew the user cancels: `active` goes false without the payload ever
    /// reaching the terminal phase. Nothing was completed, so nothing is
    /// celebrated.
    #[test]
    fn an_abort_goes_straight_to_idle() {
        let mut sim = Sim::new();
        sim.tick(&brewing(0x3c, 0x09, 0x17, 40)).expect("a start");

        let change = sim.tick(&parse(&IDLE)).expect("the abort");
        assert_eq!(change, Brew::Idle);
        assert!(!change.active());
    }

    /// A blocking alert mid-brew (a nudged drip tray) does not end a
    /// PROGRESS-driven brew: the machine may pause and resume, and the payload
    /// keeps saying `active` while it does.
    #[test]
    fn a_blocking_alert_does_not_abort_a_progress_brew() {
        let mut sim = Sim::new();
        let pouring = brewing(0x3c, 0x09, 0x17, 40);
        sim.tick(&pouring).expect("a start");
        let started = sim.tracker.state().started();

        // insert_tray (0) is a Block alert; ready (13) is gone too.
        let tray = 1u64 << 0;
        assert_eq!(sim.hold(5, tray, Some(&pouring)), None);
        assert!(sim.tracker.state().active());
        assert_eq!(sim.tracker.state().started(), started);

        // It finishes normally once the tray is back.
        let done = sim.tick_with(0, Some(&parse(&TERMINAL))).expect("the end");
        assert!(matches!(done, Brew::Done { .. }));
    }

    /// A payload that wedges mid-brew with the link alive: the backstop fires,
    /// and the latch stops the very next identical sample from restarting it.
    #[test]
    fn a_wedged_payload_times_out_and_stays_out() {
        let mut sim = Sim::new();
        let pouring = brewing(0x3c, 0x09, 0x17, 40);
        sim.tick(&pouring).expect("a start");

        assert_eq!(sim.hold(MAX_BREW_SECS - 1, 0, Some(&pouring)), None);
        assert!(sim.tracker.state().active());

        let change = sim.tick(&pouring).expect("the backstop");
        assert_eq!(change, Brew::Idle);

        // Still wedged: no flapping back into a brew.
        assert_eq!(sim.hold(30, 0, Some(&pouring)), None);
        assert_eq!(sim.tracker.state(), Brew::Idle);

        // Once the payload moves again, a real brew is tracked again.
        sim.tick(&parse(&IDLE));
        assert!(sim.tick(&pouring).expect("a fresh start").active());
    }

    /// A dropped GATT read downgrades one sample to fallback mode. That is an
    /// absence of evidence, not evidence of an end.
    #[test]
    fn a_failed_read_mid_brew_does_not_end_it() {
        let mut sim = Sim::new();
        let pouring = brewing(0x3c, 0x09, 0x17, 40);
        sim.tick(&pouring).expect("a start");
        let started = sim.tracker.state().started();

        // Two failed reads, one of them under a blocking alert, and a
        // BREW_EVENT_BITS rise for good measure — none of it applies.
        assert_eq!(sim.tick_mask(0), None);
        assert_eq!(sim.tick_mask(1u64 << 0), None);
        assert_eq!(sim.tick_mask(BREW_EVENT_BITS), None);
        assert!(sim.tracker.state().active());
        assert_eq!(sim.tracker.state().started(), started);

        let done = sim.tick(&parse(&TERMINAL)).expect("the end");
        assert!(matches!(done, Brew::Done { .. }));
    }

    /// Fallback mode, the happy path: ready seen set, ready falls, two polls
    /// confirm, and the rising edge of the event bits completes it.
    #[test]
    fn fallback_starts_on_a_falling_ready_and_ends_on_the_event_bits() {
        let mut sim = Sim::new();

        // The ready screen, which arms the latch.
        assert_eq!(sim.tick_mask(READY_BIT), None);
        // Ready falls; one poll is not yet a brew.
        let fell_at = Uptime::from_secs(sim.secs + 1);
        assert_eq!(sim.tick_mask(0), None);
        // The second consecutive poll starts it, dated from the first.
        let change = sim.tick_mask(0).expect("a start");
        assert_eq!(
            change,
            Brew::Active {
                since: fell_at,
                phase: Phase::Pouring,
                product: None,
                percent: None,
                dispensed_ml: None,
                target_ml: None,
            }
        );

        // heating_up (12) is the one phase the bits can refine.
        let change = sim.tick_mask(1u64 << 12).expect("a phase change");
        assert!(matches!(
            change,
            Brew::Active {
                phase: Phase::Heating,
                ..
            }
        ));
        // coffee_rinsing (18) reads as pouring, not as a phase of its own.
        assert!(matches!(
            sim.tick_mask(1u64 << 18).expect("a phase change"),
            Brew::Active {
                phase: Phase::Pouring,
                ..
            }
        ));

        // coffee_ready rising is a BREW_EVENT_BITS edge: the brew completed.
        let done = sim.tick_mask(READY_BIT).expect("a completion");
        assert_eq!(
            done,
            Brew::Done {
                since: fell_at,
                at: sim.now(),
                product: None,
                volume_ml: None,
                strength: None,
                strength2: None,
            }
        );
        assert_eq!(done.elapsed_secs(sim.now()), Some(4));
    }

    /// A session that connects while the machine is already rinsing at
    /// power-up sees a permanently clear ready bit. Without the latch that
    /// reads as one very long brew.
    #[test]
    fn fallback_never_starts_before_ready_has_been_seen() {
        let mut sim = Sim::new();
        assert_eq!(sim.hold(30, 1u64 << 18, None), None);
        assert_eq!(sim.tracker.state(), Brew::Idle);

        // The latch arms only on a real ready bit.
        sim.tick_mask(READY_BIT);
        sim.tick_mask(0);
        assert!(sim.tick_mask(0).expect("a start").active());
    }

    /// One poll of a clear ready bit is a blink, a dropped sample or the
    /// machine drawing a screen — not a brew.
    #[test]
    fn fallback_filters_a_single_poll_glitch() {
        let mut sim = Sim::new();
        sim.tick_mask(READY_BIT);
        for _ in 0..5 {
            assert_eq!(sim.tick_mask(0), None);
            assert_eq!(sim.tick_mask(READY_BIT), None);
        }
        assert_eq!(sim.tracker.state(), Brew::Idle);
    }

    /// The suppression list: `welcome` drops the ready screen at power-up, and
    /// a blocking alert does the same. Neither may be read as a button press.
    #[test]
    fn fallback_ignores_suppressed_and_blocked_falls() {
        for mask in [1u64 << 11, 1u64 << 36, 1u64 << 1] {
            let mut sim = Sim::new();
            sim.tick_mask(READY_BIT);
            assert_eq!(sim.hold(10, mask, None), None, "mask {mask:#x}");
            assert_eq!(sim.tracker.state(), Brew::Idle);
        }
    }

    /// A blocking alert *during* a fallback brew aborts it: this mode has no
    /// way to tell a pause from an end, and a fabricated completion would move
    /// a counter nobody dispensed.
    #[test]
    fn fallback_aborts_on_a_blocking_alert() {
        let mut sim = Sim::new();
        sim.tick_mask(READY_BIT);
        sim.tick_mask(0);
        assert!(sim.tick_mask(0).expect("a start").active());

        // empty_grounds (2) is a Block alert.
        let change = sim.tick_mask(1u64 << 2).expect("the abort");
        assert_eq!(change, Brew::Idle);
    }

    /// The backstop is not PROGRESS-only: a fallback brew whose event bits
    /// never arrive is also released.
    #[test]
    fn fallback_brews_also_time_out() {
        let mut sim = Sim::new();
        sim.tick_mask(READY_BIT);
        sim.tick_mask(0);
        assert!(sim.tick_mask(0).expect("a start").active());

        assert_eq!(sim.hold(MAX_BREW_SECS - 2, 0, None), None);
        assert_eq!(sim.tick_mask(0), Some(Brew::Idle));
    }

    /// A quiet afternoon: every poll returns `None`, so a caller can drive a
    /// display refresh straight off the return value.
    #[test]
    fn an_idle_stream_reports_nothing() {
        let mut sim = Sim::new();
        assert_eq!(sim.hold(60, READY_BIT, Some(&parse(&IDLE))), None);
        assert_eq!(sim.hold(60, READY_BIT, None), None);
        assert_eq!(sim.tracker.state(), Brew::Idle);
    }

    /// A lost link is not an idle machine: whatever was being tracked is
    /// dropped, and the ready latch with it.
    #[test]
    fn reset_clears_an_active_brew() {
        let mut sim = Sim::new();
        sim.tick(&brewing(0x3c, 0x09, 0x17, 40)).expect("a start");
        assert_eq!(sim.tracker.reset(), Some(Brew::Idle));
        assert_eq!(sim.tracker.state(), Brew::Idle);
        // Idempotent: a second reset changed nothing.
        assert_eq!(sim.tracker.reset(), None);

        // And the fallback machine has to see a ready bit all over again.
        assert_eq!(sim.hold(10, 0, None), None);
    }

    /// A link lost mid-pour and back before the end: one brew, timed from its
    /// real start.
    #[test]
    fn a_brew_still_running_after_a_link_drop_is_resumed() {
        let mut sim = Sim::new();
        sim.tick(&brewing(0x39, 0x00, 0x14, 0)).expect("a start");
        sim.hold(10, 0, Some(&brewing(0x3c, 0x05, 0x17, 30)));
        assert_eq!(sim.tracker.link_lost(), Some(Brew::Idle));
        let kept = sim.tracker.interrupted().expect("the brew is kept");
        assert_eq!((kept.code, kept.volume_ml), (0x03, Some(115)));

        sim.secs += 20;
        let opening = sim.now();
        assert_eq!(sim.tracker.observe_settling(&parse(&IDLE), opening), None);
        sim.tick(&brewing(0x3c, 0x14, 0x17, 80)).expect("resumed");
        assert_eq!(sim.tracker.interrupted(), None);
        assert!(!sim.tracker.partial);
        let done = sim.tick(&parse(&TERMINAL)).expect("a completion");
        assert_eq!(done.elapsed_secs(sim.now()), Some(sim.secs - 1));
        assert!(matches!(
            done,
            Brew::Done {
                volume_ml: Some(115),
                strength: Some(8),
                ..
            }
        ));
        let event = sim.tracker.completed().expect("a completed brew");
        assert_eq!(
            event.recipe,
            RecipeDetail::new(0x08, 100).with_second_byte(0x08)
        );
        assert!(!event.partial);
    }

    /// What does not continue the interrupted brew: another product, a lower
    /// percentage, and anything once the machine was seen not brewing.
    #[test]
    fn a_new_brew_after_a_link_drop_is_not_the_old_one() {
        let next = |idle_between: bool, payload: BrewProgress| {
            let mut sim = Sim::new();
            sim.tick(&brewing(0x3c, 0x05, 0x17, 30)).expect("a start");
            sim.tracker.link_lost();
            sim.secs += 20;
            if idle_between {
                sim.tick(&parse(&IDLE));
            }
            sim.tick(&payload).expect("a start");
            assert_eq!(sim.tracker.state().started(), Some(sim.now()));
            assert!(sim.tracker.interrupted().is_some(), "still unaccounted for");
        };
        next(false, brewing_of(0x02, 0x3c, 0x05, 0x09, 60));
        next(false, brewing(0x39, 0x00, 0x17, 0));
        next(true, brewing(0x3c, 0x05, 0x17, 30));
    }

    /// The gap can swallow a doppio's shot boundary; both shots still count.
    #[test]
    fn a_doppio_resumed_in_its_second_shot_counts_both() {
        for second_shot in [0x01, 0x07] {
            let mut sim = Sim::new();
            sim.tick(&brewing_of(0x30, 0x39, 0x00, 0x09, 0));
            sim.tick(&brewing_of(0x30, 0x3c, 0x06, 0x09, 30));
            sim.tracker.link_lost();
            let kept = sim.tracker.interrupted().expect("the brew is kept");
            assert_eq!(kept.volume_ml, Some(90));

            sim.tick(&brewing_of(0x30, 0x3c, second_shot, 0x09, 70));
            let done = sim.tick(&parse(&TERMINAL)).expect("a completion");
            assert!(matches!(
                done,
                Brew::Done {
                    volume_ml: Some(90),
                    ..
                }
            ));
        }
    }

    /// A drop while nothing runs keeps an earlier interrupted brew, and the
    /// status fallback has no product to keep.
    #[test]
    fn only_a_brew_with_a_product_is_kept() {
        let mut sim = Sim::new();
        sim.tick(&brewing(0x3c, 0x05, 0x17, 30));
        sim.tracker.link_lost();
        sim.tracker.link_lost();
        assert!(sim.tracker.interrupted().is_some());
        sim.tracker.forget_interrupted();

        sim.tick_mask(READY_BIT);
        sim.hold(3, 0, None).expect("a status-bit brew");
        sim.tracker.link_lost();
        assert_eq!(sim.tracker.interrupted(), None);
    }

    /// The opening reads of a session: idle payloads say nothing, a running
    /// brew is real, and its terminal payload ends it.
    #[test]
    fn a_settling_session_believes_only_a_running_brew() {
        let mut tracker = Tracker::new();
        let at = Uptime::from_secs;
        assert_eq!(tracker.observe_settling(&parse(&IDLE), at(1)), None);
        // Finished before anything was seen running: not a brew.
        assert_eq!(tracker.observe_settling(&parse(&TERMINAL), at(2)), None);

        tracker
            .observe_settling(&brewing(0x3c, 0x15, 0x17, 90), at(3))
            .expect("a running brew is real");
        assert!(tracker.partial);
        let done = tracker
            .observe_settling(&parse(&TERMINAL), at(5))
            .expect("a completion");
        assert!(matches!(
            done,
            Brew::Done {
                volume_ml: Some(115),
                ..
            }
        ));

        // The next brew is watched from its start.
        tracker.observe(0, Some(&brewing(0x39, 0x00, 0x17, 0)), at(20));
        assert!(tracker.state().active() && !tracker.partial);
    }

    /// The stale mask of the opening reads must not arm the fallback machine.
    #[test]
    fn a_settling_brew_leaves_no_status_history() {
        let mut sim = Sim::new();
        let running = brewing(0x3c, 0x15, 0x17, 90);
        sim.tracker.observe_settling(&running, sim.now());
        sim.tracker.observe_settling(&parse(&TERMINAL), sim.now());
        assert_eq!(
            sim.hold(DONE_LINGER_SECS + 5, 0, None),
            Some(Brew::Idle),
            "the celebration ends and nothing starts without a ready bit"
        );
    }

    /// Joined in its second shot, a doppio still reports both.
    #[test]
    fn a_doppio_joined_in_its_second_shot_counts_both() {
        let mut sim = Sim::new();
        sim.tick(&brewing_of(0x30, 0x3c, 0x04, 0x09, 70));
        let done = sim.tick(&parse(&TERMINAL)).expect("a completion");
        assert!(matches!(
            done,
            Brew::Done {
                volume_ml: Some(90),
                ..
            }
        ));
        assert!(sim.tracker.partial);
    }

    /// A fresh tracker is idle, and `Default` agrees with `new`.
    #[test]
    fn a_fresh_tracker_is_idle() {
        assert_eq!(Tracker::new().state(), Brew::Idle);
        assert_eq!(Tracker::default().state(), Brew::Idle);
        assert_eq!(Brew::Idle.elapsed_secs(Uptime::from_secs(10)), None);
    }

    /// The words on glass. `Finishing` is what a completed brew renders as,
    /// which is why it reads as an invitation rather than as a state.
    #[test]
    fn phases_have_words() {
        assert_eq!(Phase::Grinding.label(), "grinding");
        assert_eq!(Phase::Heating.label(), "heating up");
        assert_eq!(Phase::Pouring.label(), "brewing");
        assert_eq!(Phase::Finishing.label(), "enjoy");
    }

    /// Hot water: phase 0x40 is heating, and the strengths being "not
    /// applicable" changes nothing here.
    #[test]
    fn hot_water_heats_before_it_pours() {
        let mut sim = Sim::new();
        let heating = parse(&[
            0x2a, 0x40, 0x0d, 0xff, 0xff, 0x00, 0x18, 0xff, 0xff, 0xff, 0xff, 0x22, 0xff, 0xff,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ]);
        assert!(matches!(
            sim.tick(&heating).expect("a start"),
            Brew::Active {
                phase: Phase::Heating,
                product: Some(0x0d),
                target_ml: Some(120),
                ..
            }
        ));

        let pouring = parse(&[
            0x2a, 0x41, 0x0d, 0xff, 0xff, 0x09, 0x18, 0xff, 0xff, 0xff, 0xff, 0x22, 0xff, 0xff,
            0x00, 0x00, 0x28, 0x00, 0x00, 0x00,
        ]);
        assert!(matches!(
            sim.tick(&pouring).expect("a change"),
            Brew::Active {
                phase: Phase::Pouring,
                percent: Some(40),
                ..
            }
        ));
    }

    /// An unnamed phase byte while a brew is running reads as
    /// pouring rather than as an unknown: `active` has already vouched for it.
    #[test]
    fn an_unknown_phase_mid_brew_reads_as_pouring() {
        let mut sim = Sim::new();
        assert!(matches!(
            sim.tick(&brewing(0x5a, 0x02, 0x17, 10)).expect("a start"),
            Brew::Active {
                phase: Phase::Pouring,
                ..
            }
        ));
    }

    /// A brew that ends into a blocking alert — the grounds bin filling up on
    /// the last shot — still finished. `coffee_ready` never returns here, so
    /// anything that waited for it would celebrate nothing.
    #[test]
    fn a_brew_ending_into_a_block_still_completes() {
        let mut sim = Sim::new();
        sim.tick(&brewing(0x3c, 0x09, 0x17, 90)).expect("a start");

        let grounds = 1u64 << 2;
        let done = sim
            .tick_with(grounds, Some(&parse(&TERMINAL)))
            .expect("a completion");
        assert!(matches!(done, Brew::Done { .. }));
        assert_eq!(sim.hold(9, grounds, Some(&parse(&IDLE))), None);
        assert_eq!(
            sim.tick_with(grounds, Some(&parse(&IDLE))),
            Some(Brew::Idle)
        );
    }

    /// A second brew pressed during the celebration replaces it: the cup in
    /// hand matters less than the one being poured.
    #[test]
    fn a_new_brew_interrupts_the_celebration() {
        let mut sim = Sim::new();
        sim.tick(&brewing(0x3c, 0x09, 0x17, 90)).expect("a start");
        sim.tick(&parse(&TERMINAL)).expect("a completion");

        let change = sim.tick(&brewing(0x39, 0x00, 0x17, 0)).expect("a restart");
        assert_eq!(
            change,
            Brew::Active {
                since: sim.now(),
                phase: Phase::Grinding,
                product: Some(0x03),
                percent: Some(0),
                dispensed_ml: Some(0),
                target_ml: Some(115),
            }
        );
    }

    /// A dongle that loses the PROGRESS characteristic for the rest of the
    /// session falls back cleanly: no brew is stranded, and the fallback
    /// machine's latches are already warm because both modes maintain them.
    #[test]
    fn a_session_can_switch_to_fallback_mid_stream() {
        let mut sim = Sim::new();
        // Idle polls with a payload, under the ready screen: the latch arms
        // even though the fallback machine is not the one deciding.
        assert_eq!(sim.hold(3, READY_BIT, Some(&parse(&IDLE))), None);

        // The characteristic goes away; the button is pressed.
        assert_eq!(sim.tick_mask(0), None);
        assert!(sim.tick_mask(0).expect("a start").active());
    }

    /// A brew watched from its grind keeps the recipe size and the second strength
    /// byte it opened with while the knob moves both, and the strength byte it
    /// ended with.
    #[test]
    fn a_completed_brew_carries_its_first_target_and_its_last_strength_byte() {
        let mut sim = Sim::new();
        sim.tick(&strength_byte(0x05, brewing_bytes(0x39, 0, 20, 0)));
        assert_eq!(sim.tracker.completed(), None, "nothing has completed yet");
        sim.tick(&strength_byte(0x08, brewing_bytes(0x3c, 2, 26, 10)));
        sim.tick(&strength_byte(0xff, brewing_bytes(0x3c, 25, 26, 90)));
        sim.tick(&parse(&TERMINAL));

        let event = sim.tracker.completed().expect("a completed brew");
        assert_eq!(event.volume_ml, Some(130));
        assert_eq!(event.strength, Some(8));
        assert_eq!(
            event.recipe,
            RecipeDetail::new(0x08, 100).with_second_byte(0x05)
        );
        assert!(!event.partial);
    }

    /// A pair's marker travels as the raw byte and never as a strength, and the
    /// target is one cup's.
    #[test]
    fn a_pair_marker_is_carried_raw_and_leaves_the_strength_unknown() {
        for marker in [0x80, 0xa0, 0xfd] {
            let mut sim = Sim::new();
            let mut bytes = brewing_bytes(0x39, 0, 20, 0);
            bytes[2] = 0x13;
            sim.tick(&strength_byte(marker, bytes));
            sim.tick(&parse(&TERMINAL));

            let event = sim.tracker.completed().expect("a completed brew");
            assert_eq!(event.strength, None, "{marker:#04x} is not a strength");
            assert_eq!(event.recipe.strength_byte(), Some(marker));
            assert_eq!(event.recipe.target_ml(), Some(100));
            assert_eq!(event.volume_ml, Some(200));
        }
    }

    /// A brew first seen pouring, or at a doppio's second grind, is partial; one
    /// first seen grinding or heating is not, even after an earlier partial one.
    #[test]
    fn a_brew_first_seen_past_its_opening_is_partial() {
        let mut sim = Sim::new();
        for (first, partial) in [
            (brewing(0x3c, 0, 20, 0), true),
            (brewing(0x39, 0, 20, 0), false),
            (brewing(0x41, 3, 20, 10), true),
            (brewing(0x40, 0, 20, 0), false),
            (brewing_of(0x30, 0x39, 0, 9, 50), true),
        ] {
            sim.tick(&first);
            sim.tick(&brewing(0x3c, 10, 20, 50));
            sim.tick(&parse(&TERMINAL));
            let event = sim.tracker.completed().expect("a completed brew");
            assert_eq!(event.partial, partial, "{first:?}");
        }
    }

    /// A brew the status bits started has no first sample to take a recipe from,
    /// and nothing of the brew before it leaks into its event.
    #[test]
    fn a_brew_begun_in_fallback_mode_has_no_recipe() {
        let mut sim = Sim::new();
        sim.tick(&brewing(0x3c, 10, 20, 50));
        sim.tick(&parse(&TERMINAL));
        sim.hold(DONE_LINGER_SECS, READY_BIT, None);
        sim.hold(u64::from(START_CONFIRM_POLLS), 0, None);
        assert!(sim.tracker.state().active());
        sim.tick(&brewing(0x3c, 10, 20, 50));
        sim.tick(&parse(&TERMINAL));

        let event = sim
            .tracker
            .completed()
            .expect("the payload named a product");
        assert_eq!(event.recipe, RecipeDetail::NONE);
        assert!(!event.partial);
    }
}
