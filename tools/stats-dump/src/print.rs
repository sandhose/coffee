//! Records as JSON lines, and the summary of a ring.

use core::fmt::Write as _;

use coffee_core::history::History;
use coffee_core::record::{Flags, RecordView, Ring, care_kind};
use coffee_core::time;
use jura_protocol::stats::{MAINTENANCE_KINDS, product_name_ef562};

/// One record. The prefix fields are named as in `POST /v1/events`.
pub fn record(ring: Ring, view: RecordView<'_>, history: &History) -> String {
    let prefix = view.prefix();
    let mut out = format!(
        r#"{{"ring":"{}","local":{},"boot":{},"flags":{},"t":{},"total":{}"#,
        ring.as_str(),
        json_date(date(view, history)),
        prefix.boot_id,
        prefix.flags.bits(),
        prefix.time,
        prefix.total
    );
    match ring {
        Ring::Events => event(&mut out, view),
        Ring::Baseline | Ring::Hourly => baseline(&mut out, view),
    }
    out.push('}');
    out
}

fn event(out: &mut String, view: RecordView<'_>) {
    let approx = view.prefix().flags.contains(Flags::APPROX);
    let _ = write!(out, r#","approx":{approx}"#);
    if let Some(entry) = view.product_deltas().next() {
        let _ = write!(
            out,
            r#","code":{},"name":"{}","n":{}"#,
            entry.code,
            name(entry.code),
            entry.delta
        );
    }
    optional(out, "ml", view.brew_volume_ml());
    optional(out, "strength", view.brew_strength());
    optional(
        out,
        "dur",
        view.brew_timing().and_then(|t| t.duration_secs()),
    );
}

fn baseline(out: &mut String, view: RecordView<'_>) {
    optional(out, "machine", view.machine_serial());
    optional(out, "reset_reason", view.reset_reason());
    if view.has_absolute_counters() {
        let counters: Vec<_> = view
            .absolute_counters()
            .map(|c| format!(r#""{}":{}"#, c.code, c.count))
            .collect();
        let _ = write!(out, r#","counters":{{{}}}"#, counters.join(","));
    }
    if let Some(care) = view.care() {
        let _ = write!(out, r#","care":{care:?}"#);
    }
    if let Some(minute) = view.anchor_unix_minute() {
        let anchor = json_date(Some(i64::from(minute) * 60));
        let _ = write!(out, r#","anchor":{anchor}"#);
    }
}

fn optional(out: &mut String, key: &str, value: Option<impl core::fmt::Display>) {
    if let Some(value) = value {
        let _ = write!(out, r#","{key}":{value}"#);
    }
}

fn name(code: u8) -> String {
    let name = match care_kind(code) {
        Some(kind) => Some(MAINTENANCE_KINDS[kind]),
        None => product_name_ef562(code),
    };
    name.map_or_else(|| format!("0x{code:02x}"), str::to_owned)
}

/// Unix seconds of the record's completion, through the anchors `history` knows.
fn date(view: RecordView<'_>, history: &History) -> Option<i64> {
    history.date_record(view.prefix(), view.brew_timing()).0
}

/// A quoted ISO 8601 date in the machine's time zone, or `null`.
fn json_date(unix: Option<i64>) -> String {
    let Some(unix) = unix else {
        return "null".into();
    };
    let c = time::local(unix);
    format!(
        "\"{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+{:02}:00\"",
        c.year, c.month, c.day, c.hour, c.minute, c.second, c.offset_hours
    )
}

/// How many records a ring holds and the time they span.
pub fn summary(ring: Ring, views: &[RecordView<'_>], items: usize, history: &History) -> String {
    let span = |views: &[RecordView<'_>]| {
        let dates: Vec<i64> = views.iter().filter_map(|v| date(*v, history)).collect();
        match (dates.iter().min(), dates.iter().max()) {
            (Some(&first), Some(&last)) => {
                format!("{} to {}", json_date(Some(first)), json_date(Some(last)))
            }
            _ => "no date".to_owned(),
        }
    };
    let mut out = format!(
        "{}: {} records, {}",
        ring.as_str(),
        views.len(),
        span(views)
    );
    if items > views.len() {
        let _ = write!(out, ", {} unreadable", items - views.len());
    }
    if ring == Ring::Baseline {
        let snapshots: Vec<_> = views
            .iter()
            .copied()
            .filter(|v| v.has_absolute_counters())
            .collect();
        let _ = write!(
            out,
            "; {} with counters, {}",
            snapshots.len(),
            span(&snapshots)
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cover_products_care_and_the_unknown() {
        assert_eq!(
            [name(3), name(0x82), name(0x7f)],
            ["Coffee", "descaling", "0x7f"]
        );
    }
}
