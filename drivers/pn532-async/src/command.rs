//! PN532 command codes and the payload types that travel with them.
//!
//! Everything here is pure data: opcodes, the small enums that name magic
//! parameter bytes, and the structs the driver parses responses into. Nothing
//! in this module touches the bus.
//!
//! Section numbers in the doc comments refer to NXP's **UM0701-02**, the PN532
//! user manual ("PN532/C1 — Near Field Communication (NFC) controller").

/// Longest NFCID1 an ISO/IEC 14443 Type A card can present: single (4), double
/// (7) or triple (10) size.
pub const MAX_UID_LEN: usize = 10;

/// A PN532 host-controller command code.
///
/// These are the `PD0` byte of a host-to-controller information frame — the
/// byte that follows the `0xD4` TFI. The controller answers with the same code
/// plus one, which is what [`Command::response_code`] returns and what the
/// driver validates every response against.
///
/// Only the commands this driver has a use for are listed; the manual defines
/// many more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum Command {
    /// Self-test / line-test suite (UM0701-02 §7.2.1).
    Diagnose = 0x00,
    /// Report the IC type and firmware revision (UM0701-02 §7.2.2).
    GetFirmwareVersion = 0x02,
    /// Report the last error, the RF field state and the state of each
    /// initiator-mode target (UM0701-02 §7.2.3).
    GetGeneralStatus = 0x04,
    /// Read one or more internal registers (UM0701-02 §7.2.4).
    ReadRegister = 0x06,
    /// Write one or more internal registers (UM0701-02 §7.2.5).
    WriteRegister = 0x08,
    /// Select the Security Access Module mode and the host timeout, and pick
    /// between IRQ-driven and polled readiness (UM0701-02 §7.2.10).
    SamConfiguration = 0x14,
    /// Enter power-down; the parameter is the mask of events allowed to wake
    /// the chip back up (UM0701-02 §7.2.11).
    PowerDown = 0x16,
    /// Tune an analog or protocol setting selected by a `CfgItem` byte —
    /// RF field on/off, retry counts, timings (UM0701-02 §7.3.1).
    RfConfiguration = 0x32,
    /// Exchange application data with a target that has already been
    /// activated, with the chip handling the framing (UM0701-02 §7.3.8).
    InDataExchange = 0x40,
    /// Send raw bytes to the target without any protocol handling
    /// (UM0701-02 §7.3.9).
    InCommunicateThru = 0x42,
    /// Detect and activate up to two passive targets (UM0701-02 §7.3.5).
    InListPassiveTarget = 0x4A,
    /// Select one of the activated targets (UM0701-02 §7.3.12).
    InSelect = 0x54,
    /// Release an activated target and stop tracking it (UM0701-02 §7.3.11).
    InRelease = 0x52,
}

impl Command {
    /// The raw command byte, as it goes on the wire after the TFI.
    #[must_use]
    pub const fn opcode(self) -> u8 {
        self as u8
    }

    /// The code the PN532 echoes back in its response frame.
    ///
    /// Every response repeats the request's command code incremented by one;
    /// the driver treats a mismatch as a desynchronised bus rather than
    /// silently parsing the wrong payload.
    #[must_use]
    pub const fn response_code(self) -> u8 {
        (self as u8).wrapping_add(1)
    }
}

/// Security Access Module mode, the first parameter of
/// [`Command::SamConfiguration`] (UM0701-02 §7.2.10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum SamMode {
    /// No SAM in the loop: the PN532 acts as a plain reader. This is what a
    /// bare module without a secure element wants.
    #[default]
    Normal = 0x01,
    /// The SAM is exposed to the outside world as a contactless card.
    VirtualCard = 0x02,
    /// The host talks to the SAM over the contact interface only.
    WiredCard = 0x03,
    /// Both the host and the RF interface can reach the SAM.
    DualCard = 0x04,
}

impl SamMode {
    /// The raw mode byte.
    #[must_use]
    pub const fn code(self) -> u8 {
        self as u8
    }
}

