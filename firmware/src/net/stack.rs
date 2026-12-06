//! Stack bring-up: [`start`], the two `embassy-net` stacks it builds, and the
//! tasks that keep them running.

use defmt::{info, warn};
use embassy_executor::Spawner;
use embassy_net::{Config as NetConfig, ConfigV6, DhcpConfig, Runner, Stack, StackResources};
use esp_hal::rng::Rng;
use esp_radio::wifi::{Interface, WifiController};
use heapless::String as HeaplessString;
use static_cell::StaticCell;

#[cfg(doc)]
use super::ap::provisioning;
use super::ap::{
    AP_ADDRESS, AP_SOCKET_COUNT, Provisioning, access_point_config, ap_net_config, ap_ssid,
    entered_provisioning,
};
#[cfg(doc)]
use super::link::start_access_point;
use super::link::{apply_tx_power, connection_task};
#[cfg(doc)]
use super::wait_for_ip;
use super::{SOCKET_COUNT, WifiConfig, hostname, station_config};
use crate::status::{self, SystemStatus};

/// The two `embassy-net` stacks [`start`] brings up.
///
/// Both exist on every boot, and both are `Copy`. The access-point one is
/// spawned and idle on a board that never needs it: an `embassy-net` stack
/// over an interface whose radio is not beaconing simply never sees a packet,
/// and paying for it unconditionally is what keeps the AP-side tasks out of
/// the business of being spawned from inside another task.
#[derive(Clone, Copy)]
pub struct Stacks {
    /// The Wi-Fi station: the board's ordinary network, dual stack, DHCP.
    pub station: Stack<'static>,
    /// The setup hotspot: `10.67.31.1/24`, static, live only while
    /// [`provisioning`] is `Some`.
    pub access_point: Stack<'static>,
}

/// Builds the DHCPv4 client configuration, which is the default one plus a hostname.
///
/// Sending [`hostname`] as DHCP option 12 is what makes the board show up as `coffee` rather
/// than as an anonymous MAC address in the router's client list, and most home routers also
/// register the name in their own DNS, so `coffee` (or `coffee.<lan-domain>`) resolves for
/// clients using the router as a resolver. That is best-effort and router-dependent, which is
/// exactly why [`crate::mdns`] exists as well; this costs one option in the DHCP request, so
/// there is no reason not to do both.
fn dhcp_config() -> DhcpConfig {
    let mut config = DhcpConfig::default();
    // Infallible: embassy-net's buffer holds 32 bytes and that is exactly the ceiling
    // `config::Key::Hostname` enforces, precisely so this cannot silently drop the name.
    // Failing to set it would only cost us the name, so don't panic over it either way.
    config.hostname = HeaplessString::try_from(hostname()).ok();
    config
}

/// Builds the dual-stack `embassy-net` configuration: DHCPv4 *and* IPv6 SLAAC.
///
/// [`NetConfig`]'s constructors each configure one family and set the other to
/// [`ConfigV6::None`] / `ConfigV4::None`, so a dual-stack setup has to be assembled by hand
/// — `Config::dhcpv4(..)` would silently turn IPv6 back off. The struct is `#[non_exhaustive]`
/// but its fields are public, hence the mutate-after-construct rather than a literal.
///
/// The two families are entirely independent inside the stack: DHCPv4 is a socket, SLAAC is
/// interface state, and neither's failure touches the other's addresses or routes. That is
/// what makes it safe to enable IPv6 unconditionally — a network with no router
/// advertisements just leaves the board with its link-local address and nothing else, at the
/// cost of the three router solicitations smoltcp sends on the way (4 s apart, then it gives
/// up until the link bounces).
pub(super) fn net_config() -> NetConfig {
    let mut config = NetConfig::dhcpv4(dhcp_config());
    config.ipv6 = ConfigV6::Slaac;
    config
}

