//! Wi-Fi station bring-up and `embassy-net` networking for the coffee-machine firmware.
//!
//! This module owns everything needed to get from a freshly-created
//! [`esp_radio::wifi::WifiController`] / [`esp_radio::wifi::Interfaces`] pair to a running,
//! DHCP-configured [`embassy_net::Stack`]:
//!
//! - [`WifiConfig`] holds the SSID/password, taken from [`crate::config`].
//! - [`start`] configures STA mode, builds the `embassy-net` stack over the Wi-Fi station
//!   device, and spawns the two background tasks that keep it alive (Wi-Fi
//!   connect/reconnect, and the `embassy-net` packet-processing runner).
//! - [`wait_for_ip`] is a small helper to await link + DHCP completion and log the result;
//!   [`wait_ipv4`] is the silent form of the same wait, for the tasks that need a lease
//!   before they can do anything but have nothing to say about it.
//! - [`hostname`] is the name the board goes by, both in the DHCP request (option 12) and over
//!   mDNS as `<hostname>.local` (see [`crate::mdns`]).
//!
//! # Dual stack
//!
//! The stack runs DHCPv4 and IPv6 SLAAC at the same time (see [`net_config`]). Everything
//! that matters — the [`crate::http`] metrics endpoint and the [`crate::mdns`] responder — is
//! reachable over either family, but **IPv4 is the primary path**: it is what the DHCP
//! reservation, the router's client list and the Prometheus scrape config are built on, and
//! nothing in this firmware waits on, retries for, or degrades because of IPv6.
//!
//! That asymmetry is the reason [`wait_for_ip`] does not simply await
//! [`Stack::wait_config_up`]: that future resolves as soon as *either* family is configured,
//! and SLAAC normally wins the race (a router solicitation is answered in milliseconds, a
//! DHCPv4 handshake takes a good deal longer). Treating "config up" as "we have an IPv4
//! address" would therefore log a spurious warning on essentially every boot.
//!
//! The one thing IPv6 does cost is table space in smoltcp's interface: three addresses
//! instead of one, two default routes instead of one, and a solicited-node multicast group
//! per address. Those tables are compile-time consts, so they are sized by feature in
//! `firmware/Cargo.toml` — see the comment on the `smoltcp` dependency for the arithmetic
//! and for what silently breaks (or panics) at the defaults.
//!
//! # Wiring this up in `src/bin/main.rs`
//!
//! Replace the current Wi-Fi stub:
//!
//! ```rust,ignore
//! let (mut _wifi_controller, _interfaces) =
//!     esp_radio::wifi::new(peripherals.WIFI, Default::default())
//!         .expect("Failed to initialize Wi-Fi controller");
//! ```
//!
//! with:
//!
//! ```rust,ignore
//! let (wifi_controller, wifi_interfaces) =
//!     esp_radio::wifi::new(peripherals.WIFI, Default::default())
//!         .expect("Failed to initialize Wi-Fi controller");
//!
//! let stack = firmware::net::start(
//!     &spawner,
//!     wifi_controller,
//!     wifi_interfaces,
//!     firmware::net::WifiConfig::from_config(),
//!     esp_hal::rng::Rng::new(),
//! )
//! .await;
//! firmware::net::wait_for_ip(&stack).await;
//! ```
//!
//! The credentials and the hostname come from [`crate::config`], i.e. from the `nvs` partition
//! if something has been stored there and from `WIFI_SSID` / `WIFI_PASSWORD` (baked in at
//! compile time) otherwise:
//!
//! ```sh
//! WIFI_SSID=MyNetwork WIFI_PASSWORD=secret cargo build   # the bootstrap path
//! ./config.sh set wifi_ssid MyNetwork wifi_password secret && ./config.sh reboot
//! ```
//!
//! With neither, [`WifiConfig::from_config`] returns `None` and [`start`] never brings up a
//! station at all — no association attempt, no `connection_task`, just the `embassy-net` stack
//! and its packet-processing runner sitting idle for whatever eventually configures the board
//! (`POST /config` plus a reboot, or a rebuild with `WIFI_SSID`/`WIFI_PASSWORD` set).
//! `firmware::config::load` must therefore have run before [`start`] is called — see `main.rs`
//! for the boot order.
//!
//! # TODOs / known limitations
//!
//! - Only WPA2-Personal (or open, if `password` is empty) is supported. WPA2/3-Enterprise
//!   (`AuthenticationMethod::Wpa2Enterprise`) would need `esp_radio::wifi::sta::eap` and is not
//!   wired up here.
//! - The DHCPv4 random seed is derived from [`esp_hal::rng::Rng`], which is a decent HWRNG on
//!   the C6 but not a CSPRNG; fine for smoltcp's local-port/DHCP-transaction-id randomization,
//!   not something to rely on for anything security-sensitive.
//! - `embassy-net`'s `"dns"` Cargo feature used to be deliberately off, which is why the
//!   `edge-nal-embassy` dependency in `firmware/Cargo.toml` is still spelled out feature by
//!   feature: nothing pulled in for mDNS or HTTP could switch DNS on behind our back. It is
//!   on now, as a deliberate decision rather than a side effect — [`crate::clock`] resolves
//!   `pool.ntp.org` for SNTP, and docs/archive/STATS.md weighs that against hardcoding an NTP
//!   address and takes the feature. So [`embassy_net::Stack::dns_query`] is available (and
//!   costs a socket slot, see [`SOCKET_COUNT`]); a future counter-push HTTP client can resolve
//!   its endpoint by name too.
//! - Power-save is left at whatever `esp_radio::wifi::new` defaults to
//!   (`PowerSaveMode::None`). Since this firmware runs Wi-Fi + BLE concurrently (`coex`
//!   feature), enabling `PowerSaveMode::Minimum` via `controller.set_power_saving(..)` before
//!   connecting is worth revisiting if BLE needs more airtime.
//! - Reconnect backoff below is a simple fixed-cap exponential backoff (1s -> 30s); it does not
//!   distinguish between "AP not found", "wrong password", etc. (see [`esp_radio::wifi::WifiError`]
//!   / [`esp_radio::wifi::DisconnectReason`]), so a persistently wrong password will retry
//!   forever instead of giving up.
//!
//! # Watchdog liveness
//!
//! [`connection_task`] stamps [`crate::wdt::stamp_net`] once per (re)connect
//! attempt, but a healthy, idle connection can sit inside
//! `wait_for_disconnect_async` for hours with no natural checkpoint to stamp
//! from — so [`wait_for_disconnect_with_heartbeat`] races that wait against a
//! periodic timer and re-stamps on every tick without actually giving up on
//! the wait. Recreating the `wait_for_disconnect_async` future on every tick
//! risks missing a disconnect event that lands exactly between two polls;
//! accepted as negligible, in the same spirit as the 200 ms link-liveness
//! poll in `main.rs`'s BLE session loop.
//!
//! # System status
//!
//! [`connection_task`] calls [`crate::status::set`] with
//! [`crate::status::SystemStatus::WifiDown`] whenever the link is down
//! (disconnected or a connect attempt failed). There is deliberately no
//! matching "clear" call on reconnect: the BLE app loop in `main.rs`
//! re-asserts its own status (`Scanning`, `Connecting`, `Connected`, ...) at
//! its own next transition anyway, so overwriting `WifiDown` here would just
//! race whichever side happens to run last.
//!
//! [`start`] sets the same status once, up front, when `config` is `None`:
//! there is no `connection_task` running in that case to ever set it, and a
//! station that was never brought up is exactly as "down" as one that failed
//! to associate.

