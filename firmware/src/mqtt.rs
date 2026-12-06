//! Every cup of coffee, on an MQTT topic, at least once.
//!
//! `/metrics` answers "how many espressos has this machine ever made?" and a
//! scrape's resolution is the scrape interval. This is the other half: a
//! [`BrewEvent`] is a *thing that happened at a moment*, and a home automation
//! that wants to react to one — turn a light on, log the cup, tell a phone —
//! needs it pushed, not polled. So this module publishes each event as one JSON
//! message at QoS 1 and nothing else: no subscriptions, no commands, no
//! discovery payloads.
//!
//! ```text
//! coffee/<hostname>/brew     {"product":"Espresso","code":2,...}   QoS 1
//! coffee/<hostname>/status   online / offline (retained)           QoS 1 / will
//! ```
//!
//! # Off unless asked
//!
//! `mqtt_broker` unset means this task logs one line and returns. That is the
//! whole opt-in: a board nobody has pointed at a broker spends no socket, no
//! `.bss` beyond what is already linked in, and no reconnect loop. See
//! [`crate::config`] for the two keys and CONFIG.md for their rules.
//!
//! # What "at least once" buys, and what it does not
//!
//! QoS 1 plus a session the broker keeps ([`SESSION_EXPIRY_SECS`]) means a
//! publish that was written but not acknowledged is replayed on the next
//! connection rather than lost — which is why `minimq`'s [`Session`] outlives
//! every [`Connection`] here. A consumer must therefore expect a duplicate
//! after a bad link, and the payload gives it what it needs to deduplicate: a
//! synthetic event carries no timestamp of its own, but a live one does.
//!
//! It does not buy ordering across a reboot, and it does not buy delivery of a
//! brew made while the board was off. The machine's counters are the only
//! witness to those, and [`crate::history`] reconciles them into *synthetic*
//! events which go out here like any other — dated to the moment the counter
//! read revealed them, and marked `"source":"synthetic"` so a consumer can tell
//! a measurement from an inference.
//!
//! # The catch-up ring
//!
//! [`crate::brew`]'s channel holds four events and drops the *oldest* when a
//! consumer is slow — correct for its purpose (a publisher that must never
//! block) and useless for an outage. So this task's first duty on every path,
//! connected or not, is to move whatever the channel has into a
//! [`Deque`] of its own ([`RING_LEN`]), and only then to publish. Every wait in
//! here — the backoff, the wait for a DHCP lease, the wait for an ACK — is a
//! [`select`] against that drain, which is what makes "the broker was down for
//! ten minutes" cost nothing but the ring's depth.
//!
//! An event only leaves the ring once `minimq` has accepted it, so a publish
//! that fails on a dying socket is still there for the next connection. The ring
//! overflowing drops the **oldest** event, on the same argument the channel
//! does: the newest cup is the one somebody is standing in front of.
//!
//! # Not on the watchdog
//!
//! Deliberately, like the display and the card reader (see `main`). A network
//! task may legitimately sit in a ten-minute backoff because the broker is off,
//! and rebooting the BLE bridge over that would be the tail wagging the dog.

use core::convert::Infallible;
use core::fmt::Write as _;
use core::future::Future;

use coffee_core::event::BrewEvent;
use coffee_core::mqtt::{Stamps, write_brew};
use defmt::{debug, error, info, warn};
use embassy_futures::select::{Either, select};
use embassy_net::dns::DnsQueryType;
use embassy_net::tcp::TcpSocket;
use embassy_net::{IpEndpoint, Stack};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::pubsub::{Subscriber, WaitResult};
use embassy_time::{Duration, Instant, Timer};
use heapless::{Deque, String};
use minimq::{
    Buffers, ConfigBuilder, ConnectEvent, Error, PubError, Publication, QoS, ResourceError,
    Session, Will,
};
use portable_atomic::{AtomicU32, Ordering};
use static_cell::ConstStaticCell;

use crate::config::{self, Key};
use crate::{brew, clock};

/// What the brew channel hands over, on the one slot [`crate::brew`] reserved
/// for this task.
type Brews = Subscriber<'static, CriticalSectionRawMutex, BrewEvent, 4, 2, 1>;

/// Events waiting for a broker.
type Ring = Deque<BrewEvent, RING_LEN>;

