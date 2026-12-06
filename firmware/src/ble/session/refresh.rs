//! The statistics handshake that reads the lifetime and maintenance counters.

use defmt::{debug, info, warn};
use embassy_time::{Duration, Instant, Timer};
use jura_protocol as jura;
use trouble_host::prelude::*;

use super::{STATS_BUF_LEN, Session, is_fatal};
use crate::metrics::{self, Rejected, Trigger};

/// Settle time between writing the statistics query and the first read-back.
///
/// The EF562M takes ~5 s to answer (docs/archive/RESEARCH.md); at the old 1.2 s every first
/// read-back still showed the *previous* command's completion marker, which is
/// how the maintenance response ended up being parsed as lifetime counters.
const STATS_SETTLE: Duration = Duration::from_millis(4000);
pub(super) const STATS_POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Read-backs during which a 0x0E completion marker is still assumed to belong
/// to the *previous* command (phase 1 of the readiness poll, see 5e).
const STATS_ACK_ATTEMPTS: usize = 6;
/// Read-backs spent waiting for this command's completion marker (phase 2).
const STATS_POLL_ATTEMPTS: usize = 20;
/// How often the data characteristic is re-read when the blob it returns does
/// not have the shape the query asked for.
const STATS_DATA_ATTEMPTS: usize = 3;

