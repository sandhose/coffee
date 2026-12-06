//! `GET /config`, `POST /config` and `POST /reboot`.

use core::fmt::{Display, Write as _};

use defmt::{Display2Format, info, warn};
use edge_http::io::Error as HttpError;
use edge_http::io::server::Connection;
use edge_nal::TcpSplit;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embedded_io_async::{Read, Write};
use heapless::String;

use super::response::{Response, refuse, respond};
use super::routes::clamp;
use super::{
    CONFIG_BODY_MAX, CONFIG_ERROR_LEN, CONFIG_LISTING_LEN, CONFIG_MAX_ENTRIES,
    CONFIG_NO_LENGTH_BODY, CONFIG_NOT_UTF8_BODY, CONFIG_STORAGE_BODY, CONFIG_TOO_LARGE_BODY,
    CONFIG_TOO_MANY_BODY, CONFIG_TRUNCATED_BODY, REBOOTING_BODY, TAG,
};
use crate::config;
use crate::ota;

/// Where a `POST /config` body is read before it is parsed.
///
/// A `static` like every other buffer here, so the worker future stays small,
/// and shared behind a mutex because two concurrent config writes would be
/// contending for the one flash map anyway. No alignment needed: nothing hands
/// this to esp-storage — [`crate::config`] copies values through its own
/// aligned scratch.
static CONFIG_BUF: Mutex<CriticalSectionRawMutex, [u8; CONFIG_BODY_MAX]> =
    Mutex::new([0; CONFIG_BODY_MAX]);

/// Answers `GET /config` with the plain-text listing.
///
/// The listing itself is [`crate::config::describe`]'s: the one place that
/// knows which keys are secret is the one place that formats them.
pub(super) async fn serve_config<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    let mut body: String<CONFIG_LISTING_LEN> = String::new();
    // A `heapless::String` that fills up stops writing and reports it, so the
    // failure mode is a short listing rather than a wrong one. Only reachable
    // by adding a key without growing the buffer, which is exactly what this
    // line is here to make obvious.
    if crate::config::describe(&mut body).is_err() {
        warn!(
            "http[{}]: the config listing does not fit {=usize} bytes",
            Display2Format(&task_id),
            CONFIG_LISTING_LEN
        );
    }

    respond(task_id, conn, Response::new(TAG, 200, "OK", &body))
        .await
        .inspect(|()| {
            info!(
                "http[{}]: 200, {=usize} bytes of config",
                Display2Format(&task_id),
                body.len()
            );
        })
}

