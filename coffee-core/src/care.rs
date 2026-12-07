//! Care-programme tracking: turning the same polled samples [`crate::brew`]
//! reads into "the machine is descaling, 21 minutes in, about 19 to go".
//!
//! A descale or a clean is the one thing the machine does that takes longer
//! than a person is willing to stand there wondering, and the only thing it
//! says about one over BLE is a product byte and a phase byte. [`Tracker`] is
//! the edge detector that turns that into a [`Programme`]: which programme,
//! which step of it, how long it has run and — for the steps where the answer
//! is the machine's rather than the operator's — roughly how much is left.
//!
//! Pure, host-tested and clocked through [`Uptime`], exactly like
//! [`crate::brew::Tracker`]; the firmware converts `embassy_time::Instant` at
//! the seam and owns the statics.
//!
//! # What the machine actually says
//!
//! Three captures, all of the co-working X300 (EF562M), are the whole evidence
//! base, and all are in `docs/captures`:
//!
//! * `bluefrog-care-20261013-110201.jsonl`, a descale from its first
//!   phase, with the maintenance counters read every minute. Phases `0x51`
//!   `0x04` `0x01` `0x53` `0x22` while the operator loads it, the soak at
//!   `0x54` (11:07:01 to 11:40:12), `0x04` `0x01` `0x02` `0x22`, the operator
//!   wait at `0x54`, the rinse from `0x23`, and `0x65` at 11:44:36. The
//!   descaling counter ticks during the rinse. The machine then raises
//!   `cleaning_alert` and runs a clean under [`FOLLOW_ON_PRODUCT`] until
//!   11:55:26, during which the cleaning counter ticks.
//! * `bluefrog-clean-20260921-113145.jsonl`, a descale joined mid-soak: the
//!   same frame from the soak on, and no clean after it (the cleaning wear
//!   byte read 0).
//! * `bluefrog-clean-20260821-114047.jsonl`, a 9-minute programme with the
//!   same skeleton, followed by `cleaning_alert` and the opening of a
//!   [`FOLLOW_ON_PRODUCT`] clean. No counter was read that day, so what the
//!   first programme was is not known.
//!
//! Throughout a programme, byte 2 reads [`PROGRAMME_PRODUCT`], the volume and
//! step bytes stay zero and the idle flag stays clear; the follow-on clean
//! reads [`FOLLOW_ON_PRODUCT`] and ends by raising the idle flag. See
//! [`jura_protocol::progress::care`] for the frames and the timestamps.
//!
//! # Why the alert bits cannot name the programme
//!
//! `program_mode` (bit 29) is never set, in the 2026-09-21 capture or any
//! other. `decalc_alert` (33) had been standing
//! for three days before that descale and was *not* set while the programme
//! ran: inside a programme the bitfield reports the programme's own prompts and
//! drops the standing service alerts. `cleaning_alert` (34) rose seconds *after*
//! the end phase on 2026-08-21 and 2026-10-13, announcing the clean that
//! followed. On 2026-10-13 both service bits read set from the descale's first
//! seconds until a reconnect at 11:15, so a programme started with both due
//! gets no hint at all.
//!
//! So the bits are a hint about what the machine was recently asking for, never
//! a statement about what it is doing, and [`Kind`] is decided by structure
//! wherever structure can decide it — see [`Tracker::observe`].

use jura_protocol::progress::{BrewProgress, FOLLOW_ON_PRODUCT, PROGRAMME_PRODUCT, care};

use crate::brew::START_CONFIRM_POLLS;
use crate::clock::Uptime;

/// `decalc_alert` (bit 33) and `cleaning_alert` (bit 34): the two standing
/// service alerts whose recent presence hints at which programme somebody has
/// just started.
const DECALC_BIT: u64 = 1 << 33;
const CLEANING_BIT: u64 = 1 << 34;

/// How long a standing service alert still hints at the programme that follows
/// it.
///
/// Six hours is well past any plausible gap between the machine asking and a
/// person acting — on 2026-09-21 the alert had stood since 2026-09-18 and the
/// hint is worthless at that age, so this bound excludes it. What it keeps is
/// the narrow case: an alert seen clear *and then* the programme starting
/// within the same morning.
pub const ALERT_HINT_SECS: u64 = 6 * 60 * 60;

/// How long a finished programme stays on [`Programme::Done`] before falling
/// back to [`Programme::Idle`].
///
/// A minute, against ten seconds for a brew: nobody is standing at the machine
/// when a descale ends (the 2026-09-21 one ran ~40 minutes), so the screen that
/// says it worked has to survive somebody walking back into the room.
pub const DONE_LINGER_SECS: u64 = 60;

/// Backstop for a [`Programme::Running`] that never ends.
///
/// The 2026-10-13 descale took 39 minutes from its first phase, so 75 minutes
/// is nearly double the longest programme anybody has watched. It only ever
/// fires when the payload has wedged with the link still alive.
pub const MAX_PROGRAMME_SECS: u64 = 75 * 60;

/// Consecutive non-programme payloads that end a [`Programme::Running`].
///
/// Three rather than [`START_CONFIRM_POLLS`]'s two, because the cost is
/// asymmetric: a programme is long and a single dropped or mid-transition
/// payload must not cut forty minutes of it short, while three seconds of extra
/// latency on an end nobody is watching for costs nothing.
pub const IDLE_CONFIRM_POLLS: u8 = 3;