/// Brews the catch-up ring holds while there is nowhere to publish them.
///
/// Sixteen, which is a whole day's coffee for the machine this was written for
/// (the busiest observed day is 11 cups) and 640 bytes of `.bss` at 40 bytes per
/// [`BrewEvent`]. The depth is what an *outage* costs, not what a slow consumer
/// costs — the channel absorbs the latter — so the question it answers is "how
/// long may the broker be down before a cup is lost?", and the answer is a day
/// rather than the four events the channel alone would give.
const RING_LEN: usize = 16;

/// Receive buffer for the TCP socket, in bytes.
///
/// Everything this task reads is an acknowledgement: `CONNACK`, `PUBACK`,
/// `PINGRESP` — tens of bytes each, and `minimq` is told never to accept an
/// inbound packet larger than [`SESSION_RX_LEN`] anyway. 512 is the receive
/// window, not a packet size, and this one is generous for a stream that carries
/// no data in this direction.
const TCP_RX_LEN: usize = 512;

/// Transmit buffer for the TCP socket, in bytes.
///
/// Sized to hold one whole `PUBLISH` (see [`SESSION_TX_LEN`]) so the common case
/// is a single `write` and a single segment. It is not a *limit*: `minimq` writes
/// through the partial-write path (`written < len` and try again), so a smaller
/// buffer would only cost round trips.
const TCP_TX_LEN: usize = 512;

/// `minimq`'s inbound packet buffer, in bytes.
///
/// One packet at a time, and this figure is also what the `CONNECT` advertises
/// as `Maximum Packet Size` — so a broker cannot legally send more than this,
/// and a broker that does is a protocol error rather than a corrupted read. The
/// largest thing a session with no subscriptions can receive is a `CONNACK` with
/// its properties, which is well under a hundred bytes.
const SESSION_RX_LEN: usize = 256;

/// `minimq`'s outbound arena, in bytes: encoding scratch *plus* every QoS 1
/// packet still waiting for its `PUBACK`.
///
/// One `PUBLISH` at its worst is [`coffee_core::mqtt::MAX_PAYLOAD_LEN`] (256) of
/// payload, [`TOPIC_LEN`] (71) of topic and a header, i.e. under 340 bytes. 768
/// therefore holds one worst-case publish in flight plus the scratch the next
/// encode needs — and a real payload is ~150 bytes, so in practice several. The
/// CONNECT packet stays reserved out of the arena for the whole session. Being
/// too small is never corruption: a nearly full arena returns
/// [`Error::NotReady`], which [`Outcome::Deferred`] handles by waiting for an
/// ACK, but an encode that starts and runs out of room fails as
/// `PubError::Payload` or `Error::Resource`, which drop the event.
const SESSION_TX_LEN: usize = 768;

/// How long the socket may go without hearing anything before `embassy-net`
/// aborts it.
///
/// Not a nicety: without it, a write onto a link whose far end has vanished
/// retransmits forever and this task — which is deliberately off the watchdog —
/// parks in it for good. `minimq`'s keepalive only covers the *read* side, since
/// it can only notice a missing `PINGRESP` while it is waiting for one.
///
/// 90 seconds is the number that makes both true: a healthy connection is never
/// silent for that long (the `PINGREQ`/`PINGRESP` pair below runs every
/// [`KEEPALIVE_SECS`]), and a dead one turns into a `ConnectionReset` — i.e. a
/// transport error `minimq` reports as a disconnect — within half a minute of
/// the ping that should have answered it.
const SOCKET_TIMEOUT: Duration = Duration::from_secs(90);

/// MQTT keepalive, in seconds.
///
/// `minimq` sends a `PINGREQ` five seconds before this expires and gives up on
/// the connection if the `PINGRESP` does not arrive within five more. That is
/// the *only* liveness check on the socket — deliberately, since a TCP-level
/// read timeout short enough to notice a dead link would also kill a healthy
/// idle connection, and `minimq` treats a timed-out read as a disconnect
/// anyway. Sixty seconds is the usual default and costs two packets a minute.
const KEEPALIVE_SECS: u16 = 60;

/// How long the broker is asked to keep the session after the socket dies.
///
/// Non-zero is the point: at zero the broker discards the session on
/// disconnect, and with it the QoS 1 state that makes an unacknowledged publish
/// replayable. An hour covers every outage this ring can outlast (see
/// [`RING_LEN`]) — past that the ring is the thing that has lost data, not the
/// session.
const SESSION_EXPIRY_SECS: u32 = 3600;

