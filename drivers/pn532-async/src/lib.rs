//! Async driver for the NXP **PN532** NFC controller over SPI.
//!
//! This crate is entirely board-independent: it is written against
//! [`embedded-hal-async`](embedded_hal_async) traits ([`SpiDevice`], [`Wait`],
//! `DelayNs`) and touches no vendor HAL directly. Anything that implements
//! those traits — esp-hal, rp2040-hal, stm32-hal, embassy's own drivers — can
//! drive the chip. esp-hal and Embassy show up below only as *examples* of how
//! to satisfy the driver's requirements, because that is what this crate was
//! first built against.
//!
//! # The module
//!
//! Many PN532 breakout boards carry a DIP switch (or solder jumpers) selecting
//! the host interface. This driver only speaks **SPI**; on the common red "V3"
//! breakout that means `SET0 = OFF`, `SET1 = ON`. The chip's I2C mode
//! clock-stretches aggressively and is unpleasant on several popular
//! microcontrollers, which is the other reason to prefer SPI.
//!
//! # Bit order, and why it matters
//!
//! The PN532's SPI interface is **LSB-first**, which almost nothing else is.
//! The driver reads and writes plain bytes and never touches the bus
//! configuration, so **the [`SpiDevice`] handed to [`Pn532::new`] must already
//! be configured for SPI mode 0, LSB-first, in both directions**. On esp-hal,
//! for example, that means an `esp_hal::spi::master::Config` with
//! `.with_read_bit_order(BitOrder::LsbFirst)` *and*
//! `.with_write_bit_order(BitOrder::LsbFirst)` — they are separate fields, and
//! getting only one of them right produces perfectly plausible garbage.
//!
//! Clock: 1 MHz is a safe default. The chip's ceiling is 5 MHz.
//!
//! # Sharing the bus
//!
//! Bit order lives in the bus configuration, so the PN532 cannot share a
//! *configuration* with another SPI device on the same bus that needs
//! different settings (an e-paper panel, say) — but it can share the *bus*.
//! An `embedded-hal-async` bus-sharing layer that lets each device carry its
//! own `Config`, applied on every transaction, is what's needed; for example,
//! `embassy_embedded_hal::shared_bus::asynch::spi::SpiDeviceWithConfig` does
//! exactly that.
//!
//! This driver holds the bus only for the duration of short transactions: a
//! frame write, a status read, a frame read. Waiting for a card is not a bus
//! operation at all — it is an `await` on the IRQ pin — so a slow, unrelated
//! transfer on the same bus (an e-paper refresh, for instance) can run while
//! the PN532 sits idle with an RF field up, and neither task blocks the
//! other.
//!
//! # Wire protocol
//!
//! Every exchange opens with a one-byte SPI prefix, sent inside the same
//! chip-select assertion as whatever follows it:
//!
//! | Prefix | Meaning                                                    |
//! |--------|------------------------------------------------------------|
//! | `0x01` | Data write — a host-to-controller frame follows            |
//! | `0x02` | Status read — the chip answers with one byte, `0x01` = ready |
//! | `0x03` | Data read — the chip streams its pending frame             |
//!
//! Frames are NXP's "normal information frame":
//!
//! ```text
//! 00  00 FF  LEN  LCS  TFI  PD0 PD1 ... PDn  DCS  00
//! ^   ^      ^    ^    ^                     ^    ^
//! |   |      |    |    |                     |    postamble
//! |   |      |    |    |                     LEN-and-data checksum
//! |   |      |    |    0xD4 host->chip, 0xD5 chip->host
//! |   |      |    LEN + LCS == 0 (mod 256)
//! |   |      number of bytes in { TFI, PD0..PDn }
//! |   start of packet
//! preamble
//! ```
//!
//! `PD0` is the [`Command`] code on the way out and the command code **plus
//! one** on the way back; `TFI + PD0 + .. + PDn + DCS == 0 (mod 256)`. Two
//! fixed frames matter as well: the acknowledge, `00 00 FF 00 FF 00`, which
//! the chip returns for every accepted command, and the application-level
//! error frame `00 00 FF 01 FF 7F 81 00`, surfaced as [`Error::ErrorFrame`].
//!
//! # Readiness
//!
//! The PN532 does not answer immediately: a command is acknowledged first and
//! the response follows whenever the chip is done. Readiness is signalled two
//! ways, and this driver uses the good one — the **IRQ pin**, which the chip
//! pulls **low** while it has a frame waiting and releases as the host reads
//! it. That makes waiting a genuine `await` with no polling and no bus
//! traffic, which is the whole point of running a card poll next to an e-paper
//! refresh. [`Pn532::is_ready`] exposes the fallback, the `0x02` status read,
//! for boards where IRQ is not wired.
//!
//! The chip only drives IRQ if it has been told to, which is the third
//! parameter of `SAMConfiguration` — [`Pn532::init`] sets it.
//!
//! So each command runs: write frame, wait ready, read ACK, wait ready, read
//! response.
//!
//! # Wake-up
//!
//! Out of power-on reset, and out of [`Pn532::power_down`], the chip ignores
//! the bus until chip-select has been held low for at least a millisecond.
//! [`Pn532::wake_up`] does that with a delay *inside* an SPI transaction, so
//! CS stays asserted across it; [`Pn532::init`] calls it for you. That relies
//! on the [`SpiDevice`] implementation accepting `Operation::DelayNs` inside a
//! transaction — with `embassy-embedded-hal`'s shared-bus device, for
//! example, that means enabling its `time` feature, otherwise the delay
//! operation is rejected.
//!
//! The module also wants a little dead time between transactions on CS. Most
//! HALs expose no CS-timing knob, so at 1 MHz the gap the executor leaves
//! between operations should cover it, and the driver adds no explicit delay;
//! if a board turns out to need one, the place for it is around
//! [`Pn532::send_request`] rather than sprinkled through the transport.
//!
//! # Timeouts
//!
//! There are no host-side timeouts anywhere in this driver, on purpose:
//! racing futures to abandon a half-finished exchange leaves the chip holding
//! a frame nobody will read, which desynchronises everything after it.
//! Bounding *how long the chip searches* is the supported mechanism —
//! see [`Pn532::set_passive_activation_retries`], which makes
//! [`Pn532::detect_card`] return `Ok(None)` after a known number of tries
//! instead of hanging.
//!
//! # Card-application dialogues
//!
//! [`Pn532::data_exchange`] is the transport for talking to an activated card
//! at the application layer — it moves bytes and validates only the PN532's
//! own status, leaving the card's response (including any card-level status
//! byte) to the caller. The [`desfire`] module is a client of exactly that:
//! a no-authentication probe for MIFARE DESFire cards built entirely on
//! `data_exchange`.
//!
//! # Requirements and Cargo features
//!
//! This crate is `#![no_std]` and unconditionally needs `alloc` — a global
//! allocator must be set up by the binary, since the [`desfire`] module
//! collects card data into [`alloc::vec::Vec`].
//!
//! - **`defmt`** (off by default): derives `defmt::Format` on the crate's
//!   public types, for use with the `defmt` logging framework. Leave it off
//!   if your binary does not use `defmt`; the crate builds and works fine
//!   without it.
//!
//! # Example
//!
//! ```ignore
//! let mut nfc = Pn532::new(spi, irq); // spi: mode 0, LSB-first, 1 MHz
//!
//! let firmware = nfc.init(&mut Delay).await?;
//! defmt::info!("PN532 v{}.{}", firmware.version, firmware.revision);
//! nfc.set_passive_activation_retries(5).await?;
//!
//! loop {
//!     nfc.rf_field(true).await?;
//!     if let Some(target) = nfc.detect_card().await? {
//!         defmt::info!("card {}", target.uid);
//!         nfc.release_target(target.tg).await?;
//!     }
//!     nfc.rf_field(false).await?;
//!     Timer::after_millis(300).await;
//! }
//! ```

