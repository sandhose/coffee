//! Helpers shared by the protocol modules' mock-card tests.

use alloc::vec::Vec;
use core::pin::pin;
use core::task::{Context, Poll, Waker};

/// Drive a future that never waits; the mock cards answer synchronously.
pub fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("the mock transport never pends"),
    }
}

/// A one-record NDEF message (a Text record) exactly `len` bytes long; its
/// text is `len - 7` bytes in the short-record form, `len - 10` otherwise.
pub fn message(len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    if len - 4 <= 255 {
        out.extend_from_slice(&[0xD1, 0x01, (len - 4) as u8, b'T']);
    } else {
        out.extend_from_slice(&[0xC1, 0x01]);
        out.extend_from_slice(&((len - 7) as u32).to_be_bytes());
        out.push(b'T');
    }
    out.extend_from_slice(&[0x02, b'e', b'n']);
    out.resize(len, b'a');
    out
}
