use super::*;
use crate::native_delegation::{DEVICE_PROFILE, remove_device_receiver_grants};
use std::path::PathBuf;

/// Name reuse cannot redirect a grant to a different directory. A catalog
/// alias for an Agent's own root may be used without global folder sharing.
const TARGET_ROOT: &str = "
CASE WHEN ?2=a.project_id THEN json_extract(a.config_json,'$.project.root')
     ELSE (SELECT f.path FROM projects f WHERE f.project_id=?2 AND f.hidden=0
           AND (f.shared=1 OR f.path=json_extract(a.config_json,'$.project.root')))
END";

const SCOPES: &str = "
FROM (
    SELECT peer_id,agent_id,project_id,project_root,mode,source FROM agent_access
    UNION
    SELECT n.node_id,n.agent_id,n.project_id,n.project_root,'use','native_device'
    FROM native_receiver_grants n JOIN native_receivers r USING(agent_id)
    WHERE n.profile_id=:device AND r.enabled
      AND NOT EXISTS (SELECT 1 FROM device_grants d WHERE d.peer_id=n.node_id)
    UNION ALL
    SELECT peer_id,agent_id,project_id,project_root,'use','native_device' FROM native_device_projects
) g
JOIN trusted_peers p ON p.peer_node_id=g.peer_id
JOIN agents a ON a.agent_id=g.agent_id
LEFT JOIN retired_agents r ON r.agent_id=g.agent_id
LEFT JOIN projects f ON f.project_id=g.project_id
WHERE g.peer_id=:peer
  AND NOT EXISTS (SELECT 1 FROM device_grants d WHERE d.peer_id=g.peer_id
                  AND (NOT d.enabled OR (g.source<>'native_device' AND g.mode='use')))";

const SCOPED_ROOT: &str = "CASE
    WHEN g.project_id=a.project_id THEN json_extract(a.config_json,'$.project.root')
    WHEN f.hidden=0 AND (g.source='native_device' OR f.shared=1 OR f.path=json_extract(a.config_json,'$.project.root')) THEN f.path
END";

const ACTIVE_AGENT: &str = "p.status='trusted' AND r.agent_id IS NULL";

fn access_mode(value: &str) -> AgentAccessMode {
    if value == "use" {
        AgentAccessMode::Use
    } else {
        AgentAccessMode::Discover
    }
}

