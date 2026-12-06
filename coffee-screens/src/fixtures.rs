//! One plausible, richly populated view per screen, for anything that draws
//! this crate without a machine in the room.
//!
//! Behind the `fixtures` feature, off by default, so the firmware image never
//! carries a byte of it. Pure `core` — no allocator, no dependency the crate
//! did not already have — because a fixture is only ever a struct literal with
//! coherent numbers in it.
//!
//! # These are the harness's vocabulary
//!
//! Every host-side consumer of this crate names its output after what it finds
//! here: `coffee-preview`'s gallery writes one PNG per fixture and its render
//! tests assert one property per fixture. That makes this module the shared
//! noun list between a screen and the pictures of it, and it is fair game to
//! extend — a new screen state worth looking at is a new function here,
//! named for the state rather than for whatever bug prompted it, and both the
//! gallery and the tests pick it up as soon as the catalogue in
//! `coffee_preview::screens` does.
//!
//! # Coherent, not random
//!
//! Each fixture's numbers are meant to add up: the busy dashboard's hour row
//! sums to its own `today`, its weekday profile is a co-working kitchen's
//! rather than noise, and its ticker's timestamps run backwards from
//! [`NOW_UNIX`] in the order the ring stores them. A fixture whose fields
//! contradicted each other would make every picture of it a picture of a bug
//! that does not exist.
//!
//! # The one lint waived here
//!
//! The crate root denies `clippy::large_stack_frames` because a screen module
//! runs on an embassy task with a fixed stack and a [`View`] is
//! 520 bytes. A *fixture* runs on a host, once, at the top of a `main` or a
//! test — and its whole job is to hand back one of those structs by value, so
//! the frame the lint is counting is the return value it was asked for. The
//! waiver is scoped to this module and travels with the feature that gates it.

#![allow(
    clippy::large_stack_frames,
    reason = "a fixture's frame is the view it returns, and it is only ever \
    built on a host — see this module's docs"
)]

use core::net::{Ipv4Addr, Ipv6Addr};

use coffee_core::brew::{Brew, Phase};
use coffee_core::clock::Uptime;
use coffee_core::history::{TICKER_LEN, TickerEntry, WeekdayStat};
use coffee_core::reader::{Family, Health, Id, RECENT, Scan, Seen, State};
use coffee_core::record::{CARE_CODE_BASE, STRENGTH_UNKNOWN};
use coffee_core::snapshot::MachineId;
use heapless::String;

use crate::view::{
    BREWING_TITLE, Band, BrewingView, CARE_TITLE, CareKind, CareStep, CareView, Cell, NFC_TITLE,
    Network, NfcView, ProvisioningView, SETUP_TITLE, STATUS_TITLE, SetupReason, Status, StatusView,
    View,
};

/// Which pixel-art scene a brewing fixture is drawn with.
///
/// The screen's own enum rather than a harness copy of it: a fixture picks a
/// scene by picking the `since` that selects it (see [`brewing`]), so the two
/// cannot drift.
pub use crate::brewing::Scene;
/// What the coffee is going into, and the mapping a fixture's product code
/// reaches it through. Re-exported for the same reason [`Scene`] is: a harness
/// naming a picture after the cup in it should be naming the screen's own cup.
pub use crate::brewing::{Vessel, vessel_of};

// -- the instant everything is measured from ---------------------------------

/// Wall clock every fixture renders at: Friday 7 August 2026, 14:24 UTC.
///
/// A Friday afternoon: it puts the dashboard's weekday marker in
/// the middle of its row rather than at an end, leaves seven hours of the hour
/// row in the future, and gives the ticker somewhere to have come from.
///
/// UTC, and chosen so that it is 16:24 local —[`coffee_core::time`]'s
/// CET/CEST rule puts August two hours ahead, and every hour a screen prints
/// or buckets is a local one. Picking the UTC value the other way round would
/// have left the hour row's live column two hours behind the clock in the
/// band, which is a discrepancy a reader would rightly read as a bug.
pub const NOW_UNIX: i64 = 1_786_112_640;

/// Uptime every fixture renders at: nine days and an hour.
///
/// Long enough that every age on every screen has room to be a real number
/// rather than a clamp, and that the board can plausibly have a week of
/// history behind it.
pub const NOW: Uptime = Uptime::from_secs(9 * 86_400 + 3_600);

/// An [`Uptime`] `secs` before [`NOW`].
const fn ago(secs: u64) -> Uptime {
    Uptime::from_secs(NOW.as_secs() - secs)
}

// -- the band ----------------------------------------------------------------

/// The band as every healthy fixture wears it: a machine in range, a clock, a
/// decent link.
pub fn band(title: Option<&'static str>) -> Band {
    Band::of(title, true, Some(12), Some(NOW_UNIX), 3, false)
}

/// The band with everything it reports gone: no machine since well over an
/// hour ago, no clock, no link.
///
/// What the top of the glass looks like when the screen underneath it should
/// not be believed.
pub fn band_lost(title: Option<&'static str>) -> Band {
    Band::of(title, false, Some(4_820), None, 0, false)
}

// -- the dashboard -----------------------------------------------------------

