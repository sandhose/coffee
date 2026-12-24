//! Facts about this boot: the persistent boot counter and why the chip reset.
//!
//! Both are esp-hal specifics (RTC-fast memory, the chip's reset reasons), so
//! none of it is host-testable beyond [`coffee_core::retained::seal`].

use coffee_core::retained::seal;
use esp_hal::rtc_cntl::{SocResetReason, reset_reason};
use esp_hal::system::Cpu;
use portable_atomic::{AtomicU32, Ordering};

/// The persistent boot counter's current value, for the `boot_id` field of the
/// history's records.
pub fn boot_count() -> u32 {
    BOOT_COUNT.load(Ordering::Relaxed)
}

/// How many times this board has come up. Lives in RTC-fast memory with the
/// `persistent` attribute, which — unlike the rest of RAM — is only zeroed on
/// a genuine power-on reset, not on a software or watchdog reset (see
/// `esp_hal::ram`'s docs). `Ordering::Relaxed` throughout: this is a plain
/// counter with a single writer (whoever calls [`record_boot`], exactly once,
/// very early in `main()`), not a synchronization point for anything else.
///
/// `esp_hal::Persistable` (required by `#[esp_hal::ram(unstable(persistent))]`)
/// is implemented for `portable_atomic`'s atomics, not `core::sync::atomic`'s
/// — hence the `portable_atomic` import instead of the usual `core` one.
///
/// Only meaningful when [`BOOT_COUNT_SEAL`] matches it; see [`record_boot`].
#[esp_hal::ram(unstable(rtc_fast, persistent))]
static BOOT_COUNT: AtomicU32 = AtomicU32::new(0);

/// The [`seal`] of [`BOOT_COUNT`]. `persistent` means "not zeroed on a
/// software reset" — it does *not* mean "initialised": on the very first boot
/// after a flash the region holds whatever the previous firmware (or the
/// bootloader) left there.
#[esp_hal::ram(unstable(rtc_fast, persistent))]
static BOOT_COUNT_SEAL: AtomicU32 = AtomicU32::new(0);

/// The boot counter's [`seal`] tag.
const BOOT_TAG: u32 = 0xC0FF_EE33;

/// Increments and returns the persistent boot counter (see [`BOOT_COUNT`]).
/// Call exactly once, early in `main()`.
///
/// Restarts the count from 1 whenever the RTC-RAM contents cannot be trusted
/// (see [`BOOT_COUNT_SEAL`]), losing the count across a reflash.
pub fn record_boot() -> u32 {
    let stored = BOOT_COUNT.load(Ordering::Relaxed);
    let sealed = BOOT_COUNT_SEAL.load(Ordering::Relaxed) == seal(BOOT_TAG, &[stored]);
    let count = if sealed { stored.wrapping_add(1) } else { 1 };
    BOOT_COUNT.store(count, Ordering::Relaxed);
    BOOT_COUNT_SEAL.store(seal(BOOT_TAG, &[count]), Ordering::Relaxed);
    count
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
