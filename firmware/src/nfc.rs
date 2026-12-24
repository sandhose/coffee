//! The PN532 card reader: one task, and the bookkeeping it publishes.
//!
//! WIRING.md is the pin map, `pn532_async`'s module docs are the protocol.
//! This module is the policy between them, built on one rule: nothing else on
//! the board may depend on this reader. The board's job is the BLE bridge and
//! the panel; a PN532 that is unplugged, half-soldered, in I2C mode or dead has
//! to be a screen that says so, never a delay, a wedged task or a held bus.
//!
//! Concretely:
//!
//! - Nothing is initialised in `main`. The chip is constructed there and woken
//!   here, inside the task, after the first display paint, so a chip that is
//!   slow to answer, or never answers, does not delay the glass.
//! - The bus is only held for a transaction. Waiting for a card is an `await`
//!   on the IRQ pin, not bus traffic, so a two-second panel refresh and a card
//!   poll interleave freely (see the driver's "Sharing the bus").
//! - The RF field is duty-cycled: up for a poll, down before the sleep, even
//!   when the poll failed. 100-150 mA on a rail that also feeds a Wi-Fi radio
//!   is fine in bursts and thermally marginal sustained (WIRING.md).
//! - A dead chip backs off. Init failure is a published [`Health::Absent`], a
//!   wait that doubles from [`INIT_BACKOFF_MIN`] to [`INIT_BACKOFF_MAX`], and
//!   another try, so a reader plugged in at runtime starts working on its own.
//!
//! # Exploration mode
//!
//! This identifies cards rather than reading them. Every poll stops at
//! anticollision (the ATQA, SAK and UID a reader gets while activating a
//! target) and releases the target immediately. No NDEF and no MIFARE key
//! dictionary, even though `nfc-cards` implements both: reading further would
//! need a different power budget.
//!
//! The one exception is [`pn532_async::desfire`]'s keyless probe. It runs only
//! when the fingerprint says [`FollowUp::Desfire`], only on the poll that first
//! sees a given card (a badge left on the reader is not re-probed), and its
//! output reaches only [`defmt`]: no [`State`] field, no glass, no metric.
//! `GetVersion` and `GetApplicationIDs` answer without authentication, and
//! their answers (chip generation, storage size, production batch and week, the
//! vendor's application IDs) are the only per-card provenance a reader can
//! obtain. Probe failures are a `warn!` and the scan carries on.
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
//! A [`Watch`], as for [`crate::status`]: a scan result is a level, with one
//! current [`State`] of which a late reader only wants the newest. [`receiver`]
//! is the wake (the display arms a redraw on `changed()`), [`snapshot`] is the
//! content, and neither blocks: the display task must never `await` this one.
//!
//! # And how this task hears about the display
//!
//! One-way, and only for pacing: the display calls [`set_foreground`] when the
//! selected screen changes, and this task samples the flag before each poll to
//! decide whether to wait [`POLL_FAST`] or [`POLL_SLOW`]. Polling runs on every
//! screen and only its rate changes.

use core::sync::atomic::{AtomicBool, Ordering};

use defmt::{Debug2Format, debug, info, warn};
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

// -- tuning ------------------------------------------------------------------

/// How long the RF field stays down between polls while the NFC screen is on
/// the glass. Duty-cycling keeps the average draw off the LDO (WIRING.md).
const POLL_FAST: Duration = Duration::from_millis(300);

/// The same, while some other screen is up.
///
/// Polling never stops, but off the NFC screen it runs at a fifth of the RF
/// duty cycle while still noticing a tap inside two seconds.
const POLL_SLOW: Duration = Duration::from_millis(1_500);

/// Retries the chip gives each `InListPassiveTarget` before reporting "no
/// card". A few milliseconds each, so this bounds one family's poll at a few
/// tens of ms — and three families at well under a tenth of a second.
const ACTIVATION_RETRIES: u8 = 5;

