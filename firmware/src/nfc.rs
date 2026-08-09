//! The PN532 card reader: one task, and the bookkeeping it publishes.
//!
//! WIRING.md is the pin map, `pn532_async`'s module docs are the protocol.
//! This module is the *policy* between them, and every decision in it comes
//! back to one rule: **nothing about this reader may be load-bearing.** The
//! board's job is the BLE bridge and the panel; a PN532 that is unplugged,
//! half-soldered, in I2C mode or simply dead has to be a screen that says so,
//! never a delay, a wedged task or a bus somebody else is waiting on.
//!
//! What that buys, concretely:
//!
//! - **Nothing is initialised in `main`.** The chip is *constructed* there and
//!   woken here, inside the task, on the far side of the first display paint.
//!   A chip that takes a second to answer — or never answers — costs the glass
//!   nothing. (The shape is `esp32-epaper`'s `nfc_task`, which learned it the
//!   hard way: `SAMConfiguration` used to sit inline in `main`, ahead of the
//!   first frame.)
//! - **The bus is only ever held for a transaction.** Waiting for a card is an
//!   `await` on the IRQ pin, not bus traffic, so a two-second panel refresh and
//!   a card poll interleave freely (see the driver's "Sharing the bus").
//! - **The RF field is duty-cycled.** Up for a poll, down before the sleep,
//!   *always* — even when the poll itself failed. 100-150 mA on a rail that
//!   also feeds a Wi-Fi radio is fine in bursts and thermally marginal
//!   sustained; WIRING.md does the arithmetic.
//! - **A dead chip backs off.** Init failure is not fatal and not a spin: it is
//!   a published [`Health::Absent`], a wait that doubles from
//!   [`INIT_BACKOFF_MIN`] to [`INIT_BACKOFF_MAX`], and another try. A board
//!   whose reader is plugged in halfway through the afternoon starts working on
//!   its own.
//!
//! # Exploration mode
//!
//! This does not read cards; it *identifies* them. Every poll stops at
//! anticollision — the three numbers a reader gets for free while activating a
//! target — and the target is released again immediately. No NDEF, no MIFARE
//! key dictionary, no DESFire probe, even though `nfc-cards` and
//! `pn532_async::desfire` implement all three. The question this screen answers
//! is "what does the hardware see when I put this card on it", and the answer
//! is an ATQA, a SAK, a UID and a family. Reading further is a different
//! feature with a different power budget.
//!
//! [`State`] is therefore a small, flat, `Copy` record of what has been seen:
//! the last scan, a short most-recently-used ring of distinct identifiers with
//! per-identifier counts, the totals since boot, and the reader's own health.
//!
//! # How the display hears about it
//!
//! A [`Watch`], for the reason [`crate::status`]'s is one: a scan result is a
//! *level* — at any moment there is one current [`State`] and a late reader
//! only wants the newest — and a `Watch` is both halves of what the display
//! needs from one object. [`receiver`] is the wake (the display arms a redraw
//! on `changed()`), [`snapshot`] is the content, and neither can block: the
//! display task must never `await` this one.
//!
//! # And how this task hears about the display
//!
//! One-way, and only for pacing: [`crate::display::screens`] publishes which
//! screen is selected, and this task samples it *without blocking* to decide
//! whether to poll at [`POLL_FAST`] or [`POLL_SLOW`]. That is the whole of the
//! coupling, and its direction matters — the reader observes the display, never
//! the reverse. A tag on the reader is a fact about the world; which screen
//! happens to be showing is not the scan loop's business, so polling runs on
//! every screen and only its *rate* changes.

use defmt::{Debug2Format, info, warn};
use embassy_embedded_hal::shared_bus::asynch::spi::SpiDeviceWithConfig;
use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, NoopRawMutex};
use embassy_sync::watch::{Receiver, Watch};
use embassy_time::{Delay, Duration, Instant, Timer};
use embedded_hal::digital::{Error as DigitalError, ErrorKind, ErrorType as DigitalErrorType};
use embedded_hal::spi::ErrorType as SpiErrorType;
use embedded_hal_async::digital::Wait;
use esp_hal::Async;
use esp_hal::gpio::{Input, Output};
use esp_hal::spi::master::SpiDmaBus;
use nfc_cards::fingerprint::{self, CardKind};
use pn532_async::{FelicaBaud, MAX_UID_LEN, Pn532};

