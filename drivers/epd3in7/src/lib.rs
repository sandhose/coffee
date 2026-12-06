//! Async driver for the Waveshare 3.7" e-Paper HAT (SSD1677 controller).
//!
//! # The panel
//!
//! 480x280 visible pixels driven by a Solomon Systech **SSD1677**. The
//! controller is natively **portrait**: 280 pixels along X (the source
//! direction, addressed byte-wise, 8 pixels per byte) and 480 along Y (the
//! gate direction). Landscape use is a software rotation — see
//! [`framebuffer::Rotation`].
//!
//! # Operating modes
//!
//! The panel has two mutually exclusive modes, each needing its own init
//! sequence (they differ only in the display-option register, `0x37`):
//!
//! - **Black & white** ([`Epd3in7::init_bw`]): one RAM plane, 1bpp, 16 800
//!   bytes per frame. Supports partial refreshes and three waveforms
//!   ([`RefreshMode`]).
//! - **4-level grayscale** ([`Epd3in7::init_gray4`]): two RAM planes fed from
//!   a 2bpp image, 33 600 bytes per frame. Full refresh only.
//!
//! Switching modes means re-running the corresponding init, which includes a
//! hardware reset.
//!
//! # Refresh hygiene
//!
//! E-paper accumulates ghosting when it is not driven through a full
//! black/white cycle. Rules of thumb, following Waveshare's guidance:
//!
//! - Partial updates use the fastest waveform and ghost the most. Do a
//!   [`RefreshMode::Full`] refresh of the whole screen roughly every 5 partial
//!   updates.
//! - [`RefreshMode::Fast`] (DU) is a good middle ground for whole-screen
//!   updates that must not flash.
//! - Do not leave the panel powered and un-refreshed for long periods; put it
//!   to [`sleep`](Epd3in7::sleep) instead.
//!
//! # RAM ping-pong
//!
//! In black & white mode the controller holds *two* copies of the image —
//! `0x24` (new) and `0x26` (previous) — drives only the pixels that differ
//! between them, and swaps their roles after each update. The driver therefore
//! writes every B/W frame to both banks after refreshing it, so the bank the
//! next update diffs against always matches the glass. This is invisible from
//! the outside but it is why a refresh costs more SPI traffic than the frame
//! size suggests; see [`Epd3in7::display_partial`].
//!
//! # Busy and reset
//!
//! `BUSY` is **active high**: high means the controller is working. Waking
//! from deep sleep *requires* a hardware reset, and the reset pulse must be
//! milliseconds long — a microsecond pulse silently does nothing, which looks
//! exactly like a dead panel.
//!
//! # Example
//!
//! `Epd3in7` is generic over [`embedded-hal`]/[`embedded-hal-async`] traits
//! only, so it works with any HAL that implements them. `Delay` below stands
//! in for whatever `DelayNs` impl your platform provides — `embassy_time::Delay`
//! is one example, but nothing in this crate depends on Embassy or any
//! particular chip's HAL.
//!
//! [`embedded-hal`]: https://docs.rs/embedded-hal
//! [`embedded-hal-async`]: https://docs.rs/embedded-hal-async
//!
//! ```ignore
//! let mut epd = Epd3in7::new(spi, busy, dc, rst);
//! epd.init_bw(&mut Delay).await?;
//!
//! let mut frame = BwFrame::with_rotation(Rotation::Rotate90); // 480x280
//! Text::new("hello", Point::new(10, 20), style).draw(&mut frame).unwrap();
//!
//! epd.display_bw(frame.buffer(), RefreshMode::Full).await?;
//! epd.sleep().await?;
//! ```
//!
//! # Requirements and Cargo features
//!
//! This crate is `no_std` but requires `alloc`: the framebuffers in
//! [`framebuffer`] are heap-allocated (see that module's docs for why), so a
//! global allocator must be installed by the application.
//!
//! - `defmt` (off by default): derives `defmt::Format` on the crate's
//!   public enums ([`Mode`], [`RefreshMode`], [`Error`],
//!   [`framebuffer::Rotation`], [`framebuffer::WindowError`],
//!   [`command::Command`]) for logging with the [`defmt`](https://docs.rs/defmt)
//!   framework. Not required to use the driver.

