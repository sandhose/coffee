//! No-authentication probe for MIFARE DESFire cards, layered on the PN532.
//!
//! # What this is for
//!
//! A DESFire credential — a UniFi Access card, say — keeps its secret behind
//! AES authentication, and this module makes no attempt on it. Its job is the
//! opposite: to confirm or deny, against a card physically present on the
//! reader, whether *anything* stable or useful leaks **without a key**. Two
//! escape hatches are worth knowing about in the field:
//!
//! - a **static anticollision UID** (the 4- or 7-byte NFCID1), which is
//!   readable by anyone and is a linkable identifier unless the card is
//!   configured to randomise it; and
//! - any **free-read file** — a file whose access-rights nibble is `0xE` and
//!   whose communication mode is plain — which spills its contents to any
//!   reader that asks.
//!
//! The probe walks the card and returns a [`DesfireReport`]; [`DesfireReport::verdict`]
//! boils it down to one of three outcomes. The module logs nothing — the
//! caller decides what to print or draw.
//!
//! # DESFire's native command model
//!
//! DESFire commands are **card-application** commands, not PN532 commands.
//! Each one is carried as the data payload of a PN532
//! [`InDataExchange`](crate::Command::InDataExchange): the host sends
//! `[cmd, params…]` and the card answers `[status, data…]`. So through the
//! driver's [`Pn532::data_exchange`], `tx = [cmd, params…]` and the reply
//! lands in `rx` with `rx[0]` the **DESFire status byte** and `rx[1..]` the
//! data.
//!
//! Two status layers stack here and must not be confused. The PN532's own
//! InDataExchange status (RF / transport) is checked *inside*
//! [`Pn532::data_exchange`], which errors if the exchange itself failed. The
//! DESFire status in `rx[0]` is a separate, card-level result: a
//! [`STATUS_PERMISSION_DENIED`] comes back with the PN532 perfectly happy, so
//! the driver does **not** treat it as an error — this module inspects
//! `rx[0]` itself and records "locked" as an expected outcome rather than a
//! failure.
//!
//! # Frame chaining
//!
//! A reply longer than one frame, or a command the card wants to answer in
//! installments, uses [`STATUS_ADDITIONAL_FRAME`] (`0xAF`): the host resends a
//! bare `[0xAF]` to pull the next chunk, and repeats until the status is no
//! longer `0xAF`. This is DESFire's own application-level chaining and is
//! distinct from the ISO/IEC 14443-4 block chaining that the PN532 reassembles
//! for us. The probe hides it internally, accumulating the data and returning
//! only the final status.
//!
//! # ISO/IEC 14443-4 activation
//!
//! The probe expects a target that [`detect_card`](crate::Pn532::detect_card)
//! has already activated and that is still selected with the RF field up. It
//! does **not** release the target. DESFire is an ISO/IEC 14443-4 (`T=CL`)
//! card; the PN532 performs the `RATS`/`PPS` activation transparently on the
//! first `InDataExchange`, so no explicit step is needed here.
//!
//! # Example
//!
//! ```ignore
//! // `target` came from `nfc.detect_card()`, RF field still on.
//! if target.sak == 0x20 {
//!     let report = desfire::probe(&mut nfc, target.tg, &target.uid).await?;
//!     match report.verdict() {
//!         Verdict::StaticUidLikely => defmt::info!("static UID — linkable"),
//!         Verdict::FreeReadableData { aid, file_no } => {
//!             defmt::warn!("free-read file {} in AID {:02x}", file_no, aid);
//!         }
//!         Verdict::LockedNeedsKey => defmt::info!("locked — needs the AES key"),
//!     }
//! }
//! nfc.release_target(target.tg).await?;
//! ```

use alloc::vec::Vec;

use embedded_hal_async::digital::Wait;
use embedded_hal_async::spi::SpiDevice;

use crate::{Error, Pn532, Uid};

// -- native commands ---------------------------------------------------------