use crate::display::Screen;

// -- tuning ------------------------------------------------------------------

/// How long the RF field stays down between polls while the NFC screen is the
/// one on the glass — i.e. while somebody is standing there tapping cards at
/// it. Duty-cycling is what keeps the average draw off the LDO (WIRING.md).
const POLL_FAST: Duration = Duration::from_millis(300);

/// The same, while some other screen is up.
///
/// Polling never stops, because a tag is a fact about the world whatever is on
/// the glass and keeping "am I the current screen?" out of the scan loop is
/// most of what makes it a straight line. But nobody is reading the result on
/// the dashboard, so it runs at a fraction of the rate there: a tap is still
/// noticed inside two seconds, at a fifth of the RF duty cycle over the
/// twenty-nine minutes an hour this board spends showing something else.
const POLL_SLOW: Duration = Duration::from_millis(1_500);

/// Retries the chip gives each `InListPassiveTarget` before reporting "no
/// card". A few milliseconds each, so this bounds one family's poll at a few
/// tens of ms — and three families at well under a tenth of a second.
const ACTIVATION_RETRIES: u8 = 5;

/// How long a scanned card stays the *subject* of the screen before the
/// waiting presentation comes back.
///
/// Polling is suspended for the duration, which also debounces the card that is
/// still sitting on the reader. Only the hero changes: the identifier itself
/// moves into [`State::recent`] and its count and age stay on the glass, so
/// nothing is lost when the hold expires — the screen stops *shouting* about
/// the card, it does not forget it.
const TAG_HOLD: Duration = Duration::from_secs(4);

/// First wait after a failed bring-up, doubling to [`INIT_BACKOFF_MAX`].
const INIT_BACKOFF_MIN: Duration = Duration::from_secs(5);

/// Ceiling on that doubling. A minute is short enough that a reader plugged in
/// while the board is running starts working inside one, and long enough that
/// a board with no reader at all is not talking to itself all day.
const INIT_BACKOFF_MAX: Duration = Duration::from_secs(60);

/// How long the IRQ line may stay high before [`Irq`] gives up on it. See
/// [`Irq`] for why this exists at all, which is the interesting part.
///
/// Two seconds against a worst case of a few tens of milliseconds: the only
/// waits in the driver are for a frame the chip has already been asked for, and
/// [`ACTIVATION_RETRIES`] bounds the longest of them. The margin is for the
/// executor, not for the chip — this core also runs a Wi-Fi/BLE coexistence
/// radio, and a scheduling delay must never be mistaken for a dead reader.
const IRQ_TIMEOUT: Duration = Duration::from_secs(2);

/// How many identifiers the recently-seen ring remembers.
///
/// Four, because the ring is a memory aid for a person holding a handful of
/// cards ("did it see the other one?"), not a log. `/metrics` is where a
/// history would belong if one is ever wanted.
pub const RECENT: usize = 4;

// -- plumbing ----------------------------------------------------------------

/// The reader's slice of the shared SPI2 bus: its own CS and its own `Config`,
/// re-applied per transaction.
///
/// The same Rust type as [`crate::display::Device`] and deliberately its own
/// name, because the *configuration* is the opposite of the panel's in the one
/// way that matters: 1 MHz and **LSB-first in both directions**, against the
/// panel's 10 MHz MSB-first. That per-transaction re-apply is the entire reason
/// the bus was mutexed from the first line of display wiring (see `main`).
pub type Device =
    SpiDeviceWithConfig<'static, NoopRawMutex, SpiDmaBus<'static, Async>, Output<'static>>;

/// The PN532 driver as it is instantiated here.
pub type Reader = Pn532<Device, Irq>;

