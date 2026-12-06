//! When smoltcp's SLAAC sends router solicitations relative to the Wi-Fi link,
//! modelled on esp-radio's driver: no TX token while the station is not
//! associated, and embassy-net polling the interface regardless of link state.

use std::collections::VecDeque;

use smoltcp::iface::{Config, Interface, SocketSet};
use smoltcp::phy::{self, ChecksumCapabilities, Device, DeviceCapabilities, Medium};
use smoltcp::socket::dhcpv4;
use smoltcp::time::{Duration, Instant};
use smoltcp::wire::{
    EthernetAddress, EthernetFrame, EthernetProtocol, EthernetRepr, HardwareAddress, Icmpv6Packet,
    Icmpv6Repr, IpCidr, IpProtocol, Ipv6Address, Ipv6Cidr, Ipv6Packet, Ipv6Repr,
    NdiscPrefixInfoFlags, NdiscPrefixInformation, NdiscRepr, NdiscRouterFlags,
};

const LOCAL_MAC: EthernetAddress = EthernetAddress([0x02, 0x00, 0x00, 0x00, 0x00, 0x01]);
const POLL: Duration = Duration::from_millis(100);
/// ICMPv6 type of a router solicitation (RFC 4861 section 4.1).
const ROUTER_SOLICIT: u8 = 133;

/// A device that hands out TX tokens only while `up`, and records what it sends.
struct Link {
    up: bool,
    sent: Vec<Vec<u8>>,
    rx: VecDeque<Vec<u8>>,
}

struct Rx(Vec<u8>);
struct Tx<'a>(&'a mut Vec<Vec<u8>>);

impl phy::RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl phy::TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut buf = vec![0; len];
        let r = f(&mut buf);
        self.0.push(buf);
        r
    }
}

impl Device for Link {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;

