//! Over-the-air updates: the slot writer behind `POST /update`, the manual
//! `POST /update/revert` escape hatch, and the boot-time fail-safe that undoes
//! an update the device cannot prove it survived.
//!
//! The design is OTA.md. The partition table and the boot logging live in
//! [`crate::storage`]; the HTTP surface (routing, the bearer token, what a
//! rejection looks like on the wire) is [`crate::http`]. This module owns the
//! flash and otadata side.
//!
//! # What the stock bootloader gives us, and what it does not
//!
//! espflash's prebuilt ESP-IDF bootloader verifies the selected image on every
//! boot (magic byte, segment sanity, checksum and the appended SHA-256) and
//! walks to the other slot when that fails, so a truncated or corrupted upload
//! cannot brick the board.
//!
//! It lacks the automatic `New -> PendingVerify -> Aborted` walk (that needs
//! `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`, off by default), i.e. rollback when
//! a valid image boots and then wedges. It does honour
//! `ota_state == Invalid/Aborted` when choosing between the two otadata entries
//! (`bootloader_common_ota_select_invalid()` is behind no `#ifdef`). So the
//! fail-safe here inverts the default:
//!
//! 1. A trial boot (state `New`, and the booted slot is the selected one) marks
//!    itself `Invalid` immediately, in [`init`], before the radios exist. From
//!    then on any reset (panic, watchdog, power cut, [`crate::http`] wedging)
//!    comes back on the previous slot.
//! 2. [`self_test`] then has [`SELF_TEST_WINDOW`] to prove the new image works,
//!    and only then writes `Valid`.
//! 3. If it cannot, it resets: otadata already says `Invalid`, so the
//!    bootloader picks the old slot.
//!
//! The residual brick window is an image that passes SHA-256 and hangs before
//! step 1: a few hundred microseconds of `esp_hal::init` and
//! [`crate::storage::init`]. USB recovery is always possible.
//!
//! ## What the self-test checks, and what it does not
//!
//! Wi-Fi associated, a DHCPv4 lease, and the metrics server listening: with
//! all three, the next update can be pushed remotely.
//!
//! The BLE session to the coffee machine is not a criterion. The machine being
//! out of range is a normal state (docs/archive/STATS.md,
//! "Machine-out-of-range is a first-class state"), and an update pushed away
//! from the machine must not roll itself back. `jura_ble_connected` reports BLE
//! problems; the watchdog catches BLE wedging.
//!
//! # Talking to otadata
//!
//! Through `esp-bootloader-esp-idf`'s
//! [`Ota`](esp_bootloader_esp_idf::ota::Ota), via [`Slots::with_otadata`],
//! never by hand. Three of its behaviours shape the code below:
//!
//! - `current_app_partition()` is not "which slot am I". It picks the highest
//!   sequence number and ignores `ota_state` entirely, so after a revert it
//!   names the slot that was rejected. Identity comes from [`Slots::booted`]
//!   (the MMU mapping) and the target is always the other slot.
//! - `OtaUpdater::activate_next_partition()` is not usable here. It derives
//!   the next slot from `current_app_partition()`. On the blank otadata a USB
//!   flash leaves behind that is `Factory`, which it maps to `Ota0` (the
//!   booted slot), and its way around the booted slot then adds 2 to
//!   `Factory`'s `ota_app_number()`, which is `0 - 0x10`: it underflows (a
//!   panic in a debug build) and lands back on the booted slot.
//!   [`Update::apply`] selects the target explicitly instead.
//! - `set_current_app_partition(Ota1)` from a blank otadata writes sequence
//!   0. Its increment arithmetic works out to `(1 + 1 + 2) % 2 == 0` for two
//!   slots, and sequence 0 makes both the crate's own reader and ESP-IDF's
//!   compute `(0 - 1) % 2` on unsigned values. [`select`] steps through `Ota0`
//!   first (sequence 1, then 2), which is well defined in both.
//!
//! # Flash, the radios and the watchdog
//!
//! The image goes to flash one 4 KiB sector per shared-mutex acquisition, with
//! a `yield_now()` in between, like every other flash user in this firmware, so
//! a 30-second update does not cost the history a record ([`crate::storage`]).
//! Each sector is an erase (~30–45 ms) plus a program (~10 ms) of globally
//! masked interrupts, because esp-storage wraps every ROM call in one; the
//! only mitigation is keeping each window short and yielding between them.
//!
//! The write loop also feeds the watchdog itself ([`crate::wdt::feed_now`]);
//! see `crate::wdt`'s module docs.
//!
//! # The `/update` flow, end to end
//!
//! ```text
//! POST /update  Authorization: Bearer $OTA_TOKEN  Content-Length: N
//!   -> token checked before anything else touches the body
//!   -> N validated against the slot size (and 4-byte alignment) *before* it
//!   -> the update lock taken, or 409 if one is already running
//!   -> first sector read, image header checked (0xE9, chip 13, digest flag)
//!   -> sectors erased+written one at a time, yielding and feeding the WDT
//!   -> the whole slot read back, SHA-256'd, compared with the image's own
//!      trailing digest — the same check the bootloader will make
//!   -> otadata: select the target slot, state = New
//!   -> 200, then a reset once the response has drained
//! ```
//!
//! Every rejection before the last two steps leaves the target slot half
//! written and otadata untouched, which is safe: nothing selects that slot.

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use defmt::{error, info, warn};
use embassy_futures::yield_now;
use embassy_net::Stack;
use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, NoopRawMutex};
use embassy_sync::mutex::{Mutex, MutexGuard};
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer};
use embedded_io_async::Read;
use embedded_storage_async::nor_flash::{NorFlash as _, ReadNorFlash as _};
use esp_bootloader_esp_idf::ota::OtaImageState;
use esp_bootloader_esp_idf::partitions::{AppPartitionSubType, Error as PartitionsError};
use esp_hal::peripherals::SHA;
use esp_hal::sha::{Sha, Sha256};
use esp_hal::system::software_reset;
use static_cell::StaticCell;

