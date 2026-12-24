//! Wi-Fi station bring-up and `embassy-net` networking for the coffee-machine firmware.
//!
//! This module owns everything needed to get from a freshly-created
//! [`esp_radio::wifi::WifiController`] and its two [`esp_radio::wifi::Interface`]s to a running,
//! DHCP-configured [`embassy_net::Stack`]:
//!
//! - [`WifiConfig`] holds the SSID/password, taken from [`crate::config`].
//! - [`start`] configures the radio, builds the station and access-point `embassy-net` stacks,
//!   and spawns the background tasks that keep them alive (Wi-Fi connect/reconnect, and the
//!   packet-processing runners).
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
//! reachable over either family, but IPv4 is the primary path: it is what the DHCP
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
//! # Credentials
//!
//! The credentials and the hostname come from [`crate::config`], i.e. from the `nvs` partition
//! only. They get there through the setup form (PROVISIONING.md) or over HTTP:
//!
//! ```sh
//! ./config.sh set wifi_ssid MyNetwork wifi_password secret && ./config.sh reboot
//! ```
//!
//! With nothing stored, [`WifiConfig::from_config`] returns `None` and [`start`] brings up the
//! setup access point below instead of a station, so that "which network?" can be answered at
//! the machine rather than only over `POST /config`. `firmware::config::load` must have run
//! before [`start`] is called.
//!
//! # TODOs / known limitations
//!
//! - Only WPA2-Personal (or open, if `password` is empty) is supported. WPA2/3-Enterprise
//!   (`AuthenticationMethod::Wpa2Enterprise`) would need `esp_radio::wifi::sta::eap` and is not
//!   wired up here.
//! - The DHCPv4 random seed is derived from [`esp_hal::rng::Rng`], which is a decent HWRNG on
//!   the C6 but not a CSPRNG; fine for smoltcp's local-port/DHCP-transaction-id randomization,
//!   not something to rely on for anything security-sensitive.
//! - Power-save is left at whatever `WifiController::new` defaults to
//!   (`PowerSaveMode::None`). Since this firmware runs Wi-Fi + BLE concurrently (`coex`
//!   feature), enabling `PowerSaveMode::Minimum` via `controller.set_power_saving(..)` before
//!   connecting is worth revisiting if BLE needs more airtime.
//! - Reconnect backoff below is a simple fixed-cap exponential backoff (1s -> 30s); it does not
//!   distinguish between "AP not found", "wrong password", etc. (see [`esp_radio::wifi::WifiError`]
//!   / [`esp_radio::wifi::DisconnectReason`]), so a persistently wrong password will retry
//!   forever instead of giving up.
//!
//! # DNS
//!
//! `embassy-net`'s `"dns"` feature is on for [`crate::clock`]'s `pool.ntp.org` lookup, at the
//! cost of a socket slot (see [`SOCKET_COUNT`]). The edge-net dependencies in
//! `firmware/Cargo.toml` list their features one by one so mDNS or HTTP cannot change that
//! implicitly.
//!
//! # Watchdog liveness
//!
//! [`connection_task`] stamps [`crate::wdt::stamp_net`] once per (re)connect
//! attempt, but a healthy, idle connection can sit inside
//! `wait_for_disconnect_async` for hours with no natural checkpoint to stamp
//! from — so [`wait_for_disconnect_with_heartbeat`] races that wait against a
//! periodic timer and re-stamps on every tick without actually giving up on
//! the wait. Recreating the `wait_for_disconnect_async` future on every tick
//! can miss a disconnect that lands between two polls; that window is
//! accepted as negligible.
//!
//! # The setup access point
//!
//! A board that cannot join a network is not a board somebody can configure
//! over `POST /config`, so this module also owns the way out of that: a
//! WPA2 softAP called `<hostname>-setup`, a second `embassy-net` stack over
//! [`Interface::access_point`], and a one-way switch ([`provisioning`]) the
//! panel, the setup server and the AP-side mDNS responder all read.
//! PROVISIONING.md has the overall design; these docs cover the radio part.
//!
//! The access point is only ever brought up when there is no association to
//! protect. [`WifiController::set_config`] stops and restarts the Wi-Fi
//! driver whenever the mode changes, so switching a healthy station to
//! `AccessPointStation` would drop the very link it is meant to rescue. Hence
//! exactly two entry points:
//!
//! - No credentials at all ([`start`]'s `None` arm): there is no station
//!   to disturb, so the AP goes up at boot, in plain
//!   [`wifi::Config::AccessPoint`] mode.
//! - Credentials that do not work ([`connection_task`]): after
//!   [`PROVISIONING_AFTER`] of consecutive failures the controller is moved
//!   to [`wifi::Config::AccessPointStation`], and the same loop keeps
//!   retrying the station afterwards, because by then the stop/start dropped
//!   nothing that was alive.
//!
//! It is one-way until reboot: [`PROVISIONING`] is written exactly once,
//! by [`entered_provisioning`], which is the only writer and refuses a second
//! value. There are two ways back to an ordinary station, and both are a boot
//! — the form saving credentials, and the station coming back on its own (a
//! link that holds [`STABLE_LINK`] while provisioning asks
//! [`crate::ota::request_reset`] for a restart). Tearing the AP down with
//! another `set_config` would mean a third mode change under a live BLE
//! session for no gain.
//!
//! BLE keeps running throughout — `esp-radio`'s `coex` feature supports
//! BLE + AP + STA on this chip — so the machine-polling loop is not paused and
//! the panel has no "stats paused" line to print.
//!
//! # System status
//!
//! [`connection_task`] calls [`crate::observe::status`] with
//! [`crate::status::SystemStatus::WifiDown`] whenever the link is down
//! (disconnected or a connect attempt failed). There is no matching clear on
//! reconnect: the BLE app loop ([`crate::ble::app`]) sets its own status
//! (`Scanning`, `Connecting`, `Connected`, ...) at each of its transitions,
//! and a clear here would race it.
//!
//! [`start`] sets the same status once, up front, when `config` is `None`:
//! there is no `connection_task` running in that case to ever set it, and a
//! station that was never brought up is exactly as "down" as one that failed
//! to associate.

