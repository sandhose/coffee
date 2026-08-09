//! Exact-output tests for the en-GB panel strings.
//!
//! Exact, not shape-checking, on purpose. `data/` is generated code committed
//! into the tree, and the failure mode nobody would otherwise notice is a
//! regeneration that quietly picks up a different locale — `en-US` renders the
//! same calls as `Sun, Aug 9` and `8/9`, which is still a plausible-looking
//! date line. These assertions are what makes that a test failure rather than a
//! surprise on the glass.

use core::fmt::Write as _;

use coffee_core::time::{SECS_PER_DAY, unix_from_civil};
use coffee_l10n::{AGE_MAX_LEN, CLOCK_LEN, DATE_LINE_MAX_LEN, L10n, PluralCategory, Upper};

/// A UTC instant, the way every other time test in this repository spells one.
fn at(year: i32, month: u8, day: u8, hour: u8, minute: u8) -> i64 {
    unix_from_civil(year, month, day, hour, minute, 0)
}

fn render(f: impl FnOnce(&mut dyn core::fmt::Write)) -> String {
    let mut out = String::new();
    f(&mut out);
    out
}

#[test]
fn clock_is_local_and_zero_padded() {
    let l = L10n::new().expect("baked en-GB data should load");

    // 2026-08-08 is CEST (+2), so 12:32 UTC is 14:32 on the glass.
    assert_eq!(
        render(|w| l.write_clock_hhmm(w, at(2026, 8, 8, 12, 32))),
        "14:32"
    );
    // Winter is CET (+1), and both fields pad.
    assert_eq!(
        render(|w| l.write_clock_hhmm(w, at(2026, 1, 8, 1, 5))),
        "02:05"
    );
    // The last minute of the local day, which is where an off-by-one in the
    // offset would show up as tomorrow.
    assert_eq!(
        render(|w| l.write_clock_hhmm(w, at(2026, 8, 8, 21, 59))),
        "23:59"
    );
}

#[test]
fn date_line_matches_the_local_day() {
    let l = L10n::new().expect("baked en-GB data should load");

    // 2026-08-09 is a Sunday.
    assert_eq!(
        render(|w| l.write_date_line(w, at(2026, 8, 9, 12, 0))),
        "Sun 9 Aug"
    );
    // 22:30 UTC in CEST is already the 9th locally — the case a UTC-only
    // renderer gets wrong for two hours every night.
    assert_eq!(
        render(|w| l.write_date_line(w, at(2026, 8, 8, 22, 30))),
        "Sun 9 Aug"
    );
    // Two-digit day.
    assert_eq!(
        render(|w| l.write_date_line(w, at(2026, 12, 25, 12, 0))),
        "Fri 25 Dec"
    );
    // The one month en-GB does not abbreviate to three letters, and the reason
    // `DATE_LINE_MAX_LEN` is 11 rather than 10.
    assert_eq!(
        render(|w| l.write_date_line(w, at(2026, 9, 30, 12, 0))),
        "Wed 30 Sept"
    );
}

#[test]
fn every_date_line_fits_its_slot() {
    let l = L10n::new().expect("baked en-GB data should load");

    // Walk a leap year so every weekday, month and day width is exercised, and
    // so a regeneration that widened one name is a failure here rather than a
    // truncation on the panel.
    let start = at(2024, 1, 1, 12, 0);
    let mut widest = 0;
    for day in 0..366 {
        let line = render(|w| l.write_date_line(w, start + day * SECS_PER_DAY));
        assert!(!line.is_empty(), "day {day} rendered nothing");
        widest = widest.max(line.len());
    }
    assert_eq!(widest, DATE_LINE_MAX_LEN);
    assert_eq!(render(|w| l.write_clock_hhmm(w, start)).len(), CLOCK_LEN);
}

#[test]
fn ages_pick_one_coarse_unit() {
    let l = L10n::new().expect("baked en-GB data should load");
    let ago = |secs| render(|w| l.write_ago(w, secs));

    assert_eq!(ago(0), "now");
    assert_eq!(ago(59), "now");
    assert_eq!(ago(60), "1 min ago");
    assert_eq!(ago(5 * 60 + 59), "5 min ago");
    assert_eq!(ago(3_599), "59 min ago");
    assert_eq!(ago(3_600), "1 hr ago");
    assert_eq!(ago(3 * 3_600), "3 hr ago");
    assert_eq!(ago(86_399), "23 hr ago");
    assert_eq!(ago(86_400), "1 day ago");
    assert_eq!(ago(2 * 86_400), "2 days ago");
    assert_eq!(ago(400 * 86_400), "400 days ago");
}

#[test]
fn every_age_fits_its_slot() {
    let l = L10n::new().expect("baked en-GB data should load");

    // Saturation, not truncation: the widest output is the widest day count.
    assert_eq!(render(|w| l.write_ago(w, u64::MAX)), "999 days ago");

    // Every boundary either side of a unit change, plus a stride coarse enough
    // to walk three years in a test that still runs instantly.
    let mut widest = 0;
    for secs in [0, 59, 60, 3_599, 3_600, 86_399, 86_400, u64::MAX] {
        widest = widest.max(render(|w| l.write_ago(w, secs)).len());
    }
    for secs in (0..3 * 365 * 86_400u64).step_by(997) {
        widest = widest.max(render(|w| l.write_ago(w, secs)).len());
    }
    assert_eq!(widest, AGE_MAX_LEN);
}

#[test]
fn counters_group_their_thousands() {
    let l = L10n::new().expect("baked en-GB data should load");
    let grouped = |n| render(|w| l.write_grouped(w, n));

    assert_eq!(grouped(0), "0");
    assert_eq!(grouped(999), "999");
    assert_eq!(grouped(1_000), "1,000");
    assert_eq!(grouped(8_423), "8,423");
    assert_eq!(grouped(-67), "-67");
    assert_eq!(grouped(1_234_567), "1,234,567");
    // A `u32` counter at its maximum still fits the widest slot it is drawn in.
    assert_eq!(grouped(i64::from(u32::MAX)), "4,294,967,295");
}

#[test]
fn day_counts_are_pluralised_by_rule() {
    let l = L10n::new().expect("baked en-GB data should load");

    assert_eq!(l.plural_days(1), PluralCategory::One);
    assert_eq!(l.plural_days(0), PluralCategory::Other);
    assert_eq!(l.plural_days(3), PluralCategory::Other);

    assert_eq!(l.days_unit(1), "day");
    assert_eq!(l.days_unit(0), "days");
    assert_eq!(l.days_unit(21), "days");
}

#[test]
fn the_upper_sink_only_touches_ascii_letters() {
    let l = L10n::new().expect("baked en-GB data should load");

    let mut out = String::new();
    l.write_date_line(&mut Upper::new(&mut out), at(2026, 9, 30, 12, 0));
    assert_eq!(out, "WED 30 SEPT");

    // Digits, separators and the panel's middle dot pass through unchanged.
    let mut punctuation = String::new();
    let _ = write!(Upper::new(&mut punctuation), "8,423 \u{b7} caf\u{e9}");
    assert_eq!(punctuation, "8,423 \u{b7} CAF\u{e9}");
}
