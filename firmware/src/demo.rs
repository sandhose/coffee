//! A demo brew: the now-brewing screen, on real glass, with no coffee.
//!
//! The screen this exercises ([`coffee_screens::brewing`]) is up for half a
//! minute a few times a day, and whether its animation reads at kitchen
//! distance and the right cup appears cannot be judged from a host-rendered
//! fixture. Hold BOOT for a second and a half (see [`crate::button`]) and the
//! board plays one, at the cadence and in the shape a real one has.
//!
//! This is not the `sim` feature and is not gated behind it. The sim
//! fabricates a machine (counters, care state, alerts) that ends up on
//! `/metrics` and in the history. This only touches [`crate::brew`]'s
//! tracker, through the lease that module documents, and goes near neither
//! [`crate::machine`] nor [`crate::history`]. `jura_brewing` does read 1 while
//! a demo runs.
//!
//! # What it plays
//!
//! The 2026-08-09 EF562M capture's shape, same as `sim`'s `script_brew` and
//! built the same way: 20 decoded bytes through [`BrewProgress::parse`], never
//! a hand-built struct, so every payload is one the machine could have sent:
//! [`GRIND_SECS`] of grinding, then pouring with the dispensed volume
//! climbing to the recipe's target and the percentage stepping by deciles,
//! then the terminal payload, then one idle payload. About half a minute, at
//! 1 Hz.
//!
//! Alert bit 13 (`coffee_ready`) is clear throughout and set on the last
//! sample, as the machine does it. It reaches the tracker and stops there:
//! [`crate::brew::demo_observe`] publishes no alerts, so the strip on the glass
//! keeps saying whatever the real machine last said.
//!
//! # Why successive demos differ
//!
//! A counter advances per run and drives both the scene and the cup, at
//! different periods ([`Scene::COUNT`] (6) and [`PRODUCTS`] (5)), so thirty
//! holds tour every pairing and no two consecutive demos look the same.
//!
//! The cup follows from the product code in byte 2, through
//! [`coffee_screens::brewing::vessel_of`]. The scene is chosen by
//! [`Scene::for_brew`] from the millisecond the brew was first seen on (so it
//! needs no stored state and survives a reboot mid-brew), and nothing can pass
//! one in. Instead [`align`] waits for a clock reading whose residue is the
//! wanted scene, a delay of a few milliseconds at most.

use coffee_screens::brewing::Scene;
use defmt::{debug, info};
use embassy_time::{Duration, Instant, Timer};
use jura_protocol::progress::{BrewProgress, Payload, encode};
use portable_atomic::{AtomicU32, Ordering};

/// How long the scripted brew spends grinding before it starts pouring.
const GRIND_SECS: u64 = 4;

/// How long it spends dispensing in total, grinding included. The terminal
/// and idle payloads follow, one second apart, so a demo runs about
/// `DISPENSE_SECS + 2` seconds end to end.
const DISPENSE_SECS: u64 = 28;

/// The poll cadence a real session reads at, and therefore the cadence the
/// screen's animation was tuned against.
const STEP: Duration = Duration::from_secs(1);

/// `coffee_ready`, bit 13 of the alert bitfield
/// ([`jura_protocol::status::alert_ef562`]): clear while the machine is
/// making something, set when it is ready again.
const READY_BIT: u64 = 1 << 13;

/// The products a demo cycles through, with the recipe target each one pours
/// towards in the machine's 5 ml units.
///
/// One per [`coffee_screens::brewing::Vessel`], in that enum's order, so five
/// holds show all five pieces of crockery: an espresso, two of them, a mug of
/// coffee, a tall glass of hot water and a pot. Only the 115 ml Coffee volume
/// is from a capture; the rest are plausible.
const PRODUCTS: [(u8, u8); 5] = [
    (0x02, 8),  // Espresso, 40 ml — demitasse
    (0x12, 16), // 2 Espressi, 80 ml — twin
    (0x03, 23), // Coffee, 115 ml — mug
    (0x0d, 40), // Hotwater Portion, 200 ml — tall glass
    (0x0c, 46), // Pot, 230 ml — carafe
];

/// How many demos have been played since boot. Drives both cycles; wrapping
/// is harmless.
static RUNS: AtomicU32 = AtomicU32::new(0);

/// How close to the start of the chosen millisecond [`align`] insists on
/// landing, so that the clock reading [`crate::brew::demo_observe`] takes for
/// itself a moment later is still inside it. The work in between is a
/// critical section and a watch send: microseconds.
const ALIGN_MARGIN_US: u64 = 500;