/// How long a descale takes end to end: 11:05:30 to the `0x65` at 11:44:36 on
/// 2026-10-13, which the X6 manual's 40 minutes rounds.
pub const DESCALE_TOTAL_SECS: u32 = 40 * 60;

/// How long a clean takes end to end: the 2026-10-13 one ran under
/// [`FOLLOW_ON_PRODUCT`] from 11:45:00 to the idle flag at 11:55:26, rounded up
/// to the minute.
pub const CLEAN_TOTAL_SECS: u32 = 11 * 60;

/// How long the closing rinse takes, once the operator has answered the
/// machine's prompt: 38 s on 2026-09-21, 39 s on 2026-08-21 and 49 s on
/// 2026-10-13. Rounded up to a minute, because a figure that runs out before the
/// machine does reads as a stall.
pub const RINSE_SECS: u32 = 60;

/// How long [`Step::Solution`] has to last before it can only be a descale.
///
/// The 2026-08-21 programme reached its second [`care::WAIT_PHASE`] 5 min 50 s
/// in, and the 2026-10-13 descale soaked for 33 minutes. Twelve minutes is twice
/// the short programme's figure with room to spare.
pub const DESCALE_SOLUTION_SECS: u64 = 12 * 60;

/// Which care programme is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Kind {
    /// Descaling: the ~40 minute one, with the acid tablet and the long soak.
    Descaling,
    /// Cleaning: the ~11 minute one under [`FOLLOW_ON_PRODUCT`], which the
    /// machine asks for at the end of another programme when a clean is due.
    Cleaning,
    /// A [`PROGRAMME_PRODUCT`] programme is running and nothing has yet said
    /// which. Every one opens with the same phases, so this is the honest
    /// reading of its first minutes.
    Unknown,
}

impl Kind {
    /// A short, lowercase name for a human, in the same spirit as
    /// [`crate::brew::Phase::label`]: the wording belongs to the state, not to
    /// each renderer.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Descaling => "descaling",
            Self::Cleaning => "cleaning",
            Self::Unknown => "care programme",
        }
    }
}

/// Where in the programme the machine is, coarse enough to put on glass and
/// coarse enough to be true of both programmes.
///
/// The phase byte is not mapped one-to-one: `0x04`, `0x01`, `0x02` and `0x56`
/// are pumps and valves nobody has identified, and a screen that named them
/// would be inventing words. What a person standing there needs to know is
/// whether the machine is working or waiting for *them*.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Step {
    /// The first block: loading, the soak and the working phases that follow
    /// it, up to [`care::WORKING_PHASE`]. The whole of a follow-on clean is
    /// this step too.
    Solution,
    /// The [`care::WAIT_PHASE`] after [`care::WORKING_PHASE`]: the machine has
    /// stopped and is waiting for the operator to empty the tray and refill the
    /// tank. It stays here indefinitely — 2 min 16 s on 2026-09-21, 2 min 14 s
    /// on 2026-08-21, but only because somebody was in the room.
    TrayAndWater,
    /// The closing rinse (`0x23` and the phases after it). Under a minute.
    Rinse,
    /// The programme is over.
    Done,
}

impl Step {
    /// A short, lowercase name for a human.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Solution => "running",
            Self::TrayAndWater => "empty the tray, refill the tank",
            Self::Rinse => "rinsing",
            Self::Done => "done",
        }
    }
}

/// The published care-programme state: what a renderer should show right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Programme {
    /// No care programme is running.
    Idle,
    /// One is running.
    Running {
        /// When it was first observed to be running, which is not necessarily
        /// when it started: the 2026-09-21 capture joined a soak already in
        /// progress, and BLE has never seen a programme begin.
        since: Uptime,
        /// Which programme, as far as anything has been able to say.
        kind: Kind,
        /// Which step it is in.
        step: Step,
    },
    /// One that finished within the last [`DONE_LINGER_SECS`]. `since` and `at`
    /// bracket it, so its elapsed time is frozen rather than ticking on.
    Done {
        /// When it was first observed running.
        since: Uptime,
        /// When it finished.
        at: Uptime,
        /// Which programme it turned out to be.
        kind: Kind,
    },
}

impl Programme {
    /// Whether a programme is running right now. [`Programme::Done`] is not.
    pub const fn running(self) -> bool {
        matches!(self, Self::Running { .. })
    }

    /// Which programme is being shown, running or just finished.
    pub const fn kind(self) -> Option<Kind> {
        match self {
            Self::Idle => None,
            Self::Running { kind, .. } | Self::Done { kind, .. } => Some(kind),
        }
    }

    /// Which step is being shown; [`Step::Done`] for a finished one.
    pub const fn step(self) -> Option<Step> {
        match self {
            Self::Idle => None,
            Self::Running { step, .. } => Some(step),
            Self::Done { .. } => Some(Step::Done),
        }
    }

    /// When the programme was first seen, running or just finished.
    ///
    /// [`crate::brew::Brew::started`]'s twin, and what a renderer that lets
    /// somebody dismiss a programme compares against: the next programme has a
    /// different start instant, so a dismissal is exactly as long-lived as the
    /// programme that earned it.
    pub const fn started(self) -> Option<Uptime> {
        match self {
            Self::Idle => None,
            Self::Running { since, .. } | Self::Done { since, .. } => Some(since),
        }
    }
}

