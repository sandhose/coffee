//! The view models: one flat, `Copy`-friendly snapshot per screen, and the
//! `content()` that folds each into a single number a caller can gate a
//! refresh on.
//!
//! Every struct here keeps the same promise: every field is on the glass,
//! and nothing on the glass comes from anywhere else. `content()` is that
//! equivalence made checkable — see the crate docs.

use core::net::{Ipv4Addr, Ipv6Addr};

use coffee_core::brew::Brew;
use coffee_core::care::{Kind, Step};
use coffee_core::clock::Uptime;
use coffee_core::history::{Detail, Summary, TICKER_LEN, TickerEntry, WeekdayStat};
use coffee_core::reader::{Health, State};
use coffee_core::snapshot::MachineId;
use coffee_core::time::{self, SECS_PER_HOUR};
use heapless::String;

use crate::brewing::Scene;

// -- the view model ----------------------------------------------------------

/// The inverted band across the top, which every screen wears.
///
/// The one part of the glass that is the same on all of them: it is what says
/// how much the rest of the screen can be trusted (is there a machine, is there
/// a clock, is there a network), and that question does not change because the
/// reader pressed a button. [`crate::band`] paints it.
#[derive(Clone, Copy)]
pub struct Band {
    /// A short screen name at the head of the left cluster, or `None` on the
    /// dashboard — which needs no label, being what the panel shows by
    /// default.
    pub title: Option<&'static str>,
    /// A machine is in range right now.
    pub connected: bool,
    /// Seconds since the last successful read, when there has ever been one.
    pub machine_age: Option<u64>,
    /// Wall clock, or `None` before the first sync.
    pub now_unix: Option<i64>,
    /// Wi-Fi staircase height, 0-4.
    pub bars: u8,
    /// Whether this image fabricates its data (the firmware's `sim` feature),
    /// which the band says out loud. A field rather than a `cfg!` in
    /// [`crate::band`] — or here — because the band is handed everything it
    /// draws, and a screen module that reads a build flag is a screen module
    /// that cannot be drawn anywhere else.
    pub sim: bool,
}

impl Band {
    /// The band as it looks right now, for `title`.
    ///
    /// `now_unix`, `bars` and `sim` are the three values only the firmware can
    /// answer — the wall clock, the Wi-Fi signal quantised to a staircase
    /// step, and the build's `sim` feature — so the caller supplies them
    /// rather than this reaching for a firmware accessor itself; that is what
    /// keeps this crate free of any firmware global. `connected` and
    /// `machine_age` come the same way, because the caller has already paid a
    /// metrics snapshot for them and hands them in rather than this taking a
    /// second one.
    pub fn of(
        title: Option<&'static str>,
        connected: bool,
        machine_age: Option<u64>,
        now_unix: Option<i64>,
        bars: u8,
        sim: bool,
    ) -> Self {
        Self {
            title,
            connected,
            machine_age,
            now_unix,
            bars,
            sim,
        }
    }

    /// Folds the band into a content hash.
    ///
    /// [`Band::machine_age`] and the *value* of [`Band::now_unix`] stay out,
    /// for the reason [`View::content`] gives: both move every second, and the
    /// band already discloses that it is a render stamp rather than a clock.
    /// The RSSI enters only as [`Band::bars`], i.e. quantised to the staircase
    /// step actually on the glass. [`Band::sim`] stays out for the reason
    /// [`StatusView`]'s two build strings do: it is a compile-time constant,
    /// and hashing one is spelling it out twice.
    fn hash(&self, hash: &mut Fnv) {
        hash.byte(match self.title {
            // The titles are `&'static str` chosen from a closed set here, so
            // their *presence* plus the screen already in the stamp identifies
            // them; hashing the bytes would be spelling out a constant.
            Some(_) => 1,
            None => 0,
        });
        hash.byte(u8::from(self.connected));
        hash.byte(u8::from(self.now_unix.is_some()));
        hash.byte(self.bars);
    }
}

/// What one slot of a bar row turned out to be.
///
/// Three states, not two, because a gap is not a zero: a slot nobody watched
/// and a slot in which nobody brewed are different facts and the screen draws
/// them differently (see [`crate::dashboard`]).
///
/// One type for both of the dashboard's rows — an hour of today, and a weekday
/// of the typical week — because the distinction it carries is the same one in
/// both, and so is the vocabulary of shapes [`crate::dashboard`] draws it with.
/// A reader who has learnt what a hollow box means on the hour row already
/// knows what it means on the week row.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cell {
    /// Not yet: this slot has not happened. Only the hour row has these; every
    /// weekday of a typical week has happened.
    Future,
    /// Unobserved — the machine was out of range, the board was off, or (on the
    /// week row) no such weekday has been recorded yet.
    Gap,
    /// Observed, and this is what it counted (which may be zero).
    Count(u16),
}

/// Everything the screen shows, as one flat `Copy` snapshot.
///
/// Built once per render by the firmware's dashboard builder and never
/// re-read from a lock afterwards.
/// Every field here is on the glass; nothing on the glass comes from anywhere
/// else. That equivalence is what makes a caller's stamp able to gate a whole
/// refresh.
pub struct View {
    /// The band across the top.
    pub band: Band,
    /// Alert bits that have held across two polls *and* are worth a badge.
    /// Always zero while disconnected: a stale alert about a machine we cannot
    /// see is a lie.
    pub alerts: u64,

