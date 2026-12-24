//! Brew progress: the live dispensing state of characteristic `5a401527`.
//!
//! Like [`crate::status`], this is a plain encoded read: decode with the key
//! ([`crate::decode_read`], which verifies the key echo in byte 0). Decoded
//! live on the co-working X300 (EF562M, article 15154) on 2026-08-09, across
//! three products: Coffee (115 ml), Hotwater Portion (250 ml adjusted down to
//! 120 ml mid-pour), and Espresso Doppio (90 ml, strength adjusted 4 -> 1
//! beans mid-brew). See docs/archive/RESEARCH.md for the capture notes.
//!
//! Byte layout of the decoded payload (byte 0 is the key echo):
//!
//! - byte 1: phase, the machine XML's `PROGRESS_STATE_INTAKE`. The full
//!   ~70-state enum is not mapped; see [`Phase`] for the conservative subset
//!   this crate does classify.
//! - byte 2: product code, the same code space as the statistics counters
//!   ([`crate::stats::product_name_ef562`]).
//! - bytes 3, 4: strength for shot 1 / shot 2, in half-bean units (value =
//!   beans x 2, so 0x08 = 4 beans, 0x02 = 1 bean); 0xff means not applicable
//!   (hot water), and so does anything else too large to be a strength — see
//!   [`MAX_PLAUSIBLE_STRENGTH_HALF_BEANS`]. The single exception is 0xfe, read
//!   as "the knob is at its maximum": a hypothesis, whose evidence is on
//!   [`KNOB_MAX_MARKER`]. These bytes track the machine's rotary strength knob
//!   live, mid-brew.
//!   Byte 4 is not evidence of a second shot: on a plain Coffee
//!   (0x03) the capture has bytes 3 and 4 both reading 0x08 for the whole brew,
//!   so a consumer that sums the two shots must gate byte 4 on
//!   [`crate::stats::is_double_shot_ef562`] — see [`BrewProgress::strength2`].
//! - byte 5: current step's dispensed volume, in 5 ml units. Resets to 0 for
//!   the second shot of a double.
//! - byte 6: current step's target volume, in 5 ml units. Tracks the volume
//!   knob live (observed 48 -> 24 as a user turned 240 ml down to 120 ml
//!   mid-pour).
//! - bytes 7-14: step list, 0xff-padded, only partially understood. Byte 14's
//!   low nibble increments 1 -> 2 at a doppio's (0x30) second shot, while a
//!   2 Coffee (0x13), a two-cup product, holds 0x11 for the whole brew: byte
//!   14 counts grind cycles, not cups — a doppio grinds twice, a pair product
//!   grinds once for both cups. Byte 11 is not a step kind either: it read
//!   0x11 for coffee and 0x22 for hot water, but also 0x22 for a 2 Espressi.
//!   Exposed raw only via [`BrewProgress::steps`].
//! - byte 15: idle flag, 0x01 idle / 0x00 active. Caveat: during a
//!   rinse-prompt (phase 0x70) this flag blinks at ~2 s period in sync with
//!   the `coffee_ready` alert, with byte 6 (target) staying 0 throughout — so
//!   [`BrewProgress::active`] is `idle == 0 && target != 0`, never the idle
//!   flag alone.
//! - byte 16: whole-product percent, 0..100, decile-rounded, spanning all
//!   steps of a multi-shot product (a doppio's first shot ends at 50%). It
//!   may never visibly reach 100 before the payload clears, so brew end is
//!   the terminal phase or the payload clearing, never `percent == 100`.
//!
//! All-idle payload: bytes 1..20 all zero except byte 15 == 0x01. After a
//! brew, bytes 1-2 keep the last phase/product (0x3e + product) until the
//! next brew rewrites them.

use crate::stats::is_double_shot_ef562;

/// The largest value bytes 3 and 4 are believed to be able to mean as a
/// strength, in half-bean units. Above this they are read as "not a strength"
/// exactly like 0xff — with the one exception [`KNOB_MAX_MARKER`] carves out.
///
/// 0xff is not the only value these bytes carry that is not a half-bean
/// count: the 2026-08-09 capture showed only 0x00, 0x02, 0x04, 0x07, 0x08 and
/// 0xff across three products, and live brews have also produced 0xfe. A value
/// that cannot be a strength is not reported as one, except 0xfe.
///
/// 0x18 because the machine's own scale tops out around 12 half-beans a shot
/// (six beans), so this is twice what we believe: a machine a whole notch
/// beyond our belief still reads honestly, while a marker never does.
///
/// 0x00 is not excluded: a zeroed strength byte mid-recipe means
/// "no beans for this step", which is a fact about the brew and not a missing
/// reading. In the capture the zeros only appear on idle and terminal payloads,
/// which a consumer never latches a measurement from anyway.
pub const MAX_PLAUSIBLE_STRENGTH_HALF_BEANS: u8 = 0x18;

/// The strength byte read as "the rotary knob is at its maximum", worth
/// [`KNOB_MAX_HALF_BEANS`].
///
/// This is a hypothesis, not a decoded fact, and the one place in this
/// byte-faithful module where a byte is given a meaning no capture proves.
///
/// What supports it: both live sightings of 0xfe on the co-working X300
/// (EF562M) were maximum-strength brews — a 2 Coffee (0x13) on 2026-08-13 whose
/// byte 3 held 0xfe for the whole brew, and a 2 Espressi (0x12) the same day,
/// brewed with the knob at its top notch. And 0xfe sits exactly one below the
/// documented 0xff "not applicable" sentinel, which is where a second marker
/// would live.
///
/// It survived a falsification test on 2026-08-14: pair products (0x11, 0x12,
/// 0x13, 0x3F — their byte 4 is discarded by `stats::strength2_is_genuine_ef562`,
/// so byte 3 is the only strength that reaches a reader) brewed with the knob
/// at its minimum read [`KNOB_MIN_MARKER_PAIR`] (0x80), not 0xfe, so the two
/// ends of the knob produce different bytes.
///
/// What is not established: nothing has been watched walking the byte through
/// the intermediate notches, so 0xfe means "top of the scale" only by
/// inference and [`KNOB_MAX_HALF_BEANS`] is arithmetic rather than observation.
/// The five-notch sweep described on [`KNOB_MIN_MARKER_PAIR`] would settle it.
pub const KNOB_MAX_MARKER: u8 = 0xfe;

