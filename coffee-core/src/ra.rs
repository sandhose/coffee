//! Recognising IPv6 router advertisements in received Ethernet frames.
//!
//! The firmware runs [`classify`] on every frame the Wi-Fi station hands to
//! `embassy-net`, to count the advertisements behind
//! `jura_ipv6_router_advertisements_total`. smoltcp installs its IPv6 default
//! route from an advertisement with a non-zero router lifetime and removes it
//! on one with lifetime zero, so the two counts say what the router told the
//! stack about being its default gateway.

/// What [`classify`] made of a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum RouterAdvert {
    /// Anything that is not a router advertisement smoltcp would act on.
    NotRouterAdvert,
    /// A router advertisement whose router lifetime is zero: the router is not
    /// (or is no longer) a default gateway.
    LifetimeZero,
    /// A router advertisement with a non-zero router lifetime.
    LifetimeNonZero,
}

const ETHERNET_HEADER_LEN: usize = 14;
const ETHERTYPE_IPV6: [u8; 2] = [0x86, 0xdd];
const IPV6_HEADER_LEN: usize = 40;
const NEXT_HEADER_ICMPV6: u8 = 58;
const ICMPV6_ROUTER_ADVERT: u8 = 134;
/// Type, code, checksum, current hop limit, flags, router lifetime, reachable
/// time and retransmit timer (RFC 4861 §4.2), before any option.
const ROUTER_ADVERT_LEN: usize = 16;

/// Classifies one Ethernet II frame.
///
/// A frame counts as a router advertisement when it carries IPv6 whose next
/// header is ICMPv6 directly, with hop limit 255 and a link-local source, and
/// the ICMPv6 message is type 134 code 0 with its whole 16-byte fixed part
/// present. Those are the conditions smoltcp checks before acting on one.
/// An advertisement behind an IPv6 extension header is not counted: routers
/// send them without one. The ICMPv6 checksum is not verified, and an 802.1Q
/// tagged frame is not an advertisement (the Wi-Fi driver delivers untagged
/// Ethernet II, and smoltcp drops tagged frames).
///
/// A handful of byte comparisons with every access bounds-checked, so it
/// cannot panic on a short or malformed frame.
pub fn classify(frame: &[u8]) -> RouterAdvert {
    match lifetime(frame) {
        None => RouterAdvert::NotRouterAdvert,
        Some(0) => RouterAdvert::LifetimeZero,
        Some(_) => RouterAdvert::LifetimeNonZero,
    }
}