/// A DESFire native command code.
///
/// These are the first byte of the payload handed to
/// [`InDataExchange`](crate::Command::InDataExchange); they are card commands,
/// entirely separate from the PN532's own [`Command`](crate::Command) set.
/// Only the no-authentication subset the probe needs is listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum Command {
    /// Report hardware/software version and manufacturing data. Answered as a
    /// three-frame `0xAF` chain.
    GetVersion = 0x60,
    /// List the application IDs on the card, at PICC level.
    GetApplicationIds = 0x6A,
    /// Select an application by its 3-byte AID (`00 00 00` = PICC level).
    SelectApplication = 0x5A,
    /// List the file numbers in the selected application.
    GetFileIds = 0x6F,
    /// Report one file's type, communication mode and access rights.
    GetFileSettings = 0xF5,
    /// Read from a standard or backup data file.
    ReadData = 0xBD,
    /// Read a value file's 4-byte counter.
    GetValue = 0x6C,
    /// Read records from a linear or cyclic record file.
    ReadRecords = 0xBB,
    /// Pull the next frame of a chained reply.
    AdditionalFrame = 0xAF,
}

impl Command {
    /// The raw command byte.
    #[must_use]
    pub const fn code(self) -> u8 {
        self as u8
    }
}

// -- status bytes ------------------------------------------------------------

/// DESFire status: the command succeeded.
pub const STATUS_OK: u8 = 0x00;
/// DESFire status: more data follows — resend `[0xAF]` to continue.
pub const STATUS_ADDITIONAL_FRAME: u8 = 0xAF;
/// DESFire status: the current key is not allowed to do this. Expected on a
/// locked card, not a failure.
pub const STATUS_PERMISSION_DENIED: u8 = 0x9D;
/// DESFire status: authentication is required first. Expected on a locked
/// card, not a failure.
pub const STATUS_AUTHENTICATION_ERROR: u8 = 0xAE;
/// DESFire status: no such application.
pub const STATUS_APPLICATION_NOT_FOUND: u8 = 0xA0;
/// DESFire status: no such file.
pub const STATUS_FILE_NOT_FOUND: u8 = 0xF0;
/// DESFire status: the command is not allowed in the current state.
pub const STATUS_ILLEGAL_COMMAND: u8 = 0x1C;
/// DESFire status: a length field was wrong.
pub const STATUS_LENGTH_ERROR: u8 = 0x7E;
/// DESFire status: an offset or length ran past the file.
pub const STATUS_BOUNDARY_ERROR: u8 = 0xBE;

/// Whether a status means "you would need a key" rather than a hard failure.
///
/// Both [`STATUS_PERMISSION_DENIED`] and [`STATUS_AUTHENTICATION_ERROR`] are
/// the card doing its job; the probe records them and carries on.
#[must_use]
pub const fn is_locked(status: u8) -> bool {
    status == STATUS_PERMISSION_DENIED || status == STATUS_AUTHENTICATION_ERROR
}

// -- access rights and file types --------------------------------------------

/// Access-rights nibble value meaning "free access, no key required".
pub const ACCESS_FREE: u8 = 0x0E;
/// Access-rights nibble value meaning "access permanently denied".
pub const ACCESS_DENIED: u8 = 0x0F;

/// Communication mode: plaintext, no cryptographic wrapping.
pub const COMM_PLAIN: u8 = 0x00;
/// Communication mode: transmission MAC.
pub const COMM_MACED: u8 = 0x01;
/// Communication mode: full encryption.
pub const COMM_ENCIPHERED: u8 = 0x03;

/// File type: standard data file.
pub const FILE_STANDARD: u8 = 0x00;
/// File type: backup data file.
pub const FILE_BACKUP: u8 = 0x01;
/// File type: value file.
pub const FILE_VALUE: u8 = 0x02;
/// File type: linear record file.
pub const FILE_LINEAR_RECORD: u8 = 0x03;
/// File type: cyclic record file.
pub const FILE_CYCLIC_RECORD: u8 = 0x04;

// -- caps --------------------------------------------------------------------
//
// Every read is bounded so a single card reply can never exceed the driver's
// frame buffer, and the whole probe stays quick. See the module's host-side
// checks for the arithmetic.

/// Most applications the probe will walk.
const MAX_APPS: usize = 16;
/// Most files per application the probe will walk.
const MAX_FILES: usize = 16;
/// Most bytes captured from any one file.
const READ_CAP: usize = 48;
/// Most records requested from a record file.
const MAX_RECORDS: u8 = 4;
/// Cap for the accumulated `GetVersion` reply (three frames of 7/7/14 bytes).
const VERSION_CAP: usize = 32;
/// Cap for the accumulated `GetApplicationIDs` reply.
const AID_CAP: usize = MAX_APPS * 3;
/// Cap for short replies: file settings, file-ID lists, select acknowledgements.
const SMALL_CAP: usize = 64;
/// Per-frame scratch. A single DESFire frame under these caps is well under
/// this; a hypothetical larger one is caught as truncation rather than
/// overflowing anything (see [`transceive`]).
const SCRATCH: usize = 128;
/// Safety bound on `0xAF` continuations, so a misbehaving card cannot spin the
/// probe forever.
const MAX_FRAMES: usize = 16;

