//! The setup kiosk: a two-route HTTP server, a DHCP server and a
//! captive-portal DNS responder, all on the softAP stack.
//!
//! PROVISIONING.md is the design and [`crate::net`] owns the radio half of it
//! (when the access point comes up, and why it never comes down without a
//! reboot). What lives here is everything a phone talks to once it has joined
//! `<hostname>-setup`:
//!
//! - [`lease`] hands it an address, a default route pointing at the board and
//!   a resolver pointing at the board.
//! - [`hijack_dns`] answers every `A` query with [`crate::net::AP_ADDRESS`],
//!   which is what makes iOS and Android notice they are behind a portal and
//!   open the form without anybody typing a URL.
//! - [`serve`] is the form: `GET /` and `POST /save`, and a `302` back to `/`
//!   for everything else. A `HEAD` is routed as the `GET` it asks about and
//!   answered with that response's status line and headers and none of its
//!   body — `edge-http` does not suppress the body for a `HEAD` on its own,
//!   and a portal sheet does probe with one.
//!
//! All three wait on [`crate::net::provisioning_active`] before they bind
//! anything. That gate is not a nicety: the softAP stack is *statically*
//! addressed, so it is "up" from the moment `embassy-net` starts, and a
//! responder that keyed on an address would be answering on an interface whose
//! radio is not beaconing. It is a real waker rather than a poll — see
//! [`crate::net`]'s `PROVISIONING`, which each of these tasks takes a slot on
//! while it is parked.
//!
//! # Deliberately open
//!
//! There is no token here and no `/update`. The station-side server
//! ([`crate::http`]) keeps its bearer guard exactly as it was; this one is a
//! separate, tiny route set that exists only while the board is broadcasting a
//! passphrase printed on its own glass. Physical proximity is the whole
//! authorization model, the same one the BOOT button has — and the two routes
//! it exposes can set configuration and reboot, which is strictly less than
//! `POST /update` hands out.
//!
//! What that does mean is that anyone in radio range who can read the panel can
//! re-point the board at their own network. On a board that is *already* on a
//! network, none of this exists (see [`crate::net`]'s entry rules).
//!
//! # Bare HTML is a feature
//!
//! No CSS, no scripts, no favicon: one `<form>` with one input per key. It has to
//! render on whatever mini-browser a captive-portal sheet happens to be, with
//! no second request possible — the board has no route to the internet and the
//! phone knows it.
//!
//! Saving writes the same store `POST /config` writes ([`crate::config`],
//! CONFIG.md) and then reboots through [`crate::ota::request_reset`], because
//! stored values only take effect at boot. That is also what takes the access
//! point down.

use core::fmt::{Debug, Display, Write as _};
use core::net::{IpAddr, Ipv4Addr, SocketAddr};
use core::time::Duration as CoreDuration;

use coffee_core::setup;
use defmt::{Debug2Format, Display2Format, debug, info, warn};
use edge_http::Method;
use edge_http::io::Error as HttpError;
use edge_http::io::server::{Connection, Handler, Server};
use edge_nal::{TcpBind, TcpSplit, UdpBind, WithTimeout};
use edge_nal_embassy::{Tcp, TcpBuffers, Udp, UdpBuffers};
use embassy_net::Stack;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_time::{Duration, Timer};
use embedded_io_async::{Read, Write};
use heapless::{String, Vec};
use static_cell::ConstStaticCell;

use crate::config::{self, Key};
use crate::http::{self, Heartbeat, Response, respond};
use crate::net::{self, AP_ADDRESS, AP_URL, Provisioning};
use crate::{ota, wdt};

// -- shared shape ------------------------------------------------------------

/// Acceptor tasks, queue depth, and the peak number of live TCP sockets on the
/// softAP stack — `edge-http` uses one number for all three, exactly as it does
/// for [`crate::http::SOCKET_QUEUE`].
///
/// Four rather than eight: the audience is one phone loading one page, and the
/// burst worth absorbing is the two or three parallel connections a
/// captive-portal sheet opens for a page it expects to have assets. Counted
/// into `net::AP_SOCKET_COUNT`.
pub const SOCKET_QUEUE: usize = 4;

/// Workers running the request/response cycle. Two: one for the form, one for
/// whatever the portal sheet asks for alongside it.
const WORKERS: usize = 2;

/// TCP receive buffer per queued socket. A form post is a few hundred bytes.
const RX_BUF_LEN: usize = 1024;
/// TCP transmit buffer per queued socket, comfortably past the whole page.
const TX_BUF_LEN: usize = 2048;
/// Per-worker work area `edge-http` parses the request head into.
///
/// The same 2 KiB [`crate::http`] uses, and for the same reason: the whole
/// request head must fit or the connection is closed with nothing sent, and a
/// phone's captive-portal sheet sends a browser's full header block —
/// Chrome's runs 600-750 bytes before any cookie. The cost is [`WORKERS`] x
/// this in `.bss`, i.e. 4 KiB instead of 2.
const HEADER_BUF_LEN: usize = 2048;
/// Per-worker header table. A phone's portal browser sends ~15 headers.
const MAX_HEADERS: usize = 24;