/// First retry delay after a failed connection, doubling per consecutive
/// failure up to [`MAX_BACKOFF_SECS`]. The same fixed-cap exponential shape
/// [`crate::clock::sync`] and `net::connection_task` use.
const INITIAL_BACKOFF_SECS: u64 = 15;

/// Ceiling on the retry delay. Fifteen minutes, matching the clock's: long
/// enough that a board on a network with no broker costs nothing, short enough
/// that publishing resumes within a quarter hour of one appearing.
const MAX_BACKOFF_SECS: u64 = 15 * 60;

/// How often the stack is re-checked while waiting for the IPv4 configuration
/// the resolver list rides in on. [`crate::clock`]'s figure, for the same
/// reason: `embassy-net` exposes no "config changed" await.
const CONFIG_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// The default topic prefix's first level, i.e. `coffee/<hostname>` when
/// `mqtt_topic` is unset.
const DEFAULT_PREFIX_ROOT: &str = "coffee/";

/// Suffix for the brew stream.
const BREW_SUFFIX: &str = "/brew";

/// Suffix for the availability topic.
const STATUS_SUFFIX: &str = "/status";

/// Retained payload published on connect.
const ONLINE: &str = "online";

/// Retained payload the broker publishes on our behalf when the connection dies
/// without a `DISCONNECT` (see [`Will`]).
const OFFLINE: &[u8] = b"offline";

/// Longest topic prefix this firmware can be asked for: a stored `mqtt_topic`,
/// or the default built out of a hostname.
pub const PREFIX_LEN: usize = {
    let stored = Key::MqttTopic.max_len();
    let default = DEFAULT_PREFIX_ROOT.len() + Key::Hostname.max_len();
    if stored > default { stored } else { default }
};

/// Longest whole topic: a prefix plus the longer of the two suffixes.
const TOPIC_LEN: usize = PREFIX_LEN + STATUS_SUFFIX.len();

// `minimq` copies the client id into a `String<64>` and a will topic into a
// `String<128>`, and `Config::client_id()` and `Will::new()` *fail* rather
// than truncate. Neither can, given the store's own limits — asserted here so that
// raising a `Key::max_len` cannot quietly turn one of those into a runtime
// error path that only fires on a board with a long name.
const _: () = {
    assert!(Key::Hostname.max_len() <= 64);
    assert!(TOPIC_LEN <= 128);
    // The suffixes are appended to a prefix of at most `PREFIX_LEN`, so the
    // shorter one has to fit the same buffer the longer one sized.
    assert!(BREW_SUFFIX.len() <= STATUS_SUFFIX.len());
};

/// Brew messages the client has accepted for delivery, since boot. Exported as
/// `jura_mqtt_published_total`.
///
/// `Relaxed` throughout, like [`crate::brew`]'s counters: one writer (this task)
/// and readers that only ever print the value.
static PUBLISHED: AtomicU32 = AtomicU32::new(0);

/// Brew events that will never be published — dropped by a full ring or refused
/// by the session. Exported as `jura_mqtt_dropped_total`.
static DROPPED: AtomicU32 = AtomicU32::new(0);

/// Sessions established with the broker, resumed ones included. Exported as
/// `jura_mqtt_connects_total`.
static CONNECTS: AtomicU32 = AtomicU32::new(0);

/// The three counters, or `None` on a board with no broker configured — where
/// they are all structurally zero and [`coffee_core::render`] omits the series
/// rather than claiming a publisher that never connects.
pub fn counters() -> Option<coffee_core::render::Mqtt> {
    config::mqtt_broker()?;
    Some(coffee_core::render::Mqtt {
        published: PUBLISHED.load(Ordering::Relaxed),
        dropped: DROPPED.load(Ordering::Relaxed),
        connects: CONNECTS.load(Ordering::Relaxed),
    })
}

/// The TCP socket's buffers.
///
/// A [`ConstStaticCell`] rather than locals, like [`crate::clock`]'s and
/// [`crate::mdns`]'s: const-initialised into `.bss`, and out of the task's
/// future. Taken once, then re-borrowed per connection — the socket is dropped
/// at the end of every attempt, which is also what releases its slot in the
/// stack's `SocketSet` (see `net::SOCKET_COUNT`).
struct SocketBuffers {
    rx: [u8; TCP_RX_LEN],
    tx: [u8; TCP_TX_LEN],
}

impl SocketBuffers {
    const fn new() -> Self {
        Self {
            rx: [0; TCP_RX_LEN],
            tx: [0; TCP_TX_LEN],
        }
    }
}