/// Marker of a DESFire *random* UID: 4 bytes long, first byte `0x08`.
const RANDOM_UID_LEN: usize = 4;
/// First byte a random UID always carries.
const RANDOM_UID_TAG: u8 = 0x08;

// -- report types ------------------------------------------------------------

/// The `GetVersion` result, decoded.
///
/// When the card has Random UID enabled the [`uid`](Self::uid) here is a
/// throwaway, not the real chip UID — the real one is only obtainable with
/// `GetCardUID`, which needs authentication. [`DesfireReport::uid_looks_random`]
/// flags that case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct VersionInfo {
    /// Hardware major version.
    pub hw_major: u8,
    /// Hardware minor version.
    pub hw_minor: u8,
    /// Software major version.
    pub sw_major: u8,
    /// Software minor version.
    pub sw_minor: u8,
    /// Storage-size code (`0x1A` on an EV3 2 K, etc.); size is `2^(code>>1)`.
    pub storage_size_code: u8,
    /// The 7-byte UID reported here (may be a random throwaway).
    pub uid: [u8; 7],
    /// The 5-byte production batch number.
    pub batch: [u8; 5],
    /// Production week (BCD).
    pub prod_week: u8,
    /// Production year (BCD).
    pub prod_year: u8,
}

impl VersionInfo {
    /// Decode the concatenated three-frame `GetVersion` payload.
    ///
    /// Returns `None` if fewer than 28 bytes were gathered.
    #[must_use]
    fn parse(data: &[u8]) -> Option<Self> {
        // HW[7] : vendor,type,subtype,major,minor,storage,protocol
        // SW[7] : same layout
        // 14    : UID[7] + batch[5] + week + year
        if data.len() < 28 {
            return None;
        }
        let mut uid = [0_u8; 7];
        uid.copy_from_slice(&data[14..21]);
        let mut batch = [0_u8; 5];
        batch.copy_from_slice(&data[21..26]);
        Some(Self {
            hw_major: data[3],
            hw_minor: data[4],
            sw_major: data[10],
            sw_minor: data[11],
            storage_size_code: data[5],
            uid,
            batch,
            prod_week: data[26],
            prod_year: data[27],
        })
    }
}

/// One file's settings, and whatever the probe managed to read from it.
#[derive(Clone, PartialEq, Eq)]
pub struct FileReport {
    /// The file number.
    pub file_no: u8,
    /// File type: see the `FILE_*` constants.
    pub file_type: u8,
    /// Communication mode: see the `COMM_*` constants.
    pub comm_mode: u8,
    /// Read access nibble (`0xE` = free, `0xF` = denied, else a key number).
    pub read: u8,
    /// Write access nibble.
    pub write: u8,
    /// Read&Write access nibble.
    pub read_write: u8,
    /// Change-settings access nibble.
    pub change: u8,
    /// Whether the file can be read with no key: a `0xE` in [`read`](Self::read)
    /// or [`read_write`](Self::read_write) *and* a plain communication mode.
    pub free_readable: bool,
    /// The bytes read, if the probe attempted and the card returned data.
    /// `None` if the file was not free-readable or the read was refused.
    pub data: Option<Vec<u8>>,
    /// Whether the captured [`data`](Self::data) was cut short at the probe's
    /// internal per-file cap.
    pub data_truncated: bool,
}

// Not derived: the derived `Debug` for this many fields exceeds
// `clippy::large_stack_frames`, and a lint level on the struct does not apply
// to derive output.
impl core::fmt::Debug for FileReport {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FileReport")
            .field("file_no", &self.file_no)
            .field("file_type", &self.file_type)
            .field("comm_mode", &self.comm_mode)
            .field("read", &self.read)
            .field("write", &self.write)
            .field("read_write", &self.read_write)
            .field("change", &self.change)
            .field("free_readable", &self.free_readable)
            .field("data", &self.data)
            .field("data_truncated", &self.data_truncated)
            .finish()
    }
}

/// One application, and its files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppReport {
    /// The 3-byte application ID, little-endian as it travels on the wire.
    pub aid: [u8; 3],
    /// Whether `SelectApplication` succeeded.
    pub select_ok: bool,
    /// Whether listing the files was refused without a key.
    pub file_listing_denied: bool,
    /// The files found (empty if listing was denied or the app was empty).
    pub files: Vec<FileReport>,
}

