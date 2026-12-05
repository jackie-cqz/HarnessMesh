use super::*;
use hmesh_core::native_delegation::DeviceGrant;

impl Store {
    pub fn device_grant(&self, peer: Uuid) -> Result<Option<bool>> {
        self.read(|c| {
            c.query_row(
                "SELECT enabled FROM device_grants WHERE peer_id=?1",
                [peer.to_string()],
                |row| row.get(0),
            )
            .optional()
            .map_err(internal)
        })
    }

    pub fn device_grant_status(&self, peer: Uuid) -> Result<DeviceGrant> {
        match self.device_grant(peer)? {
            Some(true) => Ok(DeviceGrant::Enabled),
            Some(false) => Ok(DeviceGrant::Disabled),
            None => self.read(|c| {
                c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM native_receiver_grants WHERE node_id=?1)
                     OR EXISTS(SELECT 1 FROM agent_access WHERE peer_id=?1 AND mode='use')",
                    [peer.to_string()],
                    |row| {
                        Ok(if row.get::<_, bool>(0)? {
                            DeviceGrant::Legacy
                        } else {
                            DeviceGrant::Ungranted
                        })
                    },
                )
                .map_err(internal)
            }),
        }
    }

    pub fn set_device_grant(&self, peer: Uuid, enabled: bool) -> Result<()> {
        self.transaction(|tx| {
            let peer = peer.to_string();
            let trusted: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM trusted_peers WHERE peer_node_id=?1 AND status='trusted')",
                [&peer],
                |row| row.get(0),
            ).map_err(internal)?;
            if !trusted {
                return Err(MeshError::new(ErrorCode::PermissionDenied, "select a currently paired computer"));
            }
            let changed = tx.execute(
                "INSERT INTO device_grants VALUES(?1,?2) ON CONFLICT(peer_id) DO UPDATE
                 SET enabled=excluded.enabled WHERE enabled<>excluded.enabled",
                params![peer, enabled],
            ).map_err(internal)?;
            if changed == 0 {
                return Ok(());
            }
            if !enabled {
                tx.execute("UPDATE write_grant_clock SET epoch=epoch+1", []).map_err(internal)?;
                tx.execute(
                    "INSERT OR REPLACE INTO write_grant_losses
                     SELECT 'peer:'||?1,epoch FROM write_grant_clock",
                    [&peer],
                ).map_err(internal)?;
                tx.execute(
                    "UPDATE native_delegations SET revoked=1,permitted=0,nonce=NULL
                     WHERE sender=?1 AND executor<>sender AND execution_id IS NOT NULL",
                    [&peer],
                ).map_err(internal)?;
            }
            audit_in(tx, None, "peer.device-grant", &peer, if enabled {"enabled"} else {"disabled"}, Uuid::new_v4())
        })
    }
}
