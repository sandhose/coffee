//! The NFC reader's published record: one poll's result, the short memory of
//! recently-seen identifiers built on top of it, and the flat snapshot a
//! renderer copies whole.
//!
//! `firmware::nfc` is the *policy* — bringing the PN532 up, duty-cycling the
//! RF field, deciding when to poll, deciding what a fingerprint is worth
//! saying out loud. None of that lives here. What does is the *data* that
//! policy produces: [`Scan`] (what one poll found), [`Seen`] (one entry of the
//! recently-seen ring), [`State`] (the record the reader publishes, built by
//! folding scans into it), and the small vocabulary they are built from
//! ([`Family`], [`Health`], [`Id`]).
//!
//! # Why this moved here, and not somewhere else
//!
//! The same two reasons [`crate::brew::Brew`] and its [`crate::brew::Tracker`]
//! did:
//!
//! * **[`State::record`]'s ring behaviour is worth testing on its own** —
//!   move an already-known identifier to the front and bump its count, push a
//!   genuinely new one on and let the oldest fall off, keep [`State::last`]
//!   and [`State::scans`] moving on every fold regardless of which of those
//!   happened. Firmware's `[lib] test = false` means none of that could be
//!   host-tested from where it used to live; it is exercised in
//!   `#[cfg(test)]` below instead, the same way `Tracker::observe` is in
//!   `brew.rs`.
//! * **The renderer copies the whole thing.** `firmware::display`'s NFC
//!   screen takes a [`State`] by value on every render specifically so the
//!   display task never has to wait on the reader task — the same reason
//!   `Brew` is a flat `Copy` enum rather than something borrowed. A record
//!   built to be copied whole belongs beside the other one, not next to the
//!   driver that produces it.
//!
//! # The `Uptime` seam
//!
//! [`Scan::at`] and [`Seen::at`] are [`Uptime`], not `embassy_time::Instant`,
//! for the reason this crate is embassy-free at all (see [`crate::clock`]'s
//! module docs) and for the precedent [`crate::brew`] already set: firmware
//! converts at the boundary, once, where the poll is stamped, and every
//! comparison against those fields — the renderer's own "now" included — goes
//! through the same converter first.
//!
//! # What stayed behind
//!
//! `firmware::nfc::certain`, the judgement that decides whether a fingerprint
//! names one chip or a family of chips anticollision cannot tell apart, stays
//! in firmware. It needs `nfc_cards::fingerprint::CardKind`, a driver-crate
//! type this crate has no reason to know about, and — like
//! `SystemStatus::label` and `display::status::ota_state` — a judgement about
//! what a screen should *say* belongs beside the screen that says it, not in
//! the driver-agnostic record. [`Scan::certain`] is only the `bool` that
//! judgement produces.

use crate::clock::Uptime;

// -- what a scan is ----------------------------------------------------------

/// Which of the three card families answered the poll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Family {
    /// ISO/IEC 14443 Type A at 106 kbps: MIFARE, NTAG, DESFire, most access
    /// badges, every blank tag in a hobbyist's drawer.
    TypeA,
    /// FeliCa at 212 kbps: Japanese transit and payment, Octopus, some campus
    /// cards.
    Felica,
    /// ISO/IEC 14443 Type B at 106 kbps: several national ID cards, some
    /// transit, some banking.
    TypeB,
}

impl Family {
    /// A name for a badge.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::TypeA => "type A",
            Self::Felica => "FeliCa",
            Self::TypeB => "type B",
        }
    }

    /// What this family calls the bytes in [`Scan::id`].
    ///
    /// They are not the same kind of thing and the screen must not pretend
    /// they are: a Type A NFCID1 is a chip identifier (fixed, or randomised
    /// per activation on some cards), a FeliCa IDm is the manufacture ID, and
    /// a Type B PUPI is explicitly *pseudo*-unique — a card is free to hand
    /// out a different one every poll, which is exactly what makes it useless
    /// as a key and worth labelling honestly.
    #[must_use]
    pub const fn id_key(self) -> &'static str {
        match self {
            Self::TypeA => "UID",
            Self::Felica => "IDm",
            Self::TypeB => "PUPI",
        }
    }
}