/// Per-IO-operation timeout on an accepted socket, in ms. Shorter than the
/// metrics server's: nothing here is a nine-kilobyte body over a saturated
/// link.
const IO_TIMEOUT_MS: u32 = 5_000;
/// How long a connection may sit without sending a request before it is
/// closed.
const IDLE_TIMEOUT_MS: u32 = 5_000;
/// Backoff before rebuilding a server that stopped, so a persistent failure
/// cannot spin. Shared by all three tasks here.
const RESTART_DELAY: Duration = Duration::from_secs(1);

// -- the form ----------------------------------------------------------------

/// The form.
const FORM_PATH: &str = "/";
/// Where the form posts.
const SAVE_PATH: &str = "/save";

/// Largest `POST /save` body accepted.
///
/// Bigger than `POST /config`'s 512, because this body is percent-encoded and
/// that one is not. The worst case a browser can send that the store would
/// still accept is every field at its [`Key::max_len`] — 32 + 32 + 64 × 4 = 320
/// bytes — with every one of those bytes escaped as `%XX`, i.e. 960, plus
/// 60 bytes of field names and 11 of `=`/`&`: 1031. UTF-8 does not make
/// that worse (the limits are byte limits, and a `%XX` per byte is already the
/// ceiling), but a portal browser is entitled to add fields of its own, so the
/// cap is 2048 rather than 1088: the rule is that any submission whose
/// *decoded* fields could pass [`config::check`] must reach the parser and get
/// a per-field answer, never a 413 it cannot comply with.
///
/// The cost is [`SAVE_BODY_MAX`] of `.bss` in [`SUBMISSION`], once for the
/// whole firmware.
const SAVE_BODY_MAX: usize = 2048;

/// Longest decoded field name kept. Every name this form uses is a
/// [`Key::name`], and the longest of those is 13 characters — so a name that
/// does not fit is by construction not one of ours, and [`save`] skips it
/// exactly as it skips an unknown one.
const NAME_MAX: usize = 32;

// The by-construction half of that: every `Key::name` fits `NAME_MAX` and
// percent-decodes to itself, so "a field name that will not decode cannot be
// one of ours" is a fact and not a hope. `%` would start an escape and `+`
// would decode to a space; the names are `[a-z_]` and neither can appear.
const _: () = {
    let mut i = 0;
    while i < Key::ALL.len() {
        let name = Key::ALL[i].name().as_bytes();
        assert!(name.len() <= NAME_MAX, "a Key::name does not fit NAME_MAX");
        let mut j = 0;
        while j < name.len() {
            assert!(
                name[j] != b'%' && name[j] != b'+',
                "a Key::name would not survive percent-decoding unchanged"
            );
            j += 1;
        }
        i += 1;
    }
};

/// Longest decoded field value kept: the largest [`Key::max_len`], because a
/// value longer than every key's limit cannot be stored under any of them.
///
/// Computed rather than written as 64 so that raising a key's limit cannot
/// leave this behind — the form would start truncating exactly the value that
/// grew.
const VALUE_MAX: usize = {
    let mut max = 0;
    let mut i = 0;
    while i < Key::ALL.len() {
        let limit = Key::ALL[i].max_len();
        if limit > max {
            max = limit;
        }
        i += 1;
    }
    max
};

/// Rendered form page. Measured at ~1.2 KiB with a 32-character SSID; the
/// writer reports truncation rather than overflowing (see [`render_form`]).
const PAGE_MAX: usize = 2048;

const NOT_FOUND_BODY: &str = "not found; the setup form is at /\n";
const NOT_ALLOWED_BODY: &str = "method not allowed\n";
/// What the catch-all `302` says for a client that does not follow the
/// `Location` header. It spells out [`AP_URL`], which is checked below rather
/// than derived: neither `concat!` nor `format!` can build a `&'static str`
/// out of another constant here.
const REDIRECT_BODY: &str = "the setup form is at http://10.67.31.1/\n";
/// The part of [`REDIRECT_BODY`] before the URL.
const REDIRECT_PREFIX: &str = "the setup form is at ";

