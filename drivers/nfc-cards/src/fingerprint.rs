//! Classify a card from its anticollision result (ATQA + SAK + UID length).
//!
//! This module runs no card dialogue at all — it only looks at the three
//! numbers a reader gets for free while activating an ISO/IEC 14443 Type A
//! target: `SENS_RES` (ATQA), `SEL_RES` (SAK) and the length of the NFCID1
//! (UID) that came back. From those it names the chip family and points at
//! which of this crate's other modules is worth running next.
//!
//! The decision tree below follows NXP application note **AN10833**, "MIFARE
//! type identification procedure". That note exists because SAK alone is not
//! a reliable card ID: manufacturers are free to set bits NXP did not intend
//! as type discriminators, and a handful of chips (Ultralight vs. NTAG, most
//! notably) are indistinguishable from anticollision alone. Where that is the
//! case here, it is called out in the doc comment of the relevant match arm
//! rather than papered over.
//!
//! SAK is interpreted bit-wise, per AN10833 table 3:
//! - bit `0x04` — UID not complete (cascade level tag byte `0x88` seen); this
//!   module is only ever given the *final* SAK, so this bit should be clear.
//! - bit `0x08` — the card complies with ISO/IEC 14443-3 (i.e. it is at least
//!   a "part 3" card; nearly everything sets this).
//! - bit `0x20` — the card complies with ISO/IEC 14443-4 (RATS/PPS, T=CL):
//!   DESFire, MIFARE Plus in security level 3, JCOP and other JavaCard/SmartMX
//!   cards all set it. This is [`Fingerprint::iso14443_4`].
//! - the remaining bits (`0x02`, `0x10`, `0x40`, `0x80`) are used only in
//!   combination with the two above to tell members of the MIFARE family
//!   apart, and are matched on their full byte value below rather than
//!   decoded individually, since AN10833 itself tabulates them that way.

/// The chip family identified from ATQA + SAK + UID length.
///
/// Ordered roughly by how the AN10833 decision tree reaches them: plain
/// MIFARE Classic densities first, then the memory-only ISO/IEC 14443-3
/// cards, then the ISO/IEC 14443-4 family, then the fallback cases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum CardKind {
    /// MIFARE Classic Mini: 320 bytes, SAK `0x09`.
    MifareClassicMini,
    /// MIFARE Classic 1K: SAK `0x08`.
    MifareClassic1k,
    /// MIFARE Classic 4K: SAK `0x18`.
    MifareClassic4k,
    /// MIFARE Ultralight (or a compatible chip). Anticollision alone cannot
    /// tell this apart from [`Self::Ntag2xx`] or [`Self::MifareUltralightC`]
    /// — see the note on [`identify`].
    MifareUltralight,
    /// MIFARE Ultralight C: 3DES-authenticated Ultralight variant. Like
    /// plain Ultralight this shares its anticollision fingerprint with
    /// [`Self::Ntag2xx`]; `GET_VERSION` (or probing for the 3DES
    /// authenticate command) is what actually distinguishes it.
    MifareUltralightC,
    /// An NTAG21x/22x/213/215/216-family tag. Shares its ATQA/SAK with
    /// [`Self::MifareUltralight`] — see the note on [`identify`].
    Ntag2xx,
    /// MIFARE Plus in security level 1 or 2 (SL3 reports as
    /// [`Self::Iso14443_4Generic`] instead, since it then behaves like a
    /// plain ISO/IEC 14443-4 card).
    MifarePlus,
    /// MIFARE DESFire (EV0/EV1/EV2/EV3): ISO/IEC 14443-4 card, SAK `0x20`,
    /// ATQA `0x0344`.
    MifareDesfire,
    /// A JavaCard / SmartMX-based card (e.g. a J2A040, or a JCOP-based
    /// transit or ID card) presenting as generic ISO/IEC 14443-4. SAK `0x20`
    /// with a UID length or ATQA that does not match the known DESFire
    /// signature ends up here rather than as [`Self::MifareDesfire`].
    JcopOrSmartMx,
    /// Speaks ISO/IEC 14443-4 (SAK bit `0x20` set) but does not match any
    /// more specific signature above. Still usable via APDUs / [`super::ndef`]
    /// through a `SELECT` + `READ`, just not identified more precisely.
    Iso14443_4Generic,
    /// The ATQA/SAK combination is not one this module recognises.
    Unknown,
}

impl CardKind {
    /// A short, human-readable name for logging and displays.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::MifareClassicMini => "MIFARE Classic Mini",
            Self::MifareClassic1k => "MIFARE Classic 1K",
            Self::MifareClassic4k => "MIFARE Classic 4K",
            Self::MifareUltralight => "MIFARE Ultralight",
            Self::MifareUltralightC => "MIFARE Ultralight C",
            Self::Ntag2xx => "NTAG 2xx",
            Self::MifarePlus => "MIFARE Plus (SL1/SL2)",
            Self::MifareDesfire => "MIFARE DESFire",
            Self::JcopOrSmartMx => "JCOP / SmartMX",
            Self::Iso14443_4Generic => "ISO/IEC 14443-4 card",
            Self::Unknown => "Unknown",
        }
    }
}

