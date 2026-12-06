//! The route table: deciding what a request is from its head, and dispatching
//! it to the route family that serves it.

use core::fmt::{Debug, Display};

use defmt::{Display2Format, info, warn};
use edge_http::Method;
use edge_http::io::Error as HttpError;
use edge_http::io::server::{Connection, Handler};
use edge_nal::TcpSplit;
use embedded_io_async::{Read, Write};

use super::response::{Response, refuse, respond};
use super::scrape::serve_metrics;
use super::settings::{serve_config, serve_reboot, store_config};
use super::update::serve_update;
use super::{
    CONFIG_PATH, MAX_LOGGED_PATH, METRICS_PATHS, NO_CONFIG_BODY, NOT_ALLOWED_BODY, NOT_FOUND_BODY,
    REBOOT_PATH, REVERT_PATH, TAG, UNAUTHORIZED_BODY, UPDATE_PATH,
};
use crate::config;
use crate::ota::Updater;

/// What a request resolved to, decided while the request headers are still
/// borrowed and carried out afterwards.
#[derive(Clone, Copy)]
enum Route {
    /// `/metrics` or `/`.
    Metrics,
    /// `/update` or `/update/revert`: the engine, which of the two, the
    /// declared body length, and whether the request may have any of it.
    Update {
        updater: Updater,
        revert: bool,
        /// The parsed `Content-Length`, or `None` when the header was absent
        /// or unparseable — checked *before* the body, which is the entire
        /// reason it is resolved here.
        length: Option<u32>,
        authorized: bool,
    },
    /// `/config`: the write handle (absent when there is no usable `nvs`
    /// partition — reading still works, it comes out of `.bss`), the declared
    /// body length for the `POST`, and whether the request may have any of it.
    Config {
        config: Option<config::Config>,
        length: Option<u32>,
        authorized: bool,
    },
    /// `/reboot`: nothing but the verdict. The reset itself needs no handle —
    /// [`crate::ota::request_reset`] is a signal to a task that always runs.
    Reboot { authorized: bool },
    /// Anything else — including the token-gated paths on a build with no
    /// token or no OTA slots.
    Unknown,
}

/// The one and only route table (see the module docs).
pub(super) struct Routes {
    /// The update engine, for `/update`.
    pub(super) updater: Option<Updater>,
    /// Write access to the configuration store, for `POST /config`. `None`
    /// (no usable `nvs` partition) makes that route a `503`; `GET /config`
    /// does not need it, since the values in force live in `.bss`.
    pub(super) config: Option<config::Config>,
    /// Bearer token for [`UPDATE_PATH`], [`REVERT_PATH`], [`CONFIG_PATH`] and
    /// [`REBOOT_PATH`], from [`crate::config`].
    ///
    /// `None` means none of those routes exists. This one guards remote code
    /// execution and the board's own credentials, so the only safe default is
    /// for the routes not to exist at all. Note that `ota.sh` uses this *one*
    /// value for both halves of an update: the token the running image holds
    /// is the token the *next* update has to present, so changing it over
    /// `POST /config` takes effect at the same reboot the rest of the
    /// configuration does.
    pub(super) ota_token: Option<&'static str>,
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
        // Note what is *not* here: the watchdog stamp. Serving a request proves
        // a client showed up, not that the server works; [`Heartbeat`] on the
        // acceptor carries that signal instead (see the module docs).

        // Decided up front, and nothing borrowed from `conn` is kept: the
        // response below needs `conn` mutably. That includes the token
        // comparison, which is the only thing that ever looks at a header.
        let (method, route) = {
            let headers = conn.headers()?;
            let path = strip_query(headers.path);

            info!(
                "http[{}]: {} {}",
                Display2Format(&task_id),
                method_name(headers.method),
                clamp(path)
            );

            // A missing token, or a missing handle, means the route simply does
            // not exist: a 404 rather than a 401, so a prober cannot tell a
            // build with the updater compiled in from one without it.
            let route = match path {
                p if METRICS_PATHS.contains(&p) => Route::Metrics,
                UPDATE_PATH | REVERT_PATH => match (self.updater, self.ota_token) {
                    (Some(updater), Some(token)) => Route::Update {
                        updater,
                        revert: path == REVERT_PATH,
                        length: content_length(headers.headers.get("Content-Length")),
                        authorized: bearer_matches(headers.headers.get("Authorization"), token),
                    },
                    _ => Route::Unknown,
                },
                // Gated on the *OTA* token alone, and deliberately not on
                // `self.config`: a device with no `nvs` partition still has a
                // configuration worth reading, it just cannot be changed.
                CONFIG_PATH => match self.ota_token {
                    Some(token) => Route::Config {
                        config: self.config,
                        length: content_length(headers.headers.get("Content-Length")),
                        authorized: bearer_matches(headers.headers.get("Authorization"), token),
                    },
                    None => Route::Unknown,
                },
                REBOOT_PATH => match self.ota_token {
                    Some(token) => Route::Reboot {
                        authorized: bearer_matches(headers.headers.get("Authorization"), token),
                    },
                    None => Route::Unknown,
                },
                _ => Route::Unknown,
            };

            (headers.method, route)
        };