use core::net::Ipv4Addr;
use core::sync::atomic::{AtomicI32, AtomicU32, Ordering};

use defmt::{debug, info, warn};
use embassy_executor::Spawner;
use embassy_futures::select::{Either, select};
use embassy_net::{
    Config as NetConfig, ConfigV6, DhcpConfig, Ipv6Cidr, Runner, Stack, StackResources,
    StaticConfigV4,
};
use embassy_time::{Duration, Instant, Timer};
use esp_hal::rng::Rng;
use esp_radio::wifi::{
    self, AuthenticationMethod, DisconnectedStationInfo, Interfaces, WifiController, WifiError,
};
use heapless::String as HeaplessString;
use static_cell::StaticCell;

use crate::status::{self, SystemStatus};
use crate::wdt;

extern crate alloc;
use alloc::string::String;

/// Number of `embassy-net` socket slots to provision.
///
/// `TcpSocket::new` panics ("adding a socket to a full SocketSet") if the pool is exhausted,
/// so this must cover the *peak* number of simultaneously live sockets, not the average:
///
/// - 1 for the DHCPv4 lease, used internally by the stack.
/// - [`crate::http::SOCKET_QUEUE`] for the metrics server. That is the whole HTTP budget, not
///   `SOCKET_QUEUE + WORKERS`: `edge-http`'s socket queue runs one acceptor per queue slot and
///   re-arms an acceptor only after the worker that took *its* socket has finished with it, so
///   each slot owns at most one socket at a time (accepting, queued, or being served).
///   `edge-nal-embassy` creates the `embassy_net::tcp::TcpSocket` inside `accept()` and drops it
///   when the worker is done, and `embassy-net`'s `Drop` removes the socket from the `SocketSet`
///   outright (no lingering TIME-WAIT slot), so "owned" and "holding a slot" coincide.
/// - 1 for the mDNS responder's UDP socket ([`crate::mdns::respond`]).
/// - 1 for the DNS resolver. Not ours to create or skip: `embassy_net::new` adds a
///   `dns::Socket` to the `SocketSet` unconditionally when the `dns` feature is on, and that
///   feature is on so [`crate::clock`] can resolve `pool.ntp.org` (see `firmware/Cargo.toml`).
/// - 1 for the SNTP client's UDP socket ([`crate::clock::sync`]). Held only for the seconds a
///   query takes — `embassy-net`'s `Drop` removes it from the `SocketSet` outright — but the
///   pool has to cover the peak, and a query can overlap an mDNS answer and a scrape.
/// - 1 spare for application use (e.g. the HTTP client that will eventually push
///   coffee-machine counters).
///
/// IPv6 adds nothing here: SLAAC is a state machine inside smoltcp's `Interface` (router
/// solicitations and advertisements are ICMPv6, dispatched by the interface itself), not a
/// socket like the DHCPv4 client is, and the metrics listener serves both families from the
/// same wildcard-bound sockets (see [`crate::http`]).
const SOCKET_COUNT: usize = 1 + crate::http::SOCKET_QUEUE + 1 + 1 + 1 + 1;

