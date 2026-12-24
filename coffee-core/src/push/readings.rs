//! The machine's service percentages: live-only, queued in RAM until
//! `POST /v1/readings` settles them, one reading per request.
//!
//! The board reads the percentages far more often than they move, so
//! [`ReadingQueue::observe`] keeps the first reading of a boot and those that
//! differ from the one before. The backend's id for a reading is `(run, seq)`,
//! with the run id the signals carry, so a retry is stored once. Like a signal,
//! a reading is dated when it is sent, because the clock has usually synced by
//! then.
//!
//! As with [`super::snapshots`], nothing here asks the pusher to sleep, and the
//! outcomes that keep a reading are the same: a `404` from a backend that does
//! not know the endpoint puts the next attempt off by [`REFUSED_SECS`], and so
//! does a `400` once the backend is in [`Doubt`].

use heapless::Deque;
use jura_protocol::stats::Wear;

use super::delivery::{Backoff, Doubt, REFUSED_SECS, Result};
use crate::clock::Uptime;

/// The longest body [`super::json::render_reading`] can produce.
pub const WORST_READING_BODY: usize = 146;

/// One reading of the service percentages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    /// Per-boot sequence number.
    pub seq: u32,
    /// When it was read.
    pub at: Uptime,
    /// Serial of the machine it is about.
    pub machine: u16,
    /// The machine's lifetime counter, as last read before it.
    pub total: u32,
    /// The percentages.
    pub wear: Wear,
}

/// The unsent readings, and when the next request may go.
#[derive(Debug)]
pub struct ReadingQueue<const N: usize> {
    items: Deque<Reading, N>,
    next_seq: u32,
    /// The last machine and percentages observed.
    last: Option<(u16, Wear)>,
    backoff: Backoff,
    doubt: Doubt,
    /// No request before this instant.
    not_before: Uptime,
}

impl<const N: usize> ReadingQueue<N> {
    /// A board that has read nothing yet.
    pub const fn new() -> Self {
        Self {
            items: Deque::new(),
            next_seq: 0,
            last: None,
            backoff: Backoff::new(),
            doubt: Doubt::new(),
            not_before: Uptime::ZERO,
        }
    }

    /// Takes a reading and returns whether it was queued. A full queue drops
    /// its oldest.
    pub fn observe(&mut self, at: Uptime, machine: u16, total: u32, wear: Wear) -> bool {
        let Wear {
            cleaning,
            filter_change,
            descaling,
        } = wear;
        // The backend refuses a reading without a value.
        let empty = cleaning.or(filter_change).or(descaling).is_none();
        if empty || self.last == Some((machine, wear)) {
            return false;
        }
        self.last = Some((machine, wear));
        if self.items.is_full() {
            self.items.pop_front();
        }
        let _ = self.items.push_back(Reading {
            seq: self.next_seq,
            at,
            machine,
            total,
            wear,
        });
        self.next_seq = self.next_seq.wrapping_add(1);
        true
    }

    /// Seconds until the next request may go, 0 for now, or `None` when there
    /// is nothing to send.
    pub fn wait_secs(&self, now: Uptime) -> Option<u32> {
        if self.items.is_empty() {
            return None;
        }
        let millis = self.not_before.as_millis().saturating_sub(now.as_millis());
        Some(u32::try_from(millis.div_ceil(1000)).unwrap_or(u32::MAX))
    }

    /// The oldest unsent reading, if it may go now.
    pub fn due(&self, now: Uptime) -> Option<Reading> {
        (self.wait_secs(now)? == 0)
            .then(|| self.items.front().copied())
            .flatten()
    }

    /// Records how the request for the reading `seq` ended.
    pub fn settle(&mut self, seq: u32, result: Result, now: Uptime, random: u32) {
        match result {
            Result::Ok => self.doubt.accepted(),
            Result::Dropped if self.doubt.refused() => {}
            Result::Dropped => return self.put_off(Result::Refused, now, random),
            _ => return self.put_off(result, now, random),
        }
        self.backoff.reset();
        // The queue may have dropped this reading while it was in flight.
        while self.items.front().is_some_and(|r| r.seq <= seq) {
            self.items.pop_front();
        }
    }

    /// Waits before trying again after a failure.
    pub fn put_off(&mut self, result: Result, now: Uptime, random: u32) {
        let secs = match result {
            Result::Refused => REFUSED_SECS,
            _ => self.backoff.fail(random),
        };
        self.not_before = Uptime::from_millis(now.as_millis() + u64::from(secs) * 1000);
    }
}

