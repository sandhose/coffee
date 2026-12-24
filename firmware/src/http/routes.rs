//! The route table: deciding what a request is from its head, and dispatching
//! it to the route family that serves it.

use core::fmt::{Debug, Display};

use coffee_core::request::{bearer_matches, clamp, content_length, declares_body, strip_query};
use defmt::{Display2Format, debug, info, warn};
use edge_http::Method;
use edge_http::io::Error as HttpError;
use edge_http::io::server::{Connection, Handler};
use edge_nal::TcpSplit;
use embedded_io_async::{Read, Write};

use super::log::serve_log;
use super::scrape::serve_metrics;
use super::settings::{serve_config, serve_reboot, store_config};
use super::toolkit::{Response, refuse, respond};
use super::update::{serve_slot_size, serve_update};
use super::{
    CONFIG_PATH, LOG_PATH, METRICS_PATHS, NO_CONFIG_BODY, NOT_ALLOWED_BODY, NOT_FOUND_BODY,
    REBOOT_PATH, REVERT_PATH, TAG, UNAUTHORIZED_BODY, UNWANTED_BODY, UPDATE_PATH,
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
        /// or unparseable — checked before the body, which is why it is
        /// resolved here.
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
    /// [`crate::restart::request_reset`] is a signal to a task that always runs.
    Reboot { authorized: bool },
    /// `/log`: whether the request may read it.
    Log { authorized: bool },
    /// Anything else — including the token-gated paths on a build with no
    /// token or no OTA slots.
    Unknown,
}

/// The one and only route table (see the `http` module docs).
pub(super) struct Routes {
    /// The update engine, for `/update`.
    pub(super) updater: Option<Updater>,
    /// Write access to the configuration store, for `POST /config`. `None`
    /// (no usable `nvs` partition) makes that route a `503`; `GET /config`
    /// does not need it, since the values in force live in `.bss`.
    pub(super) config: Option<config::Config>,
    /// Bearer token for [`UPDATE_PATH`], [`REVERT_PATH`], [`CONFIG_PATH`],
    /// [`REBOOT_PATH`] and [`LOG_PATH`], from [`crate::config`].
    ///
    /// `None` means none of those routes exists. This one guards remote code
    /// execution and the board's own credentials, so the only safe default is
    /// for the routes not to exist at all. `ota.sh` uses this one value for
    /// both halves of an update: the token the running image holds is the
    /// token the next update has to present, so changing it over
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
        // No watchdog stamp here: serving a request proves a client showed
        // up, not that the server works; `Heartbeat` on the acceptor carries
        // that signal (see the `http` module docs).

        // Decided up front, and nothing borrowed from `conn` is kept: the
        // response below needs `conn` mutably. That includes the token
        // comparison, which is the only thing that ever looks at a header.
        let (method, has_body, route) = {
            let headers = conn.headers()?;
            let path = strip_query(headers.path);

            // Prometheus asks every 30 s, which at `info` would fill the log
            // ring with scrapes.
            let scrape = METRICS_PATHS.contains(&path);
            let (task, method) = (Display2Format(&task_id), method_name(headers.method));
            if scrape {
                debug!("http[{}]: {} {}", task, method, clamp(path));
            } else {
                info!("http[{}]: {} {}", task, method, clamp(path));
            }

            // A missing token, or a missing handle, means the route simply does
            // not exist: a 404 rather than a 401, so a prober cannot tell a
            // build with the updater compiled in from one without it.
            let route = match path {
                _ if scrape => Route::Metrics,
                UPDATE_PATH | REVERT_PATH => match (self.updater, self.ota_token) {
                    (Some(updater), Some(token)) => Route::Update {
                        updater,
                        revert: path == REVERT_PATH,
                        length: content_length(headers.headers.get("Content-Length")),
                        authorized: bearer_matches(headers.headers.get("Authorization"), token),
                    },
                    _ => Route::Unknown,
                },
                // Gated on the OTA token alone, not on `self.config`: a device
                // with no `nvs` partition still has a configuration worth
                // reading, it just cannot be changed.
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
                LOG_PATH => match self.ota_token {
                    Some(token) => Route::Log {
                        authorized: bearer_matches(headers.headers.get("Authorization"), token),
                    },
                    None => Route::Unknown,
                },
                _ => Route::Unknown,
            };

            let has_body = declares_body(
                headers.headers.get("Content-Length"),
                headers.headers.get("Transfer-Encoding"),
            );
            (headers.method, has_body, route)
        };

        // `respond` drains the body first, for as long as an unauthenticated
        // client cares to send one.
        if has_body && matches!(route, Route::Metrics | Route::Unknown) {
            warn!("http[{}]: unwanted body refused", Display2Format(&task_id));
            return refuse(conn, Response::new(TAG, 400, "Bad Request", UNWANTED_BODY)).await;
        }

        match (route, method) {
            (Route::Metrics, Method::Get) => serve_metrics(task_id, conn).await,
            // Checked before the method, so an unauthenticated `POST` learns
            // nothing a `GET` would not; and the reason `refuse` exists rather
            // than `respond`: this one may be holding back a megabyte that
            // must not be drained (see the `http` module docs).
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
            (
                Route::Update {
                    updater,
                    revert: false,
                    ..
                },
                Method::Get,
            ) => serve_slot_size(task_id, conn, updater).await,
            (Route::Update { revert, .. }, _) => {
                let allow = if revert { "POST" } else { "GET, POST" };
                respond(
                    task_id,
                    conn,
                    Response::new(TAG, 405, "Method Not Allowed", NOT_ALLOWED_BODY)
                        .with_headers(&[("Allow", allow)]),
                )
                .await
            }
            // `refuse` whatever the method: a `GET` can carry a body too.
            (
                Route::Config {
                    authorized: false, ..
                }
                | Route::Reboot { authorized: false }
                | Route::Log { authorized: false },
                _,
            ) => {
                warn!("http[{}]: access refused", Display2Format(&task_id));
                refuse(
                    conn,
                    Response::new(TAG, 401, "Unauthorized", UNAUTHORIZED_BODY)
                        .with_headers(&[("WWW-Authenticate", "Bearer")]),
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
            (Route::Log { .. }, Method::Get) => serve_log(task_id, conn).await,
            (Route::Metrics | Route::Log { .. }, _) => {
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