/// The name this board goes by on the network.
///
/// Used twice: as the DHCP client hostname (option 12, see [`start`]) and as the mDNS name
/// [`crate::mdns`] answers to, i.e. `<hostname>.local`. Always a plain lowercase DNS label —
/// both uses want one, mDNS is case-insensitive but not punctuation-tolerant, and
/// [`crate::config`] validates that on the way in.
///
/// A function rather than the `const` it used to be: the value is [`crate::config`]'s, i.e. it
/// comes off flash when a board has been configured and from
/// [`crate::config::DEFAULT_HOSTNAME`] (`"coffee"`) otherwise. It never changes while the
/// firmware runs, so callers may cache it freely.
pub fn hostname() -> &'static str {
    crate::config::hostname()
}

/// Wi-Fi station credentials.
///
/// Intentionally does not derive `Debug`/`defmt::Format` so that logging a value of this type
/// can't accidentally leak the password.
#[derive(Clone, Copy)]
pub struct WifiConfig {
    /// Network SSID.
    pub ssid: &'static str,
    /// Network password (WPA2-Personal). An empty string means an open network.
    pub password: &'static str,
}

impl WifiConfig {
    /// Builds a [`WifiConfig`] from the runtime configuration store, i.e. from the `nvs`
    /// partition when a board has been configured over `POST /config` and from the
    /// `WIFI_SSID` / `WIFI_PASSWORD` compile-time environment variables otherwise (see
    /// [`crate::config`] and CONFIG.md).
    ///
    /// `None` when [`crate::config::wifi_ssid`] is `None` — nothing anywhere has ever said which
    /// network to join, and [`start`] takes that as the instruction to skip station bring-up
    /// entirely rather than to associate with a network that does not exist. An SSID with no
    /// matching password collapses to an empty one, i.e. an open network, exactly as it always
    /// has.
    ///
    /// Must be called after `firmware::config::load`; before it, this is the compile-time pair
    /// unconditionally.
    pub fn from_config() -> Option<Self> {
        Some(Self {
            ssid: crate::config::wifi_ssid()?,
            password: crate::config::wifi_password().unwrap_or(""),
        })
    }
}

