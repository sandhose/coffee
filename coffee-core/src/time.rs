//! Civil-time math: unix seconds ↔ (year, month, day, hour, minute, second),
//! ISO 8601 week numbers, and the CET/CEST offset rule.
//!
//! Integer arithmetic only — no tzdb, no allocation, no floating point. The
//! date conversions are Howard Hinnant's `days_from_civil` / `civil_from_days`
//! (chrono-Compatible-Date-Algorithms), proleptic Gregorian, exact for the
//! whole i64 range we care about.
//!
//! Two rules from docs/archive/STATS.md shape this API:
//!
//! * **Schedule in UTC, always.** Wakeups fire on UTC hour marks
//!   ([`next_utc_hour_boundary`]); local time is only ever used to *classify* a
//!   tick that already happened ([`is_local_midnight`],
//!   [`local_hour_of_day`]). Since CET/CEST offsets are whole hours, local
//!   midnight always coincides with some UTC hour mark, so nothing is lost —
//!   and the DST double-fire/skip bug class disappears.
//! * **Records store UTC, the rule is applied at read time.** UTC→local is
//!   total and well-defined; local→UTC is ambiguous on exactly the two
//!   transition days. Storing local bucket ids would bake the lossy direction
//!   into records that outlive the firmware, so it is not done.

/// Seconds in a minute.
pub const SECS_PER_MINUTE: i64 = 60;
/// Seconds in an hour — also the scheduling grid (see [`next_utc_hour_boundary`]).
pub const SECS_PER_HOUR: i64 = 3600;
/// Seconds in a UTC day. Local days are 23, 24 or 25 hours long; this constant
/// is deliberately only about UTC.
pub const SECS_PER_DAY: i64 = 86_400;

/// Central European Time offset, in whole hours.
pub const CET_OFFSET_HOURS: i64 = 1;
/// Central European Summer Time offset, in whole hours.
pub const CEST_OFFSET_HOURS: i64 = 2;

/// Slots in the year heatmap: one per day-of-year, leap day included.
pub const HEATMAP_DAYS: usize = 366;

/// Floor division: rounds toward negative infinity, unlike `/`.
///
/// Needed because unix timestamps before 1970 and negative uptime deltas (BLE
/// data older than the SNTP anchor, see [`crate::clock`]) both make truncating
/// division produce an off-by-one day/second.
pub(crate) const fn div_floor(a: i64, b: i64) -> i64 {
    let q = a / b;
    if a % b != 0 && (a < 0) != (b < 0) {
        q - 1
    } else {
        q
    }
}

/// Floor modulo: result has the sign of `b`, so `mod_floor(-1, 86400) == 86399`.
pub(crate) const fn mod_floor(a: i64, b: i64) -> i64 {
    a - div_floor(a, b) * b
}

/// Days since 1970-01-01 for a proleptic-Gregorian civil date.
///
/// Hinnant's `days_from_civil`. `month` is 1-12; `day` is not range-checked
/// (day 0 and day 32 extrapolate into the neighbouring month, which is what
/// makes [`last_sunday`] a three-liner).
pub const fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
    // Shift the year so it starts in March: then the leap day is last and the
    // month-length pattern is a straight line, which is the whole trick.
    let y = if month <= 2 {
        year as i64 - 1
    } else {
        year as i64
    };
    let era = div_floor(y, 400);
    let yoe = y - era * 400; // [0, 399]
    let mp = if month > 2 {
        month as i64 - 3
    } else {
        month as i64 + 9
    }; // March = 0
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + doe - 719_468
}

/// Inverse of [`days_from_civil`]: `(year, month, day)` for a day count since
/// 1970-01-01.
pub const fn civil_from_days(days: i64) -> (i32, u8, u8) {
    let z = days + 719_468;
    let era = div_floor(z, 146_097);
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365], March-based
    let mp = (5 * doy + 2) / 153; // [0, 11], March = 0
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u8;
    let year = if month <= 2 { y + 1 } else { y };
    (year as i32, month, day)
}