/// A busy Friday in a co-working kitchen: a week of history behind it, a full
/// ticker, two alerts and a full-looking hour row.
///
/// The dense end of what this screen ever has to lay out, which is what makes
/// it the one to look at when a caption moves: every region is occupied, so
/// anything that grows collides visibly instead of quietly using the space
/// nobody had filled.
///
/// It is also the fixture that exercises the two things about today the week
/// row has to get right at once: `gap_hours` is non-zero, so the card's caption
/// has a hole to name, and `today` is higher than any weekday average behind
/// it — 31 against a typical Friday's 23 — so today's live column takes the
/// row's ceiling and every average beside it is drawn against today rather than
/// today clipping against them. A record day is the case that would go wrong
/// silently, so it is the case the busy picture holds.
pub fn dashboard_busy() -> View {
    View {
        band: band(None),
        // `empty_grounds` (bit 2, blocking) and `decalc_alert` (bit 33,
        // advisory): one of each weight, and in that order, so the badge strip
        // is drawn with its urgency ordering actually exercised.
        alerts: (1 << 2) | (1 << 33),
        machine_total: Some(11_482),
        today: Some(31),
        gap_hours: 2,
        observed_hours: 15,
        // Four figures and a group separator, sharing the hour row's summary
        // with a busiest-hour caption: the widest that row ever gets.
        volume_today_ml: Some(1_845),
        this_week: Some(120),
        since_descale: Some(412),
        weekdays: WEEKDAYS_KITCHEN,
        // Friday.
        weekday: Some(4),
        hours: HOURS_BUSY,
        ticker: ticker_busy(),
    }
}

/// The co-working kitchen's weekday profile: a working week that dips towards
/// Friday and all but stops at the weekend.
///
/// Averages of 22, 26, 28, 24, 23, 4 and 2, every weekday sampled at least
/// twice — so the week row calls itself typical — and the whole of it under
/// [`dashboard_busy`]'s 31 brews today, which is what makes that fixture a
/// picture of a record day rather than of an ordinary one.
///
/// Shared by the two dashboards that have a week behind them, because they are
/// the same kitchen on two different Fridays: a fixture whose history changed
/// with the day being looked at would be two kitchens wearing one profile.
const WEEKDAYS_KITCHEN: [WeekdayStat; 7] = [
    WeekdayStat {
        days: 6,
        total: 132,
    },
    WeekdayStat {
        days: 6,
        total: 156,
    },
    WeekdayStat {
        days: 6,
        total: 168,
    },
    WeekdayStat {
        days: 6,
        total: 144,
    },
    WeekdayStat {
        days: 5,
        total: 115,
    },
    WeekdayStat { days: 5, total: 20 },
    WeekdayStat { days: 5, total: 10 },
];

/// Today's hours for [`dashboard_busy`], summing to its `today`.
///
/// Two unobserved hours in the small ones (the board was off its network),
/// then an office's morning peak, then the hour we are in with nothing in it
/// yet. Everything from 17:00 has not happened.
///
/// Thirty-one brews across them, which is the sum the card prints and the height
/// today's own column on the week row is drawn at — see [`dashboard_busy`] for
/// why that number is a record.
const HOURS_BUSY: [Cell; 24] = {
    let mut hours = [Cell::Future; 24];
    hours[0] = Cell::Count(0);
    hours[1] = Cell::Count(0);
    hours[2] = Cell::Count(0);
    hours[3] = Cell::Gap;
    hours[4] = Cell::Gap;
    hours[5] = Cell::Count(0);
    hours[6] = Cell::Count(0);
    hours[7] = Cell::Count(1);
    hours[8] = Cell::Count(5);
    hours[9] = Cell::Count(8);
    hours[10] = Cell::Count(4);
    hours[11] = Cell::Count(3);
    hours[12] = Cell::Count(2);
    hours[13] = Cell::Count(4);
    hours[14] = Cell::Count(2);
    hours[15] = Cell::Count(2);
    hours[16] = Cell::Count(0);
    hours
};

/// A full ticker for [`dashboard_busy`], newest first, running backwards from
/// [`NOW_UNIX`].
///
/// Carries one of everything the entry formatter can be handed: a plain
/// product, a doubled product, an approximate delta, a maintenance code and a
/// product this firmware has no name for — plus a mix of `volume_ml` and of
/// strength, since only a live-watched brew ever carries either, and a
/// live-watched one may still have a volume and no beans in it (hot water).
fn ticker_busy() -> [Option<TickerEntry>; TICKER_LEN] {
    /// One entry, `secs` before [`NOW_UNIX`]. `half_beans` is the protocol's own
    /// unit (beans × 2), summed across the brew's shots.
    fn entry(
        secs: u64,
        code: u8,
        delta: u8,
        approx: bool,
        volume_ml: Option<u16>,
        half_beans: u8,
    ) -> Option<TickerEntry> {
        Some(TickerEntry {
            at_unix: Some(NOW_UNIX - secs as i64),
            uptime: ago(secs),
            code,
            delta,
            approx,
            volume_ml,
            strength_half_beans: half_beans,
        })
    }

    /// What an entry nothing measured carries, spelled out at the call sites
    /// below so that "unknown" never looks like a strength of 255.
    const UNKNOWN: u8 = STRENGTH_UNKNOWN;

    let mut ticker = [None; TICKER_LEN];
    // Espresso, live-watched: a volume and 4 beans behind it.
    ticker[0] = entry(360, 0x02, 1, false, Some(45), 8);
    ticker[1] = entry(1_140, 0x12, 1, false, None, UNKNOWN); // 2 Espressi, tracked off the status bits
    ticker[2] = entry(2_220, 0x03, 2, true, None, UNKNOWN); // Coffee, x2, approximate (reconciled, never measured)
    // Ristretto at a half-bean setting: 3.5 beans, the half on the glass.
    ticker[3] = entry(4_320, 0x01, 1, false, Some(25), 7);
    ticker[4] = entry(5_640, CARE_CODE_BASE + 4, 1, false, None, UNKNOWN); // coffee rinse, no volume ever
    // Espresso Doppio, live-watched: two shots at 4 beans, so 8 beans of
    // grounds — the case the done beat and this line have to agree about.
    ticker[5] = entry(6_780, 0x30, 1, false, Some(90), 16);
    // Hotwater Portion, watched: millilitres, and no beans in it at all.
    ticker[6] = entry(9_960, 0x0D, 1, false, Some(200), UNKNOWN);
    ticker[7] = entry(12_240, 0x77, 1, false, None, UNKNOWN); // no name for this one
    ticker
}

