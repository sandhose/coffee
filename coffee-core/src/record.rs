//! The on-flash record codec: a fixed prefix plus length-prefixed optional
//! sections.
//!
//! # Wire format
//!
//! ```text
//! prefix (12 B, every record, every ring):
//!   version  u8
//!   flags    u8    bit 0 TIME_VALID  bit 1 BOOT  bit 2 EPOCH_BREAK
//!                  bit 3 APPROX      bit 4 ANCHOR    bit 5 PARTIAL
//!   boot_id  u16   truncated persistent boot counter
//!   time     u32   unix_minute if TIME_VALID, else uptime_minutes
//!   total    u32   machine total counter, absolute, always
//!
//! sections (tag u8, len u8, payload):
//!   0x01 product deltas    [(code u8, delta u8)]  only products that moved
//!   0x02 absolute counters [(code u8, count u32)]
//!   0x03 care counters     [6 × u16]
//!   0x04 machine serial    u16
//!   0x05 reset reason      u8
//!   0x06 anchor            u32 unix_minute matching the prefix's uptime
//!   0x07 brew detail       volume_ml u16 (0xFFFF unknown), strength u8 (0xFF),
//!                          the latter summed across the brew's shots
//!   0x08 brew timing       end_second u8 (0..=59), duration_secs u16 (0xFFFF
//!                          unknown): the brew completed at second `end_second`
//!                          of the prefix's minute, in the prefix's clock, and
//!                          started `duration_secs` before that
//!   0x09 brew recipe       strength_byte u8 (0xFF not applicable), target_ml
//!                          u16 (0xFFFF unknown), second_byte u8 (0xFF not
//!                          applicable, absent in older records): PROGRESS
//!                          byte 3 undecoded, the first target volume the brew
//!                          showed, and the first PROGRESS byte 4
//! ```
//!
//! Everything is little-endian and decoded with `from_le_bytes` on slices: the
//! `u32`s do not sit at aligned offsets in the framed item, so a pointer cast
//! would be unsound on the target.
//!
//! # Compatibility contract
//!
//! Retention is 15 months, so "unknown version → discard" would blank a year of
//! display history on the first format tweak. Instead:
//!
//! 1. The 12-byte prefix layout is frozen, for every version that will ever
//!    exist. A decoder that recognises nothing else can still date a record and
//!    read its absolute total — which, since the totals are absolute, is enough
//!    to reconstruct every interval.
//! 2. The `(tag, len)` section grammar is frozen, so unknown sections are
//!    skipped by length rather than making the rest unreadable.
//! 3. Section tags are append-only and never redefined. A future version adds
//!    tags; it does not change what `0x03` means. This is what lets a decoder
//!    read known sections out of a record whose version it has never heard of —
//!    check [`RecordView::is_known_version`] if that matters to the caller.
//!
//! # Version history
//!
//! * **1** — sections `0x01`..=`0x06`.
//! * **2** — adds `0x07` (brew detail: volume and strength on an event record).
//!   Version 1 records decode unchanged under this build: the new data lives in
//!   a new *optional* section, so a v1 event simply has no volume, which is the
//!   same answer as a v2 event whose volume was never observable. Under rule 3
//!   above, bumping [`VERSION`] is a statement about what this build *writes*,
//!   not a filter on what it reads.
//! * **3** — adds `0x08` (brew timing: the completion second and the duration of
//!   a live-observed brew, on an event record). Before it, an event record was
//!   dated to the minute and carried no duration. Version 1 and 2 records decode
//!   unchanged and have no timing, which is also the answer for a version 3
//!   event nothing watched (a synthetic or care event). See [`BrewTiming`] for
//!   what the seconds mean on a record stamped with uptime.
//! * **4** — adds `0x09` (brew recipe, see [`RecipeDetail`]) and the flag
//!   [`Flags::PARTIAL`]. Earlier records have no recipe, and never set the flag
//!   whatever the start of the brew looked like.
//!
//! # Robustness
//!
//! [`RecordView::decode`] validates the whole section chain before returning,
//! so iteration cannot fail halfway and no accessor can panic on a truncated or
//! corrupt record. Replay feeds this arbitrary bytes: a half-erased flash page
//! can hand back CRC-valid items from a previous ring cycle, and a decoder that
//! panics there takes the whole device down.

use core::num::NonZeroU8;

use crate::clock::Uptime;

/// Version written by this implementation. See the module's version history.
pub const VERSION: u8 = 4;

/// Length of the fixed prefix every record starts with.
pub const PREFIX_LEN: usize = 12;

/// Bytes of overhead per section: the tag and the length byte.
pub const SECTION_HEADER_LEN: usize = 2;

/// Number of care (maintenance) counters the machine reports, hence the width
/// of the care section. Matches `jura_protocol::stats::MAINTENANCE_KINDS`.
pub const CARE_KINDS: usize = 6;

/// Product slots a record can carry: the stats blob has 64 blocks and block 0
/// is the machine total (which lives in the prefix), leaving 63.
///
/// The EF562 only sets ~20 of them, but that is an observation, not a bound —
/// buffers are sized for all 63.
pub const MAX_PRODUCTS: usize = 63;

/// Block 0 of the stats blob: the machine's own total counter. It is carried in
/// the prefix, so it is not a legal entry code in any section.
pub const TOTAL_CODE: u8 = 0x00;

/// First product code reserved for care events.
///
/// EF562 product codes top out at 0x3F, so the top half of the code space is
/// free. Reserving it means descale/clean entries join the event ticker without
/// a format change.
///
/// # The mapping
///
/// A care event's entry code is `CARE_CODE_BASE + kind`, where `kind` indexes
/// `jura_protocol::stats::MAINTENANCE_KINDS` — the same order the `0x03` care
/// section and [`crate::history::Summary::cups_since_care`] use, so there is one
/// numbering for maintenance in this crate and not two:
///
/// | code | kind               |
/// |------|--------------------|
/// | 0x80 | `cleaning`         |
/// | 0x81 | `filter_change`    |
/// | 0x82 | `descaling`        |
/// | 0x83 | `cappuccino_rinse` |
/// | 0x84 | `coffee_rinse`     |
/// | 0x85 | `cappuccino_clean` |
///
/// All six are reserved and decodable whatever the producer chooses to write
/// (see [`crate::history::CARE_KIND_IS_EVENT`] for which of them this build
/// actually emits): the code space is a wire contract, the emission policy is
/// not. `0x86`..=`0xFF` stay reserved for whatever a later machine reports.
///
/// Use [`care_code`] and [`care_kind`] rather than the arithmetic.
pub const CARE_CODE_BASE: u8 = 0x80;

/// Whether a code is in the reserved care-event range.
///
/// Only event records may use it; a care code in an hourly or baseline record
/// means the caller mixed up two code spaces, and is refused at encode time.
pub const fn is_care_code(code: u8) -> bool {
    code >= CARE_CODE_BASE
}

/// The event code for a maintenance kind (see [`CARE_CODE_BASE`]), or `None`
/// for an index no maintenance kind has.
pub const fn care_code(kind: usize) -> Option<u8> {
    if kind >= CARE_KINDS {
        return None;
    }
    Some(CARE_CODE_BASE + kind as u8)
}

/// The maintenance kind a care code names, or `None` for a product code or a
/// reserved code beyond the six kinds.
pub const fn care_kind(code: u8) -> Option<usize> {
    if !is_care_code(code) {
        return None;
    }
    let kind = (code - CARE_CODE_BASE) as usize;
    if kind >= CARE_KINDS {
        return None;
    }
    Some(kind)
}

/// Bytes per absolute-counter entry: code + `u32`.
pub const COUNTER_ENTRY_LEN: usize = 5;
/// Bytes per product-delta entry: code + `u8` delta.
pub const DELTA_ENTRY_LEN: usize = 2;

/// Absolute-counter entries that fit in one section: the length byte caps a
/// payload at 255, and 51 × 5 = 255 exactly.
///
/// One `u8`-length section cannot hold 63 products (63 × 5 = 315 > 255), so the
/// counters section may repeat, and a decoder concatenates the entries of every
/// `0x02` section it sees — see [`RecordView::absolute_counters`].
pub const COUNTERS_PER_SECTION: usize = 255 / COUNTER_ENTRY_LEN;

/// Number of counter sections needed for `n` entries.
const fn counter_sections(n: usize) -> usize {
    n.div_ceil(COUNTERS_PER_SECTION)
}

/// Worst-case encoded length of an hourly-delta record: all 63 products moved.
pub const HOURLY_MAX_LEN: usize = PREFIX_LEN + SECTION_HEADER_LEN + MAX_PRODUCTS * DELTA_ENTRY_LEN;

/// Worst-case encoded length of a baseline record: 63 absolute counters plus
/// every optional section at once.
///
/// This is the number the `#[repr(align(4))]` record buffers are sized from.
pub const BASELINE_MAX_LEN: usize = PREFIX_LEN
    + counter_sections(MAX_PRODUCTS) * SECTION_HEADER_LEN
    + MAX_PRODUCTS * COUNTER_ENTRY_LEN
    + SECTION_HEADER_LEN
    + CARE_KINDS * 2
    + SECTION_HEADER_LEN
    + 2
    + SECTION_HEADER_LEN
    + 1
    + SECTION_HEADER_LEN
    + 4;

/// Bytes of a brew-detail payload: `volume_ml` u16 then `strength` u8.
pub const BREW_DETAIL_LEN: usize = 3;

/// Sentinel for a brew whose volume was not observable — the status-bit
/// fallback's completion, or a synthetic event reconciled out of a counter.
///
/// A sentinel rather than an absent section because the two fields are one
/// section: a brew can have a known volume and an unknown strength (hot water),
/// and the format would otherwise need a section per field to say so.
pub const VOLUME_UNKNOWN: u16 = 0xFFFF;

/// Sentinel for an unknown strength, in the same section. `0xFF` is what the
/// machine itself sends for "not applicable" on the PROGRESS characteristic, so
/// the record stores the wire's own value for it.
pub const STRENGTH_UNKNOWN: u8 = 0xFF;

/// Bytes of a brew-timing payload: `end_second` u8 then `duration_secs` u16.
pub const BREW_TIMING_LEN: usize = 3;

/// Sentinel for a brew whose duration was not observed, in the brew-timing
/// section.
pub const DURATION_UNKNOWN: u16 = 0xFFFF;

/// Bytes of a brew-recipe payload: `strength_byte` u8 then `target_ml` u16.
/// and `second_byte` u8. Version 4 records also exist without the last byte.
pub const BREW_RECIPE_LEN: usize = 4;

/// Worst-case encoded length of an event record: the delta entry plus the brew
/// detail, timing and recipe a live brew carries.
pub const EVENT_MAX_LEN: usize = PREFIX_LEN
    + SECTION_HEADER_LEN
    + DELTA_ENTRY_LEN
    + SECTION_HEADER_LEN
    + BREW_DETAIL_LEN
    + SECTION_HEADER_LEN
    + BREW_TIMING_LEN
    + SECTION_HEADER_LEN
    + BREW_RECIPE_LEN;

/// Worst-case encoded length of any record this crate writes.
pub const MAX_LEN: usize = BASELINE_MAX_LEN;