/// What [`KNOB_MAX_MARKER`] is read as, in half-bean units: 10, i.e. 5 beans.
///
/// Single products brewed on the X300 between August and December 2026 report
/// plain counts in half-bean steps from 1 to 10, so the knob is finer than whole
/// beans and 10 is where its scale ends in practice: 11 was seen once in about
/// 1,900 coffees. Stored strengths from that period cannot tell a plain `0x0a`
/// from this marker, since both were recorded as 10.
pub const KNOB_MAX_HALF_BEANS: u8 = 0x0a;

/// Why [`BrewProgress::parse`] refuses a payload with non-zero bytes past 16.
///
/// `5a401527` serves at least one payload that is not a dispensing state, and
/// it decodes with a valid key echo, so [`crate::decode_read`] cannot catch
/// it. Read as a brew it is a convincing one — idle flag clear, non-zero
/// target — which is the whole of [`BrewProgress::active`]'s gate, so a single
/// one injects a phantom brew of a product that does not exist:
///
/// ```text
/// 2026-08-09  2a ff 50 01 04 6b 71 00 ff 66 72 00 02 66 bf 00 00 ff 67 73
/// 2026-08-14  2a ff 50 01 04 66 71 00 02 66 72 00 01 66 bf 00 00 ff 67 73
/// ```
///
/// Two machines with different article numbers, five days apart, differing in
/// three bytes out of twenty. That is not corruption — it is a second layout
/// the dongle emits, both times at a transition (a session teardown and the
/// start of a rinse). Nothing here decodes it; it only has to be refused.
///
/// The discriminator is structural rather than a magic-value match, since which
/// of those bytes form a signature is unknown: in 630 dispensing-state reads
/// across both machines, bytes 17-19 are zero every time, and in both
/// alternate payloads they are not.
pub const TRAILING_BYTES_MUST_BE_ZERO: () = ();

/// The strength byte read as "the rotary knob is at its minimum" on a pair
/// product, and the counterpart to [`KNOB_MAX_MARKER`].
///
/// Pair products do not put a half-bean count in bytes 3 and 4 at all. The
/// 2026-08-14 probe brewed a 2 Espressi (0x12) and a 2 Coffee (0x13) with the
/// knob at its bottom notch and both read `0x80` for the whole brew, where a
/// single Coffee (0x03) in the same session read a plain `0x05` and the
/// 2026-08-09 doppio (0x30) read plain counts too. So the high-bit values are
/// a pair-product encoding: `0x80` at the bottom of the scale, 0xfe at the
/// top, and nothing known in between.
///
/// This is not decoded into a strength. Two knob positions is
/// not a scale, and the obvious readings disagree with each other — `0x80` is
/// one bit set and `0xfe` is seven, which is not a five-notch knob; as a plain
/// range `0x80..=0xfe` does not divide into five either. Reporting "0 beans"
/// for a real coffee is worse than reporting nothing, so this value stays
/// `None` like every other implausible one, and is named only so the next
/// capture recognises it.
///
/// No capture shows a pair at any other notch. Two things would decode it: a
/// pair brewed at each notch in turn, or the spread of
/// [`BrewProgress::raw_strength1`] over everyday pairs, which event records keep
/// (`coffee_core::record::RecipeDetail`).
///
/// `0x3f` (2 Coffee specials) is a pair by its cups but reports plain counts, so
/// this encoding belongs to `0x11`, `0x12` and `0x13` only.
pub const KNOB_MIN_MARKER_PAIR: u8 = 0x80;

/// Product byte of a care programme in progress.
///
/// Outside the brewing code space — no capture of any product has ever shown
/// it — so byte 2 alone says a programme is running. It reads `0x25` from the
/// first phase to the last of the 2026-10-13 descale
/// (`docs/captures/bluefrog-care-20261013-110201.jsonl`), and through the
/// 2026-09-21 descale and the 2026-08-21 programme.
pub const PROGRAMME_PRODUCT: u8 = 0x25;

/// Product byte of the payload that ends a care programme: byte 2 ticks
/// [`PROGRAMME_PRODUCT`] -> `0x26` in the same read that puts phase `0x65` in
/// byte 1 and the idle flag back in byte 15. Every capture ends this way.
pub const PROGRAMME_OVER_PRODUCT: u8 = 0x26;

/// Product byte of the clean the machine runs straight after a programme when
/// one is due, and of the everyday rinse prompt.
///
/// On 2026-10-13 the descale's end raised `cleaning_alert`, and 22 s later this
/// byte arrived with the rinse prompt (`0x70`) and then ten minutes of working
/// phases ([`care::FOLLOW_ON_CLEAN_PHASES`]). The cleaning counter ticked and
/// the cleaning wear byte reset inside them, and the idle flag ended them. The
/// 2026-08-21 programme is followed by the same opening; the 2026-09-21
/// descale, with no clean due, by nothing.
///
/// Phase `0x70` under this byte is also the standing "please rinse" blink on a
/// machine that has run no programme (see
/// `rinse_prompt_blink_is_never_active`), so only the phases past it say a
/// clean is running.
pub const FOLLOW_ON_PRODUCT: u8 = 0x24;

