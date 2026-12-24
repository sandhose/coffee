//! Facts about this boot: its number and why the chip reset.

use esp_hal::rtc_cntl::{SocResetReason, reset_reason};
use esp_hal::system::Cpu;

use crate::retained::RETAINED;

/// This boot's number, for the `boot_id` field of the history's records.
pub fn boot_count() -> u32 {
    RETAINED.boot_count()
}

/// Counts this boot and returns its number. Call exactly once, early in
/// `main()`.
///
/// The count restarts from 1 after a power loss.
pub fn record_boot() -> u32 {
    RETAINED.count_boot()
}

/// Label for `jura_reset_info{reason=..}`. `SocResetReason`'s variants are
/// chip-specific (this match covers exactly the esp32c6 set); a label rather
/// than `{:?}` because Prometheus label values want `snake_case`, not
/// `PascalCase`.
///
/// This is why [`Diagnostics::reset_reason`] is a plain string: the type is an
/// esp-hal one, so the mapping cannot live in the core crate.
///
/// [`Diagnostics::reset_reason`]: coffee_core::render::Diagnostics::reset_reason
pub(crate) fn reset_reason_label(reason: SocResetReason) -> &'static str {
    use SocResetReason::*;
    match reason {
        ChipPowerOn => "chip_power_on",
        CoreSw => "core_sw",
        CoreDeepSleep => "core_deep_sleep",
        CoreSDIO => "core_sdio",
        CoreMwdt0 => "core_mwdt0",
        CoreMwdt1 => "core_mwdt1",
        CoreRtcWdt => "core_rtc_wdt",
        Cpu0Mwdt0 => "cpu0_mwdt0",
        Cpu0Sw => "cpu0_sw",
        Cpu0RtcWdt => "cpu0_rtc_wdt",
        SysBrownOut => "sys_brown_out",
        SysRtcWdt => "sys_rtc_wdt",
        Cpu0Mwdt1 => "cpu0_mwdt1",
        SysSuperWdt => "sys_super_wdt",
        CoreEfuseCrc => "core_efuse_crc",
        CoreUsbUart => "core_usb_uart",
        CoreUsbJtag => "core_usb_jtag",
        Cpu0JtagCpu => "cpu0_jtag_cpu",
    }
}

/// Why the board came up, as the raw code the record format's `0x05` section
/// carries — or `None` if the chip reported a reason this esp-hal build does not
/// name.
///
/// The discriminants of [`SocResetReason`] *are* the numbering, and they are the
/// chip's own (`ChipPowerOn` = 0x01, `CoreMwdt0` = 0x07, `CoreUsbUart` = 0x15,
/// …, all inside a `u8`), which is what makes them worth storing rather than the
/// label next door: a record written today stays readable by a decoder built
/// against a different esp-hal, and it compares directly with anything else
/// that quotes ESP-IDF's `RESET_REASON`.
pub fn reset_reason_code() -> Option<u8> {
    reset_reason(Cpu::ProCpu).map(|reason| reason as u8)
}