// `REDIRECT_BODY` spells `AP_URL`, which `net` in turn asserts spells
// `AP_ADDRESS`. Both halves of the chain have to hold: a phone that ignores
// the `Location` header reads this body, and a URL that drifted from the
// address the DHCP server hands out would be a dead link on the one page whose
// job is to be reachable.
const _: () = {
    let body = REDIRECT_BODY.as_bytes();
    let url = AP_URL.as_bytes();
    assert!(
        body.len() == REDIRECT_PREFIX.len() + url.len() + 1,
        "REDIRECT_BODY must be REDIRECT_PREFIX, AP_URL and a newline"
    );
    let mut i = 0;
    while i < url.len() {
        assert!(
            body[REDIRECT_PREFIX.len() + i] == url[i],
            "REDIRECT_BODY must spell AP_URL"
        );
        i += 1;
    }
};
const NO_LENGTH_BODY: &str = "a Content-Length is required\n";
const TOO_LARGE_BODY: &str = "the form body is larger than this page accepts\n";
const TRUNCATED_BODY: &str = "the body ended before Content-Length\n";
const NOT_UTF8_BODY: &str = "the body is not valid UTF-8\n";
const NO_SSID_BODY: &str = "a network name is required\n";
const REPEATED_BODY: &str = "a field was sent more than once\n";
const NO_CONFIG_BODY: &str = "no usable config partition on this device\n";
const STORAGE_BODY: &str = "the config partition could not be written\n";
const PAGE_TOO_LONG_BODY: &str = "the setup page does not fit its buffer\n";

const HTML: &str = "text/html; charset=utf-8";

/// This server's log prefix, so its lines read `setup[..]` where the metrics
/// server's read `http[..]`. See [`crate::http::Response`].
const TAG: &str = "setup";

/// Where a `POST /save` body is read and decoded.
///
/// A `static` behind a mutex for the reasons [`crate::http`]'s `CONFIG_BUF`
/// is one: it keeps the worker future small, and two concurrent saves would be
/// contending for the one flash map anyway.
struct Submission {
    /// The raw body, as read off the socket.
    raw: [u8; SAVE_BODY_MAX],
    /// What it decoded to: one entry per recognised field, in arrival order.
    /// Bounded by the number of keys, because a repeated key is refused.
    fields: Vec<(Key, String<VALUE_MAX>), { Key::ALL.len() }>,
}

static SUBMISSION: Mutex<CriticalSectionRawMutex, Submission> = Mutex::new(Submission {
    raw: [0; SAVE_BODY_MAX],
    fields: Vec::new(),
});

/// Where the form page is rendered before it is written out. A `static` for
/// the same reason [`SUBMISSION`] is.
static PAGE: Mutex<CriticalSectionRawMutex, String<PAGE_MAX>> = Mutex::new(String::new());

/// Serves the setup form on the softAP, forever.
///
/// Spawned on every boot and parked in [`net::provisioning_active`] until the
/// access point actually comes up, which on almost every board is never.
///
/// `config` is the write handle from [`crate::config::load`]; `None` (no
/// usable `nvs` partition) makes `POST /save` a 503 while the form still
/// renders — the same split `POST /config` makes, and for the same reason.
#[embassy_executor::task]
pub async fn serve(stack: Stack<'static>, config: Option<config::Config>) {
    let reason = net::provisioning_active().await;

    static SOCKET_BUFS: ConstStaticCell<TcpBuffers<SOCKET_QUEUE, TX_BUF_LEN, RX_BUF_LEN>> =
        ConstStaticCell::new(TcpBuffers::new());
    static SERVER: ConstStaticCell<Server<WORKERS, HEADER_BUF_LEN, MAX_HEADERS>> =
        ConstStaticCell::new(Server::new());

    let tcp = Tcp::new(stack, SOCKET_BUFS.take());
    let server = SERVER.take();
    // Unspecified, like the metrics listener's: this stack has one interface
    // and one address, so there is nothing to pick between.
    let local = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), crate::http::PORT);

    loop {
        let acceptor = match tcp.bind(local).await {
            Ok(acceptor) => acceptor,
            Err(e) => {
                warn!(
                    "setup: could not bind port {=u16}: {}",
                    crate::http::PORT,
                    e
                );
                Timer::after(RESTART_DELAY).await;
                continue;
            }
        };

        info!(
            "setup: form listening on {}:{=u16} ({=usize} workers, {=usize} queued sockets)",
            AP_ADDRESS,
            crate::http::PORT,
            WORKERS,
            SOCKET_QUEUE
        );

        let result = server
            .run_with_socket_queue::<_, _, SOCKET_QUEUE>(
                Some(IDLE_TIMEOUT_MS),
                Heartbeat::new(
                    WithTimeout::new(IO_TIMEOUT_MS, acceptor),
                    wdt::stamp_provisioning,
                ),
                Routes { config, reason },
            )
            .await;

        match result {
            Ok(()) => warn!("setup: server stopped, restarting"),
            Err(e) => warn!("setup: server failed: {}, restarting", Debug2Format(&e)),
        }
        Timer::after(RESTART_DELAY).await;
    }
}