#![no_std]
#![warn(missing_docs)]
#![deny(clippy::large_stack_frames)]

extern crate alloc;

pub mod command;
pub mod desfire;

use embedded_hal_async::delay::DelayNs;
use embedded_hal_async::digital::Wait;
use embedded_hal_async::spi::{Operation, SpiDevice};

pub use self::command::{
    CardType, Command, FelicaBaud, FelicaTarget, FirmwareVersion, MAX_UID_LEN, SamMode, Target,
    TypeBTarget, Uid, WakeUpSources,
};

/// Size of the driver's frame buffer, and therefore the longest frame it can
/// build or accept, in bytes.
///
/// The PN532's own commands need barely 25 bytes, but the driver is also used
/// as a transport for larger card-application dialogues carried inside
/// [`Command::InDataExchange`] — MIFARE DESFire in particular (see the
/// [`desfire`] client), whose `GetApplicationIDs` and `ReadData` replies do
/// not fit in 64. 262 leaves room for a full ISO/IEC 14443-4 frame plus the
/// PN532 and DESFire status bytes, and still lives in the driver struct rather
/// than on the stack, well under the crate's `large_stack_frames` threshold.
pub const FRAME_BUF_LEN: usize = 262;

/// Bytes a frame costs on top of its parameters: preamble, start, `LEN`,
/// `LCS`, `TFI`, the command code, `DCS` and the postamble.
const FRAME_OVERHEAD: usize = 9;

/// Longest parameter block [`Pn532::send_request`] can carry.
pub const MAX_PARAMS: usize = FRAME_BUF_LEN - FRAME_OVERHEAD;

/// Frame preamble, and also the postamble.
const PREAMBLE: u8 = 0x00;
/// Start-of-packet, low byte.
const START_1: u8 = 0x00;
/// Start-of-packet, high byte.
const START_2: u8 = 0xFF;
/// Frame identifier for host-to-controller frames.
const HOST_TO_PN532: u8 = 0xD4;
/// Frame identifier for controller-to-host frames.
const PN532_TO_HOST: u8 = 0xD5;
/// Frame identifier of the application-level error frame.
const ERROR_TFI: u8 = 0x7F;
/// `LEN` value reserved for extended information frames, which this driver
/// neither sends nor understands.
const EXTENDED_LEN: u8 = 0xFF;

/// The acknowledge frame, byte for byte.
const ACK: [u8; 6] = [0x00, 0x00, 0xFF, 0x00, 0xFF, 0x00];

/// How many bytes to clock out when collecting an acknowledge.
///
/// An ACK is six bytes but an error frame is eight, and the chip may answer a
/// command with either. Reading eight drains whichever arrived, so a rejected
/// command does not leave two stray bytes to corrupt the next read.
const ACK_READ_LEN: usize = 8;

/// SPI prefix: a host-to-controller frame follows.
const SPI_DATA_WRITE: u8 = 0x01;
/// SPI prefix: return the readiness byte.
const SPI_STATUS_READ: u8 = 0x02;
/// SPI prefix: stream the pending controller-to-host frame.
const SPI_DATA_READ: u8 = 0x03;
/// Readiness byte value meaning "a frame is waiting".
const SPI_READY: u8 = 0x01;

/// How long chip-select is held low to wake the chip, in nanoseconds. The
/// manual asks for at least 1 ms; 2 ms buys margin for free.
const WAKEUP_HOLD_NS: u32 = 2_000_000;

/// Settling time after the wake-up pulse, in milliseconds, before the first
/// frame. The internal oscillator needs a moment once CS is released.
const WAKEUP_SETTLE_MS: u32 = 2;

/// `SAMConfiguration` timeout parameter, in units of 50 ms. `0x14` is the
/// value NXP's own examples use: 1 s.
const SAM_TIMEOUT: u8 = 0x14;

/// `SAMConfiguration` third parameter: drive the IRQ pin.
const SAM_USE_IRQ: u8 = 0x01;

/// `RFConfiguration` CfgItem selecting the RF field control byte.
const CFG_RF_FIELD: u8 = 0x01;

/// `RFConfiguration` CfgItem selecting the three retry counters.
const CFG_MAX_RETRIES: u8 = 0x05;

