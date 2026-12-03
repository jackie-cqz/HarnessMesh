use super::*;
use std::path::PathBuf;

/// Name reuse cannot redirect a grant to a different directory. A catalog
/// alias for an Agent's own root may be used without global folder sharing.
const TARGET_ROOT: &str = "
CASE WHEN ?2=a.project_id THEN json_extract(a.config_json,'$.project.root')
     ELSE (SELECT f.path FROM projects f WHERE f.project_id=?2 AND f.hidden=0
           AND (f.shared=1 OR f.path=json_extract(a.config_json,'$.project.root')))
END";

const SCOPES: &str = "
FROM agent_access g
JOIN trusted_peers p ON p.peer_node_id=g.peer_id
JOIN agents a ON a.agent_id=g.agent_id
LEFT JOIN retired_agents r ON r.agent_id=g.agent_id
LEFT JOIN projects f ON f.project_id=g.project_id
WHERE g.peer_id=?1";

const SCOPED_ROOT: &str = "CASE
    WHEN g.project_id=a.project_id THEN json_extract(a.config_json,'$.project.root')
    WHEN f.hidden=0 AND (f.shared=1 OR f.path=json_extract(a.config_json,'$.project.root')) THEN f.path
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
                 {SCOPES} ORDER BY a.name,g.project_id"
                ))
                .map_err(internal)?;
            q.query_map([peer.to_string()], |r| {
                let reason: Option<String> = r.get(5)?;
                Ok(json!({"peer_id":peer,"agent_id":r.get::<_,String>(0)?,
                    "agent_name":r.get::<_,String>(1)?,"project_id":r.get::<_,String>(2)?,
                    "mode":r.get::<_,String>(3)?,"source":r.get::<_,String>(4)?,
                    "effective":reason.is_none(),"reason":reason}))
            })
            .map_err(internal)?
            .map(|row| row.map_err(internal))
            .collect()
        })
    }

    pub fn effective_agent_access(&self, peer: Uuid) -> Result<Vec<AgentAccess>> {
        self.read(|c| {
            let mut q = c
                .prepare(&format!(
                    "SELECT g.agent_id,g.project_id,g.mode {SCOPES}
                AND {ACTIVE_AGENT} AND g.project_root=({SCOPED_ROOT})
                ORDER BY g.agent_id,g.project_id"
                ))
                .map_err(internal)?;
            q.query_map([peer.to_string()], |r| {
                Ok((r.get::<_, String>(0)?, r.get(1)?, r.get::<_, String>(2)?))
            })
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
                    AND g.agent_id=?2 AND g.project_id=coalesce(?3,a.project_id)"
                    ),
                    params![peer.to_string(), agent.to_string(), project],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(internal)?;
            Ok(row.map(|(project, root, mode)| (project, PathBuf::from(root), access_mode(&mode))))
        })
    }
}