/// How long the programme has been running, in whole seconds — frozen at its
/// final duration once it is [`Programme::Done`], and 0 when nothing is being
/// tracked.
///
/// A lower bound, always: [`Programme::Running::since`] is when the tracker
/// first *saw* the programme, and a soak that began before the link came up is
/// invisible.
pub fn elapsed_secs(programme: &Programme, now: Uptime) -> u32 {
    let secs = match *programme {
        Programme::Idle => 0,
        Programme::Running { since, .. } => now.saturating_secs_since(since),
        Programme::Done { since, at, .. } => at.saturating_secs_since(since),
    };
    secs.min(u64::from(u32::MAX)) as u32
}

/// Roughly how many seconds are left, or `None` when the question has no
/// honest answer.
///
/// `elapsed` is [`elapsed_secs`]. The two `None` cases are different kinds of
/// ignorance and both matter:
///
/// * [`Kind::Unknown`] in [`Step::Solution`] — the two programmes differ by a
///   factor of four in length, so guessing either would be worse than saying
///   nothing.
/// * [`Step::TrayAndWater`] — the machine is waiting for a person, and how long
///   that takes is not a fact about the machine.
pub fn eta_secs(kind: Kind, step: Step, elapsed: u32) -> Option<u32> {
    match step {
        Step::Solution => match kind {
            Kind::Descaling => Some(DESCALE_TOTAL_SECS.saturating_sub(elapsed)),
            Kind::Cleaning => Some(CLEAN_TOTAL_SECS.saturating_sub(elapsed)),
            Kind::Unknown => None,
        },
        Step::TrayAndWater => None,
        Step::Rinse => Some(RINSE_SECS),
        Step::Done => Some(0),
    }
}

/// The care-programme state machine: samples in, [`Programme`] out.
///
/// One per boot rather than one per session, like [`crate::brew::Tracker`], and
/// with the same discipline: no clock of its own, no allocation, and
/// [`Tracker::reset`] on a lost link.
#[derive(Debug, Clone)]
pub struct Tracker {
    /// The published state.
    state: Programme,
    /// When [`DECALC_BIT`] and [`CLEANING_BIT`] were last seen set, from every
    /// observed mask — including the ones taken while nothing was running,
    /// which is where the hint comes from at all (see the module docs on why
    /// the bits go quiet inside a programme).
    decalc_seen: Option<Uptime>,
    cleaning_seen: Option<Uptime>,
    /// The candidate entry, held [`START_CONFIRM_POLLS`] samples. The recorded
    /// instant is the first of them.
    pending_since: Option<Uptime>,
    pending_polls: u8,
    /// Byte 2 of the running programme's frame: [`PROGRAMME_PRODUCT`] or
    /// [`FOLLOW_ON_PRODUCT`].
    product: u8,
    /// Whether [`care::WORKING_PHASE`] has been seen in [`Step::Solution`].
    /// Without it the soak's [`care::WAIT_PHASE`] would read as the operator
    /// wait that the later one is.
    worked: bool,
    /// Consecutive non-programme payloads seen while running; see
    /// [`IDLE_CONFIRM_POLLS`].
    idle_polls: u8,
    /// Set when [`MAX_PROGRAMME_SECS`] fired, cleared when a non-programme
    /// payload is next seen. Without it a wedged payload would restart the
    /// timed-out programme on the next sample and flap forever.
    stalled: bool,
}

impl Default for Tracker {
    fn default() -> Self {
        Self::new()
    }
}

impl Tracker {
    /// A tracker that has seen nothing: idle, with no alert history.
    pub const fn new() -> Self {
        Self {
            state: Programme::Idle,
            decalc_seen: None,
            cleaning_seen: None,
            pending_since: None,
            pending_polls: 0,
            product: 0,
            worked: false,
            idle_polls: 0,
            stalled: false,
        }
    }

    /// The current published state.
    pub const fn programme(&self) -> Programme {
        self.state
    }

    /// Whether the current [`Programme::Done`] came from [`MAX_PROGRAMME_SECS`]
    /// rather than from the machine, in which case its `at` is the backstop
    /// firing and not the end of anything.
    pub const fn timed_out(&self) -> bool {
        self.stalled
    }

    /// Drop whatever was being tracked and go idle, for a lost link.
    ///
    /// The alert history survives: which bits the machine was raising is a fact
    /// about the machine and not about the link, and a programme started over a
    /// reconnect still deserves the hint.
    pub fn reset(&mut self) {
        let (decalc, cleaning) = (self.decalc_seen, self.cleaning_seen);
        *self = Self::new();
        self.decalc_seen = decalc;
        self.cleaning_seen = cleaning;
    }

