//! The BOOT button, and nothing else.
//!
//! One task owns GPIO9 outright and does one thing with it: turn a press into
//! an entry in a queue. It never waits on anything else, so the pin has a
//! waiter on it at every instant — including the two seconds of an
//! uninterruptible panel refresh, which is exactly when a press used to be
//! lost in the playground this shape comes from (`esp32-epaper`'s
//! `button_task`). Re-arming [`Input::wait_for_falling_edge`] only between
//! renders means a press that lands outside that window is latched nowhere.
//!
//! What it does *not* do is decide anything. Which screen a press selects is
//! [`crate::display`]'s business; this module has no opinion about screens and
//! no dependency on the display existing at all.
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

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::{Channel, Receiver};
use embassy_time::{Duration, Timer};
use esp_hal::gpio::Input;

/// How long a press is given to stop bouncing.
///
/// Both edges get one: the falling edge that is the press, and the release
/// afterwards, whose own bounce would otherwise read as a second press. 50 ms
/// is the playground's figure and is far below the ~200 ms a human needs to
/// press twice on purpose.
const DEBOUNCE: Duration = Duration::from_millis(50);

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

/// Turns edges on the BOOT button into queued presses, forever.
///
/// Spawn once with GPIO9 configured as in `main` ([`esp_hal::gpio::Pull::Up`],
/// input only). Needs nothing else and blocks nothing.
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
        button.wait_for_high().await;
        Timer::after(DEBOUNCE).await;
    }
}
