//! Wi-Fi station bring-up and `embassy-net` networking for the coffee-machine firmware.
//!
//! This module owns everything needed to get from a freshly-created
//! [`esp_radio::wifi::WifiController`] and its two [`esp_radio::wifi::Interface`]s to a running,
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
//! let mut _wifi_controller =
//!     esp_radio::wifi::WifiController::new(peripherals.WIFI, Default::default())
//!         .expect("Failed to initialize Wi-Fi controller");
//! ```
//!
//! with:
//!
//! ```rust,ignore
//! let wifi_controller =
//!     esp_radio::wifi::WifiController::new(peripherals.WIFI, Default::default())
//!         .expect("Failed to initialize Wi-Fi controller");
//!
//! let stacks = firmware::net::start(
//!     &spawner,
//!     wifi_controller,
//!     esp_radio::wifi::Interface::station(),
//!     esp_radio::wifi::Interface::access_point(),
//!     firmware::net::WifiConfig::from_config(),
//! )
//! .await;
//! firmware::net::wait_for_ip(&stacks.station).await;
//! ```
//!
//! The credentials and the hostname come from [`crate::config`], i.e. from the `nvs` partition
//! and from nowhere else — no build bakes an SSID in any more. They get there through the setup
//! form (PROVISIONING.md) or over HTTP:
//!
//! ```sh
//! ./config.sh set wifi_ssid MyNetwork wifi_password secret && ./config.sh reboot
//! ```
//!
//! With nothing stored, [`WifiConfig::from_config`] returns `None` and [`start`] never brings up
//! a station at all — no association attempt, no `connection_task`. What it brings up instead is
//! the setup access point below, so that "which network?" is a question the board can be asked
//! at the machine rather than only over `POST /config`.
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
//! - Power-save is left at whatever `WifiController::new` defaults to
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
//! # The setup access point
//!
//! A board that cannot join a network is not a board somebody can configure
//! over `POST /config`, so this module also owns the way *out* of that: a
//! WPA2 softAP called `<hostname>-setup`, a second `embassy-net` stack over
//! [`Interface::access_point`], and a one-way switch ([`provisioning`]) the
//! panel, the setup server and the AP-side mDNS responder all read. The whole
//! design is PROVISIONING.md; what belongs in these docs is the radio part of
//! it.
//!
//! **The access point is only ever brought up when there is no association to
//! protect.** [`WifiController::set_config`] stops and restarts the Wi-Fi
//! driver whenever the *mode* changes, so switching a healthy station to
//! `AccessPointStation` would drop the very link it is meant to rescue. Hence
//! exactly two entry points, and no others:
//!
//! - **No credentials at all** ([`start`]'s `None` arm): there is no station
//!   to disturb, so the AP goes up at boot, in plain
//!   [`wifi::Config::AccessPoint`] mode.
//! - **Credentials that do not work** ([`connection_task`]): after
//!   [`PROVISIONING_AFTER`] of *consecutive* failures the controller is moved
//!   to [`wifi::Config::AccessPointStation`] — and the same loop keeps
//!   retrying the station afterwards, because by then the stop/start dropped
//!   nothing that was alive.
//!
//! It is **one-way until reboot**: [`PROVISIONING`] is written exactly once,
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
    Config as NetConfig, ConfigV6, DhcpConfig, Ipv4Cidr, Ipv6Cidr, Runner, Stack, StackResources,
    StaticConfigV4,
};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::watch::{self, Watch};
use embassy_time::{Duration, Instant, Timer};
use esp_hal::rng::Rng;
use esp_radio::wifi::ap::AccessPointConfig;
use esp_radio::wifi::sta::DisconnectedInfo;
use esp_radio::wifi::sta::StationConfig;
use esp_radio::wifi::{
    self, AuthenticationMethodConfig, Interface, Password, Ssid, WifiController, WifiError,
};
use heapless::String as HeaplessString;
use static_cell::StaticCell;