/// Section tags. Append-only: a tag's meaning never changes (see the module
/// compatibility contract).
pub mod tag {
    /// `[(code u8, delta u8)]` — only the products that moved.
    pub const PRODUCT_DELTAS: u8 = 0x01;
    /// `[(code u8, count u32)]` — absolute lifetime counters. May repeat.
    pub const ABSOLUTE_COUNTERS: u8 = 0x02;
    /// `[6 × u16]` — maintenance counters, in wire order.
    pub const CARE_COUNTERS: u8 = 0x03;
    /// `u16` — machine serial, for forensics across machine swaps.
    pub const MACHINE_SERIAL: u8 = 0x04;
    /// `u8` — reset reason, on BOOT records.
    pub const RESET_REASON: u8 = 0x05;
    /// `u32` — unix minute matching the prefix's uptime stamp.
    pub const ANCHOR: u8 = 0x06;
    /// `volume_ml u16, strength u8` — what a live-observed brew measured, on an
    /// event record (the strength summed across its shots, see
    /// [`super::Event::strength`]). Version 2; see [`super::BREW_DETAIL_LEN`].
    pub const BREW_DETAIL: u8 = 0x07;
    /// `end_second u8, duration_secs u16` — when a live-observed brew completed
    /// within the prefix's minute, and how long it ran. Version 3; see
    /// [`super::BrewTiming`].
    pub const BREW_TIMING: u8 = 0x08;
    /// `strength_byte u8, target_ml u16, second_byte u8` — what the machine reported about a
    /// live-observed brew's recipe, undecoded. Version 4; see
    /// [`super::RecipeDetail`].
    pub const BREW_RECIPE: u8 = 0x09;
}

/// Prefix flag bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PartialOrd, Ord)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Flags(pub u8);

impl Flags {
    /// No flags.
    pub const NONE: Self = Self(0);
    /// The prefix's `time` is a unix minute; otherwise it is uptime minutes and
    /// the record needs an [`tag::ANCHOR`] from the same boot to be datable.
    pub const TIME_VALID: Self = Self(1 << 0);
    /// Written at boot.
    pub const BOOT: Self = Self(1 << 1);
    /// The machine's counters discontinued here (swap, factory reset): totals
    /// before and after this record are not comparable.
    pub const EPOCH_BREAK: Self = Self(1 << 2);
    /// The timestamp is fuzzy — a catch-up entry covering a widened interval.
    /// Renderers show "~14:32", not a falsely precise time.
    pub const APPROX: Self = Self(1 << 3);
    /// Carries an [`tag::ANCHOR`] section mapping this boot's uptime to unix
    /// time, which retroactively dates the boot's unsynced records.
    pub const ANCHOR: Self = Self(1 << 4);
    /// On an event record: the brew was already pouring when it was first seen,
    /// so its duration is a lower bound, and its first target may postdate a
    /// turn of the volume knob.
    pub const PARTIAL: Self = Self(1 << 5);

    /// Raw bits.
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Whether every bit of `other` is set.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Set every bit of `other`.
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// The timestamp in a record prefix, and what it means.
///
/// Records written before the first SNTP sync are kept, not dropped — a week of
/// Wi-Fi downtime must not mean a blank heatmap — so the stamp is either real
/// wall-clock time or a `(boot_id, uptime)` pair waiting for an anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Stamp {
    /// Minutes since the unix epoch. Good to 2106.
    Unix(u32),
    /// Minutes since boot. Datable only via an [`tag::ANCHOR`] record from the
    /// same `boot_id`; unresolvable if that boot never got one.
    Uptime(u32),
}

impl Stamp {
    /// The stamp of a clock-less record, from an uptime.
    pub const fn from_uptime(uptime: Uptime) -> Self {
        Self::Uptime(uptime.as_minutes_u32())
    }

    /// The raw `time` field.
    pub const fn raw(self) -> u32 {
        match self {
            Self::Unix(v) | Self::Uptime(v) => v,
        }
    }

    /// Whether this stamp sets [`Flags::TIME_VALID`].
    pub const fn is_unix(self) -> bool {
        matches!(self, Self::Unix(_))
    }
}

/// One product's movement over the record's interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ProductDelta {
    /// Product code (block index in the stats blob), or a care code in an event
    /// record — see [`is_care_code`].
    pub code: u8,
    /// Brews in the interval, saturating at 255.
    pub delta: u8,
}

impl ProductDelta {
    /// A delta entry.
    pub const fn new(code: u8, delta: u8) -> Self {
        Self { code, delta }
    }
}

/// One product's absolute lifetime counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ProductCount {
    /// Product code (block index in the stats blob).
    pub code: u8,
    /// Lifetime count as reported by the machine (a `u24` on the wire).
    pub count: u32,
}

impl ProductCount {
    /// A counter entry.
    pub const fn new(code: u8, count: u32) -> Self {
        Self { code, count }
    }
}

/// Which ring a record belongs in. The ring, not the record, is what tells an
/// hourly-delta record from an event record on the way back in — their byte
/// shapes are identical.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Ring {
    /// Hourly delta records; [`crate::layout::region`] holds ~15 months.
    Hourly,
    /// Full absolute baselines: daily, boot, epoch break, anchor. ~1–2.5 years.
    Baseline,
    /// Per-brew ticker entries.
    Events,
}

impl Ring {
    /// Every ring, in the order [`Ring::index`] numbers them.
    ///
    /// The order is a wire contract in two places: it is the `ring` label order
    /// of `jura_stats_pushes_total`, and the ring id in each on-flash identity
    /// sector ([`crate::layout::identity`]). Append only.
    pub const ALL: [Self; 3] = [Self::Hourly, Self::Baseline, Self::Events];

    /// Prometheus `ring` label value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hourly => "hourly",
            Self::Baseline => "baseline",
            Self::Events => "events",
        }
    }

    /// Position in [`Ring::ALL`], i.e. the index of this ring's per-ring
    /// counters.
    pub const fn index(self) -> usize {
        match self {
            Self::Hourly => 0,
            Self::Baseline => 1,
            Self::Events => 2,
        }
    }
}

/// Why a record could not be encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum EncodeError {
    /// The caller's buffer is too small; `needed` is the length reached so far,
    /// which is a lower bound on the full record.
    BufferTooSmall {
        /// Bytes needed to get this far.
        needed: usize,
        /// Bytes available.
        got: usize,
    },
    /// More entries than a record can carry (see [`MAX_PRODUCTS`]).
    TooManyEntries {
        /// Entries offered.
        got: usize,
        /// Entries allowed.
        max: usize,
    },
    /// A section payload exceeded the `u8` length field. Only reachable by
    /// bypassing the typed record builders.
    SectionTooLong {
        /// The section's tag.
        tag: u8,
        /// The payload length attempted.
        len: usize,
    },
    /// A care code (≥ [`CARE_CODE_BASE`]) in a record that is not an event.
    ReservedProductCode {
        /// The offending code.
        code: u8,
    },
    /// An entry for block 0, whose value belongs in the prefix's `total`.
    /// Usually means the caller forgot to skip the total block while iterating
    /// the machine's counters.
    TotalCodeNotAnEntry,
}

/// Why a record could not be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum DecodeError {
    /// Fewer bytes than the fixed prefix.
    TooShort {
        /// Bytes available.
        len: usize,
    },
    /// A section header or payload runs past the end of the record.
    TruncatedSection {
        /// Offset of the offending section header within the record.
        at: usize,
    },
}

/// Writes bytes into a caller-provided buffer, counting as it goes.
struct Writer<'a> {
    buf: &'a mut [u8],
    used: usize,
}

impl<'a> Writer<'a> {
    const fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, used: 0 }
    }

    fn bytes(&mut self, src: &[u8]) -> Result<(), EncodeError> {
        let end = self.used + src.len();
        let got = self.buf.len();
        let dst = self
            .buf
            .get_mut(self.used..end)
            .ok_or(EncodeError::BufferTooSmall { needed: end, got })?;
        dst.copy_from_slice(src);
        self.used = end;
        Ok(())
    }

    fn u8(&mut self, v: u8) -> Result<(), EncodeError> {
        self.bytes(&[v])
    }

    fn u16(&mut self, v: u16) -> Result<(), EncodeError> {
        self.bytes(&v.to_le_bytes())
    }

    fn u32(&mut self, v: u32) -> Result<(), EncodeError> {
        self.bytes(&v.to_le_bytes())
    }

    fn section(&mut self, tag: u8, payload_len: usize) -> Result<(), EncodeError> {
        if payload_len > u8::MAX as usize {
            return Err(EncodeError::SectionTooLong {
                tag,
                len: payload_len,
            });
        }
        self.bytes(&[tag, payload_len as u8])
    }
}

/// Reject entry codes that cannot legally appear in a section.
const fn check_code(code: u8, care_allowed: bool) -> Result<(), EncodeError> {
    if code == TOTAL_CODE {
        return Err(EncodeError::TotalCodeNotAnEntry);
    }
    if is_care_code(code) && !care_allowed {
        return Err(EncodeError::ReservedProductCode { code });
    }
    Ok(())
}

/// The fixed 12-byte prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Prefix {
    /// Format version (see the module compatibility contract).
    pub version: u8,
    /// Flag bits.
    pub flags: Flags,
    /// Truncated persistent boot counter; ties unsynced records to their
    /// [`tag::ANCHOR`].
    pub boot_id: u16,
    /// Unix minute or uptime minutes, per [`Flags::TIME_VALID`].
    pub time: u32,
    /// The machine's total counter, absolute in every record. This is what
    /// makes the store self-healing: any two surviving records reconstruct the
    /// interval between them, whatever happened to the records in between.
    pub total: u32,
}

impl Prefix {
    /// A prefix at the current [`VERSION`], with [`Flags::TIME_VALID`] derived
    /// from the stamp.
    pub const fn new(stamp: Stamp, boot_id: u16, total: u32) -> Self {
        Self {
            version: VERSION,
            flags: if stamp.is_unix() {
                Flags::TIME_VALID
            } else {
                Flags::NONE
            },
            boot_id,
            time: stamp.raw(),
            total,
        }
    }

    /// The timestamp and its interpretation.
    pub const fn stamp(&self) -> Stamp {
        if self.flags.contains(Flags::TIME_VALID) {
            Stamp::Unix(self.time)
        } else {
            Stamp::Uptime(self.time)
        }
    }

    /// Whether the stamp is wall-clock time.
    pub const fn time_valid(&self) -> bool {
        self.flags.contains(Flags::TIME_VALID)
    }

    fn write(&self, w: &mut Writer) -> Result<(), EncodeError> {
        w.u8(self.version)?;
        w.u8(self.flags.bits())?;
        w.u16(self.boot_id)?;
        w.u32(self.time)?;
        w.u32(self.total)
    }

    /// Decode the prefix out of the front of a record.
    ///
    /// Succeeds for any version: the prefix layout is frozen, so an unknown
    /// version is still datable.
    pub const fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        if bytes.len() < PREFIX_LEN {
            return Err(DecodeError::TooShort { len: bytes.len() });
        }
        Ok(Self {
            version: bytes[0],
            flags: Flags(bytes[1]),
            boot_id: u16::from_le_bytes([bytes[2], bytes[3]]),
            time: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            total: u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
        })
    }
}

/// An hourly-ring record: prefix plus the products that moved.
///
/// The delta section is written even when nothing moved, as an empty section.
/// That is the difference between "connected, nobody brewed" and "no
/// per-product information", which keeps quiet hours distinguishable from
/// outages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HourlyDelta<'a> {
    /// The record prefix.
    pub prefix: Prefix,
    /// Products that moved in the interval.
    pub deltas: &'a [ProductDelta],
}

impl<'a> HourlyDelta<'a> {
    /// An hourly record.
    pub const fn new(stamp: Stamp, boot_id: u16, total: u32, deltas: &'a [ProductDelta]) -> Self {
        Self {
            prefix: Prefix::new(stamp, boot_id, total),
            deltas,
        }
    }

    /// Mark the interval as wider than one hour, so renderers hedge the
    /// timestamp.
    pub const fn approx(mut self) -> Self {
        self.prefix.flags = self.prefix.flags.with(Flags::APPROX);
        self
    }

    /// Encode into `buf`, returning the used length.
    pub fn encode(&self, buf: &mut [u8]) -> Result<usize, EncodeError> {
        let mut w = Writer::new(buf);
        self.prefix.write(&mut w)?;
        write_deltas(&mut w, self.deltas, false)?;
        Ok(w.used)
    }
}