/// `minimq`'s packet buffers, which belong to the [`Session`] and therefore
/// outlive every connection.
struct SessionBuffers {
    rx: [u8; SESSION_RX_LEN],
    tx: [u8; SESSION_TX_LEN],
}

impl SessionBuffers {
    const fn new() -> Self {
        Self {
            rx: [0; SESSION_RX_LEN],
            tx: [0; SESSION_TX_LEN],
        }
    }
}

/// What one publish attempt came to.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
enum Outcome {
    /// `minimq` has the packet; the event may leave the ring.
    Sent,
    /// Local capacity, not the network: the arena or the in-flight table is
    /// full, and an `ACK` will free it. Keep the event and try again after
    /// driving the connection.
    Deferred,
    /// This event will never publish — its payload does not fit, or the request
    /// is not one MQTT accepts. Dropped, loudly, because retrying it forever
    /// would block every event behind it.
    Undeliverable,
    /// The connection is gone. Keep the event; reconnect.
    Lost,
}

/// The topic prefix in force: `mqtt_topic` if one is stored, else
/// `coffee/<hostname>`.
///
/// The default is built rather than stored because that is what makes one OTA
/// image sensible on two boards: rename a board and its topics follow, with
/// nothing to keep in step. [`crate::config::mqtt_topic`] is the stored half.
///
/// Cannot truncate: [`PREFIX_LEN`] is the larger of the two possibilities by
/// construction.
pub fn topic_prefix() -> String<PREFIX_LEN> {
    let mut prefix = String::new();
    match config::mqtt_topic() {
        Some(stored) => {
            let _ = prefix.push_str(stored);
        }
        None => {
            let _ = prefix.push_str(DEFAULT_PREFIX_ROOT);
            let _ = prefix.push_str(config::hostname());
        }
    }
    prefix
}

