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
//! - byte 1: phase, the machine XML's `PROGRESS_STATE_INTAKE`. [`state_ef562`]
//!   names it; [`Phase`] classifies the subset a brew goes through.
//! - byte 2: product code, the same code space as the statistics counters
//!   ([`crate::stats::product_name_ef562`]), or the code of a care process
//!   ([`DESCALE_PROCESS`] and its neighbours).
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
//!   grinds once for both cups. Byte 11 is probably the brewing temperature
//!   (1 normal, 2 high, in both digits); see `docs/protocol-map.md`.
//!   Exposed raw only via [`BrewProgress::steps`].
//! - byte 15: idle flag, 0x01 idle / 0x00 active. Caveat: on the cleaning
//!   request (phase 0x70) this flag blinks at ~2 s period in sync with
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
/// A hypothesis. Both sightings of 0xfe were pair products brewed at maximum
/// strength on 2026-08-13, the 2 Espressi with the knob at its top notch. No
/// single product has been seen with it, and their scale ends at a plain
/// `0x0a`. None of the 1,150 pairs brewed since has decoded to
/// [`KNOB_MAX_HALF_BEANS`], so if it is the top notch nobody uses it.
///
/// The raw byte kept with each brew (`coffee_core::record::RecipeDetail`) shows
/// every value the everyday brews send.
pub const KNOB_MAX_MARKER: u8 = 0xfe;

/// What [`KNOB_MAX_MARKER`] is read as, in half-bean units: 10, i.e. 5 beans.
///
/// The top of the machine XML's `COFFEE_STRENGTH` scale, `0x01` to `0x0A`. Single
/// products brewed between August and December 2026 report every value of it;
/// 11 was seen once in about 1,900 coffees. Stored strengths from that period
/// cannot tell a plain `0x0a` from this marker, since both were recorded as 10.
pub const KNOB_MAX_HALF_BEANS: u8 = 0x0a;

/// Phase byte of the machine's programming mode, `P_Mode` in the machine XML.
///
/// The payload under it is not a dispensing state although it decodes with a
/// valid key echo, and read as one it is a running brew: idle flag clear,
/// non-zero target. [`BrewProgress::parse`] refuses it by this byte, and refuses
/// any payload with non-zero bytes past 16, which only this layout has:
///
/// ```text
/// 2026-08-09  2a ff 50 01 04 6b 71 00 ff 66 72 00 02 66 bf 00 00 ff 67 73
/// 2026-08-14  2a ff 50 01 04 66 71 00 02 66 72 00 01 66 bf 00 00 ff 67 73
/// ```
///
/// Both were read as somebody at the machine left the cleaning request or
/// started a rinse. What the other bytes say is not known.
pub const PROGRAMMING_MODE: u8 = 0xff;

/// The strength byte of a pair product (0x11, 0x12, 0x13) nobody turned the
/// knob on during the grind.
///
/// Pair products do not put a half-bean count in bytes 3 and 4. On 2026-08-14 a
/// 2 Espressi (0x12) and a 2 Coffee (0x13) read `0x80` from their first sample to
/// their last, where a single Coffee (0x03) in the same session read a plain
/// `0x05`. The knob had been turned to its bottom notch before those brews,
/// which this machine ignores: it takes a strength only while it grinds. So
/// `0x80` is either the bottom notch or "not set", and the machine XML, which
/// lists a strength setting for every coffee product except these three, makes
/// "not set" the likelier.
///
/// It is not decoded into a strength: reporting "0 beans" for a real coffee is
/// worse than reporting nothing. Event records keep the byte
/// (`coffee_core::record::RecipeDetail`).
///
/// `0x3f` (2 Coffee specials) is a pair by its cups but reports plain counts, and
/// has a strength setting in the XML.
pub const KNOB_MIN_MARKER_PAIR: u8 = 0x80;

/// Product byte of the descale, from its first phase to its last.
///
/// The care processes put their own code in byte 2: the machine XML starts
/// them with `@TG:24` (cleaning), `@TG:25` (descaling), `@TG:26` (filter change)
/// and `@TG:22` (coffee rinse). Read through the descales of 2026-08-21,
/// 2026-09-21 and 2026-10-13, after which the descaling counter had moved.
pub const DESCALE_PROCESS: u8 = 0x25;

/// Product byte of the filter change.
///
/// Every captured descale ends on one payload of it: byte 2 ticks
/// [`DESCALE_PROCESS`] -> `0x26` in the read that puts phase
/// [`care::OVER_PHASE`], "filter rinse finished", in byte 1 and the idle flag
/// back in byte 15. No filter is fitted. A real filter change is not captured.
pub const FILTER_PROCESS: u8 = 0x26;