    fn receive(&mut self, _: Instant) -> Option<(Rx, Tx<'_>)> {
        if !self.up {
            return None;
        }
        let frame = self.rx.pop_front()?;
        Some((Rx(frame), Tx(&mut self.sent)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Tx<'_>> {
        self.up.then_some(Tx(&mut self.sent))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = 1514;
        caps
    }
}

fn is_router_solicit(frame: &[u8]) -> bool {
    let eth = EthernetFrame::new_checked(frame).unwrap();
    if eth.ethertype() != EthernetProtocol::Ipv6 {
        return false;
    }
    let ip = Ipv6Packet::new_checked(eth.payload()).unwrap();
    ip.next_header() == IpProtocol::Icmpv6
        && Icmpv6Packet::new_checked(ip.payload()).unwrap().msg_type() == ROUTER_SOLICIT.into()
}

/// An interface configured the way embassy-net configures it for
/// `ConfigV6::Slaac`: SLAAC on, the EUI-64 link-local address added.
fn interface(link: &mut Link) -> Interface {
    let mut config = Config::new(HardwareAddress::Ethernet(LOCAL_MAC));
    config.slaac = true;
    let mut iface = Interface::new(config, link, Instant::ZERO);
    let prefix = Ipv6Cidr::new(Ipv6Cidr::LINK_LOCAL_PREFIX.address(), 64);
    let ll = Ipv6Cidr::from_link_prefix(&prefix, HardwareAddress::Ethernet(LOCAL_MAC)).unwrap();
    iface.update_ip_addrs(|addrs| addrs.push(IpCidr::Ipv6(ll)).unwrap());
    iface
}

/// Polls every [`POLL`] until `until`, returning when each solicitation went out.
fn run(
    iface: &mut Interface,
    link: &mut Link,
    sockets: &mut SocketSet,
    now: &mut Instant,
    until: Instant,
) -> Vec<Instant> {
    let mut at = Vec::new();
    while *now < until {
        let before = link.sent.len();
        iface.poll(*now, link, sockets);
        at.extend(
            link.sent[before..]
                .iter()
                .filter(|f| is_router_solicit(f))
                .map(|_| *now),
        );
        *now += POLL;
    }
    at
}

#[test]
fn solicitations_wait_for_the_link_and_then_stop_polling() {
    let mut link = Link {
        up: false,
        sent: Vec::new(),
        rx: VecDeque::new(),
    };
    let mut iface = interface(&mut link);
    // embassy-net always holds a DHCPv4 socket, whose retransmit deadline
    // `Interface::poll_at` has to keep once SLAAC has none of its own.
    let mut sockets = SocketSet::new(Vec::new());
    sockets.add(dhcpv4::Socket::new());
    let mut now = Instant::ZERO;

    // Association taking 5 s: no token, so no solicitation is spent on the dead link.
    let down = run(
        &mut iface,
        &mut link,
        &mut sockets,
        &mut now,
        Instant::from_secs(5),
    );
    assert!(down.is_empty());

    // The first poll after association sends the first of three, 4 s apart.
    link.up = true;
    let associated = now;
    let up = run(
        &mut iface,
        &mut link,
        &mut sockets,
        &mut now,
        Instant::from_secs(60),
    );
    assert_eq!(
        up,
        [
            associated,
            associated + Duration::from_secs(4),
            associated + Duration::from_secs(8)
        ]
    );

    // With no advertisement the solicitations are spent. embassy-net re-wakes
    // its runner at once for a deadline already past, so one would spin it, and
    // it arms no timer at all for `None`, so losing the DHCP socket's deadline
    // would stall the lease.
    iface.poll(now, &mut link, &mut sockets);
    let poll_at = iface.poll_at(now, &sockets);
    assert!(
        poll_at.is_some_and(|at| at > now),
        "poll_at {poll_at:?} at {now:?}"
    );
}

#[test]
fn a_reconnect_sends_no_solicitation() {
    let mut link = Link {
        up: true,
        sent: Vec::new(),
        rx: VecDeque::new(),
    };
    let mut iface = interface(&mut link);
    let mut sockets = SocketSet::new(Vec::new());
    sockets.add(dhcpv4::Socket::new());
    let mut now = Instant::ZERO;

    let first = run(
        &mut iface,
        &mut link,
        &mut sockets,
        &mut now,
        Instant::from_secs(1),
    );
    assert_eq!(first, [Instant::ZERO]);
    link.rx.push_back(router_advert());
    run(
        &mut iface,
        &mut link,
        &mut sockets,
        &mut now,
        Instant::from_secs(2),
    );
    assert!(
        iface
            .ip_addrs()
            .iter()
            .any(|cidr| matches!(cidr, IpCidr::Ipv6(c) if !c.address().is_unicast_link_local())),
        "no SLAAC address in {:?}",
        iface.ip_addrs()
    );

    // Neither smoltcp nor embassy-net restarts router discovery when the link
    // comes back, so the addresses and routes ride on their lifetimes until the
    // router's next unsolicited advertisement.
    link.up = false;
    run(
        &mut iface,
        &mut link,
        &mut sockets,
        &mut now,
        Instant::from_secs(600),
    );
    link.up = true;
    let after = run(
        &mut iface,
        &mut link,
        &mut sockets,
        &mut now,
        Instant::from_secs(660),
    );
    assert!(after.is_empty(), "solicitations at {after:?}");
}

/// A router advertisement for 2001:db8:1::/64 with a 30-minute router lifetime.
fn router_advert() -> Vec<u8> {
    let router_mac = EthernetAddress([0x02, 0x00, 0x00, 0x00, 0x00, 0xfe]);
    let ll = Ipv6Cidr::new(Ipv6Cidr::LINK_LOCAL_PREFIX.address(), 64);
    let src = Ipv6Cidr::from_link_prefix(&ll, HardwareAddress::Ethernet(router_mac))
        .unwrap()
        .address();
    let dst = Ipv6Address::new(0xff02, 0, 0, 0, 0, 0, 0, 1);
    let icmp = Icmpv6Repr::Ndisc(NdiscRepr::RouterAdvert {
        hop_limit: 64,
        flags: NdiscRouterFlags::empty(),
        router_lifetime: Duration::from_secs(1800),
        reachable_time: Duration::ZERO,
        retrans_time: Duration::ZERO,
        lladdr: Some(router_mac.into()),
        mtu: None,
        prefix_info: Some(NdiscPrefixInformation {
            prefix: Ipv6Address::new(0x2001, 0xdb8, 0x1, 0, 0, 0, 0, 0),
            prefix_len: 64,
            flags: NdiscPrefixInfoFlags::ON_LINK | NdiscPrefixInfoFlags::ADDRCONF,
            valid_lifetime: Duration::from_secs(86400),
            preferred_lifetime: Duration::from_secs(14400),
        }),
    });
    let ip = Ipv6Repr {
        src_addr: src,
        dst_addr: dst,
        next_header: IpProtocol::Icmpv6,
        payload_len: icmp.buffer_len(),
        hop_limit: 255,
    };
    let eth = EthernetRepr {
        src_addr: router_mac,
        dst_addr: EthernetAddress([0x33, 0x33, 0, 0, 0, 1]),
        ethertype: EthernetProtocol::Ipv6,
    };
    let mut buf = vec![0; eth.buffer_len() + ip.buffer_len() + icmp.buffer_len()];
    let mut frame = EthernetFrame::new_unchecked(&mut buf[..]);
    eth.emit(&mut frame);
    let mut packet = Ipv6Packet::new_unchecked(frame.payload_mut());
    ip.emit(&mut packet);
    let mut icmp_packet = Icmpv6Packet::new_unchecked(packet.payload_mut());
    icmp.emit(
        &src,
        &dst,
        &mut icmp_packet,
        &ChecksumCapabilities::default(),
    );
    buf
}