    /// Feed one sample: the alert mask, the PROGRESS payload if it could be
    /// read, and when they were taken. Returns the state as of this sample.
    ///
    /// The payload is the only authority; the mask is read for its two service
    /// bits and nothing else (module docs). A sample with no payload advances
    /// nothing — one `None` is a dropped GATT read, not the end of a forty
    /// minute programme.
    ///
    /// Entry needs [`START_CONFIRM_POLLS`] consecutive payloads of one
    /// programme frame (see `opens`): [`PROGRAMME_PRODUCT`], or
    /// [`FOLLOW_ON_PRODUCT`] past its rinse prompt. `0x26` never opens one: it
    /// is a programme *ending*.
    ///
    /// [`Kind`] is decided by whatever can decide it, and never walks back to
    /// [`Kind::Unknown`]:
    ///
    /// * A [`FOLLOW_ON_PRODUCT`] frame is [`Kind::Cleaning`]: the cleaning
    ///   counter is the one that ticks inside it.
    /// * At entry, from the alert bits — but only when exactly one of the two
    ///   was seen set within [`ALERT_HINT_SECS`]. Both, or neither, is no hint.
    /// * A [`Step::Solution`] past [`DESCALE_SOLUTION_SECS`] means
    ///   [`Kind::Descaling`], applied only to a kind still
    ///   [`Kind::Unknown`] — a programme the alerts named a clean that then
    ///   overruns is a machine behaving oddly, not a descale.
    ///
    /// No phase names the kind: `0x22` turns up in both the descale's working
    /// block and the 2026-08-21 programme's.
    pub fn observe(
        &mut self,
        mask: u64,
        progress: Option<&BrewProgress>,
        now: Uptime,
    ) -> Programme {
        if mask & DECALC_BIT != 0 {
            self.decalc_seen = Some(now);
        }
        if mask & CLEANING_BIT != 0 {
            self.cleaning_seen = Some(now);
        }

        if let Programme::Done { at, .. } = self.state
            && now.saturating_secs_since(at) >= DONE_LINGER_SECS
        {
            self.state = Programme::Idle;
        }

        if let Some(payload) = progress {
            match self.state {
                Programme::Running { since, kind, step } => {
                    self.advance(payload, since, kind, step, now);
                }
                Programme::Idle | Programme::Done { .. } => self.consider(payload, now),
            }
        }

        if let Programme::Running { since, kind, .. } = self.state
            && now.saturating_secs_since(since) >= MAX_PROGRAMME_SECS
        {
            self.state = Programme::Done {
                since,
                at: now,
                kind,
            };
            self.stalled = true;
        }

        self.state
    }

    /// Whether a payload could open a programme, and the bookkeeping that holds
    /// the candidate for [`START_CONFIRM_POLLS`] samples.
    fn consider(&mut self, payload: &BrewProgress, now: Uptime) {
        if !opens(payload) {
            self.pending_since = None;
            self.pending_polls = 0;
            self.stalled = false;
            return;
        }
        if self.stalled {
            return;
        }

        let since = *self.pending_since.get_or_insert(now);
        self.pending_polls = self.pending_polls.saturating_add(1);
        if self.pending_polls < START_CONFIRM_POLLS {
            return;
        }

        self.pending_since = None;
        self.pending_polls = 0;
        self.idle_polls = 0;
        self.product = payload.product;
        self.worked = false;
        let kind = if payload.product == FOLLOW_ON_PRODUCT {
            Kind::Cleaning
        } else {
            self.hint(now)
        };
        self.state = Programme::Running {
            since,
            kind,
            step: Step::Solution,
        };
    }

    /// What the two service bits say about a programme starting now: a kind
    /// only when exactly one of them was seen set recently enough.
    fn hint(&self, now: Uptime) -> Kind {
        let recent = |seen: Option<Uptime>| {
            seen.is_some_and(|at| now.saturating_secs_since(at) <= ALERT_HINT_SECS)
        };
        match (recent(self.decalc_seen), recent(self.cleaning_seen)) {
            (true, false) => Kind::Descaling,
            (false, true) => Kind::Cleaning,
            _ => Kind::Unknown,
        }
    }

    /// Advance a running programme by one payload.
    fn advance(
        &mut self,
        payload: &BrewProgress,
        since: Uptime,
        kind: Kind,
        step: Step,
        now: Uptime,
    ) {
        let over = |tracker: &mut Self| {
            tracker.state = Programme::Done {
                since,
                at: now,
                kind,
            };
            tracker.idle_polls = 0;
        };

        if payload.programme_over() {
            over(self);
            return;
        }
        if !(payload.programme() && payload.product == self.product && !payload.idle) {
            // A brew, an idle payload, or the follow-on clean's prompt: this
            // programme is no longer the machine's business. Held for
            // IDLE_CONFIRM_POLLS.
            self.idle_polls = self.idle_polls.saturating_add(1);
            if self.idle_polls >= IDLE_CONFIRM_POLLS {
                over(self);
            }
            return;
        }
        self.idle_polls = 0;

        let mut kind = kind;
        let mut step = step;
        match step {
            Step::Solution => {
                if payload.raw_phase == care::WORKING_PHASE {
                    self.worked = true;
                } else if payload.raw_phase == care::WAIT_PHASE && self.worked {
                    step = Step::TrayAndWater;
                }
                if kind == Kind::Unknown
                    && now.saturating_secs_since(since) >= DESCALE_SOLUTION_SECS
                {
                    kind = Kind::Descaling;
                }
            }
            // Only the closing rinse block follows the operator wait; all three
            // captures open it with care::RINSE_PHASE, and any other working
            // phase here means the machine has moved on without our having a
            // name for what it moved to.
            Step::TrayAndWater => {
                if payload.raw_phase != care::WAIT_PHASE {
                    step = Step::Rinse;
                }
            }
            // Nothing but the end phase leaves the rinse.
            Step::Rinse | Step::Done => {}
        }

        self.state = Programme::Running { since, kind, step };
    }
}

