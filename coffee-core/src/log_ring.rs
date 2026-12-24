//! The ring the firmware keeps its encoded log frames in, across resets.
//!
//! [`Store`] is what lies in RTC memory: the bytes, how far they have been
//! written, and which boots wrote them. [`Ring`] is the running firmware's
//! handle on it. The frames are opaque except for one property of defmt's
//! rzCOBS encoding: a frame ends with a zero byte and contains no other.
//!
//! Positions count the bytes written since the store was last empty; the byte
//! at position `p` is `bytes[p % N]`. A frame becomes part of the ring only at
//! [`Ring::commit`], so a reset in the middle of one leaves the ring as it was,
//! except that the frame has overwritten some of the oldest bytes.
//!
//! [`Report`] is what `GET /log` answers with: a text header naming each
//! boot's build and how many bytes it contributes, then those bytes.

use core::fmt;

use crate::retained::checksum;

/// Boots whose frames the ring can tell apart. An older boot's frames are
/// dropped when a newer one needs its entry.
pub const BOOTS: usize = 4;

/// Longest build id kept; the rest is cut off.
pub const BUILD_LEN: usize = 32;

/// The longest header [`Report`] formats.
pub const HEADER_MAX: usize = 512;

/// The version of [`Store`]'s layout and of what its words mean. Increment it
/// with any change to either: the next boot then starts with an empty ring.
const LAYOUT: u32 = 0;

const HEAD_TAG: u32 = 0xC0FF_10C1;
const BOOTS_TAG: u32 = 0xC0FF_10C2;

/// One boot, and where its frames start. Plain words, so that every bit
/// pattern is a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Boot {
    start: u32,
    count: u32,
    reset: u32,
    elf: [u32; 2],
    build: [u32; BUILD_LEN / 4],
}

impl Boot {
    const EMPTY: Self = Self {
        start: 0,
        count: 0,
        reset: 0,
        elf: [0; 2],
        build: [0; BUILD_LEN / 4],
    };

    /// The boot numbered `count`, which followed a reset for `reset` (the
    /// chip's code, 0 if unknown), of the image built from the ELF file whose
    /// SHA-256 starts with `elf`.
    pub fn new(count: u32, reset: u8, elf: [u8; 8], build: &str) -> Self {
        let mut words = [0; BUILD_LEN / 4];
        // A space would split the header's field in two.
        let printable = build.bytes().filter(u8::is_ascii_graphic);
        for (i, byte) in printable.take(BUILD_LEN).enumerate() {
            words[i / 4] |= u32::from(byte) << (8 * (i % 4));
        }
        let [a, b, c, d, e, f, g, h] = elf;
        Self {
            start: 0,
            count,
            reset: u32::from(reset),
            elf: [
                u32::from_be_bytes([a, b, c, d]),
                u32::from_be_bytes([e, f, g, h]),
            ],
            build: words,
        }
    }

    fn words(&self) -> [u32; 5 + BUILD_LEN / 4] {
        let mut words = [0; 5 + BUILD_LEN / 4];
        words[..5].copy_from_slice(&[self.start, self.count, self.reset, self.elf[0], self.elf[1]]);
        words[5..].copy_from_slice(&self.build);
        words
    }
}

/// The retained half of the ring. Every bit pattern is a valid value, and
/// [`Ring::open`] starts over from one whose seals do not match.
#[repr(C)]
pub struct Store<const N: usize> {
    head: u32,
    dropped: u32,
    head_seal: u32,
    used: u32,
    boots: [Boot; BOOTS],
    boots_seal: u32,
    bytes: [u8; N],
}

impl<const N: usize> Store<N> {
    /// Cleared memory, which no seal vouches for.
    pub const EMPTY: Self = Self {
        head: 0,
        dropped: 0,
        head_seal: 0,
        used: 0,
        boots: [Boot::EMPTY; BOOTS],
        boots_seal: 0,
        bytes: [0; N],
    };

    fn seal_boots(&self) -> u32 {
        let start = checksum(BOOTS_TAG, &[LAYOUT, self.used]);
        self.boots
            .iter()
            .fold(start, |sum, boot| checksum(sum, &boot.words()))
    }