/// A baseline-ring record: prefix plus absolute counters and whatever context
/// applies.
///
/// Written at local midnight, on boot (rate-limited), and on epoch breaks. Also
/// the carrier for the anchor record — see [`Baseline::anchor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Baseline<'a> {
    /// The record prefix.
    pub prefix: Prefix,
    /// Absolute per-product counters, block 0 excluded (it is `prefix.total`).
    pub counters: &'a [ProductCount],
    /// Maintenance counters, if read.
    pub care: Option<[u16; CARE_KINDS]>,
    /// Machine serial, for telling one machine's history from another's.
    pub machine_serial: Option<u16>,
    /// Reset reason, on boot records.
    pub reset_reason: Option<u8>,
    /// Unix minute this boot's uptime stamps map to, on anchor records.
    pub anchor_unix_minute: Option<u32>,
}

impl<'a> Baseline<'a> {
    /// A baseline record carrying absolute counters.
    pub const fn new(stamp: Stamp, boot_id: u16, total: u32, counters: &'a [ProductCount]) -> Self {
        Self {
            prefix: Prefix::new(stamp, boot_id, total),
            counters,
            care: None,
            machine_serial: None,
            reset_reason: None,
            anchor_unix_minute: None,
        }
    }

    /// The anchor record: maps this boot's `(boot_id, uptime_minutes)` stamps to
    /// wall-clock time so the records written before the first sync can be dated
    /// retroactively.
    ///
    /// Carries no counters — it exists for its timestamps. `total` is still
    /// absolute, as in every record.
    pub const fn anchor(boot_id: u16, uptime_minutes: u32, total: u32, unix_minute: u32) -> Self {
        let mut this = Self::new(Stamp::Uptime(uptime_minutes), boot_id, total, &[]);
        this.prefix.flags = this.prefix.flags.with(Flags::ANCHOR);
        this.anchor_unix_minute = Some(unix_minute);
        this
    }

    /// Mark as a boot record and record why the chip restarted.
    pub const fn boot(mut self, reset_reason: u8) -> Self {
        self.prefix.flags = self.prefix.flags.with(Flags::BOOT);
        self.reset_reason = Some(reset_reason);
        self
    }

    /// Mark as an epoch break: the counters before and after are from different
    /// machines (or a factory reset) and must not be differenced.
    pub const fn epoch_break(mut self) -> Self {
        self.prefix.flags = self.prefix.flags.with(Flags::EPOCH_BREAK);
        self
    }

    /// Attach the maintenance counters.
    pub const fn with_care(mut self, care: [u16; CARE_KINDS]) -> Self {
        self.care = Some(care);
        self
    }

    /// Attach the machine serial.
    pub const fn with_machine_serial(mut self, serial: u16) -> Self {
        self.machine_serial = Some(serial);
        self
    }

    /// Encode into `buf`, returning the used length.
    pub fn encode(&self, buf: &mut [u8]) -> Result<usize, EncodeError> {
        if self.counters.len() > MAX_PRODUCTS {
            return Err(EncodeError::TooManyEntries {
                got: self.counters.len(),
                max: MAX_PRODUCTS,
            });
        }
        // Validate before writing anything, so a rejected record never leaves a
        // half-written buffer that a careless caller could push.
        for c in self.counters {
            check_code(c.code, false)?;
        }

        let mut w = Writer::new(buf);
        self.prefix.write(&mut w)?;
        // Split across repeated sections: 63 entries do not fit in one u8
        // length (see COUNTERS_PER_SECTION).
        for chunk in self.counters.chunks(COUNTERS_PER_SECTION) {
            w.section(tag::ABSOLUTE_COUNTERS, chunk.len() * COUNTER_ENTRY_LEN)?;
            for c in chunk {
                w.u8(c.code)?;
                w.u32(c.count)?;
            }
        }
        if let Some(care) = self.care {
            w.section(tag::CARE_COUNTERS, CARE_KINDS * 2)?;
            for v in care {
                w.u16(v)?;
            }
        }
        if let Some(serial) = self.machine_serial {
            w.section(tag::MACHINE_SERIAL, 2)?;
            w.u16(serial)?;
        }
        if let Some(reason) = self.reset_reason {
            w.section(tag::RESET_REASON, 1)?;
            w.u8(reason)?;
        }
        if let Some(minute) = self.anchor_unix_minute {
            w.section(tag::ANCHOR, 4)?;
            w.u32(minute)?;
        }
        Ok(w.used)
    }
}

/// When a live-observed brew completed, to the second, and how long it ran: the
/// payload of the [`tag::BREW_TIMING`] section.
///
/// The instant it describes is the brew's completion, which is also what the
/// event record's prefix is stamped with: `end_second` is the second within the
/// prefix's minute, so the completion is `time × 60 + end_second` and the start
/// is that minus [`BrewTiming::duration_secs`].
///
/// Both halves are in the prefix's clock. On a [`Flags::TIME_VALID`] record that
/// is unix time, exact to the second. On an uptime-stamped record it is the
/// second within the uptime minute: the duration is still exact (a difference
/// in one clock), but the [`tag::ANCHOR`] that dates the record maps uptime
/// minutes onto unix minutes, both truncated, so the wall-clock completion is
/// only known to within a minute either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct BrewTiming {
    /// `end_second + 1`, so that `Option<BrewTiming>` takes its niche from the
    /// zero and stays four bytes: [`Event`]s sit in `.bss`, in every batch.
    end_second_plus_one: NonZeroU8,
    /// The wire value, [`DURATION_UNKNOWN`] included.
    duration_raw: u16,
}

impl BrewTiming {
    /// The timing of a brew that completed at `end_secs` (seconds, in the clock
    /// the record's prefix is stamped with) after running `duration_secs`.
    ///
    /// A duration of [`DURATION_UNKNOWN`] saturates one below it, so a
    /// measurement never reads back as unknown.
    pub const fn new(end_secs: u64, duration_secs: Option<u16>) -> Self {
        let duration_raw = match duration_secs {
            Some(DURATION_UNKNOWN) => DURATION_UNKNOWN - 1,
            Some(secs) => secs,
            None => DURATION_UNKNOWN,
        };
        Self::from_wire((end_secs % 60) as u8, duration_raw)
    }

    /// From the two wire fields; `end_second` must be below 60.
    const fn from_wire(end_second: u8, duration_raw: u16) -> Self {
        Self {
            end_second_plus_one: NonZeroU8::MIN.saturating_add(end_second),
            duration_raw,
        }
    }

    /// The completion's second within the prefix's minute, `0..=59`.
    pub const fn end_second(self) -> u8 {
        self.end_second_plus_one.get() - 1
    }

    /// Seconds from the brew's start to its completion, if observed.
    pub const fn duration_secs(self) -> Option<u16> {
        match self.duration_raw {
            DURATION_UNKNOWN => None,
            secs => Some(secs),
        }
    }

    /// Seconds from the start of the prefix's minute to the brew's start, if
    /// the duration is known. Negative when the brew started in an earlier
    /// minute.
    pub const fn start_offset_secs(self) -> Option<i32> {
        match self.duration_secs() {
            Some(duration) => Some(self.end_second() as i32 - duration as i32),
            None => None,
        }
    }

    /// Decode a section payload. `None` if it is shorter than
    /// [`BREW_TIMING_LEN`] or its second is out of range; bytes past
    /// [`BREW_TIMING_LEN`] are ignored.
    fn decode(payload: &[u8]) -> Option<Self> {
        let [end_second, lo, hi, ..] = *payload else {
            return None;
        };
        if end_second >= 60 {
            return None;
        }
        Some(Self::from_wire(end_second, u16::from_le_bytes([lo, hi])))
    }
}

/// What the machine reported about a live-observed brew's recipe, kept as
/// reported: the payload of the [`tag::BREW_RECIPE`] section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct RecipeDetail {
    /// The wire value, [`STRENGTH_UNKNOWN`] included.
    strength_raw: u8,
    /// The wire value, [`STRENGTH_UNKNOWN`] included.
    second_raw: u8,
    /// The wire value, [`VOLUME_UNKNOWN`] included.
    target_raw: u16,
}

impl RecipeDetail {
    /// Nothing reported.
    pub const NONE: Self = Self {
        strength_raw: STRENGTH_UNKNOWN,
        second_raw: STRENGTH_UNKNOWN,
        target_raw: VOLUME_UNKNOWN,
    };

    /// From PROGRESS byte 3 and a target volume in millilitres. The byte's own
    /// 0xFF, "not applicable", reads back as `None`.
    pub const fn new(strength_byte: u8, target_ml: u16) -> Self {
        Self {
            strength_raw: strength_byte,
            second_raw: STRENGTH_UNKNOWN,
            target_raw: target_ml,
        }
    }

    /// Attach PROGRESS byte 4, whose 0xFF reads back as `None` too.
    pub const fn with_second_byte(mut self, second_byte: u8) -> Self {
        self.second_raw = second_byte;
        self
    }

    /// The last strength byte the brew reported, undecoded: a half-bean count on
    /// single products, a marker on the pairs
    /// ([`jura_protocol::progress::KNOB_MIN_MARKER_PAIR`]).
    ///
    /// Not a strength. [`Event::strength`] is the decoded one.
    pub const fn strength_byte(self) -> Option<u8> {
        match self.strength_raw {
            STRENGTH_UNKNOWN => None,
            byte => Some(byte),
        }
    }

    /// The second strength byte in the first sample of the brew, undecoded.
    ///
    /// On single products probably the strength stored in the machine's recipe,
    /// which [`Self::strength_byte`] leaves when somebody turns the knob; see
    /// `docs/protocol-map.md`.
    pub const fn second_byte(self) -> Option<u8> {
        match self.second_raw {
            STRENGTH_UNKNOWN => None,
            byte => Some(byte),
        }
    }

    /// The target volume in the first sample of the brew: the machine's stored
    /// recipe size, unless [`Flags::PARTIAL`] is set.
    ///
    /// For one cup of a pair and one shot of a doppio, unlike
    /// [`Event::volume_ml`], which covers the whole product.
    pub const fn target_ml(self) -> Option<u16> {
        match self.target_raw {
            VOLUME_UNKNOWN => None,
            ml => Some(ml),
        }
    }

    const fn is_none(self) -> bool {
        self.strength_raw == STRENGTH_UNKNOWN
            && self.second_raw == STRENGTH_UNKNOWN
            && self.target_raw == VOLUME_UNKNOWN
    }

    /// Decode a section payload. `None` if it is too short for the strength byte
    /// and the target; bytes past [`BREW_RECIPE_LEN`] are ignored.
    fn decode(payload: &[u8]) -> Option<Self> {
        let [strength, lo, hi, ref rest @ ..] = *payload else {
            return None;
        };
        let second = rest.first().copied().unwrap_or(STRENGTH_UNKNOWN);
        Some(Self::new(strength, u16::from_le_bytes([lo, hi])).with_second_byte(second))
    }
}

impl Default for RecipeDetail {
    fn default() -> Self {
        Self::NONE
    }
}

/// An events-ring record: one brew (or one care operation) for the ticker.
///
/// Garnish, not backbone: the ring misses everything brewed while the bridge was
/// down, and nothing downstream depends on it being complete.
///
/// The volume and strength below are what a live-observed brew measured. They
/// are `None` on every event a counter delta produced and on every care event —
/// nothing measured those — and `None` is also what a version 1 record decodes
/// to, since it predates the section that carries them. The timing follows the
/// same rule, with version 2 records also predating its section, and so does the
/// recipe, with version 3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Event {
    /// The record prefix.
    pub prefix: Prefix,
    /// The single entry. Care codes are legal here and only here.
    pub entry: ProductDelta,
    /// Millilitres the whole product dispensed, if it was measured.
    pub volume_ml: Option<u16>,
    /// Ground coffee in half-bean units (value = beans × 2), if it applied and
    /// was measured — summed across the brew's shots, so a doppio at 4 beans
    /// a shot stores 16.
    ///
    /// One byte for the whole brew rather than one per shot: the total is what
    /// the ticker and the brewing screen print
    /// ([`crate::history::TickerEntry::strength_half_beans`]), and a per-shot
    /// breakdown nothing renders would be a byte per event on flash for a
    /// reader that does not exist.
    ///
    /// Never [`STRENGTH_UNKNOWN`] as a `Some`: [`Event::with_brew_detail`] is
    /// the only thing that fills this in, and it saturates clear of the
    /// sentinel.
    pub strength: Option<u8>,
    /// Completion second and duration, for a brew watched happening.
    pub timing: Option<BrewTiming>,
    /// The recipe as the machine reported it, for a brew watched happening.
    pub recipe: RecipeDetail,
}

