//! The station interface's network state, as the firmware samples it.

use core::net::{Ipv4Addr, Ipv6Addr};

/// The station interface's IPv6 state, for the `jura_ipv6_*` series.
///
/// All four are always rendered: zero advertisements and no address are real
/// observations on a network without IPv6 routers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Ipv6 {
    /// `jura_ipv6_router_advertisements_total{lifetime="zero"}`: router
    /// advertisements with router lifetime 0 received since boot (see
    /// [`crate::ra`]).
    pub ra_lifetime_zero: u32,
    /// `jura_ipv6_router_advertisements_total{lifetime="nonzero"}`.
    pub ra_lifetime_nonzero: u32,
    /// `jura_ipv6_global_address`: whether the stack has a global (SLAAC)
    /// IPv6 address.
    pub global_address: bool,
    /// `jura_ipv6_default_route`: whether the stack has an IPv6 default route.
    /// Without one, hosts on other subnets cannot reach the board over IPv6
    /// even when it has a global address.
    pub default_route: bool,
}

impl Ipv6 {
    /// The address and route flags of `net`, beside the advertisement counts.
    pub fn new(ra_lifetime_zero: u32, ra_lifetime_nonzero: u32, net: &NetInfo) -> Self {
        Self {
            ra_lifetime_zero,
            ra_lifetime_nonzero,
            global_address: net.ipv6.is_some(),
            default_route: net.ipv6.is_some_and(|v6| v6.gateway.is_some()),
        }
    }
}

/// DNS servers an [`IpInfo`] carries: embassy-net keeps at most three per
/// family.
pub const MAX_DNS: usize = 3;

/// One address family's negotiated configuration, for `jura_ipv4_info` and
/// `jura_ipv6_info`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpInfo<A> {
    /// `address`: the station's own address.
    pub address: A,
    /// `prefix`: the on-link prefix length.
    pub prefix_len: u8,
    /// `gateway`: the default router, rendered as an empty label value when
    /// there is none.
    pub gateway: Option<A>,
    /// `dns`: the resolvers, comma-separated in the order given; `None`
    /// entries are skipped.
    pub dns: [Option<A>; MAX_DNS],
}

/// The DHCPv4 lease's configuration.
pub type Ipv4Info = IpInfo<Ipv4Addr>;
/// The SLAAC configuration: the global address and the advertised router.
pub type Ipv6Info = IpInfo<Ipv6Addr>;

/// Longest SSID 802.11 allows, in bytes.
pub const MAX_SSID: usize = 32;

/// The Wi-Fi association, for `jura_wifi_info`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WifiInfo {
    ssid: [u8; MAX_SSID],
    ssid_len: u8,
    /// `bssid`: the access point's MAC.
    pub bssid: [u8; 6],
    /// `channel`: the primary channel of the association.
    pub channel: u8,
    /// `mac`: the station's own MAC.
    pub mac: [u8; 6],
    /// `ipv6_link_local`: the station's link-local address, rendered as an
    /// empty label value when there is none.
    pub link_local: Option<Ipv6Addr>,
}

impl WifiInfo {
    /// An association record. `ssid` is raw bytes, not necessarily UTF-8, and
    /// is cut at [`MAX_SSID`].
    pub fn new(
        ssid: &[u8],
        bssid: [u8; 6],
        channel: u8,
        mac: [u8; 6],
        link_local: Option<Ipv6Addr>,
    ) -> Self {
        let len = ssid.len().min(MAX_SSID);
        let mut bytes = [0; MAX_SSID];
        bytes[..len].copy_from_slice(&ssid[..len]);
        Self {
            ssid: bytes,
            ssid_len: len as u8,
            bssid,
            channel,
            mac,
            link_local,
        }
    }

    /// The SSID's bytes.
    pub fn ssid(&self) -> &[u8] {
        &self.ssid[..usize::from(self.ssid_len)]
    }
}

/// The station interface's negotiated configuration: the `jura_*_info`
/// series. Each part is `None`, and its series absent, while there is nothing
/// to report: no association, no lease, no global IPv6 address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NetInfo {
    /// `jura_wifi_info`.
    pub wifi: Option<WifiInfo>,
    /// `jura_ipv4_info`.
    pub ipv4: Option<Ipv4Info>,
    /// `jura_ipv6_info`.
    pub ipv6: Option<Ipv6Info>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The SSID is cut at 32 bytes, the most 802.11 allows.
    #[test]
    fn the_ssid_is_bounded() {
        let wifi = WifiInfo::new(&[b'x'; 40], [0; 6], 1, [0; 6], None);
        assert_eq!(wifi.ssid(), &[b'x'; MAX_SSID]);
    }

    /// The default route is the SLAAC configuration's gateway, and there is
    /// none without a global address.
    #[test]
    fn ipv6_flags_follow_the_slaac_configuration() {
        let flags = |ipv6| {
            let net = NetInfo {
                ipv6,
                ..NetInfo::default()
            };
            let state = Ipv6::new(1, 2, &net);
            assert_eq!((state.ra_lifetime_zero, state.ra_lifetime_nonzero), (1, 2));
            (state.global_address, state.default_route)
        };
        let config = |gateway| Ipv6Info {
            address: Ipv6Addr::LOCALHOST,
            prefix_len: 64,
            gateway,
            dns: [None; MAX_DNS],
        };
        assert_eq!(flags(None), (false, false));
        assert_eq!(flags(Some(config(None))), (true, false));
        assert_eq!(flags(Some(config(Some(Ipv6Addr::LOCALHOST)))), (true, true));
    }
}