/// The same kitchen on a quiet Friday it watched all of: no unobserved hour, no
/// alert, nine brews.
///
/// The counterpart to [`dashboard_busy`], and it is here for the two states that
/// fixture cannot show at the same time as being busy:
///
/// - A day with no hole in it. `gap_hours` is zero, so the card's caption is
///   the unhedged "brews today" — the wording every other dashboard fixture
///   hides. Short reboots do not make gap hours, so this is the *ordinary* face
///   of the card and the busy one is the exception; both want a picture.
/// - A live column below its own average. Nine brews against a typical
///   Friday's 23, so today's column on the week row is a short bar in the middle
///   of tall ones, which is the other half of what shared scaling has to look
///   right doing.
///
/// It is also the only dashboard with an empty alert strip, so the footer is
/// drawn here with nothing but the ticker line and the lifetime figure on it —
/// the state the footer spends most of its life in.
pub fn dashboard_watched_day() -> View {
    let mut hours = [Cell::Future; 24];
    let mut hour = 0;
    // Every hour up to the one we are in was watched, and most of them counted
    // nothing: a row of stubs with a working morning in the middle of it.
    while hour <= 16 {
        hours[hour] = Cell::Count(0);
        hour += 1;
    }
    hours[7] = Cell::Count(1);
    hours[8] = Cell::Count(2);
    hours[9] = Cell::Count(2);
    hours[10] = Cell::Count(1);
    hours[12] = Cell::Count(1);
    hours[13] = Cell::Count(1);
    hours[14] = Cell::Count(1);

    let mut ticker = [None; TICKER_LEN];
    ticker[0] = Some(TickerEntry {
        at_unix: Some(NOW_UNIX - 7_500),
        uptime: ago(7_500),
        code: 0x03,
        delta: 1,
        approx: false,
        volume_ml: Some(120),
        strength_half_beans: 7,
    });
    ticker[1] = Some(TickerEntry {
        at_unix: Some(NOW_UNIX - 11_400),
        uptime: ago(11_400),
        code: 0x02,
        delta: 1,
        approx: false,
        volume_ml: Some(45),
        strength_half_beans: 8,
    });

    View {
        band: band(None),
        alerts: 0,
        machine_total: Some(11_509),
        // Nine, and the hour row above sums to it.
        today: Some(9),
        gap_hours: 0,
        // The whole of today so far: seventeen local hours, 00:00 through the
        // 16:00 we are in.
        observed_hours: 17,
        volume_today_ml: Some(640),
        this_week: Some(98),
        since_descale: Some(438),
        weekdays: WEEKDAYS_KITCHEN,
        weekday: Some(4),
        hours,
        ticker,
    }
}

/// The first afternoon in a kitchen: the machine's own lifetime counter and
/// almost nothing else.
///
/// The state the dashboard is hardest to get right in, because every
/// breakdown on it needs days to fill and this one has hours — so it is the
/// fixture that shows whether the screen's first-day face actually says
/// something.
pub fn dashboard_day_one() -> View {
    let mut hours = [Cell::Future; 24];
    let mut hour = 0;
    while hour <= 16 {
        hours[hour] = if hour < 13 { Cell::Gap } else { Cell::Count(0) };
        hour += 1;
    }
    hours[14] = Cell::Count(2);
    hours[15] = Cell::Count(1);
    hours[16] = Cell::Count(1);

    let mut ticker = [None; TICKER_LEN];
    ticker[0] = Some(TickerEntry {
        at_unix: Some(NOW_UNIX - 900),
        uptime: ago(900),
        code: 0x03,
        delta: 1,
        approx: false,
        // Live-watched: the board saw this brew happen.
        volume_ml: Some(120),
        strength_half_beans: 6,
    });
    ticker[1] = Some(TickerEntry {
        at_unix: Some(NOW_UNIX - 3_300),
        uptime: ago(3_300),
        code: 0x02,
        delta: 1,
        approx: false,
        // Tracked off the status bits, so nothing measured it.
        volume_ml: None,
        strength_half_beans: STRENGTH_UNKNOWN,
    });

    View {
        band: band(None),
        alerts: 0,
        // Known from the very first BLE refresh, which is the point of the
        // field: this screen is not all dashes on day one.
        machine_total: Some(9_311),
        today: Some(4),
        gap_hours: 13,
        observed_hours: 4,
        // Four cups, one of them measured: thirteen unobserved hours means the
        // rest were reconciled out of the counters, which measured nothing. The
        // lower bound this figure always is, here at its most visible — and the
        // small, separator-less form of it.
        volume_today_ml: Some(120),
        this_week: Some(4),
        // Nothing has been seen to move yet.
        since_descale: None,
        weekdays: [WeekdayStat { days: 0, total: 0 }; 7],
        weekday: Some(4),
        hours,
        ticker,
    }
}

// -- the status screen -------------------------------------------------------