/// How many bytes an identifier can hold inline.
///
/// Covers all three families: a triple-size NFCID1 (single (4), double (7) or
/// triple (10) size, per NXP's UM0701-02) is the longest at 10 bytes, a
/// FeliCa IDm is 8, a Type B PUPI is 4. Also `pn532_async::MAX_UID_LEN`'s
/// value — firmware asserts the two agree rather than let them drift apart
/// silently; see `firmware::nfc`.
pub const MAX_ID_LEN: usize = 10;

/// The identifying bytes a poll came back with, stored inline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Id {
    bytes: [u8; MAX_ID_LEN],
    len: u8,
}

impl Id {
    /// Copy up to [`MAX_ID_LEN`] bytes in, truncating anything longer — which
    /// no family can produce, and which is still not worth a panic here.
    #[must_use]
    pub fn new(bytes: &[u8]) -> Self {
        let len = bytes.len().min(MAX_ID_LEN);
        let mut id = Self {
            bytes: [0; MAX_ID_LEN],
            // Bounded by `MAX_ID_LEN` just above, so this cannot truncate.
            len: len as u8,
        };
        id.bytes[..len].copy_from_slice(&bytes[..len]);
        id
    }

    /// The significant bytes, most significant first — the order the card
    /// puts them on the air.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len)]
    }

    /// How many of them there are.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len as usize
    }

    /// Always `false` in practice; present so the type reads naturally beside
    /// [`len`](Self::len).
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// What one poll found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scan {
    /// Which family answered.
    pub family: Family,
    /// The card's identifying bytes; see [`Family::id_key`] for what they
    /// mean.
    pub id: Id,
    /// `SENS_RES`, the ATQA. Type A only — the other two families have no
    /// such field, and `None` says so rather than `0x0000`, which is a real
    /// value.
    pub atqa: Option<u16>,
    /// `SEL_RES`, the SAK. Type A only, as [`Scan::atqa`].
    pub sak: Option<u8>,
    /// A human name for what this looks like, or `None` when nothing here
    /// recognises it. **Inferred, never read off the card** — see
    /// [`Scan::certain`].
    pub label: Option<&'static str>,
    /// Whether [`Scan::label`] identifies one chip or a set of chips that
    /// answer anticollision identically. The wording judgement behind this
    /// bit lives in firmware (`firmware::nfc::certain`) — see this module's
    /// docs for why.
    pub certain: bool,
    /// When the poll came back.
    pub at: Uptime,
}

/// One entry of the recently-seen ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    /// Which family it answered as.
    pub family: Family,
    /// Its identifying bytes.
    pub id: Id,
    /// How many scans have reported this identifier since boot.
    ///
    /// A card left lying on the reader counts *once*: firmware's poll loop
    /// only reports an identifier that differs from the one it last reported,
    /// so this counts presentations rather than polls.
    pub count: u32,
    /// When it was last reported.
    pub at: Uptime,
}

/// How far the chip has got.
///
/// Three states rather than a `bool` because the first paint happens long
/// before the chip has answered anything, and "not answered yet" and
/// "answered with silence" are different facts on a screen that is up within
/// a second of power-on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Health {
    /// Bring-up has not finished. Normally over within a couple of hundred
    /// milliseconds.
    Starting,
    /// The chip answered `GetFirmwareVersion` and is being polled.
    Ready {
        /// Firmware major version, as reported.
        version: u8,
        /// Firmware minor revision.
        revision: u8,
    },
    /// The chip is not talking. Covers both "never did" and "stopped": the
    /// two are told apart by [`State::scans`], which is zero in the first
    /// case and not in the second, and by whether [`State::recent`] has
    /// anything in it. Nothing is being polled; firmware is waiting out its
    /// backoff.
    Absent,
}

/// How many identifiers the recently-seen ring remembers.
///
/// Four, because the ring is a memory aid for a person holding a handful of
/// cards ("did it see the other one?"), not a log. `/metrics` is where a
/// history would belong if one is ever wanted.
pub const RECENT: usize = 4;