use crate::status::{self, SystemStatus};
use crate::{ota, wdt};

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
///
/// IPv6 adds nothing here: SLAAC is a state machine inside smoltcp's `Interface` (router
/// solicitations and advertisements are ICMPv6, dispatched by the interface itself), not a
/// socket like the DHCPv4 client is, and the metrics listener serves both families from the
/// same wildcard-bound sockets (see [`crate::http`]).
const SOCKET_COUNT: usize = 1 + crate::http::SOCKET_QUEUE + 1 + 1 + 1;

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
    /// partition — the only place credentials ever come from (see [`crate::config`] and
    /// CONFIG.md).
    ///
    /// `None` when [`crate::config::wifi_ssid`] is `None` — nothing has ever said which
    /// network to join, and [`start`] takes that as the instruction to skip station bring-up
    /// entirely rather than to associate with a network that does not exist. An SSID with no
    /// matching password collapses to an empty one, i.e. an open network, exactly as it always
    /// has.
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

// -- the setup access point --------------------------------------------------

/// Why the board is running its setup access point.
///
/// Both variants are shown on the panel, in those words, because "there is a
/// hotspot" is only half the fact somebody standing at the machine needs: the
/// remedy for a board that was never configured and the remedy for a board
/// whose network moved are different (PROVISIONING.md).
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Provisioning {
    /// Nothing anywhere — not flash, not the build — says which network to
    /// join, so there was never a station to bring up.
    NoCredentials,
    /// There are credentials and they have not worked for
    /// [`PROVISIONING_AFTER`]. The SSID being failed against is
    /// [`crate::config::wifi_ssid`].
    Unreachable,
}

/// How long a *run* of consecutive station failures has to last before the
/// setup access point comes up.
///
/// Elapsed time rather than a failure count, and five minutes rather than one:
/// a coworking-space power blip takes the AP away for a minute or two and must
/// not flip the board into a hotspot that nobody asked for. A count would have
/// been the wrong unit — [`connection_task`]'s backoff means "ten failures"
/// is anywhere between ten seconds and five minutes depending on where in the
/// 1 s -> 30 s ramp they fall.
///
/// What makes the run *consecutive* is that [`connection_task`] clears its
/// timer on **any** successful association, however short-lived — not only on
/// one that held [`STABLE_LINK`], which is a separate test with a separate job
/// (resetting the backoff).
///
/// That is deliberate, and it is a trade. A board whose SSID has moved or
/// whose passphrase is wrong never associates at all, so the hotspot still
/// comes up for exactly the boards it is meant for. The cost is that a network
/// which accepts the association and drops it a second later, forever, never
/// triggers provisioning — but that is a network having a bad day, not
/// credentials that do not work, and the alternative is worse: keyed on
/// [`STABLE_LINK`] instead, a marginal AP holding 20-29 s at a time would
/// accumulate one unbroken "failure" run, latch the board into provisioning,
/// and then reboot it the first time a link did hold 30 s — round and round.
const PROVISIONING_AFTER: Duration = Duration::from_secs(5 * 60);

/// Receiver slots on [`PROVISIONING`]: one per waiter that can be parked on it
/// at once.
///
/// Counted rather than rounded up. Four tasks take a slot through
/// [`provisioning_active`] and give it back the moment it resolves —
/// [`crate::provisioning::serve`], [`crate::provisioning::lease`],
/// [`crate::provisioning::hijack_dns`] and [`crate::mdns::respond_setup`] —
/// and the display task holds a fifth for its whole life
/// ([`provisioning_receiver`]), because its wait is one arm of a `select` it
/// re-enters on every pass. A sixth waiter would get `None` and say so rather
/// than silently missing the event.
const PROVISIONING_SLOTS: usize = 5;

/// Why the setup access point is up, once it is.
///
/// A [`Watch`] and **not** an `embassy_sync::once_lock::OnceLock`, which is
/// what this was: `OnceLock::get` is a documented busy-poll (it re-wakes its
/// own waker and returns `Pending`), so the five tasks parked here would have
/// pinned the executor at 100 % for the entire life of every board that never
/// provisions — which is all of them. A `Watch` registers a real waker.
///
/// The type no longer carries the one-way rule the `OnceLock` did, so the rule
/// is an invariant instead: [`entered_provisioning`] is the only writer, it is
/// the only place a [`watch::Sender`] is taken, and it refuses a second value.
/// Nothing else in the firmware may send here.
static PROVISIONING: Watch<CriticalSectionRawMutex, Provisioning, PROVISIONING_SLOTS> =
    Watch::new();