/// The whole probe result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesfireReport {
    /// The decoded `GetVersion`, if it succeeded.
    pub version: Option<VersionInfo>,
    /// Whether the anticollision UID carries the random-UID marker (4 bytes,
    /// first byte `0x08`). If so, the visible UID is not a stable identifier.
    pub uid_looks_random: bool,
    /// Whether listing the applications was refused without a key.
    pub app_listing_denied: bool,
    /// The applications found (empty if listing was denied).
    pub applications: Vec<AppReport>,
}

/// The one-line answer to "does this card leak anything without a key?".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Verdict {
    /// The anticollision UID is not randomised, so it is a stable, linkable
    /// identifier readable by any reader. (One tap only proves the marker is
    /// absent; true stability is confirmed by tapping several times and seeing
    /// the same UID.)
    StaticUidLikely,
    /// At least one file was read with no key.
    FreeReadableData {
        /// The application the file lives in.
        aid: [u8; 3],
        /// The free-readable file's number.
        file_no: u8,
    },
    /// The UID is randomised and nothing was readable without a key — the
    /// credential is behind authentication, as intended.
    LockedNeedsKey,
}

impl DesfireReport {
    /// Reduce the report to a single [`Verdict`].
    ///
    /// A non-random UID wins outright: a stable UID is already a linkable
    /// identifier regardless of what else is locked. Otherwise, any file that
    /// yielded data without a key is the finding; failing that, the card is
    /// properly locked.
    #[must_use]
    pub fn verdict(&self) -> Verdict {
        if !self.uid_looks_random {
            return Verdict::StaticUidLikely;
        }
        for app in &self.applications {
            for file in &app.files {
                if file.data.is_some() {
                    return Verdict::FreeReadableData {
                        aid: app.aid,
                        file_no: file.file_no,
                    };
                }
            }
        }
        Verdict::LockedNeedsKey
    }
}

// -- transport ----------------------------------------------------------------

/// Send one DESFire command and gather its (possibly chained) reply.
///
/// Appends the reply's data — everything after the status byte, across every
/// `0xAF` frame — into `out`, up to `cap` bytes, and returns the final DESFire
/// status together with whether anything was dropped at the cap.
///
/// The card is always driven to the end of its chain even when the cap is hit,
/// so it is never left mid-transfer to confuse the next command. A single
/// frame larger than the scratch buffer, or more than [`MAX_FRAMES`]
/// continuations, is treated as truncation rather than an error.
async fn transceive<SPI, IRQ>(
    nfc: &mut Pn532<SPI, IRQ>,
    tg: u8,
    first: &[u8],
    out: &mut Vec<u8>,
    cap: usize,
) -> Result<(u8, bool), Error<SPI::Error, IRQ::Error>>
where
    SPI: SpiDevice,
    IRQ: Wait,
{
    let mut scratch = [0_u8; SCRATCH];
    let mut send_af = false;
    let mut truncated = false;
    let mut status = STATUS_LENGTH_ERROR;

    for _ in 0..MAX_FRAMES {
        let tx: &[u8] = if send_af {
            &[Command::AdditionalFrame.code()]
        } else {
            first
        };

        let n = match nfc.data_exchange(tg, tx, &mut scratch).await {
            Ok(n) => n,
            // A single frame bigger than the scratch: we cannot recover its
            // bytes, but we know the reply exceeded what we will keep.
            Err(Error::BufferTooSmall { .. }) => break,
            Err(other) => return Err(other),
        };

        if n == 0 {
            // No status byte at all — malformed; leave the sentinel status.
            break;
        }

        status = scratch[0];
        let data = &scratch[1..n];

        let room = cap.saturating_sub(out.len());
        if data.len() > room {
            out.extend_from_slice(&data[..room]);
            truncated = true;
        } else {
            out.extend_from_slice(data);
        }

        if status == STATUS_ADDITIONAL_FRAME {
            send_af = true;
            continue;
        }
        return Ok((status, truncated));
    }

    // Fell out of the loop: hit MAX_FRAMES, a zero-length reply, or a
    // too-large frame. None of those is a clean terminal status, so the reply
    // is incomplete no matter what `truncated` accumulated.
    Ok((status, true))
}

// -- probe --------------------------------------------------------------------

/// A file's parsed settings, before any read is attempted.
struct FileSettings {
    file_type: u8,
    comm_mode: u8,
    read: u8,
    write: u8,
    read_write: u8,
    change: u8,
    /// Declared size, for standard/backup files only.
    file_size: Option<u32>,
}