/// Gregorian leap year.
pub const fn is_leap_year(year: i32) -> bool {
    let y = year as i64;
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

/// 365 or 366.
pub const fn days_in_year(year: i32) -> u16 {
    if is_leap_year(year) { 366 } else { 365 }
}

/// Day of year, **1-based**: 1 for January 1st, 365 or 366 for December 31st.
pub const fn day_of_year(year: i32, month: u8, day: u8) -> u16 {
    (days_from_civil(year, month, day) - days_from_civil(year, 1, 1) + 1) as u16
}

/// ISO 8601 weekday for a day count: 1 = Monday … 7 = Sunday.
///
/// 1970-01-01 was a Thursday, hence the `+ 3`.
pub const fn weekday_from_days(days: i64) -> u8 {
    (mod_floor(days + 3, 7) + 1) as u8
}

/// ISO 8601 weekday of a civil date: 1 = Monday … 7 = Sunday.
pub const fn weekday(year: i32, month: u8, day: u8) -> u8 {
    weekday_from_days(days_from_civil(year, month, day))
}

/// The "long year" predicate behind ISO week counts: a year has 53 ISO weeks
/// iff it starts on a Thursday or is a leap year starting on a Wednesday.
const fn iso_p(year: i64) -> i64 {
    mod_floor(
        year + div_floor(year, 4) - div_floor(year, 100) + div_floor(year, 400),
        7,
    )
}

/// Number of ISO 8601 weeks in a year: 52 or 53.
///
/// 53-week years are the ones that trip naive week arithmetic; 2020 and 2026
/// are two of them.
pub const fn iso_weeks_in_year(year: i32) -> u8 {
    let y = year as i64;
    if iso_p(y) == 4 || iso_p(y - 1) == 3 {
        53
    } else {
        52
    }
}

/// ISO 8601 week-numbering `(year, week)` of a civil date.
///
/// The returned year is the *ISO* year, which differs from the calendar year
/// for up to three days at each turn of the year: 2021-01-01 is 2020-W53.
/// Weekly windows in the display are keyed on this pair, so getting it wrong
/// would silently merge two different weeks.
pub const fn iso_week(year: i32, month: u8, day: u8) -> (i32, u8) {
    let wd = weekday(year, month, day) as i64; // 1..=7, Monday first
    let doy = day_of_year(year, month, day) as i64;
    // Week of the Thursday in this day's Monday-based week.
    let week = (doy - wd + 10) / 7;
    if week < 1 {
        (year - 1, iso_weeks_in_year(year - 1))
    } else if week > iso_weeks_in_year(year) as i64 {
        (year + 1, 1)
    } else {
        (year, week as u8)
    }
}

/// Day-of-month of the last Sunday of `month` (which must have 31 days — the
/// only callers are March and October).
pub const fn last_sunday(year: i32, month: u8) -> u8 {
    let last = days_from_civil(year, month, 31);
    // weekday_from_days is 1..=7 with Sunday = 7, so `% 7` is "days back to
    // the preceding Sunday", 0 when the 31st is itself a Sunday.
    let back = weekday_from_days(last) % 7;
    31 - back
}

/// The UTC instant at which EU summer time starts (`month = 3`) or ends
/// (`month = 10`) in `year`.
///
/// Directive 2000/84/EC puts both changeovers at 01:00 **UTC** on the last
/// Sunday of the month — not at a local hour, which is what makes this rule
/// expressible without a tzdb.
pub const fn eu_transition(year: i32, month: u8) -> i64 {
    days_from_civil(year, month, last_sunday(year, month)) * SECS_PER_DAY + SECS_PER_HOUR
}

/// Offset from UTC of the machine's local time, in whole hours: 1 (CET) or 2
/// (CEST).
///
/// The whole DST rule, no tzdb. Hardcoding Europe/Zurich-style Central
/// European time is deliberate: the machine and the display are in one room,
/// and a wrong-by-one-hour heatmap column is worse than an unconfigurable one.
pub const fn local_offset_hours(unix: i64) -> i64 {
    // The transition dates are in March and October, so deriving the year from
    // the UTC date is safe: no changeover sits near a year boundary.
    let (year, _, _) = civil_from_days(div_floor(unix, SECS_PER_DAY));
    if unix >= eu_transition(year, 3) && unix < eu_transition(year, 10) {
        CEST_OFFSET_HOURS
    } else {
        CET_OFFSET_HOURS
    }
}

/// A civil date and time-of-day, plus the offset it was rendered at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Civil {
    /// Proleptic-Gregorian year.
    pub year: i32,
    /// 1-12.
    pub month: u8,
    /// 1-31.
    pub day: u8,
    /// 0-23.
    pub hour: u8,
    /// 0-59.
    pub minute: u8,
    /// 0-59. Leap seconds do not exist in unix time, so this never reaches 60.
    pub second: u8,
    /// Whole-hour offset from UTC this breakdown was computed at: 0 for
    /// [`utc`], 1 or 2 for [`local`].
    pub offset_hours: i8,
}

impl Civil {
    /// Day of year, 1-based (see [`day_of_year`]).
    pub const fn day_of_year(&self) -> u16 {
        day_of_year(self.year, self.month, self.day)
    }

    /// ISO 8601 weekday, 1 = Monday … 7 = Sunday.
    pub const fn weekday(&self) -> u8 {
        weekday(self.year, self.month, self.day)
    }

    /// ISO 8601 `(year, week)` (see [`iso_week`]).
    pub const fn iso_week(&self) -> (i32, u8) {
        iso_week(self.year, self.month, self.day)
    }
}