    /// Covers `N` too: another length puts every position elsewhere.
    const fn seal_of_head(head: u32, dropped: u32) -> u32 {
        checksum(HEAD_TAG, &[LAYOUT, N as u32, head, dropped])
    }

    /// Whether the seals match and the boots' starts are in order.
    fn is_intact(&self) -> bool {
        let used = self.used as usize;
        self.head_seal == Self::seal_of_head(self.head, self.dropped)
            && self.boots_seal == self.seal_boots()
            && used <= BOOTS
            && self.boots[..used].is_sorted_by_key(|boot| boot.start)
            && self.boots[..used]
                .last()
                .is_none_or(|boot| boot.start <= self.head)
            // Far from the wrap of a position, which nothing here handles.
            && self.head <= u32::MAX / 2
    }
}

/// The running boot's handle on a [`Store`].
pub struct Ring<'a, const N: usize> {
    store: &'a mut Store<N>,
    /// The end of the last committed frame. The store's own copy is written,
    /// never read back.
    head: u32,
    /// Bytes of the frame being written.
    pending: u32,
    /// Frames longer than [`Self::FRAME_MAX`].
    dropped: u32,
}

impl<'a, const N: usize> Ring<'a, N> {
    /// The longest frame kept. A longer one is dropped whole, because a cut
    /// frame does not decode.
    pub const FRAME_MAX: usize = N / 4;

    /// Takes over `store`, keeping the frames of earlier boots if it is
    /// intact, and enters `boot`.
    pub fn open(store: &'a mut Store<N>, boot: Boot) -> Self {
        if !store.is_intact() {
            store.head = 0;
            store.dropped = 0;
            store.used = 0;
        }
        let mut used = store.used as usize;
        if used == BOOTS {
            store.boots.copy_within(1.., 0);
            used -= 1;
        }
        store.boots[used] = Boot {
            start: store.head,
            ..boot
        };
        store.used = used as u32 + 1;
        store.boots_seal = store.seal_boots();
        let mut ring = Self {
            head: store.head,
            pending: 0,
            dropped: store.dropped,
            store,
        };
        ring.seal_head();
        ring
    }

    fn seal_head(&mut self) {
        self.store.head = self.head;
        self.store.dropped = self.dropped;
        self.store.head_seal = Store::<N>::seal_of_head(self.head, self.dropped);
    }

    /// Appends to the frame being written.
    pub fn write(&mut self, bytes: &[u8]) {
        let length = (self.pending as usize).saturating_add(bytes.len());
        if length > Self::FRAME_MAX {
            // Past the limit whatever else is written, so `commit` drops it.
            self.pending = Self::FRAME_MAX as u32 + 1;
            return;
        }
        let at = (self.head + self.pending) as usize % N;
        let (first, rest) = bytes.split_at(bytes.len().min(N - at));
        self.store.bytes[at..at + first.len()].copy_from_slice(first);
        self.store.bytes[..rest.len()].copy_from_slice(rest);
        self.pending = length as u32;
    }

    /// Ends the frame being written, whose last byte was its zero.
    pub fn commit(&mut self) {
        if self.pending as usize > Self::FRAME_MAX {
            self.dropped = self.dropped.saturating_add(1);
        } else {
            self.head += self.pending;
        }
        self.pending = 0;
        self.seal_head();
    }

    /// Forgets the frame being written.
    pub fn abandon(&mut self) {
        self.pending = 0;
    }

    /// The oldest position not overwritten.
    fn oldest(&self) -> u32 {
        (self.head + self.pending).saturating_sub(N as u32)
    }