#![no_std]
#![warn(missing_docs)]
#![deny(clippy::large_stack_frames)]

extern crate alloc;

pub mod command;
pub mod framebuffer;
pub mod lut;

use embedded_hal::digital::{InputPin, OutputPin};
use embedded_hal_async::delay::DelayNs;
use embedded_hal_async::digital::Wait;
use embedded_hal_async::spi::SpiDevice;

pub use self::command::Command;
pub use self::framebuffer::{BwFrame, Gray4Frame, PartialFrame, Rotation, WindowError};
use self::lut::{LUT_1GRAY_A2, LUT_1GRAY_DU, LUT_1GRAY_GC, LUT_4GRAY_GC, LUT_LEN};

/// Native panel width, in pixels (the X / source direction).
pub const WIDTH: u16 = 280;

/// Native panel height, in pixels (the Y / gate direction).
pub const HEIGHT: u16 = 480;

/// Bytes per native row in a 1bpp buffer.
pub const BW_LINE_BYTES: usize = WIDTH as usize / 8;

/// Length of a full-screen 1bpp black & white frame, in bytes.
pub const BW_BUFFER_LEN: usize = BW_LINE_BYTES * HEIGHT as usize;

/// Bytes per native row in a 2bpp buffer.
pub const GRAY4_LINE_BYTES: usize = WIDTH as usize / 4;

/// Length of a full-screen 2bpp grayscale frame, in bytes.
pub const GRAY4_BUFFER_LEN: usize = GRAY4_LINE_BYTES * HEIGHT as usize;

/// Scratch size, in output plane bytes, used when converting 2bpp pixels to
/// the controller's two 1bpp planes. 280 bytes covers 8 native rows, so a
/// plane leaves in 60 large writes rather than 16 800 tiny ones.
const PLANE_CHUNK: usize = 280;

/// A page of white pixels, streamed repeatedly when clearing.
static WHITE_PAGE: [u8; 512] = [0xFF; 512];

/// Which operating mode the panel has been initialised into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Mode {
    /// 1bpp black & white. Supports partial refresh.
    Bw,
    /// 2bpp, four grey levels. Full refresh only.
    Gray4,
}

impl Mode {
    /// The full-refresh waveform table for this mode.
    #[must_use]
    fn full_lut(self) -> &'static [u8; LUT_LEN] {
        match self {
            Self::Bw => &LUT_1GRAY_GC,
            Self::Gray4 => &LUT_4GRAY_GC,
        }
    }
}

/// Which waveform to use for a black & white refresh.
///
/// All three drive the same RAM contents; they trade update time against
/// image quality and ghosting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum RefreshMode {
    /// "GC" — full grayscale-clearing waveform. Flashes black/white a few
    /// times, takes roughly 2-3 s, and leaves no ghosting. Use this
    /// periodically to clean the panel up.
    #[default]
    Full,
    /// "DU" — direct update. Does not flash, roughly 0.5 s, mild ghosting
    /// accumulation. Good default for whole-screen content changes.
    Fast,
    /// "A2" — fastest waveform, a few hundred milliseconds. Ghosts the most;
    /// intended for small partial updates such as a counter or a clock.
    Turbo,
}

impl RefreshMode {
    /// The waveform table this mode loads.
    #[must_use]
    fn lut(self) -> &'static [u8; LUT_LEN] {
        match self {
            Self::Full => &LUT_1GRAY_GC,
            Self::Fast => &LUT_1GRAY_DU,
            Self::Turbo => &LUT_1GRAY_A2,
        }
    }
}

/// The register writes common to both init sequences, up to (but excluding)
/// the mode-dependent display-option register.
///
/// Kept as a table and replayed in a loop: it keeps the generated async state
/// machine to a single nested future instead of one per command.
static INIT_SEQUENCE: &[(Command, &[u8])] = &[
    // 479 gate lines, default scan order.
    (Command::DriverOutputControl, &[0xDF, 0x01, 0x00]),
    (Command::GateDrivingVoltage, &[0x00]),
    (Command::SourceDrivingVoltage, &[0x41, 0xA8, 0x32]),
    // Data entry: X increment, Y increment.
    (Command::DataEntryMode, &[0x03]),
    (Command::BorderWaveformControl, &[0x03]),
    (Command::BoosterSoftStart, &[0xAE, 0xC7, 0xC3, 0xC0, 0xC0]),
    // Use the internal temperature sensor.
    (Command::TemperatureSensorControl, &[0x80]),
    (Command::WriteVcom, &[0x44]),
];