/// The care programmes' phase frames, as the captures recorded them.
///
/// Reference data rather than a parser: nothing here is matched against a live
/// payload, because a programme is recognised by its product byte
/// ([`PROGRAMME_PRODUCT`], [`FOLLOW_ON_PRODUCT`]) and its steps by the shape of
/// the sequence, not by a table lookup. The tables are what that shape was read
/// off, and what a future capture is checked against.
pub mod care {
    /// The descale's phases in order, from
    /// `docs/captures/bluefrog-care-20261013-110201.jsonl` (CEST): `0x51`
    /// 11:05:30, `0x04` 11:05:35, `0x01` 11:05:36, `0x53` 11:06:41 (the
    /// display asks for the descaling agent), `0x22` 11:06:50, `0x54` 11:07:01
    /// (the soak, after the operator pressed "next"), `0x04` 11:40:12, `0x01`
    /// 11:40:28, `0x02` 11:40:58, `0x22` 11:41:27, `0x54` 11:41:29, `0x23`
    /// 11:43:47, `0x04` 11:44:08, `0x01` 11:44:30, `0x56` 11:44:34, `0x65`
    /// 11:44:36.
    ///
    /// The 2026-09-21 descale, joined mid-soak, matches from the soak on except
    /// that its 1 Hz poll missed the second `0x22` and the closing `0x01`.
    pub const DESCALE_PHASES: [u8; 16] = [
        0x51, 0x04, 0x01, 0x53, 0x22, 0x54, 0x04, 0x01, 0x02, 0x22, 0x54, 0x23, 0x04, 0x01, 0x56,
        0x65,
    ];

    /// The 2026-08-21 programme's phases in order, from
    /// `docs/captures/bluefrog-clean-20260821-114047.jsonl` (CEST): `0x54`
    /// 11:41:01, `0x04` 11:45:13, `0x01` 11:45:59, `0x02` 11:46:33, `0x22`
    /// 11:46:48, `0x54` 11:46:51, `0x23` 11:49:05, `0x04` 11:49:26, `0x01`
    /// 11:49:39, `0x56` 11:49:42, `0x65` 11:49:44.
    ///
    /// [`DESCALE_PHASES`] from the soak on, with a 4-minute soak. Which
    /// programme it was is open: no counter was read that day, and a clean
    /// followed it ([`super::FOLLOW_ON_PRODUCT`]).
    pub const SHORT_PROGRAMME_PHASES: [u8; 11] = [
        0x54, 0x04, 0x01, 0x02, 0x22, 0x54, 0x23, 0x04, 0x01, 0x56, 0x65,
    ];

    /// The follow-on clean's phases, all under [`super::FOLLOW_ON_PRODUCT`],
    /// from the 2026-10-13 capture: `0x70` 11:44:58, `0x03` 11:45:00, `0x01`
    /// 11:45:02, `0x74` 11:45:05, `0x75` 11:45:45, `0x74` 11:46:02, `0x03`
    /// 11:54:27, `0x01` 11:54:42, `0x76` 11:55:21, then `0x76` with the idle
    /// flag from 11:55:26 until the next brew.
    ///
    /// The 2026-08-21 capture stops 54 s into the same opening: `0x70`, `0x71`,
    /// `0x03`/`0x01` twice, `0x22`, `0x74`, `0x75`.
    pub const FOLLOW_ON_CLEAN_PHASES: [u8; 9] =
        [0x70, 0x03, 0x01, 0x74, 0x75, 0x74, 0x03, 0x01, 0x76];

    /// The phases under [`super::FOLLOW_ON_PRODUCT`] that are only the machine
    /// asking for a rinse: `0x70` is also the everyday prompt, and `0x71`
    /// followed it on 2026-08-21.
    pub const FOLLOW_ON_PROMPT_PHASES: [u8; 2] = [0x70, 0x71];

    /// The one phase a programme uses for every wait, so BLE cannot say how
    /// long a soak was — only that the machine is between steps. It holds the
    /// soak and returns once the working phases have run, where the machine
    /// waits for a human to empty the tray and refill the tank.
    pub const WAIT_PHASE: u8 = 0x54;

    /// The rinse that closes a programme. The same phase the rinse button
    /// produces, but carrying [`super::PROGRAMME_PRODUCT`] rather than `0x22`:
    /// the phase names the action, byte 2 names what asked for it.
    pub const RINSE_PHASE: u8 = 0x23;

    /// The one phase only the working block between the soak and the operator
    /// wait has: every capture shows it there and nowhere else, so the
    /// [`WAIT_PHASE`] after it is the operator wait rather than the soak. `0x04`
    /// and `0x01` do not do this job, being in the descale's loading block too.
    pub const WORKING_PHASE: u8 = 0x02;

    /// The phase of the payload that ends a programme, arriving with
    /// [`super::PROGRAMME_OVER_PRODUCT`] and the idle flag.
    pub const OVER_PHASE: u8 = 0x65;
}

/// A conservative classification of the phase byte (decoded byte 1).
///
/// The machine XML's `PROGRESS_STATE_INTAKE` enum has on the order of 70
/// states; only a handful were seen and are named here. Anything else is
/// [`Phase::Other`] rather than a guess — an unknown value must never cause a
/// panic, it just does not get a friendly name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Phase {
    /// 0x39: grinding beans (coffee products).
    Grinding,
    /// 0x3c (coffee) or 0x41 (hot water): pouring.
    Pouring,
    /// 0x40: heating (hot water).
    Heating,
    /// 0x3e: terminal "finished" state for all products — recipe/progress
    /// bytes go back to zero at the same time.
    Finished,
    /// 0x23: the rinse cycle itself running (product byte reads 0x22), as
    /// opposed to 0x70's prompt asking for one. Seen 2026-08-14 when the
    /// machine's rinse button was pressed; the step and volume bytes stay zero
    /// throughout, so it never reads as a brew.
    Rinsing,
    /// Anything else, raw. Includes 0x70, the rinse-prompt "please press
    /// rinse" blink, which is not a brew at all.
    Other(u8),
}

impl Phase {
    fn classify(raw: u8) -> Self {
        match raw {
            0x39 => Self::Grinding,
            0x3c | 0x41 => Self::Pouring,
            0x40 => Self::Heating,
            0x3e => Self::Finished,
            0x23 => Self::Rinsing,
            other => Self::Other(other),
        }
    }
}