impl FileSettings {
    /// Parse a `GetFileSettings` reply payload (status byte already stripped).
    fn parse(data: &[u8]) -> Option<Self> {
        // [fileType, commSettings, AR_lo, AR_hi, ...type-specific]
        if data.len() < 4 {
            return None;
        }
        let file_type = data[0];
        let comm_mode = data[1];
        let access = u16::from_le_bytes([data[2], data[3]]);
        let read = ((access >> 12) & 0xF) as u8;
        let write = ((access >> 8) & 0xF) as u8;
        let read_write = ((access >> 4) & 0xF) as u8;
        let change = (access & 0xF) as u8;

        // Standard/backup files carry a 3-byte little-endian size next.
        let file_size =
            if (file_type == FILE_STANDARD || file_type == FILE_BACKUP) && data.len() >= 7 {
                Some(u32::from(data[4]) | (u32::from(data[5]) << 8) | (u32::from(data[6]) << 16))
            } else {
                None
            };

        Some(Self {
            file_type,
            comm_mode,
            read,
            write,
            read_write,
            change,
            file_size,
        })
    }

    /// Whether this file can be read with no key: a free read nibble and a
    /// plain communication mode.
    const fn free_readable(&self) -> bool {
        (self.read == ACCESS_FREE || self.read_write == ACCESS_FREE) && self.comm_mode == COMM_PLAIN
    }
}

/// Probe an activated DESFire target for anything readable without a key.
///
/// `tg` and `anticollision_uid` come from
/// [`detect_card`](crate::Pn532::detect_card); the target must still be
/// selected and the RF field on (see the [module docs](self)). The probe never
/// authenticates and never releases the target — that is the caller's job
/// afterwards.
///
/// Only a transport-level failure from the PN532 returns `Err`; every
/// card-level "locked" answer is recorded in the [`DesfireReport`] and the
/// walk continues.
#[allow(
    clippy::large_stack_frames,
    reason = "the figure is the size of the async state machine, which the \
    caller's embassy task holds in its statically allocated pool, not on the \
    stack. One esp-hal DMA SPI transaction future is already about 1 KiB, so \
    any async fn driving this bus trips the threshold."
)]
pub async fn probe<SPI, IRQ>(
    nfc: &mut Pn532<SPI, IRQ>,
    tg: u8,
    anticollision_uid: &Uid,
) -> Result<DesfireReport, Error<SPI::Error, IRQ::Error>>
where
    SPI: SpiDevice,
    IRQ: Wait,
{
    let mut report = DesfireReport {
        version: None,
        uid_looks_random: anticollision_uid.len() == RANDOM_UID_LEN
            && anticollision_uid.as_bytes().first() == Some(&RANDOM_UID_TAG),
        app_listing_denied: false,
        applications: Vec::new(),
    };

    let mut data: Vec<u8> = Vec::new();

    // 1. GetVersion (three-frame chain).
    let (status, _) = transceive(
        nfc,
        tg,
        &[Command::GetVersion.code()],
        &mut data,
        VERSION_CAP,
    )
    .await?;
    if status == STATUS_OK {
        report.version = VersionInfo::parse(&data);
    }

    // 2. GetApplicationIDs at PICC level.
    data.clear();
    let (status, _) = transceive(
        nfc,
        tg,
        &[Command::GetApplicationIds.code()],
        &mut data,
        AID_CAP,
    )
    .await?;
    let aids: Vec<[u8; 3]> = if status == STATUS_OK {
        data.as_chunks::<3>()
            .0
            .iter()
            .take(MAX_APPS)
            .map(|c| [c[0], c[1], c[2]])
            .collect()
    } else {
        if is_locked(status) {
            report.app_listing_denied = true;
        }
        Vec::new()
    };

    // 3. Walk each application.
    for aid in aids {
        let app = probe_app(nfc, tg, aid).await?;
        report.applications.push(app);
    }

    Ok(report)
}