    /// The machine's own lifetime counter, as last read.
    ///
    /// The one real number this display has from its very first BLE refresh,
    /// and the reason the first day in a kitchen is not a screen full of
    /// dashes: every breakdown below needs days to build, and this needs
    /// seconds. It survives the machine going out of range, because it is a
    /// statement about the counter rather than about right now.
    pub machine_total: Option<u32>,
    /// Brews today, or `None` when no clock or no data can vouch for a number.
    pub today: Option<u16>,
    /// Hours of today that nobody observed. Printed, as the TODAY card's one
    /// hedge: "N h missed".
    pub gap_hours: u8,
    /// Hours of today that somebody did.
    ///
    /// The one field on this struct that is not on the glass: the TODAY card
    /// names [`View::gap_hours`] instead. The builder reads it, because an
    /// absent count with observed hours behind it is a measured zero rather
    /// than an unknown.
    ///
    /// It is in [`View::content`] too, and can never fire a refresh on its own:
    /// the hour it counts becoming observed also flips a [`Cell::Gap`] in
    /// [`View::hours`], which is hashed and on the glass.
    pub observed_hours: u8,
    /// Millilitres measured today, or `None` without a clock to say which day
    /// that is ([`coffee_core::history::Summary::volume_today_ml`]).
    ///
    /// A lower bound, like every count around it: only the brews this board
    /// watched happening measured a volume. Drawn at the right-hand end of the
    /// hour row's summary, beside the busiest hour, and only when it is non-zero
    /// — see [`crate::dashboard`].
    pub volume_today_ml: Option<u32>,
    /// Brews since Monday.
    pub this_week: Option<u16>,
    /// Cups since the last descale, when the counter has been seen to move.
    pub since_descale: Option<u32>,

    /// The typical week, Monday first: what each weekday averages, and over how
    /// many days ([`coffee_core::history::Detail::weekday_profile`]).
    ///
    /// The sample counts travel with the averages because the screen needs
    /// both: a weekday with no days behind it draws as unknown rather than as
    /// zero, and the total across the seven is how much history this board has
    /// — which is what decides whether the row may call itself *typical* at
    /// all, and whether the body draws its first-day face.
    pub weekdays: [WeekdayStat; 7],
    /// Today's column, 0 = Monday, or `None` without a clock.
    pub weekday: Option<usize>,
    /// Today by local hour. The hour we are in is the last one that is not
    /// [`Cell::Future`], so "now" needs no field of its own.
    pub hours: [Cell; 24],
    /// The last few events, newest first (the aggregate stores them the
    /// other way round).
    pub ticker: [Option<TickerEntry>; TICKER_LEN],
}

impl View {
    /// Everything but the parts [`View::fill`] reads out of the full aggregate.
    ///
    /// `alerts` are the badge-worthy bits, held across two polls. `summary` is
    /// `None` before the first one is published.
    #[expect(
        clippy::large_stack_frames,
        reason = "the lint counts unoptimised copies of the array fields; the \
        release frame is about 500 bytes"
    )]
    #[inline(never)]
    pub fn new(
        band: Band,
        alerts: u64,
        machine_total: Option<u32>,
        summary: Option<&Summary>,
    ) -> Self {
        let observed_hours = summary.map_or(0, |s| s.observed_hours_today);
        // A day the board watched and on which nothing was brewed only gets a
        // daily slot at the next local midnight, so on the board's first
        // morning `today` is absent while `observed_hours` already counts real,
        // empty hours. Every observed hour of today is a measured zero (had any
        // of them counted, the slot would exist), so the reading is "nobody
        // brewed, over the hours we watched": the figure is a plain count and
        // the caption carries the day's one hedge (see
        // `dashboard::today_metric` and `today_caption`).
        let today = summary
            .and_then(|s| s.today)
            .or_else(|| (observed_hours > 0).then_some(0));

        Self {
            // Only ever shown while a machine is in range; see [`View::alerts`].
            alerts: if band.connected { alerts } else { 0 },
            machine_total,
            today,
            gap_hours: summary.map_or(0, |s| s.gap_hours_today),
            observed_hours,
            volume_today_ml: summary.and_then(|s| s.volume_today_ml),
            this_week: summary.and_then(|s| s.this_week),
            since_descale: summary.and_then(|s| s.cups_since_care[DESCALE]),
            weekdays: [WeekdayStat::default(); 7],
            weekday: band.now_unix.map(time::local_weekday_index),
            hours: [Cell::Gap; 24],
            ticker: [None; TICKER_LEN],
            band,
        }
    }

    /// Copies the typical week, today's hours and the ticker out of `detail`.
    ///
    /// In place, so that a caller holding `detail` under a lock needs no second
    /// view on its stack.
    #[inline(never)]
    pub fn fill(&mut self, detail: &Detail) {
        // The typical week, straight from the aggregate's own averaging — which
        // divides each weekday by the days that fed it and leaves the ones it
        // has never seen absent. Needs a clock to know which days are which;
        // without one the array stays default, which is "nothing known about
        // any weekday" and is what puts the screen in its first-day face.
        if let Some(unix) = self.band.now_unix {
            self.weekdays = detail.weekday_profile(unix);
            fill_hours(&mut self.hours, detail, unix);
        }
        fill_ticker(&mut self.ticker, detail);
    }

    /// The values on the glass, folded into one number (FNV-1a).
    ///
    /// Omits [`Band::machine_age`] and [`Band::now_unix`]: both change every
    /// second, and letting them into the gate would make it useless. What they
    /// render to is bounded by the caller's own redraw floor instead, which the
    /// "updated HH:MM" stamp on the status bar discloses.
    #[inline(never)]
    pub fn content(&self) -> u64 {
        let mut hash = Fnv::new();
        self.band.hash(&mut hash);
        hash.word(self.alerts);
        hash.word(self.machine_total.map_or(u64::MAX, u64::from));
        hash.word(self.today.map_or(u64::MAX, u64::from));
        hash.byte(self.gap_hours);
        hash.byte(self.observed_hours);
        hash.word(self.volume_today_ml.map_or(u64::MAX, u64::from));
        hash.word(self.this_week.map_or(u64::MAX, u64::from));
        hash.word(self.since_descale.map_or(u64::MAX, u64::from));
        for stat in &self.weekdays {
            hash.byte(stat.days);
            hash.word(u64::from(stat.total));
        }
        hash.word(self.weekday.map_or(u64::MAX, |day| day as u64));
        for cell in &self.hours {
            hash.word(match *cell {
                Cell::Future => u64::MAX,
                Cell::Gap => u64::MAX - 1,
                Cell::Count(count) => u64::from(count),
            });
        }
        for entry in &self.ticker {
            match entry {
                Some(entry) => {
                    hash.byte(entry.code);
                    hash.byte(entry.delta);
                    hash.byte(u8::from(entry.approx));
                    hash.word(entry.at_unix.unwrap_or(0) as u64);
                    hash.word(entry.uptime.as_secs());
                    hash.word(entry.volume_ml.map_or(u64::MAX, u64::from));
                    // The sentinel is a value like any other here, and hashing
                    // the raw byte is what keeps "unknown" distinct from every
                    // real strength without a second branch.
                    hash.byte(entry.strength_half_beans);
                }
                None => hash.byte(0),
            }
        }
        hash.0
    }
}