/// Whether `payload` can open a programme.
///
/// [`FOLLOW_ON_PRODUCT`] only once it is past [`care::FOLLOW_ON_PROMPT_PHASES`]:
/// the same byte carries the everyday rinse prompt, which a machine can sit on
/// for hours without anybody having started anything.
fn opens(payload: &BrewProgress) -> bool {
    if !payload.programme() || payload.idle {
        return false;
    }
    match payload.product {
        PROGRAMME_PRODUCT => true,
        FOLLOW_ON_PRODUCT => !care::FOLLOW_ON_PROMPT_PHASES.contains(&payload.raw_phase),
        _ => false,
    }
}

#[cfg(test)]
mod fixtures;

#[cfg(test)]
mod tests {
    use super::*;
    use fixtures::Sample;
    use jura_protocol::status::alert_mask;

    /// Replays a capture at 1 Hz, which is the session's own idle poll cadence.
    ///
    /// Both fixture tables are change points, so each second takes the most
    /// recent sample at or before it — which is what the firmware would have
    /// read, since the machine holds a phase until it moves.
    struct Replay {
        tracker: Tracker,
        progress: &'static [Sample],
        status: &'static [Sample],
        /// Every second's published state, indexed by seconds since the first
        /// record of the capture.
        seen: std::vec::Vec<Programme>,
    }

    impl Replay {
        fn run(progress: &'static [Sample], status: &'static [Sample], end: u32) -> Self {
            let mut replay = Self {
                tracker: Tracker::new(),
                progress,
                status,
                seen: std::vec::Vec::with_capacity(end as usize + 1),
            };
            for secs in 0..=end {
                let payload = replay
                    .at(replay.progress, secs)
                    .and_then(|hex| BrewProgress::parse(&decode(hex)));
                let mask = replay
                    .at(replay.status, secs)
                    .map_or(0, |hex| alert_mask(&decode(hex)));
                let state = replay.tracker.observe(
                    mask,
                    payload.as_ref(),
                    Uptime::from_secs(u64::from(secs)),
                );
                replay.seen.push(state);
            }
            replay
        }

        fn at(&self, table: &'static [Sample], secs: u32) -> Option<&'static str> {
            table
                .iter()
                .rev()
                .find(|&&(at, _)| at <= secs)
                .map(|&(_, hex)| hex)
        }

        fn state(&self, secs: u32) -> Programme {
            self.seen[secs as usize]
        }

        /// The first second at which the published state satisfies `pred`.
        fn first(&self, pred: impl Fn(Programme) -> bool) -> Option<u32> {
            self.seen
                .iter()
                .position(|&s| pred(s))
                .map(|index| index as u32)
        }
    }

    /// The 2026-09-21 descale, end to end. The capture joined a soak already
    /// running, so the tracker enters on its second poll and its elapsed time is
    /// a lower bound from there on.
    #[test]
    fn the_2026_09_21_descale_replays() {
        let replay = Replay::run(
            fixtures::DESCALE_PROGRESS,
            fixtures::DESCALE_STATUS,
            fixtures::DESCALE_END_SECS,
        );

        // START_CONFIRM_POLLS polls at 1 Hz, dated from the first of them.
        assert_eq!(
            replay.state(1),
            Programme::Running {
                since: Uptime::from_secs(0),
                kind: Kind::Unknown,
                step: Step::Solution,
            }
        );

        // 11:53:00, the second 0x54: the machine is waiting for a human.
        let tray = replay
            .first(|s| s.step() == Some(Step::TrayAndWater))
            .expect("the operator wait");
        assert_eq!(tray, 1243);
        // 11:55:16, the rinse.
        let rinse = replay
            .first(|s| s.step() == Some(Step::Rinse))
            .expect("the rinse");
        assert_eq!(rinse, 1379);
        // 11:55:54, phase 0x65 with byte 2 ticking to 0x26.
        let done = replay
            .first(|s| matches!(s, Programme::Done { .. }))
            .expect("the end");
        assert_eq!(done, 1417);

        // No alert hint was available — decalc_alert is not set inside a
        // programme — so the kind is the 12-minute rule's, and it landed long
        // before the second 0x54.
        assert_eq!(replay.state(1417).kind(), Some(Kind::Descaling));
        assert_eq!(
            replay
                .first(|s| s.kind() == Some(Kind::Descaling))
                .expect("the 12-minute rule"),
            DESCALE_SOLUTION_SECS as u32
        );
        assert_eq!(
            replay.state(DESCALE_SOLUTION_SECS as u32 - 1).kind(),
            Some(Kind::Unknown)
        );

        assert_eq!(
            replay.state(1417),
            Programme::Done {
                since: Uptime::from_secs(0),
                at: Uptime::from_secs(1417),
                kind: Kind::Descaling,
            }
        );
        // The celebration lingers a minute and then lapses, and the payload
        // that is still sitting at 0x65/0x26 does not start a second one.
        assert!(matches!(
            replay.state(1417 + DONE_LINGER_SECS as u32 - 1),
            Programme::Done { .. }
        ));
        assert_eq!(
            replay.state(1417 + DONE_LINGER_SECS as u32),
            Programme::Idle
        );
        assert_eq!(replay.state(fixtures::DESCALE_END_SECS), Programme::Idle);
    }