#[cfg(doc)]
use embassy_net::Stack;
use esp_radio::wifi::sta::StationConfig;
use esp_radio::wifi::{self, AuthenticationMethodConfig, Password, Ssid};
#[cfg(doc)]
use esp_radio::wifi::{Interface, WifiController};

mod address;
mod ap;
mod link;
mod ra;
mod stack;

pub use address::{link_local_address, log_address, wait_for_ip, wait_ipv4};
pub(crate) use ap::provisioning_receiver;
pub use ap::{
    AP_ADDRESS, AP_PASSPHRASE, AP_URL, Provisioning, ap_ssid, provisioning, provisioning_active,
};
#[cfg(doc)]
use ap::{PROVISIONING, PROVISIONING_AFTER, entered_provisioning, provisioning_config};
pub use link::{Ipv6State, ip_v4, ipv6_state, net_info, rssi_dbm};
#[cfg(doc)]
use link::{STABLE_LINK, connection_task, wait_for_disconnect_with_heartbeat};
pub use ra::router_advertisements;
#[cfg(doc)]
use stack::net_config;
pub use stack::{Stacks, start};

/// Acceptor tasks, queue depth, and the peak number of live TCP sockets of the metrics server
/// ([`crate::http`]) — `edge-http` uses one number for all three.
///
/// Eight (the crate's own default) buys the accept backlog smoltcp does not have: five
/// connections can sit queued while [`crate::http::WORKERS`] are being served, so a browser
/// burst is delayed rather than refused. The cost is a receive and a transmit buffer of `.bss`
/// and one `embassy-net` socket slot, per slot.
///
/// Must be at least [`crate::http::WORKERS`], otherwise the queue cannot decouple anything.
pub const HTTP_SOCKETS: usize = 8;

/// As [`HTTP_SOCKETS`], for the setup portal ([`crate::provisioning`]) on the softAP stack.
///
/// The audience is one phone loading one page, and the burst to absorb is the two or three
/// parallel connections a captive-portal sheet opens for a page it expects to have assets.
pub const SETUP_SOCKETS: usize = 4;

