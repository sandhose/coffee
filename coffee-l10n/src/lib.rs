//! Every human-readable date, time, age and number the panel draws.
//!
//! One locale, en-GB, formatted by ICU4X against the baked data in `data/`.
//! The point is not multilingualism — there is exactly one panel and it hangs
//! in one kitchen — it is that CLDR knows things a hand-rolled table does not:
//! that en-GB abbreviates September as `Sept` and no other month with four
//! letters, that its short relative-time unit is `hr` and not `h`, that its
//! group separator is a comma, and that `1 day` and `2 days` are a plural rule
//! rather than an `if`. The tables this replaced got two of those wrong.
//!
//! # What stays in [`coffee_core::time`]
//!
//! All of it except the strings. ICU4X deliberately ships no timezone
//! transition rules, so the CET/CEST engine, the civil-calendar conversions,
//! the ISO week numbers and every bucketing rule remain there and remain
//! host-tested there. This crate takes unix seconds, asks that engine for the
//! local wall clock, and renders it — the seam is one function call wide.
//!
//! # Cost
//!
//! Measured on `riscv32imac-unknown-none-elf`, release, fat LTO: about 62 KiB
//! of `.text` and 6 KiB of `.rodata`, no heap allocation at construction *or*
//! at formatting time, and 1.8 KiB for the [`L10n`] value itself. Two things
//! keep it there and both are load-bearing:
//!
//! * every sink is `&mut dyn core::fmt::Write`, never a generic `W: Write` —
//!   the panel writes into `heapless::String`s of six different capacities and
//!   a generic sink monomorphises the whole formatting stack once per width
//!   (+20 KiB, measured);
//! * `default-features = false` on every `icu_*` dependency, which is what
//!   turns off `compiled_data`.
//!
//! # Regenerating `data/`
//!
//! The baked provider is committed, not built. It is generated from an ICU4X
//! checkout (the `icu4x-datagen` binary is not published with the `unstable`
//! feature that `try_new_unstable` needs):
//!
//! ```sh
//! cargo run --release -p icu4x-datagen --features unstable -- \
//!     --format baked \
//!     --pretty \
//!     --use-separate-crates \
//!     --no-internal-fallback \
//!     --deduplication none \
//!     --attribute-filter 'numbering_system=/^latn$/' \
//!     --locales en-GB \
//!     --markers \
//!         DatetimeNamesDayperiodV1 \
//!         DatetimeNamesMonthGregorianV1 \
//!         DatetimeNamesWeekdayV1 \
//!         DatetimePatternsDateGregorianV1 \
//!         DatetimePatternsTimeV1 \
//!         DecimalDigitsV1 \
//!         DecimalSymbolsV1 \
//!         PluralsCardinalV1 \
//!         ShortDayRelativeV1 \
//!         ShortHourRelativeV1 \
//!         ShortMinuteRelativeV1 \
//!     --out <this crate>/data
//! ```
//!
//! Every flag earns its place. `--no-internal-fallback` drops the locale
//! fallback machinery, which a single-locale build can never reach;
//! `--deduplication none` keeps each marker self-contained (with one locale
//! there is nothing to deduplicate against, and the flag stops datagen from
//! emitting the cross-locale indirection anyway); the attribute filter drops
//! every numbering system but Latin digits, which is most of what `decimal`
//! would otherwise weigh; `--use-separate-crates` makes the generated code
//! name `icu_datetime::…` rather than a rolled-up `icu::…` facade we do not
//! depend on.
//!
//! Changing the locale here is not a one-line change: the exact-output tests
//! in `tests/` are written against en-GB and are what would catch it. That is
//! the point of them — [`L10n::new`] fails loudly if the data does not carry
//! the locale the code asks for, and the tests fail loudly if it carries a
//! different one.

#![no_std]
#![warn(missing_docs)]

// `alloc` is not optional: ICU4X's data structures own `Cow`s, and the
// firmware's `esp_alloc::heap_allocator!` is what satisfies this. Nothing here
// allocates at runtime — see the module docs.
extern crate alloc;

use core::fmt::Write;

use coffee_core::time;
use fixed_decimal::Decimal;
use icu_calendar::{Date, Gregorian};
use icu_datetime::fieldsets;
use icu_datetime::{FixedCalendarDateTimeFormatter, NoCalendarFormatter};
use icu_decimal::DecimalFormatter;
use icu_decimal::options::DecimalFormatterOptions;
use icu_experimental::relativetime::RelativeTimeFormatter;
use icu_experimental::relativetime::options::{Numeric, RelativeTimeFormatterOptions};
use icu_locale_core::locale;
use icu_plurals::PluralRules;
use icu_time::Time;
use writeable::Writeable;

