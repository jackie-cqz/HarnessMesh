//! Transactions for live sessions. Invoking a host is never part of a retryable transaction.
use super::*;
use hmesh_core::native_delegation::{DelegationKind, OriginAuthorization, RequestBinding};

pub struct Ledger<'a>(&'a Transaction<'a>);
impl Store {
    pub fn live<T>(&self, f: impl FnOnce(&Ledger<'_>) -> Result<T>) -> Result<T> {
        self.transaction(|tx| f(&Ledger(tx)))
    }
}

#[derive(Clone, Copy)]
pub enum Records {
    Hosts,
    Orders,
    Origins,
}

impl Ledger<'_> {
    pub fn list<T: DeserializeOwned>(
        &self,
        records: Records,
        host: Option<Uuid>,
    ) -> Result<Vec<T>> {
        let sql = match records {
            Records::Hosts => "SELECT record FROM live_hosts WHERE ?1 IS NULL OR ref=?1",
            Records::Orders => {
                "SELECT record FROM live_orders WHERE ?1 IS NULL OR host=?1 ORDER BY rowid"
            }
            Records::Origins => {
                "SELECT record FROM live_origins WHERE ?1 IS NULL OR profile=?1 ORDER BY rowid"
            }
        };
        let mut stmt = self.0.prepare(sql).map_err(internal)?;
        let rows = stmt
            .query_map([host.map(|s| s.to_string())], |r| r.get::<_, String>(0))
            .map_err(internal)?;
        rows.map(|r| decode(&r.map_err(internal)?)).collect()
    }
    /// Hot path for heartbeat and claim. Never load prior message previews.
    pub fn pending<T: DeserializeOwned>(&self, host: Uuid) -> Result<Vec<T>> {
        let mut stmt=self.0.prepare("SELECT record FROM live_orders WHERE host=?1 AND
            json_extract(record,'$.status') NOT IN ('completed','failed','cancelled','revoked') ORDER BY rowid").map_err(internal)?;
        let rows = stmt
            .query_map([host.to_string()], |row| row.get::<_, String>(0))
            .map_err(internal)?;
        rows.map(|r| decode(&r.map_err(internal)?)).collect()
    }
    pub fn find<T: DeserializeOwned>(&self, records: Records, id: Uuid) -> Result<Option<T>> {
        let sql = match records {
            Records::Hosts => "SELECT record FROM live_hosts WHERE ref=?1",
            Records::Orders => "SELECT record FROM live_orders WHERE id=?1",
            Records::Origins => "SELECT record FROM live_origins WHERE id=?1",
        };
        self.0
            .query_row(sql, [id.to_string()], |r| r.get::<_, String>(0))
            .optional()
            .map_err(internal)?
            .map(|v| decode(&v))
            .transpose()
    }
    pub fn host(
        &self,
        id: Uuid,
        hash: &str,
        profile: Uuid,
        project: &str,
        record: &impl Serialize,
    ) -> Result<()> {
        let ok=self.0.execute("INSERT INTO live_hosts VALUES(?1,?2,?3,?4,?5)
        ON CONFLICT(ref) DO UPDATE SET record=excluded.record WHERE identity_hash=excluded.identity_hash",
        params![id.to_string(),hash,profile.to_string(),project,encode(record)?]).map_err(|_|MeshError::new(ErrorCode::TaskConflict,"session already has a writer; release it before rebinding"))?;
        if ok != 1 {
            return Err(denied());
        }
        Ok(())
    }
    pub fn remove_host(&self, id: Uuid) -> Result<()> {
        self.0
            .execute("DELETE FROM live_hosts WHERE ref=?1", [id.to_string()])
            .map_err(internal)?;
        Ok(())
    }
    pub fn share(&self, host: Uuid, node: Uuid, profile: Uuid, result: Option<bool>) -> Result<()> {
        let args = params![host.to_string(), node.to_string(), profile.to_string()];
        match result {
            None=>self.0.execute("DELETE FROM live_shares WHERE host=?1 AND source=?2 AND profile=?3",args),
            Some(allow)=>self.0.execute("INSERT INTO live_shares VALUES(?1,?2,?3,?4,?5)
            ON CONFLICT(host,source,profile) DO UPDATE SET grant_id=excluded.grant_id,allow_result=excluded.allow_result WHERE allow_result<>excluded.allow_result",
            params![host.to_string(),node.to_string(),profile.to_string(),Uuid::new_v4().to_string(),allow])
        }.map_err(internal)?;
        Ok(())
    }
    pub fn grant(
        &self,
        host: Uuid,
        node: Uuid,
        profile: Uuid,
        local: bool,
    ) -> Result<Option<(Uuid, bool)>> {
        let grant=self.0.query_row("SELECT grant_id,allow_result FROM live_shares WHERE host=?1 AND source=?2 AND profile=?3 AND
        (?4 OR EXISTS(SELECT 1 FROM device_grants d JOIN trusted_peers t ON t.peer_node_id=d.peer_id WHERE d.peer_id=?2 AND d.enabled AND t.status='trusted'))",
        params![host.to_string(),node.to_string(),profile.to_string(),local], |r|Ok((r.get::<_,String>(0)?,r.get::<_,bool>(1)?))).optional().map_err(internal)?;
        grant
            .map(|(id, allow)| Ok((Uuid::parse_str(&id).map_err(internal)?, allow)))
            .transpose()
    }
    pub fn plugin(&self, profile: Uuid) -> Result<Option<String>> {
        self.0
            .query_row(
                "SELECT binding FROM live_plugins WHERE profile=?1",
                [profile.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(internal)
    }
    pub fn activate(&self, profile: Uuid, binding: &str) -> Result<()> {
        if self.plugin(profile)?.as_deref() == Some(binding) {
            return Ok(());
        }
        let profile = profile.to_string();
        self.0.execute("INSERT INTO live_plugins VALUES(?1,?2) ON CONFLICT(profile) DO UPDATE SET binding=excluded.binding",
            params![profile,binding]).map_err(internal)?;
        self.0.execute("DELETE FROM live_shares WHERE host IN (SELECT ref FROM live_hosts WHERE profile=?1 AND json_extract(record,'$.mode')='live')",[&profile]).map_err(internal)?;
        self.0.execute("UPDATE live_hosts SET record=json_set(record,'$.invalidated',json('true')) WHERE profile=?1 AND json_extract(record,'$.mode')='live'",[&profile]).map_err(internal)?;
        self.0.execute("UPDATE live_origins SET record=json_set(record,'$.subscription.blocked',json('true')) WHERE profile=?1 AND json_type(record,'$.subscription')='object'",[&profile]).map_err(internal)?;
        Ok(())
    }
    pub fn is_default(&self, profile: Uuid, project: &str, path: &str) -> Result<bool> {
        self.0.query_row("SELECT EXISTS(SELECT 1 FROM live_defaults WHERE profile=?1 AND project=?2 AND path=?3)",params![profile.to_string(),project,path],|r|r.get(0)).map_err(internal)
    }
    pub fn set_default(&self, profile: Uuid, project: &str) -> Result<()> {
        let changed=self.0.execute("INSERT INTO live_defaults SELECT ?1,project_id,path FROM projects WHERE project_id=?2 AND NOT hidden ON CONFLICT(profile) DO UPDATE SET project=excluded.project,path=excluded.path",params![profile.to_string(),project]).map_err(internal)?;
        if changed != 1 {
            return Err(denied());
        }
        self.0.execute("DELETE FROM live_shares WHERE host IN (SELECT ref FROM live_hosts WHERE profile=?1 AND project<>?2 AND json_extract(record,'$.mode')='default')",params![profile.to_string(),project]).map_err(internal)?;
        Ok(())
    }
    pub fn host_current(
        &self,
        profile: Uuid,
        installation: Option<Uuid>,
        project: &str,
        path: &str,
    ) -> Result<bool> {
        let p = super::native_delegation::profile_in(self.0, profile)?;
        Ok(!p.detached && p.installation==installation && super::native_delegation::profile_selected(self.0,&p)? && self.0.query_row("SELECT EXISTS(SELECT 1 FROM projects WHERE project_id=?1 AND path=?2 AND NOT hidden)",params![project,path],|r|r.get::<_,bool>(0)).map_err(internal)?)
    }
    pub fn save_order(&self, id: Uuid, host: Uuid, order: &impl Serialize) -> Result<()> {
        self.0.execute("INSERT INTO live_orders VALUES(?1,?2,?3) ON CONFLICT(id) DO UPDATE SET record=excluded.record",
            params![id.to_string(),host.to_string(),encode(order)?]).map_err(internal)?;
        Ok(())
    }
    pub fn save_origin(
        &self,
        id: Uuid,
        profile: Uuid,
        executor: Uuid,
        record: &impl Serialize,
    ) -> Result<()> {
        self.0.execute("INSERT INTO live_origins VALUES(?1,?2,?3,?4) ON CONFLICT(id) DO UPDATE SET record=excluded.record",
        params![id.to_string(),profile.to_string(),executor.to_string(),encode(record)?]).map_err(internal)?;
        Ok(())
    }
    pub fn bind(
        &self,
        source: Uuid,
        target: Uuid,
        auth: OriginAuthorization,
        id: Uuid,
        sending: bool,
    ) -> Result<()> {
        super::native_delegation::bind_in(
            self.0,
            source,
            target,
            RequestBinding {
                kind: DelegationKind::Session,
                request_id: id,
                origin: auth,
            },
            None,
            sending,
        )
    }
    pub fn active(&self, source: Uuid, id: Uuid) -> Result<bool> {
        self.0.query_row("SELECT EXISTS(SELECT 1 FROM native_delegations WHERE sender=?1 AND kind='session' AND request_id=?2 AND NOT revoked)",params![source.to_string(),id.to_string()],|r|r.get(0)).map_err(internal)
    }
}
fn denied() -> MeshError {
    MeshError::new(ErrorCode::PermissionDenied, "live session binding changed")
}