/// Index of `descaling` in [`jura_protocol::stats::MAINTENANCE_KINDS`] — the
/// one care counter the screen has room for.
const DESCALE: usize = 2;

/// Today by hour, walking the local day's real UTC hour marks — the same walk
/// [`Summary`] does for its observed and gap counts, so the row and the caption
/// beside it can never disagree.
fn fill_hours(hours: &mut [Cell; 24], detail: &Detail, unix: i64) {
    let start = time::local_day_start(unix);
    for (index, cell) in hours.iter_mut().enumerate() {
        let at = start + index as i64 * SECS_PER_HOUR;
        if at > unix {
            *cell = Cell::Future;
            continue;
        }
        let slot = time::heatmap_slot(at);
        let hour = time::utc(at).hour as usize;
        let day = slot.index as usize;
        *cell = match detail.heatmap_cell(day, hour, unix) {
            Some(count) if !detail.is_gap(day, hour) => Cell::Count(u16::from(count)),
            _ => Cell::Gap,
        };
    }
}

/// The ticker, newest first. The aggregate keeps it oldest-first and hands out
/// a plain `Iterator`, so this reverses the copy rather than the iteration.
fn fill_ticker(ticker: &mut [Option<TickerEntry>; TICKER_LEN], detail: &Detail) {
    let mut filled = 0;
    for (slot, entry) in ticker.iter_mut().zip(detail.ticker()) {
        *slot = Some(*entry);
        filled += 1;
    }
    ticker[..filled].reverse();
}

/// What the board says it is doing, as the badge on the status screen needs it.
///
/// The firmware's own system status, flattened to the two things a renderer
/// can use — the wording and whether it is worth a solid pill — so that
/// [`crate::status`] is handed a badge rather than a firmware enum it would
/// have to match on. Both come from the state itself, which is where the
/// wording belongs; this is only the projection that travels to the glass.
#[derive(Clone, Copy)]
pub struct Status {
    /// A short, lowercase name for a human.
    pub label: &'static str,
    /// Whether somebody should do something about it.
    pub alarming: bool,
}

/// The station's link and the addresses it negotiated, as the status screen's
/// NETWORK section draws them.
///
/// `PartialEq` because the display task also compares two of these to decide
/// whether the status screen is worth redrawing, so it has to be exactly the
/// network facts on the glass and nothing finer.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Network {
    /// Whether the station is associated with an access point.
    pub associated: bool,
    /// The DHCPv4 address, or `None` with no lease.
    pub ipv4: Option<Ipv4Addr>,
    /// The lease's default router, or `None` when it names none.
    pub gateway: Option<Ipv4Addr>,
    /// The global (SLAAC) IPv6 address, or `None` without one.
    pub ipv6: Option<Ipv6Addr>,
    /// Whether the stack has an IPv6 default route. Independent of
    /// [`Network::ipv6`]: an address with no route is a state of its own.
    pub ipv6_route: bool,
}

impl Network {
    /// The one-word verdict on the NETWORK heading's badge.
    pub const fn state(&self) -> NetworkState {
        match (self.associated, self.ipv4, self.ipv6) {
            (false, _, _) => NetworkState::Offline,
            (true, None, None) => NetworkState::NoAddress,
            (true, _, Some(_)) if !self.ipv6_route => NetworkState::NoIpv6Route,
            (true, None, Some(_)) => NetworkState::Ipv6Only,
            (true, Some(_), None) => NetworkState::Ipv4Only,
            (true, Some(_), Some(_)) => NetworkState::DualStack,
        }
    }

    fn hash(&self, hash: &mut Fnv) {
        hash.byte(u8::from(self.associated));
        hash.word(self.ipv4.map_or(u64::MAX, |ip| u64::from(ip.to_bits())));
        hash.word(self.gateway.map_or(u64::MAX, |ip| u64::from(ip.to_bits())));
        match self.ipv6 {
            Some(ip) => {
                hash.byte(1);
                hash.bytes(&ip.octets());
            }
            None => hash.byte(0),
        }
        hash.byte(u8::from(self.ipv6_route));
    }
}