/// Publishes every completed brew to the configured broker, forever.
///
/// Spawn once, with the station stack; it waits for a lease on its own like
/// every other stack consumer (see [`crate::net::start`]). Returns immediately —
/// and says why — when there is no broker configured or no brew-event slot left,
/// which are the only two ways this task ever ends.
#[embassy_executor::task]
pub async fn publish(stack: Stack<'static>) {
    let Some((host, port)) = config::mqtt_broker() else {
        info!(
            "mqtt: no {} configured, not publishing anything",
            Key::MqttBroker
        );
        return;
    };

    // Acquired at task start, like the history task's, and fatal here where it
    // is only a resolution loss there: without the subscription this task has
    // nothing whatsoever to publish, so idling with a socket open would be
    // worse than saying so and stopping.
    let Some(mut brews) = brew::events() else {
        error!("mqtt: no brew-event slot left, the publisher cannot see any brews");
        return;
    };

    let prefix = topic_prefix();
    let mut brew_topic: String<TOPIC_LEN> = String::new();
    let mut status_topic: String<TOPIC_LEN> = String::new();
    // Infallible by the const assertions above; a truncated topic would publish
    // somewhere subtly wrong, so it is worth not being silent about it either
    // way.
    if write!(brew_topic, "{prefix}{BREW_SUFFIX}").is_err()
        || write!(status_topic, "{prefix}{STATUS_SUFFIX}").is_err()
    {
        error!("mqtt: the topic does not fit {=usize} bytes", TOPIC_LEN);
        return;
    }
    info!(
        "mqtt: publishing to {}:{=u16} as {}, topics under {}",
        host,
        port,
        config::hostname(),
        prefix.as_str()
    );

    static SESSION_BUFS: ConstStaticCell<SessionBuffers> =
        ConstStaticCell::new(SessionBuffers::new());
    static SOCKET_BUFS: ConstStaticCell<SocketBuffers> = ConstStaticCell::new(SocketBuffers::new());
    let session_bufs = SESSION_BUFS.take();
    let socket_bufs = SOCKET_BUFS.take();

    // The will is the other half of the retained `online` published below: a
    // board that loses power mid-brew cannot tell anyone, so the broker is
    // asked to do it. Retained, so that a subscriber connecting afterwards
    // learns the board is down instead of learning nothing.
    let will = match Will::new(&status_topic, OFFLINE, &[]) {
        Ok(will) => will.retained(),
        Err(e) => {
            error!("mqtt: the will is not usable: {}", e);
            return;
        }
    };
    let builder = match ConfigBuilder::new(Buffers::new(&mut session_bufs.rx, &mut session_bufs.tx))
        .client_id(config::hostname())
        .and_then(|builder| builder.will(will))
    {
        Ok(builder) => builder
            .keepalive_interval(KEEPALIVE_SECS)
            .session_expiry_interval(SESSION_EXPIRY_SECS),
        Err(e) => {
            error!("mqtt: the session configuration is not usable: {}", e);
            return;
        }
    };
    // Outlives every connection, which is what makes an unacknowledged QoS 1
    // publish replayable rather than lost (see the module docs).
    let mut session = Session::new(builder);

    let mut ring = Ring::new();
    let mut backoff_secs = INITIAL_BACKOFF_SECS;

    loop {
        // Draining throughout, not just while connected: a brew made in the
        // thirty seconds between boot and a DHCP lease is exactly the one an
        // ordinary morning produces.
        never_lose(wait_for_resolver(&stack), &mut brews, &mut ring).await;

        let Some(address) = never_lose(resolve(&stack, host), &mut brews, &mut ring).await else {
            back_off(&mut backoff_secs, &mut brews, &mut ring).await;
            continue;
        };

        let mut socket = TcpSocket::new(stack, &mut socket_bufs.rx, &mut socket_bufs.tx);
        socket.set_timeout(Some(SOCKET_TIMEOUT));
        if let Err(e) = never_lose(
            socket.connect(IpEndpoint::new(address, port)),
            &mut brews,
            &mut ring,
        )
        .await
        {
            warn!("mqtt: cannot reach {}:{=u16}: {}", address, port, e);
            // Dropped here rather than at the end of the block, so a failed
            // attempt does not hold a `SocketSet` slot across the backoff.
            drop(socket);
            back_off(&mut backoff_secs, &mut brews, &mut ring).await;
            continue;
        }

        let mut connection = match never_lose(session.connect(socket), &mut brews, &mut ring).await
        {
            Ok(connection) => connection,
            Err(e) => {
                warn!("mqtt: the broker refused the session: {}", e);
                back_off(&mut backoff_secs, &mut brews, &mut ring).await;
                continue;
            }
        };
        match connection.connect_event() {
            ConnectEvent::Connected => info!("mqtt: connected, fresh session"),
            // The interesting one: the broker still had our session, so
            // anything it never acknowledged is being replayed right now.
            ConnectEvent::Reconnected => info!("mqtt: connected, session resumed"),
        }
        // Only a connection that got this far resets the backoff, or counts. A
        // broker that accepts a TCP connection and then rejects the `CONNECT` is
        // still a broker to back off from.
        backoff_secs = INITIAL_BACKOFF_SECS;
        CONNECTS.fetch_add(1, Ordering::Relaxed);

        // Availability first, so a subscriber that has been looking at a
        // retained `offline` sees it change before it sees a brew.
        let online = Publication::text(&status_topic, ONLINE)
            .qos(QoS::AtLeastOnce)
            .retain();
        // `Debug2Format` because `minimq::PubError` carries the payload
        // serialisation error and therefore derives `Debug` rather than
        // `defmt::Format`. It is unreachable for a `&str` payload — its error
        // type is `()` — and the interesting half prints either way.
        if let Err(e) = connection.publish(online).await {
            warn!(
                "mqtt: cannot publish the online status: {}",
                defmt::Debug2Format(&e)
            );
            drop(connection);
            back_off(&mut backoff_secs, &mut brews, &mut ring).await;
            continue;
        }

        serve(&mut connection, &brew_topic, &mut brews, &mut ring).await;
        // No graceful `disconnect()`: this only returns when the connection is
        // already dead, and a `DISCONNECT` would suppress the will on a link
        // that has just proved it cannot carry one.
        drop(connection);
        back_off(&mut backoff_secs, &mut brews, &mut ring).await;
    }
}

