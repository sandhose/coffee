//! A demo brew: the now-brewing screen, on real glass, with no coffee.
//!
//! The screen this exercises ([`coffee_screens::brewing`]) is the one thing on
//! the panel that cannot be reviewed by waiting — it is up for half a minute,
//! a few times a day, at a machine that is not where the development happens,
//! and the two things it is judged on (does the animation read at kitchen
//! distance, does the right cup appear) are exactly the things a host-rendered
//! fixture cannot answer. So: hold BOOT for a second and a half (see
//! [`crate::button`]) and the board plays one, at the cadence and in the shape
//! a real one has.
//!
//! This is *not* the `sim` feature and is not gated behind it. The
//! sim fabricates a machine — counters, care state, alerts, a whole office day
//! that ends up on `/metrics` and in the history — and is off by default for
//! that reason. This fabricates nothing but a picture: the only seam it
//! touches is [`crate::brew`]'s tracker, through the lease that module
//! documents, and it goes near neither [`crate::metrics`] nor
//! [`crate::history`]. Nobody's coffee count moves because somebody wanted to
//! look at the screen. (`jura_brewing` reads 1 while one runs, which is the
//! one thing that cannot be hidden without lying about the tracker instead.)
//!
//! # What it plays
//!
//! The 2026-08-09 EF562M capture's shape, same as `sim`'s `script_brew`
//! and built the same way — 20 decoded bytes through
//! [`BrewProgress::parse`], never a hand-built struct, so a payload this
//! module can produce is by construction one the machine could have sent:
//! [`GRIND_SECS`] of grinding, then pouring with the dispensed volume
//! climbing to the recipe's target and the percentage stepping by deciles,
//! then the terminal payload, then one idle payload. About half a minute, at
//! 1 Hz.
//!
//! Alert bit 13 (`coffee_ready`) is clear throughout and set on the last
//! sample, exactly as the machine does it. It reaches the tracker and
//! stops there: [`crate::brew::demo_observe`] publishes no alerts, so the
//! strip on the glass keeps saying whatever the real machine last said.
//!
//! # Why successive demos differ
//!
//! One demo shows one scene and one cup, and the point of holding the button
//! is usually to look at the *others*. So a counter advances per run and
//! drives both, at different periods — [`Scene::COUNT`] (6) and
//! [`PRODUCTS`] (5) — so thirty holds tour every pairing and no two
//! consecutive demos are the same picture.
//!
//! The cup follows from the product code in byte 2, through
//! [`coffee_screens::brewing::vessel_of`], which is nothing this module has to
//! arrange. The scene is harder: it is chosen by
//! [`Scene::for_brew`] from the *millisecond* the brew was first seen on,
//! deliberately, so that it needs no stored state and survives a reboot
//! mid-brew. Nothing can pass a scene in — but the demo does choose when to
//! start, to the millisecond, so [`align`] simply waits for a clock reading
//! whose residue is the scene it wants. At worst that is a one-millisecond
//! delay before a thirty-second animation.

use coffee_screens::brewing::Scene;
use defmt::{debug, info};
use embassy_time::{Duration, Instant, Timer};
use jura_protocol::progress::BrewProgress;
use jura_protocol::stats::is_double_shot_ef562;
use portable_atomic::{AtomicU32, Ordering};

/// How long the scripted brew spends grinding before it starts pouring.
const GRIND_SECS: u64 = 4;

/// How long it spends dispensing in total, grinding included — the terminal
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
/// coffee, a tall glass of hot water and a pot. The volumes are plausible
/// rather than authoritative — the 115 ml Coffee is the captured one, the
/// rest are what those drinks are.
const PRODUCTS: [(u8, u8); 5] = [
    (0x02, 8),  // Espresso, 40 ml — demitasse
    (0x12, 16), // 2 Espressi, 80 ml — twin
    (0x03, 23), // Coffee, 115 ml — mug
    (0x0d, 40), // Hotwater Portion, 200 ml — tall glass
    (0x0c, 46), // Pot, 230 ml — carafe
];

/// How many demos have been played since boot. Drives both cycles; wrapping
/// is the point rather than a hazard.
static RUNS: AtomicU32 = AtomicU32::new(0);