/// A board with nothing wrong with it: dual stack with an IPv6 default route,
/// talking to a machine, history healthy, every refusal counter at zero.
///
/// The row of zeros is the good state, and the screen shows it anyway, so a
/// reader knows what the counters look like when they are fine.
pub fn status_healthy() -> StatusView {
    StatusView {
        band: band(Some(STATUS_TITLE)),
        hostname: "coffee",
        ssid: Some("kitchen"),
        network: DUAL_STACK,
        rssi: Some(-58),
        system: Some(Status {
            label: "connected",
            alarming: false,
        }),
        machine: Some(MachineId {
            article: 15154,
            machine: 1042,
            serial: 30871,
            addr: [0x2c, 0xf7, 0xf1, 0x3b, 0x9a, 0x40],
        }),
        publish_age: Some(12),
        version: "0.1.0",
        build_id: "9f3c1ad",
        ota: "confirmed",
        slot: Some("app0"),
        synced: true,
        sync_age: Some(410),
        boots: 7,
        heap_used: 71 * 1024,
        heap_total: 128 * 1024,
        health: "healthy",
        pushes: 4_812,
        push_errors: 0,
        implausible_deltas: 0,
        implausible_buckets: 0,
        dropped_events: 0,
        epoch_breaks: 0,
    }
}

/// The same board having a bad morning: no Wi-Fi link (so no address of
/// either family), no machine, no clock sync, a degraded history and every
/// refusal counter off zero.
///
/// One fixture rather than five because the screen's job here is to be read at
/// a glance by somebody who already knows something is wrong, and what that
/// reader needs is for all of it to fit at once.
pub fn status_faulty() -> StatusView {
    StatusView {
        band: band_lost(Some(STATUS_TITLE)),
        hostname: "coffee",
        ssid: Some("kitchen"),
        network: Network::default(),
        rssi: None,
        system: Some(Status {
            label: "degraded",
            alarming: true,
        }),
        machine: None,
        publish_age: Some(4_820),
        version: "0.1.0",
        build_id: "9f3c1ad",
        ota: "pending",
        slot: Some("app1"),
        synced: false,
        sync_age: None,
        boots: 41,
        heap_used: 119 * 1024,
        heap_total: 128 * 1024,
        health: "degraded",
        pushes: 51_204,
        push_errors: 318,
        implausible_deltas: 12,
        implausible_buckets: 3,
        dropped_events: 96,
        epoch_breaks: 2,
    }
}

/// The healthy board's network: a SLAAC address whose interface identifier is
/// the EUI-64 of its MAC, so every group is long — the common worst case.
const DUAL_STACK: Network = Network {
    associated: true,
    ipv4: Some(Ipv4Addr::new(10, 67, 12, 84)),
    gateway: Some(Ipv4Addr::new(10, 67, 12, 1)),
    ipv6: Some(Ipv6Addr::new(
        0x2a01, 0xcb08, 0x08a4, 0xe200, 0x2ef7, 0xf1ff, 0xfe3b, 0x9a40,
    )),
    ipv6_route: true,
};

/// A global IPv6 address and no IPv6 default route: what the stack looked like
/// when it dropped the router's route but kept the address. The badge goes
/// solid; everything else is healthy.
pub fn status_no_v6_route() -> StatusView {
    StatusView {
        network: Network {
            ipv6_route: false,
            ..DUAL_STACK
        },
        ..status_healthy()
    }
}

/// An IPv4-only network: a lease, and no router advertising a prefix.
pub fn status_ipv4_only() -> StatusView {
    StatusView {
        network: Network {
            ipv6: None,
            ipv6_route: false,
            ..DUAL_STACK
        },
        ..status_healthy()
    }
}

/// The widest thing every NETWORK and BLE value can say, to check nothing
/// collides with its label: four-digit IPv6 groups in the face's widest
/// glyphs, three-digit IPv4 octets, and the largest machine identity.
pub fn status_widest() -> StatusView {
    StatusView {
        network: Network {
            associated: true,
            ipv4: Some(Ipv4Addr::new(222, 222, 222, 222)),
            gateway: Some(Ipv4Addr::new(222, 222, 222, 220)),
            ipv6: Some(Ipv6Addr::new(
                0x2606, 0x4700, 0x9999, 0x8888, 0xbbbb, 0xdddd, 0x9999, 0x8888,
            )),
            ipv6_route: true,
        },
        band: Band::of(
            Some(STATUS_TITLE),
            true,
            Some(12),
            Some(NOW_UNIX),
            coffee_core::label::signal_bars(Some(-100)),
            false,
        ),
        rssi: Some(-100),
        machine: Some(MachineId {
            article: u16::MAX,
            machine: u16::MAX,
            serial: u16::MAX,
            addr: [0xff; 6],
        }),
        ..status_healthy()
    }
}

// -- the card reader's screen ------------------------------------------------

/// A card on the reader right now: a chip it recognises, still held, with a
/// full ring of others behind it.
pub fn nfc_presented() -> NfcView {
    let mut recent = [None; RECENT];
    recent[0] = Some(Seen {
        family: Family::TypeA,
        id: Id::new(&[0x04, 0x9b, 0x2c, 0x7a, 0x51, 0x38, 0x80]),
        count: 14,
        at: ago(2),
    });
    recent[1] = Some(Seen {
        family: Family::TypeA,
        id: Id::new(&[0x88, 0x04, 0x1f, 0xc3]),
        count: 6,
        at: ago(940),
    });
    recent[2] = Some(Seen {
        family: Family::Felica,
        id: Id::new(&[0x01, 0x2e, 0x3f, 0x40, 0x5a, 0x6b, 0x7c, 0x8d]),
        count: 2,
        at: ago(5_400),
    });
    recent[3] = Some(Seen {
        family: Family::TypeB,
        id: Id::new(&[0xa1, 0xb2, 0xc3, 0xd4]),
        count: 1,
        at: ago(21_600),
    });

    NfcView {
        band: band(Some(NFC_TITLE)),
        reader: State {
            health: Health::Ready {
                version: 1,
                revision: 6,
            },
            last: Some(Scan {
                family: Family::TypeA,
                id: Id::new(&[0x04, 0x9b, 0x2c, 0x7a, 0x51, 0x38, 0x80]),
                atqa: Some(0x0044),
                sak: Some(0x00),
                label: Some("NTAG21x"),
                // A set of chips that answer anticollision identically, so the
                // screen has to say the name is a guess — which is the one
                // thing on this screen worth a picture.
                certain: false,
                at: ago(2),
            }),
            holding: true,
            recent,
            scans: 128,
            errors: 1,
        },
        now: NOW,
    }
}

