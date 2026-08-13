//! Brew progress: the live dispensing state of characteristic `5a401527`.
//!
//! Like [`crate::status`], this is a plain encoded read: decode with the key
//! ([`crate::decode_read`], which verifies the key echo in byte 0) — despite
//! the stale "poll-only" note this crate used to carry on
//! [`crate::uuids::PROGRESS`], the characteristic *does* echo the key. Decoded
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
//!   [`MAX_PLAUSIBLE_STRENGTH_HALF_BEANS`], which 0xfe on a live 2 Coffee cost
//!   us. These track the machine's rotary strength knob live, mid-brew.
//!   **Byte 4 is not evidence of a second shot**: on a plain Coffee
//!   (0x03) the capture has bytes 3 and 4 both reading 0x08 for the whole brew,
//!   so a consumer that sums the two shots must gate byte 4 on
//!   [`crate::stats::is_double_shot_ef562`] — see [`BrewProgress::strength2`].
//! - byte 5: current step's dispensed volume, in 5 ml units. Resets to 0 for
//!   the second shot of a double.
//! - byte 6: current step's *target* volume, in 5 ml units. Tracks the volume
//!   knob live (observed 48 -> 24 as a user turned 240 ml down to 120 ml
//!   mid-pour).
//! - bytes 7-14: step list, 0xff-padded, only partially understood (byte 14's
//!   low nibble was seen incrementing 1 -> 2 at a doppio's second shot).
//!   Exposed raw only via [`BrewProgress::steps`].
//! - byte 15: idle flag, 0x01 idle / 0x00 active. **Caveat**: during a
//!   rinse-prompt (phase 0x70) this flag blinks at ~2 s period in sync with
//!   the `coffee_ready` alert, with byte 6 (target) staying 0 throughout — so
//!   [`BrewProgress::active`] is `idle == 0 && target != 0`, never the idle
//!   flag alone.
//! - byte 16: whole-product percent, 0..100, decile-rounded, spanning *all*
//!   steps of a multi-shot product (a doppio's first shot ends at 50%). It
//!   may never visibly reach 100 before the payload clears, so brew end is
//!   the terminal phase or the payload clearing, never `percent == 100`.
//!
//! All-idle payload: bytes 1..20 all zero except byte 15 == 0x01. After a
//! brew, bytes 1-2 keep the last phase/product (0x3e + product) until the
//! next brew rewrites them.