/// Select one application and walk its files.
#[allow(
    clippy::large_stack_frames,
    reason = "async state machine, not a stack frame; see `probe`."
)]
async fn probe_app<SPI, IRQ>(
    nfc: &mut Pn532<SPI, IRQ>,
    tg: u8,
    aid: [u8; 3],
) -> Result<AppReport, Error<SPI::Error, IRQ::Error>>
where
    SPI: SpiDevice,
    IRQ: Wait,
{
    let mut app = AppReport {
        aid,
        select_ok: false,
        file_listing_denied: false,
        files: Vec::new(),
    };

    let mut data: Vec<u8> = Vec::new();
    let (status, _) = transceive(
        nfc,
        tg,
        &[Command::SelectApplication.code(), aid[0], aid[1], aid[2]],
        &mut data,
        SMALL_CAP,
    )
    .await?;
    app.select_ok = status == STATUS_OK;
    if !app.select_ok {
        return Ok(app);
    }

    // GetFileIDs.
    data.clear();
    let (status, _) =
        transceive(nfc, tg, &[Command::GetFileIds.code()], &mut data, SMALL_CAP).await?;
    let file_ids: Vec<u8> = if status == STATUS_OK {
        data.iter().copied().take(MAX_FILES).collect()
    } else {
        if is_locked(status) {
            app.file_listing_denied = true;
        }
        Vec::new()
    };

    for file_no in file_ids {
        if let Some(file) = probe_file(nfc, tg, file_no).await? {
            app.files.push(file);
        }
    }

    Ok(app)
}

/// Read one file's settings and, if it is free-readable, its data.
#[allow(
    clippy::large_stack_frames,
    reason = "async state machine, not a stack frame; see `probe`."
)]
async fn probe_file<SPI, IRQ>(
    nfc: &mut Pn532<SPI, IRQ>,
    tg: u8,
    file_no: u8,
) -> Result<Option<FileReport>, Error<SPI::Error, IRQ::Error>>
where
    SPI: SpiDevice,
    IRQ: Wait,
{
    let mut data: Vec<u8> = Vec::new();
    let (status, _) = transceive(
        nfc,
        tg,
        &[Command::GetFileSettings.code(), file_no],
        &mut data,
        SMALL_CAP,
    )
    .await?;
    if status != STATUS_OK {
        return Ok(None);
    }
    let Some(settings) = FileSettings::parse(&data) else {
        return Ok(None);
    };

    let mut file = FileReport {
        file_no,
        file_type: settings.file_type,
        comm_mode: settings.comm_mode,
        read: settings.read,
        write: settings.write,
        read_write: settings.read_write,
        change: settings.change,
        free_readable: settings.free_readable(),
        data: None,
        data_truncated: false,
    };

    if file.free_readable {
        read_file(nfc, tg, &settings, &mut file).await?;
    }

    Ok(Some(file))
}

/// Attempt the read matching a free-readable file's type, filling in
/// [`FileReport::data`] and [`FileReport::data_truncated`].
#[allow(
    clippy::large_stack_frames,
    reason = "async state machine, not a stack frame; see `probe`."
)]
async fn read_file<SPI, IRQ>(
    nfc: &mut Pn532<SPI, IRQ>,
    tg: u8,
    settings: &FileSettings,
    file: &mut FileReport,
) -> Result<(), Error<SPI::Error, IRQ::Error>>
where
    SPI: SpiDevice,
    IRQ: Wait,
{
    let mut data: Vec<u8> = Vec::new();

    let (status, truncated) = match settings.file_type {
        FILE_STANDARD | FILE_BACKUP => {
            // Cap the length explicitly; never send 000000 ("whole file").
            let want = settings
                .file_size
                .map_or(READ_CAP, |sz| (sz as usize).min(READ_CAP));
            if want == 0 {
                return Ok(());
            }
            // `want <= READ_CAP` (48) fits one byte.
            let len = want as u8;
            transceive(
                nfc,
                tg,
                &[Command::ReadData.code(), file.file_no, 0, 0, 0, len, 0, 0],
                &mut data,
                READ_CAP,
            )
            .await?
        }
        FILE_VALUE => {
            transceive(
                nfc,
                tg,
                &[Command::GetValue.code(), file.file_no],
                &mut data,
                READ_CAP,
            )
            .await?
        }
        FILE_LINEAR_RECORD | FILE_CYCLIC_RECORD => {
            transceive(
                nfc,
                tg,
                &[
                    Command::ReadRecords.code(),
                    file.file_no,
                    0,
                    0,
                    0,
                    MAX_RECORDS,
                    0,
                    0,
                ],
                &mut data,
                READ_CAP,
            )
            .await?
        }
        // Transaction-MAC and anything unknown: nothing to read.
        _ => return Ok(()),
    };

    if status == STATUS_OK {
        file.data = Some(data);
        file.data_truncated = truncated;
    }
    Ok(())
}