/// Which follow-up module (if any) can extract more from this card.
///
/// This is deliberately coarser than [`CardKind`]: several kinds share a
/// follow-up because the next protocol step is the same regardless of the
/// exact chip (e.g. Ultralight and NTAG are both read with page reads).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum FollowUp {
    /// Run [`super::ntag`]: `GET_VERSION` first to disambiguate the exact
    /// chip, then page reads.
    NtagUltralight,
    /// Run [`super::mifare`]: try the well-known default keys and dump
    /// whatever sectors they unlock.
    MifareClassic,
    /// Speak the DESFire application layer (`ISOSelectFile`,
    /// `GetApplicationIDs`, ...). Not yet implemented as a module in this
    /// crate; recorded here so callers know it's the right next step.
    Desfire,
    /// Generic ISO/IEC 14443-4 / ISO 7816-4 APDU exchange (JCOP, MIFARE Plus
    /// SL3, and anything else that only identifies as "ISO 14443-4 card").
    /// Not yet implemented as a module in this crate.
    Iso7816,
    /// Nothing in this crate knows how to go further with this card.
    None,
}

/// The result of classifying a card's anticollision response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Fingerprint {
    /// The identified (or best-guess) chip family.
    pub kind: CardKind,
    /// Whether the card set the ISO/IEC 14443-4 bit (SAK `0x20`) and so will
    /// answer `RATS`/PPS and speak T=CL framed APDUs.
    pub iso14443_4: bool,
    /// Which module, if any, is worth running next to learn more.
    pub follow_up: FollowUp,
}

/// Classify a card from its ISO/IEC 14443-3 Type A anticollision result.
///
/// `atqa` is `SENS_RES` as the two bytes arrive from the reader (most
/// significant byte first, i.e. `0x0004` for a classic 1K, matching how
/// [`pn532-async`](https://crates.io/crates/pn532-async)'s `Target::atqa`
/// reports it). `sak` is the final `SEL_RES` byte — the one returned after
/// the last cascade level, with the "UID not complete" bit (`0x04`) already
/// clear. `uid_len` is the number of bytes in the NFCID1 (4, 7 or 10).
///
/// This follows the AN10833 "MIFARE type identification procedure" decision
/// tree: SAK is checked first since it carries the most specific
/// information, then ATQA and UID length are used to resolve the cases
/// AN10833 flags as ambiguous. Two cases the note calls out explicitly stay
/// ambiguous even after that:
///
/// - SAK `0x00` (a plain ISO/IEC 14443-3 memory card, no part-4 support) with
///   ATQA `0x0044` covers MIFARE Ultralight, Ultralight C *and* every NTAG21x/
///   22x tag: all three answer anticollision identically. This function
///   returns [`CardKind::MifareUltralight`] with [`FollowUp::NtagUltralight`]
///   and it is genuinely necessary to send `GET_VERSION` (NXP AN10833 §3.8,
///   or the NTAG/UL datasheets) to tell them apart.
/// - SAK `0x20` alone says "ISO/IEC 14443-4", not which such card. ATQA
///   `0x0344` is DESFire's well-known signature and is special-cased;
///   anything else with that bit lands on [`CardKind::JcopOrSmartMx`] with
///   [`FollowUp::Iso7816`], since a JavaCard applet can set its ATQA/SAK to
///   almost anything.
#[must_use]
pub fn identify(atqa: u16, sak: u8, uid_len: usize) -> Fingerprint {
    // Bit 0x04 ("UID not complete") should already be resolved away by the
    // time a reader hands us a final SAK; mask it off defensively so a
    // reader that forwards it unfiltered does not throw off the match below.
    let sak = sak & !0x04;

    let iso14443_4 = sak & 0x20 != 0;

    let (kind, follow_up) = match sak {
        // --- MIFARE Classic family (AN10833 table 4) ---------------------
        0x09 => (CardKind::MifareClassicMini, FollowUp::MifareClassic),
        0x08 => (CardKind::MifareClassic1k, FollowUp::MifareClassic),
        0x18 => (CardKind::MifareClassic4k, FollowUp::MifareClassic),
        // SAK 0x28: MIFARE Classic 1K compatible (emulated on a JCOP/SmartMX
        // secure element, e.g. some transit cards). Still speaks Classic
        // commands, so route it the same way as a genuine 1K.
        0x28 => (CardKind::MifareClassic1k, FollowUp::MifareClassic),
        // SAK 0x38: MIFARE Classic 4K compatible, same reasoning as 0x28.
        0x38 => (CardKind::MifareClassic4k, FollowUp::MifareClassic),

        // --- MIFARE Plus, security levels 1 and 2 -------------------------
        // SL3 sets the ISO14443-4 bit and is handled by the iso14443_4 arm
        // below instead, since at that point it behaves like a generic
        // ISO/IEC 14443-4 card and no longer needs Classic-style access.
        0x10 | 0x11 => (CardKind::MifarePlus, FollowUp::MifareClassic),

        // --- Plain ISO/IEC 14443-3 memory cards ---------------------------
        0x00 if atqa == 0x0044 => {
            // Ultralight / Ultralight C / NTAG2xx: genuinely ambiguous from
            // anticollision alone, see the function-level doc comment.
            (CardKind::MifareUltralight, FollowUp::NtagUltralight)
        }
        0x00 if uid_len == 7 => {
            // No ATQA match but still a 7-byte-UID ISO14443-3-only card:
            // most likely a less common Ultralight/NTAG variant or a
            // compatible third-party tag. Same follow-up applies.
            (CardKind::MifareUltralight, FollowUp::NtagUltralight)
        }

        // --- ISO/IEC 14443-4 family (SAK bit 0x20 set) --------------------
        sak if sak & 0x20 != 0 => {
            if atqa == 0x0344 {
                // AN10833's documented DESFire signature.
                (CardKind::MifareDesfire, FollowUp::Desfire)
            } else {
                // Generic part-4 card: MIFARE Plus SL3, a JCOP applet, or
                // any other JavaCard/SmartMX card that picked its own
                // ATQA/SAK. Not enough information to say more without
                // talking ISO 7816 to it.
                (CardKind::JcopOrSmartMx, FollowUp::Iso7816)
            }
        }

        // Bit 0x20 clear and nothing above matched: still worth reporting
        // whether it at least claims part-3 compliance (bit 0x08), but there
        // is nothing more specific this module can say.
        _ => (CardKind::Unknown, FollowUp::None),
    };

    Fingerprint {
        kind,
        iso14443_4,
        follow_up,
    }
}