/// Product byte of the clean, and of the standing request for one.
///
/// On 2026-10-13 the descale's end raised `cleaning_alert`, and 22 s later this
/// byte arrived with the request (`0x70`) and then ten minutes of
/// [`care::CLEAN_PHASES`]. The cleaning counter ticked and the cleaning wear
/// byte reset inside them, and the idle flag ended them. The 2026-08-21 descale
/// is followed by the same opening; the 2026-09-21 one, with no clean due, by
/// nothing.
///
/// Phase `0x70` under this byte also blinks on a machine that nobody has
/// started a clean on so only the
/// phases past [`care::CLEAN_REQUEST_PHASES`] say a clean is running.
pub const CLEAN_PROCESS: u8 = 0x24;

/// The care programmes' phase frames, as the captures recorded them.
///
/// Reference data rather than a parser: nothing here is matched against a live
/// payload, because a programme is recognised by its product byte
/// ([`DESCALE_PROCESS`], [`CLEAN_PROCESS`]). The tables are what a future
/// capture is checked against. [`state_ef562`] names every phase in them.
pub mod care {
    /// The descale's phases in order, from
    /// `docs/captures/bluefrog-care-20261013-110201.jsonl` (CEST): `0x51`
    /// 11:05:30, `0x04` 11:05:35, `0x01` 11:05:36, `0x53` 11:06:41 (the
    /// display asks for the descaling agent), `0x22` 11:06:50, `0x54` 11:07:01
    /// (after the operator pressed "next"), `0x04` 11:40:12, `0x01` 11:40:28,
    /// `0x02` 11:40:58, `0x22` 11:41:27, `0x54` 11:41:29, `0x23`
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
    /// [`DESCALE_PHASES`] from the soak on, joined less than five minutes before
    /// the soak ended. A clean followed it ([`super::CLEAN_PROCESS`]).
    pub const JOINED_DESCALE_PHASES: [u8; 11] = [
        0x54, 0x04, 0x01, 0x02, 0x22, 0x54, 0x23, 0x04, 0x01, 0x56, 0x65,
    ];

    /// The clean's phases, all under [`super::CLEAN_PROCESS`],
    /// from the 2026-10-13 capture: `0x70` 11:44:58, `0x03` 11:45:00, `0x01`
    /// 11:45:02, `0x74` 11:45:05, `0x75` 11:45:45, `0x74` 11:46:02, `0x03`
    /// 11:54:27, `0x01` 11:54:42, `0x76` 11:55:21, then `0x76` with the idle
    /// flag from 11:55:26 until the next brew.
    ///
    /// The 2026-08-21 capture stops 54 s into the same opening: `0x70`, `0x71`,
    /// `0x03`/`0x01` twice, `0x22`, `0x74`, `0x75`.
    pub const CLEAN_PHASES: [u8; 9] = [0x70, 0x03, 0x01, 0x74, 0x75, 0x74, 0x03, 0x01, 0x76];

    /// The phases under [`super::CLEAN_PROCESS`] in which nothing runs yet:
    /// "cleaning start", which blinks while a clean is due, and "cleaning
    /// materials", the list of what to fetch.
    pub const CLEAN_REQUEST_PHASES: [u8; 2] = [0x70, 0x71];

    /// The descale running on its own. It holds the soak, 33 minutes on
    /// 2026-10-13, and returns once the operator has emptied the tray and
    /// refilled the tank: 138 s, 136 s and 134 s in the three captures, so that
    /// block is the machine's time and not a person's.
    pub const DESCALE_PHASE: u8 = 0x54;

    /// The rinse, here the last thing a descale does before its tray is emptied
    /// again. The same phase the rinse button produces, but carrying
    /// [`super::DESCALE_PROCESS`] rather than `0x22`: the phase names the action,
    /// byte 2 names what asked for it.
    pub const RINSE_PHASE: u8 = 0x23;

    /// The phases in which the machine waits for somebody to empty the drip
    /// tray, put it back, fill the tank and confirm, in the order a descale
    /// asks for them after the soak.
    pub const TRAY_AND_WATER_PHASES: [u8; 4] = [0x04, 0x01, 0x02, 0x22];

    /// The phase of the payload that ends a descale, arriving with
    /// [`super::FILTER_PROCESS`] and the idle flag.
    pub const OVER_PHASE: u8 = 0x65;
}