    /// What the ring holds now, and a cursor over it.
    pub fn report(&self, uptime_ms: u64) -> Report {
        let used = (self.store.used as usize).min(BOOTS);
        let mut boots = self.store.boots;
        let oldest = self.oldest();
        let from = boots[0].start.clamp(oldest, self.head);
        let mut lengths = [0; BOOTS];
        for i in 0..used {
            let start = boots[i].start.clamp(from, self.head);
            let end = match boots[..used].get(i + 1) {
                Some(next) => next.start.clamp(start, self.head),
                None => self.head,
            };
            lengths[i] = end - start;
            boots[i].start = start;
        }
        Report {
            capacity: N as u32,
            uptime_ms,
            overwritten: oldest,
            dropped: self.dropped,
            used,
            boots,
            lengths,
            cursor: Cursor {
                at: from,
                end: self.head,
                // The oldest bytes can be the rest of a frame, or belong to one
                // that a reset cut short after it overwrote them.
                skipping: from < (self.head + Self::FRAME_MAX as u32).saturating_sub(N as u32),
            },
        }
    }

    /// Copies the next bytes under `cursor` into `out` and returns how many.
    ///
    /// What was overwritten since the [`Report`] reads as zeros, as does the
    /// rest of a frame that lost its start: an empty frame to a decoder.
    pub fn read(&self, cursor: &mut Cursor, out: &mut [u8]) -> usize {
        let length = out.len().min((cursor.end - cursor.at) as usize);
        let out = &mut out[..length];
        let lost = (self.oldest().saturating_sub(cursor.at) as usize).min(length);
        let (gone, kept) = out.split_at_mut(lost);
        if !gone.is_empty() {
            gone.fill(0);
            cursor.skipping = true;
        }
        let at = (cursor.at as usize + lost) % N;
        let (first, rest) = kept.split_at_mut(kept.len().min(N - at));
        first.copy_from_slice(&self.store.bytes[at..at + first.len()]);
        rest.copy_from_slice(&self.store.bytes[..rest.len()]);
        if cursor.skipping {
            for byte in kept {
                if *byte == 0 {
                    cursor.skipping = false;
                    break;
                }
                *byte = 0;
            }
        }
        cursor.at += length as u32;
        length
    }
}

/// How far a reader has got.
#[derive(Clone, Copy, Debug)]
pub struct Cursor {
    at: u32,
    end: u32,
    /// Whether the bytes up to the next zero are the rest of a lost frame.
    skipping: bool,
}

impl Cursor {
    /// Bytes left to read.
    pub fn remaining(&self) -> usize {
        (self.end - self.at) as usize
    }
}

/// The header of a `GET /log` answer, and where its frames start.
///
/// Displays as one `name value` line per fact, one `boot` line per boot that
/// still has a place in the ring (number, reset code, ELF hash, build, bytes
/// of frames), oldest first, and an empty line. The frames follow in the same
/// order.
#[derive(Clone, Debug)]
pub struct Report {
    capacity: u32,
    uptime_ms: u64,
    overwritten: u32,
    dropped: u32,
    used: usize,
    boots: [Boot; BOOTS],
    lengths: [u32; BOOTS],
    /// Over the frames of every boot.
    pub cursor: Cursor,
}

