//! The status poll: the alert bitfield and PROGRESS reads, and the refreshes
//! and LED status they drive.

use defmt::{debug, info, warn};
use embassy_time::{Duration, Instant};
use jura_protocol as jura;
use jura_protocol::progress::BrewProgress;
use trouble_host::prelude::*;

use super::schedule::pull_in;
use super::{PROGRESS_BUF_LEN, STATUS_BUF_LEN, Session, is_fatal};
use crate::metrics::{self, Trigger};
use crate::status;

/// How often the machine status (the alert bitfield) is re-read inside a
/// session while nothing is being dispensed.
///
/// This is also the sample rate the live brew screen is built on:
/// [`crate::brew::observe`] runs off every read, and a slower poll would show a
/// pour catching up in jumps rather than sliding. 1 Hz is what the Jutta-Proto
/// reference implementation's heartbeat thread polls at, and ~12 min against
/// this dongle at 1 Hz produced no dropped or malformed read.
pub(super) const STATUS_INTERVAL: Duration = Duration::from_secs(1);
/// The same read, while the PROGRESS payload says a brew is running.
///
/// A pour is the only part of a session where the resolution of the sampling
/// matters: byte 5 counts dispensed volume in 5 ml quanta and the terminal
/// payload clears the recipe bytes in the same read that ends the brew, so at
/// 1 Hz the last quantum of a step can be live for less than one poll period
/// and never be seen (a 2 Espressi recorded 10 ml a cup against a 15 ml recipe
/// that way). Twice the rate halves that window and updates the brew screen
/// twice as often.
///
/// No more than 2 Hz: only 1 Hz has been validated against this dongle, the
/// BlueFrog is an old BLE module whose connection establishment already fails
/// transiently at a 15 ms interval (see `crate::ble::app`'s
/// `RequestedConnParams`, 30-50 ms), each poll is two GATT round trips (STATUS
/// then PROGRESS), and this radio is shared with Wi-Fi under coex. The missed
/// quantum itself is covered by [`coffee_core::brew::Tracker`] trusting the
/// recipe target at a completed step.
pub(super) const BREW_STATUS_INTERVAL: Duration = Duration::from_millis(500);
/// How long after a brew/care alert edge the matching refresh is run. The
/// machine shows "enjoy your product" (and the ready screen returns) a moment
/// before it commits the counter, so querying immediately would read the
/// pre-brew value — and then keep it until the next background refresh.
pub(super) const EVENT_REFRESH_DELAY: Duration = Duration::from_secs(10);
/// How long after connecting before status reads are trusted enough to
/// publish: the dongle serves a stale alert snapshot for the first seconds of
/// a session (truth observed at t+7 s on the EF562M, see docs/archive/RESEARCH.md).
const STATUS_TRUST_AFTER: Duration = Duration::from_secs(10);

/// Logs what PROGRESS says while the session opens, to compare the reads inside
/// [`STATUS_TRUST_AFTER`] with the first one after it.
#[derive(Default)]
pub(super) struct OpeningLog {
    /// Phase, product, percent and [`BrewProgress::active`] as last logged.
    last: Option<(u8, u8, u8, bool)>,
    closed: bool,
}

impl OpeningLog {
    /// A sample from inside the window, logged when it differs from the last.
    fn settling(&mut self, start: Instant, progress: Option<BrewProgress>) {
        let Some(p) = progress else { return };
        let seen = (p.raw_phase, p.product, p.percent, p.active());
        if self.last != Some(seen) {
            self.log("settling", start, p);
            self.last = Some(seen);
        }
    }

    /// The first sample after the window, logged once.
    fn trusted(&mut self, start: Instant, progress: Option<BrewProgress>) {
        let Some(p) = progress else { return };
        if !self.closed {
            self.log("trusted", start, p);
            self.closed = true;
        }
    }

    fn log(&self, window: &str, start: Instant, p: BrewProgress) {
        let ms = start.elapsed().as_millis();
        info!(
            "[progress] {=str} t+{=u64} ms: phase 0x{=u8:02x}, product 0x{=u8:02x}, {=u8} %, active {=bool}",
            window,
            ms,
            p.raw_phase,
            p.product,
            p.percent,
            p.active()
        );
        if self.last.is_none() && !self.closed && p.active() {
            info!("[progress] brew already in progress at the session's first sample");
        }
    }
}