/// Decoded `5a401527` (PROGRESS) payload: the machine's live dispensing state.
///
/// Byte-faithful fields, matching [`crate::MachineInfo::parse`]'s idiom;
/// see the module docs for the layout and provenance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct BrewProgress {
    /// Raw phase byte (decoded byte 1), before [`Phase`] classification.
    pub raw_phase: u8,
    /// Conservative classification of `raw_phase`.
    pub phase: Phase,
    /// Product code, the same space as [`crate::stats::product_name_ef562`].
    pub product: u8,
    /// Byte 3 as the payload has it, markers and 0xff included: what
    /// [`Self::strength1`] was decoded from.
    pub raw_strength1: u8,
    /// Shot 1 strength in half-bean units (value = beans x 2), `None` for
    /// 0xff ("not applicable", e.g. hot water) and for anything above
    /// [`MAX_PLAUSIBLE_STRENGTH_HALF_BEANS`], which cannot be a strength —
    /// except [`KNOB_MAX_MARKER`], which reads as [`KNOB_MAX_HALF_BEANS`] on
    /// the hypothesis that constant documents. Zero is a value, not an absence.
    pub strength1: Option<u8>,
    /// Byte 4, same units — the shot-2 strength as the payload reports it,
    /// which on a single-shot product is a phantom rather than absent.
    ///
    /// Byte-faithful, like every field here: the 2026-08-09 capture of a plain
    /// Coffee (0x03) has bytes 3 and 4 both at 0x08 for the entire brew, while a
    /// doppio's byte 4 genuinely follows the knob at the second shot's boundary.
    /// So `Some` here means "the byte held a strength", not "this product has two
    /// shots" — ask [`crate::stats::is_double_shot_ef562`] for that before
    /// summing the two, or a 4-bean coffee reads as 8 beans.
    ///
    /// Read exactly as [`Self::strength1`] is, [`KNOB_MAX_MARKER`] included:
    /// `None` for 0xff and for the implausible range, and
    /// [`KNOB_MAX_HALF_BEANS`] for 0xfe.
    pub strength2: Option<u8>,
    /// Current step's dispensed volume, in 5 ml units.
    pub step_dispensed: u8,
    /// Current step's target volume, in 5 ml units. Zero while idle.
    pub step_target: u8,
    /// Raw step list (decoded bytes 7..14 inclusive), 0xff-padded and only
    /// partially understood. See [`Self::steps`].
    steps: [u8; 8],
    /// Idle flag (decoded byte 15): `true` means the machine reports idle —
    /// but see [`Self::active`] for why this alone is not "a brew is
    /// running".
    pub idle: bool,
    /// Whole-product percent, 0..100, decile-rounded, spanning all steps of a
    /// multi-shot product. See the module docs for why it may never reach
    /// 100 before the payload clears.
    pub percent: u8,
}

impl BrewProgress {
    /// Parse a *decoded* PROGRESS payload (post [`crate::decode_read`]).
    ///
    /// Needs at least 17 bytes (byte 0's key echo plus bytes 1..=16); shorter
    /// input is `None` rather than a panic. Hardware sends 20 bytes.
    ///
    /// Bytes past 16 must be zero when they are present — see
    /// [`TRAILING_BYTES_MUST_BE_ZERO`] for the payload that rule exists to
    /// refuse. They carry nothing this parser reads, but they are what tells
    /// a dispensing state from the other thing this characteristic serves.
    pub fn parse(decoded: &[u8]) -> Option<Self> {
        if decoded.len() < 17 {
            return None;
        }
        if decoded[17..].iter().any(|&b| b != 0) {
            return None;
        }
        // Out-of-range values are not strengths (see
        // `MAX_PLAUSIBLE_STRENGTH_HALF_BEANS`), except 0xfe, the knob at its
        // maximum (`KNOB_MAX_MARKER`). Both bytes go through here, so shot 1 and
        // shot 2 cannot read a byte differently.
        let half_bean = |raw: u8| match raw {
            KNOB_MAX_MARKER => Some(KNOB_MAX_HALF_BEANS),
            raw if raw <= MAX_PLAUSIBLE_STRENGTH_HALF_BEANS => Some(raw),
            _ => None,
        };
        Some(Self {
            raw_phase: decoded[1],
            phase: Phase::classify(decoded[1]),
            product: decoded[2],
            raw_strength1: decoded[3],
            strength1: half_bean(decoded[3]),
            strength2: half_bean(decoded[4]),
            step_dispensed: decoded[5],
            step_target: decoded[6],
            steps: [
                decoded[7],
                decoded[8],
                decoded[9],
                decoded[10],
                decoded[11],
                decoded[12],
                decoded[13],
                decoded[14],
            ],
            idle: decoded[15] != 0,
            percent: decoded[16],
        })
    }

    /// Raw step list (decoded bytes 7..14 inclusive), 0xff-padded. Not decoded
    /// beyond byte 14 counting grind cycles (see the module docs); exposed raw
    /// for callers who want to track that themselves.
    pub fn steps(&self) -> [u8; 8] {
        self.steps
    }

    /// Current step's dispensed volume in ml (`step_dispensed` x 5).
    pub fn step_dispensed_ml(&self) -> u16 {
        u16::from(self.step_dispensed) * 5
    }

    /// Current step's target volume in ml (`step_target` x 5).
    pub fn step_target_ml(&self) -> u16 {
        u16::from(self.step_target) * 5
    }

    /// Whether a brew is actually running.
    ///
    /// Not just `!idle`: during a rinse-prompt (phase 0x70) the idle flag
    /// blinks at ~2 s period while `step_target` stays 0 throughout, so a
    /// target of zero is required too — see the module docs.
    pub fn active(&self) -> bool {
        !self.idle && self.step_target != 0
    }

    /// Whether the payload reports the terminal "finished" phase (0x3e).
    ///
    /// This, not `percent == 100`, is the end-of-brew signal — see
    /// the module docs on why percent may never visibly reach 100.
    pub fn finished(&self) -> bool {
        self.raw_phase == 0x3e
    }