impl<const N: usize> Default for ReadingQueue<N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::push::json::render_reading;
    use std::string::String;
    use std::vec::Vec;

    const MACHINE: u16 = 4660;

    const fn wear(cleaning: u8, descaling: u8) -> Wear {
        Wear {
            cleaning: Some(cleaning),
            filter_change: None,
            descaling: Some(descaling),
        }
    }

    fn at(secs: u64) -> Uptime {
        Uptime::from_secs(secs)
    }

    /// Sends everything that is due, answering `result`; returns the numbers sent.
    fn drain<const N: usize>(queue: &mut ReadingQueue<N>, now: Uptime, result: Result) -> Vec<u32> {
        let mut sent = Vec::new();
        while let Some(reading) = queue.due(now) {
            sent.push(reading.seq);
            queue.settle(reading.seq, result, now, 0);
        }
        sent
    }

    #[test]
    fn the_first_reading_and_every_change_are_queued() {
        let mut queue = ReadingQueue::<4>::new();
        assert_eq!(queue.wait_secs(at(0)), None);
        assert!(queue.observe(at(100), MACHINE, 1000, wear(0, 0)));
        assert!(!queue.observe(at(1300), MACHINE, 1005, wear(0, 0)));
        assert!(queue.observe(at(2500), MACHINE, 1019, wear(10, 0)));
        assert!(
            queue.observe(at(3700), 5, 1019, wear(10, 0)),
            "another machine"
        );
        assert_eq!(
            queue.due(at(3700)),
            Some(Reading {
                seq: 0,
                at: at(100),
                machine: MACHINE,
                total: 1000,
                wear: wear(0, 0),
            })
        );
        assert_eq!(drain(&mut queue, at(3700), Result::Ok), [0, 1, 2]);
        assert_eq!(queue.wait_secs(at(3700)), None);
    }

    #[test]
    fn a_reading_already_sent_is_not_queued_again() {
        let mut queue = ReadingQueue::<4>::new();
        queue.observe(at(0), MACHINE, 1000, wear(10, 10));
        assert_eq!(drain(&mut queue, at(1), Result::Ok), [0]);
        assert!(!queue.observe(at(2), MACHINE, 1003, wear(10, 10)));
    }

    #[test]
    fn a_machine_without_any_interval_sends_nothing() {
        let mut queue = ReadingQueue::<4>::new();
        let none = Wear {
            cleaning: None,
            filter_change: None,
            descaling: None,
        };
        assert!(!queue.observe(at(0), MACHINE, 1000, none));
    }

    #[test]
    fn a_full_queue_drops_its_oldest_even_in_flight() {
        let mut queue = ReadingQueue::<2>::new();
        queue.observe(at(0), MACHINE, 1000, wear(0, 0));
        let in_flight = queue.due(at(0)).unwrap();
        queue.observe(at(1), MACHINE, 1010, wear(10, 0));
        queue.observe(at(2), MACHINE, 1020, wear(20, 0));
        queue.settle(in_flight.seq, Result::Ok, at(3), 0);
        assert_eq!(drain(&mut queue, at(3), Result::Ok), [1, 2]);
    }

    #[test]
    fn a_failure_keeps_the_reading_and_puts_it_off() {
        let mut queue = ReadingQueue::<4>::new();
        queue.observe(at(0), MACHINE, 1000, wear(10, 10));
        for (status, least) in [(503, 2), (404, REFUSED_SECS), (401, REFUSED_SECS)] {
            queue.settle(0, Result::of_status(status), at(0), 0);
            assert!(queue.wait_secs(at(0)).unwrap() >= least, "{status}");
            assert_eq!(queue.due(at(1)), None);
        }
        assert_eq!(drain(&mut queue, at(REFUSED_SECS.into()), Result::Ok), [0]);
    }

    #[test]
    fn a_400_drops_only_that_reading() {
        let mut queue = ReadingQueue::<4>::new();
        queue.observe(at(0), MACHINE, 1000, wear(10, 10));
        queue.observe(at(1), MACHINE, 1010, wear(20, 10));
        queue.settle(0, Result::of_status(400), at(2), 0);
        assert_eq!(drain(&mut queue, at(2), Result::Ok), [1]);
    }

    #[test]
    fn a_backend_that_refuses_every_reading_does_not_empty_the_queue() {
        let mut queue = ReadingQueue::<8>::new();
        for i in 0..5 {
            queue.observe(at(0), MACHINE, 1000, wear(i, 0));
        }
        assert_eq!(drain(&mut queue, at(0), Result::Dropped), [0, 1, 2, 3]);
        assert_eq!(queue.wait_secs(at(0)), Some(REFUSED_SECS));
        assert_eq!(
            drain(&mut queue, at(REFUSED_SECS.into()), Result::Ok),
            [3, 4]
        );
    }

    fn render(reading: &Reading, run: u32, at: Option<i64>) -> String {
        let mut buf = [0u8; 256];
        let len = render_reading(&mut buf, run, reading, at).unwrap();
        String::from_utf8(buf[..len].to_vec()).unwrap()
    }

    #[test]
    fn the_readme_example_renders_byte_for_byte() {
        let readme = include_str!("../../../backend/README.md");
        let start = readme.find("{\"machine\":4660,\"run\"").unwrap();
        let end = start + readme[start..].find("```").unwrap();
        let example: String = readme[start..end].split_whitespace().collect();
        let reading = Reading {
            seq: 3,
            at: at(0),
            machine: MACHINE,
            total: 10_234,
            wear: wear(10, 20),
        };
        assert_eq!(
            render(&reading, 3_735_928_559, Some(1_796_551_225)),
            example
        );
    }

    #[test]
    fn what_is_unknown_is_left_out() {
        let reading = Reading {
            seq: 0,
            at: at(0),
            machine: 1,
            total: 2,
            wear: Wear {
                cleaning: None,
                filter_change: Some(7),
                descaling: None,
            },
        };
        assert_eq!(
            render(&reading, 9, None),
            r#"{"machine":1,"run":9,"seq":0,"total":2,"wear":{"filter_change":7}}"#
        );
    }

    #[test]
    fn the_worst_case_body_has_the_declared_length() {
        let reading = Reading {
            seq: u32::MAX,
            at: at(0),
            machine: u16::MAX,
            total: u32::MAX,
            wear: Wear {
                cleaning: Some(254),
                filter_change: Some(254),
                descaling: Some(254),
            },
        };
        let body = render(&reading, u32::MAX, Some(u32::MAX.into()));
        assert_eq!(body.len(), WORST_READING_BODY);
    }
}