use crate::storage::{FlashError, FlashPartition, SECTOR_SIZE, Slot, Slots};
use crate::{history, http, wdt};

/// Bytes of the ESP-IDF image header, all of which the pre-checks look at.
const HEADER_LEN: usize = 24;
/// Bytes of SHA-256 appended to every espflash-produced image.
const DIGEST_LEN: usize = 32;
/// `esp_image_header_t.magic`.
const IMAGE_MAGIC: u8 = 0xE9;
/// `esp_image_header_t.chip_id` for the ESP32-C6.
const CHIP_ID_ESP32C6: u16 = 13;
/// Smallest thing that could conceivably be an image. Only a sanity floor;
/// the digest check decides.
const MIN_IMAGE_LEN: u32 = (HEADER_LEN + DIGEST_LEN) as u32;

/// How long [`self_test`] has to see Wi-Fi, DHCP and the HTTP server, measured
/// from boot rather than from when the task starts.
///
/// The home AP sometimes answers a fresh boot with a string of
/// `NoAccessPointFound` rejections, and the board has taken over 3 minutes to
/// get a lease. A wider window only lengthens a dead-on-network build's one
/// trial boot; the MWDT still catches a hung one in seconds.
pub const SELF_TEST_WINDOW: Duration = Duration::from_secs(300);

/// How often [`self_test`] re-checks its criteria.
const SELF_TEST_POLL: Duration = Duration::from_secs(1);

/// How long a reset waits after being asked for, so the HTTP response it
/// answers has actually left the box.
///
/// The reset is performed by [`rebooter`] after `edge-http` has finished the
/// response and closed the socket, so this delay only has to cover the wire.
const RESET_DELAY: Duration = Duration::from_millis(500);

/// `jura_ota_state`: the OTA image state of the slot otadata *selects*, as a
/// small gauge value.
///
/// Selected, not booted: the two differ exactly when the selected image was
/// rejected, by the bootloader (it failed verification) or by this firmware (a
/// revert, or a self-test that never passed). `jura_ota_slot` is the one
/// running.
///
/// The first five are ESP-IDF's `esp_ota_img_states_t` numbering, so the
/// gauge can be read against Espressif's documentation; the last three are this
/// firmware's names for "otadata does not say". Do not renumber:
/// `coffee_core::render` has the same mapping in the exposition's HELP text.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
#[repr(u8)]
pub enum State {
    /// Freshly activated, never confirmed. Only ever observed by the boot that
    /// [`init`] immediately turns into [`State::Invalid`].
    New = 0,
    /// The bootloader asked for confirmation. Needs
    /// `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`, which the stock bootloader does
    /// not have, so this should never be observed here.
    PendingVerify = 1,
    /// Confirmed working by [`self_test`]. The steady state of a healthy board
    /// that was last updated over the air.
    Valid = 2,
    /// Explicitly rejected: a trial boot in progress (until its self-test
    /// passes), an image whose self-test timed out, or one reverted on
    /// purpose. A board staying here is the alertable state: it is running a
    /// fallback, not the image somebody last pushed.
    Invalid = 3,
    /// The bootloader gave up on a `PendingVerify`. Unreachable without
    /// rollback support; mapped for completeness.
    Aborted = 4,
    /// A slot is selected but carries no state, which is what
    /// `set_current_app_partition` leaves behind on its own.
    Undefined = 5,
    /// otadata selects nothing at all. The normal state after a USB flash: the
    /// runner erases otadata (see `firmware/.cargo/config.toml`), and the
    /// bootloader then simply boots the first app partition.
    NoSelection = 6,
    /// otadata could not be read or holds an entry that fails its CRC or
    /// state check, or there are no OTA slots at all.
    Unreadable = 7,
}

