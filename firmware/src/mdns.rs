//! An mDNS / DNS-SD responder, so the board answers to `coffee.local`.
//!
//! The metrics endpoint is only useful if you can reach it, and the board's
//! DHCP address is not under our control. [`crate::net`] already asks the DHCP
//! server for the hostname [`crate::net::hostname`] (option 12), but whether
//! that ends up in a resolvable name depends entirely on the router. mDNS does
//! not: it answers name queries itself, over multicast, with no server
//! involved. Anything on the same L2 segment can then use `coffee.local`.
//!
//! The name is the configured one — `coffee` unless a board has been given
//! another over `POST /config` (see [`crate::config`]) — and it is read once
//! per responder rebuild. A hostname change therefore only reaches the LAN
//! after a reboot, like every other configuration change.
//!
//! Three kinds of records are published, all by [`edge_mdns`]:
//!
//! - An `A` record for `coffee.local`, so `ping coffee.local` and
//!   `curl http://coffee.local/metrics` work.
//! - An `AAAA` record for the same name, whenever SLAAC has given the stack a
//!   global IPv6 address (see below).
//! - A DNS-SD `_http._tcp` service instance named [`SERVICE_INSTANCE`] on
//!   [`crate::http::PORT`], with a `path=/metrics` TXT key, so the endpoint
//!   also shows up in service browsers (`dns-sd -B _http._tcp`, Avahi, the
//!   "Bonjour" pane of various tools) instead of having to be known about.
//!   `/metrics` is the canonical path even though [`crate::http`] also serves
//!   metrics at `/`: it is what a scrape config wants pasted in.
//!
//! # Two responders
//!
//! One per interface: [`respond`] on the station, [`respond_setup`] on the
//! setup access point (see [`crate::net`] and PROVISIONING.md). They advertise
//! the same host name and differ only in their DNS-SD instance name and
//! `path` TXT key, because the port 80 behind each is a different server —
//! `/metrics` on the station, the setup form on the hotspot.
//!
//! The provisioning screen prints `coffee.local` under its literal-IP QR code,
//! which only resolves on the hotspot because of the second responder. It has
//! its own buffers because both can be live at once: the ApSta mode a failing
//! station provisions into never stops retrying.
//!
//! # AAAA over an IPv4 socket
//!
//! The responder owns exactly one UDP socket, bound to `0.0.0.0:5353` and
//! joined to `224.0.0.251`. The `AAAA` record is served over that socket, and
//! the `ff02::fb` group is not joined at all.
//!
//! Nothing in mDNS ties a record's type to its transport: a querier that asks
//! for `AAAA coffee.local` over IPv4 multicast gets the answer, and both
//! mDNSResponder and Avahi query over whichever families they have and merge
//! the answers. A second socket on `[::]:5353` would only serve a querier with
//! IPv6 and no IPv4 on the segment, at the cost of another `embassy-net` socket
//! slot and another 2 x [`PACKET_LEN`] of buffers.
//!
//! Only the global SLAAC address is published, never the link-local one:
//! [`edge_mdns::host::Host`] has a single `ipv6` slot, and an `fe80::` answer
//! is useless to any resolver that does not also carry the scope back to the
//! caller. When there is no global address (a LAN with no router
//! advertisements), [`edge_mdns::host::Host::ipv6`] stays at
//! [`Ipv6Addr::UNSPECIFIED`], which `edge-mdns` reads as "no AAAA to give":
//! an `AAAA` query gets no reply at all, the querier times out, and the
//! responder carries on.
//!
//! # Known limitations
//!
//! - No name-conflict probing. A second `coffee.local` on the same LAN would
//!   produce two answers for one name; the spec's probe-and-rename dance is not
//!   implemented here (nor by `edge-mdns`).
//! - Same-LAN only, by construction: multicast to 224.0.0.251 has a TTL of 1
//!   and is not routed. Scraping from elsewhere still needs the IP or a DHCP
//!   reservation.

extern crate alloc;

use alloc::boxed::Box;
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

use crate::memory;
use crate::net::{self, hostname};