/// A reader that is not talking: the chip never answered, nothing has ever
/// been scanned, and the error counter is the only thing moving.
///
/// The empty end of this screen, and the one that has to stay honest — a
/// silent chip and a chip that is still starting up are different facts.
pub fn nfc_reader_dead() -> NfcView {
    NfcView {
        band: band(Some(NFC_TITLE)),
        reader: State {
            health: Health::Absent,
            last: None,
            holding: false,
            recent: [None; RECENT],
            scans: 0,
            errors: 19,
        },
        now: NOW,
    }
}

// -- the setup screen --------------------------------------------------------

/// The URL the second QR code carries, spelling [`AP_ADDRESS`].
///
/// The firmware's `net::AP_URL` repeated here rather than reached for: this
/// crate does not depend on the firmware, and a fixture that encoded a
/// different payload would be a picture of a code nobody's phone would follow
/// to the same page.
pub const AP_URL: &str = "http://10.67.31.1/";

/// The hotspot's address, as [`AP_URL`] spells it.
pub const AP_ADDRESS: Ipv4Addr = Ipv4Addr::new(10, 67, 31, 1);

/// The hotspot's passphrase, i.e. what the join code encodes.
pub const AP_PASSPHRASE: &str = "pour-me-a-cup";

/// A board that has never been given a network.
pub fn provisioning_no_credentials() -> ProvisioningView {
    provisioning(SetupReason::NoCredentials, None)
}

/// A board that has a network and cannot reach it.
///
/// The reason with something to print: the honesty line names the SSID it
/// cannot join, which is the difference between this screen and its sibling.
pub fn provisioning_unreachable() -> ProvisioningView {
    provisioning(SetupReason::Unreachable, Some("kitchen"))
}

/// The setup screen for a reason and the SSID that reason knows about.
fn provisioning(reason: SetupReason, ssid: Option<&'static str>) -> ProvisioningView {
    let mut ap_ssid: String<32> = String::new();
    let _ = ap_ssid.push_str("coffee-setup");

    ProvisioningView {
        // No clock and no link: a board in provisioning has neither, and a
        // band that claimed otherwise would be the screen contradicting the
        // reason printed under it.
        band: Band::of(Some(SETUP_TITLE), false, None, None, 0, false),
        reason,
        ssid,
        ap_ssid,
        hostname: "coffee",
        ap_passphrase: AP_PASSPHRASE,
        ap_address: AP_ADDRESS,
    }
}

// -- the brewing screen ------------------------------------------------------

/// Ticks in one cycle of the brewing screen's indeterminate animation, as a
/// harness counts them.
///
/// [`crate::view`]'s own constant, re-exported here because a harness sweeping
/// the animation has to know how long a cycle is and should not be told twice.
pub const BEATS: u32 = crate::view::BREW_BEATS as u32;

/// Which face the brewing stage is being asked to wear.
///
/// The two arms of `brewing::stage_of`, named so a harness can ask for one:
/// the machine's PROGRESS payload carries a percentage and the stage draws a
/// gauge, or it does not and the stage draws a cup.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BrewVariant {
    /// A percentage and a volume: the payload was there.
    Measured,
    /// No number at all — a brew tracked off the status bits alone.
    Blind,
}

impl BrewVariant {
    /// A short name, for a filename or a test's failure message.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Measured => "measured",
            Self::Blind => "blind",
        }
    }

    /// Both of them, for a harness that sweeps.
    pub const ALL: [Self; 2] = [Self::Measured, Self::Blind];
}

/// How far along the brew is, as the screen is told.
///
/// [`Phase`] plus the terminal state that is not a phase at all: `Done` is its
/// own [`Brew`] variant, and the stage it draws (a full bar, or a full cup
/// with no stream) is a face neither of the four phases produces.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BrewStage {
    /// Running, in this phase.
    Active(Phase),
    /// Finished within the linger window: the celebration.
    Done,
}

impl BrewStage {
    /// A short name, for a filename or a test's failure message.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Active(Phase::Grinding) => "grinding",
            Self::Active(Phase::Heating) => "heating",
            Self::Active(Phase::Pouring) => "pouring",
            Self::Active(Phase::Finishing) => "finishing",
            Self::Done => "done",
        }
    }

    /// Whether the percentage argument to [`brewing`] can reach the glass at
    /// all.
    ///
    /// It cannot once the brew is over: [`Brew::Done`] carries no percentage,
    /// so a harness sweeping percentages has nothing to sweep here and one
    /// picture is the whole of this state.
    pub const fn takes_percent(self) -> bool {
        matches!(self, Self::Active(_))
    }

    /// All five, for a harness that sweeps.
    pub const ALL: [Self; 5] = [
        Self::Active(Phase::Grinding),
        Self::Active(Phase::Heating),
        Self::Active(Phase::Pouring),
        Self::Active(Phase::Finishing),
        Self::Done,
    ];
}