/// The first line of the header.
pub const MAGIC: &str = "coffee-log 1";

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{MAGIC}")?;
        writeln!(f, "capacity {}", self.capacity)?;
        writeln!(f, "uptime_ms {}", self.uptime_ms)?;
        writeln!(f, "overwritten {}", self.overwritten)?;
        writeln!(f, "dropped {}", self.dropped)?;
        for (boot, length) in self.boots[..self.used].iter().zip(self.lengths) {
            write!(
                f,
                "boot {} {} {:08x}{:08x} ",
                boot.count, boot.reset, boot.elf[0], boot.elf[1]
            )?;
            let mut named = false;
            for byte in boot.build.iter().flat_map(|word| word.to_le_bytes()) {
                if byte.is_ascii_graphic() {
                    write!(f, "{}", char::from(byte))?;
                    named = true;
                }
            }
            writeln!(f, "{} {length}", if named { "" } else { "unknown" })?;
        }
        writeln!(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: usize = 64;

    fn boot(count: u32) -> Boot {
        Boot::new(count, 12, [0xAB, 0xCD, 0, 1, 2, 3, 4, 5], "4a611c83-dirty")
    }

    fn log(ring: &mut Ring<'_, N>, frame: &[u8]) {
        ring.write(frame);
        ring.write(&[0]);
        ring.commit();
    }

    /// The report's frames, read `step` bytes at a time.
    fn frames(ring: &Ring<'_, N>, step: usize) -> Vec<Vec<u8>> {
        let mut cursor = ring.report(0).cursor;
        read_all(ring, &mut cursor, step)
    }

    fn read_all(ring: &Ring<'_, N>, cursor: &mut Cursor, step: usize) -> Vec<Vec<u8>> {
        let mut all = Vec::new();
        let mut buf = vec![0xEE; step];
        while cursor.remaining() > 0 {
            let n = ring.read(cursor, &mut buf);
            assert!(n > 0);
            all.extend_from_slice(&buf[..n]);
        }
        split(&all)
    }

    fn split(bytes: &[u8]) -> Vec<Vec<u8>> {
        assert!(bytes.last().is_none_or(|&last| last == 0));
        bytes
            .split(|&b| b == 0)
            .filter(|frame| !frame.is_empty())
            .map(<[u8]>::to_vec)
            .collect()
    }

    /// Frame `i`: its length varies, its bytes all say which one it is.
    fn numbered(i: u8) -> Vec<u8> {
        vec![i + 1; 3 + usize::from(i) % 7]
    }

    #[test]
    fn a_wrapped_ring_yields_the_newest_whole_frames() {
        for count in 0..60 {
            let mut store = Store::<N>::EMPTY;
            let mut ring = Ring::open(&mut store, boot(1));
            for i in 0..count {
                log(&mut ring, &numbered(i));
            }
            for step in [1, 7, 64, 200] {
                let read = frames(&ring, step);
                let first = usize::from(count) - read.len();
                let expected: Vec<_> = (first as u8..count).map(numbered).collect();
                assert_eq!(read, expected, "{count} frames, {step} at a time");
                let kept: usize = read.iter().map(|frame| frame.len() + 1).sum();
                assert!(
                    first == 0 || kept > N - Ring::<N>::FRAME_MAX - 10,
                    "{kept} bytes kept"
                );
            }
        }
    }

    #[test]
    fn an_earlier_boot_survives_a_reset() {
        let mut store = Store::<N>::EMPTY;
        log(&mut Ring::open(&mut store, boot(1)), b"panicked");
        let mut ring = Ring::open(&mut store, boot(2));
        log(&mut ring, b"hello");
        assert_eq!(frames(&ring, 5), [b"panicked".to_vec(), b"hello".to_vec()]);
        assert_eq!(ring.report(0).lengths, [9, 6, 0, 0]);
    }

    #[test]
    fn a_frame_cut_by_a_reset_is_never_read() {
        // Every fill level, so the cut frame lands on every kind of old byte.
        for before in 0..60 {
            for cut in 1..=Ring::<N>::FRAME_MAX {
                let mut store = Store::<N>::EMPTY;
                let mut ring = Ring::open(&mut store, boot(1));
                for i in 0..before {
                    log(&mut ring, &numbered(i));
                }
                ring.write(&vec![0xCC; cut]);
                let mut ring = Ring::open(&mut store, boot(2));
                for after in 0..4 {
                    let read = frames(&ring, 16);
                    assert!(
                        read.iter().all(|frame| *frame == numbered(frame[0] - 1)),
                        "{before} frames, {cut} bytes cut, {after} more: {read:?}"
                    );
                    log(&mut ring, &numbered(before + after));
                }
            }
        }
    }

    #[test]
    fn a_reader_that_is_overtaken_sees_zeros_and_then_whole_frames() {
        for overtaking in 0..30 {
            let mut store = Store::<N>::EMPTY;
            let mut ring = Ring::open(&mut store, boot(1));
            for i in 0..20 {
                log(&mut ring, &numbered(i));
            }
            let report = ring.report(0);
            let mut cursor = report.cursor;
            let mut head = [0; 10];
            let n = ring.read(&mut cursor, &mut head);
            for i in 20..20 + overtaking {
                log(&mut ring, &numbered(i));
            }
            let rest = cursor.remaining();
            let mut tail = vec![0xEE; rest];
            assert_eq!(ring.read(&mut cursor, &mut tail), rest);
            assert_eq!(n + rest, report.lengths.iter().sum::<u32>() as usize);
            // The frame the overtaking split in two is the only one that may
            // be short, and its end is blanked.
            let mut read = split(&[&head[..n], &tail].concat());
            if read.first().is_some_and(|f| *f != numbered(f[0] - 1)) {
                read.remove(0);
            }
            let whole = read.iter().filter(|f| **f == numbered(f[0] - 1)).count();
            assert!(whole + 1 >= read.len(), "{read:?}");
        }
    }

    #[test]
    fn an_oversized_frame_is_dropped_and_counted() {
        let mut store = Store::<N>::EMPTY;
        let mut ring = Ring::open(&mut store, boot(1));
        log(&mut ring, b"before");
        for _ in 0..10 {
            ring.write(&[7; 9]);
        }
        ring.commit();
        log(&mut ring, b"after");
        assert_eq!(frames(&ring, 9), [b"before".to_vec(), b"after".to_vec()]);
        assert_eq!(ring.report(0).dropped, 1);
    }

    #[test]
    fn an_abandoned_frame_leaves_nothing() {
        let mut store = Store::<N>::EMPTY;
        let mut ring = Ring::open(&mut store, boot(1));
        ring.write(b"half");
        ring.abandon();
        log(&mut ring, b"whole");
        assert_eq!(frames(&ring, 9), [b"whole".to_vec()]);
    }

    #[test]
    fn the_newest_boots_keep_their_entries() {
        let mut store = Store::<N>::EMPTY;
        for count in 1..=6 {
            log(&mut Ring::open(&mut store, boot(count)), &[count as u8; 4]);
        }
        let ring = Ring::open(&mut store, boot(7));
        let report = ring.report(0);
        assert_eq!(report.boots.map(|boot| boot.count), [4, 5, 6, 7]);
        assert_eq!(report.lengths, [5, 5, 5, 0]);
        assert_eq!(frames(&ring, 9), [[4; 4], [5; 4], [6; 4]]);
    }

    #[test]
    fn a_damaged_store_starts_over() {
        let damages: [fn(&mut Store<N>); 5] = [
            |s| s.head ^= 1 << 27,
            |s| s.dropped ^= 1,
            |s| s.used = 0,
            |s| s.boots[0].build[1] ^= 1,
            |s| s.boots[3].start = 9,
        ];
        for damage in damages {
            let mut store = Store::<N>::EMPTY;
            log(&mut Ring::open(&mut store, boot(1)), b"old");
            damage(&mut store);
            let ring = Ring::open(&mut store, boot(2));
            assert_eq!(ring.report(0).used, 1);
            assert!(frames(&ring, 9).is_empty());
        }
    }

    #[test]
    fn the_header_names_each_boot() {
        let mut store = Store::<N>::EMPTY;
        log(&mut Ring::open(&mut store, boot(27)), b"old");
        let mut ring = Ring::open(&mut store, Boot::new(28, 7, [0xFF; 8], ""));
        log(&mut ring, b"new!");
        assert_eq!(
            ring.report(1234).to_string(),
            "coffee-log 1\ncapacity 64\nuptime_ms 1234\noverwritten 0\ndropped 0\n\
             boot 27 12 abcd000102030405 4a611c83-dirty 4\n\
             boot 28 7 ffffffffffffffff unknown 5\n\n"
        );
    }

    #[test]
    fn the_longest_header_fits() {
        let mut report = {
            let mut store = Store::<N>::EMPTY;
            Ring::open(&mut store, boot(1)).report(u64::MAX)
        };
        report.capacity = u32::MAX;
        report.overwritten = u32::MAX;
        report.dropped = u32::MAX;
        report.used = BOOTS;
        let mut widest = Boot::new(u32::MAX, u8::MAX, [0xFF; 8], &"x".repeat(99));
        widest.reset = u32::MAX;
        report.boots = [widest; BOOTS];
        report.lengths = [u32::MAX; BOOTS];
        let length = report.to_string().len();
        assert!(length <= HEADER_MAX, "{length} bytes");
    }
}