/// What [`Reader`]'s methods fail with.
type ReaderError = pn532_async::Error<<Device as SpiErrorType>::Error, IrqTimeout>;

/// The IRQ line stayed high past [`IRQ_TIMEOUT`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IrqTimeout;

impl DigitalError for IrqTimeout {
    fn kind(&self) -> ErrorKind {
        ErrorKind::Other
    }
}

/// The PN532's IRQ pin, with a bound on how long it may stay high.
///
/// The driver has no host-side timeouts, on purpose and correctly: racing a
/// half-finished exchange leaves the chip holding a frame nobody will read, and
/// everything after that is off by one frame. Its answer is to bound *the
/// chip's* search instead ([`Pn532::set_passive_activation_retries`]), which
/// works for the one command that can search forever.
///
/// It does not cover the case this firmware actually has to survive: **no chip
/// at all.** With nothing driving IRQ the pull-up holds it high forever, the
/// very first `SAMConfiguration` parks on `wait_for_low`, and the task sits in
/// an await nothing can cancel. That is not dangerous — the bus was given back
/// before the wait, so the panel and the BLE bridge never notice — but it means
/// the screen can only ever say "starting", which is not a thing to still be
/// saying an hour later. A reader that is absent must be *reported* absent.
///
/// So the bound goes here rather than around the driver's futures, and the
/// difference is the whole point. Wrapping `init` or a poll in a `select`
/// against a timer would drop a future that might be inside an SPI transaction,
/// leaving chip-select asserted with the mutex released — the PN532 would then
/// listen to the panel's next refresh as if it were commands. Failing the
/// *pin's* `Wait` instead hands the driver an ordinary `Err`, which it unwinds
/// through its own error path, from a point where the transaction has already
/// completed and the bus is already back. Nothing is ever abandoned mid-frame.
///
/// The driver's warning still applies to what is left: after a timeout the chip
/// may yet answer, and that stale frame will desynchronise the next exchange.
/// [`run`] therefore treats *any* error as "this chip is not talking to me" and
/// goes back through the full bring-up — `wake_up` included, which is exactly
/// the resynchronisation the driver documents for power-on — rather than
/// carrying on and hoping.
pub struct Irq(Input<'static>);

impl Irq {
    /// Wrap the pin. `input` is GPIO23 with a pull-up, as `main` configures it.
    #[must_use]
    pub const fn new(input: Input<'static>) -> Self {
        Self(input)
    }

    /// Race one of the pin's own waits against [`IRQ_TIMEOUT`].
    ///
    /// esp-hal's GPIO futures unregister their interrupt on drop, so losing the
    /// race costs nothing beyond the wait itself.
    async fn bounded(wait: impl Future<Output = ()>) -> Result<(), IrqTimeout> {
        match select(wait, Timer::after(IRQ_TIMEOUT)).await {
            Either::First(()) => Ok(()),
            Either::Second(()) => Err(IrqTimeout),
        }
    }
}

impl DigitalErrorType for Irq {
    type Error = IrqTimeout;
}

/// Every wait is bounded, not only the `wait_for_low` the driver uses: a trait
/// implementation that behaved differently depending on which method a future
/// caller happened to pick would be a trap.
impl Wait for Irq {
    async fn wait_for_low(&mut self) -> Result<(), IrqTimeout> {
        Self::bounded(self.0.wait_for_low()).await
    }

    async fn wait_for_high(&mut self) -> Result<(), IrqTimeout> {
        Self::bounded(self.0.wait_for_high()).await
    }

    async fn wait_for_rising_edge(&mut self) -> Result<(), IrqTimeout> {
        Self::bounded(self.0.wait_for_rising_edge()).await
    }

    async fn wait_for_falling_edge(&mut self) -> Result<(), IrqTimeout> {
        Self::bounded(self.0.wait_for_falling_edge()).await
    }

    async fn wait_for_any_edge(&mut self) -> Result<(), IrqTimeout> {
        Self::bounded(self.0.wait_for_any_edge()).await
    }
}

// -- what a scan is ----------------------------------------------------------

/// Which of the three card families answered the poll.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Family {
    /// ISO/IEC 14443 Type A at 106 kbps: MIFARE, NTAG, DESFire, most access
    /// badges, every blank tag in a hobbyist's drawer.
    TypeA,
    /// FeliCa at 212 kbps: Japanese transit and payment, Octopus, some campus
    /// cards.
    Felica,
    /// ISO/IEC 14443 Type B at 106 kbps: several national ID cards, some
    /// transit, some banking.
    TypeB,
}