/// Baud rate and modulation of the targets to look for, the `BrTy` parameter
/// of [`Command::InListPassiveTarget`] (UM0701-02 §7.3.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum CardType {
    /// 106 kbps ISO/IEC 14443 Type A — MIFARE, NTAG, most phone card
    /// emulations. The only one this driver parses a target out of.
    #[default]
    IsoTypeA = 0x00,
    /// 212 kbps FeliCa. Needs a 5-byte payload of polling parameters.
    Felica212 = 0x01,
    /// 424 kbps FeliCa. Same extra payload as [`Self::Felica212`].
    Felica424 = 0x02,
    /// 106 kbps ISO/IEC 14443 Type B. Needs an AFI byte.
    IsoTypeB = 0x03,
    /// 106 kbps Innovision Jewel / Topaz.
    Jewel = 0x04,
}

impl CardType {
    /// The raw `BrTy` byte.
    #[must_use]
    pub const fn code(self) -> u8 {
        self as u8
    }
}

/// Events that are allowed to bring the chip back out of
/// [`Command::PowerDown`] (UM0701-02 §7.2.11).
///
/// This is a bit mask, so the constants combine with [`union`](Self::union):
///
/// ```ignore
/// let sources = WakeUpSources::SPI.union(WakeUpSources::RF);
/// nfc.power_down(sources).await?;
/// ```
///
/// Bit 2 (`0x04`) is reserved by NXP and is not exposed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct WakeUpSources(u8);

impl WakeUpSources {
    /// A level change on the `P32/INT0` pin.
    pub const INT0: Self = Self(0x01);
    /// A level change on the `P34/INT1` pin.
    pub const INT1: Self = Self(0x02);
    /// An external RF field appearing.
    pub const RF: Self = Self(0x08);
    /// Activity on the high-speed UART interface.
    pub const HSU: Self = Self(0x10);
    /// Activity on the SPI interface — i.e. the host asserting `NSS`. This is
    /// the one to keep set when the module is wired the way this project
    /// wires it, otherwise nothing short of a power cycle brings it back.
    pub const SPI: Self = Self(0x20);
    /// Activity on the I2C interface.
    pub const I2C: Self = Self(0x40);

    /// The raw mask byte.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Both sets of sources.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// What [`Command::GetFirmwareVersion`] reports (UM0701-02 §7.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct FirmwareVersion {
    /// IC identifier. `0x32` for the PN532; anything else means the module on
    /// the bus is not what this driver expects.
    pub ic: u8,
    /// Firmware major version.
    pub version: u8,
    /// Firmware minor revision.
    pub revision: u8,
    /// Bit field of the protocols the firmware supports: bit 0 ISO/IEC 14443
    /// Type A, bit 1 Type B, bit 2 ISO 18092.
    pub support: u8,
}

impl FirmwareVersion {
    /// The IC identifier a genuine PN532 reports.
    pub const PN532_IC: u8 = 0x32;

    /// Whether the [`ic`](Self::ic) byte says this really is a PN532.
    ///
    /// A useful smoke test for wiring: a bus with the wrong bit order or a
    /// floating MISO will not produce `0x32` here by accident.
    #[must_use]
    pub const fn is_pn532(self) -> bool {
        self.ic == Self::PN532_IC
    }

    /// Whether the firmware advertises ISO/IEC 14443 Type A support, which is
    /// what [`detect_card`](crate::Pn532::detect_card) relies on.
    #[must_use]
    pub const fn supports_iso14443a(self) -> bool {
        self.support & 0x01 != 0
    }
}

/// Baud rate to poll for with [`Pn532::detect_felica`](crate::Pn532::detect_felica).
///
/// This is a narrowed [`CardType`]: the only two variants that mean FeliCa,
/// kept as their own type so [`detect_felica`](crate::Pn532::detect_felica)
/// cannot be handed [`CardType::IsoTypeA`] by mistake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum FelicaBaud {
    /// 212 kbps — the speed most transit and e-money cards poll at first.
    #[default]
    Kbps212,
    /// 424 kbps.
    Kbps424,
}

impl FelicaBaud {
    /// The `BrTy` byte [`Command::InListPassiveTarget`] expects, matching
    /// [`CardType::Felica212`] / [`CardType::Felica424`].
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Kbps212 => CardType::Felica212 as u8,
            Self::Kbps424 => CardType::Felica424 as u8,
        }
    }
}

