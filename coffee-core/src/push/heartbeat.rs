//! When an otherwise silent pusher tells the backend that the board is alive.
//!
//! The backend dates its last contact with the board from accepted batches
//! that name a machine and from heartbeats, and records an outage after 25
//! silent minutes. A heartbeat also names the run and its firmware, so the
//! first one of a boot does not wait for silence.
//!
//! A heartbeat that fails puts off the next heartbeat only. The pusher stays
//! idle meanwhile, so a brew goes out as soon as it is recorded.

use core::fmt::{self, Write};

use super::delivery::{Backoff, REFUSED_SECS, Result, State};
use crate::clock::Uptime;

/// Longest silence before a heartbeat.
pub const PERIOD_SECS: u32 = 600;

/// Build id characters sent; the request head has a fixed size
/// ([`super::arena::HEAD_LEN`]).
pub const FW_MAX: usize = 40;

/// Decides when a heartbeat is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Heartbeat {
    /// The machine of the last answered heartbeat and when the backend last
    /// heard of it.
    heard: Option<(u16, Uptime)>,
    backoff: Backoff,
    /// After a failure, when to try again and the state until then.
    retry: Option<(Uptime, State)>,
}

impl Heartbeat {
    /// A board that has not sent one.
    pub const fn new() -> Self {
        Self {
            heard: None,
            backoff: Backoff::new(),
            retry: None,
        }
    }

    /// Seconds until a heartbeat naming `machine` is due, 0 when it is.
    pub fn due_in(&self, machine: u16, now: Uptime) -> u32 {
        let due = match self.heard {
            Some((heard, at)) if heard == machine => {
                let silent = u32::try_from(now.saturating_secs_since(at)).unwrap_or(u32::MAX);
                PERIOD_SECS.saturating_sub(silent)
            }
            _ => 0,
        };
        let retry = self.retry.map_or(0, |(at, _)| {
            let millis = at.as_millis().saturating_sub(now.as_millis());
            u32::try_from(millis.div_ceil(1000)).unwrap_or(u32::MAX)
        });
        due.max(retry)
    }

    /// The state of a pusher with nothing else to do.
    pub fn state(&self) -> State {
        self.retry.map_or(State::Idle, |(_, state)| state)
    }

    /// The backend accepted a batch naming `machine`.
    pub fn batch_accepted(&mut self, machine: Option<u16>, now: Uptime) {
        self.recovered();
        if let Some((heard, at)) = &mut self.heard
            && machine == Some(*heard)
        {
            *at = now;
        }
    }

    /// The backend answered a heartbeat naming `machine`.
    pub fn answered(&mut self, machine: u16, now: Uptime) {
        self.heard = Some((machine, now));
        self.recovered();
    }

    /// A heartbeat failed with `result`. `random` is any 32 random bits.
    pub fn failed(&mut self, result: Result, now: Uptime, random: u32) {
        let (secs, state) = if result == Result::Refused {
            (REFUSED_SECS, State::Refused)
        } else {
            (self.backoff.fail(random), State::Backoff)
        };
        let at = Uptime::from_millis(now.as_millis() + u64::from(secs) * 1000);
        self.retry = Some((at, state));
    }

    fn recovered(&mut self) {
        self.backoff.reset();
        self.retry = None;
    }
}

/// What a heartbeat says about the board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts<'a> {
    /// The run id signals carry.
    pub run: u32,
    /// Boot id.
    pub boot: u16,
    /// Seconds since boot.
    pub up: u32,
    /// Free heap, in bytes.
    pub heap: u32,
    /// Lowest free heap since boot, in bytes.
    pub heap_min: u32,
    /// Main stack never used since boot, in bytes.
    pub stack_min: u32,
    /// Wi-Fi signal strength in dBm.
    pub rssi: Option<i32>,
    /// Build id.
    pub fw: &'a str,
}

