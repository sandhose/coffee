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
//! key dictionary, even though `nfc-cards` implements both. The question this
//! screen answers is "what does the hardware see when I put this card on it",
//! and the answer is an ATQA, a SAK, a UID and a family. Reading further is a
//! different feature with a different power budget.
//!
//! The one exception is [`pn532_async::desfire`]'s keyless probe, and it is
//! scoped so tightly it does not disturb any of the above. It runs only when
//! the fingerprint says [`FollowUp::Desfire`], only on the poll that *first*
//! sees a given card (a badge left sitting on the reader is not re-probed), and
//! it reaches nothing but [`defmt`]: no [`State`] field, no glass, no metric.
//! It exists because `GetVersion` and `GetApplicationIDs` answer without
//! authentication, and what they answer — chip generation, storage size,
//! production batch and week, the vendor's application IDs — is the only
//! per-card provenance a reader can obtain at all. It is a bring-up log, so
//! failures are a `warn!` and the scan carries on: a probe is emphatically not
//! load-bearing either.
//!
//! Two costs to know about. It allocates (the report collects into `Vec`s,
//! bounded by the probe's own `MAX_APPS`/`MAX_FILES`/`READ_CAP` caps), and it
//! holds the RF field up for the extra round trips — both only on a DESFire
//! tap, neither on the empty-reader path that runs all day.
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
use esp_hal::spi::master::SpiDma;
use nfc_cards::fingerprint::{self, CardKind, FollowUp};
use pn532_async::desfire::{self, DesfireReport, Verdict};
use pn532_async::{FelicaBaud, MAX_UID_LEN, Pn532, Uid};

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

// -- plumbing ----------------------------------------------------------------

/// The reader's slice of the shared SPI2 bus: its own CS and its own `Config`,
/// re-applied per transaction.
///
/// The same Rust type as [`crate::display::Device`] and deliberately its own
/// name, because the *configuration* is the opposite of the panel's in the one
/// way that matters: 1 MHz and **LSB-first in both directions**, against the
/// panel's 10 MHz MSB-first. That per-transaction re-apply is the entire reason
/// the bus was mutexed from the first line of display wiring (see `crate::bsp`).
pub type Device =
    SpiDeviceWithConfig<'static, NoopRawMutex, SpiDma<'static, Async>, Output<'static>>;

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
    /// Wrap the pin. `input` is the IRQ line with a pull-up, as
    /// [`crate::bsp::spi_devices`] configures it.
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

// -- the reader's record ------------------------------------------------------

/// [`Family`], [`Health`], [`Id`], [`Scan`] and [`State`] (with the `Seen`
/// entries it holds) — what a poll found, the recently-seen ring built from it,
/// and the flat record the display copies whole — now live in
/// `coffee_core::reader`, the same move
/// `crate::brew` made for the brew-tracking state machine: it is the crate
/// that can host-test [`State::record`]'s ring behaviour, and it carries the
/// `Uptime` seam this file converts through in [`poll`] below. Re-exported
/// here so every call site in this crate keeps compiling against
/// `crate::nfc::*` without knowing the record moved.
pub use coffee_core::reader::{Family, Health, Id, MAX_ID_LEN, Scan, State};