/// Everything the reader knows, as one flat `Copy` record.
///
/// Small on purpose: the display copies the whole thing on every render
/// rather than borrowing it, which is what keeps the reader and the panel
/// from ever having to wait on each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    /// The chip's own state.
    pub health: Health,
    /// The most recent scan, kept after its hold expires — it is the record
    /// of what was last seen, not what is currently being shouted about.
    pub last: Option<Scan>,
    /// Whether [`State::last`] is still inside its hold window, i.e. whether
    /// the screen should lead with the card or with the waiting
    /// presentation.
    pub holding: bool,
    /// The last [`RECENT`] *distinct* identifiers, most recent first.
    pub recent: [Option<Seen>; RECENT],
    /// Cards presented since boot, counted the same way [`Seen::count`] is.
    pub scans: u32,
    /// Failed exchanges since boot, each of which cost a full re-bring-up.
    pub errors: u32,
}

impl State {
    /// The state before anything has happened: `Starting`, nothing seen,
    /// nothing failed. What firmware publishes before its first bring-up
    /// completes, and what a board where the reader task was never spawned
    /// reports forever.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            health: Health::Starting,
            last: None,
            holding: false,
            recent: [None; RECENT],
            scans: 0,
            errors: 0,
        }
    }

    /// Fold a fresh scan in: it becomes [`State::last`], and its identifier
    /// moves to the front of the ring, bumping the count if it was already
    /// there and pushing the oldest entry off the end if it was not.
    pub fn record(&mut self, scan: Scan) {
        self.scans = self.scans.saturating_add(1);
        self.last = Some(scan);
        self.holding = true;

        let previous = self.recent.iter().enumerate().find_map(|(index, entry)| {
            entry
                .filter(|seen| seen.family == scan.family && seen.id == scan.id)
                .map(|seen| (index, seen))
        });

        let entry = match previous {
            // Already known: keep its count and move it to the front.
            Some((index, mut seen)) => {
                seen.count = seen.count.saturating_add(1);
                seen.at = scan.at;
                self.recent.copy_within(..index, 1);
                seen
            }
            // New: everything shifts down one and the last falls off.
            None => {
                self.recent.rotate_right(1);
                Seen {
                    family: scan.family,
                    id: scan.id,
                    count: 1,
                    at: scan.at,
                }
            }
        };
        self.recent[0] = Some(entry);
    }
}