impl State {
    /// The state ESP-IDF's `ota_state` word means, for the gauge.
    fn from_image_state(state: OtaImageState) -> Self {
        match state {
            OtaImageState::New => Self::New,
            OtaImageState::PendingVerify => Self::PendingVerify,
            OtaImageState::Valid => Self::Valid,
            OtaImageState::Invalid => Self::Invalid,
            OtaImageState::Aborted => Self::Aborted,
            OtaImageState::Undefined => Self::Undefined,
        }
    }

    /// A value slot's worth of words, for the display's status screen.
    ///
    /// Short enough to fit beside a label on the panel; the canonical form is
    /// the gauge value documented in `coffee_core::render`'s HELP text.
    pub const fn label(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::PendingVerify => "pending",
            Self::Valid => "valid",
            // The alertable one: the board is running a fallback rather than
            // the image somebody last pushed.
            Self::Invalid => "invalid",
            Self::Aborted => "aborted",
            Self::Undefined => "undefined",
            // The normal state after a USB flash.
            Self::NoSelection => "usb flash",
            Self::Unreadable => "unreadable",
        }
    }
}

/// Why an update was refused, i.e. what the client is told.
///
/// None of these has touched otadata, so the running image keeps running.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Reject {
    /// This build has no OTA slots (see [`crate::storage::init`]), or the
    /// booted slot is unknown so there is no safe target.
    Unavailable,
    /// Another update is already running.
    Busy,
    /// No `Content-Length`. Without a length up front there is no way to refuse
    /// an oversized image before writing it.
    NoLength,
    /// The image does not fit the slot, or is too small/misaligned to be one.
    BadLength,
    /// The first bytes are not an ESP-IDF image (`magic != 0xE9`).
    NotAnImage,
    /// Built for a different chip.
    WrongChip,
    /// Built without an appended SHA-256, so nothing here (or in the
    /// bootloader) could verify it.
    NoDigest,
    /// The body ended early.
    Truncated,
    /// A flash erase, write or read failed.
    Flash,
    /// What was written back does not match the image's own digest.
    Digest,
    /// otadata could not be updated. The image is on flash and verified, but
    /// nothing selects it, so the board carries on as it was.
    Otadata,
}

impl Reject {
    /// HTTP status and reason phrase for this rejection.
    pub fn status(self) -> (u16, &'static str) {
        match self {
            Self::Unavailable => (503, "Service Unavailable"),
            Self::Busy => (409, "Conflict"),
            Self::NoLength => (411, "Length Required"),
            Self::BadLength => (413, "Payload Too Large"),
            Self::NotAnImage | Self::WrongChip | Self::NoDigest | Self::Truncated => {
                (400, "Bad Request")
            }
            Self::Flash | Self::Digest | Self::Otadata => (500, "Internal Server Error"),
        }
    }

    /// One line of plain text, for the response body and the log.
    pub fn message(self) -> &'static str {
        match self {
            Self::Unavailable => "no usable OTA slots on this device\n",
            Self::Busy => "an update is already in progress\n",
            Self::NoLength => "a Content-Length is required\n",
            Self::BadLength => "the image does not fit the slot\n",
            Self::NotAnImage => "not an ESP-IDF image (bad magic)\n",
            Self::WrongChip => "image built for a different chip\n",
            Self::NoDigest => "image has no appended SHA-256\n",
            Self::Truncated => "the body ended before Content-Length\n",
            Self::Flash => "writing the slot failed\n",
            Self::Digest => "the written image does not match its digest\n",
            Self::Otadata => "the image verified but otadata could not be updated\n",
        }
    }
}

/// `jura_ota_state`'s current value; see [`State`].
static STATE: AtomicU8 = AtomicU8::new(State::Unreadable as u8);

/// Whether this boot is a trial boot awaiting [`self_test`]'s verdict.
static TRIAL: AtomicBool = AtomicBool::new(false);

/// Set once a reset has been asked for, so [`rebooter`] can perform it out of
/// band. A `Signal` rather than a direct `software_reset()` at the call site:
/// the response the reset answers has to be written, finished and closed by
/// `edge-http` first, and that only happens after the handler returns.
static RESET: Signal<CriticalSectionRawMutex, &'static str> = Signal::new();

/// Holds [`Engine`] for the rest of the program's life. A `StaticCell` because
/// it borrows the flash singleton (via [`Slots`]) and owns the SHA peripheral,
/// neither of which exists before `main` hands them over, and because a
/// `Mutex<NoopRawMutex, _>` is not `Sync`.
static ENGINE: StaticCell<Mutex<NoopRawMutex, Engine>> = StaticCell::new();

