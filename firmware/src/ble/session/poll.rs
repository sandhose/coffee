//! The status poll: the alert bitfield and PROGRESS reads, and the refreshes
//! and LED status they drive.

use coffee_core::session::EVENT_REFRESH_DELAY_MS;
use defmt::{debug, info, trace, warn};
use jura_protocol as jura;
use jura_protocol::progress::BrewProgress;
use trouble_host::prelude::*;

use super::{PROGRESS_BUF_LEN, STATUS_BUF_LEN, Session, is_fatal};
use crate::clock::now_uptime;
use crate::observe;
use crate::status::session_status;

/// Logs what PROGRESS says while the session opens, to compare the reads inside
/// [`STATUS_TRUST_AFTER_MS`] with the first one after it.
///
/// [`STATUS_TRUST_AFTER_MS`]: coffee_core::session::STATUS_TRUST_AFTER_MS
#[derive(Default)]
pub(super) struct OpeningLog {
    /// Phase, product, percent and [`BrewProgress::active`] as last logged.
    last: Option<(u8, u8, u8, bool)>,
    closed: bool,
}

impl OpeningLog {
    /// A sample from inside the window, logged when it differs from the last.
    fn settling(&mut self, age_ms: u64, progress: Option<BrewProgress>) {
        let Some(p) = progress else { return };
        let seen = (p.raw_phase, p.product, p.percent, p.active());
        if self.last != Some(seen) {
            self.log("settling", age_ms, p);
            self.last = Some(seen);
        }
    }

    /// The first sample after the window, logged once.
    fn trusted(&mut self, age_ms: u64, progress: Option<BrewProgress>) {
        let Some(p) = progress else { return };
        if !self.closed {
            self.log("trusted", age_ms, p);
            self.closed = true;
        }
    }

    fn log(&self, window: &str, age_ms: u64, p: BrewProgress) {
        info!(
            "[progress] {=str} t+{=u64} ms: phase 0x{=u8:02x}, product 0x{=u8:02x}, {=u8} %, active {=bool}",
            window,
            age_ms,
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
    /// [`BREW_STATUS_INTERVAL_MS`], so a brew that starts during a handshake is
    /// sampled at the fast cadence too.)
    ///
    /// [`STATS_POLL_INTERVAL`]: super::refresh::STATS_POLL_INTERVAL
    /// [`BREW_STATUS_INTERVAL_MS`]: coffee_core::session::BREW_STATUS_INTERVAL_MS
    pub(super) async fn status_if_due(&mut self) -> Result<(), BleHostError<C::Error>> {
        if !self.sched.take_status(now_uptime()) {
            return Ok(());
        }
        self.read_status().await
    }

    /// Republishes the session's LED status from its two inputs.
    pub(super) fn publish_status(&self) {
        observe::status(session_status(self.blocking_alert, self.refresh_failed));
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
        trace!("[status] {} bytes raw: {=[u8]:02x}", n, &status_buf[..n]);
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

        trace!("[status] decoded: {=[u8]:02x}", &status_buf[..n]);
        let mask = jura::status::alert_mask(&status_buf[..n]);
        // Only when the alerts moved, and only the new ones by name: at one
        // read a second, anything more would bury everything else.
        if self.last_alerts != Some(mask) {
            info!("[status] alerts changed, mask 0x{=u64:012x}", mask);
            let raised = mask & !self.last_alerts.unwrap_or(0);
            for bit in jura::status::alert_bits(&status_buf[..n]) {
                if raised & (1 << bit) == 0 {
                    continue;
                }
                match jura::status::alert_ef562(bit) {
                    Some((name, kind)) => {
                        info!("[status] alert {=u8}: {} ({})", bit, name, kind.as_str())
                    }
                    None => info!("[status] alert {=u8}: unknown", bit),
                }
            }
            self.last_alerts = Some(mask);
        }
        // Publishing the stale opening snapshot would clear real alerts for a
        // scrape, so early reads are logged but the previous session's values
        // stay published.
        let Some(trusted) = self.watch.observe(mask, now_uptime()) else {
            trace!("[status] dongle snapshot still settling, not publishing");
            let progress = self.read_progress().await?;
            self.opening_log
                .settling(self.watch.age_ms(now_uptime()), progress);
            if let Some(progress) = &progress {
                observe::settling(progress);
            }
            self.pace_status(progress.as_ref());
            return Ok(());
        };

        observe::alerts(mask);
        // Every status poll also reads PROGRESS when this dongle serves it
        // (see `STATUS_INTERVAL_MS` on the rate). A dongle that doesn't serve
        // it, or a poll whose read/decode fails, falls back to the status
        // bits alone (`progress` stays `None` for that sample).
        let progress = self.read_progress().await?;
        self.opening_log
            .trusted(self.watch.age_ms(now_uptime()), progress);
        observe::sample(mask, progress.as_ref());

        self.pace_status(progress.as_ref());

        // Event-triggered refreshes: the machine announces the end of a
        // dispense and its care routines in this bitfield, so the counters can
        // be re-read within seconds of moving instead of on the background
        // cadence.
        if trusted.brew() != 0 {
            info!(
                "[status] brew event (rising 0x{=u64:012x}), lifetime refresh in {=u64} s",
                trusted.brew(),
                EVENT_REFRESH_DELAY_MS / 1000
            );
            self.sched.brew_event(now_uptime());
        }
        if trusted.care() != 0 {
            info!(
                "[status] care event (rising 0x{=u64:012x}), maintenance refresh in {=u64} s",
                trusted.care(),
                EVENT_REFRESH_DELAY_MS / 1000
            );
            self.sched.care_event(now_uptime());
        }
        // A programme the tracker watched end is an earlier cue than any of
        // those bits: the service alerts go quiet inside a programme and only
        // move once it is over, and on 2026-08-21 `cleaning_alert` rose three
        // seconds after the end phase.
        if crate::care::take_finished() {
            info!(
                "[care] programme finished, maintenance refresh in {=u64} s",
                EVENT_REFRESH_DELAY_MS / 1000
            );
            self.sched.care_event(now_uptime());
        }

        // Same trust gate as the metrics: the stale opening snapshot must not
        // flash the LED orange (nor clear a real alert). Only
        // `block`-typed alerts escalate — `info` and `state` bits are advisory
        // or transient (see `jura::status::mask_has_blocking`).
        self.blocking_alert = jura::status::mask_has_blocking(mask);
        self.publish_status();
        Ok(())
    }

    /// Sets the pace of the next polls from what this one saw. Call after its
    /// last read.
    fn pace_status(&mut self, progress: Option<&BrewProgress>) {
        let brewing = progress.is_some_and(BrewProgress::active);
        self.sched.pace_status(brewing, now_uptime());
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
        // frame logged). A brew moves its percentage about twice a second,
        // so only a new phase is worth the log ring's space.
        let active = parsed.is_some_and(|p| p.active());
        if buf[..n] != self.last_progress[..self.last_progress_len]
            && (active || self.last_progress_active)
        {
            let last = BrewProgress::parse(&self.last_progress[..self.last_progress_len]);
            if last.map(|p| p.raw_phase) != parsed.map(|p| p.raw_phase) {
                info!("[progress] {=[u8]:02x}", &buf[..n]);
            } else {
                debug!("[progress] {=[u8]:02x}", &buf[..n]);
            }
        }
        self.last_progress[..n].copy_from_slice(&buf[..n]);
        self.last_progress_len = n;
        self.last_progress_active = active;

        Ok(parsed)
    }
}
