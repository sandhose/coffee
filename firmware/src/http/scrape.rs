//! `GET /metrics` and `GET /`.

use core::fmt::{Display, Write as _};

use defmt::{Display2Format, debug, warn};
use edge_http::io::Error as HttpError;
use edge_http::io::server::Connection;
use edge_nal::TcpSplit;
use embassy_time::with_timeout;
use embedded_io_async::{Read, Write};
use heapless::String;

use super::toolkit::{Response, respond};
use super::{BUSY_BODY, CONTENT_TYPE, RESPONSE_TIMEOUT, TAG};
use crate::{exposition, scratch};

/// Renders the snapshot into the shared body buffer and writes it out.
pub(super) async fn serve_metrics<T, const N: usize>(
    task_id: impl Display + Copy,
    conn: &mut Connection<'_, T, N>,
) -> Result<(), HttpError<T::Error>>
where
    T: Read + Write + TcpSplit,
{
    // Held across the write, so the body is never copied — the alternative is a
    // `BODY_LEN` buffer per worker, which at three workers is 33 KiB more
    // `.bss` to serve a worst-case exposition of ~13.5 KiB.
    //
    // What makes that affordable is `RESPONSE_TIMEOUT` below, not
    // `IO_TIMEOUT_MS`: the per-operation timeout is renewed by every byte the
    // client accepts, so it cannot bound the hold at all (see the `http`
    // module docs).
    let Some(mut body) = scratch::for_scrape().await else {
        return respond(
            task_id,
            conn,
            Response::new(TAG, 503, "Service Unavailable", BUSY_BODY)
                .with_headers(&[("Retry-After", scratch::RETRY_AFTER)]),
        )
        .await;
    };
    let len = exposition::render(&mut body.0);

    let mut content_length: String<20> = String::new();
    // Infallible: 20 digits is more than a `usize` on this chip can need.
    let _ = write!(content_length, "{len}");

    // One deadline over the status line and the body together: the lock is
    // released the moment this returns, whatever the client is doing.
    let response = async {
        conn.initiate_response(
            200,
            Some("OK"),
            &[
                ("Content-Type", CONTENT_TYPE),
                ("Content-Length", &content_length),
                ("Connection", "Close"),
            ],
        )
        .await?;
        conn.write_all(&body.0[..len]).await
    };

    let Ok(written) = with_timeout(RESPONSE_TIMEOUT, response).await else {
        // The `Content-Length` is already on the wire, so there is no correcting
        // this: drop the connection and let the client see a short body.
        // `IncompleteBody` is what makes `edge-http` close the socket instead
        // of trying to finish the response.
        warn!(
            "http[{}]: dropping a client that took over {=u64} s to read {=usize} bytes",
            Display2Format(&task_id),
            RESPONSE_TIMEOUT.as_secs(),
            len
        );
        return Err(HttpError::IncompleteBody);
    };
    written?;

    debug!(
        "http[{}]: 200, {=usize} bytes of metrics",
        Display2Format(&task_id),
        len
    );

    Ok(())
}