/// What [`Network::state`] makes of a [`Network`], worst first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NetworkState {
    /// Not associated with any access point.
    Offline,
    /// Associated, but neither DHCPv4 nor SLAAC has produced an address.
    NoAddress,
    /// A global IPv6 address and no IPv6 default route: the address is
    /// reachable on the LAN only, and outbound IPv6 fails.
    NoIpv6Route,
    /// IPv6 routed, but no DHCPv4 lease. Alarming because IPv4 is the board's
    /// primary path (the scrape target and the DHCP reservation are IPv4).
    Ipv6Only,
    /// A DHCPv4 lease and no global IPv6 address, which is how an IPv4-only
    /// network looks.
    Ipv4Only,
    /// Both families up, IPv6 with a default route.
    DualStack,
}

impl NetworkState {
    /// The badge's wording.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::NoAddress => "no address",
            Self::NoIpv6Route => "no v6 route",
            Self::Ipv6Only => "ipv6 only",
            Self::Ipv4Only => "ipv4 only",
            Self::DualStack => "dual stack",
        }
    }

    /// Whether the badge is solid: somebody should do something about it.
    pub const fn alarming(self) -> bool {
        !matches!(self, Self::Ipv4Only | Self::DualStack)
    }
}

/// Everything the status screen shows, as one flat `Copy` snapshot.
///
/// The same contract [`View`] has — every field is on the glass and nothing on
/// the glass comes from anywhere else — with one documented exception:
/// [`StatusView::version`] and [`StatusView::build_id`] are copied from the
/// firmware's own version and build-id constants, which are compile-time
/// constants, and are left out of [`StatusView::content`] for the same reason
/// [`Band::sim`] is. A constant cannot change between two renders, so putting
/// it through the gate would only be spelling it out twice.
///
/// [`StatusView::implausible_deltas`] and its three neighbours are shown
/// whatever they read, zeros included — see [`crate::status`].
pub struct StatusView {
    /// The band across the top.
    pub band: Band,

    /// The name this board answers to over DHCP and mDNS.
    pub hostname: &'static str,
    /// The network it is configured to join, up or not, or `None` when the
    /// board has no Wi-Fi credentials at all.
    pub ssid: Option<&'static str>,
    /// The station's association and negotiated addresses.
    pub network: Network,
    /// Link strength in dBm, or `None` while the link is down. The staircase
    /// beside it is [`Band::bars`], i.e. the same reading quantised.
    pub rssi: Option<i32>,

    /// What the rest of the firmware last said it was doing, or `None` before
    /// anything has (which cannot outlast `main`'s first line).
    pub system: Option<Status>,
    /// The machine's own identity, once a session has ever published one.
    pub machine: Option<MachineId>,
    /// Seconds since the last accepted counter read.
    pub publish_age: Option<u64>,

    /// The firmware's human-readable version.
    pub version: &'static str,
    /// The build that actually identifies this image.
    pub build_id: &'static str,
    /// What otadata says about the running image.
    pub ota: &'static str,
    /// Which app slot this boot came out of.
    pub slot: Option<&'static str>,
    /// Whether the wall clock has ever been set from the network.
    pub synced: bool,
    /// Seconds since the last SNTP answer.
    pub sync_age: Option<u64>,
    /// Boots since the counter was last lost (i.e. since a power cycle).
    pub boots: u32,
    /// Allocator usage and size, in bytes.
    pub heap_used: usize,
    /// See [`StatusView::heap_used`].
    pub heap_total: usize,
    /// Whether the on-flash history is usable.
    pub health: &'static str,
    /// Records written across all three rings since boot.
    pub pushes: u32,
    /// Failed pushes across all reasons since boot.
    pub push_errors: u32,

    /// Counter movements the aggregates refused as impossible.
    pub implausible_deltas: u32,
    /// Hour buckets refused for the same reason.
    pub implausible_buckets: u32,
    /// Ticker entries dropped because the ring was already full.
    pub dropped_events: u32,
    /// Times the clock moved far enough to break the aggregates' epoch.
    pub epoch_breaks: u32,
}

impl StatusView {
    /// The values on the glass, folded into one number (FNV-1a).
    ///
    /// Quantised where [`View::content`] merely omits, because this screen is
    /// made of numbers that never sit still. Every volatile value enters at
    /// the resolution it is *drawn* at and no finer:
    ///
    /// - the heap in KiB, since that is what the row says and a single
    ///   allocation must not cost a two-second refresh;
    /// - the two ages in minutes, since [`coffee_l10n::L10n::write_ago`] does
    ///   not resolve below one;
    /// - the RSSI only through [`Band::bars`], i.e. the staircase step, so the
    ///   dBm figure beside it is allowed to wobble within its 10 dB band —
    ///   which it does, constantly, on a board nobody has moved.
    ///
    /// The strings are hashed rather than skipped even though they are
    /// effectively constant: they come from the firmware's configuration
    /// store, which a `POST /config` can change under a running board, and the
    /// point of the gate is that it never has to be told what changed.
    ///
    /// The four state fields enter as the wording on the glass rather than as
    /// the discriminant behind it, which is the same projection: every label
    /// this screen can be handed is distinct, so two states can no more
    /// collide here than their discriminants could.
    #[inline(never)]
    pub fn content(&self) -> u64 {
        let mut hash = Fnv::new();
        self.band.hash(&mut hash);

        hash.bytes(self.hostname.as_bytes());
        match self.ssid {
            Some(ssid) => hash.bytes(ssid.as_bytes()),
            None => hash.byte(0xFF),
        }
        self.network.hash(&mut hash);

        hash.bytes(self.system.map_or("", |status| status.label).as_bytes());
        hash.word(match self.machine {
            Some(id) => {
                (u64::from(id.article) << 32) | (u64::from(id.machine) << 16) | u64::from(id.serial)
            }
            None => u64::MAX,
        });
        hash.word(minutes(self.publish_age));

        hash.bytes(self.ota.as_bytes());
        hash.bytes(self.slot.unwrap_or("").as_bytes());
        hash.byte(u8::from(self.synced));
        hash.word(minutes(self.sync_age));
        hash.word(u64::from(self.boots));
        hash.word((self.heap_used / 1024) as u64);
        hash.word((self.heap_total / 1024) as u64);
        hash.bytes(self.health.as_bytes());
        hash.word(u64::from(self.pushes));
        hash.word(u64::from(self.push_errors));

        hash.word(u64::from(self.implausible_deltas));
        hash.word(u64::from(self.implausible_buckets));
        hash.word(u64::from(self.dropped_events));
        hash.word(u64::from(self.epoch_breaks));
        hash.0
    }
}