/// The staging buffer an uploaded image passes through, one sector at a time.
///
/// `align(4)` so esp-storage writes straight out of it and reads straight into
/// it: an unaligned buffer sends both paths through their hidden 4 KiB
/// `FlashSectorBuffer` stack frame, which `#[deny(clippy::large_stack_frames)]`
/// cannot see. Kept inside [`Engine`], in `.bss` behind the update mutex, to
/// keep it off the stack too.
#[repr(align(4))]
struct Stage([u8; SECTOR_SIZE as usize]);

/// The resources only one update may have at a time: the staging buffer and
/// the SHA accelerator.
///
/// The slot geometry is not in here: it is `Copy` and needed by callers that
/// must never block on an update in progress (see [`Updater::slots`]).
struct Engine {
    /// The SHA-256 accelerator, used only by [`verify`]. Owned here rather
    /// than created per update because `Sha::new` consumes the peripheral.
    sha: Sha<'static>,
    buf: Stage,
}

/// Access to the update engine, handed out by [`init`].
///
/// `Copy`, like [`crate::storage::Rings`]: the HTTP handler and the self-test
/// task hold their own copies of the same handle.
#[derive(Clone, Copy)]
pub struct Updater {
    engine: &'static Mutex<NoopRawMutex, Engine>,
    slots: Slots,
}

/// An update in progress. Holding one is the concurrency guard (it owns the
/// engine's mutex), so a second `POST /update` is refused rather than queued
/// (see [`Updater::begin`]).
pub struct Update {
    engine: MutexGuard<'static, NoopRawMutex, Engine>,
    slots: Slots,
}

/// Brings up the OTA machinery and applies the boot-time fail-safe.
///
/// Call exactly once, straight after [`crate::storage::init`] and before
/// anything slow: the `Invalid` write below must happen before there is any
/// way to hang. Consumes the SHA peripheral, which nothing else in this
/// firmware uses.
///
/// Returns `None`, with `jura_ota_state` at [`State::Unreadable`], when there
/// are no OTA slots at all, which takes `/update` off the routing table.
pub async fn init(slots: Option<Slots>, sha: SHA<'static>) -> Option<Updater> {
    let Some(slots) = slots else {
        warn!("ota: no OTA slots, updates disabled");
        return None;
    };

    check_trial_boot(slots).await;

    Some(Updater {
        engine: ENGINE.init(Mutex::new(Engine {
            sha: Sha::new(sha),
            buf: Stage([0; SECTOR_SIZE as usize]),
        })),
        slots,
    })
}

/// Reads otadata, publishes [`STATE`], and, if this looks like the first boot
/// of a freshly activated image, marks it `Invalid` before anything else can
/// go wrong.
///
/// See the module docs for why marking first and confirming later is the only
/// fail-safe available with the stock bootloader.
async fn check_trial_boot(slots: Slots) {
    let booted = slots.booted();

    let outcome = slots
        .with_otadata(|ota| {
            let selected = ota
                .current_app_partition()
                .ok()
                .and_then(Slot::from_subtype);
            // `InvalidState` means otadata selects nothing, which is what every
            // USB flash leaves behind. Any other error is an entry that fails
            // its CRC or state check.
            let state = match ota.current_ota_state() {
                Ok(state) => State::from_image_state(state),
                Err(PartitionsError::InvalidState) => State::NoSelection,
                Err(_) => State::Unreadable,
            };

            let unconfirmed = matches!(state, State::New | State::PendingVerify);
            if unconfirmed {
                // Whether or not this is the slot that was selected, nothing
                // will clear an unconfirmed state on its own: the stock
                // bootloader has no rollback state machine. Writing `Invalid`
                // makes the next reset land on the other slot.
                match ota.set_current_ota_state(OtaImageState::Invalid) {
                    Ok(()) => return (State::Invalid, selected, true),
                    // Not a trial boot: the safety net it assumes is not there.
                    Err(e) => {
                        error!("ota: could not mark the trial boot invalid: {}", e);
                        return (state, selected, false);
                    }
                }
            }
            (state, selected, false)
        })
        .await;

    let (state, selected, marked) = match outcome {
        Ok(outcome) => outcome,
        Err(e) => {
            error!("ota: cannot read otadata: {}", e);
            STATE.store(State::Unreadable as u8, Ordering::Relaxed);
            return;
        }
    };

    STATE.store(state as u8, Ordering::Relaxed);

    match (marked, booted, selected) {
        // The expected trial boot: running the image that was just activated,
        // which now has until `SELF_TEST_WINDOW` to prove itself.
        (true, Some(booted), Some(selected)) if booted == selected => {
            TRIAL.store(true, Ordering::Relaxed);
            warn!(
                "ota: TRIAL BOOT of {} — marked invalid; any reset in the next {=u64} s comes \
                 back on {}",
                booted,
                SELF_TEST_WINDOW.as_secs(),
                booted.other()
            );
        }
        // otadata pointed at a slot the bootloader refused to boot, i.e. the
        // uploaded image failed its own verification. The previous image is
        // running, but the update silently did not happen.
        (true, booted, selected) => error!(
            "ota: the selected slot ({}) is not the booted one ({}); the update did not take, \
             marked invalid",
            selected, booted
        ),
        (false, booted, _) => info!("ota: state {}, running from {}", state, booted),
    }
}