/// Auto-fill both RAM planes with a regular pattern. Each write takes a
/// while, so `BUSY` has to be polled after each.
static AUTO_WRITE_RAM: &[(Command, &[u8])] = &[
    (Command::AutoWriteRedRam, &[0xF7]),
    (Command::AutoWriteBwRam, &[0xF7]),
];

/// The register writes that follow the mode-dependent display-option
/// register: the full-screen RAM window and the update-control register.
static INIT_TAIL: &[(Command, &[u8])] = &[
    // X window 0..=279, in bytes: 0x0000..=0x0117 >> 3 handled by the
    // controller; the raw values are the vendor's.
    (Command::SetRamXRange, &[0x00, 0x00, 0x17, 0x01]),
    // Y window 0..=479.
    (Command::SetRamYRange, &[0x00, 0x00, 0xDF, 0x01]),
    (Command::DisplayUpdateControl2, &[0xCF]),
];

/// Reset both RAM address counters to the origin.
static RAM_ORIGIN: &[(Command, &[u8])] = &[
    (Command::SetRamXCounter, &[0x00, 0x00]),
    (Command::SetRamYCounter, &[0x00, 0x00]),
];

/// Set the RAM window to the whole 280x480 panel.
static FULL_WINDOW: &[(Command, &[u8])] = &[
    (Command::SetRamXRange, &[0x00, 0x00, 0x17, 0x01]),
    (Command::SetRamYRange, &[0x00, 0x00, 0xDF, 0x01]),
];

/// Same, plus the 4-gray RAM select the vendor driver sends before streaming
/// the two planes.
static FULL_WINDOW_GRAY4: &[(Command, &[u8])] = &[
    (Command::SetRamXRange, &[0x00, 0x00, 0x17, 0x01]),
    (Command::SetRamYRange, &[0x00, 0x00, 0xDF, 0x01]),
    (Command::Gray4RamSelect, &[0x00]),
];

/// Update-control value 4-gray refreshes need before activation.
static GRAY4_UPDATE_CONTROL: &[(Command, &[u8])] = &[(Command::DisplayUpdateControl2, &[0xC7])];

/// The two black & white RAM banks, in the order they have to be written.
///
/// In B/W display mode 2 the controller keeps *two* copies of the image and
/// diffs them (see [`Epd3in7::display_partial`]): `0x26` holds the previous
/// frame, `0x24` the new one. Writing "previous" first and "current" second
/// mirrors GxEPD2's `writeImageAgain`, and leaves the address counter pointing
/// at the bank the next update reads as new.
static BW_BANKS: [Command; 2] = [Command::WriteRamRed, Command::WriteRamBw];

/// Display option register (`0x37`) contents for black & white mode.
static DISPLAY_OPTION_BW: [u8; 10] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x4F, 0xFF, 0xFF, 0xFF, 0xFF];

/// Display option register (`0x37`) contents for 4-gray mode.
static DISPLAY_OPTION_GRAY4: [u8; 10] = [0x00; 10];

/// Which of the two 4-gray RAM planes is being generated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plane {
    /// Plane A, written to `0x24`. Carries bit 0 of the 2-bit luma.
    A,
    /// Plane B, written to `0x26`. Carries bit 1 of the 2-bit luma.
    B,
}

impl Plane {
    /// How far to shift the luma to get this plane's bit.
    const fn shift(self) -> u8 {
        match self {
            Self::A => 0,
            Self::B => 1,
        }
    }
}

/// Something went wrong talking to the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Error<SpiE, PinE> {
    /// The SPI device returned an error.
    Spi(SpiE),
    /// A GPIO operation returned an error.
    Pin(PinE),
    /// The caller passed a buffer of the wrong size.
    BufferLength {
        /// How many bytes were expected.
        expected: usize,
        /// How many bytes were supplied.
        actual: usize,
    },
    /// The operation is not valid in the panel's current mode — e.g. a
    /// partial refresh while in 4-gray mode.
    WrongMode,
    /// The panel has not been initialised yet.
    NotInitialised,
    /// A partial-refresh window was misaligned or out of bounds.
    Window(WindowError),
}

