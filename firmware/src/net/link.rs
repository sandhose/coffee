//! The station link supervisor: [`connection_task`], the switch to the setup
//! access point, and the RSSI, IPv4, IPv6 and interface configuration readings
//! taken while the link is up.

use core::cell::RefCell;
use core::net::Ipv4Addr;
use core::sync::atomic::{AtomicI32, AtomicU8, AtomicU32, Ordering};

use coffee_core::render::{IpInfo, MAX_DNS, NetInfo, WifiInfo};
use critical_section::Mutex;
use defmt::{info, warn};
use embassy_futures::select::{Either, select};
use embassy_net::{HardwareAddress, Stack};
use embassy_time::{Duration, Instant, Timer};
use esp_radio::wifi::sta::{ConnectedInfo, DisconnectedInfo};
use esp_radio::wifi::{WifiController, WifiError};

use super::ap::{
    AP_ADDRESS, PROVISIONING_AFTER, Provisioning, ap_ssid, entered_provisioning, provisioning,
    provisioning_config,
};
#[cfg(doc)]
use super::wait_for_ip;
use super::{WifiConfig, link_local_address, station_config};
use crate::status::SystemStatus;
use crate::{observe, ota, wdt};

/// Keeps the Wi-Fi station connected: configures the connection, connects, and reconnects with
/// exponential backoff whenever it drops.
///
/// Only a link that has held for [`STABLE_LINK`] resets the backoff. A shorter one counts as a
/// failed connect, so an AP that accepts and then deauthenticates us within seconds (a flapping
/// mesh node, a full association table, a WPA handshake the far side gives up on) cannot make
/// the loop spin.
///
/// This loop also measures runs of failed connects, and is therefore where
/// the setup access point is brought up: once one run has lasted [`PROVISIONING_AFTER`] the
/// controller moves to `AccessPointStation` and the loop carries on retrying the station beside
/// the hotspot. See the `net` module docs for why that switch is safe here and nowhere else.
#[embassy_executor::task]
pub(super) async fn connection_task(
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
                // The association itself ends the failure run, however long the link
                // lasts (see `PROVISIONING_AFTER`).
                failing_since = None;
                let up_since = Instant::now();
                let wifi = wifi_info(&connected, &stack);

                // Block here until the link drops, then loop back around to reconnect. See the
                // `net` module docs for why this stamps the watchdog heartbeat periodically rather
                // than just once.
                match hold_link(&controller, &stack, wifi).await {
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
                observe::status(SystemStatus::WifiDown);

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
                observe::status(SystemStatus::WifiDown);
                true
            }
        };

        if back_off {
            // The threshold is measured from the run's first failure, so this records rather
            // than overwrites.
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
/// Only ever reached with no association to lose: see the `net` module docs.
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
pub(super) fn start_access_point(controller: &mut WifiController<'static>, config: &WifiConfig) {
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
        // After the call: the panel must never claim a hotspot the radio refused.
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
pub(super) fn apply_tx_power(controller: &mut WifiController<'static>) {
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
pub(super) const STABLE_LINK: Duration = Duration::from_secs(30);

/// Cadence at which [`wait_for_disconnect_with_heartbeat`] re-stamps
/// [`wdt::stamp_net`] while the link sits connected and idle. Comfortably
/// inside `wdt::NET_GRACE_SECS`.
const NET_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);

/// Sentinel for "no reading": the link is down, or the controller refused.
///
/// A sentinel rather than an `Option` in a mutex because the only writer is
/// [`wait_for_disconnect_with_heartbeat`] and the readers (the display task and
/// the `/metrics` render) only load it — one `i32` of shared state does not need
/// a lock, and `i32::MIN` is not a dBm figure any radio will ever report.
const RSSI_NONE: i32 = i32::MIN;

/// Last RSSI reading of the station link, in dBm (see [`rssi_dbm`]).
static RSSI_DBM: AtomicI32 = AtomicI32::new(RSSI_NONE);

/// Signal strength of the Wi-Fi link in dBm, or `None` while it is down.
///
/// Sampled every [`NET_HEARTBEAT_INTERVAL`] from the connection manager, which
/// is the one task holding the [`WifiController`] — `esp_radio` only exposes
/// the figure through it, and it is the reason this reading exists at all
/// rather than the display inventing bars from "the link is up". Also exposed
/// as `jura_wifi_rssi_dbm` (see `crate::metrics`).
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
/// IPv4 only, because IPv4 is the primary path (see the `net` module docs): it is
/// what the DHCP reservation, the router's client list and the scrape config
/// are built on, and it is the one a person standing at the board would type.
///
/// Sampled every [`NET_HEARTBEAT_INTERVAL`] alongside [`rssi_dbm`] and cleared
/// the moment the link drops, so it degrades the same way the signal does
/// rather than leaving a plausible-looking address on the glass after the
/// network has gone. [`wait_for_ip`] is not the writer: it
/// returns after the first lease and would never see a renewal that changed
/// the address.
pub fn ip_v4() -> Option<Ipv4Addr> {
    match IP_V4.load(Ordering::Relaxed) {
        IP_NONE => None,
        bits => Some(Ipv4Addr::from_bits(bits)),
    }
}

/// The station's IPv6 configuration, as [`ipv6_state`] reports it.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Ipv6State {
    /// The stack has a global (SLAAC) address.
    pub global_address: bool,
    /// The stack has an IPv6 default route, i.e. `config_v6()` has a gateway.
    pub default_route: bool,
}

/// [`IPV6`] bit: the stack has a global address.
const IPV6_ADDRESS: u8 = 1 << 0;
/// [`IPV6`] bit: the stack has an IPv6 default route.
const IPV6_ROUTE: u8 = 1 << 1;

/// Last IPv6 reading of the station link, as [`IPV6_ADDRESS`] and [`IPV6_ROUTE`] bits.
static IPV6: AtomicU8 = AtomicU8::new(0);

/// Whether the station has a global IPv6 address and an IPv6 default route.
///
/// Sampled every [`NET_HEARTBEAT_INTERVAL`] alongside [`ip_v4`] and cleared
/// when the link drops. embassy-net copies smoltcp's default IPv6 route into
/// `config_v6().gateway` at each SLAAC update. smoltcp removes that route on a
/// router advertisement with router lifetime 0, and when the router lifetime
/// runs out, which an outage of the link can outlast since no solicitation is
/// sent on reassociation. An address with no route and neither cause means the
/// stack failed to install it (smoltcp-rs/smoltcp#1191, patched in vendor/smoltcp).
pub fn ipv6_state() -> Ipv6State {
    let bits = IPV6.load(Ordering::Relaxed);
    Ipv6State {
        global_address: bits & IPV6_ADDRESS != 0,
        default_route: bits & IPV6_ROUTE != 0,
    }
}

/// Last configuration reading of the station link (see [`net_info`]).
static NET_INFO: Mutex<RefCell<NetInfo>> = Mutex::new(RefCell::new(NetInfo {
    wifi: None,
    ipv4: None,
    ipv6: None,
}));

/// The station's association and negotiated addresses, for the `jura_*_info`
/// series.
///
/// Sampled every [`NET_HEARTBEAT_INTERVAL`] alongside [`ip_v4`] and reset to
/// all `None` when the link drops.
pub fn net_info() -> NetInfo {
    critical_section::with(|cs| *NET_INFO.borrow_ref(cs))
}

/// The association facts [`connect_async`](WifiController::connect_async)
/// returned, with the station's MAC and link-local address beside them.
///
/// The SSID is the one the association reports, which esp-radio cuts at the
/// first byte that is not UTF-8.
fn wifi_info(connected: &ConnectedInfo, stack: &Stack<'static>) -> WifiInfo {
    let mac = match stack.hardware_address() {
        HardwareAddress::Ethernet(mac) => mac.0,
        // The other variants exist only when smoltcp is built with another medium.
        #[allow(unreachable_patterns)]
        _ => [0; 6],
    };
    WifiInfo::new(
        connected.ssid.as_str().as_bytes(),
        connected.bssid,
        connected.channel,
        mac,
        link_local_address(stack).map(|cidr| cidr.address()),
    )
}

/// A resolver list as [`IpInfo::dns`] holds it.
fn dns<A: Copy>(servers: &[A]) -> [Option<A>; MAX_DNS] {
    let mut out = [None; MAX_DNS];
    for (slot, server) in out.iter_mut().zip(servers) {
        *slot = Some(*server);
    }
    out
}

/// Waits for the Wi-Fi link to drop — and, while the setup access point is up, asks for a
/// reboot as soon as the link has *held* for [`STABLE_LINK`].
///
/// That is the second of provisioning's two exits (the first is the form saving credentials).
/// It has to be measured here rather than after the fact, in [`connection_task`]'s `held`
/// branch, because a link that recovers and then stays up never reaches that branch at all.
///
/// A reboot rather than another `set_config` back to station-only: provisioning is one-way by
/// design (see the `net` module docs), and a boot is also what puts a freshly stored hostname or
/// token into effect.
async fn hold_link(
    controller: &WifiController<'static>,
    stack: &Stack<'static>,
    wifi: WifiInfo,
) -> Result<DisconnectedInfo, WifiError> {
    if provisioning().is_none() {
        return wait_for_disconnect_with_heartbeat(controller, stack, wifi).await;
    }

    match select(
        wait_for_disconnect_with_heartbeat(controller, stack, wifi),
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
            // The reset lands in `ota::RESET_DELAY`; the ordinary wait keeps the watchdog
            // stamped until then.
            wait_for_disconnect_with_heartbeat(controller, stack, wifi).await
        }
    }
}