        match (route, method) {
            (Route::Metrics, Method::Get) => serve_metrics(task_id, conn).await,
            // Checked before the method, so an unauthenticated `POST` learns
            // nothing a `GET` would not; and the reason `refuse` exists rather
            // than `respond`: this one may be holding back a megabyte that
            // must not be drained (see the module docs).
            (
                Route::Update {
                    authorized: false, ..
                },
                _,
            ) => {
                warn!("http[{}]: update refused", Display2Format(&task_id));
                refuse(
                    conn,
                    Response::new(TAG, 401, "Unauthorized", UNAUTHORIZED_BODY),
                )
                .await
            }
            (
                Route::Update {
                    updater,
                    revert,
                    length,
                    ..
                },
                Method::Post,
            ) => serve_update(task_id, conn, updater, revert, length).await,
            (Route::Update { .. }, _) => {
                respond(
                    task_id,
                    conn,
                    Response::new(TAG, 405, "Method Not Allowed", NOT_ALLOWED_BODY)
                        .with_headers(&[("Allow", "POST")]),
                )
                .await
            }
            // The `GET` has no body, so it can afford the ordinary 401 with a
            // challenge header; the `POST` may be holding one, and gets the
            // same drain-free treatment `/update` does.
            (
                Route::Config {
                    authorized: false, ..
                },
                Method::Get,
            ) => {
                respond(
                    task_id,
                    conn,
                    Response::new(TAG, 401, "Unauthorized", UNAUTHORIZED_BODY)
                        .with_detail("config listing refused")
                        .with_headers(&[("WWW-Authenticate", "Bearer")]),
                )
                .await
            }
            (
                Route::Config {
                    authorized: false, ..
                }
                | Route::Reboot { authorized: false },
                _,
            ) => {
                warn!("http[{}]: config change refused", Display2Format(&task_id));
                refuse(
                    conn,
                    Response::new(TAG, 401, "Unauthorized", UNAUTHORIZED_BODY),
                )
                .await
            }
            (Route::Config { .. }, Method::Get) => serve_config(task_id, conn).await,
            (Route::Config { config: None, .. }, Method::Post) => {
                warn!(
                    "http[{}]: no config partition, nothing to store into",
                    Display2Format(&task_id)
                );
                refuse(
                    conn,
                    Response::new(TAG, 503, "Service Unavailable", NO_CONFIG_BODY),
                )
                .await
            }
            (
                Route::Config {
                    config: Some(config),
                    length,
                    ..
                },
                Method::Post,
            ) => store_config(task_id, conn, config, length).await,
            (Route::Config { .. }, _) => {
                respond(
                    task_id,
                    conn,
                    Response::new(TAG, 405, "Method Not Allowed", NOT_ALLOWED_BODY)
                        .with_headers(&[("Allow", "GET, POST")]),
                )
                .await
            }
            (Route::Reboot { .. }, Method::Post) => serve_reboot(task_id, conn).await,
            (Route::Reboot { .. }, _) => {
                respond(
                    task_id,
                    conn,
                    Response::new(TAG, 405, "Method Not Allowed", NOT_ALLOWED_BODY)
                        .with_headers(&[("Allow", "POST")]),
                )
                .await
            }
            (Route::Metrics, _) => {
                respond(
                    task_id,
                    conn,
                    Response::new(TAG, 405, "Method Not Allowed", NOT_ALLOWED_BODY)
                        .with_headers(&[("Allow", "GET")]),
                )
                .await
            }
            (Route::Unknown, _) => {
                respond(
                    task_id,
                    conn,
                    Response::new(TAG, 404, "Not Found", NOT_FOUND_BODY),
                )
                .await
            }
        }
    }
}

/// Strips a query string off a request target, so `/metrics?debug=1` still
/// matches the plain path.
fn strip_query(target: &str) -> &str {
    match target.split_once('?') {
        Some((path, _)) => path,
        None => target,
    }
}

/// Whether an `Authorization` header carries exactly `Bearer <expected>`.
///
/// The comparison is constant-time in the token's *contents*: it walks every
/// byte and accumulates differences instead of returning at the first mismatch,
/// so a timing oracle cannot be used to guess the token one byte at a time. The
/// token's *length* is not hidden — that is the standard trade, and the tokens
/// this is used with are fixed-length random hex anyway.
fn bearer_matches(header: Option<&str>, expected: &str) -> bool {
    let Some(offered) = header.and_then(|value| value.strip_prefix("Bearer ")) else {
        return false;
    };
    if offered.len() != expected.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in offered.bytes().zip(expected.bytes()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// Parses a `Content-Length` header value.
///
/// `None` for a missing, empty, non-numeric or oversized value — all of which
/// [`serve_update`] turns into the same `411`, because none of them lets it
/// decide whether the body fits the slot before reading it.
fn content_length(header: Option<&str>) -> Option<u32> {
    header?.trim().parse::<u32>().ok()
}

/// `edge_http::Method::as_str` is private, and `defmt` cannot format a
/// `Display`-only type without going through [`Display2Format`]; the two
/// methods worth naming are cheaper spelled out.
fn method_name(method: Method) -> &'static str {
    match method {
        Method::Get => "GET",
        Method::Head => "HEAD",
        Method::Post => "POST",
        _ => "<other>",
    }
}

/// A request-supplied string, clamped to [`MAX_LOGGED_PATH`] on a UTF-8
/// boundary — for the request-line log, and for the one error body that echoes
/// a key name back.
pub(super) fn clamp(text: &str) -> &str {
    if text.len() <= MAX_LOGGED_PATH {
        return text;
    }

    let mut end = MAX_LOGGED_PATH;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }

    &text[..end]
}