/// The same value [`State::new`] returns, for callers who reach for the
/// trait.
///
/// There is nothing to choose between them: "nothing has happened yet" is
/// both the natural default and the state this module genuinely starts in.
impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal, distinguishable scan: one identifying byte and a stamp,
    /// everything else fixed so the tests below read as ring behaviour rather
    /// than field bookkeeping.
    fn scan(id_byte: u8, at_secs: u64) -> Scan {
        Scan {
            family: Family::TypeA,
            id: Id::new(&[id_byte]),
            atqa: None,
            sak: None,
            label: None,
            certain: true,
            at: Uptime::from_secs(at_secs),
        }
    }

    /// A fresh `State` records the scan as `last`, counts it, arms the hold,
    /// and files it as the ring's only entry.
    #[test]
    fn a_first_scan_becomes_last_and_the_only_recent_entry() {
        let mut state = State::new();
        state.record(scan(1, 10));

        assert_eq!(state.scans, 1);
        assert!(state.holding);
        assert_eq!(state.last, Some(scan(1, 10)));

        assert_eq!(
            state.recent[0],
            Some(Seen {
                family: Family::TypeA,
                id: Id::new(&[1]),
                count: 1,
                at: Uptime::from_secs(10),
            })
        );
        assert!(state.recent[1..].iter().all(Option::is_none));
    }

    /// Two distinct identifiers land most-recent-first, each with count 1.
    #[test]
    fn distinct_scans_stack_up_most_recent_first() {
        let mut state = State::new();
        state.record(scan(1, 1));
        state.record(scan(2, 2));

        assert_eq!(state.recent[0].unwrap().id, Id::new(&[2]));
        assert_eq!(state.recent[1].unwrap().id, Id::new(&[1]));
        assert_eq!(state.recent[0].unwrap().count, 1);
        assert_eq!(state.recent[1].unwrap().count, 1);
        assert_eq!(state.scans, 2);
    }

    /// A repeat of an identifier already in the ring moves it to the front,
    /// bumps its count, and refreshes its timestamp — without duplicating it
    /// or disturbing the other entries' relative order.
    #[test]
    fn a_repeat_scan_moves_to_front_and_bumps_the_count() {
        let mut state = State::new();
        state.record(scan(1, 1));
        state.record(scan(2, 2));
        state.record(scan(3, 3));
        state.record(scan(1, 4));

        assert_eq!(state.scans, 4);
        assert_eq!(
            state.recent[0],
            Some(Seen {
                family: Family::TypeA,
                id: Id::new(&[1]),
                count: 2,
                at: Uptime::from_secs(4),
            })
        );
        // The untouched entries kept their relative order, just shifted down.
        assert_eq!(state.recent[1].unwrap().id, Id::new(&[3]));
        assert_eq!(state.recent[2].unwrap().id, Id::new(&[2]));
        // No entry was duplicated: exactly three distinct identifiers.
        assert_eq!(
            state.recent.iter().filter(|entry| entry.is_some()).count(),
            3
        );
    }

    /// Once the ring is at capacity, a genuinely new identifier pushes the
    /// oldest one off the end rather than growing the ring.
    #[test]
    fn the_oldest_falls_off_once_the_ring_is_full() {
        let mut state = State::new();
        for id_byte in 1..=RECENT as u8 {
            state.record(scan(id_byte, u64::from(id_byte)));
        }
        // Full ring, most-recent-first: RECENT, RECENT-1, ..., 1.
        for (index, entry) in state.recent.iter().enumerate() {
            assert_eq!(entry.unwrap().id, Id::new(&[RECENT as u8 - index as u8]));
        }

        // A fifth, distinct identifier: id 1 (the oldest) falls off, and
        // everything else is still there, shifted down by one.
        state.record(scan(RECENT as u8 + 1, 100));
        assert_eq!(state.recent[0].unwrap().id, Id::new(&[RECENT as u8 + 1]));
        assert!(
            state
                .recent
                .iter()
                .all(|entry| entry.unwrap().id != Id::new(&[1]))
        );
        for (index, entry) in state.recent.iter().enumerate().skip(1) {
            assert_eq!(
                entry.unwrap().id,
                Id::new(&[RECENT as u8 + 1 - index as u8])
            );
        }
    }

    /// A card left sitting on the reader — the same identifier recorded
    /// again and again — still bumps `scans` and the entry's count every
    /// time, even though the ring itself does not grow.
    #[test]
    fn a_held_card_keeps_counting_without_growing_the_ring() {
        let mut state = State::new();
        for secs in 1..=5u64 {
            state.record(scan(1, secs));
        }

        assert_eq!(state.scans, 5);
        assert_eq!(state.recent[0].unwrap().count, 5);
        assert_eq!(state.recent[0].unwrap().at, Uptime::from_secs(5));
        assert!(state.recent[1..].iter().all(Option::is_none));
    }

    /// `holding` goes true the moment anything is recorded, and `last`
    /// always reflects the most recent call regardless of ring position.
    #[test]
    fn last_and_holding_track_the_most_recent_call() {
        let mut state = State::new();
        assert!(!state.holding);

        state.record(scan(1, 1));
        assert!(state.holding);
        assert_eq!(state.last.unwrap().id, Id::new(&[1]));

        state.record(scan(2, 2));
        assert_eq!(state.last.unwrap().id, Id::new(&[2]));
    }

    /// A fresh state and the `Default` impl agree, and both start with an
    /// empty ring and nothing recorded.
    #[test]
    fn a_fresh_state_is_empty() {
        let state = State::new();
        assert_eq!(state, State::default());
        assert_eq!(state.scans, 0);
        assert_eq!(state.errors, 0);
        assert!(!state.holding);
        assert!(state.last.is_none());
        assert!(state.recent.iter().all(Option::is_none));
    }

    /// `Id` truncates rather than panics on an oversized input, and reports
    /// its own length honestly.
    #[test]
    fn id_truncates_to_max_len_and_reports_its_length() {
        let long = [0xAAu8; MAX_ID_LEN + 5];
        let id = Id::new(&long);
        assert_eq!(id.len(), MAX_ID_LEN);
        assert_eq!(id.as_bytes(), &long[..MAX_ID_LEN]);

        let empty = Id::new(&[]);
        assert!(empty.is_empty());
        assert_eq!(empty.len(), 0);
    }
}