impl Family {
    /// A name for a badge.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::TypeA => "type A",
            Self::Felica => "FeliCa",
            Self::TypeB => "type B",
        }
    }

    /// What this family calls the bytes in [`Scan::id`].
    ///
    /// They are not the same kind of thing and the screen must not pretend they
    /// are: a Type A NFCID1 is a chip identifier (fixed, or randomised per
    /// activation on some cards), a FeliCa IDm is the manufacture ID, and a
    /// Type B PUPI is explicitly *pseudo*-unique — a card is free to hand out a
    /// different one every poll, which is exactly what makes it useless as a
    /// key and worth labelling honestly.
    #[must_use]
    pub const fn id_key(self) -> &'static str {
        match self {
            Self::TypeA => "UID",
            Self::Felica => "IDm",
            Self::TypeB => "PUPI",
        }
    }
}

/// The identifying bytes a poll came back with, stored inline.
///
/// [`MAX_UID_LEN`] covers all three families: a triple-size NFCID1 is 10 bytes,
/// a FeliCa IDm 8, a Type B PUPI 4.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Id {
    bytes: [u8; MAX_UID_LEN],
    len: u8,
}

impl Id {
    /// Copy up to [`MAX_UID_LEN`] bytes in, truncating anything longer — which
    /// no family can produce, and which is still not worth a panic here.
    fn new(bytes: &[u8]) -> Self {
        let len = bytes.len().min(MAX_UID_LEN);
        let mut id = Self {
            bytes: [0; MAX_UID_LEN],
            // Bounded by `MAX_UID_LEN` just above, so this cannot truncate.
            len: len as u8,
        };
        id.bytes[..len].copy_from_slice(&bytes[..len]);
        id
    }

    /// The significant bytes, most significant first — the order the card puts
    /// them on the air.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len)]
    }

    /// How many of them there are.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len as usize
    }

    /// Always `false` in practice; present so the type reads naturally beside
    /// [`len`](Self::len).
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// What one poll found.
#[derive(Clone, Copy)]
pub struct Scan {
    /// Which family answered.
    pub family: Family,
    /// The card's identifying bytes; see [`Family::id_key`] for what they mean.
    pub id: Id,
    /// `SENS_RES`, the ATQA. Type A only — the other two families have no such
    /// field, and `None` says so rather than `0x0000`, which is a real value.
    pub atqa: Option<u16>,
    /// `SEL_RES`, the SAK. Type A only, as [`Scan::atqa`].
    pub sak: Option<u8>,
    /// A human name for what this looks like, or `None` when nothing here
    /// recognises it. **Inferred, never read off the card** — see
    /// [`Scan::certain`].
    pub label: Option<&'static str>,
    /// Whether [`Scan::label`] identifies one chip or a set of chips that
    /// answer anticollision identically. See [`certain`].
    pub certain: bool,
    /// When the poll came back.
    pub at: Instant,
}