impl<'a, 'd, C, P> Session<'a, 'd, C, P>
where
    C: Controller,
    P: PacketPool,
    C::Error: defmt::Format,
{
    /// One statistics handshake (5c's query through 5f's verdict): writes the
    /// query, waits for the dongle to take it up, reads the answer back and
    /// publishes it if its shape matches what was asked for.
    ///
    /// Returns whether anything was published. A `false` is the caller's cue
    /// to count a failed round and reschedule on the backoff; the reason it
    /// failed has already been logged and counted here.
    pub(super) async fn refresh(
        &mut self,
        lifetime: bool,
        trigger: Trigger,
    ) -> Result<bool, BleHostError<C::Error>> {
        let (tag, mut cmd) = if lifetime {
            ("stats", jura::stats::QUERY_LIFETIME_ALL)
        } else {
            ("care", jura::stats::QUERY_MAINTENANCE_COUNTERS)
        };
        // The query's mode selector (1 = lifetime per product,
        // 4 = maintenance counters).
        let mode = cmd[2];

        // Plaintext form of what we write, for the log: only byte
        // 0 carries the key. Do NOT put the key in the last byte
        // (as protocol-bt-cpp does): bytes 3-4 are the product
        // mask and clobbering the trailing 0xFF with the key makes
        // the machine omit some counters (verified on the EF562M:
        // 0x30/0x3F read 0 with `..FF 2A`, real values with
        // `..FF FF`).
        let mut plain = cmd;
        plain[0] = self.key;

        jura::encode_command(&mut cmd, self.key);
        info!(
            "[{}] refresh ({}): query plain {=[u8]:02x} encoded {=[u8]:02x}",
            tag,
            trigger.as_str(),
            &plain[..],
            &cmd[..]
        );
        let written = self
            .client
            .write_characteristic(&self.stats_cmd, &cmd)
            .await;
        if let Err(e) = written {
            if is_fatal(&e) {
                return Err(e);
            }
            // The query never left, so there is nothing to poll for; let the
            // caller retry it on the backoff.
            warn!("[{}] query write failed: {:?}, refresh abandoned", tag, e);
            return Ok(false);
        }

        // 5d. Let the machine work on it (~5 s on the EF562M).
        Timer::after(STATS_SETTLE).await;

        // -------------------------------------------------------
        // 5e. Two-phase readiness poll.
        //
        // A decoded read-back starting with 0x0E is the "command
        // completed" marker (verified on the EF562M 2026-07-30;
        // protocol-bt-cpp's code is right, its README has it
        // backwards) — but nothing clears it when a new command is
        // written, so it still describes the *previous* one until
        // the dongle picks ours up. Taking the first 0x0E at face
        // value is what made every refresh read the previous
        // query's blob.
        //
        // So: for the first STATS_ACK_ATTEMPTS reads only a
        // *non*-0x0E read-back counts (the dongle has left the
        // completed state, i.e. it is working on our command);
        // after that a 0x0E is accepted. Missing the transition is
        // possible — the dongle may finish before the first read,
        // and on the EF562M the care query regularly never shows a
        // non-0x0E poll at all (the sticky marker from the
        // lifetime query outlives all the ack attempts, so the
        // fallback below is load-bearing) — which is why the shape
        // check in 5f is what actually guards the metrics.
        // -------------------------------------------------------
        let mut acked = false;
        let mut ready = false;
        for attempt in 0..STATS_ACK_ATTEMPTS + STATS_POLL_ATTEMPTS {
            self.heartbeat_if_due().await?;
            // A status read is a different characteristic from `stats_cmd` and
            // writes nothing, so it perturbs the sticky-0x0E completion marker
            // no more than the heartbeat write already interleaved here; if
            // `jura_stats_rejected_total{reason="length"}` ever climbs after
            // this change, this is the commit to revert.
            self.status_if_due().await?;

            let mut buf = [0u8; 32];
            let read = self
                .client
                .read_characteristic(&self.stats_cmd, &mut buf)
                .await;
            let n = match read {
                Ok(n) => n,
                Err(e) if !is_fatal(&e) => {
                    // A read that failed is simply not evidence of anything:
                    // it neither acks the command nor completes it, so it
                    // costs one attempt out of the budget and no more.
                    warn!("[{}] poll {} failed: {:?}", tag, attempt, e);
                    Timer::after(STATS_POLL_INTERVAL).await;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let raw_first = if n > 0 { buf[0] } else { 0 };
            jura::decode_unchecked(&mut buf[..n], self.key);
            debug!(
                "[{}] poll {} -> {} bytes, raw[0]=0x{=u8:02x}, decoded {=[u8]:02x}",
                tag,
                attempt,
                n,
                raw_first,
                &buf[..n]
            );

            let complete = n > 0 && buf[0] == 0x0E;
            if !complete {
                if !acked {
                    info!("[{}] command taken up after {} poll(s)", tag, attempt + 1);
                }
                acked = true;
            } else {
                // Decoded byte 1 of a completion response does echo the
                // query's mode selector — confirmed by a 2026-08-09 host
                // capture (see docs/archive/RESEARCH.md, "STATS_CMD
                // read-back byte 1 echoes the query's mode"; earlier
                // revisions of this comment watched byte 2 speculatively
                // and were one byte off). Still only logged, not gated on:
                // the `0x0E`-plus-shape-check above stays the primary ready
                // condition, this is a cheap cross-check for whoever
                // tightens it later.
                if n > 1 {
                    debug!(
                        "[{}] completion byte1=0x{=u8:02x}, query mode 0x{=u8:02x}",
                        tag, buf[1], mode
                    );
                }
                if acked || attempt >= STATS_ACK_ATTEMPTS {
                    info!(
                        "[{}] completion marker 0x0E after {} poll(s) (ack seen: {})",
                        tag,
                        attempt + 1,
                        acked
                    );
                    ready = true;
                    break;
                }
            }
            Timer::after(STATS_POLL_INTERVAL).await;
        }
        if !ready {
            // Reading the data anyway is exactly how stale blobs
            // used to reach Prometheus; the previous values are
            // the honest answer.
            warn!(
                "[{}] no completion marker within the poll budget, keeping the previous values",
                tag
            );
            metrics::record_rejected(Rejected::Timeout);
            return Ok(false);
        }

        // -------------------------------------------------------
        // 5f. Read the answer, and publish it only once its shape
        // matches the query that was sent.
        //
        // Length does *not* discriminate: `5a401534` is a fixed
        // 200-byte buffer for both modes, only the meaningful
        // prefix differs (192 bytes of counter blocks vs. 12 bytes
        // of maintenance values, zero-padded). `jura::stats`
        // classifies on that content instead; a mismatch means the
        // dongle is still serving the previous command's answer,
        // so give it another poll interval and re-read a couple of
        // times before giving the refresh up.
        // -------------------------------------------------------
        let mut published = false;
        for attempt in 0..STATS_DATA_ATTEMPTS {
            self.heartbeat_if_due().await?;
            // Same caveat as the ack loop above: a status read shares no
            // characteristic with `stats_cmd`/`stats_data` and writes
            // nothing, so it is no more disruptive here than the heartbeat.
            self.status_if_due().await?;

            let mut data = [0u8; STATS_BUF_LEN];
            // `read_characteristic` falls back to blob reads when the
            // negotiated MTU cannot carry the whole value in one go.
            let read = self
                .client
                .read_characteristic(&self.stats_data, &mut data)
                .await;
            let n = match read {
                Ok(n) => n,
                // Not a rejected blob — no blob arrived at all — so this one
                // does not count as `Rejected::Length`, it just costs an
                // attempt.
                Err(e) if !is_fatal(&e) => {
                    warn!("[{}] data read {} failed: {:?}", tag, attempt, e);
                    Timer::after(STATS_POLL_INTERVAL).await;
                    continue;
                }
                Err(e) => return Err(e),
            };
            debug!("[{}] data {} bytes raw: {=[u8]:02x}", tag, n, &data[..n]);
            jura::decode_unchecked(&mut data[..n], self.key);
            info!(
                "[{}] data {} bytes decoded: {=[u8]:02x}",
                tag,
                n,
                &data[..n]
            );

            if lifetime {
                match jura::stats::validate_lifetime(&data[..n]) {
                    Ok(()) => {
                        for (code, count) in jura::stats::counters(&data[..n]) {
                            if code == 0 {
                                info!("[stats] block 0 (total) = {=u32}", count);
                            } else {
                                info!(
                                    "[stats] 0x{=u8:02x} {} = {=u32}",
                                    code,
                                    jura::stats::product_name_ef562(code).unwrap_or("?"),
                                    count
                                );
                            }
                        }

                        // Hand the counters to /metrics; the
                        // sanity window there can still turn them
                        // down, in which case re-reading the same
                        // blob would not help.
                        // `publish` signals the history task itself
                        // in its accepted branch (docs/archive/STATS.md, "Seam
                        // changes in metrics"), so there is nothing
                        // to remember to do here; what comes back
                        // is only whether the refresh counted.
                        published = metrics::publish(
                            jura::stats::counters(&data[..n]),
                            self.machine,
                            Instant::now(),
                        )
                        .is_some();
                        break;
                    }
                    Err(e) => warn!(
                        "[stats] read {} is not a lifetime response: {:?}",
                        attempt, e
                    ),
                }
            } else {
                match jura::stats::maintenance_values(&data[..n]) {
                    Ok(values) => {
                        for (kind, count) in jura::stats::maintenance_counters(&values) {
                            info!("[care] {} = {=u16}", kind, count);
                        }
                        metrics::publish_care(values);
                        published = true;
                        break;
                    }
                    Err(e) => warn!(
                        "[care] read {} is not a maintenance response: {:?}",
                        attempt, e
                    ),
                }
            }

            metrics::record_rejected(Rejected::Length);
            Timer::after(STATS_POLL_INTERVAL).await;
        }

        if !published {
            warn!("[{}] refresh discarded, previous values kept", tag);
        }
        Ok(published)
    }
}