/// Number of `embassy-net` socket slots to provision.
///
/// `TcpSocket::new` panics ("adding a socket to a full SocketSet") if the pool is exhausted,
/// so this must cover the *peak* number of simultaneously live sockets, not the average:
///
/// - 1 for the DHCPv4 lease, used internally by the stack.
/// - [`HTTP_SOCKETS`] for the metrics server. That is the whole HTTP budget, not
///   `HTTP_SOCKETS + WORKERS`: `edge-http`'s socket queue runs one acceptor per queue slot and
///   re-arms an acceptor only after the worker that took *its* socket has finished with it, so
///   each slot owns at most one socket at a time (accepting, queued, or being served).
///   `edge-nal-embassy` creates the `embassy_net::tcp::TcpSocket` inside `accept()` and drops it
///   when the worker is done, and `embassy-net`'s `Drop` removes the socket from the `SocketSet`
///   outright (no lingering TIME-WAIT slot), so "owned" and "holding a slot" coincide.
/// - 1 for the mDNS responder's UDP socket ([`crate::mdns::respond`]).
/// - 1 for the DNS resolver. Not ours to create or skip: `embassy_net::new` adds a
///   `dns::Socket` to the `SocketSet` unconditionally when the `dns` feature is on, and that
///   feature is on so [`crate::clock`] can resolve `pool.ntp.org` (see `firmware/Cargo.toml`).
/// - 1 for the coffee-log pusher's TCP socket ([`crate::push`]), held while it has something
///   to send.
/// - 1 for the SNTP client's UDP socket ([`crate::clock::sync`]). Held only for the seconds a
///   query takes — `embassy-net`'s `Drop` removes it from the `SocketSet` outright — but the
///   pool has to cover the peak, and a query can overlap an mDNS answer and a scrape.
///
/// IPv6 adds nothing here: SLAAC is a state machine inside smoltcp's `Interface` (router
/// solicitations and advertisements are ICMPv6, dispatched by the interface itself), not a
/// socket like the DHCPv4 client is, and the metrics listener serves both families from the
/// same wildcard-bound sockets (see [`crate::http`]).
const SOCKET_COUNT: usize = 1 + HTTP_SOCKETS + 1 + 1 + 1 + 1;

/// The name this board goes by on the network.
///
/// Used twice: as the DHCP client hostname (option 12, see [`start`]) and as the mDNS name
/// [`crate::mdns`] answers to, i.e. `<hostname>.local`. Always a plain lowercase DNS label —
/// both uses want one, mDNS is case-insensitive but not punctuation-tolerant, and
/// [`crate::config`] validates that on the way in.
///
/// The value is [`crate::config`]'s: from flash when configured,
/// [`crate::config::DEFAULT_HOSTNAME`] (`"coffee"`) otherwise. It never changes while the
/// firmware runs, so callers may cache it.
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
    /// partition — the only place credentials ever come from (see [`crate::config`] and
    /// CONFIG.md).
    ///
    /// `None` when [`crate::config::wifi_ssid`] is `None` — nothing has ever said which
    /// network to join, and [`start`] takes that as the instruction to skip station bring-up
    /// entirely rather than to associate with a network that does not exist. An SSID with no
    /// matching password collapses to an empty one, i.e. an open network.
    ///
    /// Must be called after `firmware::config::load`; before it, this is `None` unconditionally.
    pub fn from_config() -> Option<Self> {
        Some(Self {
            ssid: crate::config::wifi_ssid()?,
            password: crate::config::wifi_password().unwrap_or(""),
        })
    }
}

/// Builds the `esp-radio` station settings for the given credentials.
///
/// Uses [`AuthenticationMethodConfig::Open`] when `password` is empty, and
/// [`AuthenticationMethodConfig::Wpa2Personal`] otherwise.
///
/// The settings and the [`wifi::Config`] wrapping them are separate functions
/// because the station appears in two different modes: on its own, and beside
/// the setup access point (see [`provisioning_config`]).
fn station_settings(config: &WifiConfig) -> StationConfig {
    // Neither conversion can fail: `crate::config` caps `wifi_ssid` at 32 bytes and
    // `wifi_password` at 64, exactly the lengths `Ssid` and `Password` accept.
    let ssid = Ssid::try_from(config.ssid).expect("config caps wifi_ssid at 32 bytes");
    let authentication = if config.password.is_empty() {
        AuthenticationMethodConfig::Open
    } else {
        AuthenticationMethodConfig::Wpa2Personal(
            Password::try_from(config.password).expect("config caps wifi_password at 64 bytes"),
        )
    };

    StationConfig::default()
        .with_ssid(ssid)
        .with_authentication(authentication)
}

/// [`station_settings`] as a whole-radio configuration: station only.
fn station_config(config: &WifiConfig) -> wifi::Config {
    wifi::Config::Station(station_settings(config))
}