impl Updater {
    /// Starts an update, or returns [`Reject::Busy`] if one is already running.
    ///
    /// The engine's mutex is the in-progress flag: an update holds it from the
    /// first sector to the otadata write, so a second request can neither
    /// interleave nor queue behind the first (which, at a megabyte per request,
    /// would look like a hang to the client). `POST /update/revert` takes it
    /// too: reverting mid-update would leave otadata describing an image that
    /// is still being written.
    pub fn begin(self) -> Result<Update, Reject> {
        self.engine
            .try_lock()
            .map(|engine| Update {
                engine,
                slots: self.slots,
            })
            .map_err(|_| Reject::Busy)
    }

    /// The slot geometry, reachable without the engine lock.
    fn slots(self) -> Slots {
        self.slots
    }
}

impl Update {
    /// The slot an update would be written to: the one this boot is *not*
    /// running from.
    pub fn target(&self) -> Result<Slot, Reject> {
        self.slots.booted().map(Slot::other).ok_or_else(|| {
            // Without knowing which slot is running, no slot is provably safe
            // to erase, and erasing the running one would brick the board.
            error!("ota: refusing to write, the booted slot is unknown");
            Reject::Unavailable
        })
    }

    /// Checks a declared `Content-Length` against the target slot.
    ///
    /// Done before a single byte of the body is read; see [`crate::http`] for
    /// why a late rejection is expensive.
    pub fn check_length(&self, len: u32) -> Result<(), Reject> {
        let target = self.target()?;
        let capacity = self.slots.size(target);
        if len < MIN_IMAGE_LEN || len > capacity || !len.is_multiple_of(4) {
            warn!(
                "ota: refusing a {=u32} B image for {} ({=u32} B, writes must be word-aligned)",
                len, target, capacity
            );
            return Err(Reject::BadLength);
        }
        Ok(())
    }

    /// Marks the running slot `Invalid` so the next boot falls back to the
    /// other one, and returns the slot that was rejected.
    ///
    /// The manual escape hatch behind `POST /update/revert`. This only writes
    /// otadata; the caller asks for a reset afterwards.
    ///
    /// Fails with [`Reject::Otadata`] when otadata selects nothing at all:
    /// after a USB flash there is no OTA history to revert to.
    pub async fn revert(&mut self) -> Result<Slot, Reject> {
        let booted = self.slots.booted().ok_or(Reject::Unavailable)?;

        let result = self
            .slots
            .with_otadata(|ota| {
                let selected = ota.current_app_partition()?;
                ota.set_current_ota_state(OtaImageState::Invalid)?;
                Ok::<_, PartitionsError>(selected)
            })
            .await;

        match result {
            Ok(Ok(selected)) => {
                STATE.store(State::Invalid as u8, Ordering::Relaxed);
                TRIAL.store(false, Ordering::Relaxed);
                warn!(
                    "ota: revert requested — {} marked invalid, next boot should land on {}",
                    selected,
                    booted.other()
                );
                Ok(booted)
            }
            Ok(Err(e)) => {
                error!("ota: revert failed: {}", e);
                Err(Reject::Otadata)
            }
            Err(e) => {
                error!("ota: revert could not reach otadata: {}", e);
                Err(Reject::Otadata)
            }
        }
    }

