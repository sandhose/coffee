//! Writing text into fixed buffers.

/// A [`core::fmt::Write`] sink over a byte buffer that stops at capacity
/// instead of panicking, latching the fact that it did.
pub struct BufWriter<'a> {
    buf: &'a mut [u8],
    /// Bytes written so far.
    len: usize,
    /// Set once a write did not fit.
    overflowed: bool,
}

impl<'a> BufWriter<'a> {
    /// Wraps a buffer, to be written from its start.
    pub fn new(buf: &'a mut [u8]) -> Self {
        Self {
            buf,
            len: 0,
            overflowed: false,
        }
    }

    /// Bytes written so far, truncated tail included.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether nothing has been written yet.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether a write did not fit, i.e. whether [`BufWriter::finish`] will
    /// drop a tail. The caller is expected to log this: a truncated exposition
    /// is a buffer that needs growing, not a transient error.
    pub fn overflowed(&self) -> bool {
        self.overflowed
    }

    /// Number of bytes to serve.
    ///
    /// A truncated body is cut back to the last complete line: `write!` emits a
    /// line in several fragments, so stopping wherever capacity ran out would
    /// leave a partial sample that no Prometheus parser accepts. Dropping the
    /// tail keeps the body a valid (if incomplete) exposition.
    pub fn finish(self) -> usize {
        if !self.overflowed {
            return self.len;
        }
        self.buf[..self.len]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1)
    }
}

impl core::fmt::Write for BufWriter<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let bytes = s.as_bytes();
        // All-or-nothing, so the buffer never ends mid-UTF-8-sequence.
        if bytes.len() > self.buf.len() - self.len {
            self.overflowed = true;
            return Err(core::fmt::Error);
        }
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use core::fmt::Write as _;

    use super::*;

    #[test]
    fn buf_writer_reports_its_length() {
        let mut buf = [0u8; 8];
        let mut out = BufWriter::new(&mut buf);
        assert!(out.is_empty());
        assert_eq!(out.write_str("abc"), Ok(()));
        assert_eq!(out.len(), 3);
        assert!(!out.is_empty());
        // All-or-nothing: the 6-byte write does not fit in the 5 left, and
        // nothing of it lands.
        assert!(out.write_str("abcdef").is_err());
        assert_eq!(out.len(), 3);
        assert!(out.overflowed());
        // No newline was ever written, so there is no whole line to serve.
        assert_eq!(out.finish(), 0);
    }
}