    /// Whether this payload belongs to a care programme's frame — the machine
    /// descaling or cleaning itself rather than dispensing.
    ///
    /// Byte 2 carries the whole answer: [`PROGRAMME_PRODUCT`] while a programme
    /// runs, [`PROGRAMME_OVER_PRODUCT`] on the payload that ends it, and
    /// [`FOLLOW_ON_PRODUCT`] on the clean that may follow it. The
    /// zero target is required too, for the same reason [`Self::active`] needs
    /// it: a programme's volume and step bytes stay zero throughout, so a
    /// non-zero one would be some other use of these codes.
    ///
    /// [`FOLLOW_ON_PRODUCT`] is also the everyday rinse prompt's product, so
    /// this alone does not say a programme started — see
    /// `coffee_core::care::Tracker`, which requires [`PROGRAMME_PRODUCT`] to
    /// enter one.
    pub fn programme(&self) -> bool {
        matches!(
            self.product,
            FOLLOW_ON_PRODUCT | PROGRAMME_PRODUCT | PROGRAMME_OVER_PRODUCT
        ) && self.step_target == 0
    }

    /// Whether this payload is a care programme's last one.
    ///
    /// Either witness suffices: the terminal phase [`care::OVER_PHASE`], or
    /// byte 2 having ticked to [`PROGRAMME_OVER_PRODUCT`]. Every capture shows
    /// them arriving together.
    pub fn programme_over(&self) -> bool {
        self.raw_phase == care::OVER_PHASE || self.product == PROGRAMME_OVER_PRODUCT
    }
}

/// The raw fields of a decoded PROGRESS payload, for building one with
/// [`encode`]. The layout is in the module docs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Payload {
    pub phase: u8,
    pub product: u8,
    /// Byte 3 as sent: half-beans, or 0xff for "not applicable".
    pub strength1: u8,
    /// Byte 4, same encoding.
    pub strength2: u8,
    pub step_dispensed: u8,
    pub step_target: u8,
    pub steps: [u8; 8],
    pub idle: bool,
    pub percent: u8,
}

impl Payload {
    /// The all-idle payload.
    pub const IDLE: Self = Self {
        phase: 0,
        product: 0,
        strength1: 0,
        strength2: 0,
        step_dispensed: 0,
        step_target: 0,
        steps: [0; 8],
        idle: true,
        percent: 0,
    };

    /// A brew that is grinding or pouring. `strength` goes into byte 3, and
    /// into byte 4 only for a double-shot product, 0xff otherwise. The step
    /// list is not modelled and reads all 0xff.
    pub fn dispensing(
        phase: u8,
        product: u8,
        strength: u8,
        step_dispensed: u8,
        step_target: u8,
        percent: u8,
    ) -> Self {
        Self {
            phase,
            product,
            strength1: strength,
            strength2: if is_double_shot_ef562(product) {
                strength
            } else {
                0xff
            },
            step_dispensed,
            step_target,
            steps: [0xff; 8],
            idle: false,
            percent,
        }
    }

    /// The terminal payload of a brew: phase 0x3e, product retained, every
    /// other field zero.
    pub fn finished(product: u8) -> Self {
        Self {
            phase: 0x3e,
            product,
            ..Self::default()
        }
    }
}