/// Async driver for the Waveshare 3.7" e-Paper HAT.
///
/// See the [module docs](self) for the panel's quirks. The driver owns the
/// four signals it needs; the delay source is passed per call so a
/// zero-sized one such as `embassy_time::Delay` costs nothing to store.
pub struct Epd3in7<SPI, BUSY, DC, RST> {
    spi: SPI,
    busy: BUSY,
    dc: DC,
    rst: RST,
    mode: Option<Mode>,
}

impl<SPI, BUSY, DC, RST> Epd3in7<SPI, BUSY, DC, RST>
where
    SPI: SpiDevice,
    BUSY: Wait + InputPin<Error = DC::Error>,
    DC: OutputPin,
    RST: OutputPin<Error = DC::Error>,
{
    /// Wrap the four signals into a driver.
    ///
    /// Nothing is sent to the panel yet; call [`init_bw`](Self::init_bw) or
    /// [`init_gray4`](Self::init_gray4) next.
    pub const fn new(spi: SPI, busy: BUSY, dc: DC, rst: RST) -> Self {
        Self {
            spi,
            busy,
            dc,
            rst,
            mode: None,
        }
    }

    /// Give the SPI device and the three pins back.
    pub fn release(self) -> (SPI, BUSY, DC, RST) {
        (self.spi, self.busy, self.dc, self.rst)
    }

    /// The mode the panel was last initialised into, if any.
    #[must_use]
    pub const fn mode(&self) -> Option<Mode> {
        self.mode
    }

    /// Whether the panel is currently busy running an update.
    ///
    /// `BUSY` is active high on this panel.
    pub fn is_busy(&mut self) -> Result<bool, Error<SPI::Error, DC::Error>> {
        self.busy.is_high().map_err(Error::Pin)
    }

    // -- low level -----------------------------------------------------------

    /// Send a command byte (`DC` low).
    async fn command(&mut self, command: Command) -> Result<(), Error<SPI::Error, DC::Error>> {
        self.dc.set_low().map_err(Error::Pin)?;
        self.spi
            .write(&[command.opcode()])
            .await
            .map_err(Error::Spi)
    }

    /// Send a data payload (`DC` high) in a single SPI transaction.
    ///
    /// The SPI device chunks internally (and, with DMA, the HAL splits large
    /// slices), so this is always one call — never one transaction per byte.
    async fn data(&mut self, data: &[u8]) -> Result<(), Error<SPI::Error, DC::Error>> {
        self.dc.set_high().map_err(Error::Pin)?;
        self.spi.write(data).await.map_err(Error::Spi)
    }

    /// Send a command followed by its parameters.
    async fn cmd_with_data(
        &mut self,
        command: Command,
        data: &[u8],
    ) -> Result<(), Error<SPI::Error, DC::Error>> {
        self.command(command).await?;
        self.data(data).await
    }

    /// Wait until `BUSY` goes low.
    ///
    /// No timeout: a panel that never releases `BUSY` is a wiring or power
    /// fault, and silently continuing would only produce garbage.
    async fn wait_idle(&mut self) -> Result<(), Error<SPI::Error, DC::Error>> {
        self.busy.wait_for_low().await.map_err(Error::Pin)
    }

    /// Pulse `RST`.
    ///
    /// Timings from Waveshare's Python reference: 200 ms high, 5 ms low,
    /// 200 ms high. The low pulse must be milliseconds — anything shorter
    /// will not wake the controller from deep sleep.
    async fn hardware_reset(
        &mut self,
        delay: &mut impl DelayNs,
    ) -> Result<(), Error<SPI::Error, DC::Error>> {
        self.rst.set_high().map_err(Error::Pin)?;
        delay.delay_ms(200).await;
        self.rst.set_low().map_err(Error::Pin)?;
        delay.delay_ms(5).await;
        self.rst.set_high().map_err(Error::Pin)?;
        delay.delay_ms(200).await;
        Ok(())
    }

    /// Load a 105-byte waveform table.
    async fn load_lut(
        &mut self,
        table: &[u8; LUT_LEN],
    ) -> Result<(), Error<SPI::Error, DC::Error>> {
        self.cmd_with_data(Command::WriteLut, table).await
    }

    /// Replay a table of `(command, parameters)` pairs.
    ///
    /// Register writes are driven from tables rather than written out as
    /// straight-line `await`s: a loop yields a single nested future in the
    /// generated coroutine instead of one per command, which keeps these
    /// state machines small.
    async fn send_sequence<'a, I>(
        &mut self,
        sequence: I,
    ) -> Result<(), Error<SPI::Error, DC::Error>>
    where
        I: IntoIterator<Item = &'a (Command, &'a [u8])>,
    {
        for &(command, data) in sequence {
            self.cmd_with_data(command, data).await?;
        }
        Ok(())
    }

    /// Load the waveform, arm the update engine and run it to completion.
    async fn finish_update(
        &mut self,
        table: &[u8; LUT_LEN],
        mode: Mode,
    ) -> Result<(), Error<SPI::Error, DC::Error>> {
        self.load_lut(table).await?;
        if mode == Mode::Gray4 {
            self.send_sequence(GRAY4_UPDATE_CONTROL).await?;
        }
        self.command(Command::MasterActivation).await?;
        self.wait_idle().await
    }

    /// Stream `len` bytes of 0xFF (white) as data.
    async fn write_white(&mut self, len: usize) -> Result<(), Error<SPI::Error, DC::Error>> {
        let mut remaining = len;
        while remaining > 0 {
            let n = remaining.min(WHITE_PAGE.len());
            self.data(&WHITE_PAGE[..n]).await?;
            remaining -= n;
        }
        Ok(())
    }

    // -- initialisation ------------------------------------------------------

    /// Reset the panel and initialise it for 1bpp black & white use.
    pub async fn init_bw(
        &mut self,
        delay: &mut impl DelayNs,
    ) -> Result<(), Error<SPI::Error, DC::Error>> {
        self.init(Mode::Bw, delay).await
    }

    /// Reset the panel and initialise it for 4-level grayscale use.
    pub async fn init_gray4(
        &mut self,
        delay: &mut impl DelayNs,
    ) -> Result<(), Error<SPI::Error, DC::Error>> {
        self.init(Mode::Gray4, delay).await
    }

    /// Re-run the init sequence for the mode the panel is already in.
    ///
    /// This is what you call after [`sleep`](Self::sleep): leaving deep sleep
    /// requires a hardware reset, which wipes every register, so the full init
    /// has to run again.
    ///
    /// Returns [`Error::NotInitialised`] if the panel was never initialised.
    pub async fn wake(
        &mut self,
        delay: &mut impl DelayNs,
    ) -> Result<(), Error<SPI::Error, DC::Error>> {
        let mode = self.mode.ok_or(Error::NotInitialised)?;
        self.init(mode, delay).await
    }

    /// Hardware reset plus the mode-specific register setup.
    #[allow(
        clippy::large_stack_frames,
        reason = "the figure is the size of the async state machine, not a \
        stack frame; the SPI transaction futures dominate it. It crosses the \
        threshold only with 64-bit pointers."
    )]
    async fn init(
        &mut self,
        mode: Mode,
        delay: &mut impl DelayNs,
    ) -> Result<(), Error<SPI::Error, DC::Error>> {
        self.mode = None;
        self.hardware_reset(delay).await?;

        self.command(Command::SwReset).await?;
        delay.delay_ms(300).await;

        // Auto-fill both RAM planes so we never latch whatever noise was left
        // there at power-on. Each one takes a while, hence the busy waits.
        for &(command, data) in AUTO_WRITE_RAM {
            self.cmd_with_data(command, data).await?;
            self.wait_idle().await?;
        }

        // The display-option register is the one and only difference between
        // the two modes.
        let display_option: [(Command, &[u8]); 1] = [(
            Command::DisplayOption,
            match mode {
                Mode::Bw => &DISPLAY_OPTION_BW,
                Mode::Gray4 => &DISPLAY_OPTION_GRAY4,
            },
        )];

        self.send_sequence(
            INIT_SEQUENCE
                .iter()
                .chain(display_option.iter())
                .chain(INIT_TAIL),
        )
        .await?;

        self.mode = Some(mode);
        Ok(())
    }

    /// Put the panel into deep sleep.
    ///
    /// The controller then ignores everything on the bus — including further
    /// commands — until [`wake`](Self::wake) drives a proper hardware reset.
    ///
    /// Wait at least 2 s after this before cutting power, so the panel can
    /// finish discharging; pulling the rail early can leave a permanent
    /// shadow on the display.
    pub async fn sleep(&mut self) -> Result<(), Error<SPI::Error, DC::Error>> {
        self.cmd_with_data(Command::DeepSleepMode, &[0x03]).await
    }

    // -- drawing -------------------------------------------------------------

    /// Blank the whole panel to white using the current mode's waveform.
    ///
    /// Streams white into the RAM plane(s) from flash rather than allocating a
    /// scratch frame.
    ///
    /// Both RAM banks are filled in B/W mode too: the controller diffs the new
    /// image against the previous one, so leaving `0x26` holding stale content
    /// would make the next refresh compute the wrong delta. See
    /// [`display_partial`](Self::display_partial) for the full story.
    pub async fn clear(&mut self) -> Result<(), Error<SPI::Error, DC::Error>> {
        let mode = self.mode.ok_or(Error::NotInitialised)?;

        // Both banks in both modes: bit planes in 4-gray, previous/current
        // copies of the same image in B/W.
        let planes: &[Command] = match mode {
            Mode::Bw => &BW_BANKS,
            Mode::Gray4 => &[Command::WriteRamBw, Command::WriteRamRed],
        };
        let prologue: &[(Command, &[u8])] = match mode {
            Mode::Bw => FULL_WINDOW,
            Mode::Gray4 => FULL_WINDOW_GRAY4,
        };

        self.send_sequence(prologue).await?;

        for &plane in planes {
            self.send_sequence(RAM_ORIGIN).await?;
            self.command(plane).await?;
            self.write_white(BW_BUFFER_LEN).await?;
        }

        self.finish_update(mode.full_lut(), mode).await
    }

    /// Push a full 1bpp frame and refresh.
    ///
    /// `buf` must be exactly [`BW_BUFFER_LEN`] bytes in native portrait
    /// layout: 35 bytes per row, 480 rows, MSB-first, **1 = white**. Use
    /// [`BwFrame`] to produce it.
    ///
    /// Requires [`Mode::Bw`]. See [`RefreshMode`] for the quality/speed
    /// tradeoff.
    ///
    /// The frame is written to **both** RAM banks before the refresh and again
    /// to both afterwards. The controller diffs the new image against the
    /// previous one and swaps the banks' roles after every update, so leaving
    /// either bank out of sync corrupts the *next* refresh — see
    /// [`display_partial`](Self::display_partial).
    pub async fn display_bw(
        &mut self,
        buf: &[u8],
        mode: RefreshMode,
    ) -> Result<(), Error<SPI::Error, DC::Error>> {
        if self.mode != Some(Mode::Bw) {
            return Err(Error::WrongMode);
        }
        if buf.len() != BW_BUFFER_LEN {
            return Err(Error::BufferLength {
                expected: BW_BUFFER_LEN,
                actual: buf.len(),
            });
        }

        self.write_bw_banks(buf).await?;
        self.finish_update(mode.lut(), Mode::Bw).await?;
        // Re-sync so the bank the next update diffs against holds what is
        // actually on the glass.
        self.write_bw_banks(buf).await
    }

    /// Write a full 1bpp frame into both B/W RAM banks.
    ///
    /// Re-sends the full-screen window each time: a previous partial refresh
    /// may have narrowed it.
    async fn write_bw_banks(&mut self, buf: &[u8]) -> Result<(), Error<SPI::Error, DC::Error>> {
        for &bank in &BW_BANKS {
            self.send_sequence(FULL_WINDOW.iter().chain(RAM_ORIGIN))
                .await?;
            self.cmd_with_data(bank, buf).await?;
        }
        Ok(())
    }

    /// Push a full 2bpp frame and refresh.
    ///
    /// `buf` must be exactly [`GRAY4_BUFFER_LEN`] bytes in native portrait
    /// layout: 70 bytes per row, 480 rows, four pixels per byte MSB-first,
    /// with luma 3 = white, 2 = light gray, 1 = dark gray, 0 = black. Use
    /// [`Gray4Frame`] to produce it.
    ///
    /// Requires [`Mode::Gray4`]. Always a full flashing refresh — 4-gray has
    /// no fast waveform.
    pub async fn display_gray4(&mut self, buf: &[u8]) -> Result<(), Error<SPI::Error, DC::Error>> {
        if self.mode != Some(Mode::Gray4) {
            return Err(Error::WrongMode);
        }
        if buf.len() != GRAY4_BUFFER_LEN {
            return Err(Error::BufferLength {
                expected: GRAY4_BUFFER_LEN,
                actual: buf.len(),
            });
        }

        self.send_sequence(FULL_WINDOW_GRAY4).await?;

        for (command, plane) in [
            (Command::WriteRamBw, Plane::A),
            (Command::WriteRamRed, Plane::B),
        ] {
            self.send_sequence(RAM_ORIGIN).await?;
            self.command(command).await?;
            self.write_plane(buf, plane).await?;
        }

        self.finish_update(&LUT_4GRAY_GC, Mode::Gray4).await
    }

    /// Convert a 2bpp image to one 1bpp controller plane and stream it out.
    ///
    /// Conversion runs through a small stack buffer so the plane leaves in a
    /// handful of big writes and no 16.8 KiB scratch allocation is needed.
    #[allow(
        clippy::large_stack_frames,
        reason = "the figure is the size of the async state machine, which \
        holds the 280-byte conversion buffer across the SPI awaits; the \
        caller's future owns it, not the stack. It crosses the threshold only \
        with 64-bit pointers."
    )]
    async fn write_plane(
        &mut self,
        buf: &[u8],
        plane: Plane,
    ) -> Result<(), Error<SPI::Error, DC::Error>> {
        let mut out = [0_u8; PLANE_CHUNK];

        for source in buf.chunks(PLANE_CHUNK * 2) {
            let n = source.len() / 2;
            for (byte, pair) in out[..n].iter_mut().zip(source.as_chunks::<2>().0) {
                *byte = (plane_nibble(pair[0], plane) << 4) | plane_nibble(pair[1], plane);
            }
            self.data(&out[..n]).await?;
        }

        Ok(())
    }

    /// Refresh a rectangular region without redrawing the whole screen.
    ///
    /// Coordinates are in **native portrait** pixels (280x480), not the
    /// rotated drawing space — [`PartialFrame`] does that conversion for you,
    /// and [`display_partial_frame`](Self::display_partial_frame) is the
    /// ergonomic entry point.
    ///
    /// Constraints, all checked:
    ///
    /// - `x % 8 == 0` and `w % 8 == 0` (RAM X addressing is byte-granular)
    /// - `x + w <= 280`, `y + h <= 480`
    /// - `buf.len() == (w / 8) * h`, window-local, 1bpp, 1 = white
    ///
    /// Requires [`Mode::Bw`]. `mode` should normally be
    /// [`RefreshMode::Turbo`] (A2) or [`RefreshMode::Fast`] (DU); after
    /// roughly five partial updates, do a full-screen
    /// [`display_bw`](Self::display_bw) with [`RefreshMode::Full`] to clear
    /// the accumulated ghosting.
    ///
    /// # RAM ping-pong
    ///
    /// Display mode 2 — what update control `0xCF` selects, and what the B/W
    /// display-option byte `0x4F` explicitly enables — does not drive absolute
    /// pixel values. It *diffs* the new-image bank (`0x24`) against the
    /// old-image bank (`0x26`) and drives only the pixels that differ, then
    /// swaps the two banks' roles. Writing the window once, to `0x24`, is
    /// therefore only correct every other update: on the next one the bank
    /// being diffed still holds the frame before last, and the freshly drawn
    /// pixels get driven back to white.
    ///
    /// So the window is written to `0x24`, refreshed, and then written *again*
    /// to both `0x26` and `0x24`. That leaves both banks holding what is on
    /// the glass, whichever one the controller picks as "old" next time. This
    /// mirrors GxEPD2's `writeImagePart` / `refresh` / `writeImagePartAgain`
    /// sequence for this panel.
    #[allow(
        clippy::large_stack_frames,
        reason = "the figure is the size of the async state machine, not a \
        stack frame; the SPI transaction futures dominate it. It crosses the \
        threshold only with 64-bit pointers."
    )]
    pub async fn display_partial(
        &mut self,
        buf: &[u8],
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        mode: RefreshMode,
    ) -> Result<(), Error<SPI::Error, DC::Error>> {
        if self.mode != Some(Mode::Bw) {
            return Err(Error::WrongMode);
        }

        debug_assert!(
            x.is_multiple_of(8) && w.is_multiple_of(8),
            "partial window must be byte-aligned"
        );
        debug_assert!(
            x + w <= WIDTH && y + h <= HEIGHT,
            "partial window out of bounds"
        );

        if w == 0 || h == 0 {
            return Err(Error::Window(WindowError::Empty));
        }
        if !x.is_multiple_of(8) || !w.is_multiple_of(8) {
            return Err(Error::Window(WindowError::Misaligned));
        }
        if x + w > WIDTH || y + h > HEIGHT {
            return Err(Error::Window(WindowError::OutOfBounds));
        }

        let expected = usize::from(w / 8) * usize::from(h);
        if buf.len() != expected {
            return Err(Error::BufferLength {
                expected,
                actual: buf.len(),
            });
        }

        let x_end = x + w - 1;
        let y_end = y + h - 1;

        let x_range = [
            (x & 0xFF) as u8,
            ((x >> 8) & 0x03) as u8,
            (x_end & 0xFF) as u8,
            ((x_end >> 8) & 0x03) as u8,
        ];
        let y_range = [
            (y & 0xFF) as u8,
            ((y >> 8) & 0x03) as u8,
            (y_end & 0xFF) as u8,
            ((y_end >> 8) & 0x03) as u8,
        ];
        // The X counter takes a single byte here: the vendor driver relies on
        // the window's high bits already being latched by 0x44.
        let x_counter = [(x & 0xFF) as u8];
        let y_counter = [(y & 0xFF) as u8, ((y >> 8) & 0xFF) as u8];

        let window: [(Command, &[u8]); 4] = [
            (Command::SetRamXRange, &x_range),
            (Command::SetRamYRange, &y_range),
            (Command::SetRamXCounter, &x_counter),
            (Command::SetRamYCounter, &y_counter),
        ];
        self.send_sequence(&window).await?;
        self.cmd_with_data(Command::WriteRamBw, buf).await?;

        self.finish_update(mode.lut(), Mode::Bw).await?;

        // Re-sync both banks with what the refresh just put on the glass; see
        // the "RAM ping-pong" note above. The window has to be re-sent before
        // each write because the address counters have run past it.
        for &bank in &BW_BANKS {
            self.send_sequence(&window).await?;
            self.cmd_with_data(bank, buf).await?;
        }

        Ok(())
    }

    /// Refresh the region described by a [`PartialFrame`].
    ///
    /// See [`display_partial`](Self::display_partial) for the refresh-hygiene
    /// rules.
    pub async fn display_partial_frame(
        &mut self,
        frame: &PartialFrame,
        mode: RefreshMode,
    ) -> Result<(), Error<SPI::Error, DC::Error>> {
        self.display_partial(
            frame.buffer(),
            frame.x(),
            frame.y(),
            frame.width(),
            frame.height(),
            mode,
        )
        .await
    }
}

/// Extract one plane's four bits from a byte holding four 2bpp pixels.
///
/// The two controller planes are simply the two bits of the luma value: plane
/// A (`0x24`) gets bit 0, plane B (`0x26`) gets bit 1. That reproduces
/// Waveshare's table exactly — white (3) sets both, black (0) sets neither,
/// light gray (2) sets only B, dark gray (1) sets only A.
///
/// Pixels stay in MSB-first order, so the leftmost pixel ends up in bit 3 of
/// the returned nibble.
#[inline]
const fn plane_nibble(byte: u8, plane: Plane) -> u8 {
    let shift = plane.shift();
    let mut out = 0_u8;
    let mut k = 0;
    while k < 4 {
        let luma = (byte >> (6 - 2 * k)) & 0b11;
        out = (out << 1) | ((luma >> shift) & 1);
        k += 1;
    }
    out
}
