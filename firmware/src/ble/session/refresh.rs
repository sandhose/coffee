//! The statistics handshake that reads the lifetime and maintenance counters
//! and the service-interval percentages.

use defmt::{debug, info, warn};
use embassy_time::{Duration, Instant, Timer};
use jura_protocol as jura;
use jura_protocol::stats::Readiness;
use trouble_host::prelude::*;

use super::{STATS_BUF_LEN, Session, is_fatal};
use crate::metrics::{self, Rejected, Trigger};

/// Settle time between writing the statistics query and the first read-back.
///
/// The EF562M takes ~5 s to answer (docs/archive/RESEARCH.md); a read-back
/// taken much earlier still shows the previous command's completion marker.
const STATS_SETTLE: Duration = Duration::from_millis(4000);
pub(super) const STATS_POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Read-backs during which a marker for this query's mode may still belong to
/// the previous query of the same mode (phase 1 of the readiness poll, see 5e).
const STATS_ACK_ATTEMPTS: usize = 6;
/// Read-backs spent waiting for this command's own marker (phase 2).
const STATS_POLL_ATTEMPTS: usize = 20;
/// How often the data characteristic is re-read when the blob it returns does
/// not have the shape the query asked for.
const STATS_DATA_ATTEMPTS: usize = 3;

/// What one statistics handshake asks for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Query {
    /// The lifetime per-product counters.
    Lifetime,
    /// The maintenance counters.
    Maintenance,
    /// The service-interval percentages.
    Wear,
}

impl Query {
    /// Log prefix.
    pub(super) const fn tag(self) -> &'static str {
        match self {
            Self::Lifetime => "stats",
            Self::Maintenance => "care",
            Self::Wear => "wear",
        }
    }

    const fn command(self) -> [u8; 5] {
        match self {
            Self::Lifetime => jura::stats::QUERY_LIFETIME_ALL,
            Self::Maintenance => jura::stats::QUERY_MAINTENANCE_COUNTERS,
            Self::Wear => jura::stats::QUERY_MAINTENANCE_PERCENT,
        }
    }

    /// Counts a discarded read on `/metrics`. A refused wear read is routine
    /// and would drown the failures those series exist to show.
    fn record_rejected(self, reason: Rejected) {
        if self != Self::Wear {
            metrics::record_rejected(reason);
        }
    }
}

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
    /// Returns whether anything was published; the reason for a `false` has
    /// already been logged and counted here.
    pub(super) async fn refresh(
        &mut self,
        query: Query,
        trigger: Trigger,
    ) -> Result<bool, BleHostError<C::Error>> {
        let tag = query.tag();
        let mut cmd = query.command();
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
        // The read-back carries a marker and the mode of the query it
        // belongs to (see `jura::stats::readiness`), and keeps both until
        // the dongle picks the next command up. A marker with another
        // mode's echo is therefore never this query's; one with the right
        // echo can still be the previous query of the same mode.
        //
        // So: for the first STATS_ACK_ATTEMPTS reads a marker only counts
        // once a read-back without it has been seen; after that it is
        // accepted. Missing the transition is possible — the dongle may
        // finish before the first read, as it regularly does for the care
        // query — which is why the shape check in 5f still guards the
        // metrics.
        // -------------------------------------------------------
        let mut acked = false;
        let mut ready = false;
        for attempt in 0..STATS_ACK_ATTEMPTS + STATS_POLL_ATTEMPTS {
            self.heartbeat_if_due().await?;
            // A status read is a different characteristic from `stats_cmd` and
            // writes nothing, so it perturbs the sticky-0x0E completion marker
            // no more than the heartbeat write already interleaved here.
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

            let readiness = jura::stats::readiness(&buf[..n], mode);
            if readiness == Readiness::Pending {
                if !acked {
                    info!("[{}] command taken up after {} poll(s)", tag, attempt + 1);
                }
                acked = true;
            } else if acked || attempt >= STATS_ACK_ATTEMPTS {
                info!(
                    "[{}] {:?} after {} poll(s) (ack seen: {})",
                    tag,
                    readiness,
                    attempt + 1,
                    acked
                );
                ready = readiness == Readiness::Complete;
                break;
            }
            Timer::after(STATS_POLL_INTERVAL).await;
        }
        if !ready {
            // Reading the data anyway would publish a stale blob;
            // keep the previous values.
            warn!(
                "[{}] no answer (busy, or out of poll budget), keeping the previous values",
                tag
            );
            query.record_rejected(Rejected::Timeout);
            return Ok(false);
        }

        // -------------------------------------------------------
        // 5f. Read the answer, and publish it only once its shape
        // matches the query that was sent.
        //
        // Length does not discriminate: `5a401534` is a fixed
        // 200-byte buffer for every mode, only the meaningful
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

            match query {
                Query::Lifetime => match jura::stats::validate_lifetime(&data[..n]) {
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
                        // blob would not help. `publish` signals the
                        // history task itself when it accepts; what
                        // comes back is only whether the refresh
                        // counted.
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
                },
                Query::Maintenance => match jura::stats::maintenance_values(&data[..n]) {
                    Ok(values) => {
                        for (kind, count) in jura::stats::maintenance_counters(&values) {
                            info!("[care] {} = {=u16}", kind, count);
                        }
                        metrics::publish_care(values, Instant::now());
                        published = true;
                        break;
                    }
                    Err(e) => warn!(
                        "[care] read {} is not a maintenance response: {:?}",
                        attempt, e
                    ),
                },
                Query::Wear => match jura::stats::maintenance_wear(&data[..n]) {
                    Ok(wear) => {
                        metrics::publish_wear(wear);
                        published = true;
                        break;
                    }
                    Err(e) => warn!("[wear] read {} is not a wear response: {:?}", attempt, e),
                },
            }

            query.record_rejected(Rejected::Length);
            Timer::after(STATS_POLL_INTERVAL).await;
        }

        if !published {
            warn!("[{}] refresh discarded, previous values kept", tag);
        }
        Ok(published)
    }
}