/// The inverse of [`BrewProgress::parse`]: the 20 decoded bytes carrying
/// `payload`. Byte 0, the key echo, is left zero.
pub fn encode(payload: &Payload) -> [u8; 20] {
    let mut bytes = [0u8; 20];
    bytes[1] = payload.phase;
    bytes[2] = payload.product;
    bytes[3] = payload.strength1;
    bytes[4] = payload.strength2;
    bytes[5] = payload.step_dispensed;
    bytes[6] = payload.step_target;
    bytes[7..15].copy_from_slice(&payload.steps);
    bytes[15] = u8::from(payload.idle);
    bytes[16] = payload.percent;
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All-idle payload: everything zero except the idle flag.
    #[test]
    fn parses_idle_payload() {
        let decoded = [
            0x2a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
        ];
        let p = BrewProgress::parse(&decoded).unwrap();
        assert!(p.idle);
        assert!(!p.active());
        assert!(!p.finished());
    }

    /// Coffee, 115 ml, mid-pour at 40%.
    ///
    /// Byte 4 reading 0x08 here is the phantom second strength, kept exactly as
    /// captured: this parser is byte-faithful and the product test lives in
    /// [`crate::stats::is_double_shot_ef562`].
    #[test]
    fn parses_coffee_pouring_at_40_percent() {
        let decoded = [
            0x2a, 0x3c, 0x03, 0x08, 0x08, 0x09, 0x17, 0xff, 0xff, 0xff, 0xff, 0x11, 0xff, 0xff,
            0x11, 0x00, 0x28, 0x00, 0x00, 0x00,
        ];
        let p = BrewProgress::parse(&decoded).unwrap();
        assert!(p.active());
        assert_eq!(p.phase, Phase::Pouring);
        assert_eq!(p.raw_phase, 0x3c);
        assert_eq!(p.product, 0x03);
        assert_eq!(p.strength1, Some(8));
        assert_eq!(p.strength2, Some(8));
        assert_eq!(p.step_dispensed_ml(), 45);
        assert_eq!(p.step_target_ml(), 115);
        assert_eq!(p.percent, 40);
        assert!(!p.finished());
    }

    /// Same product, grind start: dispensed and percent both at zero.
    #[test]
    fn parses_coffee_grinding_at_start() {
        let decoded = [
            0x2a, 0x39, 0x03, 0x08, 0x08, 0x00, 0x17, 0xff, 0xff, 0xff, 0xff, 0x11, 0xff, 0xff,
            0x11, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let p = BrewProgress::parse(&decoded).unwrap();
        assert!(p.active());
        assert_eq!(p.phase, Phase::Grinding);
        assert_eq!(p.step_dispensed_ml(), 0);
        assert_eq!(p.percent, 0);
    }

    /// Hot water: strengths not applicable (0xff -> None), phase 0x41.
    #[test]
    fn parses_hot_water_pouring() {
        let decoded = [
            0x2a, 0x41, 0x0d, 0xff, 0xff, 0x09, 0x18, 0xff, 0xff, 0xff, 0xff, 0x22, 0xff, 0xff,
            0x00, 0x00, 0x28, 0x00, 0x00, 0x00,
        ];
        let p = BrewProgress::parse(&decoded).unwrap();
        assert!(p.active());
        assert_eq!(p.phase, Phase::Pouring);
        assert_eq!(p.product, 0x0d);
        assert_eq!(p.strength1, None);
        assert_eq!(p.strength2, None);
        assert_eq!(p.step_dispensed_ml(), 45);
        assert_eq!(p.step_target_ml(), 120);
        assert_eq!(p.percent, 40);
    }

    /// Espresso Doppio, second shot starting: dispensed resets to 0, percent
    /// carries over at 50 (the first shot's end), and step byte 14's low
    /// nibble has ticked from 1 to 2.
    #[test]
    fn parses_doppio_second_shot_start() {
        let decoded = [
            0x2a, 0x39, 0x30, 0x02, 0x02, 0x00, 0x09, 0xff, 0xff, 0xff, 0xff, 0x11, 0xff, 0xff,
            0x22, 0x00, 0x32, 0x00, 0x00, 0x00,
        ];
        let p = BrewProgress::parse(&decoded).unwrap();
        assert!(p.active());
        assert_eq!(p.phase, Phase::Grinding);
        assert_eq!(p.product, 0x30);
        assert_eq!(p.strength1, Some(2));
        assert_eq!(p.strength2, Some(2));
        assert_eq!(p.step_dispensed_ml(), 0);
        assert_eq!(p.step_target_ml(), 45);
        assert_eq!(p.percent, 50);
        assert_eq!(p.steps()[7] & 0x0F, 2);
    }

    /// Terminal phase: recipe/progress bytes zero simultaneously, so
    /// `active()` is false even though the idle flag itself is 0.
    #[test]
    fn parses_terminal_payload() {
        let decoded = [
            0x2a, 0x3e, 0x30, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let p = BrewProgress::parse(&decoded).unwrap();
        assert!(p.finished());
        assert!(!p.active());
        assert!(!p.idle);
    }

    /// Rinse-prompt blink: the idle flag can read 0 here (its "active-looking
    /// half" of the ~2 s blink), but `step_target` stays 0 throughout, so
    /// `active()` must still be false.
    #[test]
    fn rinse_prompt_blink_is_never_active() {
        let decoded = [
            0x2a, 0x70, 0x24, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let p = BrewProgress::parse(&decoded).unwrap();
        assert!(!p.idle);
        assert_eq!(p.phase, Phase::Other(0x70));
        assert!(!p.active());
    }

    /// The 2026-08-13 field report: a 2 Coffee (0x13, a genuine double) whose
    /// byte 3 read 0xfe for the whole brew while byte 4 read 0x00.
    ///
    /// Read as a half-bean count, 0xfe would be 127 beans; it reads as the
    /// knob's maximum, on the hypothesis [`KNOB_MAX_MARKER`] documents. The
    /// zero beside it stays a zero.
    #[test]
    fn the_live_0xfe_marker_reads_as_the_knobs_maximum() {
        let decoded = [
            0x2a, 0x3c, 0x13, 0xfe, 0x00, 0x09, 0x17, 0xff, 0xff, 0xff, 0xff, 0x11, 0xff, 0xff,
            0x11, 0x00, 0x28, 0x00, 0x00, 0x00,
        ];
        let p = BrewProgress::parse(&decoded).unwrap();
        assert_eq!(p.product, 0x13);
        // Five beans, the top of the knob's five-level scale — not 127 of them.
        assert_eq!(p.strength1, Some(KNOB_MAX_HALF_BEANS));
        assert_eq!(p.strength1, Some(10));
        // Zero is a reading ("no beans for this step"), not an absence.
        assert_eq!(p.strength2, Some(0));
    }

    /// The bound itself, from both sides: the last plausible half-bean count is
    /// a strength, the first implausible one is not, and every value from there
    /// to 0xff — the documented sentinel included — is `None`. The lone
    /// exception is [`KNOB_MAX_MARKER`], checked above.
    #[test]
    fn strengths_are_believed_only_up_to_the_plausible_bound() {
        let strength_of = |raw: u8| {
            let mut decoded = [
                0x2a, 0x3c, 0x03, 0x00, 0x00, 0x09, 0x17, 0xff, 0xff, 0xff, 0xff, 0x11, 0xff, 0xff,
                0x11, 0x00, 0x28, 0x00, 0x00, 0x00,
            ];
            decoded[3] = raw;
            decoded[4] = raw;
            let p = BrewProgress::parse(&decoded).unwrap();
            assert_eq!(p.strength1, p.strength2, "both bytes read the same way");
            p.strength1
        };

        assert_eq!(MAX_PLAUSIBLE_STRENGTH_HALF_BEANS, 0x18);
        // Every value the 2026-08-09 capture ever showed, plus the boundary.
        for raw in [0x00, 0x02, 0x04, 0x07, 0x08, 0x17, 0x18] {
            assert_eq!(strength_of(raw), Some(raw), "{raw:#04x} is a strength");
        }
        for raw in 0x19..=0xff {
            if raw == KNOB_MAX_MARKER {
                // The one high value with a meaning attached: it reads as the
                // knob's maximum, never as itself.
                assert_eq!(strength_of(raw), Some(KNOB_MAX_HALF_BEANS));
                continue;
            }
            assert_eq!(strength_of(raw), None, "{raw:#04x} is not a strength");
        }
        // Whatever the marker maps to must still be a value the machine could
        // have sent as a plain half-bean count, or the rest of the pipeline's
        // bounds arguments (summed strengths, the ticker's sentinel) would not
        // cover it.
        let marker = strength_of(KNOB_MAX_MARKER).expect("the marker reads as a strength");
        assert!(marker <= MAX_PLAUSIBLE_STRENGTH_HALF_BEANS);
    }

    #[test]
    fn too_short_or_empty_is_none() {
        assert_eq!(BrewProgress::parse(&[]), None);
        assert_eq!(BrewProgress::parse(&[0x2a; 16]), None);
    }

    /// The other payload `5a401527` serves is refused, on both machines that
    /// produced it. Read as a brew, each is `active()` — idle clear, target
    /// non-zero — so accepting one is a phantom brew of product 0x50.
    #[test]
    fn the_alternate_payload_is_not_a_brew() {
        let capture_0809 = [
            0x2a, 0xff, 0x50, 0x01, 0x04, 0x6b, 0x71, 0x00, 0xff, 0x66, 0x72, 0x00, 0x02, 0x66,
            0xbf, 0x00, 0x00, 0xff, 0x67, 0x73,
        ];
        let capture_0814 = [
            0x2a, 0xff, 0x50, 0x01, 0x04, 0x66, 0x71, 0x00, 0x02, 0x66, 0x72, 0x00, 0x01, 0x66,
            0xbf, 0x00, 0x00, 0xff, 0x67, 0x73,
        ];
        assert_eq!(BrewProgress::parse(&capture_0809), None);
        assert_eq!(BrewProgress::parse(&capture_0814), None);

        // Without the rule these parse as a running brew, so the rule lives in
        // `parse` rather than with the caller.
        let brew = BrewProgress::parse(&capture_0814[..17]).unwrap();
        assert!(brew.active());
        assert_eq!(brew.product, 0x50);
    }

    /// A real 20-byte payload still parses: the rule is "trailing bytes are
    /// zero", not "there are no trailing bytes".
    #[test]
    fn trailing_zeroes_are_fine_and_a_17_byte_read_still_parses() {
        let decoded = [
            0x2a, 0x3c, 0x03, 0x08, 0x08, 0x09, 0x17, 0xff, 0xff, 0xff, 0xff, 0x11, 0xff, 0xff,
            0x11, 0x00, 0x28, 0x00, 0x00, 0x00,
        ];
        assert!(BrewProgress::parse(&decoded).is_some());
        assert!(BrewProgress::parse(&decoded[..17]).is_some());
    }

    /// The 2026-08-14 pair brews at the knob's minimum: 0x80 in both strength
    /// bytes, which is not a half-bean count and is not reported as one.
    #[test]
    fn a_pair_at_the_knobs_minimum_reports_no_strength() {
        let decoded = [
            0x2a, 0x3c, 0x13, 0x80, 0x80, 0x02, 0x0c, 0xff, 0xff, 0xff, 0xff, 0x11, 0xff, 0xff,
            0x11, 0x00, 0x46, 0x00, 0x00, 0x00,
        ];
        let p = BrewProgress::parse(&decoded).unwrap();
        assert_eq!(p.product, 0x13);
        assert_eq!(p.strength1, None, "0x80 is a marker, not zero beans");
        assert_eq!(p.raw_strength1, KNOB_MIN_MARKER_PAIR);
        assert_eq!(p.strength2, None);
        // The two ends of the knob produce different bytes (see
        // KNOB_MAX_MARKER).
        assert_ne!(KNOB_MIN_MARKER_PAIR, KNOB_MAX_MARKER);
    }

    /// The odd half-bean counts the captures hold on singles: a Coffee at 0x05
    /// (`bluefrog-probe-20260814.jsonl`), and one turned down to 0x03 while byte
    /// 4 stayed at 0x05 (`bluefrog-care-20261013-110201.jsonl`).
    #[test]
    fn half_bean_steps_on_a_single_are_plain_counts() {
        let august = BrewProgress::parse(&[
            0x2a, 0x39, 0x03, 0x05, 0x05, 0x00, 0x14, 0xff, 0xff, 0xff, 0xff, 0x11, 0xff, 0xff,
            0x11, 0x00, 0x00, 0x00, 0x00, 0x00,
        ])
        .unwrap();
        assert_eq!((august.strength1, august.strength2), (Some(5), Some(5)));

        let october = BrewProgress::parse(&[
            0x2a, 0x3c, 0x03, 0x03, 0x05, 0x1a, 0x1a, 0xff, 0xff, 0xff, 0xff, 0x11, 0xff, 0xff,
            0x11, 0x00, 0x64, 0x00, 0x00, 0x00,
        ])
        .unwrap();
        assert_eq!((october.strength1, october.strength2), (Some(3), Some(5)));
        assert_eq!(october.raw_strength1, 3);
    }

    /// The rinse cycle is a phase of its own, and never reads as a brew.
    #[test]
    fn the_rinse_cycle_is_classified_and_inactive() {
        let decoded = [
            0x2a, 0x23, 0x22, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let p = BrewProgress::parse(&decoded).unwrap();
        assert_eq!(p.phase, Phase::Rinsing);
        assert!(!p.active());
        assert!(!p.finished());
    }

    /// The descale's soak and its last payload, as
    /// `docs/captures/bluefrog-clean-20260921-113145.jsonl` recorded them. A
    /// programme reads as neither a brew nor a finished brew: every volume byte
    /// is zero and the terminal phase is `0x65`, not `0x3e`.
    #[test]
    fn a_descale_reads_as_a_programme_and_never_as_a_brew() {
        let soak = BrewProgress::parse(&[
            0x2a, 0x54, 0x25, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ])
        .unwrap();
        assert!(soak.programme());
        assert!(!soak.programme_over());
        assert!(!soak.active());
        assert!(!soak.finished());
        assert!(!soak.idle, "byte 15 is clear for the whole programme");
        assert_eq!(soak.phase, Phase::Other(care::WAIT_PHASE));

        let over = BrewProgress::parse(&[
            0x2a, 0x65, 0x26, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
        ])
        .unwrap();
        assert!(over.programme());
        assert!(over.programme_over());
        assert!(over.idle);
        assert!(!over.active());
        assert!(!over.finished());
    }

    /// The working block's `0x02`, which the loading block lacks, and the
    /// follow-on clean's payloads from the 2026-10-13 capture: programme
    /// payloads, never brews, and the last one carries the idle flag.
    #[test]
    fn the_working_phase_and_the_follow_on_clean_are_programme_payloads() {
        let loading = &care::DESCALE_PHASES[..6];
        assert!(!loading.contains(&care::WORKING_PHASE));
        assert!(care::DESCALE_PHASES.contains(&care::WORKING_PHASE));
        assert!(care::SHORT_PROGRAMME_PHASES.contains(&care::WORKING_PHASE));

        let working = BrewProgress::parse(&[
            0x2a, 0x74, 0x24, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ])
        .unwrap();
        assert!(working.programme());
        assert!(!working.programme_over());
        assert!(!working.active());
        assert!(!working.idle);

        let ended = BrewProgress::parse(&[
            0x2a, 0x76, 0x24, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
        ])
        .unwrap();
        assert!(ended.idle);
        assert!(!ended.programme_over());
        assert!(!ended.finished());
    }

    /// The ordinary brews are not programmes, byte 2 being the whole test: a
    /// pouring Coffee, an idle machine and the rinse the *button* asks for
    /// (product `0x22`, not `0x24`).
    #[test]
    fn brews_and_the_button_rinse_are_not_programmes() {
        for decoded in [
            // Coffee mid-pour.
            [
                0x2a, 0x3c, 0x03, 0x08, 0x08, 0x09, 0x17, 0xff, 0xff, 0xff, 0xff, 0x11, 0xff, 0xff,
                0x11, 0x00, 0x28, 0x00, 0x00, 0x00,
            ],
            // All-idle.
            [
                0x2a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
            ],
            // The rinse cycle the button produces.
            [
                0x2a, 0x23, 0x22, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
        ] {
            let p = BrewProgress::parse(&decoded).unwrap();
            assert!(!p.programme(), "product {:#04x}", p.product);
            assert!(!p.programme_over());
        }
    }

    /// A programme's product code with a volume attached is not a programme:
    /// the step bytes stay zero for every sample of both captures, and a
    /// non-zero target would be some other use of the byte.
    #[test]
    fn a_programme_product_with_a_volume_is_refused() {
        let mut decoded = [
            0x2a, 0x54, 0x25, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        decoded[6] = 0x17;
        assert!(!BrewProgress::parse(&decoded).unwrap().programme());
    }

    /// The real codec composes with this parser: encode a decoded vector with
    /// the key, then run it back through [`crate::decode_read`] and confirm
    /// the key echo and the parsed fields both come back unchanged.
    #[test]
    fn round_trips_through_the_real_codec() {
        let original = [
            0x2a, 0x3c, 0x03, 0x08, 0x08, 0x09, 0x17, 0xff, 0xff, 0xff, 0xff, 0x11, 0xff, 0xff,
            0x11, 0x00, 0x28, 0x00, 0x00, 0x00,
        ];
        let mut buf = original;
        crate::codec::enc_dec(&mut buf, 0x2a);
        crate::decode_read(&mut buf, 0x2a).unwrap();
        assert_eq!(buf, original);
        assert_eq!(
            BrewProgress::parse(&buf).unwrap(),
            BrewProgress::parse(&original).unwrap()
        );
    }

    #[test]
    fn encode_reproduces_captured_payloads_after_the_key_echo() {
        // Coffee mid-pour, with the phantom second strength the machine sends.
        let coffee = encode(&Payload {
            phase: 0x3c,
            product: 0x03,
            strength1: 0x08,
            strength2: 0x08,
            step_dispensed: 0x09,
            step_target: 0x17,
            steps: [0xff, 0xff, 0xff, 0xff, 0x11, 0xff, 0xff, 0x11],
            idle: false,
            percent: 0x28,
        });
        assert_eq!(
            coffee,
            [
                0x00, 0x3c, 0x03, 0x08, 0x08, 0x09, 0x17, 0xff, 0xff, 0xff, 0xff, 0x11, 0xff, 0xff,
                0x11, 0x00, 0x28, 0x00, 0x00, 0x00,
            ]
        );
        let idle = [
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
        ];
        assert_eq!(encode(&Payload::IDLE), idle);
        assert_eq!(
            encode(&Payload::finished(0x30)),
            [
                0x00, 0x3e, 0x30, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ]
        );
    }

    #[test]
    fn encode_round_trips_through_parse() {
        let payload = Payload {
            phase: 0x39,
            product: 0x30,
            strength1: 0x02,
            strength2: 0x04,
            step_dispensed: 3,
            step_target: 9,
            steps: [1, 2, 3, 4, 5, 6, 7, 8],
            idle: true,
            percent: 50,
        };
        let p = BrewProgress::parse(&encode(&payload)).unwrap();
        assert_eq!(p.raw_phase, payload.phase);
        assert_eq!(p.product, payload.product);
        assert_eq!(p.strength1, Some(payload.strength1));
        assert_eq!(p.strength2, Some(payload.strength2));
        assert_eq!(p.step_dispensed, payload.step_dispensed);
        assert_eq!(p.step_target, payload.step_target);
        assert_eq!(p.steps(), payload.steps);
        assert_eq!(p.idle, payload.idle);
        assert_eq!(p.percent, payload.percent);
    }

    #[test]
    fn dispensing_gives_byte_4_a_strength_only_on_a_double_shot() {
        let strength2 = |product| Payload::dispensing(0x39, product, 0x08, 0, 9, 0).strength2;
        assert_eq!(strength2(0x30), 0x08);
        assert_eq!(strength2(0x03), 0xff);
    }
}