/// Which drink a brewing fixture asks the machine for.
///
/// Product codes out of the EF562 table, chosen so that the set covers every
/// [`Vessel`] once — and then the doppio, which shares the espresso's cup and
/// differs only in what its numbers do over time (see
/// [`Vessel::Demitasse`]).
///
/// A code rather than a vessel because that is what the wire carries and what
/// [`Brew`] holds: a fixture that named a shape would be a fixture that could
/// not be wrong about the mapping, which is exactly the thing worth a picture.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BrewProduct {
    /// `0x02` — a demitasse.
    Espresso,
    /// `0x12` — two of them, filling together.
    TwoEspressi,
    /// `0x03` — the mug, which is also what a brew with no product code gets.
    Coffee,
    /// `0x2d` — the tall glass.
    GreenTea,
    /// `0x0c` — the carafe.
    Pot,
    /// `0x30` — a demitasse again, poured into twice.
    Doppio,
}

impl BrewProduct {
    /// Every one of them, for a harness that sweeps.
    pub const ALL: [Self; 6] = [
        Self::Espresso,
        Self::TwoEspressi,
        Self::Coffee,
        Self::GreenTea,
        Self::Pot,
        Self::Doppio,
    ];

    /// The code the machine would report.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Espresso => 0x02,
            Self::TwoEspressi => 0x12,
            Self::Coffee => 0x03,
            Self::GreenTea => 0x2d,
            Self::Pot => 0x0c,
            Self::Doppio => 0x30,
        }
    }

    /// A short name, for a filename or a test's failure message.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Espresso => "espresso",
            Self::TwoEspressi => "two-espressi",
            Self::Coffee => "coffee",
            Self::GreenTea => "green-tea",
            Self::Pot => "pot",
            Self::Doppio => "doppio",
        }
    }

    /// The cup this one comes in.
    #[must_use]
    pub const fn vessel(self) -> Vessel {
        vessel_of(Some(self.code()))
    }

    /// What the machine would report for each of this product's shots, in
    /// half-bean units (value = beans × 2), as [`Brew::Done`] carries them.
    ///
    /// Not one value for all six: the done beat prints the two summed, and the
    /// cases that can go wrong there are exactly the ones this set spreads out —
    /// a single shot (`4 beans`), two of them (`8 beans`, which must not read as
    /// one shot's setting), a half-bean grind (`3.5 beans`, the half), and a
    /// drink with no beans in it at all (nothing printed, beside a volume that
    /// still is).
    ///
    /// A pair carries shot 1 alone: byte 4 is only believed on the doppio
    /// ([`jura_protocol::stats::strength2_is_genuine_ef562`]), so `(Some, Some)`
    /// on 0x12 would paint a state the tracker cannot produce.
    #[must_use]
    pub const fn shots(self) -> (Option<u8>, Option<u8>) {
        match self {
            Self::Espresso => (Some(8), None),
            Self::TwoEspressi => (Some(8), None),
            Self::Doppio => (Some(8), Some(8)),
            Self::Coffee => (Some(7), None),
            // Hot water: the strength does not apply, which the payload says
            // with the same `0xff` a missing reading uses.
            Self::GreenTea => (None, None),
            Self::Pot => (Some(12), None),
        }
    }
}

/// The percentages worth a picture: both ends and three points between.
///
/// Zero and one hundred because they are where a gauge's own geometry breaks
/// if it is going to (an empty fill, a fill flush against its track), and the
/// deciles between because the payload rounds to them.
pub const PERCENTS: [u8; 5] = [0, 10, 40, 70, 100];

/// The brewing screen, for one point of the scene x variant x stage x
/// percentage x beat space.
///
/// `beat` selects where the indeterminate animation is in its [`BEATS`]-tick
/// cycle. It is not a field — [`BrewingView::beat`] derives it from the
/// elapsed time — so this picks an elapsed time that lands on it: twenty
/// seconds (a whole number of cycles) plus the beat.
///
/// `scene` is not a field either, for the same reason: the screen picks it off
/// the millisecond the brew started on ([`Scene::for_brew`]), so this asks for
/// one by starting the brew on a millisecond that selects it — see
/// [`starting_on`].
///
/// `percent` is ignored for [`BrewVariant::Blind`], whose whole definition is
/// that there is no number, and for [`BrewStage::Done`], which carries none;
/// [`BrewStage::takes_percent`] is how a caller avoids asking for the same
/// picture five times.
///
/// `product` is ignored for [`BrewVariant::Blind`] too, and for the same kind
/// of reason: a brew tracked off the status bits has no code either, so a blind
/// fixture is always drawn with the default mug. It is what picks the cup on
/// the stage, and it is the *same* code at every stage of one fixture — a brew
/// that changed drink halfway through the celebration would be a picture of
/// something the machine cannot do.
pub fn brewing(
    scene: Scene,
    variant: BrewVariant,
    product: BrewProduct,
    stage: BrewStage,
    percent: u8,
    beat: u32,
) -> BrewingView {
    let elapsed = 20 + u64::from(beat % BEATS);
    let since = starting_on(scene, elapsed);

    let brew = match (variant, stage) {
        (BrewVariant::Measured, BrewStage::Active(phase)) => Brew::Active {
            since,
            phase,
            product: Some(product.code()),
            percent: Some(percent),
            dispensed_ml: Some(u16::from(percent) * TARGET_ML / 100),
            target_ml: Some(TARGET_ML),
        },
        // A product code is what makes the finished stage draw a full bar
        // rather than a cup: it is the field only a PROGRESS-driven brew has.
        // Measured means PROGRESS was watching, so the measurements are real
        // too — the same [`TARGET_ML`] the active stage was dispensing towards,
        // ground at whatever this product's shots asked for ([`BrewProduct::shots`]),
        // and doubled for a pair, because the step figures are per-cup and the
        // tracker multiplies exactly as the machine's own total counter does.
        (BrewVariant::Measured, BrewStage::Done) => Brew::Done {
            since,
            at: NOW,
            product: Some(product.code()),
            volume_ml: Some(
                TARGET_ML * u16::from(jura_protocol::stats::cup_count_ef562(product.code())),
            ),
            strength: product.shots().0,
            strength2: product.shots().1,
        },
        (BrewVariant::Blind, BrewStage::Active(phase)) => Brew::Active {
            since,
            phase,
            product: None,
            percent: None,
            dispensed_ml: None,
            target_ml: None,
        },
        // Blind means the status bits only: nothing here was ever measured.
        (BrewVariant::Blind, BrewStage::Done) => Brew::Done {
            since,
            at: NOW,
            product: None,
            volume_ml: None,
            strength: None,
            strength2: None,
        },
    };

    BrewingView {
        band: band(Some(BREWING_TITLE)),
        brew,
        now: NOW,
    }
}