impl Event {
    /// An event record with nothing measured.
    pub const fn new(stamp: Stamp, boot_id: u16, total: u32, entry: ProductDelta) -> Self {
        Self {
            prefix: Prefix::new(stamp, boot_id, total),
            entry,
            volume_ml: None,
            strength: None,
            timing: None,
            recipe: RecipeDetail::NONE,
        }
    }

    /// Attach the recipe a live observation saw the machine report.
    pub const fn with_recipe(mut self, recipe: RecipeDetail) -> Self {
        self.recipe = recipe;
        self
    }

    /// Mark the brew as already pouring when it was first seen.
    pub const fn partial(mut self) -> Self {
        self.prefix.flags = self.prefix.flags.with(Flags::PARTIAL);
        self
    }

    /// Attach when a live observation saw the brew complete and how long it
    /// ran. The timing must be in the clock the prefix is stamped with.
    pub const fn with_timing(mut self, timing: BrewTiming) -> Self {
        self.timing = Some(timing);
        self
    }

    /// Attach what a live observation measured. Either half may be absent.
    pub const fn with_brew_detail(mut self, volume_ml: Option<u16>, strength: Option<u8>) -> Self {
        self.volume_ml = volume_ml;
        // Saturated clear of [`STRENGTH_UNKNOWN`], exactly as the ticker's
        // [`crate::history::TickerEntry::code_of`] does: a real 255 stored as
        // 0xFF would replay as "unknown" *and* disagree with the ticker line
        // beside it, which clamps to 254 instead.
        self.strength = match strength {
            Some(half_beans) if half_beans == STRENGTH_UNKNOWN => Some(STRENGTH_UNKNOWN - 1),
            known_or_absent => known_or_absent,
        };
        self
    }

    /// Mark the timestamp as fuzzy: a catch-up entry, i.e. a delta above 1 or a
    /// widened interval. The ticker then renders "~14:32" instead of a falsely
    /// precise time.
    pub const fn approx(mut self) -> Self {
        self.prefix.flags = self.prefix.flags.with(Flags::APPROX);
        self
    }

    /// Encode into `buf`, returning the used length.
    pub fn encode(&self, buf: &mut [u8]) -> Result<usize, EncodeError> {
        let mut w = Writer::new(buf);
        self.prefix.write(&mut w)?;
        write_deltas(&mut w, core::slice::from_ref(&self.entry), true)?;
        // Omitted entirely when there is nothing to say, so the synthetic and
        // care events — which is most of the ring — stay at their v1 size.
        if self.volume_ml.is_some() || self.strength.is_some() {
            w.section(tag::BREW_DETAIL, BREW_DETAIL_LEN)?;
            w.u16(self.volume_ml.unwrap_or(VOLUME_UNKNOWN))?;
            w.u8(self.strength.unwrap_or(STRENGTH_UNKNOWN))?;
        }
        if let Some(timing) = self.timing {
            w.section(tag::BREW_TIMING, BREW_TIMING_LEN)?;
            w.u8(timing.end_second())?;
            w.u16(timing.duration_raw)?;
        }
        if !self.recipe.is_none() {
            w.section(tag::BREW_RECIPE, BREW_RECIPE_LEN)?;
            w.u8(self.recipe.strength_raw)?;
            w.u16(self.recipe.target_raw)?;
            w.u8(self.recipe.second_raw)?;
        }
        Ok(w.used)
    }
}

fn write_deltas(
    w: &mut Writer,
    deltas: &[ProductDelta],
    care_allowed: bool,
) -> Result<(), EncodeError> {
    if deltas.len() > MAX_PRODUCTS {
        return Err(EncodeError::TooManyEntries {
            got: deltas.len(),
            max: MAX_PRODUCTS,
        });
    }
    for d in deltas {
        check_code(d.code, care_allowed)?;
    }
    w.section(tag::PRODUCT_DELTAS, deltas.len() * DELTA_ENTRY_LEN)?;
    for d in deltas {
        w.u8(d.code)?;
        w.u8(d.delta)?;
    }
    Ok(())
}

/// Any record this crate writes, tagged with the ring it belongs in.
///
/// What [`crate::history::Batch::records`] yields for each `History` call, and
/// what the firmware's I/O shell encodes and pushes without knowing what any of
/// them mean.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Record<'a> {
    /// An hourly-ring record.
    Hourly(HourlyDelta<'a>),
    /// A baseline-ring record.
    Baseline(Baseline<'a>),
    /// An events-ring record.
    Event(Event),
}

impl Record<'_> {
    /// Which ring this record is pushed to.
    pub const fn ring(&self) -> Ring {
        match self {
            Self::Hourly(_) => Ring::Hourly,
            Self::Baseline(_) => Ring::Baseline,
            Self::Event(_) => Ring::Events,
        }
    }

    /// The record's prefix.
    pub const fn prefix(&self) -> &Prefix {
        match self {
            Self::Hourly(r) => &r.prefix,
            Self::Baseline(r) => &r.prefix,
            Self::Event(r) => &r.prefix,
        }
    }

    /// Encode into `buf`, returning the used length.
    pub fn encode(&self, buf: &mut [u8]) -> Result<usize, EncodeError> {
        match self {
            Self::Hourly(r) => r.encode(buf),
            Self::Baseline(r) => r.encode(buf),
            Self::Event(r) => r.encode(buf),
        }
    }
}

/// One decoded section: its tag and its payload, uninterpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Section<'a> {
    /// Section tag (see [`tag`]).
    pub tag: u8,
    /// Section payload, exactly `len` bytes.
    pub payload: &'a [u8],
}

/// Iterator over a record's sections, in wire order.
#[derive(Debug, Clone, Copy)]
pub struct Sections<'a> {
    rest: &'a [u8],
}

impl<'a> Iterator for Sections<'a> {
    type Item = Section<'a>;

    fn next(&mut self) -> Option<Section<'a>> {
        // Copy the slice reference out first so the payload keeps the record's
        // lifetime rather than borrowing from `&mut self`.
        let rest: &'a [u8] = self.rest;
        if rest.len() < SECTION_HEADER_LEN {
            self.rest = &[];
            return None;
        }
        let (tag, len) = (rest[0], rest[1] as usize);
        // RecordView::decode validated the chain, so this cannot fail — but
        // Sections is constructible from a bare slice, and replay must never
        // panic on flash content.
        let Some((payload, tail)) = rest[SECTION_HEADER_LEN..].split_at_checked(len) else {
            self.rest = &[];
            return None;
        };
        self.rest = tail;
        Some(Section { tag, payload })
    }
}

/// A borrowed, non-allocating view of an encoded record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordView<'a> {
    prefix: Prefix,
    sections: &'a [u8],
}

impl<'a> RecordView<'a> {
    /// Decode a record, validating that the section chain is well-formed.
    ///
    /// The whole chain is walked here so that iteration and every accessor are
    /// infallible afterwards. A record that ends exactly at a section boundary
    /// decodes as the subset of sections it does contain; one that ends inside a
    /// section header or payload is rejected — the ring framing carries the
    /// item length, so a short tail means corruption, not an older format.
    pub const fn decode(bytes: &'a [u8]) -> Result<Self, DecodeError> {
        let prefix = match Prefix::decode(bytes) {
            Ok(prefix) => prefix,
            Err(err) => return Err(err),
        };
        let (_, sections) = bytes.split_at(PREFIX_LEN);

        let mut off = 0;
        while off < sections.len() {
            if sections.len() - off < SECTION_HEADER_LEN {
                return Err(DecodeError::TruncatedSection {
                    at: PREFIX_LEN + off,
                });
            }
            let len = sections[off + 1] as usize;
            if sections.len() - off - SECTION_HEADER_LEN < len {
                return Err(DecodeError::TruncatedSection {
                    at: PREFIX_LEN + off,
                });
            }
            off += SECTION_HEADER_LEN + len;
        }

        Ok(Self { prefix, sections })
    }

    /// The record prefix — available for every version.
    pub const fn prefix(&self) -> &Prefix {
        &self.prefix
    }

    /// Whether this decoder was written for the record's version.
    ///
    /// A `false` here does not make the record unusable (the prefix and the
    /// known sections still decode, per the module's compatibility contract) —
    /// it means the record may carry information this build cannot see, which is
    /// worth counting in a metric.
    pub const fn is_known_version(&self) -> bool {
        self.prefix.version == VERSION
    }