/// Break a unix timestamp down into UTC civil time.
pub const fn utc(unix: i64) -> Civil {
    let days = div_floor(unix, SECS_PER_DAY);
    let secs = mod_floor(unix, SECS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    Civil {
        year,
        month,
        day,
        hour: (secs / SECS_PER_HOUR) as u8,
        minute: (secs / SECS_PER_MINUTE % 60) as u8,
        second: (secs % SECS_PER_MINUTE) as u8,
        offset_hours: 0,
    }
}

/// Break a unix timestamp down into local (CET/CEST) civil time.
///
/// Total in this direction, including on both transition days: the
/// spring-forward hour simply never appears in the output, and the fall-back
/// hour appears twice. That asymmetry is why records store UTC.
pub const fn local(unix: i64) -> Civil {
    let offset = local_offset_hours(unix);
    let mut civil = utc(unix + offset * SECS_PER_HOUR);
    civil.offset_hours = offset as i8;
    civil
}

/// The next UTC hour mark strictly after `unix`.
///
/// The one scheduling primitive: the history task sleeps until this, all year,
/// regardless of DST. Strictly-after means a wakeup that lands exactly on the
/// mark schedules the *following* hour instead of firing twice.
pub const fn next_utc_hour_boundary(unix: i64) -> i64 {
    (div_floor(unix, SECS_PER_HOUR) + 1) * SECS_PER_HOUR
}

/// Whether `unix` is exactly on a UTC hour mark.
pub const fn is_utc_hour_boundary(unix: i64) -> bool {
    mod_floor(unix, SECS_PER_HOUR) == 0
}

/// Local hour-of-day, 0-23 — the bucket classifier for hourly records.
pub const fn local_hour_of_day(unix: i64) -> u8 {
    local(unix).hour
}

/// Whether `unix` falls in the local midnight hour, i.e. whether an hour tick
/// at this instant is the daily boundary.
///
/// Deliberately "hour-of-day is 0" rather than "time-of-day is exactly
/// 00:00:00": the caller is an hour tick that may fire a few hundred
/// milliseconds — or, after a flash-mutex wait, a few seconds — late, and a
/// late tick must still write the daily baseline. Because CET/CEST offsets are
/// whole hours, local midnight is always some UTC hour mark, so no daily
/// boundary is ever missed by scheduling in UTC.
pub const fn is_local_midnight(unix: i64) -> bool {
    local_hour_of_day(unix) == 0
}

/// The local day an instant falls in, as a day count since 1970-01-01.
///
/// The counterpart of [`day_of_year`] for windows a *person* names — "today",
/// "yesterday", a streak of days — which are local, not UTC. Total in this
/// direction like [`local`] is: on the fall-back day the repeated 02:00 hour
/// resolves to the CET reading, which is the later of the two and therefore
/// still inside the same local day.
pub const fn local_day_number(unix: i64) -> i64 {
    div_floor(
        unix + local_offset_hours(unix) * SECS_PER_HOUR,
        SECS_PER_DAY,
    )
}

/// The unix instant at which the local day containing `unix` began.
///
/// Not `unix - seconds_into_the_local_day`: on a transition day the offset at
/// midnight differs from the offset now, and subtracting the *current* offset's
/// time-of-day lands an hour out. Since CET/CEST offsets are whole hours, local
/// midnight is always a UTC hour mark (the premise of scheduling in UTC), so the
/// two candidate offsets can simply be tried — [`is_local_midnight`] settles it.
pub const fn local_day_start(unix: i64) -> i64 {
    let day = local_day_number(unix);
    let mut offset = CEST_OFFSET_HOURS;
    while offset >= CET_OFFSET_HOURS {
        let candidate = day * SECS_PER_DAY - offset * SECS_PER_HOUR;
        if local_day_number(candidate) == day && is_local_midnight(candidate) {
            return candidate;
        }
        offset -= 1;
    }
    // Unreachable while the offsets are whole hours; falling back to the
    // current offset keeps the result inside the right day rather than
    // panicking on a rule change.
    day * SECS_PER_DAY - local_offset_hours(unix) * SECS_PER_HOUR
}

/// Position of a day in the rolling year heatmap.
///
/// The heatmap is `HEATMAP_DAYS × 24` cells keyed by **UTC** hour (local
/// projection happens at render time), and it rolls: a later year overwrites
/// the same slot. `epoch` is what keeps January from rendering last year's
/// December as live data — see [`slot_is_live`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct DaySlot {
    /// Index into the 366 day slots, 0-based.
    pub index: u16,
    /// The UTC year this slot was last written for.
    pub epoch: u16,
}

/// Heatmap slot of a unix timestamp, from its **UTC** date.
///
/// docs/archive/STATS.md writes the index as `day_of_year % 366`; this uses the 0-based
/// day-of-year, which makes the modulo the identity and avoids the collision a
/// 1-based `% 366` would create between January 1st (1) and a leap year's
/// December 31st (366 % 366 = 0).
pub const fn heatmap_slot(unix: i64) -> DaySlot {
    let (year, month, day) = civil_from_days(div_floor(unix, SECS_PER_DAY));
    DaySlot {
        index: day_of_year(year, month, day) - 1,
        epoch: year as u16,
    }
}

/// Whether a stored slot still belongs to the rolling 366-day window ending at
/// `now`.
///
/// A slot is live if it was written this year, or last year but later in the
/// year than today — that is exactly the set the ring has not yet overwritten.
/// Anything else is stale and must render as "no data", not as zero.
pub const fn slot_is_live(slot: DaySlot, now: DaySlot) -> bool {
    slot.epoch == now.epoch || (slot.epoch + 1 == now.epoch && slot.index > now.index)
}

/// Compose a unix timestamp from UTC civil components. Inverse of [`utc`].
pub const fn unix_from_civil(
    year: i32,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
) -> i64 {
    days_from_civil(year, month, day) * SECS_PER_DAY
        + hour as i64 * SECS_PER_HOUR
        + minute as i64 * SECS_PER_MINUTE
        + second as i64
}