/// How close to the start of the chosen millisecond [`align`] insists on
/// landing, so that the clock reading [`crate::brew::demo_observe`] takes for
/// itself a moment later is still inside it. The work in between is a
/// critical section and a watch send — microseconds.
const ALIGN_MARGIN_US: u64 = 500;

/// How many times [`align`] will try before giving up and taking whichever
/// scene it lands on. A bound rather than a `loop`, so a timer whose
/// granularity is coarser than the millisecond it is aiming at costs a debug
/// line instead of a task that never returns.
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
        // Anything raised while that was running is stale by now — somebody
        // pressing again mid-demo is asking about the demo they can already
        // see, not queueing a second one.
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

    // Logged before the alignment, not after: a defmt line is not free, and
    // spending one between choosing a millisecond and starting on it is
    // exactly how the scene would come out wrong.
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
    let water = matches!(product, 0x0d | 0x2d);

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
            dispensing(phase, product, water, dispensed, target, percent),
            0,
        ) {
            return false;
        }
        Timer::after(STEP).await;
    }

    // Phase 0x3e with the recipe bytes cleared: the tracker's end-of-brew
    // signal, and what turns the screen into a celebration rather than an
    // abort.
    if !feed(terminal(product), 0) {
        return false;
    }
    Timer::after(STEP).await;

    // Ready again, and the payload that says so.
    feed(idle(), READY_BIT)
}

/// Parses one scripted payload and hands it to the tracker.
///
/// Every sample carries a payload, idle included, like a real session whose
/// reads all succeed — this scripted machine suffers no dropped GATT read, so
/// nothing here ever has cause to pass `None`.
fn feed(bytes: [u8; 20], mask: u64) -> bool {
    let progress = BrewProgress::parse(&bytes).expect("a fixed 20-byte payload always parses");
    crate::brew::demo_observe(mask, &progress)
}

/// Decoded PROGRESS bytes for a brew that is grinding or pouring. Layout in
/// [`jura_protocol::progress`].
fn dispensing(
    phase: u8,
    product: u8,
    water: bool,
    dispensed: u8,
    target: u8,
    percent: u8,
) -> [u8; 20] {
    let strength = if water { 0xff } else { 0x08 };
    // Byte 4 is the second shot's strength, and only a double-shot product has
    // one to report. The real machine is sloppier — the capture shows a plain
    // Coffee repeating shot 1's strength there (`jura_protocol::progress`) — but
    // the tracker discards that phantom by product code
    // (`coffee_core::brew::Tracker::measurements`), so a fixture that writes the
    // strength a second time would only be reproducing a byte nobody reads.
    // 0xff, "not applicable", is the truthful one here, and it matters because
    // the shots are *summed* on the glass.
    let strength2 = if is_double_shot_ef562(product) {
        strength
    } else {
        0xff
    };
    let mut bytes = [0u8; 20];
    bytes[1] = phase;
    bytes[2] = product;
    bytes[3] = strength;
    bytes[4] = strength2;
    bytes[5] = dispensed;
    bytes[6] = target;
    bytes[7..15].fill(0xff); // step list, unmodelled — 0xff-padded as captured
    bytes[16] = percent;
    bytes
}

/// The terminal payload: phase 0x3e, product retained, every other recipe
/// byte zeroed.
fn terminal(product: u8) -> [u8; 20] {
    let mut bytes = [0u8; 20];
    bytes[1] = 0x3e;
    bytes[2] = product;
    bytes
}

/// The all-idle payload: everything zero but the idle flag in byte 15.
fn idle() -> [u8; 20] {
    let mut bytes = [0u8; 20];
    bytes[15] = 1;
    bytes
}

/// Waits until the uptime clock reads a millisecond that [`Scene::for_brew`]
/// maps to `scene`, so that the brew about to start is told through it.
///
/// The millisecond is the one [`crate::clock::uptime`] would produce, which is
/// `Instant`'s — read here in microseconds so that "the right millisecond" and
/// "early enough in it" are the same question. See the module docs for why the
/// scene is chosen this way round.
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
