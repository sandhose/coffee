//! A synthetic machine, for developing at home.
//!
//! The devkit spends most of its life away from the coffee machine — the
//! machine lives at the coworking space, the development happens at home — and
//! docs/archive/STATS.md makes that a first-class mode rather than an error case. This
//! module is the other half of that decision: a task that plays a scripted
//! office day plus a random walk through the **real**
//! [`crate::metrics::publish`] seam, so the watch, the history task, the
//! aggregates and (later) the e-paper and the dashboard all run unmodified
//! against fabricated but well-formed data.
//!
//! It reuses the publish path on purpose. If the sim ever needs a special path,
//! the seam is wrong.
//!
//! # Acceleration, and what is *not* accelerated
//!
//! One simulated background refresh happens every [`TICK`] instead of every
//! 300 s, i.e. [`SPEEDUP`]× faster: a full simulated office day's worth of
//! coffee arrives in about 24 real minutes instead of a day.
//!
//! What is compressed is the **volume**, not the calendar. The publishes carry
//! real `Instant`s and the history task keys them on the real wall clock, so
//! the brews land in the real hour they were published in. Genuinely
//! accelerating the calendar would mean a second, fake definition of "what time
//! is it" beside [`crate::clock`], which is exactly what that module exists to
//! prevent — and the date-math scenarios docs/archive/STATS.md hoped to exercise here (both
//! DST days, the year rollover, epoch breaks) are already host tests in
//! `coffee_core::history`, where they run in milliseconds. What this task is
//! for is the other half: filling a display with plausible-looking data,
//! quickly, with no machine in the room.
//!
//! # Coexisting with a real machine
//!
//! The sim publishes only while the BLE session is **down**, and re-seeds its
//! counters from the current snapshot every time it takes over, so switching
//! between real and synthetic data is a continuation rather than a step. It
//! never calls [`crate::metrics::set_connected`]: `jura_ble_connected` stays 0
//! while synthetic data flows, which is not a wart but the point — that is the
//! "no machine in range" screen every renderer has to be reviewed against.
//!
//! If the machine *does* come back mid-session its real counters will be lower
//! than the sim's inflated ones, the sanity window will turn them down three
//! times and then take them, and the history will see an
//! [`Accepted::Discontinuity`](coffee_core::snapshot::Accepted::Discontinuity)
//! and re-baseline. That is the machine-swap path, exercised for free.

use defmt::{info, warn};
use embassy_time::{Duration, Timer};
use heapless::Vec;

use crate::metrics;

/// How much faster than real time the synthetic machine brews.
///
/// 60× turns the 300 s background refresh into [`TICK`] and a 24-hour office
/// day into ~24 minutes.
const SPEEDUP: u64 = 60;

/// The real interval between synthetic refreshes.
const TICK: Duration = Duration::from_secs(SIM_REFRESH_SECS / SPEEDUP);

/// The simulated background refresh cadence, matching `main.rs`'s
/// `BACKGROUND_STATS_INTERVAL`.
const SIM_REFRESH_SECS: u64 = 300;

/// Simulated seconds one [`TICK`] advances the synthetic clock.
const SIM_STEP_SECS: u64 = SIM_REFRESH_SECS;

/// Expected brews per simulated *local* hour: a quiet night, a morning rush, a
/// post-lunch bump and an afternoon tail. Only the shape matters.
const OFFICE_DAY: [u8; 24] = [
    0, 0, 0, 0, 0, 0, 1, 3, 9, 7, 4, 3, 2, 5, 6, 4, 3, 2, 1, 0, 0, 0, 0, 0,
];

/// Product mix, as cumulative sixteenths of the draws: espresso, coffee,
/// ristretto, 2 coffee.
const MIX: [(u8, u32); 4] = [
    (0x02, 7),  // Espresso
    (0x03, 12), // Coffee
    (0x01, 14), // Ristretto
    (0x13, 16), // 2 Coffee
];

/// Brews between synthetic coffee rinses — the care counter that actually moves
/// on a real machine, and the one the "cups since ..." countdown is read off.
const RINSE_EVERY: u32 = 20;

/// Brews between synthetic cleaning cycles.
const CLEAN_EVERY: u32 = 250;

/// Where a synthetic machine's counters start when there is nothing to seed
/// from: the 2026-08-06 EF562M capture's block 0.
const START_TOTAL: u32 = 5638;

/// Product slots the synthetic machine sets.
const SIM_PRODUCTS: usize = 8;

/// A deterministic xorshift64\* — the same generator `coffee_core`'s tests use.
///
/// Deterministic on purpose: a run that produced an interesting display bug can
/// be reproduced exactly by rebooting, which a hardware RNG would not give.
struct Rng(u64);

