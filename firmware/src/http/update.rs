//! `GET /update`, `POST /update` and `POST /update/revert`.

use core::fmt::{Display, Write as _};

use defmt::{Display2Format, info, warn};
use edge_http::io::Error as HttpError;
use edge_http::io::server::Connection;
use edge_nal::TcpSplit;
use embedded_io_async::{Read, Write};
use heapless::String;

use super::toolkit::{Response, refuse, respond};
use super::{REVERTING_BODY, TAG, UPDATED_BODY};
use crate::ota::{Reject, Updater};
use crate::restart;

/// Takes a firmware image (or a revert request) and, if everything checks out,
/// asks for a reboot into it.
///
/// The order of operations is the whole design; see [`crate::ota`] for it, and
/// the [`crate::http`] module docs for why the failure paths go through
/// [`refuse`] rather than through [`respond`].
pub(super) async fn serve_update<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
    updater: Updater,
    revert: bool,
    length: Option<u32>,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    // The lock is the in-progress guard: an update already running means this
    // one is refused outright rather than queued behind ten seconds of flash
    // writes. Taken before the body is touched, so a rejected second upload
    // costs nothing.
    let mut update = match updater.begin() {
        Ok(update) => update,
        Err(reject) => return reject_update(task_id, conn, reject).await,
    };

    if revert {
        return match update.revert().await {
            Ok(slot) => {
                restart::request_reset("revert requested over HTTP");
                // A revert has no body to worry about, so it can answer the
                // ordinary way.
                respond(task_id, conn, Response::new(TAG, 200, "OK", REVERTING_BODY))
                    .await
                    .inspect(|()| {
                        info!(
                            "http[{}]: 200, {} marked invalid, rebooting",
                            Display2Format(&task_id),
                            slot
                        );
                    })
            }
            Err(reject) => reject_update(task_id, conn, reject).await,
        };
    }

    // Both of these run before a single byte is read, which is the point of
    // resolving the length up in the routing table.
    let Some(length) = length else {
        return reject_update(task_id, conn, Reject::NoLength).await;
    };
    if let Err(reject) = update.check_length(length) {
        return reject_update(task_id, conn, reject).await;
    }

    match update.apply(conn, length).await {
        Ok(slot) => {
            restart::request_reset("update applied over HTTP");
            info!(
                "http[{}]: 200, {=u32} bytes written to {}, rebooting",
                Display2Format(&task_id),
                length,
                slot
            );
            // The ordinary path: the body has been read to the last byte, so
            // `initiate_response`'s drain finds nothing to drain.
            respond(task_id, conn, Response::new(TAG, 200, "OK", UPDATED_BODY)).await
        }
        Err(reject) => reject_update(task_id, conn, reject).await,
    }
}

/// Answers with the size of the app slots, as `slot_bytes=<decimal>`, which
/// `ota.sh` checks an image against before it uploads it.
pub(super) async fn serve_slot_size<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
    updater: Updater,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    // "slot_bytes=", ten digits and a newline.
    let mut body: String<22> = String::new();
    let _ = writeln!(body, "slot_bytes={}", updater.slot_size());
    respond(task_id, conn, Response::new(TAG, 200, "OK", &body)).await
}

/// Logs a refused update and answers it without draining the body.
async fn reject_update<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
    reject: Reject,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    let (status, reason) = reject.status();
    warn!(
        "http[{}]: update rejected, {=u16} {}",
        Display2Format(&task_id),
        status,
        reason
    );
    refuse(conn, Response::new(TAG, status, reason, reject.message())).await
}