/// One target activated by [`Command::InListPassiveTarget`] at a FeliCa baud
/// rate.
///
/// The fields are the FeliCa `POL_RES` fields, in the order the PN532 reports
/// them (UM0701-02 §7.3.5, "212/424 kbps (FeliCa)" response layout).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct FelicaTarget {
    /// Logical target number assigned by the chip, `1` for the first target.
    /// Pass this to [`data_exchange`](crate::Pn532::data_exchange) and
    /// [`release_target`](crate::Pn532::release_target).
    pub tg: u8,
    /// The card's Manufacture ID (IDm), 8 bytes.
    pub idm: [u8; 8],
    /// The card's Manufacture Parameter (PMm), 8 bytes.
    pub pmm: [u8; 8],
    /// The system code echoed back in the poll response, if the card included
    /// the optional request-data field. `None` for cards that answer without
    /// it, which is common.
    pub system_code: Option<u16>,
}

/// One target activated by [`Command::InListPassiveTarget`] at 106 kbps
/// ISO/IEC 14443 Type B.
///
/// The fields are the `ATQB` fields, in the order the PN532 reports them
/// (UM0701-02 §7.3.5, "106 kbps type B" response layout).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct TypeBTarget {
    /// Logical target number assigned by the chip, `1` for the first target.
    /// Pass this to [`data_exchange`](crate::Pn532::data_exchange) and
    /// [`release_target`](crate::Pn532::release_target).
    pub tg: u8,
    /// Pseudo-Unique PICC Identifier: not a stable UID, the card is free to
    /// change it on every poll.
    pub pupi: [u8; 4],
    /// Application Data: issuer/application-specific, opaque at this layer.
    pub application_data: [u8; 4],
    /// Protocol Info: bit rate capability, max frame size, and the
    /// ISO/IEC 14443-4 compliance bit checked by
    /// [`nfc_cards`](https://crates.io/crates/nfc-cards)'s
    /// `type_b::is_iso14443_4`.
    pub protocol_info: [u8; 3],
}

/// A card's NFCID1, stored inline.
///
/// UIDs are 4, 7 or 10 bytes ("single", "double" and "triple" size), so the
/// type carries a [`MAX_UID_LEN`] array plus a length rather than allocating.
/// It formats as lower-case hex under `defmt`, significant bytes only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Uid {
    bytes: [u8; MAX_UID_LEN],
    len: u8,
}

impl Uid {
    /// Copy a UID out of a response payload.
    ///
    /// Returns `None` if `bytes` is empty or longer than [`MAX_UID_LEN`],
    /// which would mean the frame did not come from a card.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.is_empty() || bytes.len() > MAX_UID_LEN {
            return None;
        }
        let mut uid = Self {
            bytes: [0; MAX_UID_LEN],
            // `bytes.len()` is at most `MAX_UID_LEN`, so this cannot truncate.
            len: bytes.len() as u8,
        };
        uid.bytes[..bytes.len()].copy_from_slice(bytes);
        Some(uid)
    }

    /// The significant bytes, most significant first — the order the card
    /// puts them on the air.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len)]
    }

    /// How many bytes the UID has: 4, 7 or 10.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len as usize
    }

    /// Always `false`; [`from_bytes`](Self::from_bytes) rejects empty UIDs.
    ///
    /// Present only so the type reads naturally alongside [`len`](Self::len).
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

#[cfg(feature = "defmt")]
impl defmt::Format for Uid {
    fn format(&self, fmt: defmt::Formatter<'_>) {
        defmt::write!(fmt, "{=[u8]:02x}", self.as_bytes());
    }
}

/// One target activated by [`Command::InListPassiveTarget`].
///
/// The fields are the ISO/IEC 14443-3 anticollision results, in the order the
/// PN532 reports them (UM0701-02 §7.3.5, "Type A" response layout).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Target {
    /// Logical target number assigned by the chip, `1` for the first target.
    /// Pass this to [`data_exchange`](crate::Pn532::data_exchange) and
    /// [`release_target`](crate::Pn532::release_target).
    pub tg: u8,
    /// `SENS_RES`, the ATQA, as the two bytes arrive from the chip. `0x0004`
    /// is a classic 1 K MIFARE, `0x0044` an NTAG.
    pub atqa: u16,
    /// `SEL_RES`, the SAK. Bit 5 set means the card speaks ISO/IEC 14443-4.
    pub sak: u8,
    /// The card's NFCID1.
    pub uid: Uid,
}