pub use icu_plurals::PluralCategory;

mod baked {
    // The generated provider. `impl_data_provider!` is what the `data/mod.rs`
    // preamble hands out; it wires every marker in `data/` onto one type.
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/data/mod.rs"));

    /// The single-locale (en-GB) baked data provider.
    pub struct Provider;
    impl_data_provider!(Provider);
}

/// Construction failed because `data/` does not carry what the code asked for.
///
/// Deliberately opaque and deliberately not `Display`: on the device this is
/// unreachable in a correctly built image (the tests construct an [`L10n`] on
/// every run), so the only thing a caller can usefully do with it is refuse to
/// boot the screen.
#[derive(Debug)]
pub struct LoadError;

/// The longest string [`L10n::write_ago`] can produce: `999 days ago`.
///
/// The ages on the panel share a slot about twelve characters wide, which is
/// what the saturation in `write_ago` exists to respect.
pub const AGE_MAX_LEN: usize = 12;

/// The longest string [`L10n::write_date_line`] can produce: `Wed 25 Sept`.
///
/// Eleven, not ten: en-GB's abbreviation for September is `Sept`, alone among
/// the twelve. The hand-rolled table this replaced said `SEP`.
pub const DATE_LINE_MAX_LEN: usize = 11;

/// Exactly what [`L10n::write_clock_hhmm`] always writes: `14:32`.
pub const CLOCK_LEN: usize = 5;

/// Every formatter the panel needs, built once and kept for the life of the
/// display task.
///
/// Construction parses the baked patterns and costs about 1.8 KiB of the value
/// itself; formatting through it costs nothing but the output. Build one, hand
/// out `&L10n`.
pub struct L10n {
    clock: NoCalendarFormatter<fieldsets::T>,
    date: FixedCalendarDateTimeFormatter<Gregorian, fieldsets::MDE>,
    rel_min: RelativeTimeFormatter,
    rel_hour: RelativeTimeFormatter,
    rel_day: RelativeTimeFormatter,
    decimal: DecimalFormatter,
    plurals: PluralRules,
}

impl L10n {
    /// Load every formatter from the baked en-GB data.
    ///
    /// Fails only if `data/` and this code disagree — a missing marker or a
    /// locale that is not the one asked for. That is a build-time fact, not a
    /// runtime one, which is why the firmware may `expect` it.
    pub fn new() -> Result<Self, LoadError> {
        let p = &baked::Provider;
        // Not `Copy`, and every `Preferences` argument below wants its own
        // borrow — hence `(&loc).into()` rather than moving it in once.
        let loc = locale!("en-GB");

        // en-GB's CLDR default hour cycle is already H (0-23), so `hm()` alone
        // yields `14:32`; no `-u-hc-h23` extension and no data for one.
        let clock = NoCalendarFormatter::try_new_unstable(p, (&loc).into(), fieldsets::T::hm())
            .map_err(|_| LoadError)?;

        // MDE = month, day, weekday. `medium()`, not `short()`: the short
        // length is all-numeric (`Sun 09/08`), and this line is read as words.
        let date = FixedCalendarDateTimeFormatter::try_new_unstable(
            p,
            (&loc).into(),
            fieldsets::MDE::medium(),
        )
        .map_err(|_| LoadError)?;

        // `Numeric::Always` keeps `1 day ago` instead of promoting it to
        // `yesterday`: the panel's ages are a measurement beside a clock, and
        // `yesterday` reads as a different kind of claim.
        //
        // The options struct is `#[non_exhaustive]`, so it can only be built
        // through `Default` and then assigned.
        let mut opts = RelativeTimeFormatterOptions::default();
        opts.numeric = Numeric::Always;
        let rel_min = RelativeTimeFormatter::try_new_short_minute_unstable(p, (&loc).into(), opts)
            .map_err(|_| LoadError)?;
        let rel_hour = RelativeTimeFormatter::try_new_short_hour_unstable(p, (&loc).into(), opts)
            .map_err(|_| LoadError)?;
        let rel_day = RelativeTimeFormatter::try_new_short_day_unstable(p, (&loc).into(), opts)
            .map_err(|_| LoadError)?;

        let decimal = DecimalFormatter::try_new_unstable(
            p,
            (&loc).into(),
            DecimalFormatterOptions::default(),
        )
        .map_err(|_| LoadError)?;

        let plurals =
            PluralRules::try_new_cardinal_unstable(p, (&loc).into()).map_err(|_| LoadError)?;

        Ok(Self {
            clock,
            date,
            rel_min,
            rel_hour,
            rel_day,
            decimal,
            plurals,
        })
    }

