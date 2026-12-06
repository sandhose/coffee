//! Waiting for an address and logging it: [`wait_for_ip`], [`wait_ipv4`] and
//! the IPv6 helpers behind them.

use defmt::{debug, info};
use embassy_net::{Ipv6Cidr, Stack, StaticConfigV4};
use embassy_time::{Duration, Instant, Timer};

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