/// Everything the NFC screen shows, as one flat `Copy` snapshot.
///
/// Thinner than its two siblings because the card reader has already done the
/// work: its [`State`] is designed to be copied whole by a renderer that must
/// never wait on the reader, so this is that copy plus the two things only the
/// display knows — the band, and the instant every age on the screen is
/// measured from.
pub struct NfcView {
    /// The band across the top.
    pub band: Band,
    /// The reader's own published state, copied whole
    /// ([`coffee_core::reader::State`]).
    pub reader: State,
    /// Uptime at render, converted once at the build site, so the hero's age
    /// and the recent list's ages cannot disagree by the microseconds it takes
    /// to compose them.
    pub now: Uptime,
}

impl NfcView {
    /// Seconds since `at`, from this render's single instant.
    pub fn age(&self, at: Uptime) -> u64 {
        self.now.saturating_secs_since(at)
    }

    /// The values on the glass, folded into one number (FNV-1a).
    ///
    /// Quantised where [`StatusView::content`] is, and for the same reason:
    /// every age here is drawn through [`coffee_l10n::L10n::write_ago`], which
    /// does not resolve below a minute, so a minute is the resolution the gate
    /// compares them at. A *new* scan changes the hash whatever the clock says
    /// — the identifier itself is in here — and so does the end of a tag-hold,
    /// which is what makes both halves of the hold reach the glass.
    #[inline(never)]
    pub fn content(&self) -> u64 {
        let mut hash = Fnv::new();
        self.band.hash(&mut hash);

        match self.reader.health {
            Health::Starting => hash.byte(0),
            Health::Absent => hash.byte(1),
            Health::Ready { version, revision } => {
                hash.byte(2);
                hash.byte(version);
                hash.byte(revision);
            }
        }
        hash.word(u64::from(self.reader.scans));
        hash.word(u64::from(self.reader.errors));
        hash.byte(u8::from(self.reader.holding));

        match self.reader.last {
            Some(scan) => {
                hash.byte(1);
                hash.byte(scan.family as u8);
                hash.bytes(scan.id.as_bytes());
                hash.word(scan.atqa.map_or(u64::MAX, u64::from));
                hash.word(scan.sak.map_or(u64::MAX, u64::from));
                hash.bytes(scan.label.unwrap_or("").as_bytes());
                hash.byte(u8::from(scan.certain));
                hash.word(minutes(Some(self.age(scan.at))));
            }
            None => hash.byte(0),
        }

        for entry in &self.reader.recent {
            match entry {
                Some(seen) => {
                    hash.byte(seen.family as u8);
                    hash.bytes(seen.id.as_bytes());
                    hash.word(u64::from(seen.count));
                    hash.word(minutes(Some(self.age(seen.at))));
                }
                None => hash.byte(0xFF),
            }
        }
        hash.0
    }
}

/// Why the setup screen is up, as the screen needs it.
///
/// The firmware's own provisioning reason with the radio's half of the story
/// left behind — the two are the same two cases and always will be, because
/// the question the screen answers ("no credentials" versus "cannot reach the
/// stored network") is the question the firmware enters provisioning on. Its
/// own enum so that [`crate::provisioning`] matches on something that belongs
/// to the glass.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SetupReason {
    /// The board has never been given a network.
    NoCredentials,
    /// It has one and cannot join it.
    Unreachable,
}

/// Everything the setup screen shows, as one flat snapshot.
///
/// Every field is effectively constant for the life of the boot — the reason
/// never changes (provisioning is one-way), both SSIDs are read-only after
/// configuration load, and the hotspot's address and passphrase are
/// constants. It is a view all the same, so that [`crate::provisioning`] is
/// handed its data the way every other screen module is and cannot reach for
/// an accessor mid-paint.
pub struct ProvisioningView {
    /// The band across the top.
    pub band: Band,
    /// Why the hotspot is up. Printed, in words.
    pub reason: SetupReason,
    /// The network the *station* cannot reach, when that is the reason.
    pub ssid: Option<&'static str>,
    /// The hotspot's own name, i.e. what the join QR advertises.
    pub ap_ssid: String<32>,
    /// The name this board answers to, offered as `<hostname>.local` beside
    /// the literal address.
    pub hostname: &'static str,
    /// The hotspot's passphrase.
    pub ap_passphrase: &'static str,
    /// The address the setup page is served on. Formatted here rather than
    /// written out, so the glass cannot disagree with the radio.
    pub ap_address: Ipv4Addr,
}