/// Name of a phase byte, from the `PROGRESS_STATE_INTAKE` block of the JURA
/// app's `documents/xml/EF562/1.0.xml`, in the style of
/// [`crate::status::alert_ef562`].
///
/// All 88 machine files of the app agree on these values. The captures confirm
/// `0x01`, `0x53`, `0x22` and `0x54` against what the display said and the
/// operator did (2026-10-13 notes), and `0x74` to `0x76` against the cleaning
/// counter. The XML has no names for the dispensing phases `0x39`, `0x40`, and
/// for `0x3c` and `0x41` only says that the water amount can be adjusted in
/// them; those four are named from the captured brews.
pub fn state_ef562(raw: u8) -> Option<&'static str> {
    Some(match raw {
        0x01 => "insert_tray",
        0x02 => "fill_water",
        0x03 => "empty_grounds",
        0x04 => "empty_tray",
        0x08 => "insert_coffee_bin",
        0x09 => "close_nozzle_cover",
        0x0A => "close_bean_cover",
        0x0B => "cappu_rinse_finished",
        0x0C => "close_tap",
        0x0D => "open_tap",
        0x0E => "alert",
        0x0F => "close_powder_cover",
        0x10 => "add_powder",
        0x11 => "system_filling",
        0x12 => "system_emptying",
        0x13 => "add_beans",
        0x14 => "not_enough_powder",
        0x15 => "waiting",
        0x16 => "remove_water_tank",
        0x20 => "startup",
        0x21 => "heating_up",
        0x22 => "press_button",
        0x23 => "rinsing",
        0x24 => "coffee_ready",
        0x25 => "shut_down",
        0x26 => "press_rinse",
        0x2D => "no_milk",
        0x2E => "error_milk",
        0x2F => "no_signal_milk",
        0x39 => "grinding",
        0x3C => "pouring_coffee",
        0x3E => "enjoy",
        0x40 => "heating_water",
        0x41 => "pouring_water",
        0x4A => "cappu_clean_request",
        0x50 => "descale_start",
        0x51 => "descale_materials",
        0x52 => "descale_empty_tray",
        0x53 => "descale_add_fluid",
        0x54 => "descale_process",
        0x55 => "descale_rinse_tank",
        0x56 => "descale_finished",
        0x5A => "connect_milk_tube",
        0x5C => "filter_used_up",
        0x5D => "filter_locked",
        0x60 => "filter_start",
        0x61 => "filter_materials",
        0x62 => "filter_change",
        0x63 => "filter_rinse",
        0x65 => "filter_finished",
        0x66 => "remove_filter",
        0x67 => "insert_filter",
        0x70 => "clean_start",
        0x71 => "clean_materials",
        0x72 => "clean_empty_tray",
        0x73 => "clean_press_button",
        0x74 => "clean_process",
        0x75 => "clean_add_tablet",
        0x76 => "clean_finished",
        0x90 => "cappu_clean_start",
        0x91 => "cappu_clean_materials",
        0x92 => "cappu_clean_add_cleaner",
        0x93 => "cappu_clean_process",
        0x94 => "cappu_clean_add_water",
        0x95 => "cappu_clean_finished",
        0x9A => "cappu_rinse_process",
        0xA1 => "set_hot_water_nozzle",
        0xA2 => "set_milk_nozzle",
        0xA3 => "set_nozzle_to_milk",
        0xA4 => "set_nozzle_to_foam",
        0xC7 => "long_press_saved",
        0xC9 => "enough_dispensed",
        0xE1 => "warning",
        0xE2 => "action",
        0xE3 => "info",
        0xE4 => "filter_error",
        0xE5 => "filter_thanks",
        0xE6 => "too_hot",
        PROGRAMMING_MODE => "programming_mode",
        _ => return None,
    })
}