/// The step volume the measured fixtures dispense towards: a double espresso's
/// 60 ml, so the figures row has two-digit numbers on both sides of its slash.
const TARGET_ML: u16 = 60;

/// An [`Uptime`] `elapsed` seconds before [`NOW`] that [`Scene::for_brew`]
/// reads as `scene`.
///
/// [`ago`] would do for the seconds, but every uptime it builds is a whole
/// second and the gallery rotates on the *millisecond* — so every fixture
/// would come out as the first scene. This rolls the start back by up to
/// [`Scene::COUNT`] milliseconds until the residue is the one asked for, which
/// is under a second and therefore leaves `elapsed` (and with it the beat, and
/// every figure on the glass) exactly where the caller put it.
///
/// The arithmetic is written against [`Scene::COUNT`], so a new member of the
/// gallery needs nothing here, and every harness sweep downstream is a loop
/// over [`Scene::ALL`] rather than a list somebody has to remember to extend.
const fn starting_on(scene: Scene, elapsed: u64) -> Uptime {
    let base = NOW.as_millis() - elapsed * 1000;
    let back = (base % Scene::COUNT + Scene::COUNT - scene.index()) % Scene::COUNT;
    Uptime::from_millis(base - back)
}

// -- the care screen ---------------------------------------------------------

/// The maintenance screen, for one point of the kind x step x clock space.
///
/// `beat` is a tick count rather than a frame index, because that is what the
/// screen is handed: [`CareView::frame`](crate::view::CareView::frame) and
/// [`CareView::blink`](crate::view::CareView::blink) divide it down, and a
/// harness sweeping the animation should be sweeping the thing the firmware
/// actually increments.
pub fn care(
    kind: CareKind,
    step: CareStep,
    elapsed_secs: u32,
    eta_secs: Option<u32>,
    beat: u32,
) -> CareView {
    CareView {
        band: band(Some(CARE_TITLE)),
        kind,
        step,
        elapsed_secs,
        eta_secs,
        beat,
    }
}

/// A descale a quarter of an hour in, with a guess at the rest of it.
///
/// The ordinary case, and the one to look at when a figure moves: both the
/// elapsed time and the ETA have something to say, which is the only state of
/// this screen where the two lines are read against each other.
pub fn care_descaling_solution() -> CareView {
    care(
        CareKind::Descaling,
        CareStep::Solution,
        14 * 60,
        Some(26 * 60),
        0,
    )
}

/// The same descale, stopped dead waiting for somebody to empty the tray.
///
/// No ETA, because there is nothing to estimate: the machine will wait as long
/// as it is left waiting. What the caption says instead is the whole reason
/// this state has a fixture.
pub fn care_descaling_waiting() -> CareView {
    care(
        CareKind::Descaling,
        CareStep::TrayAndWater,
        21 * 60,
        None,
        4,
    )
}

/// A clean on its last leg: three steps behind it and the rinse running.
pub fn care_cleaning_rinse() -> CareView {
    care(CareKind::Cleaning, CareStep::Rinse, 9 * 60, Some(90), 2)
}

/// A programme the machine has not named yet, in its first seconds.
///
/// Two things this is the picture of: the longest headline the screen ever
/// sets, and the one moment the big figure is words rather than a number.
pub fn care_unknown_started() -> CareView {
    care(CareKind::Unknown, CareStep::Solution, 0, None, 1)
}

