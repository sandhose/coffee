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
//! The second one exists for one sentence on the panel: the provisioning
//! screen prints `coffee.local` under its literal-IP QR code, and a name that
//! only resolved on the network the board *cannot reach* would be worse than
//! not printing it. It costs a second set of buffers rather than sharing the
//! first's, because both can be live at once — the ApSta mode a failing
//! station provisions into never stops retrying.
//!
//! # AAAA over an IPv4 socket
//!
//! The responder owns exactly one UDP socket, bound to `0.0.0.0:5353` and
//! joined to `224.0.0.251`. The `AAAA` record is served over *that* socket,
//! and the `ff02::fb` group is not joined at all.
//!
//! This is not a shortcut around a missing capability — it is a deliberate
//! trade. Nothing in mDNS ties a record's type to the transport it is carried
//! over: a querier that asks for `AAAA coffee.local` over IPv4 multicast gets
//! the answer it asked for, and both mDNSResponder and Avahi query over
//! whichever families they have and merge the answers. A second socket on
//! `[::]:5353` would buy only the case of a querier that has IPv6 and *not*
//! IPv4 on the same segment, and it would cost another `embassy-net` socket
//! slot plus another 2 x [`PACKET_LEN`] of buffers, for a board whose primary
//! path is the IPv4 DHCP reservation anyway.
//!
//! Only the **global** SLAAC address is published, never the link-local one:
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
/// Datagrams the socket can hold per direction. One is enough: the responder
/// handles a query to completion before reading the next one, and a dropped
/// mDNS query is simply re-asked by the querier.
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
/// The two responders in this module differ in exactly these three strings and
/// in which stack they run on; everything below is shared. Keeping the
/// difference in a value rather than in a second copy of the loop is what
/// stops the two from drifting — an `embassy_executor::task` cannot be
/// generic, so the tasks are thin wrappers around one inner function and this
/// is what they hand it.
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
/// address, which is exactly the value [`edge_mdns::host::Host`] wants for "do
/// not publish an AAAA" — so the "no IPv6" case needs no `Option` and no
/// special casing beyond the log line.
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
/// This is what makes `http://coffee.local/` genuinely reach the setup form on
/// an Apple device that has joined the hotspot — the panel prints that name
/// under the literal-IP QR code, and without a responder on *this* interface
/// it would be a name that only ever worked on the network the board cannot
/// reach.
///
/// Its own buffers rather than the station responder's, because both can be
/// live at once: the ApSta mode a failing station provisions into keeps
/// retrying, and a station that comes back stays up for `net::STABLE_LINK`
/// before the reboot.
///
/// Parked in [`net::provisioning_active`] until the access point exists. That
/// gate is what stands in for the address wait everywhere else in this module:
/// the softAP stack is statically addressed, so [`net::wait_ipv4`] below
/// returns immediately whether or not anything is beaconing.
#[embassy_executor::task]
pub async fn respond_setup(stack: Stack<'static>) {
    net::provisioning_active().await;

    static SOCKET_BUFS: ConstStaticCell<UdpBuffers<1, PACKET_LEN, PACKET_LEN, PACKET_METADATA>> =
        ConstStaticCell::new(UdpBuffers::new());
    static RECV_BUF: VecBufAccess<CriticalSectionRawMutex, PACKET_LEN> = VecBufAccess::new();
    static SEND_BUF: VecBufAccess<CriticalSectionRawMutex, PACKET_LEN> = VecBufAccess::new();

    run(
        stack,
        SOCKET_BUFS.take(),
        &RECV_BUF,
        &SEND_BUF,
        Announcement {
            label: "mdns/setup",
            instance: SETUP_INSTANCE,
            // The setup server has no `/metrics`; `/` is its whole point.
            path: "/",
        },
    )
    .await;
}

/// One responder, forever: wait for an address, advertise it, rebuild when it
/// moves.
///
/// The advertised `A`/`AAAA` records have to match the addresses we actually
/// hold, and a DHCP renewal or a changed SLAAC prefix can move either. Rather
/// than mutating the running responder (the addresses are baked into the
/// [`Host`] it borrows), the whole responder is torn down and rebuilt around
/// the new ones: [`run_until_address_changes`] owns one [`Addresses`]' worth of
/// responder, and this loop restarts it. Rebuilds happen at most once per
/// address change, so the churn is irrelevant — including the extra one at
/// boot, when SLAAC's global address typically lands a moment after the DHCPv4
/// lease.
///
/// A plain `async fn` rather than a task because `embassy_executor::task`
/// cannot be generic, and instances of one declaration share one pool and its
/// statics: the two wrappers above own the statics, this owns the behaviour.
async fn run(
    stack: Stack<'static>,
    socket_bufs: &'static UdpBuffers<1, PACKET_LEN, PACKET_LEN, PACKET_METADATA>,
    recv_buf: &'static VecBufAccess<CriticalSectionRawMutex, PACKET_LEN>,
    send_buf: &'static VecBufAccess<CriticalSectionRawMutex, PACKET_LEN>,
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
    udp: &Udp<'static>,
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
        // the canonical metrics path. `/` serves the same body, so a browser
        // that ignores the key is not left staring at a 404 either.
        txt_kvs: &[("path", announcement.path)],
    };

    // `edge-mdns` uses this to be told the host data changed under it. We never
    // change it in place — a changed address restarts the whole responder — so
    // it is only ever the thing its broadcast loop parks on after the initial
    // unsolicited announcement.
    let signal = Signal::<NoopRawMutex, ()>::new();

    let mdns = io::Mdns::new(
        Some(Ipv4Addr::UNSPECIFIED),
        // No IPv6 *interface*: the responder has no `ff02::fb` socket to
        // broadcast its unsolicited announcement on (see the module docs).
        // This says nothing about the AAAA record, which travels over the IPv4
        // socket like every other answer.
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

    match select(mdns.run(handler), wait_for_address_change(stack, addresses)).await {
        // The responder gave up on its own. The caller rebuilds immediately, so
        // without a delay a failure that reproduces on every packet (a socket
        // the stack keeps refusing, say) would be a tight rebind/rejoin loop —
        // the same reason the bind path above backs off, and the same remedy.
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
/// IPv4 is what the responder is gated on, matching [`crate::net::wait_for_ip`]
/// and for the same reason: it is the primary path, and an `A`-less
/// `coffee.local` would be a regression for every existing user of the name.
/// A missing IPv6 address is not a reason to withhold the `A` record.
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
/// The IPv4 wait is [`net::wait_ipv4`] because the reason it cannot just be
/// `wait_config_up` is not this module's: at boot SLAAC routinely finishes
/// before the DHCPv4 handshake does, and there is no `A` record to publish
/// until it has. IPv6 is read afterwards rather than waited for, since a
/// missing `AAAA` is not a reason to withhold the `A`.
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
