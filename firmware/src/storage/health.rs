//! Whether the on-flash history is usable, and the consecutive-error streak
//! that decides it.

use core::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use defmt::error;

use super::MAX_CONSECUTIVE_ERRORS;

/// Current [`Health`] as its discriminant. Starts at [`Health::Disabled`]:
/// before [`init`] has run there is provably no usable ring.
///
/// [`init`]: super::init
pub(super) static HEALTH: AtomicU8 = AtomicU8::new(Health::Disabled as u8);

/// Flash errors since the last success, against [`MAX_CONSECUTIVE_ERRORS`].
pub(super) static CONSECUTIVE_ERRORS: AtomicU32 = AtomicU32::new(0);

/// Whether the on-flash history is usable, exported as `jura_history_health`.
///
/// Every failure mode in docs/archive/STATS.md's "Failure model" is otherwise silent, and
/// none of them may take `/metrics` or BLE down with them: a bad ring means
/// history stops writing, nothing more. The discriminants are the gauge
/// values, so they are spelled out and must not be renumbered.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
#[repr(u8)]
pub enum Health {
    /// No usable ring, and none was ever handed out — [`init`] has not run
    /// yet, or it found no `stats` partition / one that disagrees with
    /// [`STATS_OFFSET`] and [`STATS_SIZE`] / a flash too small to contain it.
    /// Nothing has been or will be written anywhere.
    ///
    /// [`init`]: super::init
    /// [`STATS_OFFSET`]: super::STATS_OFFSET
    /// [`STATS_SIZE`]: super::STATS_SIZE
    Disabled = 0,
    /// Rings open and usable.
    Ok = 1,
    /// Was [`Health::Ok`], then [`MAX_CONSECUTIVE_ERRORS`] flash operations
    /// failed in a row. Distinct from [`Health::Disabled`] on purpose: the
    /// layout was sound at boot and something went wrong *later*, which is a
    /// different bug and a different alert.
    Faulted = 2,
}

impl Health {
    /// Inverse of the `as u8` cast, for reading [`HEALTH`] back.
    fn from_repr(raw: u8) -> Self {
        match raw {
            1 => Self::Ok,
            2 => Self::Faulted,
            // Includes anything unexpected: "assume no usable storage" is the
            // safe direction to round towards.
            _ => Self::Disabled,
        }
    }

    /// A value slot's worth of words, for the display's status screen — the
    /// same trade [`Slot::label`] and [`crate::ota::State::label`] make.
    ///
    /// [`Slot::label`]: super::Slot::label
    pub const fn label(self) -> &'static str {
        match self {
            // No `stats` partition, or one that disagrees with the layout:
            // history is off, which is a build/flash fact rather than a fault.
            Self::Disabled => "off",
            Self::Ok => "ok",
            // Was fine at boot and broke later — a different bug and a
            // different alert from `off`.
            Self::Faulted => "faulted",
        }
    }
}

/// Whether the on-flash history is usable; see [`Health`].
pub fn health() -> Health {
    Health::from_repr(HEALTH.load(Ordering::Relaxed))
}

/// Records a successful flash operation, clearing the consecutive-error
/// streak.
pub fn note_flash_success() {
    CONSECUTIVE_ERRORS.store(0, Ordering::Relaxed);
}

/// Records a failed flash operation; trips [`health`] to [`Health::Faulted`]
/// once [`MAX_CONSECUTIVE_ERRORS`] have failed in a row.
///
/// Deliberately one-way: nothing here promotes `Faulted` back to `Ok`. A ring
/// that started failing has an explanation somewhere (wrong layout, worn
/// sector, a header that says 4 MB) and retrying it forever would keep paying
/// interrupt-off windows for nothing. A reboot re-runs [`init`], which is the
/// right place to decide the storage works again.
///
/// [`init`]: super::init
pub fn note_flash_error() {
    let errors = CONSECUTIVE_ERRORS.fetch_add(1, Ordering::Relaxed) + 1;
    if errors < MAX_CONSECUTIVE_ERRORS {
        return;
    }
    // Only `Ok` trips, and only once: `Disabled` means the rings were never
    // handed out, which is a stronger statement than `Faulted` and must not be
    // overwritten by a stray error report.
    if HEALTH
        .compare_exchange(
            Health::Ok as u8,
            Health::Faulted as u8,
            Ordering::Relaxed,
            Ordering::Relaxed,
        )
        .is_ok()
    {
        error!(
            "storage: {=u32} consecutive flash errors, history disabled until the next boot",
            errors
        );
    }
}

/// Marks the history as never having been usable this boot.
pub(super) fn disable() {
    HEALTH.store(Health::Disabled as u8, Ordering::Relaxed);
}