/// How many times [`align`] will try before giving up and taking whichever
/// scene it lands on, so a timer coarser than a millisecond cannot keep the
/// task from returning.
const ALIGN_TRIES: usize = 8;

/// Plays a demo brew whenever BOOT is held, forever.
///
/// Spawn once, beside the button task it listens to. Needs no hardware, no
/// link and no network; on a board with no button task it simply parks.
#[embassy_executor::task]
pub async fn run() {
    let holds = crate::button::holds();
    loop {
        holds.wait().await;
        play().await;
        // A hold raised mid-demo does not queue a second one.
        holds.reset();
    }
}

/// One demo, start to finish.
async fn play() {
    if !crate::brew::demo_begin() {
        info!("[demo] a real brew is running, ignoring");
        return;
    }

    let run = RUNS.fetch_add(1, Ordering::Relaxed);
    let n = u64::from(run);
    let scene = Scene::ALL[(n % Scene::COUNT) as usize];
    let (product, target) = PRODUCTS[(n as usize) % PRODUCTS.len()];

    // Logged before the alignment: a defmt line between landing on a
    // millisecond and starting the brew could push it into the next one.
    info!(
        "[demo] brew {=u32}: scene {=str}, product 0x{=u8:02x}",
        run,
        scene.name(),
        product
    );
    align(scene).await;

    let finished = script(product, target).await;
    crate::brew::demo_end();

    if finished {
        info!("[demo] brew {=u32} finished", run);
    } else {
        info!("[demo] brew {=u32} cut short by a real one", run);
    }
}

/// Feeds the scripted payloads, one a second. Returns `false` if a real brew
/// broke the lease part-way through.
async fn script(product: u8, target: u8) -> bool {
    // The two "not applicable strength" products of
    // `jura_protocol::stats::product_name_ef562`'s table; everything else in
    // `PRODUCTS` is a coffee with a real strength.
    let strength = if matches!(product, 0x0d | 0x2d) {
        0xff
    } else {
        0x08
    };

    for t in 1..=DISPENSE_SECS {
        let (phase, dispensed) = if t <= GRIND_SECS {
            (0x39, 0)
        } else {
            let poured = t - GRIND_SECS;
            let pour_secs = DISPENSE_SECS - GRIND_SECS;
            let dispensed = (poured * u64::from(target)) / pour_secs;
            (0x3c, dispensed.min(u64::from(target)) as u8)
        };
        // Deciles, capped at 90: the real machine's percentage does not
        // visibly reach 100 before the payload clears (see
        // `jura_protocol::progress`).
        let percent = (((t * 100 / DISPENSE_SECS) / 10) * 10).min(90) as u8;

        if !feed(
            encode(&Payload::dispensing(
                phase, product, strength, dispensed, target, percent,
            )),
            0,
        ) {
            return false;
        }
        Timer::after(STEP).await;
    }

    // Phase 0x3e with the recipe bytes cleared: the tracker's end-of-brew
    // signal, without which the brew reads as an abort.
    if !feed(encode(&Payload::finished(product)), 0) {
        return false;
    }
    Timer::after(STEP).await;

    // Ready again, and the payload that says so.
    feed(encode(&Payload::IDLE), READY_BIT)
}

/// Parses one scripted payload and hands it to the tracker.
///
/// Every sample carries a payload, idle included, like a real session whose
/// reads all succeed.
fn feed(bytes: [u8; 20], mask: u64) -> bool {
    let progress = BrewProgress::parse(&bytes).expect("a fixed 20-byte payload always parses");
    crate::brew::demo_observe(mask, &progress)
}

/// Waits until the uptime clock reads a millisecond that [`Scene::for_brew`]
/// maps to `scene`, so that the brew about to start is told through it.
///
/// The millisecond is the one [`crate::clock::uptime`] would produce, which is
/// `Instant`'s, read here in microseconds so that "the right millisecond" and
/// "early enough in it" are one check. See the module docs.
async fn align(scene: Scene) {
    let want = scene.index();

    for _ in 0..ALIGN_TRIES {
        let us = Instant::now().as_micros();
        if (us / 1000) % Scene::COUNT == want && us % 1000 <= ALIGN_MARGIN_US {
            return;
        }

        let mut ms = us / 1000 + 1;
        while ms % Scene::COUNT != want {
            ms += 1;
        }
        Timer::at(Instant::from_micros(ms * 1000)).await;
    }

    debug!("[demo] could not land on a scene, taking whichever comes up");
}