/// DNS-SD instance name, i.e. what a service browser shows in its list. Free
/// text (spaces and all), unlike the hostname.
pub const SERVICE_INSTANCE: &str = "Jura coffee counter";
/// The same, for the responder on the setup access point. A different name
/// because it is a different service: that instance's port 80 answers a form,
/// not an exposition.
const SETUP_INSTANCE: &str = "Jura coffee setup";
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
/// Datagrams the socket can hold per direction. Kept small: the responder
/// handles a query to completion before reading the next one, and a dropped
/// mDNS query is re-asked by the querier.
const PACKET_METADATA: usize = 2;

/// How often the stack's addresses are re-read to notice a lease change or a
/// SLAAC prefix change.
const ADDRESS_POLL_INTERVAL: Duration = Duration::from_secs(5);
/// Backoff before rebuilding the responder after it failed — either at the
/// bind/join, or by its `run` returning — so a persistent failure cannot spin.
/// Not applied when the rebuild is because the addresses moved, which is not a
/// failure.
const BIND_RETRY_DELAY: Duration = Duration::from_secs(5);

/// What one responder says about itself.
///
/// The two responders differ only in these three strings and in which stack
/// they run on. An `embassy_executor::task` cannot be generic, so the tasks are
/// thin wrappers that hand this to one shared [`run`].
#[derive(Clone, Copy)]
struct Announcement {
    /// Which responder this is, for the log lines.
    label: &'static str,
    /// DNS-SD instance name.
    instance: &'static str,
    /// The `path` TXT key: where on port 80 the interesting thing lives.
    path: &'static str,
}

/// The addresses the responder advertises, i.e. everything a rebuild keys on.
///
/// `ipv6` is [`Ipv6Addr::UNSPECIFIED`] when the stack has no global IPv6
/// address, which is the value [`edge_mdns::host::Host`] reads as "do not
/// publish an AAAA".
#[derive(Clone, Copy, PartialEq, Eq)]
struct Addresses {
    ipv4: Ipv4Addr,
    ipv6: Ipv6Addr,
}

/// Answers mDNS queries for `coffee.local` on the station, forever.
///
/// Runs independently of the BLE polling loop and of the HTTP server: it only
/// needs the stack to have an address.
#[embassy_executor::task]
pub async fn respond(stack: Stack<'static>) {
    // Const-initialized so the buffers sit in .bss and stay out of the task's
    // future. `UdpBuffers` is not `Sync`, hence the cell rather than a bare
    // static.
    static SOCKET_BUFS: ConstStaticCell<UdpBuffers<1, PACKET_LEN, PACKET_LEN, PACKET_METADATA>> =
        ConstStaticCell::new(UdpBuffers::new());
    // The message buffers must be `Sync` to be `static`, so they take a
    // critical-section mutex instead of `NoopRawMutex`. This task is their only
    // user, so it is never contended.
    static RECV_BUF: VecBufAccess<CriticalSectionRawMutex, PACKET_LEN> = VecBufAccess::new();
    static SEND_BUF: VecBufAccess<CriticalSectionRawMutex, PACKET_LEN> = VecBufAccess::new();

    run(
        stack,
        SOCKET_BUFS.take(),
        &RECV_BUF,
        &SEND_BUF,
        Announcement {
            label: "mdns",
            instance: SERVICE_INSTANCE,
            path: "/metrics",
        },
    )
    .await;
}

