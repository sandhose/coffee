//! The BOOT button, and nothing else.
//!
//! One task owns the button's pin outright and does one thing with it: turn a press into
//! an entry in a queue. It never waits on anything else, so the pin has a
//! waiter on it at every instant — including the two seconds of an
//! uninterruptible panel refresh, which is exactly when a press used to be
//! lost in the playground this shape comes from (`esp32-epaper`'s
//! `button_task`). Re-arming [`Input::wait_for_falling_edge`] only between
//! renders means a press that lands outside that window is latched nowhere.
//!
//! What it does *not* do is decide anything. Which screen a press selects is
//! [`crate::display`]'s business, and what a *hold* is worth is
//! [`crate::demo`]'s; this module has no opinion about either and no
//! dependency on either existing at all.
//!
//! # Why a channel and not a signal
//!
//! A press is an *event*, not a level: two presses mean two screen advances,
//! and a [`embassy_sync::signal::Signal`] would collapse them into one. The
//! queue is [`DEPTH`] deep, which is one deep enough to survive a slow refresh
//! and shallow enough that nobody can build a backlog: a full queue means four
//! advances are already pending, and dropping the fifth is the right answer
//! rather than a lost one — the reader has pressed past whatever they were
//! looking for.
//!
//! # Holds, and why a hold is a press too
//!
//! A press held for [`HOLD`] also raises [`holds`], which is what asks for a
//! demo brew ([`crate::demo`]). The press itself is *not* withheld while we
//! wait to find out: it is queued on the falling edge exactly as it always
//! was, because the alternative — emitting on release, once the duration is
//! known — would move every ordinary press 50-200 ms later and make the one
//! button on the board feel late for the sake of the rare long one.
//!
//! So a hold is "a press, and then a demo". That reads as sloppiness and is
//! not: the screen advance is the feedback that the button was heard at all,
//! a second and a half before anything else happens, and the brewing screen
//! the demo puts up takes the glass from wherever that advance landed anyway
//! (see [`crate::display`]'s auto-show). Nothing is dismissed by it either —
//! the dismissal a press performs is keyed on a brew that is on the glass
//! *now*, and at the moment of the press the demo has not started.
//!
//! [`holds`] is a [`Signal`] where the presses are a queue, and for the
//! mirror-image reason: two holds while a demo is running still mean one
//! demo, so collapsing them is the answer rather than the bug.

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
/// is the playground's figure and is far below the ~200 ms a human needs to
/// press twice on purpose.
const DEBOUNCE: Duration = Duration::from_millis(50);

/// How long BOOT has to stay down for the press to *also* count as a hold.
///
/// 1.5 s: comfortably past the ~200 ms of a deliberate double press and past
/// anything a thumb does by accident, and short enough that somebody told
/// "hold the button" does not let go too early.
const HOLD: Duration = Duration::from_millis(1500);

/// How many presses can be in flight at once. See the module docs.
pub const DEPTH: usize = 4;

/// The press queue. A [`CriticalSectionRawMutex`] because the producer and the
/// consumer are different tasks, exactly like [`crate::status`]'s watch.
static PRESSES: Channel<CriticalSectionRawMutex, (), DEPTH> = Channel::new();

/// A cursor into the press queue.
///
/// Every press goes to exactly one receiver — this is a queue, not a
/// broadcast, so a second consumer would *steal* presses rather than see them
/// too. There is one consumer (the display task) and there is meant to be one.
pub fn presses() -> Receiver<'static, CriticalSectionRawMutex, (), DEPTH> {
    PRESSES.receiver()
}

/// Raised once per press that lasted [`HOLD`]. See the module docs.
static HOLDS: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// The hold flag, for whoever acts on a held button (today: [`crate::demo`]).
///
/// A [`Signal`] is shared rather than consumed, so unlike [`presses`] this is
/// safe to call twice — but the flag is *taken* by the first waiter to be
/// polled, so a second consumer would still race the first for it.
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

        // Non-blocking on purpose. Blocking here would hold the press until
        // the display drained the queue, and the whole point of this task is
        // that it is never held anywhere — see the module docs for why
        // dropping the fifth queued press is the correct answer.
        if PRESSES.try_send(()).is_err() {
            defmt::debug!("button: press dropped, queue full");
        }

        // Wait out the release before listening again: a mechanical button
        // bounces on the way up too, and nothing downstream is slow enough to
        // swallow that for us.
        //
        // The release is also the measurement: a press that outlasts `HOLD`
        // before it arrives is a hold, and is raised the moment the timer
        // wins rather than on the eventual release, so a demo starts under
        // the finger that asked for it instead of when it lifts.
        if let Either::Second(()) = select(button.wait_for_high(), Timer::after(HOLD)).await {
            defmt::debug!("button: held");
            HOLDS.signal(());
            button.wait_for_high().await;
        }
        Timer::after(DEBOUNCE).await;
    }
}