/// Builds the `esp-radio` station configuration for the given credentials.
///
/// Uses [`AuthenticationMethod::None`] (open network) when `password` is empty, and
/// [`AuthenticationMethod::Wpa2Personal`] otherwise.
fn station_config(config: &WifiConfig) -> wifi::Config {
    let auth_method = if config.password.is_empty() {
        AuthenticationMethod::None
    } else {
        AuthenticationMethod::Wpa2Personal
    };

    wifi::Config::Station(
        wifi::sta::StationConfig::default()
            .with_ssid(config.ssid)
            .with_password(String::from(config.password))
            .with_auth_method(auth_method),
    )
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
fn net_config() -> NetConfig {
    let mut config = NetConfig::dhcpv4(dhcp_config());
    config.ipv6 = ConfigV6::Slaac;
    config
}

/// Configures Wi-Fi station mode, brings up the `embassy-net` stack over it, and spawns the
/// background tasks that keep both running.
///
/// `config` being `None` skips station bring-up entirely — no [`WifiController::set_config`]
/// call, no [`connection_task`] — but the stack and [`net_task`] are spawned exactly as they
/// would be otherwise. That is deliberate: every stack consumer (`crate::http`, `crate::mdns`,
/// `crate::clock`, `crate::ota`'s self-test) already waits for a lease on its own rather than
/// assuming one exists by the time it runs, so there is nothing for an unconfigured board to
/// special-case downstream of this function. See the module docs for why `config` can be `None`
/// at all.
///
/// Call this once, right after `esp_radio::wifi::new(..)`, then await [`wait_for_ip`] on the
/// returned stack before using it. See the module-level docs for the exact wiring snippet.
///
/// # Panics
///
/// Panics if applying the Wi-Fi station configuration fails, or if any background task fails to
/// spawn (all are considered unrecoverable init-time errors).
pub async fn start(
    spawner: &Spawner,
    mut controller: WifiController<'static>,
    interfaces: Interfaces<'static>,
    config: Option<WifiConfig>,
    rng: Rng,
) -> Stack<'static> {
    // Combine two 32-bit HWRNG reads into the 64-bit seed embassy-net wants for randomizing
    // local ports and DHCP transaction IDs (see module-level TODO re: RNG quality).
    let seed = ((rng.random() as u64) << 32) | rng.random() as u64;

    static RESOURCES: StaticCell<StackResources<SOCKET_COUNT>> = StaticCell::new();
    let resources = RESOURCES.init(StackResources::new());

    let (stack, runner) = embassy_net::new(interfaces.station, net_config(), resources, seed);

    spawner.spawn(net_task(runner).expect("Failed to spawn embassy-net runner task"));

    match config {
        Some(config) => {
            info!("net: configuring Wi-Fi station");
            controller
                .set_config(&station_config(&config))
                .expect("Failed to apply Wi-Fi station configuration");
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
                "net: no Wi-Fi credentials configured; station stays down until credentials \
                 are set"
            );
            status::set(SystemStatus::WifiDown);
            // The controller is parked rather than dropped — see `park_controller`.
            spawner.spawn(
                park_controller(controller)
                    .expect("Failed to spawn the parked Wi-Fi controller task"),
            );
        }
    }

    info!("net: embassy-net stack and Wi-Fi tasks spawned");

    stack
}

/// Holds an unused [`WifiController`] alive for the rest of the program's life, never
/// configuring, connecting or dropping it.
///
/// Dropping it is the tempting alternative and the wrong one: `WifiController`'s `Drop`
/// deinitializes the whole `esp-radio` Wi-Fi driver (`esp_wifi_stop` plus
/// `esp_wifi_deinit_internal`, down in `esp_radio::wifi`), not merely idles the station. That is
/// fine for a board that only ever uses Wi-Fi, but this one runs Wi-Fi and BLE concurrently on
/// the same radio (the `coex` feature), and tearing down the Wi-Fi driver out from under a live
/// BLE session is not a combination `esp-radio` documents as safe. Parking the controller in a
/// task that never touches it keeps the driver initialized and the radio state exactly where
/// [`crate::ble`]'s coexistence expects it, at the cost of one task that never wakes.
#[embassy_executor::task]
async fn park_controller(_controller: WifiController<'static>) {
    core::future::pending::<()>().await
}

/// How often the stack's configuration is re-read while waiting for the family that has not
/// come up yet. Only ever reached when one family is already configured (otherwise
/// [`Stack::wait_config_up`] does the waiting), so this is a slow "is the other one here
/// yet?" poll, not a hot loop.
const CONFIG_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// How long the SLAAC address is still waited for once IPv4 is up.
///
/// smoltcp sends up to three router solicitations 4 s apart before giving up, so an
/// advertisement can legitimately land a good ten seconds after the DHCPv4 lease. Without
/// this the (common enough) "DHCP won the race" ordering would log "no IPv6" and then never
/// mention the address that turned up a moment later. Purely cosmetic — nothing waits on
/// this, the function has already done its job by then.
const SLAAC_GRACE: Duration = Duration::from_secs(15);