    /// The 2026-08-21 capture: a short programme nothing names, then the
    /// opening of the follow-on clean, which the capture stops inside.
    #[test]
    fn the_2026_08_21_programme_and_clean_replay() {
        let replay = Replay::run(
            fixtures::CLEAN_PROGRESS,
            fixtures::CLEAN_STATUS,
            fixtures::CLEAN_END_SECS,
        );

        // The capture opens on an idle payload; the programme's first phase is
        // at 11:41:01, five seconds in, and two polls confirm it.
        assert_eq!(replay.state(5), Programme::Idle);
        assert_eq!(
            replay.state(6),
            Programme::Running {
                since: Uptime::from_secs(5),
                kind: Kind::Unknown,
                step: Step::Solution,
            }
        );

        // 11:46:51 the second 0x54, 11:49:05 the rinse, 11:49:44 the end.
        assert_eq!(
            replay.first(|s| s.step() == Some(Step::TrayAndWater)),
            Some(355)
        );
        assert_eq!(replay.first(|s| s.step() == Some(Step::Rinse)), Some(489));
        assert_eq!(
            replay.state(528),
            Programme::Done {
                since: Uptime::from_secs(5),
                at: Uptime::from_secs(528),
                kind: Kind::Unknown,
            }
        );
        assert_eq!(
            elapsed_secs(&replay.state(528), Uptime::from_secs(600)),
            523
        );

        // 0x70 and 0x71 are the rinse prompt; the clean opens on 0x03 at
        // 11:49:50 and is still running when the capture ends.
        assert!(matches!(replay.state(534), Programme::Done { .. }));
        assert_eq!(
            replay.state(535),
            Programme::Running {
                since: Uptime::from_secs(534),
                kind: Kind::Cleaning,
                step: Step::Solution,
            }
        );
        assert!(replay.state(fixtures::CLEAN_END_SECS).running());
    }

    /// The 2026-10-13 descale from its first phase, then the clean the machine
    /// ran straight after it.
    #[test]
    fn the_2026_10_13_descale_and_clean_replay() {
        let replay = Replay::run(
            fixtures::DESCALE_AND_CLEAN_PROGRESS,
            fixtures::DESCALE_AND_CLEAN_STATUS,
            fixtures::DESCALE_AND_CLEAN_END_SECS,
        );

        // 0x51 at 11:05:30. Both service bits were set, which is no hint.
        assert_eq!(replay.state(15), Programme::Idle);
        assert_eq!(
            replay.state(16),
            Programme::Running {
                since: Uptime::from_secs(15),
                kind: Kind::Unknown,
                step: Step::Solution,
            }
        );

        // The loading block's 0x22 names nothing and its 0x04/0x01 do not make
        // the soak an operator wait: Solution holds until 0x02 has been seen.
        assert!(
            replay.seen[16..2174]
                .iter()
                .all(|s| { s.step() == Some(Step::Solution) && s.kind() != Some(Kind::Cleaning) })
        );
        assert_eq!(
            replay.first(|s| s.kind() == Some(Kind::Descaling)),
            Some(15 + DESCALE_SOLUTION_SECS as u32)
        );

        // 11:41:29 the operator wait, 11:43:47 the rinse, 11:44:36 the end.
        assert_eq!(
            replay.first(|s| s.step() == Some(Step::TrayAndWater)),
            Some(2174)
        );
        assert_eq!(replay.first(|s| s.step() == Some(Step::Rinse)), Some(2312));
        assert_eq!(
            replay.state(2361),
            Programme::Done {
                since: Uptime::from_secs(15),
                at: Uptime::from_secs(2361),
                kind: Kind::Descaling,
            }
        );
        assert!(elapsed_secs(&replay.state(2361), Uptime::from_secs(0)) <= DESCALE_TOTAL_SECS);

        // 0x70 at 11:44:58 is only the prompt; 0x03 two seconds later opens the
        // clean, which runs as one step until the idle flag at 11:55:26.
        assert!(matches!(replay.state(2384), Programme::Done { .. }));
        assert_eq!(
            replay.state(2386),
            Programme::Running {
                since: Uptime::from_secs(2385),
                kind: Kind::Cleaning,
                step: Step::Solution,
            }
        );
        assert!(replay.seen[2386..3011].iter().all(|s| {
            *s == Programme::Running {
                since: Uptime::from_secs(2385),
                kind: Kind::Cleaning,
                step: Step::Solution,
            }
        }));
        let done = 3011 + u32::from(IDLE_CONFIRM_POLLS) - 1;
        assert_eq!(
            replay.state(done),
            Programme::Done {
                since: Uptime::from_secs(2385),
                at: Uptime::from_secs(u64::from(done)),
                kind: Kind::Cleaning,
            }
        );
        assert!(done - 2385 <= CLEAN_TOTAL_SECS);

        // The ended clean's payload stays put until the next brew and must not
        // reopen anything.
        assert_eq!(
            replay.state(done + DONE_LINGER_SECS as u32),
            Programme::Idle
        );
        assert_eq!(
            replay.state(fixtures::DESCALE_AND_CLEAN_END_SECS),
            Programme::Idle
        );
    }