/// The largest value bytes 3 and 4 are believed to be able to mean as a
/// strength, in half-bean units. Above this they are read as "not a strength"
/// exactly like 0xff.
///
/// 0xff is *not* the only non-strength value these bytes carry. On 2026-08-13
/// the co-working X300 (EF562M) brewed a 2 Coffee — product 0x13, a genuine
/// double, so both bytes are believed — with byte 3 reading **0xfe** for the
/// whole brew and byte 4 reading 0x00. A consumer that took both at face value
/// summed the shots to 254 half-beans and put "127 beans" on the glass. 0xfe
/// sits one below the documented 0xff "not applicable" sentinel and is almost
/// certainly another marker (or a transient) that the 2026-08-09 capture never
/// showed: across three products its bytes 3 and 4 only ever hold 0x00, 0x02,
/// 0x04, 0x07, 0x08 and 0xff. Rather than guess what each high value means, a
/// value that cannot be a strength is not reported as one.
///
/// 0x18 because the machine's own scale tops out around 12 half-beans a shot
/// (six beans — the same ceiling
/// `coffee_core::history::TickerEntry::code_of` leans on), so this is twice
/// what we believe: a machine a whole notch beyond our belief still reads
/// honestly, while a 0xfe-class marker never does.
///
/// 0x00 is deliberately *not* excluded: a zeroed strength byte mid-recipe means
/// "no beans for this step", which is a fact about the brew and not a missing
/// reading. In the capture the zeros only appear on idle and terminal payloads,
/// which a consumer never latches a measurement from anyway.
pub const MAX_PLAUSIBLE_STRENGTH_HALF_BEANS: u8 = 0x18;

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
    /// Shot 1 strength in half-bean units (value = beans x 2), `None` for
    /// 0xff ("not applicable", e.g. hot water) and for anything above
    /// [`MAX_PLAUSIBLE_STRENGTH_HALF_BEANS`], which cannot be a strength. Zero
    /// is a value, not an absence.
    pub strength1: Option<u8>,
    /// Byte 4, same units — the shot-2 strength *as the payload reports it*,
    /// which on a single-shot product is a phantom rather than absent.
    ///
    /// Byte-faithful, like every field here: the 2026-08-09 capture of a plain
    /// Coffee (0x03) has bytes 3 and 4 both at 0x08 for the entire brew, while a
    /// doppio's byte 4 genuinely follows the knob at the second shot's boundary.
    /// So `Some` here means "the byte held a strength", not "this product has two
    /// shots" — ask [`crate::stats::is_double_shot_ef562`] for that before
    /// summing the two, or a 4-bean coffee reads as 8 beans.
    ///
    /// Also `None` for 0xff and for the implausible range, exactly as
    /// [`Self::strength1`] — a live 0xfe here or in byte 3 is what
    /// [`MAX_PLAUSIBLE_STRENGTH_HALF_BEANS`] exists for.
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
    /// input is `None` rather than a panic. Hardware sends 20 bytes; anything
    /// past byte 16 is currently unused and ignored.
    pub fn parse(decoded: &[u8]) -> Option<Self> {
        if decoded.len() < 17 {
            return None;
        }
        // 0xff is the documented "not applicable", but it is not the only value
        // these bytes hold that is not a strength — a live 0xfe is what taught
        // us that. See [`MAX_PLAUSIBLE_STRENGTH_HALF_BEANS`].
        let half_bean = |raw: u8| (raw <= MAX_PLAUSIBLE_STRENGTH_HALF_BEANS).then_some(raw);
        Some(Self {
            raw_phase: decoded[1],
            phase: Phase::classify(decoded[1]),
            product: decoded[2],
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

    /// Raw step list (decoded bytes 7..14 inclusive), 0xff-padded. Not yet
    /// decoded beyond byte 14's low nibble incrementing at a doppio's second
    /// shot; exposed raw for callers who want to track that themselves.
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
    /// **Not** just `!idle`: during a rinse-prompt (phase 0x70) the idle flag
    /// blinks at ~2 s period while `step_target` stays 0 throughout, so a
    /// target of zero is required too — see the module docs.
    pub fn active(&self) -> bool {
        !self.idle && self.step_target != 0
    }

    /// Whether the payload reports the terminal "finished" phase (0x3e).
    ///
    /// This, not `percent == 100`, is the correct end-of-brew signal — see
    /// the module docs on why percent may never visibly reach 100.
    pub fn finished(&self) -> bool {
        self.raw_phase == 0x3e
    }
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
    /// `active()` must still be false. This is the test that pins the blink
    /// caveat down.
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
    /// byte 3 read 0xfe for the whole brew while byte 4 read 0x00. Believing
    /// both put 254 half-beans — "127 beans" — on the ticker, so 0xfe must read
    /// as "not a strength" and the zero must stay a zero.
    #[test]
    fn the_live_0xfe_marker_is_not_a_strength() {
        let decoded = [
            0x2a, 0x3c, 0x13, 0xfe, 0x00, 0x09, 0x17, 0xff, 0xff, 0xff, 0xff, 0x11, 0xff, 0xff,
            0x11, 0x00, 0x28, 0x00, 0x00, 0x00,
        ];
        let p = BrewProgress::parse(&decoded).unwrap();
        assert_eq!(p.product, 0x13);
        assert_eq!(p.strength1, None);
        // Zero is a reading ("no beans for this step"), not an absence.
        assert_eq!(p.strength2, Some(0));
    }

    /// The bound itself, from both sides: the last plausible half-bean count is
    /// a strength, the first implausible one is not, and every value from there
    /// to 0xff — the markers and the documented sentinel alike — is `None`.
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
            assert_eq!(strength_of(raw), None, "{raw:#04x} is not a strength");
        }
    }

    #[test]
    fn too_short_or_empty_is_none() {
        assert_eq!(BrewProgress::parse(&[]), None);
        assert_eq!(BrewProgress::parse(&[0x2a; 16]), None);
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
}
