//! SSD1677 command opcodes used by the Waveshare 3.7" panel.

/// A SSD1677 command opcode.
///
/// Only the subset actually used by this driver is listed. The numeric values
/// are the raw opcodes shifted out on the SPI bus while `DC` is low.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum Command {
    /// Driver output control: number of gate lines and scan order.
    DriverOutputControl = 0x01,
    /// Gate driving voltage.
    GateDrivingVoltage = 0x03,
    /// Source driving voltage (VSH1 / VSH2 / VSL).
    SourceDrivingVoltage = 0x04,
    /// Booster soft start control.
    BoosterSoftStart = 0x0C,
    /// Deep sleep mode. Only a hardware reset gets the panel out of it.
    DeepSleepMode = 0x10,
    /// Data entry mode (RAM address increment direction).
    DataEntryMode = 0x11,
    /// Software reset.
    SwReset = 0x12,
    /// Temperature sensor control (internal vs. external sensor).
    TemperatureSensorControl = 0x18,
    /// Master activation: run the update sequence currently configured.
    MasterActivation = 0x20,
    /// Display update control 2: which stages the next update runs.
    DisplayUpdateControl2 = 0x22,
    /// Write to the B/W RAM plane. In 4-gray mode this is plane A.
    WriteRamBw = 0x24,
    /// Write to the "red" RAM plane. In 4-gray mode this is plane B.
    WriteRamRed = 0x26,
    /// Write VCOM register.
    WriteVcom = 0x2C,
    /// Write the 105-byte waveform look-up table.
    WriteLut = 0x32,
    /// Display option register; selects 1-gray vs. 4-gray behaviour.
    DisplayOption = 0x37,
    /// Border waveform control.
    BorderWaveformControl = 0x3C,
    /// Set RAM X start/end address (in bytes, 8 pixels per unit).
    SetRamXRange = 0x44,
    /// Set RAM Y start/end address (in gate lines).
    SetRamYRange = 0x45,
    /// Auto write the "red" RAM with a regular pattern.
    AutoWriteRedRam = 0x46,
    /// Auto write the B/W RAM with a regular pattern.
    AutoWriteBwRam = 0x47,
    /// Undocumented in the public SSD1677 datasheet; Waveshare's reference code
    /// sends `0x49 0x00` before streaming the two 4-gray RAM planes.
    Gray4RamSelect = 0x49,
    /// Set the RAM X address counter.
    SetRamXCounter = 0x4E,
    /// Set the RAM Y address counter.
    SetRamYCounter = 0x4F,
}

impl Command {
    /// The raw opcode byte.
    #[must_use]
    pub const fn opcode(self) -> u8 {
        self as u8
    }
}