impl ProvisioningView {
    /// The values on the glass, folded into one number (FNV-1a).
    ///
    /// Constant in practice: once this screen is up the only thing that moves
    /// it is the caller's own redraw floor, so a board sitting in a hallway
    /// waiting to be configured spends three refreshes an hour rather than one
    /// per wake.
    ///
    /// [`ProvisioningView::ap_passphrase`] and
    /// [`ProvisioningView::ap_address`] stay out, for the reason
    /// [`StatusView`]'s two build strings do: they are compile-time constants.
    /// The hostname does not — it comes from the firmware's configuration
    /// store, which a `POST /config` can change under a running board.
    #[inline(never)]
    pub fn content(&self) -> u64 {
        let mut hash = Fnv::new();
        self.band.hash(&mut hash);
        hash.byte(match self.reason {
            SetupReason::NoCredentials => 0,
            SetupReason::Unreachable => 1,
        });
        hash.bytes(self.ssid.unwrap_or("").as_bytes());
        hash.bytes(self.ap_ssid.as_bytes());
        hash.bytes(self.hostname.as_bytes());
        hash.0
    }
}

/// Ticks in one cycle of the brewing screen's indeterminate animation.
///
/// Four. It is in the caller's stamp through [`BrewingView::beat`] and it is
/// what makes the fallback stage move at all — with no percentage to redraw, a
/// frame index is the only thing about the composition that changes.
pub(crate) const BREW_BEATS: u64 = 4;

/// Everything the brewing screen shows, as one flat `Copy` snapshot.
///
/// No builder, for the reason [`NfcView`] has none: the brew tracker publishes
/// a [`Brew`] designed to be rendered, so composing the view is the copy.
/// Nothing behind a lock is read here at all.
pub struct BrewingView {
    /// The band across the top.
    pub band: Band,
    /// The brew being drawn, as the watch last published it.
    pub brew: Brew,
    /// Uptime at render, which every reading on this screen is measured
    /// from — one instant, so the elapsed time and the animation's beat cannot
    /// be derived from two different "now"s. Converted once at the build
    /// site, the way [`NfcView::now`] is.
    pub now: Uptime,
}

impl BrewingView {
    /// How long the brew has been running, in whole seconds — frozen at its
    /// final duration once it is [`Brew::Done`] (see
    /// [`Brew::elapsed_secs`]), which is what makes the celebration say how
    /// long the coffee took rather than how long ago it was.
    pub fn elapsed(&self) -> u64 {
        self.brew.elapsed_secs(self.now).unwrap_or_default()
    }

    /// Which of the gallery's scenes this brew is being told through.
    ///
    /// Not a field, for the reason [`BrewingView::beat`] is not one: it is a
    /// function of the brew this view already carries — the millisecond it
    /// started on, modulo the gallery ([`Scene::of`]) — and a field would be a
    /// second copy of that fact for a builder to get wrong. Every frame of one
    /// coffee therefore lands on the same scene without anything having to
    /// remember which.
    pub fn scene(&self) -> Scene {
        Scene::of(self.brew)
    }

    /// Where the indeterminate animation is in its [`BREW_BEATS`]-tick cycle.
    ///
    /// Derived from the elapsed time rather than counted: [`Brew::Done`]
    /// freezes the elapsed time,
    /// so it freezes the beat too — the finished screen stops moving without
    /// anything having to tell it to.
    pub fn beat(&self) -> u32 {
        (self.elapsed() % BREW_BEATS) as u32
    }

    /// The values on the glass, folded into one number (FNV-1a).
    ///
    /// Leaves the [`Band`] out entirely: a repeat frame refreshes only
    /// [`crate::brewing::draw_window`]'s stage, which does not contain the
    /// band, so a gate that could fire on a band change would promise a redraw
    /// the window cannot deliver.
    ///
    /// Everything inside the stage is here at the resolution it is drawn at:
    /// the variant, the phase word, the percentage, both millilitre counts (or
    /// the finished volume and the bean count, for [`Brew::Done`]), the product
    /// code the caption's name and the stage's vessel both come from, the
    /// elapsed second, the beat — and the scene.
    ///
    /// The scene cannot change inside one brew ([`BrewingView::scene`] is a
    /// function of a `since` that never moves), so it only separates two
    /// different brews that agree on every other field.
    #[inline(never)]
    pub fn content(&self) -> u64 {
        let mut hash = Fnv::new();
        hash.byte(self.scene().index() as u8);
        match self.brew {
            Brew::Idle => hash.byte(0),
            Brew::Active {
                phase,
                product,
                percent,
                dispensed_ml,
                target_ml,
                ..
            } => {
                hash.byte(1);
                hash.bytes(phase.label().as_bytes());
                hash.word(product.map_or(u64::MAX, u64::from));
                hash.word(percent.map_or(u64::MAX, u64::from));
                hash.word(dispensed_ml.map_or(u64::MAX, u64::from));
                hash.word(target_ml.map_or(u64::MAX, u64::from));
            }
            Brew::Done {
                product, volume_ml, ..
            } => {
                hash.byte(2);
                hash.word(product.map_or(u64::MAX, u64::from));
                hash.word(volume_ml.map_or(u64::MAX, u64::from));
                // The bean count as the caption draws it — the sum, not the two
                // shots behind it, which is the resolution rule above applied to
                // the one figure this screen composes rather than prints.
                hash.word(self.brew.strength_half_beans().map_or(u64::MAX, u64::from));
            }
        }
        hash.word(self.elapsed());
        hash.word(u64::from(self.beat()));
        hash.0
    }
}

/// Ticks a frame of the care screen's scene is held for.
///
/// Three, against the panel's one-second tick, so the crane's load and the
/// crew's shovel move about as often as a person glancing at the screen would
/// notice them move. The brewing screen's beat moves every tick because it is
/// watched for thirty seconds; a care programme runs for twenty minutes and
/// a scene that fidgeted for all of them would be twenty minutes of DU
/// residue.
pub(crate) const CARE_TICKS_PER_FRAME: u32 = 3;

/// Frames in one cycle of the care screen's scene.
pub(crate) const CARE_FRAMES: u32 = 3;

