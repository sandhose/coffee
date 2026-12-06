//! Status LED: the devkit's WS2812 (NeoPixel), driven over RMT by
//! [`esp_hal_smartled`].
//!
//! # Design
//!
//! Two tasks:
//!
//! - [`led_task`] owns the LED driver and is the only thing that ever
//!   touches it. It renders whatever [`LedCmd`] was last received — a solid
//!   color, or a two-phase blink — and does so with a single `select`
//!   between "a new command arrived" and "the current animation's next
//!   frame is due" (`core::future::pending()` stands in for the deadline
//!   when idle on a solid color), so one task handles both cases without an
//!   extra timer task.
//! - [`status_bridge`] subscribes to [`crate::status`] and translates every
//!   status change into a [`LedCmd`], via [`set`]. This is the only place
//!   that knows the mapping from a [`crate::status::SystemStatus`] to a
//!   color; everything else calls [`crate::status::set`] and stays
//!   completely unaware that there is an LED at all.
//!
//! [`set`] uses `try_send` on a small queue: a caller pushing a new command
//! must never end up awaiting RMT hardware, and a queue full of stale
//! commands (which can only happen if [`led_task`] itself is wedged) is not
//! worth blocking over — the next status change will try again.

use defmt::warn;
use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Timer};
use esp_hal::Async;
use esp_hal::gpio::interconnect::PeripheralOutput;
use esp_hal::rmt::TxChannelCreator;
use esp_hal_smartled::{RmtSmartLeds, Timing, buffer_size, color_order};
use smart_leds_trait::{RGB8, SmartLedsWriteAsync};

use crate::status::SystemStatus;

/// The one-LED driver [`led_task`] takes ownership of. WS2812 wire order is
/// GRB.
pub type StatusLed =
    RmtSmartLeds<'static, { buffer_size::<RGB8>(1) }, Async, RGB8, color_order::Grb>;

/// RMT source clock handed to both `Rmt::new` and the driver, which converts
/// [`TIMING`] into ticks at this rate.
pub const RMT_FREQUENCY: esp_hal::time::Rate = esp_hal::time::Rate::from_mhz(80);

/// WS2812 datasheet bit timings: each bit period is 1.25 us, i.e. 100 ticks at
/// [`RMT_FREQUENCY`]. The reset gap after a frame must be at least 50 us.
const TIMING: Timing = Timing {
    time_0_high: 350,
    time_0_low: 900,
    time_1_high: 900,
    time_1_low: 350,
    reset_us: 60,
};

/// Builds the [`StatusLed`] driver on `channel`, driving `pin`.
pub fn driver(
    channel: impl TxChannelCreator<'static, Async>,
    pin: impl PeripheralOutput<'static>,
) -> Result<StatusLed, esp_hal_smartled::Error> {
    RmtSmartLeds::new(TIMING, channel, pin, RMT_FREQUENCY)
}