impl<'a, 'd, C, P> Session<'a, 'd, C, P>
where
    C: Controller,
    P: PacketPool,
    C::Error: defmt::Format,
{
    /// Reads status if its deadline has passed. Checked from the main tick and
    /// from the stats handshake's polling loop, for the same reason
    /// `heartbeat_if_due` is: a ~10 s handshake must not starve the status poll
    /// a live brew screen is built on — a second coffee started right behind a
    /// first would otherwise go unseen until the handshake ends. (Those inner
    /// loops iterate every [`STATS_POLL_INTERVAL`], which is
    /// [`BREW_STATUS_INTERVAL`], so a brew that starts during a handshake is
    /// sampled at the fast cadence too.)
    ///
    /// [`STATS_POLL_INTERVAL`]: super::refresh::STATS_POLL_INTERVAL
    pub(super) async fn status_if_due(&mut self) -> Result<(), BleHostError<C::Error>> {
        if Instant::now() < self.sched.next_status {
            return Ok(());
        }
        self.sched.next_status = Instant::now() + self.status_interval;
        self.read_status().await
    }

    /// Republishes the session's LED status from its two inputs.
    pub(super) fn publish_status(&self) {
        status::set(status::session_status(
            self.blocking_alert,
            self.refresh_failed,
        ));
    }

    // -------------------------------------------------------
    // 5a. Machine status: a plain encoded read, no handshake.
    // Byte 0 echoes the key, bytes 1.. are the alert bitfield.
    // -------------------------------------------------------
    async fn read_status(&mut self) -> Result<(), BleHostError<C::Error>> {
        let mut status_buf = [0u8; STATUS_BUF_LEN];
        let read = self
            .client
            .read_characteristic(&self.status, &mut status_buf)
            .await;
        let n = match read {
            Ok(n) => n,
            // Same rule as a garbage decode below: the session carries on
            // without touching the published alerts.
            Err(e) if !is_fatal(&e) => {
                warn!("[status] read failed: {:?}, not publishing alerts", e);
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        debug!("[status] {} bytes raw: {=[u8]:02x}", n, &status_buf[..n]);
        if n == 0 {
            warn!("[status] empty read, not publishing alerts");
            return Ok(());
        }
        if let Err(e) = jura::decode_read(&mut status_buf[..n], self.key) {
            // Garbage here must not cost us the counters: the session carries
            // on without touching the published alerts.
            warn!("[status] {:?}, not publishing alerts", e);
            return Ok(());
        }

        debug!("[status] decoded: {=[u8]:02x}", &status_buf[..n]);
        let mask = jura::status::alert_mask(&status_buf[..n]);
        // Log the alert list only when it actually moved: at one read every
        // few seconds, logging it every time would bury everything else.
        if self.last_alerts != Some(mask) {
            info!("[status] alerts changed, mask 0x{=u64:012x}", mask);
            for bit in jura::status::alert_bits(&status_buf[..n]) {
                match jura::status::alert_ef562(bit) {
                    Some((name, kind)) => {
                        info!("[status] alert {=u8}: {} ({})", bit, name, kind.as_str())
                    }
                    None => info!("[status] alert {=u8}: unknown", bit),
                }
            }
            self.last_alerts = Some(mask);
        }
        // The dongle serves a stale snapshot right after a connection is
        // established (observed on the EF562M: all-zeros at t+0 s with three
        // alerts physically active, truth at t+7 s — see docs/archive/RESEARCH.md).
        // Publishing it would clear real alerts for a scrape, so early reads
        // are logged but the previous session's values stay published.
        if self.session_start.elapsed() < STATUS_TRUST_AFTER {
            debug!("[status] dongle snapshot still settling, not publishing");
            let progress = self.read_progress().await?;
            self.opening_log.settling(self.session_start, progress);
            if let Some(progress) = &progress {
                crate::brew::observe_settling(progress);
            }
            self.pace_status(progress.as_ref());
            return Ok(());
        }

        metrics::publish_alerts(mask);
        crate::push::observe_alerts(mask);
        // Every status poll also reads PROGRESS when this dongle serves it
        // (see `STATUS_INTERVAL` on the rate). A dongle that doesn't serve
        // it, or a poll whose read/decode fails, falls back to the status
        // bits alone (`progress` stays `None` for that sample).
        let progress = self.read_progress().await?;
        self.opening_log.trusted(self.session_start, progress);
        crate::brew::observe(mask, progress.as_ref());
        crate::care::observe(mask, progress.as_ref());

        self.pace_status(progress.as_ref());

        // Event-triggered refreshes: the machine announces the end of a
        // dispense and its care routines in this bitfield, so the counters can
        // be re-read within seconds of moving instead of on the background
        // cadence.
        //
        // Edges are computed against the last trusted mask, never against
        // the opening snapshot the dongle serves stale: at t+7 s the real
        // alerts appear all at once, and half of them would look like brew
        // events. The first trusted read therefore only sets the baseline —
        // no refresh is lost, the session opens with one anyway.
        let rising = self.last_trusted.map_or(0, |prev| mask & !prev);
        self.last_trusted = Some(mask);

        if rising & jura::status::BREW_EVENT_BITS != 0 {
            info!(
                "[status] brew event (rising 0x{=u64:012x}), lifetime refresh in {=u64} s",
                rising & jura::status::BREW_EVENT_BITS,
                EVENT_REFRESH_DELAY.as_secs()
            );
            let at = Instant::now() + EVENT_REFRESH_DELAY;
            if at < self.sched.next_lifetime {
                self.sched.next_lifetime = at;
                self.sched.lifetime_trigger = Trigger::Event;
            }
        }
        if rising & jura::status::CARE_EVENT_BITS != 0 {
            info!(
                "[status] care event (rising 0x{=u64:012x}), maintenance refresh in {=u64} s",
                rising & jura::status::CARE_EVENT_BITS,
                EVENT_REFRESH_DELAY.as_secs()
            );
            self.refresh_care_soon();
        }
        // A programme the tracker watched end is an earlier cue than any of
        // those bits: the service alerts go quiet inside a programme and only
        // move once it is over, and on 2026-08-21 `cleaning_alert` rose three
        // seconds after the end phase.
        if crate::care::take_finished() {
            info!(
                "[care] programme finished, maintenance refresh in {=u64} s",
                EVENT_REFRESH_DELAY.as_secs()
            );
            self.refresh_care_soon();
        }

        // Same trust gate as the metrics: the stale opening snapshot must not
        // flash the LED orange (nor clear a real alert). Only
        // `block`-typed alerts escalate — `info` and `state` bits are advisory
        // or transient (see `jura::status::mask_has_blocking`).
        self.blocking_alert = jura::status::mask_has_blocking(mask);
        self.publish_status();
        Ok(())
    }

    /// Sets the adaptive cadence (see [`BREW_STATUS_INTERVAL`]) and the next
    /// poll's deadline.
    ///
    /// Decided by the payload rather than by the tracker's published state,
    /// because the tracker also reports `Active` for a brew it started from the
    /// alert bits alone, whose start is confirmed by counting polls
    /// (`coffee_core::brew::START_CONFIRM_POLLS` — a two-poll hold that means
    /// ~2 s only because the polls are seconds apart), and for `crate::demo`'s
    /// scripted brew, which has its own 1 Hz feeder. Neither wants its clock
    /// rescaled; only the mode that gains resolution from a faster poll asks for
    /// one.
    ///
    /// Dated from after the two reads rather than from the deadline they were
    /// due at, so a fast cadence can never compound their latency into a poll
    /// that is always overdue: what this promises is that much quiet between
    /// polls, not that many polls a second.
    fn pace_status(&mut self, progress: Option<&BrewProgress>) {
        self.status_interval = if progress.is_some_and(BrewProgress::active) {
            BREW_STATUS_INTERVAL
        } else {
            STATUS_INTERVAL
        };
        self.sched.next_status = Instant::now() + self.status_interval;
    }

    /// Brings the maintenance refresh forward to [`EVENT_REFRESH_DELAY`] from
    /// now, and blames the event trigger for it. Coalescing is [`pull_in`]'s.
    fn refresh_care_soon(&mut self) {
        let at = Instant::now() + EVENT_REFRESH_DELAY;
        if self.sched.next_care.is_none_or(|current| at < current) {
            self.sched.care_trigger = Trigger::Event;
        }
        pull_in(&mut self.sched.next_care, at);
    }

    /// Reads and decodes PROGRESS, when this dongle serves it (5a's
    /// companion read). Same shape as [`Self::read_status`]'s plain encoded
    /// read: a non-fatal read failure or a key mismatch degrades to `None`
    /// for this poll rather than ending the session, and is only warned once
    /// per session (`progress_warned`) so a dongle stuck in that state does
    /// not spam a log line every second.
    async fn read_progress(&mut self) -> Result<Option<BrewProgress>, BleHostError<C::Error>> {
        let Some(characteristic) = &self.progress else {
            return Ok(None);
        };

        let mut buf = [0u8; PROGRESS_BUF_LEN];
        let read = self
            .client
            .read_characteristic(characteristic, &mut buf)
            .await;
        let n = match read {
            Ok(n) => n,
            Err(e) if !is_fatal(&e) => {
                if !self.progress_warned {
                    warn!(
                        "[progress] read failed: {:?}, brew tracking falls back to status bits",
                        e
                    );
                    self.progress_warned = true;
                }
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        if n == 0 {
            return Ok(None);
        }

        if let Err(e) = jura::decode_read(&mut buf[..n], self.key) {
            if !self.progress_warned {
                warn!(
                    "[progress] {:?}, brew tracking falls back to status bits",
                    e
                );
                self.progress_warned = true;
            }
            return Ok(None);
        }

        let parsed = BrewProgress::parse(&buf[..n]);

        // Change-only capture log: byte 1's phase enum is only partially
        // mapped (see `jura_protocol::progress::Phase`), so this is how
        // future values get captured for it. Idle payloads must not log —
        // only when the decoded bytes moved and the payload is active or
        // was active a moment ago (a brew going idle still gets its final
        // frame logged).
        let active = parsed.is_some_and(|p| p.active());
        if buf[..n] != self.last_progress[..self.last_progress_len]
            && (active || self.last_progress_active)
        {
            info!("[progress] {=[u8]:02x}", &buf[..n]);
        }
        self.last_progress[..n].copy_from_slice(&buf[..n]);
        self.last_progress_len = n;
        self.last_progress_active = active;

        Ok(parsed)
    }
}