/// A conservative classification of the phase byte (decoded byte 1).
///
/// Only the phases that matter to a brew. Anything else is [`Phase::Other`],
/// which [`state_ef562`] can name.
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
    /// 0x23: the rinse cycle running (product byte reads 0x22). Seen 2026-08-14
    /// when the machine's rinse button was pressed; the step and volume bytes
    /// stay zero throughout, so it never reads as a brew.
    Rinsing,
    /// Anything else, raw. Includes 0x70, the blinking request for a clean.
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
    /// Byte 4 as the payload has it: what [`Self::strength2`] was decoded from.
    pub raw_strength2: u8,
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
    /// `None` too for the machine's menu, which this characteristic also serves;
    /// see [`PROGRAMMING_MODE`] for the two marks that tell it apart.
    pub fn parse(decoded: &[u8]) -> Option<Self> {
        if decoded.len() < 17 {
            return None;
        }
        if decoded[1] == PROGRAMMING_MODE || decoded[17..].iter().any(|&b| b != 0) {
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
            raw_strength2: decoded[4],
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
    /// Not just `!idle`: on the cleaning request (phase 0x70) the idle flag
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
    /// Byte 2 carries the whole answer: [`DESCALE_PROCESS`], [`CLEAN_PROCESS`],
    /// or [`FILTER_PROCESS`] on the payload that ends a descale. The zero target
    /// is required too, for the same reason [`Self::active`] needs it: a
    /// programme's volume and step bytes stay zero throughout, so a non-zero one
    /// would be some other use of these codes.
    ///
    /// [`CLEAN_PROCESS`] is also the standing request for a clean, so this alone
    /// does not say a programme started — see `coffee_core::care::Tracker`.
    pub fn programme(&self) -> bool {
        matches!(
            self.product,
            CLEAN_PROCESS | DESCALE_PROCESS | FILTER_PROCESS
        ) && self.step_target == 0
    }

    /// Whether this payload is a care programme's last one.
    ///
    /// Either witness suffices: the terminal phase [`care::OVER_PHASE`], or
    /// byte 2 having ticked to [`FILTER_PROCESS`]. Every capture shows
    /// them arriving together.
    pub fn programme_over(&self) -> bool {
        self.raw_phase == care::OVER_PHASE || self.product == FILTER_PROCESS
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

    /// Cleaning-request blink: the idle flag can read 0 here (its "active-looking
    /// half" of the ~2 s blink), but `step_target` stays 0 throughout, so
    /// `active()` must still be false.
    #[test]
    fn cleaning_request_blink_is_never_active() {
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

    /// The machine's menu, the other payload `5a401527` serves, is refused in
    /// both captures of it. Read as a brew, each is `active()` — idle clear, target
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

        // Either mark is enough: the phase byte without the trailing bytes, and
        // the trailing bytes without the phase byte.
        assert_eq!(BrewProgress::parse(&capture_0814[..17]), None);
        let mut brewing = capture_0814;
        brewing[1] = 0x3c;
        assert_eq!(BrewProgress::parse(&brewing), None);
        assert!(BrewProgress::parse(&brewing[..17]).unwrap().active());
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

    /// The 2026-08-14 pair brews: 0x80 in both strength bytes, which is not a
    /// half-bean count and is not reported as one.
    #[test]
    fn a_pair_with_the_marker_reports_no_strength() {
        let decoded = [
            0x2a, 0x3c, 0x13, 0x80, 0x80, 0x02, 0x0c, 0xff, 0xff, 0xff, 0xff, 0x11, 0xff, 0xff,
            0x11, 0x00, 0x46, 0x00, 0x00, 0x00,
        ];
        let p = BrewProgress::parse(&decoded).unwrap();
        assert_eq!(p.product, 0x13);
        assert_eq!(p.strength1, None, "0x80 is a marker, not zero beans");
        assert_eq!(p.raw_strength1, KNOB_MIN_MARKER_PAIR);
        assert_eq!(p.strength2, None);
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
        assert_eq!((october.raw_strength1, october.raw_strength2), (3, 5));
    }

    /// Every phase the captures hold has a name, and the names the operator's
    /// notes of 2026-10-13 confirm are the ones given.
    #[test]
    fn captured_phases_are_named() {
        for raw in care::DESCALE_PHASES
            .into_iter()
            .chain(care::JOINED_DESCALE_PHASES)
            .chain(care::CLEAN_PHASES)
            .chain(care::CLEAN_REQUEST_PHASES)
            .chain([0x39, 0x3c, 0x3e, 0x40, 0x41, 0x23, 0xff])
        {
            assert!(state_ef562(raw).is_some(), "{raw:#04x}");
        }
        // 11:06:18 "did: empty tray", 11:06:45 "display: add product",
        // 11:07:00 "display: next", 11:07:12 "display: détartrage machine".
        assert_eq!(state_ef562(0x01), Some("insert_tray"));
        assert_eq!(state_ef562(0x53), Some("descale_add_fluid"));
        assert_eq!(state_ef562(0x22), Some("press_button"));
        assert_eq!(state_ef562(0x54), Some("descale_process"));
        // The idle payload's zero is no state.
        assert_eq!(state_ef562(0x00), None);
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
        assert_eq!(soak.phase, Phase::Other(care::DESCALE_PHASE));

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

    /// The clean's payloads from the 2026-10-13 capture: programme payloads,
    /// never brews, and the last one carries the idle flag.
    #[test]
    fn the_clean_is_programme_payloads() {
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