/// Whether a fingerprint names one chip or a family of chips that anticollision
/// cannot tell apart.
///
/// NXP's AN10833 — the decision tree `nfc_cards::fingerprint::identify`
/// implements — is explicit that SAK alone is not a card ID, and calls out
/// exactly which of its own answers are ambiguous. This is that list, turned
/// into the one bit the screen needs so it can mark a guess as a guess.
///
/// A wording judgement rather than a protocol fact, which is why it lives here
/// beside the screen that says it out loud and not in the driver crate — the
/// same division `crate::status`'s `SystemStatus::label` and
/// `display::status`'s `ota_state` already draw. The table it judges *is* in
/// the driver crate, and is tested there.
const fn certain(kind: CardKind) -> bool {
    match kind {
        // Distinct SAK values in AN10833 table 4, and DESFire's SAK 0x20 with
        // ATQA 0x0344 is its documented signature.
        CardKind::MifareClassicMini
        | CardKind::MifareClassic1k
        | CardKind::MifareClassic4k
        | CardKind::MifareDesfire => true,
        // SAK 0x00 / ATQA 0x0044 is Ultralight, Ultralight C *and* every
        // NTAG21x alike; only `GET_VERSION` separates them, and exploration
        // mode does not send one.
        CardKind::MifareUltralight | CardKind::MifareUltralightC | CardKind::Ntag2xx => false,
        // "Speaks ISO/IEC 14443-4" is a capability, not an identity: a JavaCard
        // applet can present almost any ATQA/SAK it likes.
        CardKind::JcopOrSmartMx | CardKind::Iso14443_4Generic => false,
        // MIFARE Plus SL1/SL2 shares its SAK with more than one product line.
        CardKind::MifarePlus => false,
        // Nothing was claimed, so there is nothing to be uncertain about; the
        // screen shows no label at all for this one.
        CardKind::Unknown => true,
    }
}

/// One entry of the recently-seen ring.
#[derive(Clone, Copy)]
pub struct Seen {
    /// Which family it answered as.
    pub family: Family,
    /// Its identifying bytes.
    pub id: Id,
    /// How many scans have reported this identifier since boot.
    ///
    /// A card left lying on the reader counts *once*: [`run`] only reports an
    /// identifier that differs from the one it last reported, so this counts
    /// presentations rather than polls.
    pub count: u32,
    /// When it was last reported.
    pub at: Instant,
}

/// How far the chip has got.
///
/// Three states rather than a `bool` because the first paint happens long
/// before the chip has answered anything, and "not answered yet" and "answered
/// with silence" are different facts on a screen that is up within a second of
/// power-on.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Health {
    /// [`run`] has not finished its first bring-up. Normally over within a
    /// couple of hundred milliseconds.
    Starting,
    /// The chip answered `GetFirmwareVersion` and is being polled.
    Ready {
        /// Firmware major version, as reported.
        version: u8,
        /// Firmware minor revision.
        revision: u8,
    },
    /// The chip is not talking. Covers both "never did" and "stopped": the two
    /// are told apart by [`State::scans`], which is zero in the first case and
    /// not in the second, and by whether [`State::recent`] has anything in it.
    /// Nothing is being polled; [`run`] is waiting out its backoff.
    Absent,
}

/// Everything this module knows, as one flat `Copy` record.
///
/// Small on purpose: the display copies the whole thing on every render rather
/// than borrowing it, which is what keeps the reader and the panel from ever
/// having to wait on each other.
#[derive(Clone, Copy)]
pub struct State {
    /// The chip's own state.
    pub health: Health,
    /// The most recent scan, kept after its hold expires — it is the record of
    /// what was last seen, not what is currently being shouted about.
    pub last: Option<Scan>,
    /// Whether [`State::last`] is still inside its [`TAG_HOLD`], i.e. whether
    /// the screen should lead with the card or with the waiting presentation.
    pub holding: bool,
    /// The last [`RECENT`] *distinct* identifiers, most recent first.
    pub recent: [Option<Seen>; RECENT],
    /// Cards presented since boot, counted the same way [`Seen::count`] is.
    pub scans: u32,
    /// Failed exchanges since boot, each of which cost a full re-bring-up.
    pub errors: u32,
}