impl Facts<'_> {
    /// Appends the facts to a query string that already has a parameter.
    pub(super) fn write_query(&self, out: &mut impl Write) -> fmt::Result {
        let Self {
            run,
            boot,
            up,
            heap,
            heap_min,
            stack_min,
            rssi,
            fw,
        } = self;
        write!(
            out,
            "&run={run}&boot={boot}&up={up}&heap={heap}&heap_min={heap_min}&stack_min={stack_min}"
        )?;
        if let Some(rssi) = rssi {
            write!(out, "&rssi={rssi}")?;
        }
        out.write_str("&fw=")?;
        // Any other byte could end the request line or split the query.
        fw.chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            .take(FW_MAX)
            .try_for_each(|c| out.write_char(c))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: u64) -> Uptime {
        Uptime::from_secs(secs)
    }

    #[test]
    fn the_first_of_a_boot_is_due_at_once_even_after_batches() {
        let mut beat = Heartbeat::new();
        assert_eq!(beat.due_in(100, at(5)), 0);
        beat.batch_accepted(Some(100), at(6));
        assert_eq!(beat.due_in(100, at(6)), 0);
        beat.answered(100, at(7));
        assert_eq!(beat.due_in(100, at(7)), PERIOD_SECS);
    }

    #[test]
    fn silence_makes_one_due_and_an_accepted_batch_puts_it_off() {
        let mut beat = Heartbeat::new();
        beat.answered(100, at(0));
        assert_eq!(beat.due_in(100, at(599)), 1);
        assert_eq!(beat.due_in(100, at(600)), 0);
        assert_eq!(beat.due_in(100, at(90_000)), 0);
        beat.batch_accepted(Some(100), at(500));
        assert_eq!(beat.due_in(100, at(600)), 500);
    }

    #[test]
    fn a_batch_that_does_not_name_the_machine_is_no_contact() {
        let mut beat = Heartbeat::new();
        beat.answered(100, at(0));
        beat.batch_accepted(None, at(500));
        beat.batch_accepted(Some(5), at(500));
        assert_eq!(beat.due_in(100, at(600)), 0);
    }

    #[test]
    fn a_swapped_machine_is_announced_at_once() {
        let mut beat = Heartbeat::new();
        beat.answered(100, at(0));
        assert_eq!(beat.due_in(5, at(1)), 0);
    }

    #[test]
    fn a_failure_puts_off_the_next_one_until_the_backend_answers() {
        let mut beat = Heartbeat::new();
        assert_eq!(beat.state(), State::Idle);
        let mut now = at(0);
        for full in [5, 10, 20, 40, 80, 160, 320, 600, 600] {
            beat.failed(Result::NetworkError, now, u32::MAX);
            let wait = beat.due_in(100, now);
            assert!(wait >= full / 2 && wait <= full, "{wait} vs {full}");
            assert_eq!(beat.state(), State::Backoff);
            now = at(now.as_secs() + u64::from(wait));
            assert_eq!(beat.due_in(100, now), 0);
        }
        beat.failed(Result::Refused, now, 0);
        assert_eq!(beat.due_in(100, now), REFUSED_SECS);
        assert_eq!(beat.state(), State::Refused);

        beat.batch_accepted(Some(100), now);
        assert_eq!(beat.due_in(100, now), 0);
        beat.answered(100, now);
        assert_eq!(beat.due_in(100, now), PERIOD_SECS);
        assert_eq!(beat.state(), State::Idle);
    }

    #[test]
    fn the_query_leaves_out_what_is_unknown_or_unsafe() {
        let mut out = std::string::String::new();
        let facts = Facts {
            run: 7,
            boot: 17,
            up: 60,
            heap: 27_648,
            heap_min: 13_312,
            stack_min: 24_576,
            rssi: None,
            fw: "v1 &x\r\n-dirty",
        };
        facts.write_query(&mut out).unwrap();
        assert_eq!(
            out,
            "&run=7&boot=17&up=60&heap=27648&heap_min=13312&stack_min=24576&fw=v1x-dirty"
        );
    }
}