/// A subscription to [`PROVISIONING`], for a task that waits on it as part of
/// a `select` rather than once at start-up.
pub(crate) type ProvisioningReceiver =
    watch::Receiver<'static, CriticalSectionRawMutex, Provisioning, PROVISIONING_SLOTS>;

/// Why the setup access point is up, or `None` while the board is an ordinary
/// station. A plain non-blocking read, for the render path.
pub fn provisioning() -> Option<Provisioning> {
    PROVISIONING.try_get()
}

/// Takes one of the [`PROVISIONING_SLOTS`], for a caller that has to hold it
/// across many awaits. `None` once they are all taken.
///
/// [`provisioning_active`] is the one-shot form and is what four of the five
/// consumers want; this exists for [`crate::display`], whose wait is recreated
/// on every pass round its `select` and must therefore not acquire and release
/// a slot each time.
pub(crate) fn provisioning_receiver() -> Option<ProvisioningReceiver> {
    PROVISIONING.receiver()
}

/// Resolves when the setup access point comes up — immediately if it already
/// has.
///
/// What every AP-side task waits on before it binds anything: the softAP stack
/// has a *static* address, so `wait_ipv4` would return instantly on a stack
/// with no radio behind it.
///
/// The slot this takes is released as soon as the wait resolves, so the four
/// one-shot callers hold one only while they are parked.
pub async fn provisioning_active() -> Provisioning {
    match PROVISIONING.receiver() {
        // `get` resolves with the current value if there already is one, which
        // is what the no-credentials path needs: it enters provisioning inside
        // `start`, long before these tasks are polled.
        Some(mut receiver) => receiver.get().await,
        None => {
            // Waiting forever is the honest outcome — the alternative would be
            // polling — and the count above is what makes this unreachable.
            warn!("net: no provisioning receiver slot left; this task will never wake");
            core::future::pending().await
        }
    }
}

/// Records that the setup access point is up.
///
/// The one writer, and the whole of provisioning's one-way rule now that the
/// type does not carry it (see [`PROVISIONING`]): the first reason wins and a
/// second call is refused rather than overwriting it. Neither call site can
/// make one — both are one-shot and [`connection_task`]'s is guarded — so the
/// `warn!` is a tripwire, not a case to handle.
fn entered_provisioning(reason: Provisioning) {
    if let Some(already) = PROVISIONING.try_get() {
        warn!(
            "net: already provisioning ({:?}), ignoring {:?}",
            already, reason
        );
        return;
    }
    PROVISIONING.sender().send(reason);
}

/// What `-setup` is appended to [`crate::config::hostname`] to make the
/// hotspot's name: the default board answers as `coffee-setup`.
const AP_SSID_SUFFIX: &str = "-setup";

/// `esp_radio::wifi::Ssid`'s capacity, and the 802.11 maximum. Spelled out
/// because `Ssid::try_from` rejects anything longer, and the `expect` on it
/// below would then panic.
const AP_SSID_MAX: usize = 32;

/// The hotspot's WPA2 passphrase, printed on the glass as text and as a QR
/// code.
///
/// A compile-time constant, and not a secret in any strong sense: anyone who
/// can read it is standing at the machine, which is the same authorization
/// model the BOOT button has (PROVISIONING.md). WPA2 rather than an open
/// network only because phones nag about open ones.
///
/// Only `[a-z0-9-]`, deliberately: those are exactly the characters that need
/// no escaping in the `WIFI:` QR payload (see
/// [`coffee_core::setup::wifi_qr_payload`], which escapes anyway), so the
/// code stays short and the string stays typeable.
pub const AP_PASSPHRASE: &str = "pour-me-a-cup";

/// The address the board answers on while provisioning, and the gateway it
/// hands out.
///
/// `10.67.31.0/24` is picked to be unlikely to collide with whatever the phone
/// was on a moment ago; nothing routes between the two.
pub const AP_ADDRESS: Ipv4Addr = Ipv4Addr::new(10, 67, 31, 1);

/// The netmask that goes with [`AP_ADDRESS`].
const AP_PREFIX_LEN: u8 = 24;

/// [`AP_ADDRESS`] as the URL the panel's second QR code carries.
///
/// A literal IP rather than `http://coffee.local/`: Android's `.local`
/// resolution is unreliable and a literal address works with no services
/// running at all. The mDNS name is offered beside it, in small type, for the
/// devices that do resolve it.
pub const AP_URL: &str = "http://10.67.31.1/";

