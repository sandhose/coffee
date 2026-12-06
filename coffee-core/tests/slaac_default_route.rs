//! The IPv6 default route from a router advertisement is installed even when
//! the route table already holds the DHCPv4 default route
//! (smoltcp-rs/smoltcp#1191, fixed in vendor/smoltcp).

use smoltcp::iface::{Config, Interface, SocketSet};
use smoltcp::phy::{ChecksumCapabilities, Device, Loopback, Medium, TxToken};
use smoltcp::time::{Duration, Instant};
use smoltcp::wire::{
    EthernetAddress, EthernetFrame, EthernetProtocol, EthernetRepr, HardwareAddress, Icmpv6Packet,
    Icmpv6Repr, IpCidr, IpProtocol, Ipv4Address, Ipv6Address, Ipv6Cidr, Ipv6Packet, Ipv6Repr,
    NdiscPrefixInfoFlags, NdiscPrefixInformation, NdiscRepr, NdiscRouterFlags,
};

const LOCAL_MAC: EthernetAddress = EthernetAddress([0x02, 0x00, 0x00, 0x00, 0x00, 0x01]);
const ROUTER_MAC: EthernetAddress = EthernetAddress([0x02, 0x00, 0x00, 0x00, 0x00, 0xfe]);

fn link_local(mac: EthernetAddress) -> Ipv6Cidr {
    let prefix = Ipv6Cidr::new(Ipv6Cidr::LINK_LOCAL_PREFIX.address(), 64);
    Ipv6Cidr::from_link_prefix(&prefix, HardwareAddress::Ethernet(mac)).unwrap()
}

/// Queues a router advertisement from `ROUTER_MAC` for `prefix`/64 on `device`.
fn send_router_advert(device: &mut Loopback, prefix: Ipv6Address, router_lifetime: Duration) {
    let src = link_local(ROUTER_MAC).address();
    let dst = link_local(LOCAL_MAC).address();
    let icmp = Icmpv6Repr::Ndisc(NdiscRepr::RouterAdvert {
        hop_limit: 64,
        flags: NdiscRouterFlags::empty(),
        router_lifetime,
        reachable_time: Duration::ZERO,
        retrans_time: Duration::ZERO,
        lladdr: Some(ROUTER_MAC.into()),
        mtu: None,
        prefix_info: Some(NdiscPrefixInformation {
            prefix,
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
        src_addr: ROUTER_MAC,
        dst_addr: LOCAL_MAC,
        ethertype: EthernetProtocol::Ipv6,
    };
    let len = eth.buffer_len() + ip.buffer_len() + icmp.buffer_len();
    let caps = ChecksumCapabilities::default();
    let tx = device.transmit(Instant::ZERO).unwrap();
    tx.consume(len, |buf| {
        let mut frame = EthernetFrame::new_unchecked(buf);
        eth.emit(&mut frame);
        let mut packet = Ipv6Packet::new_unchecked(frame.payload_mut());
        ip.emit(&mut packet);
        let mut icmp_packet = Icmpv6Packet::new_unchecked(packet.payload_mut());
        icmp.emit(&src, &dst, &mut icmp_packet, &caps);
    });
}

#[test]
fn router_advert_installs_ipv6_default_route_beside_ipv4_one() {
    let mut device = Loopback::new(Medium::Ethernet);
    let mut config = Config::new(HardwareAddress::Ethernet(LOCAL_MAC));
    config.slaac = true;
    let mut iface = Interface::new(config, &mut device, Instant::ZERO);
    iface.update_ip_addrs(|addrs| addrs.push(IpCidr::Ipv6(link_local(LOCAL_MAC))).unwrap());
    let ipv4_gateway = Ipv4Address::new(192, 0, 2, 1);
    iface
        .routes_mut()
        .add_default_ipv4_route(ipv4_gateway)
        .unwrap();
    let mut sockets = SocketSet::new(Vec::new());

    // The router solicitation the interface sends loops back and is ignored.
    let mut now = Instant::ZERO;
    for _ in 0..2 {
        iface.poll(now, &mut device, &mut sockets);
        now += Duration::from_millis(100);
    }

    let prefix = Ipv6Address::new(0x2001, 0xdb8, 0x1, 0, 0, 0, 0, 0);
    send_router_advert(&mut device, prefix, Duration::from_secs(1800));
    for _ in 0..3 {
        iface.poll(now, &mut device, &mut sockets);
        now += Duration::from_millis(100);
    }

    assert!(
        iface.ip_addrs().iter().any(
            |cidr| matches!(cidr, IpCidr::Ipv6(c) if c.prefix_len() == 64
                && c.address().octets()[..8] == prefix.octets()[..8])
        ),
        "no SLAAC address in {:?}",
        iface.ip_addrs(),
    );
    let ipv6_route = iface.routes().get_default_ipv6_route();
    assert_eq!(
        ipv6_route.map(|r| r.via_router),
        Some(link_local(ROUTER_MAC).address().into()),
    );
    assert_eq!(
        iface
            .routes()
            .get_default_ipv4_route()
            .map(|r| r.via_router),
        Some(ipv4_gateway.into()),
    );
}
