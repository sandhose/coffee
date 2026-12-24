//! `GET /log`.

use core::fmt::{Display, Write as _};

use coffee_core::log_ring::{Cursor, HEADER_MAX};
use coffee_core::text::BufWriter;
use defmt::{Display2Format, info, warn};
use edge_http::io::Error as HttpError;
use edge_http::io::server::Connection;
use edge_nal::TcpSplit;
use embassy_time::with_timeout;
use embedded_io_async::{Read, Write};
use heapless::String;

use super::toolkit::{Response, respond};
use super::{NO_LOG_BODY, RESPONSE_TIMEOUT, TAG};
use crate::logs;

/// Writes the header into `buf`. Returns its length and the frames after it.
///
/// Not part of [`serve_log`], whose future would then hold the whole report.
#[inline(never)]
fn header(buf: &mut [u8; HEADER_MAX]) -> Option<(usize, Cursor)> {
    let report = logs::report()?;
    let mut out = BufWriter::new(buf);
    // Infallible: `HEADER_MAX` is the longest header there is.
    let _ = write!(out, "{report}");
    Some((out.len(), report.cursor))
}

/// Sends the log ring: [`coffee_core::log_ring::Report`]'s header, then the
/// frames.
///
/// The length is fixed when the request arrives. Logging goes on meanwhile, and
/// frames it overwrites before they are sent go out as zeros.
pub(super) async fn serve_log<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    // The header first, then each piece of the ring.
    let mut buf = [0; HEADER_MAX];
    let Some((mut filled, mut cursor)) = header(&mut buf) else {
        return respond(
            task_id,
            conn,
            Response::new(TAG, 503, "Service Unavailable", NO_LOG_BODY),
        )
        .await;
    };
    let length = filled + cursor.remaining();
    let mut content_length: String<20> = String::new();
    // Infallible: 20 digits is more than a `usize` on this chip can need.
    let _ = write!(content_length, "{length}");

    let response = async {
        conn.initiate_response(
            200,
            Some("OK"),
            &[
                ("Content-Type", "application/octet-stream"),
                ("Content-Length", &content_length),
                ("Connection", "Close"),
            ],
        )
        .await?;
        while filled > 0 {
            conn.write_all(&buf[..filled]).await?;
            filled = logs::read(&mut cursor, &mut buf);
        }
        Ok::<(), HttpError<T::Error>>(())
    };
    let Ok(written) = with_timeout(RESPONSE_TIMEOUT, response).await else {
        // As for `/metrics`: the length is on the wire, so all that is left is
        // to drop the connection.
        warn!(
            "http[{}]: dropping a client that took over {=u64} s to read the log",
            Display2Format(&task_id),
            RESPONSE_TIMEOUT.as_secs()
        );
        return Err(HttpError::IncompleteBody);
    };
    written?;

    info!(
        "http[{}]: 200, {=usize} bytes of log",
        Display2Format(&task_id),
        length
    );
    Ok(())
}