    /// Streams `len` bytes from `body` into the inactive slot, verifies them
    /// against the image's own appended digest, and only then points otadata at
    /// the slot.
    ///
    /// On success the caller owes the client a response and the device a reset
    /// ([`request_reset`]); on every failure nothing selects the half-written
    /// slot and the running image carries on.
    pub async fn apply<R: Read>(&mut self, body: &mut R, len: u32) -> Result<Slot, Reject> {
        let target = self.target()?;
        self.check_length(len)?;

        let started = Instant::now();
        let slots = self.slots;
        // Destructured so the staging buffer and the SHA peripheral can be
        // borrowed at once.
        let Engine { sha, buf } = &mut *self.engine;
        let mut partition = slots.partition(target);

        info!(
            "ota: writing {=u32} B to {} (0x{=u32:08x})",
            len,
            target,
            slots.offset(target)
        );

        let mut at = 0u32;
        while at < len {
            let chunk = (len - at).min(SECTOR_SIZE) as usize;
            body.read_exact(&mut buf.0[..chunk]).await.map_err(|_| {
                warn!("ota: body ended after {=u32} of {=u32} B", at, len);
                Reject::Truncated
            })?;

            // The header can only be checked once the first sector is in, and
            // has to be checked before that sector is committed: this is the
            // last point at which nothing has been erased.
            if at == 0 {
                check_header(&buf.0[..chunk])?;
            }

            // Erase and write one sector per iteration, each taking the shared
            // flash mutex on its own. A whole-slot erase up front would mask
            // interrupts across two megabytes in 64 KiB block-erase chunks.
            partition
                .erase(at, at + SECTOR_SIZE)
                .await
                .map_err(|e| flash_failed("erase", at, e))?;
            partition
                .write(at, &buf.0[..chunk])
                .await
                .map_err(|e| flash_failed("write", at, e))?;

            at += chunk as u32;
            // The write loop feeds the watchdog itself; see the module docs.
            wdt::feed_now();
            yield_now().await;
        }

        info!(
            "ota: {=u32} B written in {=u64} ms, verifying",
            len,
            started.elapsed().as_millis()
        );

        verify(&mut partition, sha, buf, len).await?;

        info!(
            "ota: {} verified in {=u64} ms total, activating",
            target,
            started.elapsed().as_millis()
        );

        select(slots, target).await?;
        STATE.store(State::New as u8, Ordering::Relaxed);
        // Disarm any self-test still running for this boot:
        // `set_current_ota_state` writes to whichever slot otadata now
        // selects, so a self-test passing a moment later would stamp `Valid`
        // on the image just uploaded and never booted. Not sufficient on its
        // own, since it lands after `select` has released the flash mutex;
        // `confirm` re-reading the selected slot inside its `with_otadata`
        // closure closes the window.
        TRIAL.store(false, Ordering::Relaxed);
        Ok(target)
    }
}

/// Turns a flash failure into a log line and a [`Reject`].
fn flash_failed(what: &str, at: u32, error: FlashError) -> Reject {
    error!("ota: {} at +0x{=u32:06x} failed: {}", what, at, error);
    Reject::Flash
}

/// Checks the ESP-IDF image header, so the wrong file gets a 400 rather than a
/// trial boot.
///
/// The three fields, at their fixed offsets in `esp_image_header_t`:
///
/// ```text
/// 0      magic          0xE9
/// 12..14 chip_id        13 = ESP32-C6
/// 23     hash_appended  1 = a SHA-256 follows the image
/// ```
///
/// Without the digest flag there is nothing for [`verify`] to compare against,
/// and the bootloader would boot the image unverified. espflash always sets it.
fn check_header(image: &[u8]) -> Result<(), Reject> {
    if image.len() < HEADER_LEN {
        return Err(Reject::Truncated);
    }

    if image[0] != IMAGE_MAGIC {
        warn!("ota: first byte is 0x{=u8:02x}, not an image", image[0]);
        return Err(Reject::NotAnImage);
    }

    let chip_id = u16::from_le_bytes([image[12], image[13]]);
    if chip_id != CHIP_ID_ESP32C6 {
        warn!(
            "ota: image is for chip id {=u16}, this is {=u16}",
            chip_id, CHIP_ID_ESP32C6
        );
        return Err(Reject::WrongChip);
    }

    if image[23] != 1 {
        warn!("ota: image carries no appended SHA-256");
        return Err(Reject::NoDigest);
    }

    Ok(())
}