/// Everything the care screen shows, as one flat `Copy` snapshot.
///
/// The one view on this panel whose fields are mostly *durations*, and the
/// resolution they are drawn at is minutes — see [`CareView::content`].
#[derive(Clone, Copy)]
pub struct CareView {
    /// The band across the top.
    pub band: Band,
    /// Which programme is running.
    pub kind: Kind,
    /// How far through it the machine is.
    pub step: Step,
    /// Seconds since the programme was first seen.
    pub elapsed_secs: u32,
    /// Roughly how much longer it has to run, or `None` when nobody knows —
    /// which includes every moment the machine is waiting on the operator,
    /// because that is a wait no clock can put a number to.
    pub eta_secs: Option<u32>,
    /// Ticks since the screen was entered, which is what drives the scene.
    ///
    /// Counted by the caller rather than derived from
    /// [`CareView::elapsed_secs`], because a care programme outlives a reboot
    /// and a scene that jumped to wherever the wall clock had got to would
    /// start mid-stride.
    pub beat: u32,
}

impl CareView {
    /// How long the programme has been running, in whole minutes.
    #[must_use]
    pub fn elapsed_mins(&self) -> u32 {
        self.elapsed_secs / 60
    }

    /// Roughly how much longer, in whole minutes, or `None`.
    ///
    /// Rounded to the nearest minute and floored at one: a remaining time that
    /// rounded down to `about 0 min left` would be a screen counting to zero
    /// while the machine carried on, and this figure is a guess wearing the
    /// word "about" either way.
    #[must_use]
    pub fn eta_mins(&self) -> Option<u32> {
        self.eta_secs.map(|secs| ((secs + 30) / 60).max(1))
    }

    /// Which frame of the scene's cycle is on the glass.
    #[must_use]
    pub fn frame(&self) -> u32 {
        (self.beat / CARE_TICKS_PER_FRAME) % CARE_FRAMES
    }

    /// Whether the two things that blink on this screen — the crane's beacon
    /// and the checklist's current marker — are lit this tick.
    #[must_use]
    pub fn blink(&self) -> bool {
        self.beat.is_multiple_of(2)
    }

    /// The values on the glass, folded into one number (FNV-1a).
    ///
    /// The [`Band`] stays out, for the reason
    /// [`BrewingView::content`] leaves it out: a repeat frame of this screen
    /// refreshes only [`crate::care::draw_window`]'s stage, which does not
    /// contain the band, so a gate that fired on a band change would promise a
    /// redraw the window cannot deliver.
    ///
    /// Everything inside the stage is here at the resolution it is drawn at:
    /// the programme and the step as themselves, both durations in whole
    /// minutes because whole minutes is all the glass ever says, and the beat
    /// folded to the frame and the blink it selects rather than as the raw
    /// tick, so a whole cycle of both hashes the same as where it started.
    #[inline(never)]
    #[must_use]
    pub fn content(&self) -> u64 {
        let mut hash = Fnv::new();
        hash.byte(match self.kind {
            Kind::Descaling => 0,
            Kind::Cleaning => 1,
            Kind::Unknown => 2,
        });
        hash.byte(crate::care::index(self.step) as u8);
        hash.word(u64::from(self.elapsed_mins()));
        hash.word(self.eta_mins().map_or(u64::MAX, u64::from));
        hash.word(u64::from(self.frame()));
        hash.byte(u8::from(self.blink()));
        hash.0
    }
}

/// An age in whole minutes, or a sentinel for "never".
///
/// The resolution every age on the status screen is drawn at, so it is also
/// the resolution the gate compares them at.
fn minutes(age: Option<u64>) -> u64 {
    age.map_or(u64::MAX, |secs| secs / 60)
}

/// FNV-1a, 64-bit. Three lines of hashing rather than a dependency, and no
/// cryptographic claim: a collision costs one skipped refresh out of a few
/// thousand a year.
struct Fnv(u64);

impl Fnv {
    const fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn byte(&mut self, value: u8) {
        self.0 = (self.0 ^ u64::from(value)).wrapping_mul(0x100_0000_01b3);
    }

    fn word(&mut self, value: u64) {
        for byte in value.to_le_bytes() {
            self.byte(byte);
        }
    }

    /// A string's bytes, length included — so `"ab"` followed by `"c"` and
    /// `"a"` followed by `"bc"` are different hashes, which is what keeps two
    /// adjacent configuration fields from swapping unnoticed.
    fn bytes(&mut self, value: &[u8]) {
        self.word(value.len() as u64);
        for byte in value {
            self.byte(*byte);
        }
    }
}

/// What the status screen calls itself, in its band's left cluster.
pub const STATUS_TITLE: &str = "SYSTEM";

/// The same, for the card reader's screen.
pub const NFC_TITLE: &str = "NFC";

/// The same, for the setup screen.
pub const SETUP_TITLE: &str = "SETUP";

/// The same, for the screen a brew puts up.
pub const BREWING_TITLE: &str = "BREWING";

/// The same, for the screen a care programme puts up.
///
/// One word, no wider than [`BREWING_TITLE`]: the band's left cluster shares
/// its line with a centred date, and anything longer runs into it. What
/// the programme is, the headline under the band says in full
/// ([`crate::care::title`]); the band is read as "which screen is this".
pub const CARE_TITLE: &str = "CARE";

#[cfg(test)]
mod tests {
    use coffee_core::history::{History, Now};
    use coffee_core::snapshot::{Candidate, Snapshot};

    use super::*;

    /// 2026-08-07 00:00 local (CEST), a Friday.
    const MIDNIGHT: i64 = 1_786_053_600;
    const ESPRESSO: u8 = 2;