/// Waits until the `embassy-net` stack has link and an **IPv4** configuration (i.e. DHCP has
/// completed), logging the IPv6 addresses alongside it whichever family arrives first.
///
/// Deliberately keyed on IPv4 rather than on [`Stack::wait_config_up`]: see the module docs
/// for why "some address" is not the readiness signal the rest of the firmware means.
///
/// This can block forever if the AP never grants a lease and the Wi-Fi connection never comes
/// up; callers that need a timeout should race this against `embassy_time::Timer`.
pub async fn wait_for_ip(stack: &Stack<'static>) {
    info!("net: waiting for link + DHCP...");

    // The link-local address is derived from the MAC (EUI-64) the moment the stack is
    // configured, with no network involved, so it is worth logging even if no router ever
    // answers: it is what `curl -6 'http://[fe80::..%iface]/metrics'` needs.
    if let Some(link_local) = link_local_address(stack) {
        info!("net: IPv6 link-local {}", link_local);
    }

    // SLAAC normally beats DHCPv4 to it, so this usually logs before the IPv4 line below;
    // when it does not, the grace period at the end of this function catches it.
    let mut have_v6 = log_ipv6(stack);

    let config = wait_ipv4(stack, CONFIG_POLL_INTERVAL).await;
    info!(
        "net: got IP {} (gateway {:?})",
        config.address, config.gateway
    );

    // ...but not always, hence the grace period.
    let deadline = Instant::now() + SLAAC_GRACE;
    while !have_v6 && Instant::now() < deadline {
        Timer::after(CONFIG_POLL_INTERVAL).await;
        have_v6 = log_ipv6(stack);
    }

    if !have_v6 {
        // Not a warning: a v4-only LAN is a perfectly good LAN, and nothing here needs v6.
        info!("net: no global IPv6 address (no router advertisements?), IPv4 only");
    }
}

/// Waits until the stack has an **IPv4** configuration and returns it, re-checking every
/// `poll` for as long as some other family is already up.
///
/// The one place that shape lives. Every task that waits for the network really waits for
/// *this* — a DHCP lease is what carries the resolver list, what the scrape config names and
/// what mDNS advertises — and [`Stack::wait_config_up`] is not it: that future resolves on
/// whichever family arrives first, which on this LAN is usually SLAAC (see the module docs).
/// So each caller had to re-check `config_v4` behind the wait, and each one had rewritten the
/// same four lines.
///
/// `poll` is a parameter rather than [`CONFIG_POLL_INTERVAL`] because it is only reached
/// once IPv6 is already up: it is a "has the other family landed yet?" cadence, and how
/// impatient a given caller is about that is the caller's business.
///
/// Never times out — the AP may simply never grant a lease. Callers that need a bound race
/// this against `embassy_time::Timer`.
pub async fn wait_ipv4(stack: &Stack<'static>, poll: Duration) -> StaticConfigV4 {
    loop {
        stack.wait_config_up().await;
        if let Some(config) = stack.config_v4() {
            return config;
        }
        debug!("net: the stack is up but has no IPv4 address yet, waiting again");
        Timer::after(poll).await;
    }
}

/// Logs the stack's global IPv6 configuration, and reports whether there was one.
///
/// Only the SLAAC-derived *global* address: `embassy-net` filters the link-local one out of
/// [`Stack::config_v6`], which is why [`wait_for_ip`] logs that one separately from
/// [`link_local_address`].
fn log_ipv6(stack: &Stack<'static>) -> bool {
    match stack.config_v6() {
        Some(config) => {
            info!(
                "net: got IPv6 {} (gateway {:?})",
                config.address, config.gateway
            );
            true
        }
        None => false,
    }
}

