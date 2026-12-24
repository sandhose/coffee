//! [`Session::run`], the session loop, and the heartbeat that keeps the link up.

use core::cell::Cell;

use coffee_core::care::Programme;
use defmt::{info, warn};
use embassy_time::{Duration, Instant, Timer};
use jura_protocol as jura;
use trouble_host::prelude::*;

use super::refresh::Query;
use super::{Session, is_fatal};
use crate::metrics::Trigger;
use crate::{metrics, wdt};

/// The dongle drops an unattended connection ~20 s after it was established
/// and wants a heartbeat at least every ~10 s; stay well inside that.
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(6);
/// How long after a heartbeat write that failed non-fatally before trying
/// again.
///
/// Without it the retry would be immediate — the write leaves
/// `last_heartbeat` untouched precisely so the dongle still sees one every
/// [`HEARTBEAT_INTERVAL`], which also means the deadline stays in the past —
/// and the tick loop would spin on an error that comes back instantly (an
/// empty packet pool does). One second is short against the dongle's ~10 s
/// tolerance and long enough not to be a busy loop.
pub(super) const HEARTBEAT_RETRY_INTERVAL: Duration = Duration::from_secs(1);

impl<'a, 'd, C, P> Session<'a, 'd, C, P>
where
    C: Controller,
    P: PacketPool,
    C::Error: defmt::Format,
{
    // -----------------------------------------------------------
    // 5. Session loop.
    //
    // The dongle tolerates a single central at a time, so the
    // connection is held for as long as it survives: the alert
    // bitfield is then a few seconds fresh instead of up to a
    // minute stale. This is the only task touching the GATT
    // client, so the cadences below interleave sequentially and
    // cannot race — a status read falling due during the ~10 s
    // statistics handshake just waits for it.
    //
    // Scheduling, in one place:
    //
    // - status every STATUS_INTERVAL — BREW_STATUS_INTERVAL while
    //   the payload says a brew is running — and a heartbeat
    //   every HEARTBEAT_INTERVAL, both unconditional;
    // - the lifetime counters right away, then every
    //   BACKGROUND_STATS_INTERVAL — but the status read diffs the
    //   alert mask and pulls that deadline in to
    //   EVENT_REFRESH_DELAY whenever a brew-completion bit rises
    //   (5a), which is what actually keeps `jura_brews_total`
    //   fresh;
    // - the maintenance counters once at session start, then only
    //   on a care event or every MAINTENANCE_FALLBACK_EVERY
    //   background lifetime refresh. They move a handful of times
    //   a week, so a cadence of their own would be pure link
    //   traffic;
    // - the service-interval percentages once after each
    //   maintenance refresh that published. The machine may refuse
    //   them while a care programme runs, so their outcome reaches
    //   neither the round counters, the backoff nor the LED.
    //
    // A refresh whose deadline is pulled in is never pushed out
    // by a later trigger (see `pull_in`), and only one runs per
    // wake — lifetime first when both are due (5c). One that
    // fails puts itself back on the schedule sooner than the
    // background cadence, on a backoff (see `Schedule::retry`).
    // -----------------------------------------------------------
    /// Runs until the link dies; `refreshes` counts the statistics refreshes
    /// that published, which the caller reads after the session is gone.
    ///
    /// Only ever returns `Err`: nothing inside ends the session on its own.
    pub async fn run(&mut self, refreshes: &Cell<u32>) -> Result<(), BleHostError<C::Error>> {
        loop {
            // Sleep until the nearest deadline. They all start out in
            // the past, so the first iteration reads status and
            // statistics right away; a handshake that overruns a
            // deadline leaves it in the past too, and `Timer::at` then
            // returns at once rather than drifting.
            let mut wake = self
                .sched
                .next_status
                .min(self.sched.next_lifetime)
                .min(self.heartbeat_due_at());
            for at in [self.sched.next_care, self.sched.next_wear]
                .into_iter()
                .flatten()
            {
                wake = wake.min(at);
            }
            Timer::at(wake).await;
            wdt::stamp_ble();

            // 5a, on its own cadence — rescheduled before the read, so a read
            // that fails cannot come straight back.
            self.status_if_due().await?;

            // -------------------------------------------------------
            // 5b. Heartbeat, tracked across the whole session: only a
            // heartbeat write resets the timer, so the dongle keeps
            // seeing one every HEARTBEAT_INTERVAL no matter what else
            // the session was busy with.
            // -------------------------------------------------------
            self.heartbeat_if_due().await?;

            // -------------------------------------------------------
            // 5c. Statistics refresh: at most one query per wake, and
            // lifetime wins when both fall due.
            //
            // The two queries must never be sent back to back: the
            // command characteristic keeps reporting the previous
            // command's completion marker (see 5e), so a read hands
            // back the other query's answer (the maintenance blob
            // parsed as lifetime product counters gives 1.6 M
            // ristretti). STATS_STAGGER keeps them apart.
            //
            // Rescheduling happens here, before the handshake, so no
            // refresh can retry itself in a tight loop: a failed one
            // comes back only because 5e/5f pull its deadline in
            // explicitly, on a backoff (see `Schedule::retry`).
            // -------------------------------------------------------
            let now = Instant::now();
            let lifetime = now >= self.sched.next_lifetime;
            let care_due = self.sched.next_care.is_some_and(|at| now >= at);
            if !lifetime && !care_due {
                if self.sched.next_wear.is_some_and(|at| now >= at) {
                    self.sched.take_wear(now);
                    // The maintenance refresh after the programme brings the
                    // next read.
                    if !matches!(crate::care::snapshot(), Programme::Running { .. }) {
                        self.refresh(Query::Wear, Trigger::Interval).await?;
                    }
                }
                continue;
            }

            let trigger = self.sched.take(lifetime, now);
            metrics::record_refresh(trigger);

            let query = if lifetime {
                Query::Lifetime
            } else {
                Query::Maintenance
            };
            // The refresh's verdict also drives the LED: a session
            // that stays up but stops producing usable counters is
            // `Degraded`, not `Connected` (and not, on its own,
            // enough to clear a `MachineAlert`).
            if self.refresh(query, trigger).await? {
                refreshes.set(refreshes.get() + 1);
                metrics::record_round(true);
                // This query is healthy again: the next failure starts
                // over at STATS_RETRY_INITIAL rather than at whatever the
                // backoff had climbed to.
                if lifetime {
                    self.sched.lifetime_failures = 0;
                } else {
                    self.sched.care_failures = 0;
                    self.sched.wear_after_care();
                }
                self.refresh_failed = false;
            } else {
                metrics::record_round(false);
                let delay = self.sched.retry(lifetime);
                warn!("[{}] retrying in {=u64} s", query.tag(), delay.as_secs());
                self.refresh_failed = true;
            }
            self.publish_status();
        }
    }

    /// When the next heartbeat write is allowed to happen.
    fn heartbeat_due_at(&self) -> Instant {
        let due = self.last_heartbeat + HEARTBEAT_INTERVAL;
        match self.heartbeat_retry {
            Some(at) => due.max(at),
            None => due,
        }
    }

    /// Writes a heartbeat if one is due (5b), the only thing that keeps the
    /// dongle from dropping the connection.
    ///
    /// Checked from the main tick and from both inner polling loops, so that a
    /// ~10 s statistics handshake cannot starve it.
    pub(super) async fn heartbeat_if_due(&mut self) -> Result<(), BleHostError<C::Error>> {
        if Instant::now() < self.heartbeat_due_at() {
            return Ok(());
        }
        let written = self
            .client
            .write_characteristic(&self.p_mode, &jura::heartbeat(self.key))
            .await;
        match written {
            Ok(()) => {
                self.last_heartbeat = Instant::now();
                self.heartbeat_retry = None;
                info!("[ble] heartbeat sent");
                Ok(())
            }
            Err(e) if !is_fatal(&e) => {
                warn!(
                    "[ble] heartbeat write failed: {:?}, retrying in {=u64} s",
                    e,
                    HEARTBEAT_RETRY_INTERVAL.as_secs()
                );
                self.heartbeat_retry = Some(Instant::now() + HEARTBEAT_RETRY_INTERVAL);
                Ok(())
            }
            Err(e) => Err(e),
        }
    }
}
