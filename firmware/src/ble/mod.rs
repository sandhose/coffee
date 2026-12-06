//! The BLE side of the bridge: the host stack's bring-up, and what is shared
//! between scanning for the BlueFrog dongle and talking to it.
//!
//! [`start`] owns the radio's lifetime: the host resources and the stack go
//! into statics here and the host runner becomes a task of its own, so that
//! nothing about BLE lives in `main`'s stack frame. What comes back are the
//! `'static` handles the application loop needs — [`app`] scans and connects
//! with them, [`scan`] holds the sink the runner fills, and [`session`] is
//! everything past a GATT client. `main` only wires the three together.
//!
//! What the rest of this module holds is what those parts share: the GATT
//! client's shape ([`MAX_SERVICES`]), the UUID conversion, the peer
//! description the scan produces and the session consumes, and the one log
//! line that renders a decoded [`jura::MachineInfo`].

pub mod app;
pub mod scan;
pub mod session;

use bt_hci::controller::ExternalController;
use defmt::{info, warn};
use embassy_executor::Spawner;
use embassy_time::{Duration, Timer};
use esp_hal::system::software_reset;
use esp_radio::ble::controller::BleConnector;
use jura_protocol as jura;
use static_cell::StaticCell;
use trouble_host::prelude::*;

use crate::ble::scan::AdvSink;
use crate::status::{self, SystemStatus};

/// One connection at a time: the dongle only tolerates a single central, and
/// there is only ever one machine.
const CONNECTIONS_MAX: usize = 1;
const L2CAP_CHANNELS_MAX: usize = 1;

/// The BLE controller this firmware runs on: esp-radio's HCI transport behind
/// bt-hci's external-controller adapter.
pub type BleController = ExternalController<BleConnector<'static>, 1>;
/// The host's connection and channel storage, sized by the two constants
/// above. Lives in a static (see [`start`]), never on a stack.
type Resources = HostResources<DefaultPacketPool, CONNECTIONS_MAX, L2CAP_CHANNELS_MAX>;
/// The built host stack, as everything below `start` sees it.
pub type BleStack = Stack<'static, BleController, DefaultPacketPool>;
/// The central role, i.e. what scans and connects.
pub type BleCentral = Central<'static, BleController, DefaultPacketPool>;
type BleRunner = Runner<'static, BleController, DefaultPacketPool>;

/// Brings the BLE host up and hands back the `'static` handles the
/// application loop needs.
///
/// Everything the host owns — the resources, the stack, the advertisement sink
/// the runner borrows as its event handler — goes into a static here rather
/// than into the caller's frame. That is what lets the application loop be a
/// spawned task instead of an `async` block stitched to `main` by a `select`:
/// a task's arguments must be `'static`, and before this they were locals of
/// `main`.
///
/// The runner is spawned rather than returned: it is not the application's
/// business to remember to drive it, and it is the one part that must keep
/// running for any of the rest to work (see [`host_runner`]).
pub fn start(
    controller: BleController,
    spawner: Spawner,
) -> (&'static BleStack, BleCentral, &'static AdvSink) {
    // `HostResources::new()` is a `const fn` over `MaybeUninit` fields, so
    // this "initialization" writes nothing: the storage is .bss and the
    // arrays are filled in by `trouble_host::new` below, in place.
    static RESOURCES: StaticCell<Resources> = StaticCell::new();
    static STACK: StaticCell<BleStack> = StaticCell::new();
    static SINK: StaticCell<AdvSink> = StaticCell::new();

    let stack: &'static BleStack =
        STACK.init(trouble_host::new(controller, RESOURCES.init(Resources::new())).build());
    // Shared, not owned: the runner task writes it and the scan loop reads it.
    let sink: &'static AdvSink = SINK.init(AdvSink::new());
    let central = stack.central();
    let runner = stack.runner();

    spawner.spawn(host_runner(runner, sink).expect("Failed to spawn the BLE host runner task"));

    (stack, central, sink)
}

/// How long the board keeps serving `/metrics` after the host runner died,
/// before it reboots. Long enough for a scrape to carry the `BleDown` status
/// out, short enough that the outage stays bounded.
const RUNNER_DEATH_GRACE: Duration = Duration::from_secs(5);