/// The same, on the setup access point.
///
/// Makes `http://coffee.local/`, which the panel prints under the literal-IP QR
/// code, reach the setup form from a device that has joined the hotspot.
///
/// Its own buffers rather than the station responder's, because both can be
/// live at once: the ApSta mode a failing station provisions into keeps
/// retrying, and a station that comes back stays up for `net::STABLE_LINK`
/// before the reboot.
///
/// Parked in [`net::provisioning_active`] until the access point exists: the
/// softAP stack is statically addressed, so [`net::wait_ipv4`] returns
/// immediately whether or not anything is beaconing. The buffers and the
/// future come from the heap only then, like [`crate::provisioning`]'s.
#[embassy_executor::task]
pub async fn respond_setup(stack: Stack<'static>) {
    net::provisioning_active().await;

    let socket_bufs = memory::claim("the setup mDNS socket", UdpBuffers::new).await;
    let recv_buf = memory::claim("a setup mDNS packet", VecBufAccess::new).await;
    let send_buf = memory::claim("a setup mDNS packet", VecBufAccess::new).await;
    let running = memory::claim("the setup mDNS responder", || {
        run(
            stack,
            &socket_bufs,
            &recv_buf,
            &send_buf,
            Announcement {
                label: "mdns/setup",
                instance: SETUP_INSTANCE,
                // The setup server has no `/metrics`; the form is at `/`.
                path: "/",
            },
        )
    })
    .await;
    Box::into_pin(running).await;
}

/// One responder, forever: wait for an address, advertise it, rebuild when it
/// moves.
///
/// The advertised `A`/`AAAA` records have to match the addresses we hold, and a
/// DHCP renewal or a changed SLAAC prefix can move either. The addresses are
/// baked into the [`Host`] the responder borrows, so the whole responder is
/// rebuilt around the new ones: [`run_until_address_changes`] owns one
/// [`Addresses`]' worth of responder, and this loop restarts it. Expect one
/// extra rebuild at boot, when SLAAC's global address lands after the DHCPv4
/// lease.
///
/// A plain `async fn` because `embassy_executor::task` cannot be generic, and
/// instances of one declaration share one pool and its statics: the two
/// wrappers above own the statics.
async fn run(
    stack: Stack<'static>,
    socket_bufs: &UdpBuffers<1, PACKET_LEN, PACKET_LEN, PACKET_METADATA>,
    recv_buf: &VecBufAccess<CriticalSectionRawMutex, PACKET_LEN>,
    send_buf: &VecBufAccess<CriticalSectionRawMutex, PACKET_LEN>,
    announcement: Announcement,
) {
    let udp = Udp::new(stack, socket_bufs);

    loop {
        // Nothing to advertise without an address, and waiting for one is also
        // what gates the responder on the Wi-Fi link being up at all.
        let addresses = wait_for_addresses(&stack).await;

        if addresses.ipv6.is_unspecified() {
            info!(
                "{}: advertising {}.local as {}",
                announcement.label,
                hostname(),
                addresses.ipv4
            );
        } else {
            info!(
                "{}: advertising {}.local as {} / {}",
                announcement.label,
                hostname(),
                addresses.ipv4,
                addresses.ipv6
            );
        }
        run_until_address_changes(&stack, &udp, addresses, recv_buf, send_buf, announcement).await;
    }
}