// `AP_URL` spells `AP_ADDRESS`. Two constants because neither `format!` nor
// `Ipv4Addr`'s `Display` exists at compile time, and one of them is on glass.
const _: () = {
    let octets = AP_ADDRESS.octets();
    assert!(
        octets[0] == 10 && octets[1] == 67 && octets[2] == 31 && octets[3] == 1,
        "AP_URL must spell AP_ADDRESS"
    );
};

/// The 2.4 GHz channel the hotspot beacons on while there is no station.
///
/// Fixed rather than scanned: with no association to coexist with there is
/// nothing to match, and 6 is one of the three non-overlapping channels. In
/// `AccessPointStation` mode the radio has one PHY, so the AP follows the
/// station's channel the moment it associates — that is not a conflict to
/// resolve, it is how a single-radio ApSta works.
const AP_CHANNEL: u8 = 6;

/// Stations the hotspot accepts at once. One phone is the use case; four
/// leaves room for a second person and a laptop without letting a busy café
/// fill the association table.
const AP_MAX_CONNECTIONS: u16 = 4;

/// The hotspot's SSID: [`crate::config::hostname`] plus [`AP_SSID_SUFFIX`].
///
/// Derived from the hostname rather than fixed so that two boards in one
/// kitchen are told apart on the phone's network list — which is also why the
/// *suffix* is what survives a hostname long enough to overflow
/// [`AP_SSID_MAX`]: a truncated `coffee-setu` reads as a typo, a truncated
/// hostname reads as a name.
pub fn ap_ssid() -> HeaplessString<AP_SSID_MAX> {
    let mut ssid = HeaplessString::new();
    let keep = AP_SSID_MAX - AP_SSID_SUFFIX.len();
    // Character by character rather than a slice, so a hostname that is not
    // the plain DNS label `config::check` enforces still cannot panic on a
    // byte index that is not a char boundary.
    for c in crate::config::hostname().chars() {
        if ssid.len() + c.len_utf8() > keep {
            break;
        }
        let _ = ssid.push(c);
    }
    // Infallible: `keep` is exactly what the suffix needs left over.
    let _ = ssid.push_str(AP_SSID_SUFFIX);
    ssid
}

/// The `esp-radio` settings for the hotspot.
fn access_point_settings() -> AccessPointConfig {
    let ssid = Ssid::try_from(ap_ssid().as_str()).expect("ap_ssid is at most 32 bytes");
    let password = Password::try_from(AP_PASSPHRASE).expect("AP_PASSPHRASE is under 64 bytes");
    AccessPointConfig::default()
        .with_ssid(ssid)
        .with_authentication(AuthenticationMethodConfig::Wpa2Personal(password))
        .with_channel(AP_CHANNEL)
        .with_max_connections(AP_MAX_CONNECTIONS)
}

/// The hotspot on its own — the mode a board with no credentials boots into.
fn access_point_config() -> wifi::Config {
    wifi::Config::AccessPoint(access_point_settings())
}

/// The hotspot *beside* the station — the mode a board with credentials that
/// do not work switches to, so that it keeps trying to join while somebody
/// stands at it with a phone.
fn provisioning_config(config: &WifiConfig) -> wifi::Config {
    wifi::Config::AccessPointStation(station_settings(config), access_point_settings())
}

/// Number of `embassy-net` socket slots to provision on the softAP stack.
///
/// Much smaller than [`SOCKET_COUNT`], because the AP serves one phone and a
/// four-route HTTP server rather than a LAN:
///
/// - [`crate::provisioning::SOCKET_QUEUE`] for the setup server, on the same
///   "one live socket per queue slot" arithmetic [`SOCKET_COUNT`] explains.
/// - 1 for the DHCP server's UDP socket ([`crate::provisioning::lease`]).
/// - 1 for the captive-portal DNS responder's
///   ([`crate::provisioning::hijack_dns`]).
/// - 1 for the AP-side mDNS responder's.
/// - 1 spare.
///
/// No DHCP *client* slot and no DNS resolver slot, unlike the station: this
/// stack is statically addressed (see [`ap_net_config`]) and never resolves
/// anything. The `dns` feature adds its socket to every stack all the same, so
/// the spare above is what covers it.
const AP_SOCKET_COUNT: usize = crate::provisioning::SOCKET_QUEUE + 1 + 1 + 1 + 1;