    /// Iterate every section, known or not.
    pub const fn sections(self) -> Sections<'a> {
        Sections {
            rest: self.sections,
        }
    }

    /// The payload of the first section with this tag, if any.
    pub fn section(self, tag: u8) -> Option<&'a [u8]> {
        self.sections().find(|s| s.tag == tag).map(|s| s.payload)
    }

    /// Whether the record carries an absolute-counters section — the one
    /// structural hint that distinguishes a baseline record from an hourly or
    /// event one. (Hourly and event records are byte-identical in shape; the
    /// ring they came from is what tells them apart.)
    pub fn has_absolute_counters(self) -> bool {
        self.sections().any(|s| s.tag == tag::ABSOLUTE_COUNTERS)
    }

    /// The product deltas, or an empty iterator if the section is absent.
    ///
    /// A trailing odd byte is ignored rather than fatal: a future version may
    /// widen the entry, and this decoder would rather return the entries it
    /// understands than nothing.
    pub fn product_deltas(self) -> impl Iterator<Item = ProductDelta> + 'a {
        self.sections()
            .filter(|s| s.tag == tag::PRODUCT_DELTAS)
            .flat_map(|s| s.payload.as_chunks::<DELTA_ENTRY_LEN>().0.iter())
            .map(|e| ProductDelta::new(e[0], e[1]))
    }

    /// The absolute counters, concatenated across every `0x02` section (the
    /// encoder splits them when 63 entries exceed one `u8` length).
    pub fn absolute_counters(self) -> impl Iterator<Item = ProductCount> + 'a {
        self.sections()
            .filter(|s| s.tag == tag::ABSOLUTE_COUNTERS)
            .flat_map(|s| s.payload.as_chunks::<COUNTER_ENTRY_LEN>().0.iter())
            .map(|e| ProductCount::new(e[0], u32::from_le_bytes([e[1], e[2], e[3], e[4]])))
    }

    /// The maintenance counters, if present.
    ///
    /// Reads the first [`CARE_KINDS`] values and tolerates a longer section, so
    /// a future version that reports more care kinds still yields these six.
    pub fn care(self) -> Option<[u16; CARE_KINDS]> {
        let payload = self.section(tag::CARE_COUNTERS)?;
        if payload.len() < CARE_KINDS * 2 {
            return None;
        }
        let mut values = [0u16; CARE_KINDS];
        for (slot, e) in values.iter_mut().zip(payload.as_chunks::<2>().0) {
            *slot = u16::from_le_bytes([e[0], e[1]]);
        }
        Some(values)
    }

    /// The machine serial, if present.
    pub fn machine_serial(self) -> Option<u16> {
        let payload = self.section(tag::MACHINE_SERIAL)?;
        Some(u16::from_le_bytes([*payload.first()?, *payload.get(1)?]))
    }

    /// The reset reason, if present.
    pub fn reset_reason(self) -> Option<u8> {
        self.section(tag::RESET_REASON)?.first().copied()
    }

    /// Millilitres the event's brew dispensed, or `None` if the record does not
    /// say.
    ///
    /// Three things come back `None` here and they are the same answer: a
    /// version 1 record (written before the section existed), a record whose
    /// producer measured nothing (a synthetic or care event), and one that
    /// stored [`VOLUME_UNKNOWN`] because only the strength was known. A
    /// consumer that needs to tell "no data" from "zero millilitres" already
    /// has it — a completed brew never dispenses nothing.
    pub fn brew_volume_ml(self) -> Option<u16> {
        let p = self.section(tag::BREW_DETAIL)?;
        let raw = u16::from_le_bytes([*p.first()?, *p.get(1)?]);
        (raw != VOLUME_UNKNOWN).then_some(raw)
    }

    /// The event's ground coffee in half-bean units, summed across the brew's
    /// shots ([`Event::strength`]), or `None` if the record does not say (see
    /// [`RecordView::brew_volume_ml`]).
    pub fn brew_strength(self) -> Option<u8> {
        let raw = *self.section(tag::BREW_DETAIL)?.get(2)?;
        (raw != STRENGTH_UNKNOWN).then_some(raw)
    }

    /// When the event's brew completed within the prefix's minute and how long
    /// it ran, or `None` if the record does not say: a version 1 or 2 record, an
    /// event nothing watched, or a section too short or out of range to trust.
    pub fn brew_timing(self) -> Option<BrewTiming> {
        BrewTiming::decode(self.section(tag::BREW_TIMING)?)
    }

    /// The recipe the machine reported for the event's brew, or
    /// [`RecipeDetail::NONE`] if the record does not say.
    pub fn brew_recipe(self) -> RecipeDetail {
        self.section(tag::BREW_RECIPE)
            .and_then(RecipeDetail::decode)
            .unwrap_or_default()
    }

    /// The anchor's unix minute, if present.
    pub fn anchor_unix_minute(self) -> Option<u32> {
        let p = self.section(tag::ANCHOR)?;
        Some(u32::from_le_bytes([
            *p.first()?,
            *p.get(1)?,
            *p.get(2)?,
            *p.get(3)?,
        ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-08-08 09:00:00 UTC as a unix minute — the stamp in every fixture.
    const MINUTE: u32 = 29_769_660;
    /// Boot counter in every fixture.
    const BOOT_ID: u16 = 0x0123;
    /// Machine total in every fixture (the 2026-08-06 EF562M capture's block 0).
    const TOTAL: u32 = 5638;

    /// Hourly record: two products moved in the 09:00 UTC hour.
    #[rustfmt::skip]
    const GOLDEN_HOURLY: [u8; 18] = [
        0x04,                    // version 4
        0x01,                    // flags: TIME_VALID
        0x23, 0x01,              // boot_id 0x0123
        0xBC, 0x3F, 0xC6, 0x01,  // time  = unix minute 29_769_660
        0x06, 0x16, 0x00, 0x00,  // total = 5638
        0x01, 0x04,              // section 0x01, 4 bytes
        0x02, 0x03,              //   Espresso  +3
        0x13, 0x01,              //   2 Coffee  +1
    ];

    /// Baseline record: three absolute counters, care, serial, boot + reason.
    #[rustfmt::skip]
    const GOLDEN_BASELINE: [u8; 50] = [
        0x04,                    // version 4
        0x03,                    // flags: TIME_VALID | BOOT
        0x23, 0x01,              // boot_id 0x0123
        0xBC, 0x3F, 0xC6, 0x01,  // time  = unix minute 29_769_660
        0x06, 0x16, 0x00, 0x00,  // total = 5638
        0x02, 0x0F,              // section 0x02, 15 bytes
        0x01, 0xC5, 0x0F, 0x00, 0x00, //   Ristretto 4037
        0x02, 0x3E, 0x2A, 0x00, 0x00, //   Espresso  10814
        0x03, 0x2C, 0x52, 0x00, 0x00, //   Coffee    21036
        0x03, 0x0C,              // section 0x03, 12 bytes
        0x47, 0x00,              //   cleaning         71
        0x19, 0x00,              //   filter_change    25
        0x1D, 0x00,              //   descaling        29
        0x00, 0x00,              //   cappuccino_rinse  0
        0x9E, 0x0A,              //   coffee_rinse   2718
        0x00, 0x00,              //   cappuccino_clean  0
        0x04, 0x02, 0x05, 0x00,  // section 0x04: serial 5
        0x05, 0x01, 0x03,        // section 0x05: reset reason 3
    ];

    /// Event record: a catch-up entry, so APPROX is set.
    #[rustfmt::skip]
    const GOLDEN_EVENT: [u8; 16] = [
        0x04,                    // version 4
        0x09,                    // flags: TIME_VALID | APPROX
        0x23, 0x01,              // boot_id 0x0123
        0xBC, 0x3F, 0xC6, 0x01,  // time  = unix minute 29_769_660
        0x06, 0x16, 0x00, 0x00,  // total = 5638
        0x01, 0x02,              // section 0x01, 2 bytes
        0x02, 0x02,              //   Espresso ×2
    ];

    /// A live brew's event record: one cup, measured and timed, so the brew
    /// detail, brew timing and recipe sections are all there.
    #[rustfmt::skip]
    const GOLDEN_LIVE_EVENT: [u8; 32] = [
        0x04,                    // version 4
        0x01,                    // flags: TIME_VALID (a measured cup is exact)
        0x23, 0x01,              // boot_id 0x0123
        0xBC, 0x3F, 0xC6, 0x01,  // time  = unix minute 29_769_660
        0x06, 0x16, 0x00, 0x00,  // total = 5638
        0x01, 0x02,              // section 0x01, 2 bytes
        0x02, 0x01,              //   Espresso ×1
        0x07, 0x03,              // section 0x07, 3 bytes
        0x73, 0x00,              //   115 ml
        0x08,                    //   strength 8 half-beans (4 beans)
        0x08, 0x03,              // section 0x08, 3 bytes
        0x14,                    //   completed at second 20 of 09:00
        0x1F, 0x00,              //   after 31 s, so started 08:59:49
        0x09, 0x04,              // section 0x09, 4 bytes
        0x80,                    //   strength byte 0x80
        0x64, 0x00,              //   first target 100 ml
        0x05,                    //   first second strength byte 0x05
    ];

    /// A live brew's event record as version 3 wrote it: measured and timed, with
    /// no recipe section.
    #[rustfmt::skip]
    const GOLDEN_LIVE_EVENT_V3: [u8; 26] = [
        0x03,                    // version 3
        0x01,                    // flags: TIME_VALID (a measured cup is exact)
        0x23, 0x01,              // boot_id 0x0123
        0xBC, 0x3F, 0xC6, 0x01,  // time  = unix minute 29_769_660
        0x06, 0x16, 0x00, 0x00,  // total = 5638
        0x01, 0x02,              // section 0x01, 2 bytes
        0x02, 0x01,              //   Espresso ×1
        0x07, 0x03,              // section 0x07, 3 bytes
        0x73, 0x00,              //   115 ml
        0x08,                    //   strength 8 half-beans (4 beans)
        0x08, 0x03,              // section 0x08, 3 bytes
        0x14,                    //   completed at second 20 of 09:00
        0x1F, 0x00,              //   after 31 s, so started 08:59:49
    ];

    /// A live brew's event record as version 2 wrote it: measured, but dated to
    /// the minute and with no duration.
    #[rustfmt::skip]
    const GOLDEN_LIVE_EVENT_V2: [u8; 21] = [
        0x02,                    // version 2
        0x01,                    // flags: TIME_VALID
        0x23, 0x01,              // boot_id 0x0123
        0xBC, 0x3F, 0xC6, 0x01,  // time  = unix minute 29_769_660
        0x06, 0x16, 0x00, 0x00,  // total = 5638
        0x01, 0x02,              // section 0x01, 2 bytes
        0x02, 0x01,              //   Espresso ×1
        0x07, 0x03,              // section 0x07, 3 bytes
        0x73, 0x00,              //   115 ml
        0x08,                    //   strength 8 half-beans (4 beans)
    ];

    /// The same event as [`GOLDEN_EVENT`] as version 1 wrote it — byte for byte
    /// what is on the flash of a device that has been running for months. This
    /// is the fixture the compatibility contract is asserted against.
    #[rustfmt::skip]
    const GOLDEN_EVENT_V1: [u8; 16] = [
        0x01,                    // version 1
        0x09,                    // flags: TIME_VALID | APPROX
        0x23, 0x01,              // boot_id 0x0123
        0xBC, 0x3F, 0xC6, 0x01,  // time  = unix minute 29_769_660
        0x06, 0x16, 0x00, 0x00,  // total = 5638
        0x01, 0x02,              // section 0x01, 2 bytes
        0x02, 0x02,              //   Espresso ×2
    ];

    /// Anchor record: stamped with uptime (TIME_VALID clear), carrying the unix
    /// minute that dates this boot's unsynced records.
    #[rustfmt::skip]
    const GOLDEN_ANCHOR: [u8; 18] = [
        0x04,                    // version 4
        0x10,                    // flags: ANCHOR (TIME_VALID clear!)
        0x23, 0x01,              // boot_id 0x0123
        0x2A, 0x00, 0x00, 0x00,  // time  = uptime minute 42
        0x06, 0x16, 0x00, 0x00,  // total = 5638
        0x06, 0x04,              // section 0x06, 4 bytes
        0xBC, 0x3F, 0xC6, 0x01,  //   unix minute 29_769_660
    ];

    fn hourly() -> HourlyDelta<'static> {
        const DELTAS: [ProductDelta; 2] = [ProductDelta::new(0x02, 3), ProductDelta::new(0x13, 1)];
        HourlyDelta::new(Stamp::Unix(MINUTE), BOOT_ID, TOTAL, &DELTAS)
    }

    fn baseline() -> Baseline<'static> {
        const COUNTERS: [ProductCount; 3] = [
            ProductCount::new(0x01, 4037),
            ProductCount::new(0x02, 10814),
            ProductCount::new(0x03, 21036),
        ];
        Baseline::new(Stamp::Unix(MINUTE), BOOT_ID, TOTAL, &COUNTERS)
            .with_care([71, 25, 29, 0, 2718, 0])
            .with_machine_serial(5)
            .boot(3)
    }

    fn event() -> Event {
        Event::new(
            Stamp::Unix(MINUTE),
            BOOT_ID,
            TOTAL,
            ProductDelta::new(0x02, 2),
        )
        .approx()
    }

    fn live_event() -> Event {
        Event::new(
            Stamp::Unix(MINUTE),
            BOOT_ID,
            TOTAL,
            ProductDelta::new(0x02, 1),
        )
        .with_brew_detail(Some(115), Some(8))
        .with_timing(BrewTiming::new(u64::from(MINUTE) * 60 + 20, Some(31)))
        .with_recipe(RecipeDetail::new(0x80, 100).with_second_byte(0x05))
    }

    fn anchor() -> Baseline<'static> {
        Baseline::anchor(BOOT_ID, 42, TOTAL, MINUTE)
    }

    fn encode<const N: usize>(record: Record<'_>) -> Vec<u8> {
        let mut buf = [0u8; N];
        let used = record.encode(&mut buf).unwrap();
        buf[..used].to_vec()
    }

    /// Every fixture, as (name, bytes) — the corpus for the round-trip and
    /// truncation tests.
    fn fixtures() -> Vec<(&'static str, Vec<u8>)> {
        vec![
            ("hourly", GOLDEN_HOURLY.to_vec()),
            ("baseline", GOLDEN_BASELINE.to_vec()),
            ("event", GOLDEN_EVENT.to_vec()),
            ("live_event", GOLDEN_LIVE_EVENT.to_vec()),
            ("live_event_v3", GOLDEN_LIVE_EVENT_V3.to_vec()),
            ("live_event_v2", GOLDEN_LIVE_EVENT_V2.to_vec()),
            ("event_v1", GOLDEN_EVENT_V1.to_vec()),
            ("anchor", GOLDEN_ANCHOR.to_vec()),
        ]
    }

    #[test]
    fn golden_bytes() {
        assert_eq!(encode::<MAX_LEN>(Record::Hourly(hourly())), GOLDEN_HOURLY);
        assert_eq!(
            encode::<MAX_LEN>(Record::Baseline(baseline())),
            GOLDEN_BASELINE
        );
        assert_eq!(encode::<MAX_LEN>(Record::Event(event())), GOLDEN_EVENT);
        assert_eq!(
            encode::<MAX_LEN>(Record::Event(live_event())),
            GOLDEN_LIVE_EVENT
        );
        assert_eq!(encode::<MAX_LEN>(Record::Baseline(anchor())), GOLDEN_ANCHOR);
    }

    #[test]
    fn rings_match_the_record_kinds() {
        assert_eq!(Record::Hourly(hourly()).ring(), Ring::Hourly);
        assert_eq!(Record::Baseline(baseline()).ring(), Ring::Baseline);
        assert_eq!(Record::Event(event()).ring(), Ring::Events);
        assert_eq!(Record::Event(event()).prefix().total, TOTAL);
    }

    /// The ring order is a wire contract: the `ring` label order on
    /// `jura_stats_pushes_total`, and the ring ids stamped into the firmware's
    /// identity sectors. Both break silently if these drift apart.
    #[test]
    fn ring_indices_match_their_position() {
        for (i, ring) in Ring::ALL.iter().enumerate() {
            assert_eq!(ring.index(), i);
        }
        assert_eq!(
            Ring::ALL.map(Ring::as_str),
            ["hourly", "baseline", "events"]
        );
    }

    #[test]
    fn round_trips_hourly() {
        let view = RecordView::decode(&GOLDEN_HOURLY).unwrap();
        assert!(view.is_known_version());
        assert_eq!(view.prefix(), &hourly().prefix);
        assert_eq!(view.prefix().stamp(), Stamp::Unix(MINUTE));
        assert!(view.prefix().time_valid());
        assert_eq!(
            view.product_deltas().collect::<Vec<_>>(),
            hourly().deltas.to_vec()
        );
        assert!(!view.has_absolute_counters());
        assert_eq!(view.care(), None);
        assert_eq!(view.machine_serial(), None);
        assert_eq!(view.reset_reason(), None);
        assert_eq!(view.anchor_unix_minute(), None);
    }

    #[test]
    fn round_trips_baseline() {
        let view = RecordView::decode(&GOLDEN_BASELINE).unwrap();
        let b = baseline();
        assert_eq!(view.prefix(), &b.prefix);
        assert!(view.prefix().flags.contains(Flags::BOOT));
        assert!(view.has_absolute_counters());
        assert_eq!(
            view.absolute_counters().collect::<Vec<_>>(),
            b.counters.to_vec()
        );
        assert_eq!(view.care(), Some([71, 25, 29, 0, 2718, 0]));
        assert_eq!(view.machine_serial(), Some(5));
        assert_eq!(view.reset_reason(), Some(3));
        assert_eq!(view.product_deltas().count(), 0);
    }

    #[test]
    fn round_trips_event() {
        let view = RecordView::decode(&GOLDEN_EVENT).unwrap();
        assert!(view.prefix().flags.contains(Flags::APPROX));
        assert_eq!(
            view.product_deltas().collect::<Vec<_>>(),
            vec![ProductDelta::new(0x02, 2)]
        );
        // A catch-up measured nothing, and the section is absent rather than
        // full of sentinels.
        assert_eq!(view.brew_volume_ml(), None);
        assert_eq!(view.brew_strength(), None);
        assert_eq!(view.brew_timing(), None);
        assert_eq!(view.sections().count(), 1);
    }

    /// The version 2 half: a measured brew round-trips its volume and strength,
    /// and either of them may be absent on its own.
    #[test]
    fn round_trips_brew_detail() {
        let view = RecordView::decode(&GOLDEN_LIVE_EVENT).unwrap();
        assert!(view.is_known_version());
        assert_eq!(view.brew_volume_ml(), Some(115));
        assert_eq!(view.brew_strength(), Some(8));
        assert_eq!(
            view.product_deltas().collect::<Vec<_>>(),
            vec![ProductDelta::new(0x02, 1)]
        );

        // Hot water: a volume, and a strength that does not apply.
        let mut buf = [0u8; MAX_LEN];
        for (volume, strength) in [
            (Some(250u16), None),
            (None, Some(4u8)),
            (Some(0), Some(0)),
            (Some(VOLUME_UNKNOWN - 1), Some(STRENGTH_UNKNOWN - 1)),
        ] {
            let record = event().with_brew_detail(volume, strength);
            let used = record.encode(&mut buf).unwrap();
            let view = RecordView::decode(&buf[..used]).unwrap();
            assert_eq!(view.brew_volume_ml(), volume, "volume {volume:?}");
            assert_eq!(view.brew_strength(), strength, "strength {strength:?}");
        }
    }

    /// A strength of exactly 255 is the one value that could turn a measurement
    /// into an absence, since it is the sentinel's own bit pattern. It saturates
    /// to 254 instead — the same clamp the ticker applies
    /// ([`crate::history::TickerEntry::code_of`]), so the replayed line and the
    /// live one agree — and what comes back is still a measurement.
    #[test]
    fn a_strength_of_255_saturates_rather_than_reading_back_as_unknown() {
        let record = event().with_brew_detail(Some(115), Some(STRENGTH_UNKNOWN));
        assert_eq!(record.strength, Some(STRENGTH_UNKNOWN - 1));

        let mut buf = [0u8; MAX_LEN];
        let used = record.encode(&mut buf).unwrap();
        let view = RecordView::decode(&buf[..used]).unwrap();
        assert_eq!(view.brew_strength(), Some(STRENGTH_UNKNOWN - 1));
    }

    /// The version 3 half: a live brew round-trips its completion second and
    /// duration, and the start falls out of the two.
    #[test]
    fn round_trips_brew_timing() {
        let view = RecordView::decode(&GOLDEN_LIVE_EVENT).unwrap();
        assert!(view.is_known_version());
        let timing = view.brew_timing().unwrap();
        assert_eq!(timing.end_second(), 20);
        assert_eq!(timing.duration_secs(), Some(31));
        assert_eq!(timing.start_offset_secs(), Some(-11));
        assert_eq!(view.brew_volume_ml(), Some(115));
        assert_eq!(view.brew_strength(), Some(8));

        let mut buf = [0u8; EVENT_MAX_LEN];
        for (end_secs, duration) in [
            (0u64, Some(0u16)),
            (59, Some(180)),
            (125, None),
            (u64::MAX, Some(DURATION_UNKNOWN - 1)),
        ] {
            let timing = BrewTiming::new(end_secs, duration);
            let used = live_event().with_timing(timing).encode(&mut buf).unwrap();
            assert_eq!(used, EVENT_MAX_LEN);
            let back = RecordView::decode(&buf[..used]).unwrap().brew_timing();
            assert_eq!(back, Some(timing), "{end_secs} s, {duration:?}");
            assert_eq!(timing.end_second() as u64, end_secs % 60);
            assert_eq!(timing.duration_secs(), duration);
        }
    }

    /// An unobserved duration is its own wire value, and the completion second
    /// beside it still reads back; a real duration of 0xFFFF saturates rather
    /// than turning into that value.
    #[test]
    fn an_unknown_duration_keeps_the_completion_second() {
        let mut buf = [0u8; EVENT_MAX_LEN];
        let used = event()
            .with_timing(BrewTiming::new(42, None))
            .encode(&mut buf)
            .unwrap();
        assert_eq!(&buf[used - 5..used], &[tag::BREW_TIMING, 3, 42, 0xFF, 0xFF]);
        let timing = RecordView::decode(&buf[..used])
            .unwrap()
            .brew_timing()
            .unwrap();
        assert_eq!(timing.end_second(), 42);
        assert_eq!(timing.duration_secs(), None);
        assert_eq!(timing.start_offset_secs(), None);

        let saturated = BrewTiming::new(0, Some(DURATION_UNKNOWN));
        assert_eq!(saturated.duration_secs(), Some(DURATION_UNKNOWN - 1));
    }

    /// A version 2 live event off a running device: the brew detail it carried
    /// still decodes, and it has no timing, which is the same answer as an
    /// event nothing watched.
    #[test]
    fn version_two_event_records_still_decode() {
        let view = RecordView::decode(&GOLDEN_LIVE_EVENT_V2).unwrap();
        assert!(!view.is_known_version());
        assert_eq!(view.prefix().version, 2);
        assert_eq!(view.prefix().stamp(), Stamp::Unix(MINUTE));
        assert_eq!(
            view.product_deltas().collect::<Vec<_>>(),
            vec![ProductDelta::new(0x02, 1)]
        );
        assert_eq!(view.brew_volume_ml(), Some(115));
        assert_eq!(view.brew_strength(), Some(8));
        assert_eq!(view.brew_timing(), None);

        // Version 3 appends its section after the version 2 shape and moves
        // nothing in it.
        assert_eq!(
            &GOLDEN_LIVE_EVENT_V2[1..],
            &GOLDEN_LIVE_EVENT_V3[1..GOLDEN_LIVE_EVENT_V2.len()]
        );
    }

    /// What a version 2 reader makes of a version 3 record: it walks the
    /// sections, skips the tag it does not know by its length, and reads the
    /// rest exactly as it would have read the version 2 record.
    #[test]
    fn version_three_records_read_by_a_reader_that_ignores_the_timing() {
        let view = RecordView::decode(&GOLDEN_LIVE_EVENT_V3).unwrap();
        let known_to_v2 = |tag: u8| (tag::PRODUCT_DELTAS..=tag::BREW_DETAIL).contains(&tag);
        let kept: Vec<Section<'_>> = view.sections().filter(|s| known_to_v2(s.tag)).collect();
        let v2 = RecordView::decode(&GOLDEN_LIVE_EVENT_V2).unwrap();
        assert_eq!(kept, v2.sections().collect::<Vec<_>>());
        assert_eq!(view.sections().count(), kept.len() + 1);
        assert_eq!(view.prefix().total, v2.prefix().total);
        assert_eq!(view.prefix().stamp(), v2.prefix().stamp());

        // ... and a later version's section after this one hides nothing.
        let mut bytes = GOLDEN_LIVE_EVENT_V3.to_vec();
        bytes[0] = VERSION + 1;
        bytes.extend_from_slice(&[0x0A, 0x02, 0xAB, 0xCD]);
        let view = RecordView::decode(&bytes).unwrap();
        assert!(!view.is_known_version());
        assert_eq!(view.brew_timing().unwrap().duration_secs(), Some(31));
        assert_eq!(view.brew_volume_ml(), Some(115));
    }

    /// The version 4 half: the recipe round-trips undecoded, and either half may
    /// be absent on its own.
    #[test]
    fn round_trips_brew_recipe() {
        let view = RecordView::decode(&GOLDEN_LIVE_EVENT).unwrap();
        let recipe = view.brew_recipe();
        assert_eq!(recipe.strength_byte(), Some(0x80));
        assert_eq!(recipe.target_ml(), Some(100));
        assert_eq!(recipe.second_byte(), Some(0x05));
        assert_eq!(
            view.brew_strength(),
            Some(8),
            "the raw byte is not a strength"
        );

        let mut buf = [0u8; EVENT_MAX_LEN];
        for (recipe, strength_byte, target_ml, second_byte) in [
            // Hot water: 0xFF is the machine's own "not applicable".
            (RecipeDetail::new(0xFF, 240), None, Some(240), None),
            (
                RecipeDetail::new(0xFE, VOLUME_UNKNOWN),
                Some(0xFE),
                None,
                None,
            ),
            (
                RecipeDetail::new(0, 0).with_second_byte(0),
                Some(0),
                Some(0),
                Some(0),
            ),
            (
                RecipeDetail::NONE.with_second_byte(0x05),
                None,
                None,
                Some(0x05),
            ),
        ] {
            let used = live_event().with_recipe(recipe).encode(&mut buf).unwrap();
            let back = RecordView::decode(&buf[..used]).unwrap().brew_recipe();
            assert_eq!(back, recipe);
            assert_eq!(back.strength_byte(), strength_byte);
            assert_eq!(back.target_ml(), target_ml);
            assert_eq!(back.second_byte(), second_byte);
        }

        let used = live_event()
            .with_recipe(RecipeDetail::NONE)
            .encode(&mut buf)
            .unwrap();
        assert_eq!(&buf[1..used], &GOLDEN_LIVE_EVENT_V3[1..]);
    }

    /// What a version 3 reader makes of a version 4 record: the recipe is skipped
    /// by its length and the rest is the version 3 record, the flag aside.
    #[test]
    fn version_four_records_read_by_a_reader_that_ignores_the_recipe() {
        let mut buf = [0u8; EVENT_MAX_LEN];
        let used = live_event().partial().encode(&mut buf).unwrap();
        let view = RecordView::decode(&buf[..used]).unwrap();
        let v3 = RecordView::decode(&GOLDEN_LIVE_EVENT_V3).unwrap();
        let kept: Vec<Section<'_>> = view
            .sections()
            .filter(|s| s.tag <= tag::BREW_TIMING)
            .collect();
        assert_eq!(kept, v3.sections().collect::<Vec<_>>());
        assert_eq!(view.sections().count(), kept.len() + 1);
        assert_eq!(view.prefix().stamp(), v3.prefix().stamp());
        assert_eq!(view.prefix().total, v3.prefix().total);
        assert!(view.prefix().flags.contains(Flags::PARTIAL));
        assert!(!view.prefix().flags.contains(Flags::APPROX));
        assert_eq!(v3.brew_recipe(), RecipeDetail::NONE);
    }

    /// A recipe payload too short for its first two fields yields neither, one
    /// without the second strength byte yields those two, and one that a later
    /// version widened still yields all three.
    #[test]
    fn a_recipe_section_reads_as_far_as_it_goes() {
        let at = GOLDEN_LIVE_EVENT_V3.len();
        let of_len = |len: usize| {
            let mut record = GOLDEN_LIVE_EVENT.to_vec();
            record[at + 1] = len as u8;
            record.resize(at + 2 + len, 0x77);
            let view = RecordView::decode(&record).unwrap();
            assert_eq!(view.brew_timing().unwrap().duration_secs(), Some(31));
            view.brew_recipe()
        };
        let two = RecipeDetail::new(0x80, 100);
        assert_eq!(of_len(2), RecipeDetail::NONE);
        assert_eq!(of_len(3), two);
        assert_eq!(of_len(4), two.with_second_byte(0x05));
        assert_eq!(of_len(5), two.with_second_byte(0x05));
    }

    /// The timing section under the decoder's rules: a short or out-of-range
    /// payload yields no timing and leaves the other sections readable, a
    /// longer one is read as far as understood, and one cut off by the end of
    /// the record fails the whole decode.
    #[test]
    fn a_corrupt_timing_section_yields_no_timing() {
        let at = GOLDEN_LIVE_EVENT_V2.len();
        assert_eq!(GOLDEN_LIVE_EVENT_V3[at], tag::BREW_TIMING);

        let mut short = GOLDEN_LIVE_EVENT_V3.to_vec();
        short.truncate(at + SECTION_HEADER_LEN + 2);
        short[at + 1] = 2;
        let view = RecordView::decode(&short).unwrap();
        assert_eq!(view.brew_timing(), None);
        assert_eq!(view.brew_volume_ml(), Some(115));

        let mut out_of_range = GOLDEN_LIVE_EVENT_V3.to_vec();
        out_of_range[at + SECTION_HEADER_LEN] = 60;
        let view = RecordView::decode(&out_of_range).unwrap();
        assert_eq!(view.brew_timing(), None);
        assert_eq!(view.brew_strength(), Some(8));

        let mut longer = GOLDEN_LIVE_EVENT_V3.to_vec();
        longer[at + 1] = 4;
        longer.push(0x77);
        let timing = RecordView::decode(&longer).unwrap().brew_timing().unwrap();
        assert_eq!(
            (timing.end_second(), timing.duration_secs()),
            (20, Some(31))
        );

        assert_eq!(
            RecordView::decode(&GOLDEN_LIVE_EVENT_V3[..GOLDEN_LIVE_EVENT_V3.len() - 1]),
            Err(DecodeError::TruncatedSection { at })
        );
    }

    /// A version 1 event record off a device that has been running for months:
    /// the retention window is 15 months, so this is the case that must not
    /// break. It decodes as a whole, and the fields version 1 never had come
    /// back absent rather than as garbage.
    #[test]
    fn version_one_event_records_still_decode() {
        let view = RecordView::decode(&GOLDEN_EVENT_V1).unwrap();
        assert!(!view.is_known_version(), "written by the previous version");
        assert_eq!(view.prefix().version, 1);
        assert_eq!(view.prefix().stamp(), Stamp::Unix(MINUTE));
        assert_eq!(view.prefix().total, TOTAL);
        assert!(view.prefix().flags.contains(Flags::APPROX));
        assert_eq!(
            view.product_deltas().collect::<Vec<_>>(),
            vec![ProductDelta::new(0x02, 2)]
        );
        assert_eq!(view.brew_volume_ml(), None);
        assert_eq!(view.brew_strength(), None);
        assert_eq!(view.brew_timing(), None);

        // Byte for byte what version 4 writes for the same event, save the
        // version marker: nothing about the old shape moved.
        assert_eq!(&GOLDEN_EVENT_V1[1..], &GOLDEN_EVENT[1..]);
    }

    /// The anchor record always has TIME_VALID clear: its
    /// prefix stamp is uptime, and the section carries the unix minute.
    #[test]
    fn round_trips_anchor() {
        let view = RecordView::decode(&GOLDEN_ANCHOR).unwrap();
        assert!(!view.prefix().time_valid());
        assert!(view.prefix().flags.contains(Flags::ANCHOR));
        assert_eq!(view.prefix().stamp(), Stamp::Uptime(42));
        assert_eq!(view.anchor_unix_minute(), Some(MINUTE));
        assert!(!view.has_absolute_counters());
    }

    /// A quiet-but-connected hour writes a real zero-delta record: the section
    /// is present and empty, which is how "nobody brewed" stays distinguishable
    /// from "no per-product data".
    #[test]
    fn zero_delta_hourly_record_is_explicit() {
        let record = HourlyDelta::new(Stamp::Unix(MINUTE), BOOT_ID, TOTAL, &[]);
        let bytes = encode::<MAX_LEN>(Record::Hourly(record));
        assert_eq!(bytes.len(), PREFIX_LEN + SECTION_HEADER_LEN);
        assert_eq!(&bytes[PREFIX_LEN..], &[tag::PRODUCT_DELTAS, 0]);

        let view = RecordView::decode(&bytes).unwrap();
        assert_eq!(view.product_deltas().count(), 0);
        assert_eq!(view.sections().count(), 1);
        // ... whereas a record without the section carries no delta claim.
        let view = RecordView::decode(&bytes[..PREFIX_LEN]).unwrap();
        assert_eq!(view.sections().count(), 0);
    }

    /// Uptime stamps clear TIME_VALID; that flag is derived, never passed in.
    #[test]
    fn stamp_drives_time_valid() {
        let record = HourlyDelta::new(Stamp::Uptime(7), BOOT_ID, TOTAL, &[]);
        assert!(!record.prefix.time_valid());
        assert_eq!(record.prefix.stamp(), Stamp::Uptime(7));
        assert_eq!(
            Stamp::from_uptime(Uptime::from_secs(7 * 60 + 59)),
            Stamp::Uptime(7)
        );
        let approx = record.approx();
        assert_eq!(approx.prefix.flags, Flags::APPROX);
        assert!(!approx.prefix.time_valid());
    }

    /// 63 counters do not fit in one u8-length section, so the encoder splits
    /// them and the decoder concatenates — worst-case sizing must still hold.
    #[test]
    fn worst_case_baseline_splits_counter_sections() {
        let counters: Vec<ProductCount> = (1..=MAX_PRODUCTS as u8)
            .map(|code| ProductCount::new(code, code as u32 * 1000))
            .collect();
        let record = Baseline::new(Stamp::Unix(MINUTE), BOOT_ID, TOTAL, &counters)
            .with_care([1, 2, 3, 4, 5, 6])
            .with_machine_serial(5)
            .boot(3);
        let mut full = record;
        full.anchor_unix_minute = Some(MINUTE);

        let mut buf = [0u8; BASELINE_MAX_LEN];
        let used = full.encode(&mut buf).unwrap();
        assert_eq!(
            used, BASELINE_MAX_LEN,
            "worst case must be exactly the bound"
        );
        assert_eq!(BASELINE_MAX_LEN, 358);

        let view = RecordView::decode(&buf[..used]).unwrap();
        assert_eq!(
            view.sections()
                .filter(|s| s.tag == tag::ABSOLUTE_COUNTERS)
                .count(),
            2
        );
        assert_eq!(view.absolute_counters().collect::<Vec<_>>(), counters);
        assert_eq!(view.anchor_unix_minute(), Some(MINUTE));

        // One byte short is an error, not a truncated record on flash.
        assert_eq!(
            full.encode(&mut buf[..used - 1]),
            Err(EncodeError::BufferTooSmall {
                needed: used,
                got: used - 1
            })
        );
    }

    #[test]
    fn size_constants_bound_every_shape() {
        let deltas: Vec<ProductDelta> = (1..=MAX_PRODUCTS as u8)
            .map(|code| ProductDelta::new(code, 255))
            .collect();
        let mut buf = [0u8; HOURLY_MAX_LEN];
        let record = HourlyDelta::new(Stamp::Unix(MINUTE), BOOT_ID, TOTAL, &deltas);
        assert_eq!(record.encode(&mut buf), Ok(HOURLY_MAX_LEN));
        assert_eq!(HOURLY_MAX_LEN, 140);

        let mut buf = [0u8; EVENT_MAX_LEN];
        assert_eq!(live_event().encode(&mut buf), Ok(EVENT_MAX_LEN));
        // The events with nothing to measure — every synthetic one, every care
        // one — stay the size version 1 wrote.
        assert_eq!(event().encode(&mut buf), Ok(16));
        assert_eq!(EVENT_MAX_LEN, 32);
        assert_eq!(size_of::<Option<BrewTiming>>(), 4);
        assert_eq!(size_of::<Event>(), 28);

        assert_eq!(MAX_LEN, BASELINE_MAX_LEN);
        const { assert!(MAX_LEN >= HOURLY_MAX_LEN && MAX_LEN >= EVENT_MAX_LEN) };
        // Typical sizes, for flash-capacity arithmetic.
        assert_eq!(GOLDEN_HOURLY.len(), 18);
        assert_eq!(GOLDEN_EVENT.len(), 16);
    }

    /// Care codes belong to the event ticker; letting one into a counter or
    /// hourly section would collide with a real product slot later.
    #[test]
    fn care_codes_are_reserved_outside_the_event_ring() {
        let care = [ProductDelta::new(CARE_CODE_BASE, 1)];
        let mut buf = [0u8; MAX_LEN];
        assert_eq!(
            HourlyDelta::new(Stamp::Unix(MINUTE), BOOT_ID, TOTAL, &care).encode(&mut buf),
            Err(EncodeError::ReservedProductCode {
                code: CARE_CODE_BASE
            })
        );
        let counters = [ProductCount::new(0xFF, 1)];
        assert_eq!(
            Baseline::new(Stamp::Unix(MINUTE), BOOT_ID, TOTAL, &counters).encode(&mut buf),
            Err(EncodeError::ReservedProductCode { code: 0xFF })
        );

        // ... and are legal in an event record, which is the point of the range.
        let record = Event::new(
            Stamp::Unix(MINUTE),
            BOOT_ID,
            TOTAL,
            ProductDelta::new(CARE_CODE_BASE + 2, 1),
        );
        let used = record.encode(&mut buf).unwrap();
        assert_eq!(
            RecordView::decode(&buf[..used])
                .unwrap()
                .product_deltas()
                .collect::<Vec<_>>(),
            vec![ProductDelta::new(CARE_CODE_BASE + 2, 1)]
        );
        assert!(is_care_code(CARE_CODE_BASE) && !is_care_code(0x3F));
    }

    /// The care-code mapping is a wire contract: `0x80 + kind`, in
    /// `MAINTENANCE_KINDS` order, and it may never overlap a product code.
    #[test]
    fn care_codes_map_to_maintenance_kinds_without_colliding() {
        assert_eq!(
            (0..CARE_KINDS).map(care_code).collect::<Vec<_>>(),
            (0x80..=0x85u8).map(Some).collect::<Vec<_>>()
        );
        assert_eq!(care_code(CARE_KINDS), None);
        for kind in 0..CARE_KINDS {
            assert_eq!(care_kind(care_code(kind).unwrap()), Some(kind));
        }

        // The two spaces are disjoint over the whole u8, and every code either
        // names a product, names a care kind, or is reserved for neither.
        for code in 0..=u8::MAX {
            let care = care_kind(code);
            assert_eq!(care.is_some(), (0x80..=0x85).contains(&code));
            assert!(
                care.is_none() || !(code <= 0x3F),
                "care code {code:#04x} collides with the EF562 product range"
            );
        }
        // A record's entry codes still refuse the reserved half outside the
        // event ring, whatever the kind mapping says.
        assert!(is_care_code(0xFF) && care_kind(0xFF).is_none());
    }

    /// Block 0 is the total and lives in the prefix; an entry for it means the
    /// caller forgot to skip it while iterating the machine's counters.
    #[test]
    fn block_zero_is_not_an_entry() {
        let mut buf = [0u8; MAX_LEN];
        let counters = [ProductCount::new(TOTAL_CODE, 5638)];
        assert_eq!(
            Baseline::new(Stamp::Unix(MINUTE), BOOT_ID, TOTAL, &counters).encode(&mut buf),
            Err(EncodeError::TotalCodeNotAnEntry)
        );
        let deltas = [ProductDelta::new(TOTAL_CODE, 1)];
        assert_eq!(
            HourlyDelta::new(Stamp::Unix(MINUTE), BOOT_ID, TOTAL, &deltas).encode(&mut buf),
            Err(EncodeError::TotalCodeNotAnEntry)
        );
    }

    #[test]
    fn too_many_entries_is_refused() {
        let counters: Vec<ProductCount> = (0..MAX_PRODUCTS + 1)
            .map(|i| ProductCount::new(i as u8 + 1, 0))
            .collect();
        let mut buf = [0u8; MAX_LEN * 2];
        assert_eq!(
            Baseline::new(Stamp::Unix(MINUTE), BOOT_ID, TOTAL, &counters).encode(&mut buf),
            Err(EncodeError::TooManyEntries {
                got: MAX_PRODUCTS + 1,
                max: MAX_PRODUCTS
            })
        );
    }

    /// A v2 record with a tag this build has never seen: the unknown section is
    /// skipped by length and everything around it still decodes.
    #[test]
    fn forward_compatible_with_unknown_sections_and_versions() {
        let mut bytes = GOLDEN_BASELINE.to_vec();
        // Splice an unknown 3-byte section 0x7F in between the known ones.
        let at = PREFIX_LEN + SECTION_HEADER_LEN + 15;
        bytes.splice(at..at, [0x7F, 0x03, 0xDE, 0xAD, 0xBE]);
        bytes.push(0x80); // ... and an unknown empty one at the end
        bytes.push(0x00);
        bytes[0] = VERSION + 1; // ... from a future version

        let view = RecordView::decode(&bytes).unwrap();
        assert!(!view.is_known_version());
        assert_eq!(view.prefix().version, VERSION + 1);
        assert_eq!(view.prefix().total, TOTAL);
        assert_eq!(view.prefix().stamp(), Stamp::Unix(MINUTE));
        assert_eq!(view.absolute_counters().count(), 3);
        assert_eq!(view.care(), Some([71, 25, 29, 0, 2718, 0]));
        assert_eq!(view.machine_serial(), Some(5));
        assert_eq!(view.reset_reason(), Some(3));
        assert_eq!(view.section(0x7F), Some([0xDE, 0xAD, 0xBE].as_slice()));
        assert_eq!(view.section(0x80), Some([].as_slice()));
        assert_eq!(view.sections().count(), 6);
    }

    /// A future version that reports more care kinds must still yield these six
    /// rather than nothing.
    #[test]
    fn longer_known_sections_are_read_as_far_as_understood() {
        let mut bytes = GOLDEN_BASELINE.to_vec();
        let at = PREFIX_LEN + SECTION_HEADER_LEN + 15;
        assert_eq!(bytes[at], tag::CARE_COUNTERS);
        bytes[at + 1] = (CARE_KINDS * 2 + 4) as u8;
        bytes.splice(
            at + SECTION_HEADER_LEN + CARE_KINDS * 2..at + SECTION_HEADER_LEN + CARE_KINDS * 2,
            [0x11, 0x00, 0x22, 0x00],
        );

        let view = RecordView::decode(&bytes).unwrap();
        assert_eq!(view.care(), Some([71, 25, 29, 0, 2718, 0]));
        assert_eq!(view.machine_serial(), Some(5));

        // A *short* known section yields nothing instead of half a value.
        let mut bytes = GOLDEN_BASELINE.to_vec();
        bytes[at + 1] = 4;
        bytes.drain(at + SECTION_HEADER_LEN + 4..at + SECTION_HEADER_LEN + CARE_KINDS * 2);
        let view = RecordView::decode(&bytes).unwrap();
        assert_eq!(view.care(), None);
        assert_eq!(view.machine_serial(), Some(5));
    }

    /// Every prefix of every fixture either errors cleanly or decodes a valid
    /// subset. Replay reads flash that can contain half-erased pages and stale
    /// items from a previous ring cycle; a panic there reboots the device.
    #[test]
    fn every_truncation_is_safe() {
        for (name, bytes) in fixtures() {
            for len in 0..=bytes.len() {
                let head = &bytes[..len];
                match RecordView::decode(head) {
                    Err(DecodeError::TooShort { len: got }) => {
                        assert!(len < PREFIX_LEN, "{name}[..{len}]");
                        assert_eq!(got, len);
                    }
                    Err(DecodeError::TruncatedSection { at }) => {
                        assert!(len >= PREFIX_LEN && at < len, "{name}[..{len}]");
                    }
                    Ok(view) => {
                        // The prefix is whole, and every section it did decode
                        // is a prefix of the full record's sections.
                        let full = RecordView::decode(&bytes).unwrap();
                        assert_eq!(view.prefix(), full.prefix(), "{name}[..{len}]");
                        let got: Vec<_> = view.sections().collect();
                        let all: Vec<_> = full.sections().collect();
                        assert_eq!(got, all[..got.len()], "{name}[..{len}]");
                        // Accessors must not panic on any of them.
                        let _ = (
                            view.product_deltas().count(),
                            view.absolute_counters().count(),
                            view.care(),
                            view.machine_serial(),
                            view.reset_reason(),
                            view.anchor_unix_minute(),
                            view.brew_volume_ml(),
                            view.brew_strength(),
                            view.brew_timing(),
                            view.brew_recipe(),
                            view.has_absolute_counters(),
                        );
                    }
                }
            }
            assert!(RecordView::decode(&bytes).is_ok(), "{name}");
        }
    }

    /// The same guarantee against bytes that were never a record: a corrupt
    /// page can hand back anything that passes the item CRC of an older cycle.
    #[test]
    fn arbitrary_bytes_never_panic() {
        // xorshift64*, so the corpus is reproducible without a dependency.
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            state.wrapping_mul(0x2545_F491_4F6C_DD1D)
        };
        let mut decoded = 0usize;
        for _ in 0..4000 {
            let len = (next() % 80) as usize;
            let bytes: Vec<u8> = (0..len).map(|_| (next() >> 33) as u8).collect();
            if let Ok(view) = RecordView::decode(&bytes) {
                decoded += 1;
                let _ = (
                    view.prefix().stamp(),
                    view.sections().count(),
                    view.product_deltas().count(),
                    view.absolute_counters().count(),
                    view.care(),
                    view.machine_serial(),
                    view.reset_reason(),
                    view.anchor_unix_minute(),
                    view.brew_timing(),
                    view.brew_recipe(),
                    view.is_known_version(),
                );
            }
        }
        // The corpus must actually exercise the decode path, not just the
        // length check.
        assert!(
            decoded > 0,
            "no random buffer decoded — corpus is degenerate"
        );

        // A bare Sections over garbage (no decode validation) is safe too.
        assert!(
            Sections {
                rest: &[0x01, 0xFF, 0x00]
            }
            .count()
                <= 1
        );
        assert_eq!(Sections { rest: &[0x01] }.count(), 0);
    }

    #[test]
    fn truncated_sections_report_their_offset() {
        // Header cut in half.
        assert_eq!(
            RecordView::decode(&GOLDEN_HOURLY[..PREFIX_LEN + 1]),
            Err(DecodeError::TruncatedSection { at: PREFIX_LEN })
        );
        // Payload cut short.
        assert_eq!(
            RecordView::decode(&GOLDEN_HOURLY[..PREFIX_LEN + 3]),
            Err(DecodeError::TruncatedSection { at: PREFIX_LEN })
        );
        // Second section short: the offset points at the second header.
        let at = PREFIX_LEN + SECTION_HEADER_LEN + 15;
        assert_eq!(
            RecordView::decode(&GOLDEN_BASELINE[..at + 1]),
            Err(DecodeError::TruncatedSection { at })
        );
        for len in 0..PREFIX_LEN {
            assert_eq!(
                RecordView::decode(&GOLDEN_HOURLY[..len]),
                Err(DecodeError::TooShort { len })
            );
        }
    }

    #[test]
    fn flags_are_bit_operations() {
        let f = Flags::NONE.with(Flags::TIME_VALID).with(Flags::EPOCH_BREAK);
        assert_eq!(f.bits(), 0b0000_0101);
        assert!(f.contains(Flags::TIME_VALID) && f.contains(Flags::EPOCH_BREAK));
        assert!(!f.contains(Flags::BOOT));
        assert!(f.contains(Flags::NONE));
        assert_eq!(Flags::default(), Flags::NONE);

        let record = Baseline::new(Stamp::Unix(MINUTE), BOOT_ID, TOTAL, &[])
            .epoch_break()
            .boot(7);
        assert_eq!(
            record.prefix.flags,
            Flags::TIME_VALID.with(Flags::BOOT).with(Flags::EPOCH_BREAK)
        );
        let mut buf = [0u8; MAX_LEN];
        let used = record.encode(&mut buf).unwrap();
        let view = RecordView::decode(&buf[..used]).unwrap();
        assert_eq!(view.reset_reason(), Some(7));
        // An epoch-break baseline with no counters read yet still carries the
        // absolute total, which is all the re-baselining needs.
        assert!(!view.has_absolute_counters());
        assert_eq!(view.prefix().total, TOTAL);
    }
}