/// The two routes, plus what the page has to say about why it is up.
struct Routes {
    /// Write access to the configuration store, for `POST /save`.
    config: Option<config::Config>,
    /// Why the access point is up, printed on the form.
    reason: Provisioning,
}

impl Handler for Routes {
    type Error<E>
        = HttpError<E>
    where
        E: Debug;

    async fn handle<T, const N: usize>(
        &self,
        task_id: impl Display + Copy,
        conn: &mut Connection<'_, T, N>,
    ) -> Result<(), Self::Error<T::Error>>
    where
        T: Read + Write + TcpSplit,
    {
        // Decided while the headers are still borrowed, as in `crate::http`:
        // the response below needs `conn` mutably.
        let (method, path, length) = {
            let headers = conn.headers()?;
            let path = match headers.path.split_once('?') {
                Some((path, _)) => path,
                None => headers.path,
            };
            info!("setup[{}]: {}", Display2Format(&task_id), path);
            (
                headers.method,
                // One of the two known paths, or `None` for everything else.
                // Kept as an `Option<&'static str>` rather than the borrowed
                // request target so that nothing borrowed from `conn` escapes
                // this block.
                match path {
                    FORM_PATH => Some(FORM_PATH),
                    SAVE_PATH => Some(SAVE_PATH),
                    _ => None,
                },
                headers
                    .headers
                    .get("Content-Length")
                    .and_then(|value| value.trim().parse::<u32>().ok()),
            )
        };

        // A `HEAD` is routed exactly like the `GET` it asks about — a portal
        // sheet probes with one — and answered with that `GET`'s status line
        // and headers and none of its body. `edge-http` does not suppress the
        // body itself, so every response below that a `HEAD` can reach carries
        // the flag.
        let head = matches!(method, Method::Head);

        match (path, method) {
            (Some(FORM_PATH), Method::Get | Method::Head) => {
                serve_form(task_id, conn, self.reason, head).await
            }
            (Some(SAVE_PATH), Method::Post) => save(task_id, conn, self.config, length).await,
            (Some(FORM_PATH), _) => {
                respond(
                    task_id,
                    conn,
                    Response::new(TAG, 405, "Method Not Allowed", NOT_ALLOWED_BODY)
                        .with_headers(&[("Allow", "GET, HEAD")])
                        .head_only(head),
                )
                .await
            }
            (Some(_), _) => {
                // A `GET /save` is a phone re-opening its history, not an
                // attack; the body is the one thing that must not be drained,
                // and a GET has none.
                respond(
                    task_id,
                    conn,
                    Response::new(TAG, 405, "Method Not Allowed", NOT_ALLOWED_BODY)
                        .with_headers(&[("Allow", "POST")])
                        .head_only(head),
                )
                .await
            }
            // Everything else, which on a hijacked resolver is *every* probe
            // the phone makes: send it to the form. That redirect is what
            // turns "connected, no internet" into a portal sheet that opens
            // itself, and it is why there is no 404 on the GET path.
            (None, Method::Get | Method::Head) => {
                respond(
                    task_id,
                    conn,
                    Response::new(TAG, 302, "Found", REDIRECT_BODY)
                        .with_headers(&[("Location", AP_URL)])
                        .head_only(head),
                )
                .await
            }
            // A POST to an unknown path may be carrying a body nobody wants,
            // so it goes out without draining one (see `refuse`).
            (None, _) => refuse(conn, 404, "Not Found", NOT_FOUND_BODY).await,
        }
    }
}

/// Renders and writes the setup form. `head` suppresses the body, not the
/// rendering: a `HEAD` is answered with the `Content-Length` the `GET` would
/// have had, so it has to be rendered all the same.
async fn serve_form<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
    reason: Provisioning,
    head: bool,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    let mut page = PAGE.lock().await;
    if render_form(&mut page, reason).is_err() {
        // A `heapless::String` that fills up stops writing, so the failure
        // mode is a *truncated* page — i.e. an unclosed `<form>`, which is
        // worse than no page. Only reachable by adding a field without growing
        // `PAGE_MAX`, which is exactly what this line is here to make obvious.
        warn!(
            "setup[{}]: the form does not fit {=usize} bytes",
            Display2Format(&task_id),
            PAGE_MAX
        );
        return respond(
            task_id,
            conn,
            Response::new(TAG, 500, "Internal Server Error", PAGE_TOO_LONG_BODY).head_only(head),
        )
        .await;
    }

    respond(
        task_id,
        conn,
        Response::new(TAG, 200, "OK", &page)
            .with_content_type(HTML)
            .head_only(head),
    )
    .await
}