#[cfg(test)]
mod tests {
    use super::{CardKind, FollowUp, identify};

    #[test]
    fn classic_1k() {
        let fp = identify(0x0004, 0x08, 4);
        assert_eq!(fp.kind, CardKind::MifareClassic1k);
        assert_eq!(fp.follow_up, FollowUp::MifareClassic);
        assert!(!fp.iso14443_4);
    }

    #[test]
    fn classic_4k() {
        let fp = identify(0x0002, 0x18, 4);
        assert_eq!(fp.kind, CardKind::MifareClassic4k);
        assert_eq!(fp.follow_up, FollowUp::MifareClassic);
        assert!(!fp.iso14443_4);
    }

    #[test]
    fn classic_mini() {
        let fp = identify(0x0004, 0x09, 4);
        assert_eq!(fp.kind, CardKind::MifareClassicMini);
        assert!(!fp.iso14443_4);
    }

    #[test]
    fn ultralight_or_ntag_is_ambiguous_but_flagged() {
        let fp = identify(0x0044, 0x00, 7);
        assert_eq!(fp.kind, CardKind::MifareUltralight);
        assert_eq!(fp.follow_up, FollowUp::NtagUltralight);
        assert!(!fp.iso14443_4);
    }

    #[test]
    fn desfire_signature() {
        let fp = identify(0x0344, 0x20, 7);
        assert_eq!(fp.kind, CardKind::MifareDesfire);
        assert_eq!(fp.follow_up, FollowUp::Desfire);
        assert!(fp.iso14443_4);
    }

    #[test]
    fn generic_iso14443_4_card() {
        let fp = identify(0x0004, 0x20, 4);
        assert_eq!(fp.kind, CardKind::JcopOrSmartMx);
        assert_eq!(fp.follow_up, FollowUp::Iso7816);
        assert!(fp.iso14443_4);
    }

    #[test]
    fn mifare_plus_sl1_sl2() {
        let fp = identify(0x0004, 0x10, 4);
        assert_eq!(fp.kind, CardKind::MifarePlus);
        assert!(!fp.iso14443_4);
    }

    #[test]
    fn unrecognised_sak_is_unknown() {
        let fp = identify(0x1234, 0x99, 4);
        assert_eq!(fp.kind, CardKind::Unknown);
        assert_eq!(fp.follow_up, FollowUp::None);
    }

    #[test]
    fn name_returns_nonempty_str() {
        assert_eq!(CardKind::MifareClassic1k.name(), "MIFARE Classic 1K");
        assert_eq!(CardKind::Unknown.name(), "Unknown");
    }
}