// -- display strings ---------------------------------------------------------
//
// The e-paper screen (DISPLAY.md) needs a handful of short, fixed-shape
// renderings of an instant: a clock, a date line, an age. They live here rather
// than in the firmware for the reason the whole crate exists — the firmware
// cannot host-test anything — and here rather than in a module of their own
// because every one of them is `local()` plus a `write!`, and the DST rule they
// inherit is this module's.
//
// All three return a `heapless::String` sized to the widest output they can
// produce, and all three build it with a `write!` whose error is discarded: the
// capacity is proven by the tests below, so a truncating write is unreachable
// rather than merely unlikely.

/// Monday-first weekday initials — the captions of a seven-slot week chart.
///
/// Two `T`s and two `S`s, which is the convention a calendar uses and which
/// works precisely because the reader counts positions, not letters.
pub const WEEKDAY_INITIALS: [&str; 7] = ["M", "T", "W", "T", "F", "S", "S"];

/// Three-letter upper-case weekday name for an ISO weekday (1 = Monday …
/// 7 = Sunday), or `"???"` for anything outside that range.
pub const fn weekday_abbrev(weekday: u8) -> &'static str {
    match weekday {
        1 => "MON",
        2 => "TUE",
        3 => "WED",
        4 => "THU",
        5 => "FRI",
        6 => "SAT",
        7 => "SUN",
        _ => "???",
    }
}

/// Three-letter upper-case month name (1 = January), or `"???"`.
pub const fn month_abbrev(month: u8) -> &'static str {
    match month {
        1 => "JAN",
        2 => "FEB",
        3 => "MAR",
        4 => "APR",
        5 => "MAY",
        6 => "JUN",
        7 => "JUL",
        8 => "AUG",
        9 => "SEP",
        10 => "OCT",
        11 => "NOV",
        12 => "DEC",
        _ => "???",
    }
}

/// Local weekday as a 0 = Monday index — what
/// [`Detail::typical`](crate::history::Detail::typical) and
/// [`WEEKDAY_INITIALS`] are both keyed by.
pub const fn local_weekday_index(unix: i64) -> usize {
    (local(unix).weekday() - 1) as usize
}

/// Local time of day as `HH:MM`, zero-padded.
///
/// Zero-padded on purpose: the string is drawn in a proportional face at a
/// fixed anchor, and `9:05` against `09:05` moves the whole right-hand cluster
/// of the status bar by a glyph every morning.
pub fn clock_hhmm(unix: i64) -> heapless::String<5> {
    use core::fmt::Write as _;

    let civil = local(unix);
    let mut out = heapless::String::new();
    let _ = write!(out, "{:02}:{:02}", civil.hour, civil.minute);
    out
}

/// The status bar's date line: `FRI 8 AUG`.
///
/// Day-of-month unpadded — this one is read as a word, not aligned against
/// anything — and everything upper-case, because the line sits in the caption
/// face on an inverted band where small caps are what keep it from reading as
/// body text.
pub fn date_line(unix: i64) -> heapless::String<12> {
    use core::fmt::Write as _;

    let civil = local(unix);
    let mut out = heapless::String::new();
    let _ = write!(
        out,
        "{} {} {}",
        weekday_abbrev(civil.weekday()),
        civil.day,
        month_abbrev(civil.month)
    );
    out
}