/// Writes the whole setup page into `out`.
///
/// Every prefilled value goes through [`setup::write_html_escaped`]: the SSID
/// comes off the configuration store, where `<` is a perfectly legal
/// character.
///
/// Neither secret is ever prefilled — [`crate::config::describe`]'s rule, one
/// layer out — but whether one is *set* is printed, because "there is a
/// password stored and I am about to clear it" is exactly what somebody
/// deciding whether to retype it needs to know.
///
/// Each field carries `maxlength={Key::max_len()}`, which is a **hint and not
/// the rule**: `max_len` is a byte limit and HTML's `maxlength` counts UTF-16
/// code units, so a passphrase of accented characters can satisfy the browser
/// and still be too long for the store. That is fine and deliberate — the
/// authoritative check is [`config::check`] in [`save`], which answers with a
/// per-field 400 naming the reason. The attribute is here to stop a typing
/// mistake early, not to decide anything.
fn render_form(out: &mut String<PAGE_MAX>, reason: Provisioning) -> core::fmt::Result {
    let hostname = config::hostname();
    let ap_ssid = net::ap_ssid();

    out.clear();
    out.write_str(
        "<!doctype html><html lang=en><head><meta charset=utf-8>\
         <meta name=viewport content=\"width=device-width,initial-scale=1\">\
         <title>coffee setup</title></head><body><h1>coffee setup</h1><p>",
    )?;
    match reason {
        Provisioning::NoCredentials => out.write_str(
            "This board has no Wi-Fi credentials stored, so it has never tried to join a network.",
        )?,
        Provisioning::Unreachable => {
            out.write_str("This board cannot reach ")?;
            setup::write_html_escaped(out, config::wifi_ssid().unwrap_or("its network"))?;
            out.write_str(", so it put up this hotspot instead.")?;
        }
    }
    out.write_str("</p><p>Saving reboots the board; the <b>")?;
    setup::write_html_escaped(out, ap_ssid.as_str())?;
    out.write_str(
        "</b> hotspot then disappears and your phone should go back to its usual network.\
         </p><form method=post action=/save>\
         <p><label>Network name (SSID)<br><input name=wifi_ssid required maxlength=",
    )?;
    write!(out, "{} value=\"", Key::WifiSsid.max_len())?;
    setup::write_html_escaped(out, config::wifi_ssid().unwrap_or(""))?;
    out.write_str(
        "\"></label></p><p><label>Password<br><input name=wifi_password type=password maxlength=",
    )?;
    write!(
        out,
        "{}></label><br><small>currently {}. Leave it empty for an open network — empty means \
         open here, not unchanged.</small></p><p><label>Hostname<br><input name=hostname \
         maxlength={} value=\"",
        Key::WifiPassword.max_len(),
        set_or_unset(Key::WifiPassword),
        Key::Hostname.max_len()
    )?;
    setup::write_html_escaped(out, hostname)?;
    out.write_str(
        "\"></label><br><small>what the board answers to on the network. Leave it empty to keep \
         the current one.</small></p><p><label>OTA token<br><input name=ota_token type=password \
         maxlength=",
    )?;
    write!(
        out,
        "{}></label><br><small>currently {}. Leave it empty to keep it.</small></p>\
         <p><label>MQTT broker<br><input name=mqtt_broker maxlength={} value=\"",
        Key::OtaToken.max_len(),
        set_or_unset(Key::OtaToken),
        Key::MqttBroker.max_len()
    )?;
    // Prefilled as `host:port` even when only a host was stored, because that
    // is what the board is actually going to connect to — and it round-trips
    // through `config::check` unchanged, so showing the port the default filled
    // in cannot turn a save into a different setting.
    if let Some((host, port)) = config::mqtt_broker() {
        setup::write_html_escaped(out, host)?;
        write!(out, ":{port}")?;
    }
    out.write_str(
        "\"></label><br><small>where brew events are published, as <code>host</code> or \
         <code>host:port</code>. Empty keeps the current one; with none stored the board \
         publishes nothing.</small></p><p><label>MQTT topic prefix<br><input name=mqtt_topic \
         maxlength=",
    )?;
    write!(out, "{} value=\"", Key::MqttTopic.max_len())?;
    setup::write_html_escaped(out, config::mqtt_topic().unwrap_or(""))?;
    out.write_str("\"></label><br><small>default <code>coffee/")?;
    setup::write_html_escaped(out, hostname)?;
    out.write_str(
        "</code>; <code>/brew</code> and <code>/status</code> are hung off it.</small></p>\
         <p><button>Save and reboot</button></p></form></body></html>",
    )
}

/// `(set)`/`(unset)` for a secret, following [`crate::config::describe`]'s
/// lead: the one thing a page may say about a stored secret is whether there is
/// one.
fn set_or_unset(key: Key) -> &'static str {
    match config::source(key) {
        config::Source::Unset => "(unset)",
        _ => "(set)",
    }
}