impl State {
    /// The state before anything has happened, and what [`snapshot`] answers
    /// with on a board where [`run`] was never spawned at all — which is the
    /// honest answer there: `Starting`, nothing seen, nothing failed.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            health: Health::Starting,
            last: None,
            holding: false,
            recent: [None; RECENT],
            scans: 0,
            errors: 0,
        }
    }

    /// Fold a fresh scan in: it becomes [`State::last`], and its identifier
    /// moves to the front of the ring, bumping the count if it was already
    /// there and pushing the oldest entry off the end if it was not.
    fn record(&mut self, scan: Scan) {
        self.scans = self.scans.saturating_add(1);
        self.last = Some(scan);
        self.holding = true;

        let previous = self.recent.iter().enumerate().find_map(|(index, entry)| {
            entry
                .filter(|seen| seen.family == scan.family && seen.id == scan.id)
                .map(|seen| (index, seen))
        });

        let entry = match previous {
            // Already known: keep its count and move it to the front.
            Some((index, mut seen)) => {
                seen.count = seen.count.saturating_add(1);
                seen.at = scan.at;
                self.recent.copy_within(..index, 1);
                seen
            }
            // New: everything shifts down one and the last falls off.
            None => {
                self.recent.rotate_right(1);
                Seen {
                    family: scan.family,
                    id: scan.id,
                    count: 1,
                    at: scan.at,
                }
            }
        };
        self.recent[0] = Some(entry);
    }
}

/// The same value [`State::new`] returns, for callers who reach for the trait.
///
/// There is nothing to choose between them: "nothing has happened yet" is both
/// the natural default and the state this module genuinely starts in.
impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

// -- publication -------------------------------------------------------------

/// Receiver slots on [`STATE`]: one for the display's NFC screen, one spare for
/// the next consumer (`/metrics`, most likely) so that adding one is not also
/// an edit here.
///
/// A slot is a *receiver*, not a subscriber count: [`Watch::receiver`] hands
/// out `None` past this number rather than failing loudly.
const STATE_SLOTS: usize = 2;

/// The published reader state. A [`CriticalSectionRawMutex`] because the
/// producer and the consumers are different tasks, exactly like
/// [`crate::status`]'s watch.
static STATE: Watch<CriticalSectionRawMutex, State, STATE_SLOTS> = Watch::new();

/// Subscribes to reader-state changes — the *wake* half of what the display
/// wants. `None` once [`STATE_SLOTS`] receivers are already out.
#[must_use]
pub fn receiver() -> Option<Receiver<'static, CriticalSectionRawMutex, State, STATE_SLOTS>> {
    STATE.receiver()
}

/// The current reader state — the *content* half.
///
/// Never blocks and never waits on the reader task. Falls back to
/// [`State::new`] before the first publication (a window [`run`] closes before
/// its first await) and on a board where the task was never spawned.
#[must_use]
pub fn snapshot() -> State {
    STATE.try_get().unwrap_or(State::new())
}

// -- the task ----------------------------------------------------------------