/// The stack's IPv6 link-local address, i.e. `fe80::/64` plus the EUI-64 of the Wi-Fi MAC.
///
/// `embassy-net` assigns exactly this address to the interface but only exposes the *global*
/// SLAAC address through [`Stack::config_v6`], so it is recomputed here the same way
/// `embassy_net::Inner::get_link_local_address` does. Returns `None` only if the hardware
/// address is not one an EUI-64 can be derived from, which cannot happen for the Ethernet-like
/// Wi-Fi station interface.
pub fn link_local_address(stack: &Stack<'static>) -> Option<Ipv6Cidr> {
    let prefix = Ipv6Cidr::new(Ipv6Cidr::LINK_LOCAL_PREFIX.address(), 64);
    Ipv6Cidr::from_link_prefix(&prefix, stack.hardware_address())
}

/// Keeps the Wi-Fi station connected: configures the connection, connects, and reconnects with
/// exponential backoff whenever it drops.
///
/// The backoff covers both failure shapes, which is the point: a refused association *and* an
/// association that comes straight back down. An AP that accepts us and then deauthenticates a
/// second later (a flapping mesh node, a full association table, a WPA handshake the far side
/// gives up on) used to reset the backoff on `connect_async`'s `Ok` and then reconnect with no
/// delay at all, so the "success" path was the one that could spin. Only a link that has *held*
/// for [`STABLE_LINK`] counts as a success now; anything shorter is treated exactly like a
/// failed connect.
#[embassy_executor::task]
async fn connection_task(
    mut controller: WifiController<'static>,
    config: WifiConfig,
    stack: Stack<'static>,
) {
    const INITIAL_BACKOFF_SECS: u64 = 1;
    const MAX_BACKOFF_SECS: u64 = 30;

    let mut backoff_secs = INITIAL_BACKOFF_SECS;

    loop {
        wdt::stamp_net();
        info!("net: connecting to Wi-Fi SSID {}", config.ssid);

        // `true` once the attempt is over and the next one should wait `backoff_secs` first.
        let back_off = match controller.connect_async().await {
            Ok(connected) => {
                info!(
                    "net: Wi-Fi connected (channel {=u8}, aid {=u16})",
                    connected.channel, connected.aid
                );
                let up_since = Instant::now();

                // Block here until the link drops, then loop back around to reconnect. See the
                // module docs for why this stamps the watchdog heartbeat periodically rather
                // than just once.
                match wait_for_disconnect_with_heartbeat(&controller, &stack).await {
                    Ok(info) => {
                        warn!(
                            "net: Wi-Fi disconnected (reason {:?}), reconnecting...",
                            info.reason
                        );
                    }
                    Err(e) => {
                        warn!(
                            "net: wait_for_disconnect_async errored: {:?}, reconnecting anyway",
                            e
                        );
                    }
                }
                status::set(SystemStatus::WifiDown);

                let held = up_since.elapsed();
                if held >= STABLE_LINK {
                    // A link that lasted this long was a real one; whatever took it down is
                    // unrelated to the last connect attempt, so start over from 1 s.
                    backoff_secs = INITIAL_BACKOFF_SECS;
                    false
                } else {
                    warn!(
                        "net: the link held only {=u64} s (under {=u64}), backing off {} s",
                        held.as_secs(),
                        STABLE_LINK.as_secs(),
                        backoff_secs
                    );
                    true
                }
            }
            Err(e) => {
                warn!(
                    "net: Wi-Fi connect failed: {:?}, retrying in {} s",
                    e, backoff_secs
                );
                status::set(SystemStatus::WifiDown);
                true
            }
        };

        if back_off {
            Timer::after(Duration::from_secs(backoff_secs)).await;
            backoff_secs = (backoff_secs * 2).min(MAX_BACKOFF_SECS);
        }
    }
}

/// How long an association has to hold before [`connection_task`] treats it as a success and
/// resets its backoff.
///
/// Thirty seconds: long enough to be past association, the WPA handshake and the DHCP exchange
/// (i.e. past everything that legitimately drops a brand-new link), short enough that a normal
/// day's roaming never pays the backoff. `MAX_BACKOFF_SECS` is the same 30 s, so the worst case
/// for a genuinely flapping AP is a 50 % duty cycle of connect attempts rather than a spin —
/// and comfortably inside `wdt::NET_GRACE_SECS`, which the loop must not outlast.
const STABLE_LINK: Duration = Duration::from_secs(30);

/// Cadence at which [`wait_for_disconnect_with_heartbeat`] re-stamps
/// [`wdt::stamp_net`] while the link sits connected and idle. Comfortably
/// inside `wdt::NET_GRACE_SECS`.
const NET_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);

