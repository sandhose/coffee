//! The board's requested restart: a reset asked for by any module and performed
//! out of band by [`rebooter`].

use defmt::info;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Timer};
use esp_hal::system::software_reset;

use crate::history;

/// How long a reset waits after being asked for, so the HTTP response it
/// answers has actually left the box.
///
/// The reset is performed by [`rebooter`] after `edge-http` has finished the
/// response and closed the socket, so this delay only has to cover the wire.
const RESET_DELAY: Duration = Duration::from_millis(500);

/// Set once a reset has been asked for, so [`rebooter`] can perform it out of
/// band. A `Signal` rather than a direct `software_reset()` at the call site:
/// the response the reset answers has to be written, finished and closed by
/// `edge-http` first, and that only happens after the handler returns.
static RESET: Signal<CriticalSectionRawMutex, &'static str> = Signal::new();

/// Asks for a reset once the current HTTP response has drained.
///
/// `why` is logged verbatim; see [`rebooter`], which is what actually resets.
pub fn request_reset(why: &'static str) {
    RESET.signal(why);
}

/// Performs the reset [`request_reset`] asked for, [`RESET_DELAY`] later.
///
/// Its own task so that the handler can return normally and let `edge-http`
/// finish the response (writing the body, sending the final chunk and closing
/// the socket) before the board goes away. Resetting from inside the handler
/// would truncate the response that says the update worked.
///
/// Spawned unconditionally, even on a board with no OTA slots: `POST /reboot`
/// (see [`crate::http`]) is how stored configuration is put into effect.
/// Nothing here touches otadata, so such a reset comes back on the same slot.
///
/// Every requested reset (an update or a `POST /reboot`) passes through here,
/// so this is where a graceful reboot is recognised and the brew history's
/// shutdown record written. [`crate::ota::self_test`]'s rollback resets directly
/// and writes no record.
///
/// The flush asks the history task, which owns the rings, and waits a bounded
/// half-second for the answer (see [`crate::history::flush_shutdown`]). A board
/// with no history partition, or a history task that never started, costs
/// that budget and nothing else.
#[embassy_executor::task]
pub async fn rebooter() {
    let why = RESET.wait().await;
    info!(
        "ota: {}, rebooting in {=u64} ms",
        why,
        RESET_DELAY.as_millis()
    );
    Timer::after(RESET_DELAY).await;
    // One prefix-only baseline record stamped now. The next boot's replay takes
    // it as its newest-record bound, so the first publish of the new session
    // measures a gap of seconds (the ~40 s of flash-and-restart), well inside
    // the observation window, and coverage resumes from the hour the record
    // implies. Without it each reboot would lose an hour of coverage.
    //
    // After the response has drained, so it cannot delay the 200, and bounded
    // by `history::FLUSH_BUDGET` so it cannot hold the reset up either.
    history::flush_shutdown().await;
    software_reset();
}