/// A descale that has finished, with the checklist all ticked.
pub fn care_done() -> CareView {
    care(CareKind::Descaling, CareStep::Done, 27 * 60, None, 6)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asking for a scene gets that scene, and costs the fixture nothing else.
    ///
    /// The property [`starting_on`] exists for: a fixture that selected a
    /// scene by moving the clock a whole second would be a fixture whose beat,
    /// elapsed seconds and animation frame all moved with it.
    #[test]
    fn a_fixture_lands_on_the_scene_it_asked_for() {
        for scene in Scene::ALL {
            for beat in 0..BEATS {
                for stage in BrewStage::ALL {
                    for variant in BrewVariant::ALL {
                        let view = brewing(scene, variant, BrewProduct::Coffee, stage, 40, beat);
                        assert_eq!(view.scene(), scene, "{} beat {beat}", stage.name());
                        assert_eq!(view.beat(), beat, "{} beat {beat}", stage.name());
                        assert_eq!(view.elapsed(), 20 + u64::from(beat));
                    }
                }
            }
        }
    }

    /// Two fixtures differing only in their scene are two different screens.
    ///
    /// Every *pair* of scenes, not two of them: the gate the firmware skips a
    /// repaint on is [`BrewingView::content`](crate::view::BrewingView::content),
    /// so two gallery members that hashed alike would be a brew that kept
    /// drawing the scene it started with after a reboot picked the other one.
    #[test]
    fn the_scene_reaches_the_content_hash() {
        let stage = BrewStage::Active(Phase::Pouring);
        for (index, scene) in Scene::ALL.into_iter().enumerate() {
            for other in Scene::ALL.into_iter().skip(index + 1) {
                let first = brewing(scene, BrewVariant::Measured, PRODUCT, stage, 40, 0);
                let second = brewing(other, BrewVariant::Measured, PRODUCT, stage, 40, 0);
                assert_ne!(
                    first.content(),
                    second.content(),
                    "{} and {} are the same screen",
                    scene.name(),
                    other.name()
                );
            }
        }
    }

    /// The product a fixture asks for, for the tests that vary something else.
    const PRODUCT: BrewProduct = BrewProduct::Coffee;

    /// Two fixtures differing only in their product are two different screens.
    ///
    /// The gate the firmware skips a repaint on is
    /// [`BrewingView::content`](crate::view::BrewingView::content), and the
    /// product is in it, so a vessel drawn *from* the product is covered too:
    /// a shape derived from a hashed field needs nothing hashed of its own.
    #[test]
    fn the_product_reaches_the_content_hash() {
        let stage = BrewStage::Active(Phase::Pouring);
        for pair in BrewProduct::ALL.windows(2) {
            let first = brewing(Scene::Clawd, BrewVariant::Measured, pair[0], stage, 40, 0);
            let second = brewing(Scene::Clawd, BrewVariant::Measured, pair[1], stage, 40, 0);
            assert_ne!(
                first.content(),
                second.content(),
                "{} and {} are the same screen",
                pair[0].name(),
                pair[1].name()
            );
        }
        // Including once it is over: `Done` carries the code too, so the
        // celebration is held in the cup the coffee was made in.
        let first = brewing(
            Scene::Clawd,
            BrewVariant::Measured,
            PRODUCT,
            BrewStage::Done,
            0,
            0,
        );
        let second = brewing(
            Scene::Clawd,
            BrewVariant::Measured,
            BrewProduct::Pot,
            BrewStage::Done,
            0,
            0,
        );
        assert_ne!(first.content(), second.content());
    }

    /// Both of the dashboard's quantitative arrivals reach the gate the firmware
    /// skips a repaint on: today's millilitres, and a ticker line's bean count.
    ///
    /// The absent arms are in here too, because they are the ones a hash can
    /// miss: `None` (no clock) and `Some(0)` (a day nothing measured) draw the
    /// same caption as each other, and a gate that folded neither in would leave
    /// yesterday's figure on the glass through the midnight that cleared it.
    #[test]
    fn todays_volume_and_a_lines_beans_reach_the_content_hash() {
        let measured = dashboard_busy().content();

        let mut absent = dashboard_busy();
        absent.volume_today_ml = None;
        let mut nothing_measured = dashboard_busy();
        nothing_measured.volume_today_ml = Some(0);
        let mut other = dashboard_busy();
        other.volume_today_ml = Some(1_846);
        for (name, view) in [
            ("no clock", absent),
            ("nothing measured", nothing_measured),
            ("one more millilitre", other),
        ] {
            assert_ne!(
                measured,
                view.content(),
                "today's volume ({name}) does not reach the hash"
            );
        }

        let mut unknown = dashboard_busy();
        let mut stronger = dashboard_busy();
        for (view, half_beans) in [(&mut unknown, STRENGTH_UNKNOWN), (&mut stronger, 9)] {
            let entry = view.ticker[0].as_mut().expect("the fixture's newest line");
            assert_eq!(entry.strength_half_beans, 8, "the line under test moved");
            entry.strength_half_beans = half_beans;
        }
        assert_ne!(measured, unknown.content(), "an unknown strength must show");
        assert_ne!(measured, stronger.content(), "half a bean must show");
    }

    /// Every vessel is asked for by at least one fixture, and the doppio shares
    /// the espresso's.
    #[test]
    fn the_products_cover_every_vessel() {
        for vessel in Vessel::ALL {
            assert!(
                BrewProduct::ALL.iter().any(|p| p.vessel() == vessel),
                "no fixture asks for a {}",
                vessel.name()
            );
        }
        assert_eq!(BrewProduct::Doppio.vessel(), BrewProduct::Espresso.vessel());
        assert_eq!(BrewProduct::Coffee.vessel(), Vessel::Mug);
    }

    /// A blind brew has no product, so it has no vessel to choose with.
    #[test]
    fn a_blind_fixture_is_drawn_in_the_default_mug() {
        for product in BrewProduct::ALL {
            let view = brewing(
                Scene::Clawd,
                BrewVariant::Blind,
                product,
                BrewStage::Active(Phase::Pouring),
                40,
                0,
            );
            let Brew::Active { product: code, .. } = view.brew else {
                panic!("an active fixture is not active");
            };
            assert_eq!(code, None, "{} leaked into a blind brew", product.name());
            assert_eq!(vessel_of(code), Vessel::Mug);
        }
    }

    /// Each status fixture shows the network state it is named for, and an
    /// address losing its route is a different screen, not the same one.
    #[test]
    fn the_status_fixtures_cover_each_network_state() {
        use crate::view::NetworkState;

        assert_eq!(status_healthy().network.state(), NetworkState::DualStack);
        assert_eq!(
            status_no_v6_route().network.state(),
            NetworkState::NoIpv6Route
        );
        assert_eq!(status_ipv4_only().network.state(), NetworkState::Ipv4Only);
        assert_eq!(status_faulty().network.state(), NetworkState::Offline);
        assert_ne!(status_healthy().content(), status_no_v6_route().content());
    }
}