/// Waits for the Wi-Fi link to drop, like [`WifiController::wait_for_disconnect_async`], but
/// stamps the net watchdog heartbeat every [`NET_HEARTBEAT_INTERVAL`] while waiting. See the
/// `net` module docs for why a healthy, idle connection otherwise never revisits a checkpoint.
pub(super) async fn wait_for_disconnect_with_heartbeat(
    controller: &WifiController<'static>,
    stack: &Stack<'static>,
    wifi: WifiInfo,
) -> Result<DisconnectedInfo, WifiError> {
    loop {
        wdt::stamp_net();
        // Free to take here and nowhere else: this is the only place the
        // controller sits idle with a live station link. Any error (including
        // the "not a station" one) reads as no signal rather than as a stale
        // number.
        RSSI_DBM.store(controller.rssi().unwrap_or(RSSI_NONE), Ordering::Relaxed);
        // Cheap: `config_v4` and `config_v6` copy the stack's current
        // configuration out from behind its own lock. Up to one heartbeat
        // behind the lease, which is fresher than anything that reads it.
        let v4 = stack.config_v4();
        let v6 = stack.config_v6();
        IP_V4.store(
            v4.as_ref()
                .map_or(IP_NONE, |config| config.address.address().to_bits()),
            Ordering::Relaxed,
        );
        let ipv6 = match &v6 {
            None => 0,
            Some(config) if config.gateway.is_none() => IPV6_ADDRESS,
            Some(_) => IPV6_ADDRESS | IPV6_ROUTE,
        };
        IPV6.store(ipv6, Ordering::Relaxed);
        let net = NetInfo {
            wifi: Some(wifi),
            ipv4: v4.map(|config| IpInfo {
                address: config.address.address(),
                prefix_len: config.address.prefix_len(),
                gateway: config.gateway,
                dns: dns(&config.dns_servers),
            }),
            ipv6: v6.map(|config| IpInfo {
                address: config.address.address(),
                prefix_len: config.address.prefix_len(),
                gateway: config.gateway,
                dns: dns(&config.dns_servers),
            }),
        };
        critical_section::with(|cs| *NET_INFO.borrow_ref_mut(cs) = net);
        match select(
            controller.wait_for_disconnect_async(),
            Timer::after(NET_HEARTBEAT_INTERVAL),
        )
        .await
        {
            Either::First(result) => {
                RSSI_DBM.store(RSSI_NONE, Ordering::Relaxed);
                IP_V4.store(IP_NONE, Ordering::Relaxed);
                IPV6.store(0, Ordering::Relaxed);
                critical_section::with(|cs| *NET_INFO.borrow_ref_mut(cs) = NetInfo::default());
                return result;
            }
            Either::Second(()) => continue,
        }
    }
}