/// Configures Wi-Fi station mode, brings up the `embassy-net` stack over it, and spawns the
/// background tasks that keep both running.
///
/// `config` being `None` skips station bring-up entirely — no [`connection_task`], no
/// association attempt — and brings up the **setup access point** instead, since a board that
/// does not know which network to join is exactly the board somebody has to be able to tell.
/// The station stack and [`net_task`] are spawned regardless. That is deliberate: every stack
/// consumer (`crate::http`, `crate::mdns`, `crate::clock`, `crate::ota`'s self-test) already
/// waits for a lease on its own rather than assuming one exists by the time it runs, so there
/// is nothing for an unconfigured board to special-case downstream of this function. See the
/// module docs for why `config` can be `None` at all, and for the rules the access point comes
/// up under.
///
/// Call this once, right after `WifiController::new(..)`, then await [`wait_for_ip`] on the
/// returned station stack before using it. See the module-level docs for the exact wiring
/// snippet.
///
/// # Panics
///
/// Panics if applying the Wi-Fi station configuration fails, or if any background task fails to
/// spawn (all are considered unrecoverable init-time errors). A *failure to bring up the setup
/// access point* is not in that list: it is the recovery path, and on the path where there is
/// still a station to retry ([`connection_task`], see [`start_access_point`]) the loop puts it
/// back and tries again. On the no-credentials path there is no station to fall back to and the
/// failure is logged as the dead end it is.
pub async fn start(
    spawner: &Spawner,
    mut controller: WifiController<'static>,
    station: Interface,
    access_point: Interface,
    config: Option<WifiConfig>,
) -> Stacks {
    let rng = Rng::new();
    // Combine two 32-bit HWRNG reads into the 64-bit seed embassy-net wants for randomizing
    // local ports and DHCP transaction IDs (see module-level TODO re: RNG quality). One per
    // stack: the two share an executor and would otherwise pick identical local ports.
    let seed = || ((rng.random() as u64) << 32) | rng.random() as u64;

    static RESOURCES: StaticCell<StackResources<SOCKET_COUNT>> = StaticCell::new();
    let resources = RESOURCES.init(StackResources::new());

    let (stack, runner) = embassy_net::new(station, net_config(), resources, seed());

    spawner.spawn(net_task(runner).expect("Failed to spawn embassy-net runner task"));

    // The access-point interface used to be dropped on the floor here. It is a `Driver` in its
    // own right — the two interfaces are independent at the `embassy-net` layer and share only
    // the driver's TX queue underneath — so it gets its own stack and its own runner, sized and
    // addressed for the one job it has (see `AP_SOCKET_COUNT` and `ap_net_config`).
    static AP_RESOURCES: StaticCell<StackResources<AP_SOCKET_COUNT>> = StaticCell::new();
    let ap_resources = AP_RESOURCES.init(StackResources::new());

    let (ap_stack, ap_runner) =
        embassy_net::new(access_point, ap_net_config(), ap_resources, seed());

    spawner.spawn(ap_task(ap_runner).expect("Failed to spawn the softAP embassy-net runner task"));

    match config {
        Some(config) => {
            info!("net: configuring Wi-Fi station");
            controller
                .set_config(&station_config(&config))
                .expect("Failed to apply Wi-Fi station configuration");
            apply_tx_power(&mut controller);
            // The stack goes to the connection manager as well as to the caller: it is
            // the one task that already sits idle with a live link in hand every few
            // seconds, which is where both cached readings come from (see [`rssi_dbm`]
            // and [`ip_v4`]).
            spawner.spawn(
                connection_task(controller, config, stack)
                    .expect("Failed to spawn Wi-Fi connection-manager task"),
            );
        }
        None => {
            warn!(
                "net: no Wi-Fi credentials configured; bringing up the setup access point \
                 instead of a station"
            );
            status::set(SystemStatus::WifiDown);
            match controller.set_config(&access_point_config()) {
                Ok(()) => {
                    apply_tx_power(&mut controller);
                    info!(
                        "net: setup access point '{}' up on {}",
                        ap_ssid().as_str(),
                        AP_ADDRESS
                    );
                    entered_provisioning(Provisioning::NoCredentials);
                }
                // Not a panic: the board still runs and still counts coffee over BLE.
                // What it has no way to do is be reached — `set_config`'s own guard
                // leaves the mode at `WIFI_MODE_NULL` with the driver stopped, and
                // there is no station configuration to fall back to on this path (that
                // is what `None` means), so nothing is listening on any interface. The
                // way out is USB: a reflash, which gets a serial console and another
                // go at the access point.
                Err(e) => warn!(
                    "net: could not start the setup access point: {:?}; the radio is \
                     stopped and this board is off the network until it is reflashed",
                    e
                ),
            }
            // The controller is parked rather than dropped — see `park_controller`. It is
            // holding the access point up from in there.
            spawner.spawn(
                park_controller(controller)
                    .expect("Failed to spawn the parked Wi-Fi controller task"),
            );
        }
    }

    info!("net: embassy-net stacks and Wi-Fi tasks spawned");

    Stacks {
        station: stack,
        access_point: ap_stack,
    }
}

/// Holds a [`WifiController`] nothing else will touch alive for the rest of the program's life,
/// never configuring, connecting or dropping it.
///
/// Dropping it is the tempting alternative and the wrong one: `WifiController`'s `Drop`
/// deinitializes the whole `esp-radio` Wi-Fi driver (`esp_wifi_stop` plus
/// `esp_wifi_deinit_internal`, down in `esp_radio::wifi`), not merely idles the station. That is
/// fine for a board that only ever uses Wi-Fi, but this one runs Wi-Fi and BLE concurrently on
/// the same radio (the `coex` feature), and tearing down the Wi-Fi driver out from under a live
/// BLE session is not a combination `esp-radio` documents as safe. Parking the controller in a
/// task that never touches it keeps the driver initialized and the radio state exactly where
/// [`crate::ble`]'s coexistence expects it, at the cost of one task that never wakes.
///
/// On the no-credentials path that is not merely a nicety: the controller parked here is the one
/// beaconing the setup access point, and dropping it would take the hotspot down with the driver.
#[embassy_executor::task]
async fn park_controller(_controller: WifiController<'static>) {
    core::future::pending::<()>().await
}

/// Drives the `embassy-net` stack's packet processing. Must run for as long as the stack is
/// used.
#[embassy_executor::task]
async fn net_task(mut runner: Runner<'static, Interface>) {
    runner.run().await
}

/// The same, for the softAP stack.
///
/// A second task rather than a second instance of [`net_task`] because
/// `embassy_executor::task` allocates a fixed pool per declaration, and the two stacks must
/// never contend for one slot. It runs from boot even on a board that never provisions: an
/// interface whose radio is not beaconing hands it nothing to do.
#[embassy_executor::task]
async fn ap_task(mut runner: Runner<'static, Interface>) {
    runner.run().await
}