/// Sentinel for "no reading": the link is down, or the controller refused.
///
/// A sentinel rather than an `Option` in a mutex because the only writer is
/// [`wait_for_disconnect_with_heartbeat`] and the only reader is the display
/// task — one `i32` of shared state does not need a lock, and `i32::MIN` is
/// not a dBm figure any radio will ever report.
const RSSI_NONE: i32 = i32::MIN;

/// Last RSSI reading of the station link, in dBm (see [`rssi_dbm`]).
static RSSI_DBM: AtomicI32 = AtomicI32::new(RSSI_NONE);

/// Signal strength of the Wi-Fi link in dBm, or `None` while it is down.
///
/// Sampled every [`NET_HEARTBEAT_INTERVAL`] from the connection manager, which
/// is the one task holding the [`WifiController`] — `esp_radio` only exposes
/// the figure through it, and it is the reason this reading exists at all
/// rather than the display inventing bars from "the link is up".
///
/// Up to one heartbeat stale, which is far fresher than the panel that reads
/// it (see `crate::display`'s refresh policy).
pub fn rssi_dbm() -> Option<i32> {
    match RSSI_DBM.load(Ordering::Relaxed) {
        RSSI_NONE => None,
        dbm => Some(dbm),
    }
}

/// Sentinel for "no address": no lease, or the link is down.
///
/// `0.0.0.0` is the unspecified address and can never be a host's own, so it
/// doubles as the empty value without an `Option` beside it — the same bargain
/// [`RSSI_NONE`] strikes, and for the same reason: one word of shared state
/// with one writer and one reader does not need a lock.
const IP_NONE: u32 = 0;

/// Last DHCPv4 address of the station link (see [`ip_v4`]).
static IP_V4: AtomicU32 = AtomicU32::new(IP_NONE);

/// The board's IPv4 address, or `None` while there is no lease.
///
/// IPv4 only, because IPv4 is the primary path (see the module docs): it is
/// what the DHCP reservation, the router's client list and the scrape config
/// are built on, and it is the one a person standing at the board would type.
///
/// Sampled every [`NET_HEARTBEAT_INTERVAL`] alongside [`rssi_dbm`] and cleared
/// the moment the link drops, so it degrades the same way the signal does
/// rather than leaving a plausible-looking address on the glass after the
/// network has gone. [`wait_for_ip`] is not the writer, deliberately: it
/// returns after the first lease and would never see a renewal that changed
/// the address.
pub fn ip_v4() -> Option<Ipv4Addr> {
    match IP_V4.load(Ordering::Relaxed) {
        IP_NONE => None,
        bits => Some(Ipv4Addr::from_bits(bits)),
    }
}

/// Waits for the Wi-Fi link to drop, like [`WifiController::wait_for_disconnect_async`], but
/// stamps the net watchdog heartbeat every [`NET_HEARTBEAT_INTERVAL`] while waiting. See the
/// module docs for why a healthy, idle connection otherwise never revisits a checkpoint.
async fn wait_for_disconnect_with_heartbeat(
    controller: &WifiController<'static>,
    stack: &Stack<'static>,
) -> Result<DisconnectedStationInfo, WifiError> {
    loop {
        wdt::stamp_net();
        // Free to take here and nowhere else: this is the only place the
        // controller sits idle with a live station link. Any error (including
        // the "not a station" one) reads as no signal rather than as a stale
        // number.
        RSSI_DBM.store(controller.rssi().unwrap_or(RSSI_NONE), Ordering::Relaxed);
        // Cheap: `config_v4` copies the stack's current configuration out from
        // behind its own lock. Up to one heartbeat behind the lease, which is
        // fresher than anything that reads it.
        IP_V4.store(
            stack
                .config_v4()
                .map_or(IP_NONE, |config| config.address.address().to_bits()),
            Ordering::Relaxed,
        );
        match select(
            controller.wait_for_disconnect_async(),
            Timer::after(NET_HEARTBEAT_INTERVAL),
        )
        .await
        {
            Either::First(result) => {
                RSSI_DBM.store(RSSI_NONE, Ordering::Relaxed);
                IP_V4.store(IP_NONE, Ordering::Relaxed);
                return result;
            }
            Either::Second(()) => continue,
        }
    }
}

/// Drives the `embassy-net` stack's packet processing. Must run for as long as the stack is
/// used.
#[embassy_executor::task]
async fn net_task(mut runner: Runner<'static, wifi::Interface<'static>>) {
    runner.run().await
}