    /// Local time of day as `14:32` — 24-hour, zero-padded, no seconds.
    ///
    /// Zero-padded because the string is drawn in a proportional face at a
    /// fixed anchor, and `9:05` against `09:05` would move the whole right-hand
    /// cluster of the status bar by a glyph every morning. en-GB's own pattern
    /// happens to agree.
    pub fn write_clock_hhmm(&self, w: &mut dyn Write, unix: i64) {
        let civil = time::local(unix);
        // `Civil` is already range-checked by construction; the fallback exists
        // so this function cannot panic on a value the calendar rejects.
        let t = Time::try_new(civil.hour, civil.minute, 0, 0).unwrap_or(Time::start_of_day());
        let _ = self.clock.format(&t).write_to(w);
    }

    /// The local date as `Sun 9 Aug` — weekday, day, month, day before month.
    ///
    /// Day-of-month unpadded: this one is read as a word, not aligned against
    /// anything.
    pub fn write_date_line(&self, w: &mut dyn Write, unix: i64) {
        let civil = time::local(unix);
        let Ok(d) = Date::try_new_gregorian(civil.year, civil.month, civil.day) else {
            // Unreachable for any `Civil` the time module produces; writing
            // nothing beats writing `???`, which is what the table did.
            return;
        };
        let _ = self.date.format(&d).write_to(w);
    }

    /// How long ago something happened, in one short phrase: `now`,
    /// `5 min ago`, `3 hr ago`, `2 days ago`.
    ///
    /// One unit, never two, always the coarsest that fits — the panel refreshes
    /// a few times an hour, so a second unit would be precision the display
    /// does not have.
    ///
    /// Anything under a minute is `now`: CLDR has no zero form for a past
    /// relative time and would render `in 0 min`, so that case is ours. Days
    /// saturate at 999 ([`AGE_MAX_LEN`]) — past the point where the number
    /// means anything and inside the slot it is drawn in.
    pub fn write_ago(&self, w: &mut dyn Write, secs: u64) {
        if secs < 60 {
            let _ = w.write_str("now");
            return;
        }
        let (formatter, count) = if secs < 3_600 {
            (&self.rel_min, secs / 60)
        } else if secs < 86_400 {
            (&self.rel_hour, secs / 3_600)
        } else {
            (&self.rel_day, (secs / 86_400).min(999))
        };
        // Negative is what makes it the past tense. Every branch above is
        // bounded by 999, so the conversion cannot be the thing that fails.
        let count = i64::try_from(count).unwrap_or(999);
        let _ = formatter.format(Decimal::from(-count)).write_to(w);
    }

    /// A counter with its thousands separated: `8,423`, `1,234,567`, `-67`.
    ///
    /// `i64` rather than the `u32` every caller has, so that one
    /// monomorphisation covers both the counters and any future signed delta
    /// without a lossy cast at the call site.
    pub fn write_grouped(&self, w: &mut dyn Write, n: i64) {
        let _ = self.decimal.format(&Decimal::from(n)).write_to(w);
    }

    /// Cardinal plural category for a count of days — `1 day` against
    /// `0 days` / `2 days`.
    ///
    /// The panel's only plural. Returned rather than applied because the two
    /// call sites put the noun in different sentences.
    pub fn plural_days(&self, n: u32) -> PluralCategory {
        self.plurals.category_for(n)
    }

    /// `day` or `days`, the common shape of [`plural_days`](Self::plural_days).
    pub fn days_unit(&self, n: u32) -> &'static str {
        match self.plural_days(n) {
            PluralCategory::One => "day",
            _ => "days",
        }
    }
}

/// A [`Write`] sink that ASCII-uppercases everything on its way through.
///
/// The panel's caption face draws the band's date line and the chart labels in
/// small caps, which is what keeps them from reading as body text — a style
/// choice that predates ICU4X and outlives it. CLDR gives sentence case
/// (`Sun 9 Aug`), so the case is applied here rather than asked for.
///
/// ASCII-only on purpose: en-GB's month names, weekday names, digits and
/// separators are all ASCII, and a locale where they are not would want a real
/// case mapping (and the data for it) rather than this.
pub struct Upper<'w> {
    inner: &'w mut dyn Write,
}

impl<'w> Upper<'w> {
    /// Wrap a sink.
    pub fn new(inner: &'w mut dyn Write) -> Self {
        Self { inner }
    }
}

impl Write for Upper<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for ch in s.chars() {
            self.inner.write_char(ch.to_ascii_uppercase())?;
        }
        Ok(())
    }
}