/// Reads the freshly written slot back and checks it against the digest stored
/// in its own last 32 bytes.
///
/// This is the bootloader's check, run early: hashing what is on flash rather
/// than what came off the socket catches a sector that silently failed to
/// program while the old image is still selected and the client is still
/// listening.
///
/// esp-hal 1.2.3 has no image-verify helper. esp-bootloader-esp-idf 0.6.0's
/// `PartitionEntry::sha256` checks the same appended digest, but in one
/// synchronous software pass with nowhere to yield or feed the watchdog. This
/// loop yields and feeds the watchdog per chunk, like the write loop.
///
/// The hardware accelerator (otherwise unused on this board) is roughly a
/// second faster over a megabyte than a software SHA-256. Nothing in
/// `esp-radio` 1.0.0-beta.1's sources touches that peripheral (its WPA crypto
/// is in the blobs' own software), but that is not a guarantee: if a digest
/// mismatches for no reason while Wi-Fi is (re)associating, suspect this and
/// swap in a software hash. The failure mode is a refused update, never a bad
/// one.
async fn verify(
    partition: &mut FlashPartition,
    sha: &mut Sha<'static>,
    buf: &mut Stage,
    len: u32,
) -> Result<(), Reject> {
    // The image without its trailing digest, and the only bound on the
    // read-back loop below. Checked even though `apply` runs `check_length`
    // first: a `len` under a digest's worth would wrap this subtraction and
    // walk the loop over the whole partition before a read ran off the end.
    let Some(body) = len.checked_sub(DIGEST_LEN as u32) else {
        warn!(
            "ota: {=u32} B is shorter than the digest it must end with",
            len
        );
        return Err(Reject::BadLength);
    };
    let mut hasher = sha.start::<Sha256>();

    let mut at = 0u32;
    while at < body {
        let chunk = (body - at).min(SECTOR_SIZE) as usize;
        partition
            .read(at, &mut buf.0[..chunk])
            .await
            .map_err(|e| flash_failed("read-back", at, e))?;

        let mut rest: &[u8] = &buf.0[..chunk];
        while !rest.is_empty() {
            // The only error the SHA accelerator can report is `WouldBlock`;
            // its inner error type is `Infallible`.
            if let Ok(remaining) = hasher.update(rest) {
                rest = remaining;
            }
        }

        at += chunk as u32;
        wdt::feed_now();
        yield_now().await;
    }

    let mut computed = [0u8; DIGEST_LEN];
    while hasher.finish(&mut computed).is_err() {}

    let stored = &mut buf.0[..DIGEST_LEN];
    partition
        .read(body, stored)
        .await
        .map_err(|e| flash_failed("digest read-back", body, e))?;

    if computed != stored[..] {
        error!(
            "ota: digest mismatch — flash says {=[u8]:02x}, the image claims {=[u8]:02x}",
            computed, stored
        );
        return Err(Reject::Digest);
    }

    Ok(())
}

/// Points otadata at `target` and marks it `New`.
///
/// Selecting the slot explicitly rather than through
/// `OtaUpdater::activate_next_partition()`, and stepping through `Ota0` when
/// otadata is blank, avoids the two sequence-arithmetic problems in the module
/// docs. The `Ota0` step is well defined in both the crate and ESP-IDF
/// (sequence 1, then 2), and is skipped when a slot is already selected.
async fn select(slots: Slots, target: Slot) -> Result<(), Reject> {
    let result = slots
        .with_otadata(|ota| {
            if ota.current_app_partition()? == AppPartitionSubType::Factory && target == Slot::Ota1
            {
                ota.set_current_app_partition(AppPartitionSubType::Ota0)?;
            }
            ota.set_current_app_partition(target.subtype())?;
            ota.set_current_ota_state(OtaImageState::New)
        })
        .await;

    match result {
        Ok(Ok(())) => {
            info!("ota: otadata now selects {} (state new)", target);
            Ok(())
        }
        Ok(Err(e)) => {
            error!("ota: could not select {}: {}", target, e);
            Err(Reject::Otadata)
        }
        Err(e) => {
            error!("ota: could not reach otadata: {}", e);
            Err(Reject::Otadata)
        }
    }
}

/// Asks for a reset once the current HTTP response has drained.
///
/// `why` is logged verbatim; see [`rebooter`], which is what actually resets.
pub fn request_reset(why: &'static str) {
    RESET.signal(why);
}

/// Performs the reset [`request_reset`] asked for, [`RESET_DELAY`] later.
///
/// Its own task so that the handler can return normally and let `edge-http`
/// finish the response (writing the body, sending the final chunk and closing
/// the socket) before the board goes away. Resetting from inside the handler
/// would truncate the response that says the update worked.
///
/// Spawned unconditionally, even on a board with no OTA slots: `POST /reboot`
/// (see [`crate::http`]) is how stored configuration is put into effect.
/// Nothing here touches otadata, so such a reset comes back on the same slot.
///
/// Every requested reset (an update or a `POST /reboot`) passes through here,
/// so this is where a graceful reboot is recognised and the brew history's
/// shutdown record written. [`self_test`]'s rollback resets directly and writes
/// no record.
///
/// The flush asks the history task, which owns the rings, and waits a bounded
/// half-second for the answer (see [`crate::history::flush_shutdown`]). A board
/// with no history partition, or a history task that never started, costs
/// that budget and nothing else.
#[embassy_executor::task]
pub async fn rebooter() {
    let why = RESET.wait().await;
    info!(
        "ota: {}, rebooting in {=u64} ms",
        why,
        RESET_DELAY.as_millis()
    );
    Timer::after(RESET_DELAY).await;
    // One prefix-only baseline record stamped now. The next boot's replay takes
    // it as its newest-record bound, so the first publish of the new session
    // measures a gap of seconds (the ~40 s of flash-and-restart), well inside
    // the observation window, and coverage resumes from the hour the record
    // implies. Without it each reboot would lose an hour of coverage.
    //
    // After the response has drained, so it cannot delay the 200, and bounded
    // by `history::FLUSH_BUDGET` so it cannot hold the reset up either.
    history::flush_shutdown().await;
    software_reset();
}