/// Brings the reader up and polls it forever.
///
/// Spawn once with a constructed [`Reader`]; it waits for nothing at start-up,
/// needs neither radio, and cannot delay anything else. Every failure in here
/// is a published [`State`] and a retry — nothing panics, nothing returns, and
/// this task is deliberately not on the watchdog's list, for the reason the
/// display task is not either: a reader nobody plugged in must not reboot a
/// board whose actual job is the BLE bridge.
#[embassy_executor::task]
pub async fn run(mut reader: Reader) {
    let publish = STATE.sender();
    let mut state = State::new();
    // Published before the first await, so the screen has something honest to
    // draw from its very first paint.
    publish.send(state);

    // Pacing only, and non-blocking: see the module docs. A board where the
    // display never took its sender — or where the slot was already gone —
    // simply polls at `POLL_SLOW` forever, which is the safe direction.
    let mut screens = crate::display::screens();
    if screens.is_none() {
        warn!("nfc: no screen receiver left, polling at the background rate always");
    }
    let mut screen = Screen::Dashboard;

    let mut backoff = INIT_BACKOFF_MIN;

    loop {
        if let Some(firmware) = bring_up(&mut reader).await {
            state.health = Health::Ready {
                version: firmware.version,
                revision: firmware.revision,
            };
            publish.send(state);

            // Identity of the card the screen is currently about, so a card
            // left sitting on the reader is reported once rather than once per
            // poll. Cleared as soon as a poll comes back empty, which is what
            // lets the same card be scanned again by lifting and re-presenting
            // it. Task-local: it is a fact about this stint, not about the
            // world, and nothing outside the loop has any use for it.
            let mut shown: Option<(Family, Id)> = None;

            // Poll until the chip stops answering. Every path out of this inner
            // loop is an error, which is what makes the outer loop's backoff
            // the single place a failure is waited out.
            loop {
                if let Some(receiver) = screens.as_mut()
                    && let Some(latest) = receiver.try_changed()
                {
                    screen = latest;
                }

                match scan_once(&mut reader).await {
                    Ok(Some(scan)) => {
                        // A successful exchange is what earns the backoff its
                        // reset — not a successful bring-up, which a chip that
                        // wakes and then goes quiet would keep handing out.
                        backoff = INIT_BACKOFF_MIN;

                        let ident = Some((scan.family, scan.id));
                        if ident != shown {
                            shown = ident;
                            log_scan(&scan);
                            state.record(scan);
                            publish.send(state);

                            // Hold the card on the glass. Polling is paused
                            // meanwhile, which costs nothing: the field is
                            // already down.
                            Timer::after(TAG_HOLD).await;
                            state.holding = false;
                            publish.send(state);
                        }
                        // Otherwise the same card is still there: nothing new.
                    }
                    Ok(None) => {
                        backoff = INIT_BACKOFF_MIN;
                        shown = None;
                    }
                    Err(error) => {
                        warn!("nfc: poll failed ({})", Debug2Format(&error));
                        state.errors = state.errors.saturating_add(1);
                        break;
                    }
                }

                Timer::after(if matches!(screen, Screen::Nfc) {
                    POLL_FAST
                } else {
                    POLL_SLOW
                })
                .await;
            }
        }

        // Either the bring-up failed or the poll loop gave up on the chip.
        // Say so, wait, and try the whole thing again from `wake_up` — which
        // is also the driver's own resynchronisation path, so a chip left
        // holding a stale frame gets a clean start rather than a guess.
        state.health = Health::Absent;
        state.holding = false;
        publish.send(state);

        Timer::after(backoff).await;
        backoff = (backoff * 2).min(INIT_BACKOFF_MAX);
    }
}

/// Wake the chip, configure it as a plain reader, and read back its firmware
/// version.
///
/// `None` on any failure, logged and nothing more: the dashboard does not need
/// a card reader, and a board with a dead PN532 is still a perfectly good
/// coffee counter.
///
/// [`Pn532::init`]'s `FirmwareVersion` is the cheapest end-to-end wiring check
/// there is — `is_pn532` only holds if the bit order, the mode and the wake-up
/// are all right — so it is logged in full even though only two of its four
/// bytes reach the glass.
#[inline(never)]
async fn bring_up(reader: &mut Reader) -> Option<pn532_async::FirmwareVersion> {
    let firmware = match reader.init(&mut Delay).await {
        Ok(firmware) => firmware,
        Err(error) => {
            warn!(
                "nfc: bring-up failed, the card screen will say so ({})",
                Debug2Format(&error)
            );
            return None;
        }
    };

    info!(
        "nfc: PN532 ic=0x{=u8:02x} v{=u8}.{=u8} support=0x{=u8:02x} (is_pn532={=bool})",
        firmware.ic,
        firmware.version,
        firmware.revision,
        firmware.support,
        firmware.is_pn532()
    );

    // Without this the chip retries passive activation forever and a poll
    // simply never returns until a card shows up — which would hold nothing
    // (the bus is given back) but would also never let the field come down.
    if let Err(error) = reader
        .set_passive_activation_retries(ACTIVATION_RETRIES)
        .await
    {
        warn!(
            "nfc: could not bound activation retries ({})",
            Debug2Format(&error)
        );
        return None;
    }

    Some(firmware)
}

