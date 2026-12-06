//! The setup access point: the provisioning watch, the hotspot's constants,
//! and the radio and stack configurations it runs under.

use core::net::Ipv4Addr;

use defmt::warn;
use embassy_net::{Config as NetConfig, Ipv4Cidr, StaticConfigV4};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::watch::{self, Watch};
use embassy_time::Duration;
use esp_radio::wifi::ap::AccessPointConfig;
use esp_radio::wifi::{self, AuthenticationMethodConfig, Password, Ssid};
use heapless::String as HeaplessString;

#[cfg(doc)]
use super::SOCKET_COUNT;
#[cfg(doc)]
use super::link::{STABLE_LINK, connection_task};
use super::{WifiConfig, station_settings};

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
pub(super) const PROVISIONING_AFTER: Duration = Duration::from_secs(5 * 60);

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
pub(super) static PROVISIONING: Watch<CriticalSectionRawMutex, Provisioning, PROVISIONING_SLOTS> =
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
pub(super) fn entered_provisioning(reason: Provisioning) {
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
pub(super) fn access_point_config() -> wifi::Config {
    wifi::Config::AccessPoint(access_point_settings())
}

/// The hotspot *beside* the station — the mode a board with credentials that
/// do not work switches to, so that it keeps trying to join while somebody
/// stands at it with a phone.
pub(super) fn provisioning_config(config: &WifiConfig) -> wifi::Config {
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
pub(super) const AP_SOCKET_COUNT: usize = crate::provisioning::SOCKET_QUEUE + 1 + 1 + 1 + 1;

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
pub(super) fn ap_net_config() -> NetConfig {
    NetConfig::ipv4_static(StaticConfigV4 {
        address: Ipv4Cidr::new(AP_ADDRESS, AP_PREFIX_LEN),
        gateway: Some(AP_ADDRESS),
        dns_servers: heapless::Vec::new(),
    })
}