/// Confirms a trial boot, or resets so the bootloader falls back.
///
/// Exits immediately unless [`init`] found a trial boot, so it is safe to spawn
/// on a normal one. See the module docs for the criteria and for why the BLE
/// session is not among them.
#[embassy_executor::task]
pub async fn self_test(updater: Updater, stack: Stack<'static>) {
    if !TRIAL.load(Ordering::Relaxed) {
        return;
    }

    // Measured from boot (`Instant`'s zero), not from task start: the budget
    // bounds how long a broken image keeps the board off the network.
    let deadline = Instant::from_ticks(0) + SELF_TEST_WINDOW;
    info!(
        "ota: self-test armed, {=u64} s from boot to reach wifi + dhcp + http",
        SELF_TEST_WINDOW.as_secs()
    );

    while Instant::now() < deadline {
        let link = stack.is_link_up();
        // IPv4 specifically, like `net::wait_for_ip`: SLAAC usually wins the
        // race and a v6-only board is not one this LAN can push updates to.
        let lease = stack.config_v4().is_some();
        let listening = http::is_listening();

        if link && lease && listening {
            confirm(updater).await;
            return;
        }

        Timer::after(SELF_TEST_POLL).await;
    }

    error!(
        "ota: SELF-TEST FAILED after {=u64} s (link {}, lease {}, http {}); otadata already says \
         invalid, rebooting onto the previous slot",
        SELF_TEST_WINDOW.as_secs(),
        stack.is_link_up(),
        stack.config_v4().is_some(),
        http::is_listening()
    );
    // No delay and no signal: there is no response to drain.
    software_reset();
}

/// Writes `Valid`, i.e. lets the new image keep the slot.
///
/// Does not take the engine lock: a running update is writing the other slot,
/// and its otadata write is serialised against this one by the shared flash
/// mutex. Waiting for it could mean confirming after the deadline.
///
/// The decision to write `Valid` is made inside the `with_otadata` closure,
/// where the mutex is held; everything read before the `await` is a hint.
async fn confirm(updater: Updater) {
    // A cheap early out only. The value is stale once `with_otadata` awaits
    // the flash mutex, and an `/update` finishing in that window would have
    // `set_current_ota_state` stamp `Valid` on the slot it just selected, an
    // image that has never booted. (`Update::apply` clears `TRIAL` only after
    // `select` has released the mutex, so atomics ordering cannot close it.)
    if !TRIAL.load(Ordering::Relaxed) {
        info!("ota: self-test passed, but this boot is no longer on trial");
        return;
    }

    // The slot the self-test just passed for, which otadata must still select.
    let booted = updater.slots().booted();

    let result = updater
        .slots()
        .with_otadata(|ota| {
            // No booted slot means no image to confirm; `check_trial_boot` only
            // arms `TRIAL` when there is one.
            let Some(booted) = booted else {
                return Ok(None);
            };
            // Read under the flash mutex, i.e. serialised against `select`'s
            // write in `Update::apply`: whatever this sees is what the write
            // below would confirm.
            let selected = ota
                .current_app_partition()
                .ok()
                .and_then(Slot::from_subtype);
            if selected != Some(booted) {
                return Ok(None);
            }

            TRIAL.store(false, Ordering::Relaxed);
            ota.set_current_ota_state(OtaImageState::Valid)?;
            Ok::<_, PartitionsError>(Some(booted))
        })
        .await;

    match result {
        Ok(Ok(Some(slot))) => {
            STATE.store(State::Valid as u8, Ordering::Relaxed);
            info!("ota: self-test passed, {} is now valid", slot);
        }
        // An `/update` landed during the trial window and otadata now points
        // at the other slot; that image gets its own trial boot.
        Ok(Ok(None)) => info!(
            "ota: self-test passed, but otadata no longer selects the booted slot; \
             leaving it to its own trial"
        ),
        // Both leave otadata saying `Invalid`, so the next reset rolls back a
        // firmware that passed its self-test.
        Ok(Err(e)) => error!("ota: self-test passed but otadata write failed: {}", e),
        Err(e) => error!("ota: self-test passed but otadata is unreachable: {}", e),
    }
}

/// `jura_ota_state`'s current value; see [`State`].
pub fn state() -> State {
    match STATE.load(Ordering::Relaxed) {
        0 => State::New,
        1 => State::PendingVerify,
        2 => State::Valid,
        3 => State::Invalid,
        4 => State::Aborted,
        5 => State::Undefined,
        6 => State::NoSelection,
        _ => State::Unreadable,
    }
}
