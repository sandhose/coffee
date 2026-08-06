//! An mDNS / DNS-SD responder, so the board answers to `coffee.local`.
//!
//! The metrics endpoint is only useful if you can reach it, and the board's
//! DHCP address is not under our control. [`crate::net`] already asks the DHCP
//! server for the hostname [`crate::net::HOSTNAME`] (option 12), but whether
//! that ends up in a resolvable name depends entirely on the router. mDNS does
//! not: it answers name queries itself, over multicast, with no server
//! involved. Anything on the same L2 segment can then use `coffee.local`.
//!
//! Two kinds of records are published, both by [`edge_mdns`]:
//!
//! - An `A` record for `coffee.local`, so `ping coffee.local` and
//!   `curl http://coffee.local/metrics` work.
//! - A DNS-SD `_http._tcp` service instance named [`SERVICE_INSTANCE`] on
//!   [`crate::http::PORT`], with a `path=/metrics` TXT key, so the endpoint
//!   also shows up in service browsers (`dns-sd -B _http._tcp`, Avahi, the
//!   "Bonjour" pane of various tools) instead of having to be known about.
//!   `/metrics` is the canonical path even though [`crate::http`] also serves
//!   metrics at `/`: it is what a scrape config wants pasted in.
//!
//! # IPv4 only
//!
//! The `embassy-net` stack is built without `proto-ipv6`, so
//! [`edge_mdns::host::Host::ipv6`] is left at [`Ipv6Addr::UNSPECIFIED`] and no
//! IPv6 interface is handed to [`edge_mdns::io::Mdns`]. `edge-mdns` reads that
//! as "no AAAA to give": AAAA queries are answered with an empty answer section
//! rather than stalling the responder, and nothing is ever sent to
//! `ff02::fb`.
//!
//! # Known limitations
//!
//! - No name-conflict probing. A second `coffee.local` on the same LAN would
//!   produce two answers for one name; the spec's probe-and-rename dance is not
//!   implemented here (nor by `edge-mdns`).
//! - Same-LAN only, by construction: multicast to 224.0.0.251 has a TTL of 1
//!   and is not routed. Scraping from elsewhere still needs the IP or a DHCP
//!   reservation.

use core::net::{Ipv4Addr, Ipv6Addr};

use defmt::{info, warn};
use edge_mdns::HostAnswersMdnsHandler;
use edge_mdns::buf::VecBufAccess;
use edge_mdns::domain::base::Ttl;
use edge_mdns::host::{Host, Service, ServiceAnswers};
use edge_mdns::io::{self, IPV4_DEFAULT_SOCKET};
use edge_nal::UdpSplit;
use edge_nal_embassy::{Udp, UdpBuffers};
use embassy_futures::select::{Either, select};
use embassy_net::Stack;
use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, NoopRawMutex};
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Timer};
use static_cell::ConstStaticCell;

use crate::net::HOSTNAME;

/// DNS-SD instance name, i.e. what a service browser shows in its list. Free
/// text (spaces and all), unlike the hostname.
pub const SERVICE_INSTANCE: &str = "Jura coffee counter";
/// DNS-SD service type. The metrics endpoint is plain HTTP.
const SERVICE_TYPE: &str = "_http";
/// DNS-SD transport label, paired with [`SERVICE_TYPE`].
const SERVICE_PROTOCOL: &str = "_tcp";

/// TTL published with every record. Two minutes is the DNS-SD recommendation
/// for records that name a host whose address can change (our DHCP lease can),
/// and it keeps stale answers short-lived without making the LAN chatty.
const RECORD_TTL: Ttl = Ttl::from_secs(120);

/// Largest mDNS message we send or receive. mDNS responses are supposed to fit
/// in a single un-fragmented datagram, so one Ethernet MTU is the practical
/// ceiling; anything larger gets truncated by the sender, not by us.
const PACKET_LEN: usize = 1500;
/// Datagrams the socket can hold per direction. One is enough: the responder
/// handles a query to completion before reading the next one, and a dropped
/// mDNS query is simply re-asked by the querier.
const PACKET_METADATA: usize = 2;

/// How often [`stack.config_v4()`] is re-read to notice a lease change.
///
/// [`stack.config_v4()`]: Stack::config_v4
const ADDRESS_POLL_INTERVAL: Duration = Duration::from_secs(5);
/// Backoff after a failed bind, so a persistent failure cannot spin.
const BIND_RETRY_DELAY: Duration = Duration::from_secs(5);

/// Answers mDNS queries for `coffee.local` forever.
///
/// Runs independently of the BLE polling loop and of the HTTP server: it only
/// needs the stack to have an address.
///
/// The advertised `A` record has to match the address we actually hold, and a
/// DHCP renewal can change it. Rather than mutating the running responder (the
/// address is baked into the [`Host`] it borrows), the whole responder is torn
/// down and rebuilt around the new address: [`run_until_address_changes`] owns
/// one address' worth of responder, and this loop restarts it. Rebuilds happen
/// at most once per lease change, so the churn is irrelevant.
#[embassy_executor::task]
pub async fn respond(stack: Stack<'static>) {
    // `ConstStaticCell` rather than plain `static`s, as in `http`: the buffers
    // are const-initialized so they sit in .bss from the start, and keeping
    // them out of the task's future keeps it small.
    //
    // `UdpBuffers` is deliberately not `Sync` (it is a single-threaded pool),
    // hence the cell rather than a bare static.
    static SOCKET_BUFS: ConstStaticCell<UdpBuffers<1, PACKET_LEN, PACKET_LEN, PACKET_METADATA>> =
        ConstStaticCell::new(UdpBuffers::new());
    // The message buffers, on the other hand, must be `Sync` to be `static` at
    // all, so they take a critical-section mutex instead of the `NoopRawMutex`
    // the rest of this task uses. It is never contended — this task is their
    // only user — so the cost is a disabled-interrupt window around the take.
    static RECV_BUF: VecBufAccess<CriticalSectionRawMutex, PACKET_LEN> = VecBufAccess::new();
    static SEND_BUF: VecBufAccess<CriticalSectionRawMutex, PACKET_LEN> = VecBufAccess::new();

    let udp = Udp::new(stack, SOCKET_BUFS.take());

    loop {
        // Nothing to advertise without an address, and `wait_config_up` is also
        // what gates the responder on the Wi-Fi link being up at all.
        let Some(ipv4) = wait_for_ipv4(&stack).await else {
            continue;
        };

        info!("mdns: advertising {}.local as {}", HOSTNAME, ipv4);
        run_until_address_changes(&stack, &udp, ipv4, &RECV_BUF, &SEND_BUF).await;
    }
}