/// RF field control: field on, automatic RF collision avoidance on.
const RF_FIELD_ON: u8 = 0x03;

/// RF field control: field off, automatic RF collision avoidance left on.
const RF_FIELD_OFF: u8 = 0x02;

/// `MxRtyATR` — retry the attribute request forever, NXP's default.
const RETRY_ATR: u8 = 0xFF;

/// `MxRtyPSL` — one retry for the parameter selection, NXP's default.
const RETRY_PSL: u8 = 0x01;

/// How many targets [`Pn532::detect_card`] asks the chip to activate. The
/// hardware maximum is two; one keeps the response small and unambiguous.
const MAX_TARGETS: u8 = 0x01;

/// Scratch buffer size for the high-level commands' response payloads.
///
/// A response that fits [`FRAME_BUF_LEN`] can carry at most [`MAX_PARAMS`]
/// parameter bytes, so this never has to reject anything the frame layer
/// accepted.
const PAYLOAD_BUF_LEN: usize = MAX_PARAMS;

/// Fixed part of one Type A target descriptor in an
/// [`Command::InListPassiveTarget`] response: `Tg`, `SENS_RES` (two bytes),
/// `SEL_RES`, `NFCIDLength`. The NFCID1 follows.
const TARGET_HEADER_LEN: usize = 5;

/// Mask of the error code inside a PN532 status byte; the upper two bits are
/// the target number the status refers to.
const STATUS_ERROR_MASK: u8 = 0x3F;

/// `InitiatorData` for a FeliCa [`Command::InListPassiveTarget`]: system code
/// `0xFFFF` (poll every system), request code `0x01` ("request system
/// code" — ask the card to append its system code to the response), time
/// slot `0x00` (UM0701-02 §7.3.5, "212/424 kbps (FeliCa)" polling request).
const FELICA_POLL_PAYLOAD: [u8; 5] = [0x00, 0xFF, 0xFF, 0x01, 0x00];

/// Fixed part of one FeliCa target descriptor in an
/// [`Command::InListPassiveTarget`] response: `Tg`, then the length of the
/// `POL_RES` field that follows.
const FELICA_TARGET_HEADER_LEN: usize = 2;

/// `POL_RES` response code confirming this is a polling reply.
const FELICA_POL_RES_CODE: u8 = 0x01;

/// Length of a FeliCa IDm (Manufacture ID), in bytes.
const FELICA_IDM_LEN: usize = 8;

/// Length of a FeliCa PMm (Manufacture Parameter), in bytes.
const FELICA_PMM_LEN: usize = 8;

/// Shortest valid `POL_RES`: the response code plus IDm and PMm, without the
/// optional request-data (system code) field.
const FELICA_POL_RES_MIN_LEN: usize = 1 + FELICA_IDM_LEN + FELICA_PMM_LEN;

/// Application Family Identifier requesting every Type B card regardless of
/// application — the `InitiatorData` for a Type B
/// [`Command::InListPassiveTarget`] (UM0701-02 §7.3.5, "106 kbps type B"
/// polling request).
const TYPE_B_AFI_ALL: u8 = 0x00;

/// Leading byte of every `ATQB`. Fixed by ISO/IEC 14443-3B, not one of the
/// identifying fields.
const ATQB_START_BYTE: u8 = 0x50;

/// Length of the PUPI (Pseudo-Unique PICC Identifier) field, in bytes.
const PUPI_LEN: usize = 4;

/// Length of the Application Data field, in bytes.
const APPLICATION_DATA_LEN: usize = 4;

/// Length of the Protocol Info field, in bytes.
const PROTOCOL_INFO_LEN: usize = 3;

/// Length of the whole `ATQB`: the start byte, PUPI, Application Data and
/// Protocol Info.
const ATQB_LEN: usize = 1 + PUPI_LEN + APPLICATION_DATA_LEN + PROTOCOL_INFO_LEN;

/// Fixed part of one Type B target descriptor in an
/// [`Command::InListPassiveTarget`] response: `Tg`, then `ATQB`. An
/// `AttribRes` length byte and variable `AttribRes` bytes follow, which this
/// driver does not parse.
const TYPE_B_TARGET_HEADER_LEN: usize = 1 + ATQB_LEN;

/// Something went wrong talking to the PN532.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Error<SpiE, PinE> {
    /// The SPI device returned an error.
    Spi(SpiE),
    /// A GPIO operation returned an error.
    Pin(PinE),
    /// The chip did not acknowledge the command. Almost always a bus problem:
    /// wrong bit order, wrong mode, or a missing wake-up.
    BadAck,
    /// The chip returned the application-level error frame
    /// (`00 00 FF 01 FF 7F 81 00`), meaning it could not parse what it was
    /// sent.
    ErrorFrame,
    /// A response frame was malformed: no start of packet, a `LEN` running
    /// past the end of the buffer, the wrong `TFI`, or an extended frame.
    BadFrame,
    /// A response frame's `LCS` or `DCS` did not check out.
    BadChecksum,
    /// The response echoed a different command than the one that was sent —
    /// the bus is a frame behind.
    UnexpectedResponse {
        /// The `PD0` byte the outstanding command should have produced.
        expected: u8,
        /// What actually arrived.
        actual: u8,
    },
    /// A frame did not fit: either the parameters given to
    /// [`Pn532::send_request`] exceed [`MAX_PARAMS`], or a response was longer
    /// than the caller's buffer.
    BufferTooSmall {
        /// How many bytes were needed.
        needed: usize,
        /// How many were available.
        available: usize,
    },
    /// The frame was well formed but its payload was not what the command
    /// should produce — too short, or a field out of range.
    BadPayload,
    /// The command completed but the chip reported a non-zero error code in
    /// its status byte (UM0701-02 §7.1, "Error handling").
    Status(u8),
}