// `Id` is sized by `MAX_ID_LEN`, chosen to match `pn532_async::MAX_UID_LEN`
// (see that constant's doc comment). A future bump of either must not let the
// two silently drift apart and start truncating UIDs.
const _: () = assert!(MAX_ID_LEN >= MAX_UID_LEN);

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

                // `shown` doubles as the probe's "already done this one" mark:
                // it is exactly the card currently on the reader, so passing it
                // down is what keeps a resting badge from being re-probed once
                // per poll. See `poll`.
                match scan_once(&mut reader, shown).await {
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
async fn scan_once(
    reader: &mut Reader,
    seen: Option<(Family, Id)>,
) -> Result<Option<Scan>, ReaderError> {
    reader.rf_field(true).await?;
    let found = poll(reader, seen).await;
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
async fn poll(
    reader: &mut Reader,
    seen: Option<(Family, Id)>,
) -> Result<Option<Scan>, ReaderError> {
    // The one place a poll is stamped: everything downstream (`State::record`,
    // the display's `NfcView::age`) works in `Uptime`, coffee-core's
    // embassy-free clock — see `coffee_core::reader`'s module docs.
    let at = crate::clock::uptime(Instant::now());

    if let Some(target) = reader.detect_card().await? {
        let print = fingerprint::identify(target.atqa, target.sak, target.uid.len());
        let id = Id::new(target.uid.as_bytes());

        // Before the release, because the probe needs the target still
        // selected — and only for a card that was not already on the reader
        // last time round, so a resting badge costs one probe, not one a poll.
        if print.follow_up == FollowUp::Desfire && seen != Some((Family::TypeA, id)) {
            probe_desfire(reader, target.tg, &target.uid).await;
        }

        reader.release_target(target.tg).await?;
        return Ok(Some(Scan {
            family: Family::TypeA,
            id,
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

/// Run the keyless DESFire probe on an activated target and log what it found.
///
/// Infallible on purpose. The probe is a bring-up curiosity bolted onto a task
/// whose one rule is that nothing about the reader may be load-bearing, so a
/// transport failure here is a `warn!` and nothing else — in particular it is
/// *not* returned to [`poll`], where it would count against `state.errors` and
/// tip the loop into its back-off as though the chip had died.
///
/// Card-level refusals never even reach this: `probe` records a
/// `PERMISSION_DENIED` or `AUTHENTICATION_ERROR` in the report and walks on,
/// which on a vendor-locked access badge is the *expected* result rather than
/// a failure of any kind.
#[inline(never)]
async fn probe_desfire(reader: &mut Reader, tg: u8, uid: &Uid) {
    match desfire::probe(reader, tg, uid).await {
        Ok(report) => log_desfire(&report),
        Err(error) => warn!("nfc: DESFire probe failed ({})", Debug2Format(&error)),
    }
}

/// Spell out a [`DesfireReport`], which cannot spell out itself.
///
/// `pn532-async` is taken without its `defmt` feature (Cargo.toml says why),
/// and the report's `Vec`-bearing halves would not derive `Format` anyway, so
/// every field is written out by hand. That is no loss: a probe is read by a
/// human over USB once per new card, and the interesting parts — the batch, the
/// access-rights nibbles — want naming rather than a derive's field dump.
#[inline(never)]
fn log_desfire(report: &DesfireReport) {
    if let Some(version) = report.version {
        // Storage is `2^(code>>1)` bytes; the code is logged raw because an odd
        // code means "between this size and the next", which no single number
        // states honestly.
        info!(
            "nfc: desfire hw {=u8}.{=u8} sw {=u8}.{=u8} storage=0x{=u8:02x} \
             batch={=[u8]:02x} produced week {=u8:02x} of '{=u8:02x} uid={=[u8]:02x}",
            version.hw_major,
            version.hw_minor,
            version.sw_major,
            version.sw_minor,
            version.storage_size_code,
            &version.batch[..],
            version.prod_week,
            version.prod_year,
            &version.uid[..]
        );
    } else {
        info!("nfc: desfire GetVersion gave nothing usable");
    }

    if report.uid_looks_random {
        info!("nfc: desfire UID is randomised — the visible UID is not an identifier");
    }
    if report.app_listing_denied {
        info!("nfc: desfire application listing refused without a key");
    }

    info!(
        "nfc: desfire {=usize} application(s)",
        report.applications.len()
    );
    for app in &report.applications {
        info!(
            "nfc:   aid {=[u8]:02x} select_ok={=bool} listing_denied={=bool} files={=usize}",
            &app.aid[..],
            app.select_ok,
            app.file_listing_denied,
            app.files.len()
        );
        for file in &app.files {
            info!(
                "nfc:     file {=u8} type=0x{=u8:02x} comm=0x{=u8:02x} \
                 rights r={=u8:x} w={=u8:x} rw={=u8:x} change={=u8:x} free={=bool}",
                file.file_no,
                file.file_type,
                file.comm_mode,
                file.read,
                file.write,
                file.read_write,
                file.change,
                file.free_readable
            );
            if let Some(data) = &file.data {
                info!(
                    "nfc:       data {=[u8]:02x} truncated={=bool}",
                    &data[..], file.data_truncated
                );
            }
        }
    }

    match report.verdict() {
        Verdict::StaticUidLikely => {
            info!("nfc: desfire verdict: static UID, linkable by any reader");
        }
        Verdict::FreeReadableData { aid, file_no } => {
            info!(
                "nfc: desfire verdict: file {=u8} of aid {=[u8]:02x} read with no key",
                file_no,
                &aid[..]
            );
        }
        Verdict::LockedNeedsKey => {
            info!("nfc: desfire verdict: locked, everything needs a key");
        }
    }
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