/// The softAP stack's configuration: one static IPv4 address, no IPv6.
///
/// Static because there is nobody to ask — this side *is* the DHCP server. The
/// gateway is the board itself, which is what makes a phone that "has no
/// internet" still route the setup page to us; the resolver list is empty here
/// because DHCP option 6 is the DHCP server's to send (see
/// [`crate::provisioning`]), not the interface's to hold.
///
/// No IPv6 at all: the station's dual stack exists because a LAN may prefer
/// it, and a two-minute hotspot serving one phone one form has nothing to gain
/// from a second family.
fn ap_net_config() -> NetConfig {
    NetConfig::ipv4_static(StaticConfigV4 {
        address: Ipv4Cidr::new(AP_ADDRESS, AP_PREFIX_LEN),
        gateway: Some(AP_ADDRESS),
        dns_servers: heapless::Vec::new(),
    })
}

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
fn net_config() -> NetConfig {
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

/// Logs the station's addresses once it has a lease, via [`wait_for_ip`].
///
/// Its own task so that a down or misconfigured network never delays anything
/// else.
#[embassy_executor::task]
pub async fn log_address(stack: Stack<'static>) {
    wait_for_ip(&stack).await;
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
///
/// That same test is what makes a *run* of failures countable, and this is therefore also where
/// the setup access point is brought up: once one run has lasted [`PROVISIONING_AFTER`] the
/// controller moves to `AccessPointStation` and the loop carries on retrying the station beside
/// the hotspot. See the module docs for why that switch is safe here and nowhere else.
#[embassy_executor::task]
async fn connection_task(
    mut controller: WifiController<'static>,
    config: WifiConfig,
    stack: Stack<'static>,
) {
    const INITIAL_BACKOFF_SECS: u64 = 1;
    const MAX_BACKOFF_SECS: u64 = 30;

    let mut backoff_secs = INITIAL_BACKOFF_SECS;
    // When the current run of consecutive *connect* failures began, or `None` while the
    // station is associating at all. Cleared on any `connect_async` success, which is a
    // weaker condition than the one that resets the backoff — see `PROVISIONING_AFTER`
    // for why the two tests differ.
    let mut failing_since: Option<Instant> = None;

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
                // The association itself ends the failure run, before anything asks how
                // long the link went on to last: a network that lets us in is not a
                // "which network?" problem, which is the only problem the setup access
                // point solves (see `PROVISIONING_AFTER`).
                failing_since = None;
                let up_since = Instant::now();

                // Block here until the link drops, then loop back around to reconnect. See the
                // module docs for why this stamps the watchdog heartbeat periodically rather
                // than just once.
                match hold_link(&controller, &stack).await {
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
                    // unrelated to the last connect attempt, so start over from 1 s. The
                    // failure run was already cleared by the association above.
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
            // The *first* failure of this run is what the threshold is measured from, so this
            // records rather than overwrites. A link that came up and did not hold lands here
            // too, but its run was cleared by the association a moment ago, so it can only
            // ever be one attempt long.
            let since = *failing_since.get_or_insert_with(Instant::now);
            if provisioning().is_none() && since.elapsed() >= PROVISIONING_AFTER {
                // Retried on every iteration until it takes, which is what a `set_config`
                // that failed needs: it leaves the radio stopped, and `start_access_point`
                // puts the station back before returning. `provisioning()` is what stops
                // this from running twice once it has worked.
                start_access_point(&mut controller, &config);
            }
            Timer::after(Duration::from_secs(backoff_secs)).await;
            backoff_secs = (backoff_secs * 2).min(MAX_BACKOFF_SECS);
        }
    }
}

/// Adds the setup access point beside the (failing) station.
///
/// Synchronous and quick — `set_config` stops the driver, applies both halves and starts it
/// again, all without awaiting — which matters because [`connection_task`] must not outlast
/// `wdt::NET_GRACE_SECS` between stamps.
///
/// Only ever reached with no association to lose: see the module docs.
///
/// # Failure
///
/// A failed `set_config` is not "nothing happened": esp-radio's own guard sets the mode to
/// `WIFI_MODE_NULL` and stops the driver on the way out, so what it leaves behind is a radio
/// that is neither an access point nor a station. Hence the second `set_config` here, which
/// puts the station back — and if *that* fails too there is nothing left to try from inside
/// this call, so it says so and returns. [`connection_task`] then fails its next
/// `connect_async` (there is no station to connect with), backs off, and comes straight back
/// here, which is the retry.
fn start_access_point(controller: &mut WifiController<'static>, config: &WifiConfig) {
    warn!(
        "net: {} has been unreachable for {=u64} s; bringing up the setup access point '{}' on \
         {} and carrying on retrying",
        config.ssid,
        PROVISIONING_AFTER.as_secs(),
        ap_ssid().as_str(),
        AP_ADDRESS
    );
    let Err(e) = controller.set_config(&provisioning_config(config)) else {
        apply_tx_power(controller);
        // Deliberately after the call: the panel must never claim a hotspot the radio refused.
        entered_provisioning(Provisioning::Unreachable);
        return;
    };

    warn!(
        "net: could not add the setup access point: {:?}; the radio is stopped and in no mode \
         at all, putting the station back",
        e
    );
    match controller.set_config(&station_config(config)) {
        Ok(()) => {
            apply_tx_power(controller);
            warn!("net: station restored, retrying the access point after the next backoff")
        }
        Err(e) => warn!(
            "net: could not restore the station either: {:?}; the radio is down until the next \
             attempt (BLE is unaffected)",
            e
        ),
    }
}

/// Maximum Wi-Fi TX power in 0.25 dBm units: 20 dBm, the PHY init data limit ESP-IDF runs at.
///
/// `WifiController::new` caps the power at 20 units (5 dBm), too low for the station's frames to
/// reach the access point reliably. The cap only applies to a started driver, and `set_config`
/// restarts the driver on a mode change, so it is applied after every successful `set_config`.
pub(crate) const MAX_TX_POWER: i8 = 80;

/// Applies [`MAX_TX_POWER`]. A refusal is logged and leaves the radio at whatever cap it had.
fn apply_tx_power(controller: &mut WifiController<'static>) {
    if let Err(e) = controller.set_max_tx_power(MAX_TX_POWER) {
        warn!("net: could not set the Wi-Fi TX power: {:?}", e);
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

/// Waits for the Wi-Fi link to drop — and, while the setup access point is up, asks for a
/// reboot as soon as the link has *held* for [`STABLE_LINK`].
///
/// That is the second of provisioning's two exits (the first is the form saving credentials).
/// It has to be measured here rather than after the fact, in [`connection_task`]'s `held`
/// branch, because a link that recovers and then stays up never reaches that branch at all —
/// which is precisely the case worth reacting to.
///
/// A reboot rather than another `set_config` back to station-only: provisioning is one-way by
/// design (see the module docs), and a boot is also what puts a freshly stored hostname or
/// token into effect.
async fn hold_link(
    controller: &WifiController<'static>,
    stack: &Stack<'static>,
) -> Result<DisconnectedInfo, WifiError> {
    if provisioning().is_none() {
        return wait_for_disconnect_with_heartbeat(controller, stack).await;
    }

    match select(
        wait_for_disconnect_with_heartbeat(controller, stack),
        Timer::after(STABLE_LINK),
    )
    .await
    {
        Either::First(result) => result,
        Either::Second(()) => {
            info!(
                "net: the station has been back for {=u64} s while provisioning; rebooting out \
                 of setup mode",
                STABLE_LINK.as_secs()
            );
            ota::request_reset("wifi recovered during provisioning");
            // The reset lands in `ota::RESET_DELAY`. Going back into the ordinary wait is what
            // keeps the watchdog stamped until it does — the disconnect future dropped above
            // could have missed an event in that window, which is the same trade the module
            // docs already accept for the heartbeat's own recreation of it, once instead of
            // every five seconds.
            wait_for_disconnect_with_heartbeat(controller, stack).await
        }
    }
}

/// Waits for the Wi-Fi link to drop, like [`WifiController::wait_for_disconnect_async`], but
/// stamps the net watchdog heartbeat every [`NET_HEARTBEAT_INTERVAL`] while waiting. See the
/// module docs for why a healthy, idle connection otherwise never revisits a checkpoint.
async fn wait_for_disconnect_with_heartbeat(
    controller: &WifiController<'static>,
    stack: &Stack<'static>,
) -> Result<DisconnectedInfo, WifiError> {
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