    /// A board that reads the machine's counters once a minute.
    struct Board {
        booted: i64,
        now: i64,
        total: u32,
        snapshot: Snapshot,
        history: History,
    }

    impl Board {
        fn new(now: i64) -> Self {
            let mut snapshot = Snapshot::new();
            snapshot.set_connected(true);
            Self {
                booted: now,
                now,
                total: 5_000,
                snapshot,
                history: History::new(),
            }
        }

        fn at(&self) -> Now {
            Now::synced(self.now, Uptime::from_secs((self.now - self.booted) as u64))
        }

        fn run_to(&mut self, to: i64) {
            while self.now < to {
                self.now = (self.now + 60).min(to);
                let counters = [(0, self.total), (ESPRESSO, self.total)];
                let at = self.at();
                let verdict = self.snapshot.publish(
                    Candidate::from_counters(counters.into_iter()),
                    None,
                    at.uptime,
                );
                if let Some(outcome) = verdict.outcome() {
                    let _ = self
                        .history
                        .on_publish(at, &self.snapshot, outcome, &mut None);
                }
                if self.now % SECS_PER_HOUR == 0 {
                    let _ = self.history.on_boundary(at, &self.snapshot);
                }
            }
        }

        fn view(&self) -> View {
            let summary = self.history.summary(self.at(), &self.snapshot);
            let mut view = View::new(
                band(true, Some(self.now)),
                0,
                Some(self.total),
                Some(&summary),
            );
            view.fill(self.history.detail());
            view
        }
    }

    fn band(connected: bool, now_unix: Option<i64>) -> Band {
        Band::of(None, connected, Some(0), now_unix, 4, false)
    }

    #[test]
    fn nothing_known_yet_is_all_gaps() {
        let mut view = View::new(band(true, None), 0, Some(7), None);
        view.fill(History::new().detail());
        assert_eq!(view.today, None);
        assert_eq!(view.weekday, None);
        assert_eq!(view.hours, [Cell::Gap; 24]);
        assert_eq!(view.weekdays, [WeekdayStat::default(); 7]);
        assert!(view.ticker.iter().all(Option::is_none));
        assert_eq!(view.machine_total, Some(7));
    }

    #[test]
    fn alerts_need_a_machine_in_range() {
        for (connected, shown) in [(true, 5), (false, 0)] {
            let view = View::new(band(connected, None), 5, None, None);
            assert_eq!(view.alerts, shown);
        }
    }

    /// The day's slot only exists once something was counted, so a watched
    /// morning without a brew has to be told apart from an unknown one.
    #[test]
    fn a_watched_day_without_a_brew_is_zero_and_an_unwatched_one_is_unknown() {
        for (observed, today) in [(0, None), (3, Some(0))] {
            let mut summary = Summary::new();
            summary.observed_hours_today = observed;
            let view = View::new(band(true, Some(MIDNIGHT)), 0, None, Some(&summary));
            assert_eq!(view.today, today);
        }
    }

    #[test]
    fn the_hour_row_is_the_local_day() {
        let mut board = Board::new(MIDNIGHT + 6 * SECS_PER_HOUR);
        board.run_to(MIDNIGHT + 9 * SECS_PER_HOUR + 600);
        board.total += 1;
        board.run_to(MIDNIGHT + 11 * SECS_PER_HOUR + 1_800);

        let view = board.view();
        assert_eq!(view.weekday, Some(4), "a Friday");
        assert_eq!(view.today, Some(1));
        for (hour, cell) in view.hours.iter().enumerate() {
            let expected = match hour {
                9 => Cell::Count(1),
                7..=11 => Cell::Count(0),
                12.. => Cell::Future,
                _ => continue,
            };
            assert_eq!(*cell, expected, "hour {hour}");
        }
        assert_eq!(view.hours[2], Cell::Gap, "before the board was on");
    }

    #[test]
    fn the_ticker_is_newest_first() {
        let mut board = Board::new(MIDNIGHT + 6 * SECS_PER_HOUR);
        board.run_to(MIDNIGHT + 7 * SECS_PER_HOUR);
        for _ in 0..3 {
            board.total += 1;
            board.run_to(board.now + 1_200);
        }
        let mut oldest_first: std::vec::Vec<_> = board
            .history
            .detail()
            .ticker()
            .take(TICKER_LEN)
            .copied()
            .collect();
        assert_eq!(oldest_first.len(), 3);
        oldest_first.reverse();
        let shown: std::vec::Vec<_> = board.view().ticker.into_iter().flatten().collect();
        assert_eq!(shown, oldest_first);
    }

    /// The badge's verdict for every combination the heartbeat can report.
    #[test]
    fn network_state_names_each_combination() {
        let v4 = Some(Ipv4Addr::new(10, 0, 0, 2));
        let v6 = Some(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 2));
        let state = |associated, ipv4, ipv6, ipv6_route| {
            Network {
                associated,
                ipv4,
                gateway: None,
                ipv6,
                ipv6_route,
            }
            .state()
        };

        assert_eq!(state(false, v4, v6, true), NetworkState::Offline);
        assert_eq!(state(true, None, None, false), NetworkState::NoAddress);
        assert_eq!(state(true, v4, v6, false), NetworkState::NoIpv6Route);
        assert_eq!(state(true, None, v6, false), NetworkState::NoIpv6Route);
        assert_eq!(state(true, None, v6, true), NetworkState::Ipv6Only);
        assert_eq!(state(true, v4, None, false), NetworkState::Ipv4Only);
        assert_eq!(state(true, v4, v6, true), NetworkState::DualStack);
        assert!(NetworkState::NoIpv6Route.alarming());
        assert!(!NetworkState::Ipv4Only.alarming());
    }
}
