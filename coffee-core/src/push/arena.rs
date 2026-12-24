//! How the pusher divides the buffer it borrows for one drain.
//!
//! The firmware renders `/metrics` into one [`BODY_LEN`] buffer, held only
//! while a scrape renders and sends. The pusher borrows the same buffer while
//! it has something to send and carves everything a connection needs out of
//! it: its typed working state ([`Work`]), the TCP socket's buffers, the TLS
//! record buffers and the request. None of them is separate static memory or
//! heap.
//!
//! [`carve`] does the split; the regions never overlap and together never
//! exceed [`BODY_LEN`], which the tests and the `const` assertions below
//! check for whatever target this is built for.

use core::mem::{align_of, size_of};

use super::delivery::{Batch, ScanOutcome, WORST_BODY};
use super::http::ResponseParser;
use super::readings::WORST_READING_BODY;
use super::snapshots::{SnapshotItem, WORST_SNAPSHOT_BODY};
use crate::render::BODY_LEN;

/// The pusher's working state for one drain: the batch in flight, the ring
/// pass that builds the next one, and the response parser.
#[derive(Debug, Default)]
pub struct Work {
    /// The batch in flight.
    pub batch: Batch,
    /// The last pass over the Events ring.
    pub scan: ScanOutcome,
    /// The response being read.
    pub parser: ResponseParser,
}

/// Alignment the buffer's start must have for [`Work`] to sit at offset 0.
pub const WORK_ALIGN: usize = align_of::<Work>();

/// Bytes reserved for [`Work`], rounded up so the byte regions after it start
/// on an 8-byte boundary.
pub const WORK_LEN: usize = size_of::<Work>().next_multiple_of(8);

/// TCP receive window. Cloudflare's handshake flight is about 4.5 KiB, so a
/// 2 KiB window takes it in three round trips rather than nine.
pub const TCP_RX: usize = 2048;

/// TCP send buffer. Requests are written record by record.
pub const TCP_TX: usize = 1024;

/// TLS inbound record buffer: one whole record must fit, since records are
/// decrypted in place. Cloudflare ignores record size limit extensions; the
/// largest record measured on the board is its 2,682-byte certificate flight.
pub const TLS_IN: usize = 4096;

/// TLS outbound buffer: one flight or one encrypted request record. The
/// resuming ClientHello, the largest flight, is about 600 bytes.
pub const TLS_OUT: usize = 1024;

/// Room for the request head: request line, `Host`, the bearer token (at most
/// 64 bytes) and the two content headers. A heartbeat's, whose request line
/// carries its facts, is the longest.
pub const HEAD_LEN: usize = 352;

/// The request buffer: the head, then the body from [`HEAD_LEN`]. The plain
/// connector reads the response through it too.
pub const REQUEST_LEN: usize = BODY_LEN - WORK_LEN - TCP_RX - TCP_TX - TLS_IN - TLS_OUT;

const _: () = assert!(WORK_ALIGN <= 8);
const _: () = assert!(HEAD_LEN + WORST_BODY <= REQUEST_LEN);
const _: () = assert!(HEAD_LEN + WORST_READING_BODY <= REQUEST_LEN);
// The response is read through the request region, one TLS record at a time.
const _: () = assert!(REQUEST_LEN >= TLS_IN);

/// Where [`SnapshotItem`] sits in the request region while it is rendered.
const SNAPSHOT_ITEM_AT: usize = (HEAD_LEN + WORST_SNAPSHOT_BODY).next_multiple_of(8);

const _: () = assert!(align_of::<SnapshotItem>() <= 8);
const _: () = assert!(SNAPSHOT_ITEM_AT + size_of::<SnapshotItem>() <= REQUEST_LEN);

/// The buffer, split. Every region is exclusive.
#[derive(Debug)]
pub struct Regions<'a> {
    /// [`WORK_LEN`] bytes at the buffer's start, for [`Work`].
    pub work: &'a mut [u8],
    /// [`TCP_RX`] bytes.
    pub tcp_rx: &'a mut [u8],
    /// [`TCP_TX`] bytes.
    pub tcp_tx: &'a mut [u8],
    /// [`TLS_IN`] bytes.
    pub tls_in: &'a mut [u8],
    /// [`TLS_OUT`] bytes.
    pub tls_out: &'a mut [u8],
    /// [`REQUEST_LEN`] bytes.
    pub request: &'a mut [u8],
}

/// Splits `buf` into the pusher's regions, or `None` if it is shorter than
/// [`BODY_LEN`]. Bytes past [`BODY_LEN`] are left out.
pub fn carve(buf: &mut [u8]) -> Option<Regions<'_>> {
    let buf = buf.get_mut(..BODY_LEN)?;
    let (work, rest) = buf.split_at_mut(WORK_LEN);
    let (tcp_rx, rest) = rest.split_at_mut(TCP_RX);
    let (tcp_tx, rest) = rest.split_at_mut(TCP_TX);
    let (tls_in, rest) = rest.split_at_mut(TLS_IN);
    let (tls_out, request) = rest.split_at_mut(TLS_OUT);
    Some(Regions {
        work,
        tcp_rx,
        tcp_tx,
        tls_in,
        tls_out,
        request,
    })
}

/// Splits the request region for building a snapshot request: the head and
/// body at the front, and room for the [`SnapshotItem`] it is rendered from,
/// which the response may overwrite.
pub fn carve_snapshot(request: &mut [u8]) -> Option<(&mut [u8], &mut [u8])> {
    request.split_at_mut_checked(SNAPSHOT_ITEM_AT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::push::delivery::BATCH_EVENTS;

    #[test]
    fn the_regions_tile_the_buffer_in_order() {
        let mut buf = std::vec![0u8; BODY_LEN + 7];
        let base = buf.as_ptr() as usize;
        let r = carve(&mut buf).unwrap();
        let spans = [
            (r.work.as_ptr() as usize - base, r.work.len()),
            (r.tcp_rx.as_ptr() as usize - base, r.tcp_rx.len()),
            (r.tcp_tx.as_ptr() as usize - base, r.tcp_tx.len()),
            (r.tls_in.as_ptr() as usize - base, r.tls_in.len()),
            (r.tls_out.as_ptr() as usize - base, r.tls_out.len()),
            (r.request.as_ptr() as usize - base, r.request.len()),
        ];
        let mut end = 0;
        for (start, len) in spans {
            assert_eq!(start, end, "regions must be contiguous and in order");
            assert_eq!(start % 8, 0, "every region starts 8-aligned");
            end = start + len;
        }
        assert_eq!(end, BODY_LEN);
        assert_eq!(
            spans.map(|(_, len)| len),
            [WORK_LEN, TCP_RX, TCP_TX, TLS_IN, TLS_OUT, REQUEST_LEN]
        );
    }

    #[test]
    fn a_short_buffer_is_refused() {
        let mut buf = std::vec![0u8; BODY_LEN - 1];
        assert!(carve(&mut buf).is_none());
    }

    #[test]
    fn the_worst_request_fits_with_room_to_spare() {
        let spare = REQUEST_LEN - HEAD_LEN - WORST_BODY;
        std::println!(
            "arena: work {WORK_LEN} B, request {REQUEST_LEN} B for {BATCH_EVENTS} events \
             ({WORST_BODY} B worst body), {spare} B spare"
        );
        assert!(spare >= 256, "only {spare} B spare in the request region");
    }
}