/// Drains the ring into `connection` and keeps the session alive until it dies.
///
/// Returns when the connection is gone, which is the only way out: every other
/// condition — a full arena, an event that will never publish, a brew arriving,
/// a keepalive falling due — is handled in here.
async fn serve<IO>(
    connection: &mut minimq::Connection<'_, '_, IO>,
    topic: &str,
    brews: &mut Brews,
    ring: &mut Ring,
) where
    IO: minimq::Io,
    // Only so that a lost connection can say why. Satisfied by
    // `embassy_net::tcp::Error`, the one transport this task has.
    IO::Error: defmt::Format,
{
    loop {
        // Oldest first, and an event only leaves the ring once `minimq` owns
        // it. `front()` rather than `pop_front()` for exactly that reason.
        while let Some(&event) = ring.front() {
            match send(connection, topic, event).await {
                // Both leave the ring; only one of them is coffee anybody will
                // hear about, which is the whole difference between the two
                // counters.
                Outcome::Sent => {
                    ring.pop_front();
                    PUBLISHED.fetch_add(1, Ordering::Relaxed);
                }
                Outcome::Undeliverable => {
                    ring.pop_front();
                    DROPPED.fetch_add(1, Ordering::Relaxed);
                }
                // Both mean "not now": stop draining and go drive the
                // connection, which is what produces the ACK that frees the
                // room. `poll` below waits rather than spins.
                Outcome::Deferred => break,
                // Kept in the ring, which is where a duplicate can come from:
                // `minimq` retains a QoS 1 packet the moment it encodes one, so
                // a publish that failed *while being written* is also queued for
                // replay on the next connection. That is what "at least once"
                // buys, and the payload is what a consumer deduplicates with
                // (see the module docs) — the alternative, dropping it here,
                // would trade a rare duplicate for a lost cup.
                Outcome::Lost => return,
            }
        }

        // Two things to wait for, and no ordering between them: the connection
        // needs driving (ACKs, replay, keepalive) whether or not anybody is
        // making coffee, and a brew must reach the ring whether or not the
        // broker is saying anything.
        match select(connection.poll(), brews.next_message()).await {
            // `Ok(Some(..))` is an inbound publish, which this session cannot
            // receive: it subscribes to nothing. Ignored rather than logged, in
            // case a broker is configured to push something anyway.
            Either::First(Ok(_)) => {}
            Either::First(Err(e)) => {
                warn!("mqtt: connection lost: {}", e);
                return;
            }
            Either::Second(message) => note(ring, message),
        }
    }
}

/// Publishes one event, or says why it did not.
async fn send<IO>(
    connection: &mut minimq::Connection<'_, '_, IO>,
    topic: &str,
    event: BrewEvent,
) -> Outcome
where
    IO: minimq::Io,
    IO::Error: defmt::Format,
{
    // Resolved here and not in the formatter: dating an uptime needs the anchor
    // this firmware holds, and `None` — an unsynced clock — is a field the
    // payload omits rather than a value it invents (see `coffee_core::mqtt`).
    let stamps = Stamps {
        at: clock::unix_at(event.at),
        started: event.started.and_then(clock::unix_at),
    };
    // Serialised straight into `minimq`'s packet buffer: the payload closure is
    // handed the arena, which is what keeps this task from owning a second
    // buffer whose only job is to be copied out of.
    let payload = |buf: &mut [u8]| write_brew(buf, &event, stamps);
    let publication = Publication::new(topic, payload).qos(QoS::AtLeastOnce);

    match connection.publish(publication).await {
        Ok(_) => {
            debug!(
                "mqtt: published product 0x{=u8:02x} ({}), {=u8} cup(s)",
                event.code, event.source, event.count
            );
            Outcome::Sent
        }
        // Our own formatter, against the room `minimq` had left. Not
        // retryable: the next attempt has the same buffer and the same event.
        Err(PubError::Payload(e)) => {
            error!(
                "mqtt: product 0x{=u8:02x} does not fit the packet buffer ({}), dropping it",
                event.code, e
            );
            Outcome::Undeliverable
        }
        Err(PubError::Session(e)) => match e {
            Error::NotReady | Error::Resource(ResourceError::InflightExhausted) => {
                Outcome::Deferred
            }
            // A packet that does not fit the arena at all, or one the broker
            // has declared too large. Both are configuration, not weather:
            // `SESSION_TX_LEN` needs raising, and until it is this event can
            // only block the ring.
            Error::Resource(_) => {
                error!(
                    "mqtt: product 0x{=u8:02x} does not fit a packet ({}), dropping it; \
                     SESSION_TX_LEN is too small",
                    event.code, e
                );
                Outcome::Undeliverable
            }
            Error::InvalidRequest => {
                error!(
                    "mqtt: the broker will not take product 0x{=u8:02x} ({}), dropping it",
                    event.code, e
                );
                Outcome::Undeliverable
            }
            e => {
                warn!("mqtt: publish failed, reconnecting: {}", e);
                Outcome::Lost
            }
        },
    }
}