/// Parses a `POST /save` body, stores every value in it and asks for a reboot.
///
/// Two passes, like `POST /config` and for the same reason: the whole body is
/// decoded and validated before anything touches flash, so a bad hostname does
/// not leave a half-applied network configuration behind.
async fn save<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
    config: Option<config::Config>,
    length: Option<u32>,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    // Both of these run before a byte is read, and both go through `refuse`
    // for the reason `crate::http`'s module docs give: `initiate_response`
    // would drain whatever the client is still sending first.
    let Some(length) = length else {
        return refuse(conn, 411, "Length Required", NO_LENGTH_BODY).await;
    };
    if length as usize > SAVE_BODY_MAX {
        return refuse(conn, 413, "Payload Too Large", TOO_LARGE_BODY).await;
    }

    let mut submission = SUBMISSION.lock().await;
    // Reborrowed so the raw bytes and the decoded fields can be borrowed at
    // once: they are disjoint fields of the same struct.
    let submission = &mut *submission;
    let body = &mut submission.raw[..length as usize];
    if conn.read_exact(body).await.is_err() {
        return refuse(conn, 400, "Bad Request", TRUNCATED_BODY).await;
    }

    // From here the body has been read to the last byte, so the ordinary
    // response path is free.
    let Ok(text) = core::str::from_utf8(body) else {
        return respond(
            task_id,
            conn,
            Response::new(TAG, 400, "Bad Request", NOT_UTF8_BODY),
        )
        .await;
    };

    let fields = &mut submission.fields;
    fields.clear();
    for field in setup::fields(text) {
        let mut name: String<NAME_MAX> = String::new();
        // A name that will not decode, or will not fit `NAME_MAX`, is skipped
        // on exactly the terms an unrecognised one is — and for the same
        // reason. No `Key::name` is longer than 13 ASCII bytes or contains an
        // escape, so a name this fails on cannot be one of ours, and 400ing
        // the whole submission over it would let one hidden autofill field a
        // portal browser added kill a save that is otherwise perfect. The
        // *value* half below still refuses, because there the field is one we
        // were asked to store.
        let named = match setup::percent_decode(field.name, &mut name) {
            Ok(()) => Key::from_name(&name),
            Err(_) => None,
        };
        // An unrecognised field is ignored rather than refused: a portal
        // browser is entitled to add one, and the fields this form asks for are
        // the keys that exist.
        let Some(key) = named else {
            debug!(
                "setup[{}]: ignoring an unknown field",
                Display2Format(&task_id)
            );
            continue;
        };
        if fields.iter().any(|(seen, _)| *seen == key) {
            return respond(
                task_id,
                conn,
                Response::new(TAG, 400, "Bad Request", REPEATED_BODY),
            )
            .await;
        }

        let mut value: String<VALUE_MAX> = String::new();
        if let Err(e) = setup::percent_decode(field.value, &mut value) {
            return reject(task_id, conn, e.message()).await;
        }
        // Infallible: at most one entry per key, and that is the capacity.
        let _ = fields.push((key, value));
    }

    // The one required field. Without it there is nothing to join, and a save
    // that stored a hostname and left the board on the same dead network would
    // be a form that appeared to work.
    if !fields
        .iter()
        .any(|(key, value)| *key == Key::WifiSsid && !value.is_empty())
    {
        return respond(
            task_id,
            conn,
            Response::new(TAG, 400, "Bad Request", NO_SSID_BODY),
        )
        .await;
    }

    // Validation is the store's, so this page and `POST /config` can never
    // disagree about what a hostname is. An empty value is a clear, not a
    // value, so it skips the check exactly as it does there.
    for (key, value) in fields.iter() {
        if !value.is_empty()
            && let Err(e) = config::check(*key, value)
        {
            return reject(task_id, conn, e.message()).await;
        }
    }

    let Some(config) = config else {
        return respond(
            task_id,
            conn,
            Response::new(TAG, 503, "Service Unavailable", NO_CONFIG_BODY),
        )
        .await;
    };

    let mut stored = 0usize;
    for (key, value) in fields.iter() {
        let write = match (*key, value.is_empty()) {
            (_, false) => config.set(*key, value).await,
            // The store's rule: an empty password *is* a configuration, namely
            // an open network. The form says so beside the field.
            (Key::WifiPassword, true) => config.clear(*key).await,
            // The others have no "empty" meaning worth guessing at, and
            // clearing a token from a page with no token on it would be a way
            // to lock a board out of OTA by accident — the same argument covers
            // the MQTT pair, where an empty broker field on a portal page must
            // not be how publishing gets switched off. `POST /config` is where
            // a key is deliberately cleared.
            (_, true) => continue,
        };
        if write.is_err() {
            // Genuinely partial: whatever came before this is on flash. Saying
            // so is more useful than pretending otherwise, and the remedy
            // (submit the same form again) is the same either way.
            return respond(
                task_id,
                conn,
                Response::new(TAG, 500, "Internal Server Error", STORAGE_BODY),
            )
            .await;
        }
        stored += 1;
    }

    info!(
        "setup[{}]: {=usize} value(s) stored, rebooting",
        Display2Format(&task_id),
        stored
    );
    ota::request_reset("provisioning saved");
    respond(
        task_id,
        conn,
        Response::new(TAG, 200, "OK", SAVED_PAGE).with_content_type(HTML),
    )
    .await
}