/// Async driver for a PN532 NFC controller on SPI.
///
/// See the [module docs](self) for the wire protocol and, in particular, for
/// the **LSB-first** requirement on the SPI device passed to [`new`](Self::new).
/// The driver owns the bus handle and the IRQ pin; the delay source is passed
/// per call so a zero-sized one such as `embassy_time::Delay` costs nothing to
/// store.
pub struct Pn532<SPI, IRQ> {
    spi: SPI,
    irq: IRQ,
    buf: [u8; FRAME_BUF_LEN],
}

impl<SPI, IRQ> Pn532<SPI, IRQ>
where
    SPI: SpiDevice,
    IRQ: Wait,
{
    /// Wrap an SPI device and an IRQ input into a driver.
    ///
    /// `spi` must be configured for **SPI mode 0, LSB-first in both
    /// directions**, at no more than 5 MHz. `irq` is the chip's `IRQ` output,
    /// which is active low and best given a pull-up.
    ///
    /// Nothing is sent to the chip yet; call [`init`](Self::init) next.
    pub const fn new(spi: SPI, irq: IRQ) -> Self {
        Self {
            spi,
            irq,
            buf: [0; FRAME_BUF_LEN],
        }
    }

    /// Give the SPI device and the IRQ pin back.
    pub fn release(self) -> (SPI, IRQ) {
        (self.spi, self.irq)
    }

    // -- transport -----------------------------------------------------------

    /// Build an information frame from `cmd`, `head` and `tail`, and write it.
    ///
    /// The two parameter slices are concatenated on the wire; splitting them
    /// lets callers prepend a fixed byte — a target number, a CfgItem — to a
    /// caller-supplied payload without a second scratch buffer.
    ///
    /// The prefix byte and the frame go out in one transaction so chip-select
    /// stays asserted across them.
    #[allow(
        clippy::large_stack_frames,
        reason = "the figure is the size of the async state machine, which the \
        caller's task holds in its statically allocated pool, not on the \
        stack; the SPI transaction future dominates it. It crosses the \
        threshold only with 64-bit pointers."
    )]
    async fn write_frame(
        &mut self,
        cmd: Command,
        head: &[u8],
        tail: &[u8],
    ) -> Result<(), Error<SPI::Error, IRQ::Error>> {
        let params_len = head.len() + tail.len();
        let total = FRAME_OVERHEAD + params_len;
        // TFI and the command code both count towards LEN.
        let payload_len = 2 + params_len;

        // Bounding the frame also bounds LEN, which has to stay below 0xFF.
        let Some(len) = (total <= FRAME_BUF_LEN)
            .then(|| u8::try_from(payload_len).ok())
            .flatten()
        else {
            return Err(Error::BufferTooSmall {
                needed: total,
                available: FRAME_BUF_LEN,
            });
        };

        let Self { spi, buf, .. } = self;

        buf[0] = PREAMBLE;
        buf[1] = START_1;
        buf[2] = START_2;
        buf[3] = len;
        buf[4] = 0_u8.wrapping_sub(len);
        buf[5] = HOST_TO_PN532;
        buf[6] = cmd.opcode();

        let head_end = 7 + head.len();
        buf[7..head_end].copy_from_slice(head);
        let tail_end = head_end + tail.len();
        buf[head_end..tail_end].copy_from_slice(tail);

        // DCS covers TFI through the last parameter byte.
        let mut sum = 0_u8;
        for &byte in &buf[5..tail_end] {
            sum = sum.wrapping_add(byte);
        }
        buf[tail_end] = 0_u8.wrapping_sub(sum);
        buf[tail_end + 1] = PREAMBLE;

        spi.transaction(&mut [
            Operation::Write(&[SPI_DATA_WRITE]),
            Operation::Write(&buf[..total]),
        ])
        .await
        .map_err(Error::Spi)
    }

    /// Clock `len` bytes of a pending frame into [`Self::buf`].
    ///
    /// The length has to be decided up front: the prefix byte and the payload
    /// share one chip-select assertion, so there is no opportunity to read
    /// `LEN` and then come back for the rest. Over-reading is harmless — the
    /// chip pads with zeroes once its frame is exhausted — and under-reading
    /// is not, which is why this always asks for a generous fixed size.
    async fn read_frame(&mut self, len: usize) -> Result<(), Error<SPI::Error, IRQ::Error>> {
        let Self { spi, buf, .. } = self;
        spi.transaction(&mut [
            Operation::Write(&[SPI_DATA_READ]),
            Operation::Read(&mut buf[..len]),
        ])
        .await
        .map_err(Error::Spi)
    }

    /// Wait until the chip has a frame for us.
    ///
    /// IRQ is level-driven: low for as long as a frame is pending, released
    /// as the host reads it. There is no timeout — see the [module
    /// docs](self#timeouts).
    async fn wait_ready(&mut self) -> Result<(), Error<SPI::Error, IRQ::Error>> {
        self.irq.wait_for_low().await.map_err(Error::Pin)
    }

    /// Read and validate an acknowledge frame.
    async fn read_ack(&mut self) -> Result<(), Error<SPI::Error, IRQ::Error>> {
        self.read_frame(ACK_READ_LEN).await?;

        if self.buf[..ACK.len()] == ACK {
            return Ok(());
        }
        // `00 00 FF 01 FF 7F ...` — the chip rejected the frame outright.
        if self.buf[3] == 0x01 && self.buf[4] == 0xFF && self.buf[5] == ERROR_TFI {
            return Err(Error::ErrorFrame);
        }
        Err(Error::BadAck)
    }

    /// Parse whatever [`Self::read_frame`] left in the buffer as a response to
    /// `expected`, copying its parameters into `out`.
    ///
    /// Returns how many parameter bytes were written.
    fn parse_response(
        &self,
        expected: Command,
        out: &mut [u8],
    ) -> Result<usize, Error<SPI::Error, IRQ::Error>> {
        let params = Self::frame_params(&self.buf)?;

        let (&code, params) = params.split_first().ok_or(Error::BadFrame)?;
        if code != expected.response_code() {
            return Err(Error::UnexpectedResponse {
                expected: expected.response_code(),
                actual: code,
            });
        }

        let available = out.len();
        let out = out.get_mut(..params.len()).ok_or(Error::BufferTooSmall {
            needed: params.len(),
            available,
        })?;
        out.copy_from_slice(params);
        Ok(params.len())
    }

    /// Locate the normal information frame in `buf`, check its length and
    /// data checksums and its direction byte, and return what follows the
    /// TFI: the response code and its parameters.
    fn frame_params(buf: &[u8]) -> Result<&[u8], Error<SPI::Error, IRQ::Error>> {
        // Skip the preamble, which is nominally one byte but which the chip is
        // allowed to pad, and find the start of packet.
        let start = buf
            .windows(2)
            .position(|w| matches!(w, [START_1, START_2]))
            .ok_or(Error::BadFrame)?;

        let body = &buf[start + 2..];
        let (&len, rest) = body.split_first().ok_or(Error::BadFrame)?;
        let (&lcs, rest) = rest.split_first().ok_or(Error::BadFrame)?;

        if len == EXTENDED_LEN {
            // An extended information frame; nothing here produces one.
            return Err(Error::BadFrame);
        }
        if len.wrapping_add(lcs) != 0 {
            return Err(Error::BadChecksum);
        }

        let len = usize::from(len);
        // The data field plus the DCS that follows it.
        let data = rest.get(..len).ok_or(Error::BadFrame)?;
        let &dcs = rest.get(len).ok_or(Error::BadFrame)?;

        let (&tfi, params) = data.split_first().ok_or(Error::BadFrame)?;
        if tfi == ERROR_TFI {
            return Err(Error::ErrorFrame);
        }
        if tfi != PN532_TO_HOST {
            return Err(Error::BadFrame);
        }

        let mut sum = dcs;
        for &byte in data {
            sum = sum.wrapping_add(byte);
        }
        if sum != 0 {
            return Err(Error::BadChecksum);
        }
        Ok(params)
    }

    // -- composable pieces ---------------------------------------------------

    /// Hold chip-select low long enough to wake the chip.
    ///
    /// Needed once after power-on and again after every
    /// [`power_down`](Self::power_down); until it happens the PN532 ignores
    /// the bus entirely, which looks exactly like a wiring fault.
    /// [`init`](Self::init) already does this.
    ///
    /// The pulse is a delay *inside* an SPI transaction, so it depends on the
    /// bus device supporting `Operation::DelayNs` — with
    /// `embassy-embedded-hal` that means its `time` feature.
    pub async fn wake_up(
        &mut self,
        delay: &mut impl DelayNs,
    ) -> Result<(), Error<SPI::Error, IRQ::Error>> {
        self.spi
            .transaction(&mut [Operation::DelayNs(WAKEUP_HOLD_NS)])
            .await
            .map_err(Error::Spi)?;
        delay.delay_ms(WAKEUP_SETTLE_MS).await;
        Ok(())
    }

    /// Ask the chip, over the bus, whether it has a frame waiting.
    ///
    /// This is the `0x02` status read — the alternative to the IRQ pin, and
    /// the only option on a board that leaves IRQ unconnected. The driver
    /// itself never calls it; it waits on IRQ instead, which costs no bus
    /// traffic. Useful for bring-up.
    pub async fn is_ready(&mut self) -> Result<bool, Error<SPI::Error, IRQ::Error>> {
        let mut frame = [SPI_STATUS_READ, 0x00];
        self.spi
            .transfer_in_place(&mut frame)
            .await
            .map_err(Error::Spi)?;
        Ok(frame[1] == SPI_READY)
    }

    /// Send a command and collect its acknowledge.
    ///
    /// The response, if the command has one, is still pending afterwards; pair
    /// this with [`read_response`](Self::read_response). Commands whose only
    /// answer is the ACK need nothing further.
    ///
    /// `params` may be at most [`MAX_PARAMS`] bytes.
    pub async fn send_request(
        &mut self,
        cmd: Command,
        params: &[u8],
    ) -> Result<(), Error<SPI::Error, IRQ::Error>> {
        self.write_frame(cmd, params, &[]).await?;
        self.wait_ready().await?;
        self.read_ack().await
    }

    /// Wait for the response to `expected` and copy its parameters into `out`.
    ///
    /// Returns the number of bytes written. The `TFI`, the echoed command code
    /// and both checksums are validated and never appear in `out`.
    pub async fn read_response(
        &mut self,
        expected: Command,
        out: &mut [u8],
    ) -> Result<usize, Error<SPI::Error, IRQ::Error>> {
        self.wait_ready().await?;
        self.read_frame(FRAME_BUF_LEN).await?;
        self.parse_response(expected, out)
    }

    /// One full command exchange: frame out, ACK in, response in.
    async fn transact(
        &mut self,
        cmd: Command,
        head: &[u8],
        tail: &[u8],
        out: &mut [u8],
    ) -> Result<usize, Error<SPI::Error, IRQ::Error>> {
        self.write_frame(cmd, head, tail).await?;
        self.wait_ready().await?;
        self.read_ack().await?;
        self.read_response(cmd, out).await
    }

    /// Check a status byte and map a non-zero error code to [`Error::Status`].
    fn check_status(payload: &[u8]) -> Result<(), Error<SPI::Error, IRQ::Error>> {
        let &status = payload.first().ok_or(Error::BadPayload)?;
        let code = status & STATUS_ERROR_MASK;
        if code == 0 {
            Ok(())
        } else {
            Err(Error::Status(code))
        }
    }

    // -- high level ----------------------------------------------------------

    /// Wake the chip, configure it as a plain reader, and read back its
    /// firmware version.
    ///
    /// The `SAMConfiguration` this sends selects [`SamMode::Normal`], a 1 s
    /// host timeout, and — importantly — tells the chip to drive its IRQ pin,
    /// without which every wait in this driver would hang.
    ///
    /// The returned [`FirmwareVersion`] is the cheapest wiring check
    /// available: [`FirmwareVersion::is_pn532`] only holds if the bus is
    /// configured correctly end to end.
    pub async fn init(
        &mut self,
        delay: &mut impl DelayNs,
    ) -> Result<FirmwareVersion, Error<SPI::Error, IRQ::Error>> {
        self.wake_up(delay).await?;
        self.sam_configure(SamMode::Normal).await?;
        self.firmware_version().await
    }

    /// Send `SAMConfiguration` with the standard timeout and IRQ enabled.
    ///
    /// [`init`](Self::init) calls this with [`SamMode::Normal`]; it is public
    /// for the rare board that has a secure element attached.
    pub async fn sam_configure(
        &mut self,
        mode: SamMode,
    ) -> Result<(), Error<SPI::Error, IRQ::Error>> {
        let mut out = [0_u8; PAYLOAD_BUF_LEN];
        self.transact(
            Command::SamConfiguration,
            &[mode.code(), SAM_TIMEOUT, SAM_USE_IRQ],
            &[],
            &mut out,
        )
        .await?;
        // The response carries no status in normal mode; reaching here means
        // the chip acknowledged and echoed 0x15.
        Ok(())
    }

    /// Read the IC type and firmware revision.
    pub async fn firmware_version(
        &mut self,
    ) -> Result<FirmwareVersion, Error<SPI::Error, IRQ::Error>> {
        let mut out = [0_u8; PAYLOAD_BUF_LEN];
        let n = self
            .transact(Command::GetFirmwareVersion, &[], &[], &mut out)
            .await?;
        if n < 4 {
            return Err(Error::BadPayload);
        }
        Ok(FirmwareVersion {
            ic: out[0],
            version: out[1],
            revision: out[2],
            support: out[3],
        })
    }

    /// Bound how hard the chip tries to activate a passive target.
    ///
    /// This is how [`detect_card`](Self::detect_card) gets a timeout. Without
    /// it `MxRtyPassiveActivation` defaults to `0xFF`, "retry forever", and
    /// the command simply never returns until a card shows up — which would
    /// leave the driver with no way to give the bus back short of racing
    /// futures, and abandoning an exchange mid-flight desynchronises the chip.
    ///
    /// Each retry costs a few milliseconds, so a small number such as `5`
    /// gives a responsive poll; `0x00` means "try once".
    ///
    /// The two other counters are set to NXP's defaults (`MxRtyATR = 0xFF`,
    /// `MxRtyPSL = 0x01`) because the CfgItem writes all three at once.
    pub async fn set_passive_activation_retries(
        &mut self,
        retries: u8,
    ) -> Result<(), Error<SPI::Error, IRQ::Error>> {
        let mut out = [0_u8; PAYLOAD_BUF_LEN];
        self.transact(
            Command::RfConfiguration,
            &[CFG_MAX_RETRIES, RETRY_ATR, RETRY_PSL, retries],
            &[],
            &mut out,
        )
        .await?;
        Ok(())
    }

    /// Turn the RF field on or off, leaving automatic RF collision avoidance
    /// enabled either way.
    ///
    /// This is worth driving explicitly. The field costs 100-150 mA while it
    /// is up, on a 3.3 V rail that also has to feed a WiFi radio and an
    /// e-paper refresh; duty-cycling it — up for a poll, down for a few
    /// hundred milliseconds — keeps the average draw well away from the LDO's
    /// thermal limit. See `WIRING.md`.
    pub async fn rf_field(&mut self, on: bool) -> Result<(), Error<SPI::Error, IRQ::Error>> {
        let value = if on { RF_FIELD_ON } else { RF_FIELD_OFF };
        let mut out = [0_u8; PAYLOAD_BUF_LEN];
        self.transact(
            Command::RfConfiguration,
            &[CFG_RF_FIELD, value],
            &[],
            &mut out,
        )
        .await?;
        Ok(())
    }

    /// Look for one 106 kbps ISO/IEC 14443 Type A card and activate it.
    ///
    /// Returns `Ok(None)` when the chip gave up without finding anything,
    /// which is what
    /// [`set_passive_activation_retries`](Self::set_passive_activation_retries)
    /// bounds. On `Ok(Some)` the target is *activated* and the chip keeps
    /// tracking it; since it only has room for two,
    /// [`release_target`](Self::release_target) once you are done is what
    /// keeps a polling loop from running out of slots.
    ///
    /// Only Type A is parsed here. FeliCa and ISO/IEC 14443 Type B take
    /// extra initiator data and report different response layouts; see
    /// [`detect_felica`](Self::detect_felica) and
    /// [`detect_type_b`](Self::detect_type_b) for those, or
    /// [`send_request`](Self::send_request) for anything else.
    pub async fn detect_card(&mut self) -> Result<Option<Target>, Error<SPI::Error, IRQ::Error>> {
        let mut out = [0_u8; PAYLOAD_BUF_LEN];
        let n = self
            .transact(
                Command::InListPassiveTarget,
                &[MAX_TARGETS, CardType::IsoTypeA.code()],
                &[],
                &mut out,
            )
            .await?;

        // NbTg, then per target: Tg, SENS_RES[2], SEL_RES, NFCIDLength, NFCID1.
        let &found = out.first().ok_or(Error::BadPayload)?;
        if found == 0 {
            return Ok(None);
        }

        let target = out.get(1..n).ok_or(Error::BadPayload)?;
        if target.len() < TARGET_HEADER_LEN {
            return Err(Error::BadPayload);
        }
        let uid_end = TARGET_HEADER_LEN + usize::from(target[4]);
        let uid = target
            .get(TARGET_HEADER_LEN..uid_end)
            .and_then(Uid::from_bytes)
            .ok_or(Error::BadPayload)?;

        Ok(Some(Target {
            tg: target[0],
            atqa: u16::from_be_bytes([target[1], target[2]]),
            sak: target[3],
            uid,
        }))
    }

    /// Look for one FeliCa card at `baud` and activate it.
    ///
    /// Sends the polling `InitiatorData` FeliCa requires — system code
    /// `0xFFFF` (any system), request code `0x01` (ask for the system code
    /// back), time slot `0x00` — and parses `POL_RES` into a
    /// [`FelicaTarget`]. As with [`detect_card`](Self::detect_card), `Ok(None)`
    /// means the chip gave up without finding anything, which
    /// [`set_passive_activation_retries`](Self::set_passive_activation_retries)
    /// bounds, and a found target stays activated until
    /// [`release_target`](Self::release_target).
    ///
    /// [`FelicaTarget::system_code`] is `None` when the card answers without
    /// the optional request-data field, which many cards do even though it
    /// was requested.
    pub async fn detect_felica(
        &mut self,
        baud: FelicaBaud,
    ) -> Result<Option<FelicaTarget>, Error<SPI::Error, IRQ::Error>> {
        let mut out = [0_u8; PAYLOAD_BUF_LEN];
        let n = self
            .transact(
                Command::InListPassiveTarget,
                &[MAX_TARGETS, baud.code()],
                &FELICA_POLL_PAYLOAD,
                &mut out,
            )
            .await?;
        Self::parse_felica_target(&out[..n])
    }

    /// Parse a [`Command::InListPassiveTarget`] FeliCa response:
    /// `NbTg`, then per target `Tg`, `POL_RES` length, `POL_RES` (response
    /// code, `IDm[8]`, `PMm[8]`, optional request data).
    ///
    /// A plain function rather than inline in
    /// [`detect_felica`](Self::detect_felica) so its locals live in their own
    /// stack frame instead of the `async fn`'s — the latter has to persist
    /// everything live across the `.await` above, and the crate's
    /// `large_stack_frames` budget is tight against a 253-byte response
    /// buffer already.
    fn parse_felica_target(
        payload: &[u8],
    ) -> Result<Option<FelicaTarget>, Error<SPI::Error, IRQ::Error>> {
        let &found = payload.first().ok_or(Error::BadPayload)?;
        if found == 0 {
            return Ok(None);
        }

        let target = payload.get(1..).ok_or(Error::BadPayload)?;
        let &tg = target.first().ok_or(Error::BadPayload)?;
        let &pol_res_len = target.get(1).ok_or(Error::BadPayload)?;
        let pol_res = target
            .get(FELICA_TARGET_HEADER_LEN..FELICA_TARGET_HEADER_LEN + usize::from(pol_res_len))
            .ok_or(Error::BadPayload)?;

        Self::parse_pol_res(tg, pol_res).map(Some)
    }

    /// Parse one FeliCa `POL_RES` (response code, `IDm[8]`, `PMm[8]`,
    /// optional system code) into the target numbered `tg`.
    fn parse_pol_res(
        tg: u8,
        pol_res: &[u8],
    ) -> Result<FelicaTarget, Error<SPI::Error, IRQ::Error>> {
        if pol_res.len() < FELICA_POL_RES_MIN_LEN {
            return Err(Error::BadPayload);
        }
        let (&response_code, rest) = pol_res.split_first().ok_or(Error::BadPayload)?;
        if response_code != FELICA_POL_RES_CODE {
            return Err(Error::BadPayload);
        }

        let mut idm = [0_u8; FELICA_IDM_LEN];
        idm.copy_from_slice(rest.get(..FELICA_IDM_LEN).ok_or(Error::BadPayload)?);
        let mut pmm = [0_u8; FELICA_PMM_LEN];
        pmm.copy_from_slice(
            rest.get(FELICA_IDM_LEN..FELICA_IDM_LEN + FELICA_PMM_LEN)
                .ok_or(Error::BadPayload)?,
        );
        let system_code = match rest.get(FELICA_IDM_LEN + FELICA_PMM_LEN..) {
            None | Some([]) => None,
            Some([hi, lo]) => Some(u16::from_be_bytes([*hi, *lo])),
            Some(_) => return Err(Error::BadPayload),
        };

        Ok(FelicaTarget {
            tg,
            idm,
            pmm,
            system_code,
        })
    }

    /// Look for one 106 kbps ISO/IEC 14443 Type B card and activate it.
    ///
    /// Sends `AFI = 0x00` (match every application) as the required
    /// `InitiatorData` and parses the `ATQB` into a [`TypeBTarget`]. As with
    /// [`detect_card`](Self::detect_card), `Ok(None)` means the chip gave up
    /// without finding anything, and a found target stays activated until
    /// [`release_target`](Self::release_target).
    ///
    /// The chip also runs `ATTRIB` internally to complete activation; its
    /// reply is not parsed here since none of its fields are needed to
    /// identify the card.
    pub async fn detect_type_b(
        &mut self,
    ) -> Result<Option<TypeBTarget>, Error<SPI::Error, IRQ::Error>> {
        let mut out = [0_u8; PAYLOAD_BUF_LEN];
        let n = self
            .transact(
                Command::InListPassiveTarget,
                &[MAX_TARGETS, CardType::IsoTypeB.code()],
                &[TYPE_B_AFI_ALL],
                &mut out,
            )
            .await?;
        Self::parse_type_b_target(&out[..n])
    }

    /// Parse a [`Command::InListPassiveTarget`] Type B response: `NbTg`, then
    /// per target `Tg`, `ATQB` (start byte, PUPI, Application Data, Protocol
    /// Info), `AttribResLength`, `AttribRes`.
    ///
    /// A plain function for the same reason as
    /// [`parse_felica_target`](Self::parse_felica_target): keeping these
    /// locals out of [`detect_type_b`](Self::detect_type_b)'s `async fn`
    /// frame.
    fn parse_type_b_target(
        payload: &[u8],
    ) -> Result<Option<TypeBTarget>, Error<SPI::Error, IRQ::Error>> {
        let &found = payload.first().ok_or(Error::BadPayload)?;
        if found == 0 {
            return Ok(None);
        }

        let target = payload.get(1..).ok_or(Error::BadPayload)?;
        let &tg = target.first().ok_or(Error::BadPayload)?;
        let atqb = target
            .get(1..TYPE_B_TARGET_HEADER_LEN)
            .ok_or(Error::BadPayload)?;

        let (&start, rest) = atqb.split_first().ok_or(Error::BadPayload)?;
        if start != ATQB_START_BYTE {
            return Err(Error::BadPayload);
        }
        let mut pupi = [0_u8; PUPI_LEN];
        pupi.copy_from_slice(rest.get(..PUPI_LEN).ok_or(Error::BadPayload)?);
        let mut application_data = [0_u8; APPLICATION_DATA_LEN];
        application_data.copy_from_slice(
            rest.get(PUPI_LEN..PUPI_LEN + APPLICATION_DATA_LEN)
                .ok_or(Error::BadPayload)?,
        );
        let mut protocol_info = [0_u8; PROTOCOL_INFO_LEN];
        protocol_info.copy_from_slice(
            rest.get(
                PUPI_LEN + APPLICATION_DATA_LEN
                    ..PUPI_LEN + APPLICATION_DATA_LEN + PROTOCOL_INFO_LEN,
            )
            .ok_or(Error::BadPayload)?,
        );

        Ok(Some(TypeBTarget {
            tg,
            pupi,
            application_data,
            protocol_info,
        }))
    }

    /// Exchange application data with an activated target.
    ///
    /// `tx` goes to the card as-is and its answer lands in `rx`; the returned
    /// count is how many bytes were written. The chip handles the framing,
    /// CRC and error recovery, so this is the layer MIFARE and NTAG commands
    /// sit on — this driver deliberately models neither, it just moves bytes.
    ///
    /// The chip's status byte is checked and reported as [`Error::Status`]; it
    /// never reaches `rx`. Both directions are bounded by the frame buffer:
    /// `tx` may be [`MAX_PARAMS`] minus one byte (the target number takes the
    /// other), and a longer answer than that comes back as
    /// [`Error::BufferTooSmall`].
    pub async fn data_exchange(
        &mut self,
        tg: u8,
        tx: &[u8],
        rx: &mut [u8],
    ) -> Result<usize, Error<SPI::Error, IRQ::Error>> {
        let mut out = [0_u8; PAYLOAD_BUF_LEN];
        let n = self
            .transact(Command::InDataExchange, &[tg], tx, &mut out)
            .await?;

        let payload = out.get(..n).ok_or(Error::BadPayload)?;
        Self::check_status(payload)?;

        let data = &payload[1..];
        let available = rx.len();
        let rx = rx.get_mut(..data.len()).ok_or(Error::BufferTooSmall {
            needed: data.len(),
            available,
        })?;
        rx.copy_from_slice(data);
        Ok(data.len())
    }

    /// Exchange raw bytes with the activated target, bypassing the chip's
    /// MIFARE command interpretation.
    ///
    /// This is [`data_exchange`](Self::data_exchange)'s twin, built on
    /// [`InCommunicateThru`](Command::InCommunicateThru) instead of
    /// [`InDataExchange`](Command::InDataExchange), and it exists for one
    /// specific problem. When the chip has activated a MIFARE-class target — a
    /// MIFARE Classic, or an Ultralight/NTAG (SAK `0x00`) — `InDataExchange`
    /// *interprets* the first payload byte as a MIFARE command. So `0x60` is
    /// taken as `AUTHENTICATE` (and expects `[0x60, block, key(6), uid(4)]`,
    /// rejecting a bare `[0x60]` with an error frame), which is exactly the
    /// opcode of the NTAG21x / Ultralight EV1 `GET_VERSION` command. The same
    /// collision hits `READ_CNT` (`0x39`, MIFARE `DECREMENT`). Those commands
    /// therefore never reach the tag through `data_exchange`; this method sends
    /// the bytes verbatim so they do.
    ///
    /// Plain `READ` (`0x30`) does *not* need this — it means the same thing to
    /// both the MIFARE interpreter and a Type 2 tag — so only the extended
    /// commands require it. There is no target number: `InCommunicateThru`
    /// acts on whichever target the last activation selected.
    ///
    /// The CRC is still handled by the chip: automatic CRC generation and
    /// checking stays configured from the preceding
    /// [`detect_card`](Self::detect_card) activation, so `tx` carries no CRC.
    /// The chip's status byte is checked and stripped exactly as in
    /// [`data_exchange`](Self::data_exchange).
    pub async fn communicate_thru(
        &mut self,
        tx: &[u8],
        rx: &mut [u8],
    ) -> Result<usize, Error<SPI::Error, IRQ::Error>> {
        let mut out = [0_u8; PAYLOAD_BUF_LEN];
        let n = self
            .transact(Command::InCommunicateThru, tx, &[], &mut out)
            .await?;

        let payload = out.get(..n).ok_or(Error::BadPayload)?;
        Self::check_status(payload)?;

        let data = &payload[1..];
        let available = rx.len();
        let rx = rx.get_mut(..data.len()).ok_or(Error::BufferTooSmall {
            needed: data.len(),
            available,
        })?;
        rx.copy_from_slice(data);
        Ok(data.len())
    }

    /// Release an activated target.
    ///
    /// `tg` is [`Target::tg`]; `0x00` releases every target the chip is
    /// tracking.
    pub async fn release_target(&mut self, tg: u8) -> Result<(), Error<SPI::Error, IRQ::Error>> {
        let mut out = [0_u8; PAYLOAD_BUF_LEN];
        let n = self
            .transact(Command::InRelease, &[tg], &[], &mut out)
            .await?;
        Self::check_status(&out[..n])
    }

    /// Put the chip into power-down.
    ///
    /// `sources` picks what is allowed to wake it again. Keep
    /// [`WakeUpSources::SPI`] in the mask unless something else can reach the
    /// chip, and remember that the next command still needs a
    /// [`wake_up`](Self::wake_up) — [`init`](Self::init) does that too, at the
    /// cost of re-running `SAMConfiguration`.
    pub async fn power_down(
        &mut self,
        sources: WakeUpSources,
    ) -> Result<(), Error<SPI::Error, IRQ::Error>> {
        let mut out = [0_u8; PAYLOAD_BUF_LEN];
        let n = self
            .transact(Command::PowerDown, &[sources.bits()], &[], &mut out)
            .await?;
        Self::check_status(&out[..n])
    }
}