/// Serves mDNS for `ipv4` until either the responder fails or the stack's IPv4
/// configuration moves away from `ipv4`.
async fn run_until_address_changes(
    stack: &Stack<'static>,
    udp: &Udp<'static>,
    ipv4: Ipv4Addr,
    recv_buf: &VecBufAccess<CriticalSectionRawMutex, PACKET_LEN>,
    send_buf: &VecBufAccess<CriticalSectionRawMutex, PACKET_LEN>,
) {
    // Binds 0.0.0.0:5353 and joins 224.0.0.251 on the stack
    // (`Stack::join_multicast_group` under the hood — smoltcp then emits the
    // IGMP membership report and starts accepting frames for the group).
    // Re-joining an already-joined group is a no-op, so the rebuild below does
    // not leak group-table entries.
    //
    // The interface argument is `Ipv4Addr::UNSPECIFIED` because `embassy-net`
    // has exactly one interface; there is nothing to pick between.
    let mut socket =
        match io::bind(udp, IPV4_DEFAULT_SOCKET, Some(Ipv4Addr::UNSPECIFIED), None).await {
            Ok(socket) => socket,
            Err(e) => {
                warn!("mdns: could not bind/join the multicast group: {}", e);
                Timer::after(BIND_RETRY_DELAY).await;
                return;
            }
        };
    let (recv, send) = socket.split();

    let host = Host {
        hostname: HOSTNAME,
        ipv4,
        // No IPv6 on this stack: leaving it unspecified tells `edge-mdns` not
        // to publish an AAAA record and not to broadcast over IPv6.
        ipv6: Ipv6Addr::UNSPECIFIED,
        ttl: RECORD_TTL,
    };
    let service = Service {
        name: SERVICE_INSTANCE,
        priority: 0,
        weight: 0,
        service: SERVICE_TYPE,
        protocol: SERVICE_PROTOCOL,
        port: crate::http::PORT,
        service_subtypes: &[],
        // Conventional for `_http._tcp`: browsers that understand it land on
        // the canonical metrics path. `/` serves the same body, so a browser
        // that ignores the key is not left staring at a 404 either.
        txt_kvs: &[("path", "/metrics")],
    };

    // `edge-mdns` uses this to be told the host data changed under it. We never
    // change it in place — a changed address restarts the whole responder — so
    // it is only ever the thing its broadcast loop parks on after the initial
    // unsolicited announcement.
    let signal = Signal::<NoopRawMutex, ()>::new();

    let mdns = io::Mdns::new(
        Some(Ipv4Addr::UNSPECIFIED),
        // Same as above: no IPv6 interface to broadcast on.
        None,
        recv,
        send,
        recv_buf,
        send_buf,
        // Only used to pick the 20-120 ms randomized response delay the spec
        // asks for; the HWRNG is far better than that needs.
        esp_hal::rng::Rng::new(),
        &signal,
    );

    // `ServiceAnswers` already emits the host's own A record alongside the
    // SRV/TXT/PTR set, so the `Host` does not need to be chained in separately.
    let handler = HostAnswersMdnsHandler::new(ServiceAnswers::new(&host, &service));

    match select(mdns.run(handler), wait_for_address_change(stack, ipv4)).await {
        Either::First(Ok(())) => warn!("mdns: responder stopped"),
        Either::First(Err(e)) => warn!("mdns: responder failed: {}", e),
        Either::Second(()) => info!("mdns: address changed, restarting the responder"),
    }
}

/// Waits for the stack to have an IPv4 address and returns it.
///
/// Mirrors [`crate::net::wait_for_ip`], but yields the address instead of
/// logging it: `None` means `wait_config_up` completed and the configuration
/// was gone again by the time we looked, which the caller retries.
async fn wait_for_ipv4(stack: &Stack<'static>) -> Option<Ipv4Addr> {
    stack.wait_config_up().await;

    match stack.config_v4() {
        Some(config) => Some(config.address.address()),
        None => {
            warn!("mdns: stack came up without an IPv4 config, waiting again");
            Timer::after(ADDRESS_POLL_INTERVAL).await;
            None
        }
    }
}

/// Returns once the stack's IPv4 address differs from `current` (including
/// when it is lost entirely, e.g. the link dropped).
///
/// Polled rather than event-driven because `embassy-net` exposes no "config
/// changed" await; at [`ADDRESS_POLL_INTERVAL`] the cost is negligible and the
/// worst case is a few seconds of answering with the previous address, which
/// queriers re-resolve anyway.
async fn wait_for_address_change(stack: &Stack<'static>, current: Ipv4Addr) {
    loop {
        Timer::after(ADDRESS_POLL_INTERVAL).await;

        if stack.config_v4().map(|config| config.address.address()) != Some(current) {
            return;
        }
    }
}