/// What a successful save answers with.
///
/// Static rather than rendered: the one thing worth saying is what the reader
/// has to do next, and that does not depend on what they typed. It deliberately
/// does not promise the new network works — the board has not tried yet, and
/// the panel is where the answer to that shows up.
const SAVED_PAGE: &str = "<!doctype html><html lang=en><head><meta charset=utf-8>\
     <meta name=viewport content=\"width=device-width,initial-scale=1\">\
     <title>saved</title></head><body><h1>Saved</h1>\
     <p>The board is rebooting. This hotspot is about to disappear — reconnect your phone to \
     your normal Wi-Fi.</p>\
     <p>The panel will show whether it managed to join; if it comes back to this setup screen, \
     the credentials did not work.</p></body></html>";

/// Answers a submission that cannot be applied, naming the reason.
///
/// The reason is one of a closed set of `&'static str`s — a [`DecodeError`]'s
/// or a [`config::SetError`]'s — so nothing the client sent is ever echoed
/// back. Half the fields here are secrets.
async fn reject<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
    reason: &'static str,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    let mut body: String<128> = String::new();
    // Infallible: every message in both sets is well under this.
    let _ = writeln!(body, "{reason}");
    respond(task_id, conn, Response::new(TAG, 400, "Bad Request", &body)).await
}

/// [`crate::http::refuse`] plus this server's log line.
///
/// The writer is shared — its `unbind` soundness argument is
/// [`crate::http`]'s module docs and lives there — but the logging is not:
/// [`crate::http::respond`] logs and `refuse` deliberately does not, because
/// on that side every caller has already said why it is refusing. Here they
/// have not, and a request that never reached a route is exactly the one worth
/// a line.
async fn refuse<T, const N: usize>(
    conn: &mut Connection<'_, T, N>,
    status: u16,
    reason: &'static str,
    body: &str,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    warn!("setup: {=u16} {} (body not drained)", status, reason);
    http::refuse(conn, Response::new(TAG, status, reason, body)).await
}

// -- DHCP --------------------------------------------------------------------

/// Concurrent leases the server tracks.
///
/// Comfortably past `net`'s four-station cap, and much smaller than
/// `edge-dhcp`'s own `.50-.200` pool: the pool is the range addresses are
/// picked *from*, this is how many are remembered at once.
const LEASES: usize = 8;

/// How long a handed-out address is valid.
///
/// Ten minutes rather than the crate's two hours. Every lease on this network
/// dies with the reboot that ends provisioning, and a phone that keeps a
/// two-hour lease for a `10.67.31.0/24` it can no longer see is a phone with a
/// stale route in its table.
const LEASE_SECS: u32 = 10 * 60;

/// Largest DHCP message sent or received. The protocol's own minimum is 576
/// and options never take this anywhere near an MTU.
const DHCP_PACKET_LEN: usize = 1024;
/// Datagrams the socket holds per direction; the server handles one request to
/// completion before reading the next.
const DHCP_PACKET_METADATA: usize = 2;