const BLACK: [u8; 3] = [0, 0, 0];
const WHITE: [u8; 3] = [255, 255, 255];
const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const YELLOW: [u8; 3] = [255, 190, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const ORANGE: [u8; 3] = [255, 70, 0];

/// Brightness for anything that should actually catch a glance.
const BRIGHT_NORMAL: u8 = 60;
/// Brightness for the steady "everything is fine" state: dim enough not to
/// be a nuisance sitting on a desk in an office for weeks at a time.
const BRIGHT_DIM: u8 = 10;

/// Blink half-period for the "something needs attention eventually" states
/// (down / scanning / connecting).
const BLINK_SLOW: Duration = Duration::from_millis(400);
/// Blink half-period for the "look now" state (a machine alert is active).
const BLINK_FAST: Duration = Duration::from_millis(120);

/// A command to [`led_task`]: what to render until the next command arrives.
#[derive(Clone, Copy)]
pub enum LedCmd {
    /// A steady color at the given brightness (0-255).
    Solid { color: [u8; 3], brightness: u8 },
    /// Alternates between `color` (for `on`) and off (for `off`), forever,
    /// until a new command arrives.
    Blink {
        color: [u8; 3],
        brightness: u8,
        on: Duration,
        off: Duration,
    },
}

/// Command queue from [`status_bridge`] (or any future caller) to
/// [`led_task`]. See the module docs for why this is `try_send`, not
/// `send().await`.
static LED_CMDS: Channel<CriticalSectionRawMutex, LedCmd, 4> = Channel::new();

/// Queues a new command for [`led_task`], dropping it (with a log) if the
/// queue is full rather than waiting on the render loop.
pub fn set(cmd: LedCmd) {
    if LED_CMDS.try_send(cmd).is_err() {
        warn!("led: command queue full, dropping a command");
    }
}

/// Scales one color channel by `brightness / 255`.
fn scale(channel: u8, brightness: u8) -> u8 {
    (u16::from(channel) * u16::from(brightness) / 255) as u8
}

/// Renders one frame: `color` at `brightness`, followed by the reset gap.
async fn render(led: &mut StatusLed, color: [u8; 3], brightness: u8) {
    let [r, g, b] = color.map(|c| scale(c, brightness));
    if let Err(e) = led.write([RGB8::new(r, g, b)]).await {
        warn!("led: rmt transmit failed: {:?}", e);
    }
}

/// Renders [`LedCmd`]s received on [`LED_CMDS`]: a solid color idles forever
/// (`core::future::pending`) between renders, a blink re-renders every half
/// period, alternating `color` and off. See the module docs for the overall
/// shape.
#[embassy_executor::task]
pub async fn led_task(mut led: StatusLed) {
    let mut cmd = LedCmd::Solid {
        color: BLACK,
        brightness: 0,
    };
    // Which half of a `Blink` cycle is current; irrelevant for `Solid`.
    let mut phase_on = true;

    loop {
        let (color, brightness) = match cmd {
            LedCmd::Solid { color, brightness } => (color, brightness),
            LedCmd::Blink {
                color, brightness, ..
            } => {
                if phase_on {
                    (color, brightness)
                } else {
                    (BLACK, 0)
                }
            }
        };
        render(&mut led, color, brightness).await;

        let deadline = async {
            match cmd {
                LedCmd::Solid { .. } => core::future::pending::<()>().await,
                LedCmd::Blink { on, off, .. } => {
                    Timer::after(if phase_on { on } else { off }).await
                }
            }
        };

        match select(LED_CMDS.receive(), deadline).await {
            Either::First(new_cmd) => {
                cmd = new_cmd;
                phase_on = true;
            }
            Either::Second(()) => phase_on = !phase_on,
        }
    }
}

/// Maps a [`SystemStatus`] to the [`LedCmd`] that represents it. See the
/// module docs for the chosen colors/patterns and their rationale.
fn status_to_cmd(status: SystemStatus) -> LedCmd {
    use SystemStatus::*;
    match status {
        Booting => LedCmd::Solid {
            color: WHITE,
            brightness: BRIGHT_NORMAL,
        },
        WifiDown | BleDown => LedCmd::Blink {
            color: RED,
            brightness: BRIGHT_NORMAL,
            on: BLINK_SLOW,
            off: BLINK_SLOW,
        },
        Scanning | Connecting => LedCmd::Blink {
            color: BLUE,
            brightness: BRIGHT_NORMAL,
            on: BLINK_SLOW,
            off: BLINK_SLOW,
        },
        NoDongle => LedCmd::Solid {
            color: YELLOW,
            brightness: BRIGHT_NORMAL,
        },
        Connected => LedCmd::Solid {
            color: GREEN,
            brightness: BRIGHT_DIM,
        },
        Degraded => LedCmd::Solid {
            color: ORANGE,
            brightness: BRIGHT_NORMAL,
        },
        MachineAlert => LedCmd::Blink {
            color: ORANGE,
            brightness: BRIGHT_NORMAL,
            on: BLINK_FAST,
            off: BLINK_FAST,
        },
    }
}

/// Subscribes to [`crate::status`] and keeps [`led_task`] showing whatever
/// the current [`SystemStatus`] maps to. See the module docs.
#[embassy_executor::task]
pub async fn status_bridge() {
    let Some(mut status_rx) = crate::status::receiver() else {
        warn!("led: could not subscribe to system status, LED will stay dark");
        return;
    };
    loop {
        let status = status_rx.changed().await;
        set(status_to_cmd(status));
    }
}
