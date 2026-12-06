//! The BOOT button, and nothing else.
//!
//! One task owns the button's pin and turns each press into an entry in a
//! queue. It never waits on anything else, so the pin has a waiter on it at
//! every instant, including the two seconds of an uninterruptible panel
//! refresh: re-arming [`Input::wait_for_falling_edge`] only between renders
//! would latch a press landing during one nowhere.
//!
//! Which screen a press selects is [`crate::display`]'s business, and what a
//! hold is worth is [`crate::demo`]'s; this module depends on neither.
//!
//! # Why a channel and not a signal
//!
//! A press is an event, not a level: two presses mean two screen advances, and
//! a [`embassy_sync::signal::Signal`] would collapse them into one. The queue
//! is [`DEPTH`] deep, enough to survive a slow refresh; a full queue means four
//! advances are already pending, and the fifth is dropped.
//!
//! # Holds, and why a hold is a press too
//!
//! A press held for [`HOLD`] also raises [`holds`], which asks for a demo brew
//! ([`crate::demo`]). The press itself is queued on the falling edge, not
//! withheld until release: emitting on release would delay every ordinary
//! press by 50-200 ms.
//!
//! So a hold is a press and then a demo. The screen advance is the feedback
//! that the button was heard, and the brewing screen the demo puts up takes the
//! glass from wherever that advance landed (see [`crate::display`]'s
//! auto-show). The press dismisses nothing, because dismissal is keyed on a
//! brew already on the glass and the demo has not started yet.
//!
//! [`holds`] is a [`Signal`] because two holds while a demo is running still
//! mean one demo.

use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::{Channel, Receiver};
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Timer};
use esp_hal::gpio::Input;

/// How long a press is given to stop bouncing.
///
/// Both edges get one: the falling edge that is the press, and the release
/// afterwards, whose own bounce would otherwise read as a second press. 50 ms
/// is far below the ~200 ms a human needs to press twice on purpose.
const DEBOUNCE: Duration = Duration::from_millis(50);

/// How long BOOT has to stay down for the press to *also* count as a hold.
///
/// 1.5 s: comfortably past the ~200 ms of a deliberate double press and past
/// anything a thumb does by accident, and short enough that somebody told
/// "hold the button" does not let go too early.
const HOLD: Duration = Duration::from_millis(1500);

/// How many presses can be in flight at once. See the module docs.
pub const DEPTH: usize = 4;

/// The press queue.
static PRESSES: Channel<CriticalSectionRawMutex, (), DEPTH> = Channel::new();

/// A cursor into the press queue.
///
/// Every press goes to exactly one receiver, so a second consumer would steal
/// presses from the display task rather than see them too.
pub fn presses() -> Receiver<'static, CriticalSectionRawMutex, (), DEPTH> {
    PRESSES.receiver()
}

/// Raised once per press that lasted [`HOLD`]. See the module docs.
static HOLDS: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// The hold flag, for whoever acts on a held button (today: [`crate::demo`]).
///
/// The flag is taken by the first waiter to be polled, so a second consumer
/// would race the first for it.
pub fn holds() -> &'static Signal<CriticalSectionRawMutex, ()> {
    &HOLDS
}

/// Turns edges on the BOOT button into queued presses, forever.
///
/// Spawn once with the pin [`crate::bsp::boot_button`] configures
/// ([`esp_hal::gpio::Pull::Up`], input only). Needs nothing else and blocks nothing.
#[embassy_executor::task]
pub async fn run(mut button: Input<'static>) {
    loop {
        // Active-low: the falling edge *is* the press.
        button.wait_for_falling_edge().await;
        Timer::after(DEBOUNCE).await;

        // Non-blocking, so the pin is never left without a waiter; see the
        // module docs.
        if PRESSES.try_send(()).is_err() {
            defmt::debug!("button: press dropped, queue full");
        }

        // Wait out the release before listening again: the button bounces on
        // the way up too.
        //
        // A press that outlasts `HOLD` is raised as a hold when the timer wins,
        // not on release, so the demo starts while the button is still down.
        if let Either::Second(()) = select(button.wait_for_high(), Timer::after(HOLD)).await {
            defmt::debug!("button: held");
            HOLDS.signal(());
            button.wait_for_high().await;
        }
        Timer::after(DEBOUNCE).await;
    }
}