impl Store {
    pub fn set_agent_access(&self, grant: &AgentAccess) -> Result<()> {
        validate_name(&grant.project_id)?;
        if grant.peer_id.is_nil() || grant.agent_id.is_nil() {
            return Err(MeshError::input("peer and Agent IDs must be non-nil"));
        }
        self.transaction(|tx| {
            let peer = grant.peer_id.to_string();
            let agent = grant.agent_id.to_string();
            let project = &grant.project_id;
            let previous: Option<String> = tx.query_row(
                "SELECT mode FROM agent_access WHERE peer_id=?1 AND agent_id=?2 AND project_id=?3",
                params![peer, agent, project], |r| r.get(0),
            ).optional().map_err(internal)?;
            let mode = match grant.mode {
                AgentAccessMode::Private => "private",
                AgentAccessMode::Discover => "discover",
                AgentAccessMode::Use => "use",
            };
            if grant.mode == AgentAccessMode::Private {
                tx.execute("DELETE FROM agent_access WHERE peer_id=?1 AND agent_id=?2 AND project_id=?3",
                    params![peer, agent, project]).map_err(internal)?;
            } else {
                let trusted: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM trusted_peers WHERE peer_node_id=?1 AND status='trusted')",
                    [&peer], |r| r.get(0),
                ).map_err(internal)?;
                if !trusted {
                    return Err(MeshError::new(ErrorCode::PermissionDenied, "select a currently paired computer"));
                }
                let root: Option<String> = tx.query_row(
                    &format!("SELECT {TARGET_ROOT} FROM agents a WHERE a.agent_id=?1 AND NOT EXISTS(SELECT 1 FROM retired_agents r WHERE r.agent_id=a.agent_id)"),
                    params![agent, project], |r| r.get::<_,Option<String>>(0),
                ).optional().map_err(internal)?.flatten();
                let root = root.filter(|root| Path::new(root).is_absolute()).ok_or_else(|| {
                    MeshError::input("select the active Agent's default project or a shared project")
                })?;
                tx.execute("INSERT INTO agent_access VALUES (?1,?2,?3,?4,?5,'owner')
                    ON CONFLICT(peer_id,agent_id,project_id) DO UPDATE SET project_root=excluded.project_root,mode=excluded.mode,source=excluded.source",
                    params![peer, agent, project, root, mode]).map_err(internal)?;
            }
            if grant.mode != AgentAccessMode::Use {
                remove_device_receiver_grants(tx, grant.peer_id, grant.agent_id, project)?;
            }
            audit_in(tx, None, "agent.access", &format!("{peer}/{agent}/{project}"),
                &format!("{} -> {mode}", previous.as_deref().unwrap_or("private")), Uuid::new_v4())
        })
    }

    /// Owner-only view. Paths remain in the store even when explaining why a grant is inactive.
    pub fn agent_access_review(&self, peer: Uuid) -> Result<Vec<Value>> {
        self.read(|c| {
            let mut q = c
                .prepare(&format!(
                    "SELECT g.agent_id,a.name,g.project_id,g.mode,g.source,
                        CASE WHEN p.status<>'trusted' THEN 'peer_untrusted'
                             WHEN r.agent_id IS NOT NULL THEN 'agent_retired'
                             WHEN ({SCOPED_ROOT}) IS NULL THEN 'project_unavailable'
                             WHEN g.project_root<>({SCOPED_ROOT}) THEN 'project_changed'
                        END
                 {SCOPES} ORDER BY a.name,g.agent_id,g.project_id,(CASE WHEN {ACTIVE_AGENT} AND g.project_root=({SCOPED_ROOT}) THEN 0 ELSE 1 END),g.mode DESC,(g.source='native_device')",
                ))
                .map_err(internal)?;
            let mut seen = std::collections::HashSet::new();
            q.query_map(rusqlite::named_params!{":peer":peer.to_string(),":device":DEVICE_PROFILE}, |r| {
                let reason: Option<String> = r.get(5)?;
                Ok(json!({"peer_id":peer,"agent_id":r.get::<_,String>(0)?,
                    "agent_name":r.get::<_,String>(1)?,"project_id":r.get::<_,String>(2)?,
                    "mode":r.get::<_,String>(3)?,"source":r.get::<_,String>(4)?,
                    "effective":reason.is_none(),"reason":reason}))
            })
            .map_err(internal)?
            .filter(|row| row.as_ref().map_or(true, |row| {
                seen.insert((row["agent_id"].to_string(), row["project_id"].to_string()))
            }))
            .map(|row| row.map_err(internal))
            .collect()
        })
    }

    pub fn effective_agent_access(&self, peer: Uuid) -> Result<Vec<AgentAccess>> {
        self.read(|c| {
            let mut q = c
                .prepare(&format!(
                    "SELECT g.agent_id,g.project_id,max(g.mode) {SCOPES}
                AND {ACTIVE_AGENT} AND g.project_root=({SCOPED_ROOT})
                GROUP BY g.agent_id,g.project_id
                ORDER BY g.agent_id,g.project_id"
                ))
                .map_err(internal)?;
            q.query_map(
                rusqlite::named_params! {":peer":peer.to_string(),":device":DEVICE_PROFILE},
                |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get::<_, String>(2)?)),
            )
            .map_err(internal)?
            .map(|row| {
                let (agent, project_id, mode) = row.map_err(internal)?;
                Ok(AgentAccess {
                    peer_id: peer,
                    agent_id: Uuid::parse_str(&agent).map_err(internal)?,
                    project_id,
                    mode: access_mode(&mode),
                })
            })
            .collect()
        })
    }

    pub fn agent_access_scope(
        &self,
        peer: Uuid,
        agent: Uuid,
        project: Option<&str>,
    ) -> Result<Option<(String, PathBuf, AgentAccessMode)>> {
        self.read(|c| {
            let row: Option<(String, String, String)> = c
                .query_row(
                    &format!(
                        "SELECT g.project_id,g.project_root,g.mode {SCOPES}
                    AND {ACTIVE_AGENT} AND g.project_root=({SCOPED_ROOT})
                    AND g.agent_id=:agent AND g.project_id=coalesce(:project,a.project_id)
                    ORDER BY g.mode DESC LIMIT 1"
                    ),
                    rusqlite::named_params!{":peer":peer.to_string(),":device":DEVICE_PROFILE,":agent":agent.to_string(),":project":project},
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(internal)?;
            Ok(row.map(|(project, root, mode)| (project, PathBuf::from(root), access_mode(&mode))))
        })
    }

    pub fn device_receiver_projects(&self, peer: Uuid) -> Result<Vec<String>> {
        self.read(|c| {
            let mut stmt = c
                .prepare(&format!(
                "SELECT DISTINCT g.project_id {SCOPES}
                 AND {ACTIVE_AGENT} AND g.project_root=({SCOPED_ROOT}) AND g.source='native_device'"
            ))
                .map_err(internal)?;
            stmt.query_map(
                rusqlite::named_params! {":peer":peer.to_string(),":device":DEVICE_PROFILE},
                |row| row.get(0),
            )
            .map_err(internal)?
            .collect::<rusqlite::Result<_>>()
            .map_err(internal)
        })
    }
}