/// How long ago something happened, in one short phrase: `just now`,
/// `5 m ago`, `3 h ago`, `2 d ago`.
///
/// One unit, never two, and always the coarsest that fits — the screen it
/// serves is refreshed a few times an hour, so a second digit of precision
/// would be a precision the display does not have. Anything under a minute is
/// `just now` rather than `0 m ago`, which would read as a bug.
///
/// Saturates at four digits of days (`9999 d ago`), which is past the point
/// where the number means anything and well inside the returned capacity.
pub fn age_label(secs: u64) -> heapless::String<12> {
    use core::fmt::Write as _;

    let mut out = heapless::String::new();
    match secs {
        0..60 => {
            let _ = out.push_str("just now");
        }
        60..3600 => {
            let _ = write!(out, "{} m ago", secs / 60);
        }
        3600..86_400 => {
            let _ = write!(out, "{} h ago", secs / 3600);
        }
        _ => {
            let _ = write!(out, "{} d ago", (secs / 86_400).min(9999));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shorthand for a UTC instant in tests.
    const fn at(year: i32, month: u8, day: u8, hour: u8) -> i64 {
        unix_from_civil(year, month, day, hour, 0, 0)
    }

    #[test]
    fn day_counts_match_known_anchors() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(1969, 12, 31), -1);
        // 2000-01-01 is day 10957; +31+29 days of Jan/Feb (2000 is a leap year).
        assert_eq!(days_from_civil(2000, 1, 1), 10957);
        assert_eq!(days_from_civil(2000, 3, 1), 11017);
        // 2024-01-01, the anchor the weekday tests below hang off.
        assert_eq!(days_from_civil(2024, 1, 1), 19723);
    }

    /// The conversions must be exact inverses, and the calendar they describe
    /// must be well-formed: months 1-12, days 1-31, one day at a time.
    #[test]
    fn civil_round_trips_over_two_centuries() {
        let (start, end) = (days_from_civil(1900, 1, 1), days_from_civil(2100, 1, 1));
        let mut prev = civil_from_days(start);
        for days in start..=end {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days, "{y}-{m}-{d}");
            assert!(
                (1..=12).contains(&m) && (1..=31).contains(&d),
                "{y}-{m}-{d}"
            );
            if days > start {
                let (py, pm, pd) = prev;
                let stepped = if d == 1 {
                    (m == pm + 1 && y == py) || (m == 1 && pm == 12 && y == py + 1)
                } else {
                    d == pd + 1 && m == pm && y == py
                };
                assert!(stepped, "{py}-{pm}-{pd} -> {y}-{m}-{d}");
            }
            prev = (y, m, d);
        }
    }

    #[test]
    fn day_of_year_handles_leap_years() {
        assert_eq!(day_of_year(2025, 1, 1), 1);
        assert_eq!(day_of_year(2024, 2, 29), 60);
        assert_eq!(day_of_year(2024, 3, 1), 61);
        assert_eq!(day_of_year(2025, 3, 1), 60);
        assert_eq!(day_of_year(2024, 12, 31), 366);
        assert_eq!(day_of_year(2025, 12, 31), 365);
        // Century rules: 2100 is not a leap year, 2000 was.
        assert_eq!(day_of_year(2100, 3, 1), 60);
        assert_eq!(day_of_year(2000, 3, 1), 61);
        assert!(!is_leap_year(2100) && is_leap_year(2000) && is_leap_year(2024));
        assert_eq!((days_in_year(2024), days_in_year(2025)), (366, 365));
    }

    #[test]
    fn weekdays_match_known_dates() {
        assert_eq!(weekday(1970, 1, 1), 4); // Thursday
        assert_eq!(weekday(2024, 1, 1), 1); // Monday
        assert_eq!(weekday(2024, 3, 31), 7); // Sunday (EU spring-forward 2024)
        assert_eq!(weekday(2026, 1, 1), 4); // Thursday
        assert_eq!(weekday(2026, 8, 8), 6); // Saturday
    }

    /// The reference table from ISO 8601 / Wikipedia's week-date article, which
    /// exists precisely because these dates break naive implementations.
    #[test]
    fn iso_week_reference_table() {
        let cases: [(i32, u8, u8, i32, u8); 14] = [
            (1977, 1, 1, 1976, 53),
            (1977, 1, 2, 1976, 53),
            (1977, 12, 31, 1977, 52),
            (1978, 1, 1, 1977, 52),
            (1978, 1, 2, 1978, 1),
            (1979, 12, 30, 1979, 52),
            (1979, 12, 31, 1980, 1),
            (1980, 1, 1, 1980, 1),
            (1980, 12, 28, 1980, 52),
            (1980, 12, 29, 1981, 1),
            (1981, 1, 1, 1981, 1),
            (1981, 12, 31, 1981, 53),
            (1982, 1, 1, 1981, 53),
            (1982, 1, 4, 1982, 1),
        ];
        for (y, m, d, iy, iw) in cases {
            assert_eq!(iso_week(y, m, d), (iy, iw), "{y}-{m}-{d}");
        }
    }

    /// 2020 and 2026 are 53-week years; the display's weekly window has to be
    /// able to say "week 53" without wrapping to 1.
    #[test]
    fn iso_week_53_years() {
        assert_eq!(iso_weeks_in_year(2020), 53);
        assert_eq!(iso_weeks_in_year(2026), 53);
        assert_eq!(iso_weeks_in_year(2021), 52);
        assert_eq!(iso_weeks_in_year(2025), 52);

        assert_eq!(iso_week(2020, 12, 31), (2020, 53));
        assert_eq!(iso_week(2021, 1, 1), (2020, 53));
        assert_eq!(iso_week(2021, 1, 4), (2021, 1));
        assert_eq!(iso_week(2026, 12, 31), (2026, 53));
        assert_eq!(iso_week(2027, 1, 1), (2026, 53));
        assert_eq!(iso_week(2027, 1, 4), (2027, 1));
    }

    /// Every week number is in range and every year's weeks are contiguous —
    /// the property that catches an off-by-one the fixture table would miss.
    #[test]
    fn iso_week_is_monotonic_within_each_iso_year() {
        let mut prev: Option<(i32, u8)> = None;
        for days in days_from_civil(1990, 1, 1)..days_from_civil(2060, 1, 1) {
            let (y, m, d) = civil_from_days(days);
            let (iy, iw) = iso_week(y, m, d);
            assert!((1..=53).contains(&iw), "{y}-{m}-{d} -> {iy}-W{iw}");
            assert!(iw <= iso_weeks_in_year(iy));
            if let Some((py, pw)) = prev {
                let ok = (iy, iw) == (py, pw)
                    || (iy == py && iw == pw + 1)
                    || (iy == py + 1 && iw == 1 && pw == iso_weeks_in_year(py));
                assert!(ok, "{py}-W{pw} -> {iy}-W{iw} at {y}-{m}-{d}");
            }
            prev = Some((iy, iw));
        }
    }

    /// The published EU changeover dates. If this table and the algorithm ever
    /// disagree, the heatmap silently shifts by an hour for half a year.
    #[test]
    fn eu_transition_dates() {
        // year, day-of-March, day-of-October
        let cases: [(i32, u8, u8); 7] = [
            (2024, 31, 27),
            (2025, 30, 26),
            (2026, 29, 25),
            (2027, 28, 31),
            (2028, 26, 29),
            (2029, 25, 28),
            (2030, 31, 27),
        ];
        for (y, mar, oct) in cases {
            assert_eq!(last_sunday(y, 3), mar, "March {y}");
            assert_eq!(last_sunday(y, 10), oct, "October {y}");
            assert_eq!(weekday(y, 3, mar), 7);
            assert_eq!(weekday(y, 10, oct), 7);
        }
    }

    /// Both transition instants, for several years: 01:00 UTC is the switch.
    #[test]
    fn dst_offset_switches_at_0100_utc() {
        let years: [(i32, u8, u8); 4] = [
            (2025, 30, 26),
            (2026, 29, 25),
            (2027, 28, 31),
            (2028, 26, 29),
        ];
        for (year, mar, oct) in years {
            let spring = at(year, 3, mar, 1);
            let autumn = at(year, 10, oct, 1);
            assert_eq!(spring, eu_transition(year, 3));
            assert_eq!(autumn, eu_transition(year, 10));

            assert_eq!(
                local_offset_hours(spring - 1),
                CET_OFFSET_HOURS,
                "{year} pre-spring"
            );
            assert_eq!(
                local_offset_hours(spring),
                CEST_OFFSET_HOURS,
                "{year} spring"
            );
            assert_eq!(
                local_offset_hours(autumn - 1),
                CEST_OFFSET_HOURS,
                "{year} pre-autumn"
            );
            assert_eq!(
                local_offset_hours(autumn),
                CET_OFFSET_HOURS,
                "{year} autumn"
            );

            // Deep winter on both sides of the year boundary is CET.
            assert_eq!(local_offset_hours(at(year, 1, 15, 12)), CET_OFFSET_HOURS);
            assert_eq!(local_offset_hours(at(year, 12, 15, 12)), CET_OFFSET_HOURS);
            assert_eq!(local_offset_hours(at(year, 7, 1, 12)), CEST_OFFSET_HOURS);
        }
    }

    /// Spring forward: local 02:00-02:59 does not exist, so the local day has
    /// 23 hours and the heatmap's local column 02 legitimately stays empty.
    #[test]
    fn spring_forward_day_has_23_hours() {
        let midnight = at(2025, 3, 29, 23); // 2025-03-30 00:00 local (CET)
        assert!(is_local_midnight(midnight));
        assert_eq!(local(midnight).day, 30);

        let mut hours = Vec::new();
        let mut t = midnight;
        loop {
            t = next_utc_hour_boundary(t);
            if is_local_midnight(t) {
                break;
            }
            hours.push(local_hour_of_day(t));
        }
        // 23 hours between the two local midnights, and 02 is skipped.
        assert_eq!(t - midnight, 23 * SECS_PER_HOUR);
        assert_eq!(
            hours,
            vec![
                1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23
            ]
        );
        assert_eq!(local(t).day, 31);
    }

    /// Fall back: local 02:00-02:59 happens twice, so the local day has 25
    /// hours and two UTC hours sum into one local heatmap cell.
    #[test]
    fn fall_back_day_has_25_hours() {
        let midnight = at(2025, 10, 25, 22); // 2025-10-26 00:00 local (CEST)
        assert!(is_local_midnight(midnight));
        assert_eq!(local(midnight).day, 26);

        let mut hours = Vec::new();
        let mut t = midnight;
        loop {
            t = next_utc_hour_boundary(t);
            if is_local_midnight(t) {
                break;
            }
            hours.push(local_hour_of_day(t));
        }
        assert_eq!(t - midnight, 25 * SECS_PER_HOUR);
        assert_eq!(hours.iter().filter(|&&h| h == 2).count(), 2);
        assert_eq!(hours.len(), 24);
        assert_eq!(local(t).day, 27);
    }

    /// Local midnight is a UTC hour mark at both offsets — 23:00 UTC in
    /// winter, 22:00 UTC in summer — which is the premise of scheduling in UTC.
    #[test]
    fn local_midnight_classification_at_both_offsets() {
        let winter = at(2026, 1, 14, 23);
        assert!(is_local_midnight(winter));
        assert_eq!(
            local(winter),
            Civil {
                year: 2026,
                month: 1,
                day: 15,
                hour: 0,
                minute: 0,
                second: 0,
                offset_hours: 1,
            }
        );
        assert!(!is_local_midnight(at(2026, 1, 14, 22)));

        let summer = at(2026, 7, 14, 22);
        assert!(is_local_midnight(summer));
        assert_eq!(local(summer).day, 15);
        assert_eq!(local(summer).offset_hours, 2);
        assert!(!is_local_midnight(at(2026, 7, 14, 23)));

        // Exactly one local midnight per local day, all year.
        for year in [2025, 2026] {
            let mut count = 0;
            let mut t = at(year, 1, 1, 0);
            let end = at(year + 1, 1, 1, 0);
            while t < end {
                if is_local_midnight(t) {
                    count += 1;
                }
                t += SECS_PER_HOUR;
            }
            // 365 local days start inside the UTC year; the local year is
            // shifted an hour or two back, so the count is the day count.
            assert_eq!(count, days_in_year(year) as i32, "{year}");
        }
    }

    /// A late tick must still count as midnight (see [`is_local_midnight`]),
    /// but a tick an hour off must not.
    #[test]
    fn local_midnight_tolerates_a_late_tick() {
        let midnight = at(2026, 1, 14, 23);
        assert!(is_local_midnight(midnight + 5));
        assert!(is_local_midnight(midnight + 59 * SECS_PER_MINUTE));
        assert!(!is_local_midnight(midnight + SECS_PER_HOUR));
        assert!(is_utc_hour_boundary(midnight) && !is_utc_hour_boundary(midnight + 5));
    }

    /// Local day numbers advance exactly once per local midnight, including on
    /// the 23- and 25-hour days, and [`local_day_start`] is their inverse.
    #[test]
    fn local_days_are_bounded_by_local_midnights() {
        // A plain winter day.
        let noon = at(2026, 1, 15, 11); // 12:00 CET
        assert_eq!(local(noon).day, 15);
        assert_eq!(local_day_start(noon), at(2026, 1, 14, 23));
        assert!(is_local_midnight(local_day_start(noon)));

        // Spring forward (23 h) and fall back (25 h): the naive
        // "now minus seconds-into-the-local-day" is an hour out on both, which
        // is the whole reason this helper exists.
        let spring_afternoon = at(2025, 3, 30, 13); // 15:00 CEST
        assert_eq!(local(spring_afternoon).hour, 15);
        assert_eq!(local_day_start(spring_afternoon), at(2025, 3, 29, 23));
        let autumn_afternoon = at(2025, 10, 26, 14); // 15:00 CET
        assert_eq!(local(autumn_afternoon).hour, 15);
        assert_eq!(local_day_start(autumn_afternoon), at(2025, 10, 25, 22));

        // Over two DST transitions, hour by hour: the day number changes
        // exactly at the local midnights, and every instant maps back to a
        // start that is itself a local midnight in the same day.
        for start in [at(2025, 3, 28, 0), at(2025, 10, 24, 0)] {
            let mut t = start;
            let mut changes = 0;
            let mut previous = local_day_number(t);
            while t < start + 5 * SECS_PER_DAY {
                let day = local_day_number(t);
                if day != previous {
                    assert_eq!(day, previous + 1);
                    assert!(is_local_midnight(t), "day changed off a midnight");
                    changes += 1;
                    previous = day;
                }
                let day_start = local_day_start(t);
                assert!(is_local_midnight(day_start));
                assert_eq!(local_day_number(day_start), day);
                assert!(day_start <= t && t - day_start < 26 * SECS_PER_HOUR);
                t += SECS_PER_HOUR;
            }
            assert_eq!(changes, 5);
        }
    }

    #[test]
    fn hour_boundary_is_strictly_next() {
        assert_eq!(next_utc_hour_boundary(0), 3600);
        assert_eq!(next_utc_hour_boundary(3599), 3600);
        assert_eq!(next_utc_hour_boundary(3600), 7200);
        // Negative instants (pre-1970) still round up, not toward zero.
        assert_eq!(next_utc_hour_boundary(-1), 0);
        assert_eq!(next_utc_hour_boundary(-3600), 0);
        assert_eq!(next_utc_hour_boundary(-3601), -3600);
        // The grid is the same one all year: no gaps, no repeats across a DST
        // transition.
        let mut t = at(2025, 3, 29, 12);
        for _ in 0..48 {
            let next = next_utc_hour_boundary(t);
            assert_eq!(next - t, SECS_PER_HOUR);
            t = next;
        }
    }

    #[test]
    fn utc_breakdown_and_inverse() {
        let unix = unix_from_civil(2026, 8, 8, 9, 34, 56);
        let c = utc(unix);
        assert_eq!((c.year, c.month, c.day), (2026, 8, 8));
        assert_eq!((c.hour, c.minute, c.second), (9, 34, 56));
        assert_eq!(c.offset_hours, 0);
        assert_eq!(c.day_of_year(), 220);
        assert_eq!(c.weekday(), 6);
        assert_eq!(unix_from_civil(2026, 8, 8, 9, 34, 56), unix);
        // Pre-epoch instants break down correctly too (a bad SNTP answer or a
        // zeroed anchor lands here).
        let c = utc(-1);
        assert_eq!((c.year, c.month, c.day), (1969, 12, 31));
        assert_eq!((c.hour, c.minute, c.second), (23, 59, 59));
    }

    #[test]
    fn heatmap_slots_index_the_whole_year() {
        let jan1 = heatmap_slot(at(2026, 1, 1, 0));
        assert_eq!(
            jan1,
            DaySlot {
                index: 0,
                epoch: 2026
            }
        );
        assert_eq!(heatmap_slot(at(2026, 12, 31, 23)).index, 364);
        // A leap year uses the last slot, and it does not collide with Jan 1.
        assert_eq!(heatmap_slot(at(2024, 12, 31, 12)).index, 365);
        assert!((heatmap_slot(at(2024, 12, 31, 12)).index as usize) < HEATMAP_DAYS);
        assert_eq!(heatmap_slot(at(2024, 2, 29, 12)).index, 59);

        // Slots are keyed by UTC date, not local: 23:00 UTC on the 14th is
        // already the 15th locally, and the heatmap deliberately keeps the UTC
        // day (local projection happens at render time).
        assert_eq!(heatmap_slot(at(2026, 1, 14, 23)).index, 13);
    }

    #[test]
    fn stale_heatmap_slots_are_not_live() {
        let now = heatmap_slot(at(2026, 1, 20, 12)); // index 19, epoch 2026
        assert!(slot_is_live(heatmap_slot(at(2026, 1, 3, 12)), now));
        // Last December is still inside the rolling window.
        assert!(slot_is_live(heatmap_slot(at(2025, 12, 20, 12)), now));
        // Last January is not: this year's writes have already passed it.
        assert!(!slot_is_live(heatmap_slot(at(2025, 1, 3, 12)), now));
        // Two years back never is.
        assert!(!slot_is_live(heatmap_slot(at(2024, 12, 20, 12)), now));
    }

    #[test]
    fn floor_division_rounds_toward_negative_infinity() {
        assert_eq!(div_floor(-1, 3600), -1);
        assert_eq!(div_floor(0, 3600), 0);
        assert_eq!(div_floor(3599, 3600), 0);
        assert_eq!(mod_floor(-1, 3600), 3599);
        assert_eq!(mod_floor(-3600, 3600), 0);
    }

    // -- display strings ----------------------------------------------------

    #[test]
    fn clock_is_local_and_zero_padded() {
        // 2026-08-08 is CEST (+2), so 12:32 UTC is 14:32 on the glass.
        assert_eq!(clock_hhmm(at(2026, 8, 8, 12) + 32 * 60).as_str(), "14:32");
        // Midnight UTC in winter (+1) is 01:00 local, and both fields pad.
        assert_eq!(clock_hhmm(at(2026, 1, 8, 0) + 5 * 60).as_str(), "01:05");
        // The last minute of the local day, which is where an off-by-one in the
        // offset would show up as tomorrow.
        assert_eq!(clock_hhmm(at(2026, 8, 8, 21) + 59 * 60).as_str(), "23:59");
    }

    #[test]
    fn date_line_matches_the_local_day() {
        // 2026-08-08 is a Saturday.
        assert_eq!(date_line(at(2026, 8, 8, 12)).as_str(), "SAT 8 AUG");
        // 22:30 UTC in CEST is already the 9th locally — the case a UTC-only
        // renderer gets wrong for two hours every night.
        assert_eq!(
            date_line(at(2026, 8, 8, 22) + 30 * 60).as_str(),
            "SUN 9 AUG"
        );
        // Two-digit day, and a month whose abbreviation is not its first three
        // letters in every language but is in this one.
        assert_eq!(date_line(at(2026, 12, 25, 12)).as_str(), "FRI 25 DEC");
    }

    #[test]
    fn every_date_line_fits_its_capacity() {
        // The widest output is a three-letter weekday, a two-digit day and a
        // three-letter month: 10 characters. Walk a whole leap year to prove
        // nothing longer exists (and that no slot renders "???").
        let start = at(2024, 1, 1, 12);
        for day in 0..366 {
            let line = date_line(start + day * SECS_PER_DAY);
            assert!(line.len() <= 10, "{line} is {} chars", line.len());
            assert!(!line.contains('?'), "{line}");
        }
    }

    #[test]
    fn weekday_index_is_monday_zero() {
        // 2026-08-03 is a Monday, 2026-08-09 the Sunday after it.
        assert_eq!(local_weekday_index(at(2026, 8, 3, 12)), 0);
        assert_eq!(local_weekday_index(at(2026, 8, 9, 12)), 6);
        // Late-evening UTC belongs to the next local weekday under CEST.
        assert_eq!(local_weekday_index(at(2026, 8, 9, 23)), 0);
        assert_eq!(
            WEEKDAY_INITIALS[local_weekday_index(at(2026, 8, 7, 12))],
            "F"
        );
    }

    #[test]
    fn ages_pick_one_coarse_unit() {
        assert_eq!(age_label(0).as_str(), "just now");
        assert_eq!(age_label(59).as_str(), "just now");
        assert_eq!(age_label(60).as_str(), "1 m ago");
        assert_eq!(age_label(5 * 60 + 59).as_str(), "5 m ago");
        assert_eq!(age_label(3599).as_str(), "59 m ago");
        assert_eq!(age_label(3600).as_str(), "1 h ago");
        assert_eq!(age_label(86_399).as_str(), "23 h ago");
        assert_eq!(age_label(86_400).as_str(), "1 d ago");
        assert_eq!(age_label(400 * 86_400).as_str(), "400 d ago");
        // Saturates rather than growing past the capacity.
        assert_eq!(age_label(u64::MAX).as_str(), "9999 d ago");
    }

    #[test]
    fn month_and_weekday_names_are_total() {
        assert_eq!(month_abbrev(0), "???");
        assert_eq!(month_abbrev(13), "???");
        assert_eq!(weekday_abbrev(0), "???");
        assert_eq!(weekday_abbrev(8), "???");
        // Every valid index is three characters, which is what the layout the
        // date line sits in was measured against.
        for month in 1..=12u8 {
            assert_eq!(month_abbrev(month).len(), 3);
        }
        for weekday in 1..=7u8 {
            assert_eq!(weekday_abbrev(weekday).len(), 3);
        }
    }
}
