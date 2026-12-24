//! The RTC memory that keeps the boot counter and the clock anchor across a
//! reset. [`coffee_core::retained`] has the layout and the validity rules.

use core::ops::Deref;

use coffee_core::retained::Retained;

/// The one static in `.rtc_fast.persistent`, which esp-hal zeroes at power-up
/// and at no other reset.
///
/// An update reads what the previous image wrote, so its address has to be the
/// same in every build. `build.rs` fails the link if the section moves or gets
/// a second static, whose order the linker would choose.
///
/// `#[used]` keeps LLVM from splitting the struct into one static per field,
/// in an order that varies between builds.
#[used]
#[esp_hal::ram(unstable(rtc_fast, persistent))]
pub static RETAINED: Persistent = Persistent(Retained::new());

/// [`Retained`], as esp-hal wants it for `persistent`.
#[repr(transparent)]
pub struct Persistent(Retained);

// SAFETY: only `AtomicU32` fields, for which every bit pattern is valid.
unsafe impl esp_hal::Persistable for Persistent {}

impl Deref for Persistent {
    type Target = Retained;

    fn deref(&self) -> &Retained {
        &self.0
    }
}