/// The router lifetime of the advertisement in `frame`, or `None` if `frame`
/// is not one (see [`classify`]).
fn lifetime(frame: &[u8]) -> Option<u16> {
    if frame.get(12..14)? != ETHERTYPE_IPV6 {
        return None;
    }
    let ip = frame.get(ETHERNET_HEADER_LEN..)?;
    let header = ip.get(..IPV6_HEADER_LEN)?;
    let version = header[0] >> 4;
    let next_header = header[6];
    let hop_limit = header[7];
    // fe80::/10.
    let link_local_source = header[8] == 0xfe && header[9] & 0xc0 == 0x80;
    if version != 6 || next_header != NEXT_HEADER_ICMPV6 || hop_limit != 255 || !link_local_source {
        return None;
    }
    let icmp = ip.get(IPV6_HEADER_LEN..IPV6_HEADER_LEN + ROUTER_ADVERT_LEN)?;
    if icmp[0] != ICMPV6_ROUTER_ADVERT || icmp[1] != 0 {
        return None;
    }
    Some(u16::from_be_bytes([icmp[6], icmp[7]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::vec::Vec;

    /// An Ethernet II header to the all-nodes multicast MAC.
    fn ethernet(ethertype: [u8; 2]) -> Vec<u8> {
        let mut frame = Vec::new();
        frame.extend_from_slice(&[0x33, 0x33, 0x00, 0x00, 0x00, 0x01]);
        frame.extend_from_slice(&[0x02, 0x11, 0x22, 0x33, 0x44, 0x55]);
        frame.extend_from_slice(&ethertype);
        frame
    }

    /// An IPv6 header from `fe80::1` to `ff02::1`.
    fn ipv6(next_header: u8, payload_len: usize) -> Vec<u8> {
        let mut header = std::vec![0x60, 0, 0, 0];
        header.extend_from_slice(&(payload_len as u16).to_be_bytes());
        header.push(next_header);
        header.push(255);
        header.extend_from_slice(&[0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01]);
        header.extend_from_slice(&[0xff, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01]);
        header
    }

    /// A router advertisement's fixed part plus a source link-layer address
    /// option, as a router sends it.
    fn router_advert(lifetime: u16) -> Vec<u8> {
        let mut icmp = std::vec![ICMPV6_ROUTER_ADVERT, 0, 0x12, 0x34, 64, 0];
        icmp.extend_from_slice(&lifetime.to_be_bytes());
        icmp.extend_from_slice(&[0; 8]);
        icmp.extend_from_slice(&[1, 1, 0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee]);
        icmp
    }

    fn frame(next_header: u8, payload: &[u8]) -> Vec<u8> {
        let mut frame = ethernet(ETHERTYPE_IPV6);
        frame.extend(ipv6(next_header, payload.len()));
        frame.extend_from_slice(payload);
        frame
    }

    #[test]
    fn router_advert_with_lifetime_zero() {
        let frame = frame(NEXT_HEADER_ICMPV6, &router_advert(0));
        assert_eq!(classify(&frame), RouterAdvert::LifetimeZero);
    }

    #[test]
    fn router_advert_with_lifetime_1800() {
        let frame = frame(NEXT_HEADER_ICMPV6, &router_advert(1800));
        assert_eq!(classify(&frame), RouterAdvert::LifetimeNonZero);
    }

    #[test]
    fn neighbour_solicitation_is_not_one() {
        let mut ns = std::vec![135, 0, 0, 0, 0, 0, 0, 0];
        ns.extend_from_slice(&[0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x02]);
        let frame = frame(NEXT_HEADER_ICMPV6, &ns);
        assert_eq!(classify(&frame), RouterAdvert::NotRouterAdvert);
    }

    #[test]
    fn ipv4_is_not_one() {
        let mut frame = ethernet([0x08, 0x00]);
        // An IPv4 header whose bytes would read as an advertisement if the
        // ethertype were ignored.
        frame.extend_from_slice(&[0x45; 40]);
        frame.extend(router_advert(1800));
        assert_eq!(classify(&frame), RouterAdvert::NotRouterAdvert);
    }

    #[test]
    fn truncated_frames_are_not_one() {
        let whole = frame(NEXT_HEADER_ICMPV6, &router_advert(1800));
        // Every prefix: no Ethernet header, a truncated IPv6 header (14..54),
        // and a truncated ICMPv6 body (54..70).
        for len in 0..ETHERNET_HEADER_LEN + IPV6_HEADER_LEN + ROUTER_ADVERT_LEN {
            assert_eq!(
                classify(&whole[..len]),
                RouterAdvert::NotRouterAdvert,
                "{len} bytes"
            );
        }
        let fixed_part = ETHERNET_HEADER_LEN + IPV6_HEADER_LEN + ROUTER_ADVERT_LEN;
        assert_eq!(
            classify(&whole[..fixed_part]),
            RouterAdvert::LifetimeNonZero
        );
    }

    #[test]
    fn extension_header_before_icmpv6_is_not_counted() {
        // A hop-by-hop options header (next header 0) carrying PadN, then the
        // advertisement.
        let mut payload = std::vec![NEXT_HEADER_ICMPV6, 0, 1, 4, 0, 0, 0, 0];
        payload.extend(router_advert(1800));
        let frame = frame(0, &payload);
        assert_eq!(classify(&frame), RouterAdvert::NotRouterAdvert);
    }

    #[test]
    fn vlan_tagged_frame_is_not_one() {
        let untagged = frame(NEXT_HEADER_ICMPV6, &router_advert(1800));
        let mut tagged = untagged[..12].to_vec();
        tagged.extend_from_slice(&[0x81, 0x00, 0x00, 0x07]);
        tagged.extend_from_slice(&untagged[12..]);
        assert_eq!(classify(&tagged), RouterAdvert::NotRouterAdvert);
    }

    #[test]
    fn fields_smoltcp_checks_are_checked() {
        let good = frame(NEXT_HEADER_ICMPV6, &router_advert(1800));
        let ip = ETHERNET_HEADER_LEN;
        let icmp = ip + IPV6_HEADER_LEN;
        for (offset, value, what) in [
            (ip, 0x40, "IPv4 version nibble"),
            (ip + 7, 64, "hop limit below 255"),
            (ip + 8, 0x20, "global source"),
            (icmp, 133, "router solicitation"),
            (icmp + 1, 1, "non-zero code"),
        ] {
            let mut frame = good.clone();
            frame[offset] = value;
            assert_eq!(classify(&frame), RouterAdvert::NotRouterAdvert, "{what}");
        }
    }
}