/// Moves one channel message into the ring.
///
/// Overflow drops the **oldest** event, on [`crate::brew`]'s argument one layer
/// out: the ring exists so an outage costs resolution rather than the last cup,
/// and the newest cup is the one somebody is standing in front of.
fn note(ring: &mut Ring, message: WaitResult<BrewEvent>) {
    match message {
        WaitResult::Message(event) => {
            if ring.is_full() {
                let dropped = ring.pop_front();
                DROPPED.fetch_add(1, Ordering::Relaxed);
                warn!(
                    "mqtt: the catch-up ring is full at {=usize}, dropping the oldest brew \
                     (product 0x{=u8:02x})",
                    RING_LEN,
                    dropped.map_or(0, |event| event.code)
                );
            }
            // Infallible: the line above made room if there was none.
            let _ = ring.push_back(event);
            debug!(
                "mqtt: queued product 0x{=u8:02x}, {=usize} event(s) waiting",
                event.code,
                ring.len()
            );
        }
        // The channel dropped events before this task could take them, which
        // means this task was blocked in a publish for longer than four brews.
        // Unrecoverable here and self-healing one layer down: the counters will
        // reconcile them into synthetic events, which arrive on this same
        // channel.
        WaitResult::Lagged(missed) => warn!(
            "mqtt: the brew channel dropped {=u64} event(s) before they reached the ring",
            missed
        ),
    }
}

/// Runs `work` while still draining the brew channel into `ring`.
///
/// Every await in [`publish`] outside a live connection goes through this. The
/// alternative is a channel that quietly drops the fifth brew made during an
/// outage, and the whole reason the ring exists is not to do that.
async fn never_lose<F: Future>(work: F, brews: &mut Brews, ring: &mut Ring) -> F::Output {
    match select(work, drain(brews, ring)).await {
        Either::First(output) => output,
        Either::Second(never) => match never {},
    }
}

/// Never returns: moves every brew the channel hands over into `ring`.
async fn drain(brews: &mut Brews, ring: &mut Ring) -> Infallible {
    loop {
        note(ring, brews.next_message().await);
    }
}

/// Sleeps out the current backoff and doubles it, draining throughout.
async fn back_off(backoff_secs: &mut u64, brews: &mut Brews, ring: &mut Ring) {
    debug!("mqtt: retrying in {=u64} s", *backoff_secs);
    let deadline = Instant::now() + Duration::from_secs(*backoff_secs);
    *backoff_secs = (*backoff_secs * 2).min(MAX_BACKOFF_SECS);
    // Re-armed rather than pinned: `Timer::at` is an absolute deadline, so a
    // brew arriving in the middle does not extend the wait.
    loop {
        match select(Timer::at(deadline), brews.next_message()).await {
            Either::First(()) => return,
            Either::Second(message) => note(ring, message),
        }
    }
}

/// Waits until the stack has an IPv4 configuration, i.e. until DHCP has handed
/// over the resolver list [`Stack::dns_query`] needs.
///
/// Keyed on IPv4 for [`crate::clock::sync`]'s reason: SLAAC normally wins the
/// race to `wait_config_up` but contributes no resolvers, so treating "config
/// up" as "ready to resolve" would spend a backoff step on a query that could
/// not have worked.
async fn wait_for_resolver(stack: &Stack<'static>) {
    loop {
        stack.wait_config_up().await;
        if stack.config_v4().is_some() {
            return;
        }
        Timer::after(CONFIG_POLL_INTERVAL).await;
    }
}

/// Resolves the broker's host to one address, or `None`.
///
/// `dns_query` recognises an address literal itself and answers without a query
/// at all, so `mqtt_broker = 192.0.2.7` costs nothing and needs no branch here.
/// The first answer is the one used, unlike [`crate::clock::sync`]'s rotation
/// over an NTP pool: there is one broker, and its extra A records (if it has
/// any) are the same host.
async fn resolve(stack: &Stack<'static>, host: &str) -> Option<embassy_net::IpAddress> {
    match stack.dns_query(host, DnsQueryType::A).await {
        Ok(addresses) => match addresses.first() {
            Some(&address) => Some(address),
            None => {
                warn!("mqtt: {} resolved to no addresses", host);
                None
            }
        },
        Err(e) => {
            warn!("mqtt: cannot resolve {}: {}", host, e);
            None
        }
    }
}