impl Rng {
    const fn new() -> Self {
        Self(0x2545_F491_4F6C_DD1D)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A value in `0..n`.
    fn below(&mut self, n: u32) -> u32 {
        ((self.next() >> 33) as u32) % n.max(1)
    }
}

/// The synthetic machine's lifetime counters.
struct Machine {
    total: u32,
    counters: Vec<(u8, u32), SIM_PRODUCTS>,
    care: [u16; 6],
    /// Brews since the last synthetic rinse / clean.
    since_rinse: u32,
    since_clean: u32,
}

impl Machine {
    fn new() -> Self {
        Self {
            total: START_TOTAL,
            counters: Vec::new(),
            care: [71, 25, 29, 0, 2718, 0],
            since_rinse: 0,
            since_clean: 0,
        }
    }

    /// Takes the published counters as the starting point, so handing over from
    /// a real machine (or from a previous sim session) is continuous and the
    /// sanity window has nothing to object to.
    fn seed_from(&mut self, snapshot: &metrics::Snapshot) {
        if snapshot.last_success.is_none() {
            return;
        }
        if let Some(total) = snapshot.total {
            self.total = total;
        }
        self.counters.clear();
        for &pair in snapshot.counters.iter() {
            if self.counters.push(pair).is_err() {
                break;
            }
        }
        if let Some(care) = snapshot.care {
            self.care = care;
        }
    }

    fn brew(&mut self, code: u8) {
        self.total = self.total.saturating_add(1);
        for slot in self.counters.iter_mut() {
            if slot.0 == code {
                slot.1 = slot.1.saturating_add(1);
                return;
            }
        }
        let _ = self.counters.push((code, 1));
    }

    /// The counters as `jura::stats::counters` would yield them: block 0 first.
    fn blob(&self) -> Vec<(u8, u32), { SIM_PRODUCTS + 1 }> {
        let mut pairs: Vec<(u8, u32), { SIM_PRODUCTS + 1 }> = Vec::new();
        let _ = pairs.push((0, self.total));
        for &pair in self.counters.iter() {
            let _ = pairs.push(pair);
        }
        pairs
    }
}

/// Publishes synthetic counter movements whenever no machine is in range.
///
/// Spawn alongside the BLE loop; the two coexist by the rule in the module
/// docs.
#[embassy_executor::task]
pub async fn run() {
    let mut rng = Rng::new();
    let mut machine = Machine::new();
    let mut sim_secs: u64 = 6 * 3600; // start the synthetic day at 06:00
    let mut active = false;

    warn!(
        "sim: synthetic publisher enabled ({}x, one refresh every {} s) — the counters on \
         /metrics are fabricated whenever no machine is connected",
        SPEEDUP,
        TICK.as_secs()
    );

    loop {
        Timer::after(TICK).await;

        let snapshot = metrics::snapshot();
        if snapshot.connected {
            if active {
                info!("sim: a real machine is back, standing down");
                active = false;
            }
            continue;
        }
        if !active {
            machine.seed_from(&snapshot);
            active = true;
            info!(
                "sim: no machine in range, publishing synthetic data from total {=u32}",
                machine.total
            );
        }

        sim_secs = (sim_secs + SIM_STEP_SECS) % 86_400;
        let hour = (sim_secs / 3600) as usize;

        // One draw per simulated refresh: the hour's expected brews spread over
        // the 12 refreshes an hour holds, plus a little jitter so two identical
        // days never happen.
        let weight = u32::from(OFFICE_DAY[hour]);
        let refreshes_per_hour = (3600 / SIM_STEP_SECS) as u32;
        if weight > 0 && rng.below(refreshes_per_hour * 100) < weight * 100 {
            let draw = rng.below(16);
            let code = MIX
                .iter()
                .find(|&&(_, ceiling)| draw < ceiling)
                .map_or(0x02, |&(code, _)| code);
            machine.brew(code);

            machine.since_rinse += 1;
            machine.since_clean += 1;
            if machine.since_rinse >= RINSE_EVERY {
                machine.since_rinse = 0;
                machine.care[4] = machine.care[4].saturating_add(1);
            }
            if machine.since_clean >= CLEAN_EVERY {
                machine.since_clean = 0;
                machine.care[0] = machine.care[0].saturating_add(1);
            }
        }

        // Straight through the real seam, exactly as the BLE loop does it.
        let published = metrics::publish(
            machine.blob().into_iter(),
            snapshot.machine,
            embassy_time::Instant::now(),
        );
        if published.is_none() {
            warn!("sim: the sanity window turned a synthetic snapshot down");
        }
        metrics::publish_care(machine.care);
        metrics::record_round(published.is_some());
        metrics::record_refresh(metrics::Trigger::Interval);

        // The alerts strip is the single most useful thing on a display for
        // somebody standing at the machine, so give it something to render:
        // "ready", plus an occasional water-fill nag.
        // Bit numbers from `jura_protocol::status::alert_ef562`.
        let mut mask = 1u64 << 13; // coffee_ready
        if machine.total % 97 < 8 {
            mask |= 1 << 1; // fill_water
        }
        metrics::publish_alerts(mask);
        // Keeps the seam uniform with the real BLE session; scripted sim
        // brews are wired in by a later change.
        crate::brew::observe(mask, None);
    }
}