/// Parses a `POST /config` body and stores every value in it.
///
/// Two passes on purpose (see the module docs): the whole body is parsed and
/// validated first, and only then does anything touch flash, so a bad third
/// line does not leave the first two applied. Values are never logged.
pub(super) async fn store_config<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
    config: config::Config,
    length: Option<u32>,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    // Both of these run before a byte is read, and both go through `refuse` for
    // the same reason `/update`'s do: `initiate_response` would drain whatever
    // the client is still sending first.
    let Some(length) = length else {
        return refuse(
            conn,
            Response::new(TAG, 411, "Length Required", CONFIG_NO_LENGTH_BODY),
        )
        .await;
    };
    if length as usize > CONFIG_BODY_MAX {
        warn!(
            "http[{}]: config body of {=u32} B exceeds {=usize}",
            Display2Format(&task_id),
            length,
            CONFIG_BODY_MAX
        );
        return refuse(
            conn,
            Response::new(TAG, 413, "Payload Too Large", CONFIG_TOO_LARGE_BODY),
        )
        .await;
    }

    let mut buf = CONFIG_BUF.lock().await;
    let body = &mut buf[..length as usize];
    if conn.read_exact(body).await.is_err() {
        warn!(
            "http[{}]: config body ended before {=u32} B",
            Display2Format(&task_id),
            length
        );
        return refuse(
            conn,
            Response::new(TAG, 400, "Bad Request", CONFIG_TRUNCATED_BODY),
        )
        .await;
    }

    // From here on the body has been read to the last byte, so the ordinary
    // response path is free: `initiate_response`'s drain finds nothing.
    let Ok(text) = core::str::from_utf8(body) else {
        return respond(
            task_id,
            conn,
            Response::new(TAG, 400, "Bad Request", CONFIG_NOT_UTF8_BODY)
                .with_detail("body is not UTF-8"),
        )
        .await;
    };

    let mut entries: heapless::Vec<(config::Key, &str), CONFIG_MAX_ENTRIES> = heapless::Vec::new();
    for line in text.split('\n') {
        // CRLF from a client that thinks plain text means network newlines, and
        // blank lines and comments from a human writing a file to `--data-binary
        // @`. None of the three is worth a 400.
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        // Split on the *first* `=`: a base64 token or a passphrase may contain
        // more, and the key name never can.
        let Some((name, value)) = line.split_once('=') else {
            return reject_config(task_id, conn, "expected key=value", None).await;
        };
        let Some(key) = config::Key::from_name(name) else {
            return reject_config(task_id, conn, "unknown key", Some(name)).await;
        };
        // An empty value is a clear, not a value, so it skips validation.
        if !value.is_empty()
            && let Err(e) = config::check(key, value)
        {
            return reject_config(task_id, conn, e.message(), Some(key.name())).await;
        }
        if entries.push((key, value)).is_err() {
            return respond(
                task_id,
                conn,
                Response::new(TAG, 400, "Bad Request", CONFIG_TOO_MANY_BODY)
                    .with_detail("too many key=value lines"),
            )
            .await;
        }
    }

    for &(key, value) in &entries {
        let stored = if value.is_empty() {
            config.clear(key).await
        } else {
            config.set(key, value).await
        };
        // A failure here really is partial: the entries before this one are on
        // flash. Saying so is more useful than pretending otherwise, and the
        // client's remedy (send the same body again) is the same either way.
        if stored.is_err() {
            return respond(
                task_id,
                conn,
                Response::new(TAG, 500, "Internal Server Error", CONFIG_STORAGE_BODY)
                    .with_detail("the config partition could not be written"),
            )
            .await;
        }
    }

    let mut body: String<CONFIG_ERROR_LEN> = String::new();
    // Infallible: the buffer holds far more than this sentence plus one digit.
    let _ = writeln!(
        body,
        "stored {} value(s); they take effect on the next boot (POST /reboot)",
        entries.len()
    );
    info!(
        "http[{}]: 200, {=usize} config value(s) stored",
        Display2Format(&task_id),
        entries.len()
    );
    respond(task_id, conn, Response::new(TAG, 200, "OK", &body)).await
}

/// Answers a `POST /config` line that cannot be applied, naming the key.
///
/// `key` is echoed back clamped ([`clamp`]) because it comes off the wire; the
/// *value* never is, since half of them are secrets.
async fn reject_config<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
    reason: &str,
    key: Option<&str>,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    let mut body: String<CONFIG_ERROR_LEN> = String::new();
    let _ = match key {
        Some(key) => writeln!(
            body,
            "{}: {}; GET /config lists the keys this build accepts",
            clamp(key),
            reason
        ),
        None => writeln!(body, "{reason}"),
    };
    respond(
        task_id,
        conn,
        Response::new(TAG, 400, "Bad Request", &body).with_detail(reason),
    )
    .await
}

/// Asks for a plain restart, so stored configuration takes effect.
///
/// Reuses [`crate::ota::request_reset`] rather than calling `software_reset()`
/// here, for the reason the module docs give for `/update`: the response is
/// only written after this handler returns. It is the *only* thing this does —
/// no otadata, no slot selection — so the board comes back on the image it was
/// already running. Sharing that path is also what gets a user-requested restart
/// the same shutdown record an update gets: a reboot somebody asked for is
/// exactly as graceful as one an update pushed.
pub(super) async fn serve_reboot<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    ota::request_reset("reboot requested over HTTP");
    respond(task_id, conn, Response::new(TAG, 200, "OK", REBOOTING_BODY))
        .await
        .inspect(|()| info!("http[{}]: 200, rebooting", Display2Format(&task_id)))
}
