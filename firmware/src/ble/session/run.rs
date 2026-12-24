//! [`Session::run`], the session loop, and the heartbeat that keeps the link up.

use core::cell::Cell;

use coffee_core::care::Programme;
use coffee_core::session::{Due, HEARTBEAT_RETRY_MS};
use defmt::{debug, warn};
use embassy_time::{Instant, Timer};
use jura_protocol as jura;
use trouble_host::prelude::*;

use super::refresh::Query;
use super::{Session, is_fatal};
use crate::clock::now_uptime;
use crate::machine::Trigger;
use crate::{machine, wdt};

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
    // When each read is due is `coffee_core::session::Schedule`'s to
    // say. Only one statistics query runs per wake (5c), and the
    // outcome of the wear read reaches neither the round counters,
    // the backoff nor the LED.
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
            let wake = self.sched.wake_at().min(self.heartbeat.due_at());
            Timer::at(Instant::from_millis(wake.as_millis())).await;
            wdt::stamp_ble();

            // 5a, on its own cadence — rescheduled before the read, so a read
            // that fails cannot come straight back.
            self.status_if_due().await?;

            // -------------------------------------------------------
            // 5b. Heartbeat, tracked across the whole session: only a
            // heartbeat write resets the timer, so the dongle keeps
            // seeing one every HEARTBEAT_INTERVAL_MS no matter what else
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
            // ristretti). The schedule keeps them STATS_STAGGER_MS apart.
            //
            // Rescheduling happens here, before the handshake, so no
            // refresh can retry itself in a tight loop: a failed one
            // comes back only because 5e/5f pull its deadline in
            // explicitly, on a backoff (see `Schedule::failed`).
            // -------------------------------------------------------
            let (counters, trigger) = match self.sched.take_due(now_uptime()) {
                None => continue,
                Some(Due::Wear) => {
                    // The maintenance refresh after the programme brings the
                    // next read.
                    if !matches!(crate::care::snapshot(), Programme::Running { .. }) {
                        self.refresh(Query::Wear, Trigger::Interval).await?;
                    }
                    continue;
                }
                Some(Due::Counters(counters, trigger)) => (counters, trigger),
            };
            machine::record_refresh(trigger);

            let query = Query::from(counters);
            // The refresh's verdict also drives the LED: a session
            // that stays up but stops producing usable counters is
            // `Degraded`, not `Connected` (and not, on its own,
            // enough to clear a `MachineAlert`).
            if self.refresh(query, trigger).await? {
                refreshes.set(refreshes.get() + 1);
                machine::record_round(true);
                self.sched.succeeded(counters, now_uptime());
                self.refresh_failed = false;
            } else {
                machine::record_round(false);
                let delay_ms = self.sched.failed(counters, now_uptime());
                warn!("[{}] retrying in {=u64} s", query.tag(), delay_ms / 1000);
                self.refresh_failed = true;
            }
            self.publish_status();
        }
    }

    /// Writes a heartbeat if one is due (5b), the only thing that keeps the
    /// dongle from dropping the connection.
    ///
    /// Checked from the main tick and from both inner polling loops, so that a
    /// ~10 s statistics handshake cannot starve it.
    pub(super) async fn heartbeat_if_due(&mut self) -> Result<(), BleHostError<C::Error>> {
        if now_uptime() < self.heartbeat.due_at() {
            return Ok(());
        }
        let written = self
            .client
            .write_characteristic(&self.p_mode, &jura::heartbeat(self.key))
            .await;
        match written {
            Ok(()) => {
                self.heartbeat.sent(now_uptime());
                debug!("[ble] heartbeat sent");
                Ok(())
            }
            Err(e) if !is_fatal(&e) => {
                warn!(
                    "[ble] heartbeat write failed: {:?}, retrying in {=u64} s",
                    e,
                    HEARTBEAT_RETRY_MS / 1000
                );
                self.heartbeat.failed(now_uptime());
                Ok(())
            }
            Err(e) => Err(e),
        }
    }
}