/// Serves mDNS for `addresses` until either the responder fails or the stack's
/// configuration moves away from them.
///
/// Every failure path waits [`BIND_RETRY_DELAY`] before returning, because the
/// caller's only reaction to a return is to build the whole thing again.
async fn run_until_address_changes(
    stack: &Stack<'static>,
    udp: &Udp<'_>,
    addresses: Addresses,
    recv_buf: &VecBufAccess<CriticalSectionRawMutex, PACKET_LEN>,
    send_buf: &VecBufAccess<CriticalSectionRawMutex, PACKET_LEN>,
    announcement: Announcement,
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
                warn!(
                    "{}: could not bind/join the multicast group: {}",
                    announcement.label, e
                );
                Timer::after(BIND_RETRY_DELAY).await;
                return;
            }
        };
    let (recv, send) = socket.split();

    let host = Host {
        hostname: hostname(),
        ipv4: addresses.ipv4,
        // The global SLAAC address, or `UNSPECIFIED` when there is none — in
        // which case `edge-mdns` publishes no AAAA record. See the module docs
        // for why this is served over the IPv4 socket above.
        ipv6: addresses.ipv6,
        ttl: RECORD_TTL,
    };
    let service = Service {
        name: announcement.instance,
        priority: 0,
        weight: 0,
        service: SERVICE_TYPE,
        protocol: SERVICE_PROTOCOL,
        port: crate::http::PORT,
        service_subtypes: &[],
        // Conventional for `_http._tcp`: browsers that understand it land on
        // this path. On the station `/` serves the same body as `/metrics`.
        txt_kvs: &[("path", announcement.path)],
    };

    // Tells `edge-mdns` the host data changed. It is never signalled, since a
    // changed address restarts the whole responder; the broadcast loop parks on
    // it after the initial unsolicited announcement.
    let signal = Signal::<NoopRawMutex, ()>::new();

    let mdns = io::Mdns::new(
        Some(Ipv4Addr::UNSPECIFIED),
        // No IPv6 interface: there is no `ff02::fb` socket for the unsolicited
        // announcement. The AAAA record still travels over the IPv4 socket
        // (see the module docs).
        None,
        recv,
        send,
        recv_buf,
        send_buf,
        // Only used to pick the 20-120 ms randomized response delay the spec
        // asks for.
        esp_hal::rng::Rng::new(),
        &signal,
    );

    // `ServiceAnswers` already emits the host's own A record alongside the
    // SRV/TXT/PTR set, so the `Host` does not need to be chained in separately.
    let handler = HostAnswersMdnsHandler::new(ServiceAnswers::new(&host, &service));

    match select(mdns.run(handler), wait_for_address_change(stack, addresses)).await {
        // The responder gave up on its own. The caller rebuilds immediately, so
        // back off as the bind path does, or a failure that reproduces on every
        // packet becomes a tight rebind/rejoin loop.
        Either::First(Ok(())) => {
            warn!("{}: responder stopped", announcement.label);
            Timer::after(BIND_RETRY_DELAY).await;
        }
        Either::First(Err(e)) => {
            warn!("{}: responder failed: {}", announcement.label, e);
            Timer::after(BIND_RETRY_DELAY).await;
        }
        // Not a failure and not rate-limited: an address change is bounded by
        // ADDRESS_POLL_INTERVAL already, and the new records should go out at
        // once.
        Either::Second(()) => info!(
            "{}: addresses changed, restarting the responder",
            announcement.label
        ),
    }
}

/// The addresses to advertise right now, or `None` when there is no IPv4 one.
///
/// Gated on IPv4, the primary path, matching [`crate::net::wait_for_ip`]. A
/// missing IPv6 address is not a reason to withhold the `A` record.
fn current_addresses(stack: &Stack<'static>) -> Option<Addresses> {
    Some(Addresses {
        ipv4: stack.config_v4()?.address.address(),
        ipv6: stack
            .config_v6()
            .map_or(Ipv6Addr::UNSPECIFIED, |config| config.address.address()),
    })
}

/// Waits for the stack to have the addresses to advertise and returns them.
///
/// Uses [`net::wait_ipv4`] rather than `wait_config_up`: at boot SLAAC often
/// finishes before the DHCPv4 handshake, and there is no `A` record to publish
/// until it has. IPv6 is read afterwards rather than waited for.
async fn wait_for_addresses(stack: &Stack<'static>) -> Addresses {
    let ipv4 = net::wait_ipv4(stack, ADDRESS_POLL_INTERVAL)
        .await
        .address
        .address();
    Addresses {
        ipv4,
        ipv6: stack
            .config_v6()
            .map_or(Ipv6Addr::UNSPECIFIED, |config| config.address.address()),
    }
}

/// Returns once the stack's addresses differ from `current` (including when
/// IPv4 is lost entirely, e.g. the link dropped, and including a global IPv6
/// address appearing or expiring).
///
/// Polled rather than event-driven because `embassy-net` exposes no "config
/// changed" await; at [`ADDRESS_POLL_INTERVAL`] the cost is negligible and the
/// worst case is a few seconds of answering with the previous addresses, which
/// queriers re-resolve anyway.
async fn wait_for_address_change(stack: &Stack<'static>, current: Addresses) {
    loop {
        Timer::after(ADDRESS_POLL_INTERVAL).await;

        if current_addresses(stack) != Some(current) {
            return;
        }
    }
}
