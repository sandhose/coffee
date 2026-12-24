//! Replays one production run of the board through the signal filters.
//!
//! `fixtures/signals-2026-12.txt` is everything the board pushed from
//! 2026-12-07 to 2026-12-24, in `seq` order: `<unix> <bit> <0|1>` for an alert
//! edge, `<unix> <status>` for a status. The masks are rebuilt from the edges;
//! edges of one poll share a second.

use coffee_core::brew::Brew;
use coffee_core::care::Programme;
use coffee_core::clock::Uptime;
use coffee_core::push::report::Reporter;
use coffee_core::push::service::ServiceHold;
use coffee_core::push::signal::AlertEdges;

const SIGNALS: &str = include_str!("fixtures/signals-2026-12.txt");

/// The alert masks of the run, one per poll that changed something.
fn masks() -> Vec<(u32, u64)> {
    let mut masks: Vec<(u32, u64)> = Vec::new();
    let mut mask = 0u64;
    for line in SIGNALS.lines() {
        let mut fields = line.split(' ');
        let at = fields.next().unwrap().parse().unwrap();
        let bit = fields.next().unwrap().parse::<u8>();
        let (Ok(bit), Some(level)) = (bit, fields.next()) else {
            continue;
        };
        mask = match level {
            "1" => mask | 1 << bit,
            _ => mask & !(1 << bit),
        };
        match masks.last_mut() {
            Some((last, value)) if *last == at => *value = mask,
            _ => masks.push((at, mask)),
        }
    }
    masks
}

/// The edges [`AlertEdges`] reports for the run after `filter`.
fn edges(mut filter: impl FnMut(u64) -> u64) -> Vec<(u32, u8, bool)> {
    let mut alerts = AlertEdges::new();
    masks()
        .into_iter()
        .flat_map(|(at, mask)| {
            alerts
                .observe(filter(mask))
                .map(move |(bit, on)| (at, bit, on))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn of_bit(edges: &[(u32, u8, bool)], bit: u8) -> Vec<(u32, bool)> {
    edges
        .iter()
        .filter(|(_, b, _)| *b == bit)
        .map(|(at, _, on)| (*at, *on))
        .collect()
}

/// The machine asked for each service once and got both on 2026-12-23. Its
/// alert bits fell 12 and 14 times, and both are reported clear once at the
/// start of the run.
#[test]
fn each_service_request_is_one_incident() {
    let raw = edges(|mask| mask);
    let mut hold = ServiceHold::new();
    let held = edges(|mask| hold.observe(mask));

    let falls = |bit| of_bit(&raw, bit).iter().filter(|(_, on)| !on).count();
    assert_eq!((falls(33), falls(34)), (13, 15));
    assert_eq!(
        of_bit(&held, 33),
        [
            (1_796_643_365, false),
            (1_797_242_773, true),
            (1_798_040_603, false)
        ]
    );
    // The bit fell 22 s earlier, while the machine was still heating up.
    assert_eq!(
        of_bit(&held, 34),
        [
            (1_796_643_365, false),
            (1_796_978_560, true),
            (1_798_041_209, false)
        ]
    );
    for bit in (0..64).filter(|bit| ![33, 34].contains(bit)) {
        assert_eq!(of_bit(&held, bit), of_bit(&raw, bit), "bit {bit}");
    }
}

/// Of the 45 sessions that ended for more than a minute, the two on 2026-12-07
/// at 15:59 and 2026-12-22 at 14:54 ended with the machine still on.
#[test]
fn switch_offs_are_told_from_dropouts() {
    let masks = masks();
    let mut reporter = Reporter::<12>::new();
    let ends = SIGNALS.lines().filter_map(|l| l.strip_suffix(" away"));
    let (off, on): (Vec<u32>, Vec<u32>) = ends.map(|at| at.parse().unwrap()).partition(|&at| {
        let (_, mask) = masks.iter().rfind(|(seen, _)| *seen <= at).unwrap();
        reporter.alerts(Uptime::ZERO, *mask);
        reporter.session_ended(Brew::Idle, Programme::Idle)
    });
    assert_eq!(off.len(), 43);
    assert_eq!(on, [1_796_655_554, 1_797_947_679]);
}