    /// The idle payload the tracker has never actually been handed mid-programme:
    /// a machine that stops without an end phase. Three polls, then done.
    #[test]
    fn a_programme_that_goes_idle_ends_after_three_polls() {
        let soak = parse(&[
            0x2a, 0x54, 0x25, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ]);
        let idle = parse(&[
            0x2a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
        ]);

        let mut sim = Sim::new();
        sim.hold(2, 0, Some(&soak));
        assert!(sim.tracker.programme().running());

        for _ in 0..IDLE_CONFIRM_POLLS - 1 {
            assert!(sim.tick(0, Some(&idle)).running());
        }
        assert!(matches!(
            sim.tick(0, Some(&idle)),
            Programme::Done {
                kind: Kind::Unknown,
                ..
            }
        ));
    }

    /// A dropped GATT read is an absence of evidence: one `None` sample, or
    /// twenty, must not end a programme that takes forty minutes.
    #[test]
    fn a_failed_read_does_not_end_a_programme() {
        let mut sim = Sim::new();
        sim.hold(2, 0, Some(&soak()));
        let running = sim.tracker.programme();

        sim.hold(20, 0, None);
        assert_eq!(sim.tracker.programme(), running);
    }

    /// The alert hint, from both sides: exactly one bit seen recently names the
    /// programme, and both bits or neither names nothing.
    #[test]
    fn one_recent_service_alert_names_the_programme() {
        for (bit, expected) in [
            (DECALC_BIT, Kind::Descaling),
            (CLEANING_BIT, Kind::Cleaning),
        ] {
            let mut sim = Sim::new();
            // The machine asks, somebody starts the programme a minute later,
            // and the bit goes quiet the moment it does (module docs).
            sim.hold(60, bit, None);
            sim.hold(2, 0, Some(&soak()));
            assert_eq!(sim.tracker.programme().kind(), Some(expected));
        }

        for mask in [0, DECALC_BIT | CLEANING_BIT] {
            let mut sim = Sim::new();
            sim.hold(60, mask, None);
            sim.hold(2, 0, Some(&soak()));
            assert_eq!(sim.tracker.programme().kind(), Some(Kind::Unknown));
        }
    }

    /// A standing alert is not a hint. On 2026-09-21 `decalc_alert` had been
    /// set for three days, which says nothing about what somebody pressed this
    /// morning.
    #[test]
    fn a_stale_service_alert_is_not_a_hint() {
        let mut sim = Sim::new();
        sim.tick(DECALC_BIT, None);
        sim.secs += ALERT_HINT_SECS + 1;
        sim.hold(2, 0, Some(&soak()));
        assert_eq!(sim.tracker.programme().kind(), Some(Kind::Unknown));
    }

    /// A kind the alerts named is not revised by the 12-minute rule, and no
    /// phase revises it either.
    #[test]
    fn the_clock_does_not_overrule_a_hint() {
        let mut sim = Sim::new();
        sim.hold(60, CLEANING_BIT, None);
        sim.hold(2, 0, Some(&soak()));
        assert_eq!(sim.tracker.programme().kind(), Some(Kind::Cleaning));

        sim.tick(0, Some(&phase(0x22)));
        sim.hold(DESCALE_SOLUTION_SECS, 0, Some(&phase(0x04)));
        assert_eq!(sim.tracker.programme().kind(), Some(Kind::Cleaning));
    }

    /// A follow-on clean is a clean whatever the alerts last said, and its end
    /// is the idle flag rather than an end phase.
    #[test]
    fn a_follow_on_clean_opens_past_the_prompt_and_ends_on_the_idle_flag() {
        let mut sim = Sim::new();
        sim.hold(60, DECALC_BIT, None);
        sim.hold(30, 0, Some(&follow_on(0x70, false)));
        assert_eq!(sim.tracker.programme(), Programme::Idle);

        sim.hold(2, 0, Some(&follow_on(0x74, false)));
        assert_eq!(sim.tracker.programme().kind(), Some(Kind::Cleaning));
        assert_eq!(sim.tracker.programme().step(), Some(Step::Solution));

        let ended = follow_on(0x76, true);
        sim.hold(u64::from(IDLE_CONFIRM_POLLS) - 1, 0, Some(&ended));
        assert!(sim.tracker.programme().running());
        assert!(matches!(
            sim.tick(0, Some(&ended)),
            Programme::Done {
                kind: Kind::Cleaning,
                ..
            }
        ));
        assert!(!sim.tracker.timed_out());
        sim.hold(DONE_LINGER_SECS + 60, 0, Some(&ended));
        assert_eq!(sim.tracker.programme(), Programme::Idle);
    }

    /// A wedged payload with the link still alive: the backstop closes the
    /// programme, and the latch stops the very next identical sample from
    /// starting it again.
    #[test]
    fn a_wedged_programme_times_out_and_stays_out() {
        let mut sim = Sim::new();
        sim.hold(2, 0, Some(&soak()));

        sim.hold(MAX_PROGRAMME_SECS - 2, 0, Some(&soak()));
        assert!(sim.tracker.programme().running());
        assert!(!sim.tracker.timed_out());
        assert!(matches!(sim.tick(0, Some(&soak())), Programme::Done { .. }));
        assert!(sim.tracker.timed_out());

        sim.hold(DONE_LINGER_SECS + 30, 0, Some(&soak()));
        assert_eq!(sim.tracker.programme(), Programme::Idle);

        // Until the machine says something else, at which point a real
        // programme is tracked again.
        sim.tick(0, Some(&parse(&IDLE_PAYLOAD)));
        sim.hold(2, 0, Some(&soak()));
        assert!(sim.tracker.programme().running());
    }