/// One field-up / poll / field-down cycle.
///
/// The field comes back down **whatever happened**, including when the poll
/// itself failed — that is the whole shape of this function and the reason it
/// is not folded into [`poll`]. Splitting the two also keeps each `async fn`'s
/// state machine small, which is the same discipline every SPI helper in this
/// tree follows.
///
/// One honest caveat about the power budget: a panel refresh holds the shared
/// bus for around two seconds, so a poll that starts just before one can spend
/// that long waiting for the mutex *with the field already up*. It costs a rare
/// extra couple of amp-seconds' worth of nothing — refreshes are minutes apart
/// and the field is otherwise up for tens of milliseconds — and it is the price
/// of the two peripherals sharing pins at all. It cannot cause an
/// [`IrqTimeout`]: the bound is on the wait for a frame, which only ever starts
/// after a transaction has completed and the bus is back.
#[inline(never)]
async fn scan_once(reader: &mut Reader) -> Result<Option<Scan>, ReaderError> {
    reader.rf_field(true).await?;
    let found = poll(reader).await;
    let down = reader.rf_field(false).await;
    // The poll's own error wins: it is the one that says what went wrong,
    // and a field that could not be lowered afterwards is a consequence of it.
    let found = found?;
    down?;
    Ok(found)
}

/// Poll the three card families in turn and identify whatever answers.
///
/// Type A first, because it is almost everything; then FeliCa, then Type B.
/// Each activated target is released before returning, so the chip's
/// two-target table can never fill up. The RF field is assumed already up.
#[inline(never)]
async fn poll(reader: &mut Reader) -> Result<Option<Scan>, ReaderError> {
    let at = Instant::now();

    if let Some(target) = reader.detect_card().await? {
        reader.release_target(target.tg).await?;
        let print = fingerprint::identify(target.atqa, target.sak, target.uid.len());
        return Ok(Some(Scan {
            family: Family::TypeA,
            id: Id::new(target.uid.as_bytes()),
            atqa: Some(target.atqa),
            sak: Some(target.sak),
            label: match print.kind {
                CardKind::Unknown => None,
                kind => Some(kind.name()),
            },
            certain: certain(print.kind),
            at,
        }));
    }

    if let Some(target) = reader.detect_felica(FelicaBaud::Kbps212).await? {
        reader.release_target(target.tg).await?;
        return Ok(Some(Scan {
            family: Family::Felica,
            id: Id::new(&target.idm),
            atqa: None,
            sak: None,
            // The system code, when the card returned one, names the *service*
            // rather than the chip — and it is read off the card rather than
            // inferred, so nothing about it is a guess.
            label: target
                .system_code
                .and_then(nfc_cards::felica::system_code_name),
            certain: true,
            at,
        }));
    }

    if let Some(target) = reader.detect_type_b().await? {
        reader.release_target(target.tg).await?;
        return Ok(Some(Scan {
            family: Family::TypeB,
            id: Id::new(&target.pupi),
            atqa: None,
            sak: None,
            // All anticollision discloses about a Type B card is whether it
            // will speak T=CL. That is a capability the card asserted about
            // itself, not an identification, so it is not a guess either.
            label: nfc_cards::type_b::is_iso14443_4(&target.protocol_info)
                .then_some("ISO/IEC 14443-4"),
            certain: true,
            at,
        }));
    }

    Ok(None)
}

/// One line per presented card, which is what makes a bring-up session over
/// USB worth having at all.
///
/// Split out of [`run`] so the formatting temporaries do not live in the task's
/// state machine across the [`TAG_HOLD`] that follows.
#[inline(never)]
fn log_scan(scan: &Scan) {
    info!(
        "nfc: {} {=str} {=[u8]:02x} atqa={} sak={} -> {} (certain={=bool})",
        scan.family,
        scan.family.id_key(),
        scan.id.as_bytes(),
        scan.atqa,
        scan.sak,
        scan.label,
        scan.certain
    );
}
