//! [`Session::open`]: discovery, the first heartbeat and the About read.

use defmt::{info, warn};
use embassy_time::Instant;
use jura_protocol as jura;
use trouble_host::prelude::*;

use super::poll::STATUS_INTERVAL;
use super::schedule::Schedule;
use super::{PROGRESS_BUF_LEN, Session, is_fatal};
use crate::ble::{MAX_SERVICES, Peer, log_machine_info, uuid};
use crate::metrics::MachineId;

impl<'a, 'd, C, P> Session<'a, 'd, C, P>
where
    C: Controller,
    P: PacketPool,
    C::Error: defmt::Format,
{
    /// Discovers the BlueFrog service, heartbeats as early as possible and
    /// reads About (steps 3 and 4).
    ///
    /// Returns `None` when neither the advertisement nor About gave up a codec
    /// key, which is the one way this can fail without the link being at
    /// fault: there is nothing a session could do with the dongle then.
    ///
    /// Errors here are fatal by construction — without the characteristic
    /// handles or the key there is no session to contain an error *in*, so the
    /// caller reconnects.
    pub async fn open(
        client: &'a GattClient<'d, C, P, MAX_SERVICES>,
        peer: Peer,
    ) -> Result<Option<Self>, BleHostError<C::Error>> {
        let services = client.services_by_uuid(&uuid(jura::uuids::SERVICE)).await?;
        let service = services.first().ok_or(Error::NotFound)?;
        info!("[gatt] BlueFrog service at {:?}", service.handle_range());

        // -----------------------------------------------------------
        // 3. Heartbeat as early as possible: discover P-Mode first and
        //    write to it before doing the rest of the discovery (only
        //    possible when the advertisement already gave us a key).
        // -----------------------------------------------------------
        let p_mode: Characteristic<[u8]> = client
            .characteristic_by_uuid(service, &uuid(jura::uuids::P_MODE))
            .await?;

        let mut last_heartbeat = Instant::now();
        if let Some(info) = peer.info {
            client
                .write_characteristic(&p_mode, &jura::heartbeat(info.key))
                .await?;
            info!("[ble] heartbeat sent");
        }

        let about: Characteristic<[u8]> = client
            .characteristic_by_uuid(service, &uuid(jura::uuids::ABOUT))
            .await?;
        let status: Characteristic<[u8]> = client
            .characteristic_by_uuid(service, &uuid(jura::uuids::STATUS))
            .await?;
        let stats_cmd: Characteristic<[u8]> = client
            .characteristic_by_uuid(service, &uuid(jura::uuids::STATS_CMD))
            .await?;
        let stats_data: Characteristic<[u8]> = client
            .characteristic_by_uuid(service, &uuid(jura::uuids::STATS_DATA))
            .await?;

        // PROGRESS is optional: older dongles/firmware may not serve it, and
        // discovery for it runs last so a dongle that lacks it never delays
        // the heartbeat above. A missing characteristic surfaces as
        // `BleHostError::BleHost(Error::NotFound)`, which `is_fatal` treats
        // as fatal (rightly, for the required characteristics) — so this is
        // handled here rather than routed through it.
        let progress: Option<Characteristic<[u8]>> = match client
            .characteristic_by_uuid(service, &uuid(jura::uuids::PROGRESS))
            .await
        {
            Ok(characteristic) => {
                info!("[progress] characteristic present");
                Some(characteristic)
            }
            Err(BleHostError::BleHost(Error::NotFound)) => {
                info!(
                    "[progress] not served by this dongle, brew tracking falls back to status bits"
                );
                None
            }
            Err(e) if !is_fatal(&e) => {
                warn!(
                    "[progress] discovery failed: {:?}, brew tracking falls back to status bits",
                    e
                );
                None
            }
            Err(e) => return Err(e),
        };

        // -----------------------------------------------------------
        // 4. About (not encoded, authoritative key source).
        // -----------------------------------------------------------
        let mut about_buf = [0u8; 64];
        let about_len = client.read_characteristic(&about, &mut about_buf).await?;
        info!(
            "[about] {} bytes: {=[u8]:02x}",
            about_len,
            &about_buf[..about_len]
        );
        let about_info = jura::MachineInfo::parse(&about_buf[..about_len]);
        if let Some(info) = about_info {
            log_machine_info("about", &info);
        }

        let key = match about_info.or(peer.info).map(|i| i.key) {
            Some(key) => key,
            None => {
                warn!("[ble] no codec key from advertisement or About, giving up");
                return Ok(None);
            }
        };

        if peer.info.is_none() {
            // Could not heartbeat earlier for lack of a key.
            client
                .write_characteristic(&p_mode, &jura::heartbeat(key))
                .await?;
            last_heartbeat = Instant::now();
            info!("[ble] heartbeat sent");
        }

        Ok(Some(Self {
            client,
            key,
            p_mode,
            status,
            stats_cmd,
            stats_data,
            progress,
            machine: about_info
                .or(peer.info)
                .map(|info| MachineId::new(info, peer.addr.into_inner())),
            last_heartbeat,
            heartbeat_retry: None,
            session_start: Instant::now(),
            last_alerts: None,
            last_trusted: None,
            blocking_alert: false,
            refresh_failed: false,
            progress_warned: false,
            status_interval: STATUS_INTERVAL,
            last_progress: [0u8; PROGRESS_BUF_LEN],
            last_progress_len: 0,
            last_progress_active: false,
            sched: Schedule::new(),
        }))
    }
}