    /// The everyday rinse prompt is product `0x24` with a zero target, and a
    /// machine can sit on it for an hour. It is a programme payload and must
    /// still never start a programme.
    #[test]
    fn the_rinse_prompt_never_starts_a_programme() {
        let prompt = parse(&[
            0x2a, 0x70, 0x24, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ]);
        assert!(prompt.programme());

        let mut sim = Sim::new();
        sim.hold(3600, 0, Some(&prompt));
        assert_eq!(sim.tracker.programme(), Programme::Idle);
    }

    /// The ETA's two silences and its two answers.
    #[test]
    fn the_eta_says_nothing_it_cannot_know() {
        assert_eq!(eta_secs(Kind::Unknown, Step::Solution, 60), None);
        assert_eq!(eta_secs(Kind::Descaling, Step::TrayAndWater, 60), None);

        assert_eq!(
            eta_secs(Kind::Descaling, Step::Solution, 600),
            Some(DESCALE_TOTAL_SECS - 600)
        );
        assert_eq!(
            eta_secs(Kind::Cleaning, Step::Solution, 60),
            Some(CLEAN_TOTAL_SECS - 60)
        );
        // A programme running past its nominal total reports zero, never a
        // wrapped eternity.
        assert_eq!(eta_secs(Kind::Cleaning, Step::Solution, 99_999), Some(0));

        assert_eq!(eta_secs(Kind::Unknown, Step::Rinse, 0), Some(RINSE_SECS));
        assert_eq!(eta_secs(Kind::Unknown, Step::Done, 0), Some(0));
    }

    /// A lost link drops the programme but keeps the alert history: which bits
    /// the machine was raising is a fact about the machine.
    #[test]
    fn reset_drops_the_programme_and_keeps_the_hint() {
        let mut sim = Sim::new();
        sim.hold(60, CLEANING_BIT, None);
        sim.hold(2, 0, Some(&soak()));
        assert!(sim.tracker.programme().running());

        sim.tracker.reset();
        assert_eq!(sim.tracker.programme(), Programme::Idle);

        sim.hold(2, 0, Some(&soak()));
        assert_eq!(sim.tracker.programme().kind(), Some(Kind::Cleaning));
    }

    /// A fresh tracker is idle, `Default` agrees with `new`, and an idle
    /// programme has no elapsed time to report.
    #[test]
    fn a_fresh_tracker_is_idle() {
        assert_eq!(Tracker::new().programme(), Programme::Idle);
        assert_eq!(Tracker::default().programme(), Programme::Idle);
        assert_eq!(elapsed_secs(&Programme::Idle, Uptime::from_secs(10)), 0);
        assert_eq!(Programme::Idle.kind(), None);
        assert_eq!(Programme::Idle.step(), None);
    }

    /// The words on glass.
    #[test]
    fn kinds_and_steps_have_words() {
        assert_eq!(Kind::Descaling.label(), "descaling");
        assert_eq!(Kind::Cleaning.label(), "cleaning");
        assert_eq!(Kind::Unknown.label(), "care programme");
        assert_eq!(Step::Solution.label(), "running");
        assert_eq!(Step::Rinse.label(), "rinsing");
        assert_eq!(Step::Done.label(), "done");
    }

    const IDLE_PAYLOAD: [u8; 20] = [
        0x2a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x01, 0x00, 0x00, 0x00, 0x00,
    ];

    /// One capture row's `decoded` hex back into the bytes the dongle served.
    fn decode(hex: &str) -> std::vec::Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("capture hex"))
            .collect()
    }

    fn parse(bytes: &[u8]) -> BrewProgress {
        BrewProgress::parse(bytes).expect("the captured payload parses")
    }

    /// A programme payload with the given phase byte, the shape every capture
    /// holds for every programme sample: product 0x25 and every other byte zero.
    fn phase(raw: u8) -> BrewProgress {
        let mut bytes = [0u8; 20];
        bytes[0] = 0x2a;
        bytes[1] = raw;
        bytes[2] = PROGRAMME_PRODUCT;
        parse(&bytes)
    }

    fn soak() -> BrewProgress {
        phase(care::WAIT_PHASE)
    }

    /// A follow-on clean payload with the given phase byte and idle flag.
    fn follow_on(raw: u8, idle: bool) -> BrewProgress {
        let mut bytes = [0u8; 20];
        bytes[0] = 0x2a;
        bytes[1] = raw;
        bytes[2] = FOLLOW_ON_PRODUCT;
        bytes[15] = u8::from(idle);
        parse(&bytes)
    }

    /// A tracker plus a 1 Hz clock, matching the session's idle poll cadence.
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

        fn tick(&mut self, mask: u64, payload: Option<&BrewProgress>) -> Programme {
            self.secs += 1;
            self.tracker
                .observe(mask, payload, Uptime::from_secs(self.secs))
        }

        fn hold(&mut self, n: u64, mask: u64, payload: Option<&BrewProgress>) -> Programme {
            let mut last = self.tracker.programme();
            for _ in 0..n {
                last = self.tick(mask, payload);
            }
            last
        }
    }
}