/// How long a scanned card stays the subject of the screen before the waiting
/// presentation comes back.
///
/// Polling is suspended for the duration, which also debounces the card still
/// sitting on the reader. The identifier stays in [`State::recent`] with its
/// count and age after the hold expires.
const TAG_HOLD: Duration = Duration::from_secs(4);

/// First wait after a failed bring-up, doubling to [`INIT_BACKOFF_MAX`].
const INIT_BACKOFF_MIN: Duration = Duration::from_secs(5);

/// Ceiling on that doubling. A minute is short enough that a reader plugged in
/// while the board is running starts working inside one, and long enough that
/// a board with no reader at all is not talking to itself all day.
const INIT_BACKOFF_MAX: Duration = Duration::from_secs(60);

/// How long the IRQ line may stay high before [`Irq`] gives up on it (see
/// [`Irq`]).
///
/// Two seconds against a worst case of a few tens of milliseconds: the only
/// waits in the driver are for a frame the chip has already been asked for, and
/// [`ACTIVATION_RETRIES`] bounds the longest of them. The margin is for the
/// executor, since this core also runs the Wi-Fi/BLE radio and a scheduling
/// delay must not be mistaken for a dead reader.
const IRQ_TIMEOUT: Duration = Duration::from_secs(2);

// -- plumbing ----------------------------------------------------------------

/// The reader's slice of the shared SPI2 bus: its own CS and its own `Config`,
/// re-applied per transaction.
///
/// The same Rust type as [`crate::display::Device`], named separately because
/// the configuration differs: 1 MHz and LSB-first in both directions, against
/// the panel's 10 MHz MSB-first. That per-transaction re-apply is why the bus
/// is shared through a mutex (see `crate::bsp`).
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
/// The driver has no host-side timeouts: racing a half-finished exchange leaves
/// the chip holding a frame nobody will read, and everything after that is off
/// by one frame. It bounds the chip's own search instead
/// ([`Pn532::set_passive_activation_retries`]), which covers the one command
/// that can search forever.
///
/// That does not cover no chip at all. With nothing driving IRQ the pull-up
/// holds it high, the first `SAMConfiguration` parks on `wait_for_low`, and the
/// task sits in an await nothing can cancel. The bus was given back before the
/// wait, so nothing else notices, but the screen would say "starting" forever
/// instead of reporting the reader absent.
///
/// The bound goes on the pin rather than around the driver's futures. Wrapping
/// `init` or a poll in a `select` against a timer could drop a future inside an
/// SPI transaction, leaving chip-select asserted with the mutex released, and
/// the PN532 would read the panel's next refresh as commands. Failing the pin's
/// `Wait` hands the driver an ordinary `Err` from a point where the transaction
/// has completed and the bus is back.
///
/// After a timeout the chip may still answer, and that stale frame would
/// desynchronise the next exchange. [`run`] therefore treats any error as a
/// lost chip and goes back through the full bring-up, including `wake_up`,
/// which is the resynchronisation the driver documents for power-on.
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

/// Every wait is bounded, not only the `wait_for_low` the driver uses, so the
/// behaviour does not depend on which method a caller picks.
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
/// entries it holds): what a poll found, the recently-seen ring built from it,
/// and the flat record the display copies whole. They live in
/// `coffee_core::reader` so [`State::record`]'s ring behaviour can be
/// host-tested, and are stamped in `Uptime`, which [`poll`] converts to.
pub use coffee_core::reader::{Family, Health, Id, MAX_ID_LEN, Scan, State};

// `Id` is sized by `MAX_ID_LEN`, chosen to match `pn532_async::MAX_UID_LEN`
// (see that constant's doc comment); a smaller `MAX_ID_LEN` would truncate
// UIDs.
const _: () = assert!(MAX_ID_LEN >= MAX_UID_LEN);

/// Whether a fingerprint names one chip or a family of chips that anticollision
/// cannot tell apart.
///
/// NXP's AN10833, the decision tree `nfc_cards::fingerprint::identify`
/// implements, says SAK alone is not a card ID and lists which of its answers
/// are ambiguous. This is that list, as the bit the screen uses to mark a guess
/// as a guess.
///
/// A wording judgement rather than a protocol fact, so it lives here beside the
/// screen rather than in the driver crate, where the table itself is tested.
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