/// Drives the host: HCI rx, tx and control, plus the advertisement reports the
/// scan loop wants.
///
/// Everything BLE depends on this task running, and it only returns on error —
/// none of its three inner loops has a `break`, so `Ok(())` is unreachable and
/// the signature is really `Result<!, _>`.
///
/// # Why this reboots instead of restarting the runner
///
/// Re-entering `run_with_handler` is tempting (it takes `&mut self`, so it
/// compiles, and its control loop does re-issue an HCI `Reset` on entry), and
/// it is what a supervised-task pattern would normally do. It is wrong here,
/// verified against trouble-host 0.8.0:
///
/// - Nothing clears host-side state on entry to `run`. `ControlRunner::run`
///   starts at the HCI `Reset` and never touches `connections` or `channels`.
/// - A connection slot returns to `Disconnected` in exactly one place —
///   `ConnectionManager::disconnected`, called only from the rx loop's
///   `DisconnectionComplete` handler. When the runner dies, our `Connection`
///   drops, which leaves the slot in `DisconnectRequest`; the restarted
///   control loop turns that into `Disconnecting` (its `Disconnect` command
///   answers `UNKNOWN_CONN_IDENTIFIER` after the `Reset`, which it swallows)
///   and then waits for a `DisconnectionComplete` the reset controller will
///   never send.
/// - `ConnectionManager::connect` only reuses slots that are `Disconnected`
///   with no references, so that slot is gone for good — along with whatever
///   PDUs sat in its queues. With [`CONNECTIONS_MAX`] = 1 that is the *only*
///   slot: the first restart would look like it worked and then never accept
///   a connection again.
///
/// So a restart buys nothing and costs a silent, permanent BLE outage — the
/// exact failure mode this firmware rebooted to avoid. With the watchdog armed
/// and OTA's fail-safe below it, a reset is the cheap, bounded answer: ~30 s
/// of downtime against forever.
#[embassy_executor::task]
async fn host_runner(mut runner: BleRunner, sink: &'static AdvSink) {
    match runner.run_with_handler(sink).await {
        Err(e) => warn!("[host] runner stopped: {:?}", e),
        Ok(()) => warn!("[host] runner stopped"),
    }
    status::set(SystemStatus::BleDown);
    warn!(
        "[ble] host stack died, rebooting in {=u64} s",
        RUNNER_DEATH_GRACE.as_secs()
    );
    Timer::after(RUNNER_DEATH_GRACE).await;
    software_reset();
}

/// How many primary services the GATT client can remember.
pub const MAX_SERVICES: usize = 4;

/// `jura_protocol` stores UUIDs as `u128`; 128-bit GATT UUIDs go on the wire
/// little-endian, which is exactly what `Uuid::Uuid128` holds.
pub const fn uuid(raw: u128) -> Uuid {
    Uuid::new_long(raw.to_le_bytes())
}

/// A dongle we found while scanning.
#[derive(Clone, Copy)]
pub struct Peer {
    /// Address kind, as the advertisement reported it.
    pub kind: AddrKind,
    /// The dongle's BLE address, to connect to and to identify the machine by.
    pub addr: BdAddr,
    /// From the advertisement's manufacturer data, when it was present and
    /// long enough. The About characteristic is the authoritative fallback.
    pub info: Option<jura::MachineInfo>,
}

/// Logs a decoded machine description, tagged with where it came from
/// (`scan` for the advertisement, `about` for the characteristic).
pub fn log_machine_info(src: &str, info: &jura::MachineInfo) {
    info!(
        "[{}] key=0x{=u8:02x} bluefrog=V{=u8:02}.{=u8:02} article={=u16} machine={=u16} serial={=u16}",
        src,
        info.key,
        info.bf_ver_major,
        info.bf_ver_minor,
        info.article_number,
        info.machine_number,
        info.serial_number
    );
    match info.prod_date() {
        Some((y, m, d)) => info!("[{}] produced {=u16}-{=u8:02}-{=u8:02}", src, y, m, d),
        None => info!("[{}] production date not set", src),
    }
}
