//! Status LED: a WS2812 (NeoPixel) on GPIO8, driven over RMT.
//!
//! `esp-hal-smartled` is not usable here: its latest release (0.17.0) pins
//! `esp-hal ~1.0`, and this workspace is on 1.1.1. WS2812's bit-banged
//! protocol is simple enough to hand-roll directly on top of
//! [`esp_hal::rmt`] instead of pulling in a fork or waiting for a compatible
//! release — see the module-level RMT docs for the general shape of this
//! (`Channel<Async, Tx>::transmit` is directly awaitable in esp-hal 1.1).
//!
//! # Design
//!
//! Two tasks:
//!
//! - [`led_task`] owns the RMT channel and is the only thing that ever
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
use esp_hal::rmt::{PulseCode, Tx};

use crate::status::SystemStatus;

/// The RMT TX channel type [`led_task`] takes ownership of, once configured
/// and pinned to GPIO8 in `main.rs`.
pub type WsChannel = esp_hal::rmt::Channel<'static, Async, Tx>;

/// RMT tick length assumed by [`T0H`]/[`T0L`]/[`T1H`]/[`T1L`] below: 80 MHz
/// with a `clk_divider` of 1, i.e. 12.5 ns/tick.
pub const RMT_FREQUENCY: esp_hal::time::Rate = esp_hal::time::Rate::from_mhz(80);

// WS2812 bit timings, in RMT ticks at 12.5 ns/tick. The datasheet's nominal
// values are T0H=350ns/T0L=900ns/T1H=900ns/T1L=350ns (each bit period totals
// exactly 100 ticks = 1.25 us, matching the datasheet's period).
const T0H: u16 = 28;
const T0L: u16 = 72;
const T1H: u16 = 72;
const T1L: u16 = 28;

/// Bits per color (24) plus the RMT end marker.
const PULSE_LEN: usize = 25;

/// Minimum idle time after a frame before the next one is taken as new data
/// rather than a continuation of the same frame. WS2812's datasheet asks for
/// >=50 us; kept with a little margin.
const LATCH_GAP: Duration = Duration::from_micros(60);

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

/// Encodes `color` (scaled by `brightness`) into `buf` as WS2812 pulse
/// codes, wire order GRB.
fn encode(buf: &mut [PulseCode; PULSE_LEN], color: [u8; 3], brightness: u8) {
    let [r, g, b] = color.map(|c| scale(c, brightness));
    let mut i = 0;
    for byte in [g, r, b] {
        for bit in (0..8).rev() {
            buf[i] = if (byte >> bit) & 1 == 1 {
                PulseCode::new(esp_hal::gpio::Level::High, T1H, esp_hal::gpio::Level::Low, T1L)
            } else {
                PulseCode::new(esp_hal::gpio::Level::High, T0H, esp_hal::gpio::Level::Low, T0L)
            };
            i += 1;
        }
    }
    buf[i] = PulseCode::end_marker();
}

/// Renders one frame (`color` at `brightness`) and waits out the latch gap.
async fn render(
    channel: &mut WsChannel,
    buf: &mut [PulseCode; PULSE_LEN],
    color: [u8; 3],
    brightness: u8,
) {
    encode(buf, color, brightness);
    if let Err(e) = channel.transmit(&buf[..]).await {
        warn!("led: rmt transmit failed: {:?}", e);
    }
    Timer::after(LATCH_GAP).await;
}

/// Renders [`LedCmd`]s received on [`LED_CMDS`]: a solid color idles forever
/// (`core::future::pending`) between renders, a blink re-renders every half
/// period, alternating `color` and off. See the module docs for the overall
/// shape.
#[embassy_executor::task]
pub async fn led_task(mut channel: WsChannel) {
    let mut buf = [PulseCode::end_marker(); PULSE_LEN];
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
        render(&mut channel, &mut buf, color, brightness).await;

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