/// Hands out addresses on the softAP, forever.
///
/// Not optional and not replaceable by link-local addressing: Android in
/// particular gives up on a network with no DHCP server within seconds and
/// takes the Wi-Fi association down with it, which would make the setup page
/// unreachable on half the phones in the world.
///
/// The reply carries three things beyond the address — a default route
/// ([`AP_ADDRESS`]), a resolver ([`AP_ADDRESS`], which is what feeds
/// [`hijack_dns`]) and DHCP option 114, the captive-portal URL. The last one
/// is what a modern phone reads *instead of* probing, so the portal sheet can
/// open before any HTTP request is made at all.
#[embassy_executor::task]
pub async fn lease(stack: Stack<'static>) {
    net::provisioning_active().await;

    static SOCKET_BUFS: ConstStaticCell<
        UdpBuffers<1, DHCP_PACKET_LEN, DHCP_PACKET_LEN, DHCP_PACKET_METADATA>,
    > = ConstStaticCell::new(UdpBuffers::new());
    static PACKET: ConstStaticCell<[u8; DHCP_PACKET_LEN]> =
        ConstStaticCell::new([0; DHCP_PACKET_LEN]);

    let udp = Udp::new(stack, SOCKET_BUFS.take());
    let packet = PACKET.take();

    // `ServerOptions::new` fills `gateways` from this buffer, which therefore
    // has to outlive the options; the resolver list is ours and does the same.
    let mut gateway = [Ipv4Addr::UNSPECIFIED];
    let resolvers = [AP_ADDRESS];
    let mut options = edge_dhcp::server::ServerOptions::new(AP_ADDRESS, Some(&mut gateway));
    options.dns = &resolvers;
    options.captive_url = Some(AP_URL);
    options.lease_duration_secs = LEASE_SECS;

    // Leases survive a restart of the loop below, so a phone that renews
    // across one is not offered somebody else's address.
    let mut server = edge_dhcp::server::Server::<_, LEASES>::new_with_et(AP_ADDRESS);

    loop {
        // The server socket must be able to receive broadcasts, which is what
        // the unspecified bind address gives it.
        let mut socket = match udp
            .bind(SocketAddr::from((
                Ipv4Addr::UNSPECIFIED,
                edge_dhcp::io::DEFAULT_SERVER_PORT,
            )))
            .await
        {
            Ok(socket) => socket,
            Err(e) => {
                warn!("setup: could not bind the DHCP port: {}", e);
                Timer::after(RESTART_DELAY).await;
                continue;
            }
        };

        info!(
            "setup: DHCP server up, handing out {}-second leases on {}",
            LEASE_SECS, AP_ADDRESS
        );

        if let Err(e) =
            edge_dhcp::io::server::run(&mut server, &options, &mut socket, packet.as_mut_slice())
                .await
        {
            warn!("setup: DHCP server failed: {}, restarting", e);
        }
        Timer::after(RESTART_DELAY).await;
    }
}

// -- captive-portal DNS ------------------------------------------------------

/// Largest DNS message sent or received. Queries are tiny and the answer is one
/// `A` record.
const DNS_PACKET_LEN: usize = 768;
/// Datagrams the socket holds per direction.
const DNS_PACKET_METADATA: usize = 2;

/// TTL on the hijacked answers.
///
/// Sixty seconds: long enough that a portal sheet does not re-query for every
/// asset, short enough that a phone which keeps this resolver in its cache
/// after the board reboots forgets it quickly.
const DNS_TTL: CoreDuration = CoreDuration::from_secs(60);

/// Answers every `A` query on the softAP with [`AP_ADDRESS`], forever.
///
/// This is what makes the portal *open itself*: iOS fetches
/// `captive.apple.com/hotspot-detect.html` and Android fetches a Google 204
/// endpoint the moment they associate, and both take an answer that is not the
/// expected one as "there is a portal here". With the resolver pointing at us
/// (DHCP option 6, see [`lease`]) every one of those names resolves to the
/// board, and [`serve`]'s catch-all `302` sends the probe to the form.
///
/// It is a lie told to a resolver, and it is confined to a network whose only
/// purpose is this form: nothing on `10.67.31.0/24` has anywhere else to go.
/// If it ever proves more trouble than it is worth, deleting this task leaves
/// a setup page that has to be opened by hand from the panel's QR code —
/// which is the flow the QR exists for anyway.
#[embassy_executor::task]
pub async fn hijack_dns(stack: Stack<'static>) {
    net::provisioning_active().await;

    static SOCKET_BUFS: ConstStaticCell<
        UdpBuffers<1, DNS_PACKET_LEN, DNS_PACKET_LEN, DNS_PACKET_METADATA>,
    > = ConstStaticCell::new(UdpBuffers::new());
    static TX_BUF: ConstStaticCell<[u8; DNS_PACKET_LEN]> =
        ConstStaticCell::new([0; DNS_PACKET_LEN]);
    static RX_BUF: ConstStaticCell<[u8; DNS_PACKET_LEN]> =
        ConstStaticCell::new([0; DNS_PACKET_LEN]);

    let udp = Udp::new(stack, SOCKET_BUFS.take());
    let tx = TX_BUF.take();
    let rx = RX_BUF.take();
    // IPv4 rather than `edge_captive::io::DEFAULT_SOCKET`, which is the
    // unspecified *v6* address: this stack has no IPv6 at all (see
    // `net::ap_net_config`).
    let local = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 53);

    loop {
        info!(
            "setup: captive DNS answering every A query with {}",
            AP_ADDRESS
        );
        if let Err(e) = edge_captive::io::run(
            &udp,
            local,
            tx.as_mut_slice(),
            rx.as_mut_slice(),
            AP_ADDRESS,
            DNS_TTL,
        )
        .await
        {
            warn!(
                "setup: captive DNS failed: {}, restarting",
                Debug2Format(&e)
            );
        }
        Timer::after(RESTART_DELAY).await;
    }
}