/// Receiver slots on [`STATE`]: one for the display's NFC screen, one spare.
///
/// [`Watch::receiver`] returns `None` past this number rather than failing
/// loudly.
const STATE_SLOTS: usize = 2;

/// The published reader state.
static STATE: Watch<CriticalSectionRawMutex, State, STATE_SLOTS> = Watch::new();

/// Subscribes to reader-state changes, the wake half of what the display
/// wants. `None` once [`STATE_SLOTS`] receivers are already out.
#[must_use]
pub fn receiver() -> Option<Receiver<'static, CriticalSectionRawMutex, State, STATE_SLOTS>> {
    STATE.receiver()
}

/// The current reader state, the content half.
///
/// Never blocks and never waits on the reader task. Falls back to
/// [`State::new`] before the first publication (a window [`run`] closes before
/// its first await) and on a board where the task was never spawned.
#[must_use]
pub fn snapshot() -> State {
    STATE.try_get().unwrap_or(State::new())
}

/// Whether the card screen is on the glass.
static FOREGROUND: AtomicBool = AtomicBool::new(false);

/// Tells the reader whether the card screen is up, which sets its poll rate.
///
/// Takes effect at the end of the poll or wait in progress, at most
/// [`POLL_SLOW`] later on an idle reader; it does not wake the task.
pub fn set_foreground(foreground: bool) {
    FOREGROUND.store(foreground, Ordering::Relaxed);
}

// -- the task ----------------------------------------------------------------

/// Brings the reader up and polls it forever.
///
/// Spawn once with a constructed [`Reader`]; it waits for nothing at start-up,
/// needs neither radio, and cannot delay anything else. Every failure in here
/// is a published [`State`] and a retry; nothing panics or returns. Not on the
/// watchdog's list: a reader nobody plugged in must not reboot the board.
#[embassy_executor::task]
pub async fn run(mut reader: Reader) {
    let publish = STATE.sender();
    let mut state = State::new();
    // Published before the first await, so the screen has a state from its
    // first paint.
    publish.send(state);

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
            // poll. Cleared as soon as a poll comes back empty, so the same
            // card can be scanned again by lifting and re-presenting it.
            let mut shown: Option<(Family, Id)> = None;

            // Poll until the chip stops answering. Every path out of this inner
            // loop is an error, so the outer loop's backoff is the single place
            // a failure is waited out.
            loop {
                let foreground = FOREGROUND.load(Ordering::Relaxed);

                // `shown` doubles as the probe's "already done this one" mark,
                // so a resting badge is not re-probed once per poll. See `poll`.
                match scan_once(&mut reader, shown).await {
                    Ok(Some(scan)) => {
                        // The backoff resets on a successful exchange, not on a
                        // successful bring-up, which a chip that wakes and then
                        // goes quiet would keep passing.
                        backoff = INIT_BACKOFF_MIN;

                        let ident = Some((scan.family, scan.id));
                        if ident != shown {
                            shown = ident;
                            log_scan(&scan);
                            state.record(scan);
                            publish.send(state);

                            // Hold the card on the glass. Polling is paused
                            // meanwhile, with the field already down.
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

                Timer::after(if foreground { POLL_FAST } else { POLL_SLOW }).await;
            }
        }

        // Either the bring-up failed or the poll loop gave up on the chip.
        // Say so, wait, and try again from `wake_up`, which is also the
        // driver's resynchronisation path for a chip holding a stale frame.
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
/// `None` on any failure, logged and nothing more.
///
/// [`Pn532::init`]'s `FirmwareVersion` is the cheapest end-to-end wiring check:
/// `is_pn532` only holds if the bit order, the mode and the wake-up are all
/// right. So it is logged in full, though only two of its four bytes reach the
/// glass.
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
    // never returns until a card shows up, so the field never comes down.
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
/// The field comes back down whatever happened, including when the poll itself
/// failed, which is why this is not folded into [`poll`]. Splitting the two
/// also keeps each `async fn`'s state machine small.
///
/// A panel refresh holds the shared bus for around two seconds, so a poll that
/// starts just before one can wait that long for the mutex with the field
/// already up. Refreshes are minutes apart, so this is rare. It cannot cause an
/// [`IrqTimeout`]: the bound is on the wait for a frame, which only starts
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
    // The one place a poll is stamped: everything downstream works in
    // `Uptime`, coffee-core's embassy-free clock (see `coffee_core::reader`).
    let at = crate::clock::uptime(Instant::now());

    if let Some(target) = reader.detect_card().await? {
        let print = fingerprint::identify(target.atqa, target.sak, target.uid.len());
        let id = Id::new(target.uid.as_bytes());

        // Before the release, because the probe needs the target still
        // selected, and only for a card not already on the reader last poll.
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
            // The system code, when the card returned one, names the service
            // rather than the chip, and is read off the card, not inferred.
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
            // will speak T=CL, a capability the card asserts rather than a
            // guess.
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
/// Infallible: a transport failure is a `warn!` and is not returned to
/// [`poll`], where it would count against `state.errors` and tip the loop into
/// its back-off as though the chip had died.
///
/// Card-level refusals never reach this: `probe` records a `PERMISSION_DENIED`
/// or `AUTHENTICATION_ERROR` in the report and carries on, the expected result
/// on a vendor-locked access badge.
#[inline(never)]
async fn probe_desfire(reader: &mut Reader, tg: u8, uid: &Uid) {
    match desfire::probe(reader, tg, uid).await {
        Ok(report) => log_desfire(&report),
        Err(error) => warn!("nfc: DESFire probe failed ({})", Debug2Format(&error)),
    }
}

/// Spell out a [`DesfireReport`], which cannot spell out itself.
///
/// `pn532-async` is taken without its `defmt` feature (see Cargo.toml), and the
/// report's `Vec`-bearing halves would not derive `Format` anyway, so every
/// field is written out by hand, with the batch and access-rights nibbles
/// named. All of it at `debug`, like the identifiers in [`log_scan`].
#[inline(never)]
fn log_desfire(report: &DesfireReport) {
    if let Some(version) = report.version {
        // Storage is `2^(code>>1)` bytes; the code is logged raw because an odd
        // code means "between this size and the next".
        debug!(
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
        debug!("nfc: desfire GetVersion gave nothing usable");
    }

    if report.uid_looks_random {
        debug!("nfc: desfire UID is randomised — the visible UID is not an identifier");
    }
    if report.app_listing_denied {
        debug!("nfc: desfire application listing refused without a key");
    }

    debug!(
        "nfc: desfire {=usize} application(s)",
        report.applications.len()
    );
    for app in &report.applications {
        debug!(
            "nfc:   aid {=[u8]:02x} select_ok={=bool} listing_denied={=bool} files={=usize}",
            &app.aid[..],
            app.select_ok,
            app.file_listing_denied,
            app.files.len()
        );
        for file in &app.files {
            debug!(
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
                debug!(
                    "nfc:       data {=[u8]:02x} truncated={=bool}",
                    &data[..],
                    file.data_truncated
                );
            }
        }
    }

    match report.verdict() {
        Verdict::StaticUidLikely => {
            debug!("nfc: desfire verdict: static UID, linkable by any reader");
        }
        Verdict::FreeReadableData { aid, file_no } => {
            debug!(
                "nfc: desfire verdict: file {=u8} of aid {=[u8]:02x} read with no key",
                file_no,
                &aid[..]
            );
        }
        Verdict::LockedNeedsKey => {
            debug!("nfc: desfire verdict: locked, everything needs a key");
        }
    }
}

/// One line per presented card, and its identifiers at `debug`: those must not
/// reach the log ring, which is read over the network.
///
/// Split out of [`run`] so the formatting temporaries do not live in the task's
/// state machine across the [`TAG_HOLD`] that follows.
#[inline(never)]
fn log_scan(scan: &Scan) {
    info!("nfc: {} card presented: {}", scan.family, scan.label);
    debug!(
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
