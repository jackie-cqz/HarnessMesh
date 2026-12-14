//! Persistent directory occupancy, independent of the logical result of an attempt.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceLease {
    pub task_id: Uuid,
    pub attempt_id: Uuid,
    pub root: String,
    pub mode: String,
    pub started_at: i64,
    pub needs_review: bool,
    pub runtime_pid: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionWorkspaceLease {
    pub session_id: Uuid,
    pub lease_id: Uuid,
    pub turn_id: Option<Uuid>,
    pub root: String,
    pub started_at: i64,
    pub needs_review: bool,
    pub runtime_pid: Option<u32>,
}

/// A status view that is safe to return to the waiting request's caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceWait {
    pub since: i64,
    pub occupied_since: i64,
    pub needs_review: bool,
}

pub(super) enum WorkspaceBlocker {
    Task(WorkspaceLease),
    Session(SessionWorkspaceLease),
}

impl WorkspaceBlocker {
    pub(super) fn needs_review(&self) -> bool {
        match self {
            Self::Task(lease) => lease.needs_review,
            Self::Session(lease) => lease.needs_review,
        }
    }

    pub(super) fn view(&self) -> Value {
        match self {
            Self::Task(lease) => {
                json!({"task_id":lease.task_id,"attempt_id":lease.attempt_id,"started_at":lease.started_at})
            }
            Self::Session(lease) => {
                json!({"session_id":lease.session_id,"lease_id":lease.lease_id,"started_at":lease.started_at})
            }
        }
    }

    fn started_at(&self) -> i64 {
        match self {
            Self::Task(lease) => lease.started_at,
            Self::Session(lease) => lease.started_at,
        }
    }
}

pub(super) struct WorkspaceTarget {
    root: String,
    mode: &'static str,
}

impl WorkspaceTarget {
    fn from_config(task: &TaskRecord, config: &AgentConfig) -> Result<Self> {
        let mode = if config.project.workspace_mode == "shared"
            && !matches!(
                task.request.git_version,
                Some(GitVersionRequirement::Pinned { .. })
            ) {
            "shared"
        } else {
            "isolated"
        };
        Ok(Self {
            root: root_key(&config.project.root)?,
            mode,
        })
    }
}

fn root_key(path: &Path) -> Result<String> {
    let canonical = std::fs::canonicalize(path).ok();
    let root = canonical
        .as_deref()
        .unwrap_or(path)
        .to_str()
        .ok_or_else(|| MeshError::input("project root must be UTF-8"))?;
    Ok(if cfg!(windows) {
        root.to_lowercase()
    } else {
        root.to_owned()
    })
}

pub(super) fn target_in(c: &Connection, task: &TaskRecord) -> Result<Option<WorkspaceTarget>> {
    let config: Option<String> = c
        .query_row(
            "SELECT config_json FROM agents WHERE agent_id=?1",
            [task.agent_id.to_string()],
            |row| row.get(0),
        )
        .optional()
        .map_err(internal)?;
    config
        .map(|config| WorkspaceTarget::from_config(task, &decode(&config)?))
        .transpose()
}

const SELECT_LEASES: &str = "SELECT l.task_id,l.attempt_id,l.root,l.mode,l.started_at,l.needs_review,a.runtime_pid FROM workspace_leases l JOIN task_attempts a ON a.attempt_id=l.attempt_id";

fn leases_in(
    c: &Connection,
    filter: &str,
    args: impl rusqlite::Params,
) -> Result<Vec<WorkspaceLease>> {
    let mut q = c
        .prepare(&format!("{SELECT_LEASES} {filter}"))
        .map_err(internal)?;
    let rows = q
        .query_map(args, |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })
        .map_err(internal)?;
    rows.map(|row| {
        let (task, attempt, root, mode, started_at, needs_review, runtime_pid) =
            row.map_err(internal)?;
        Ok(WorkspaceLease {
            task_id: Uuid::parse_str(&task).map_err(internal)?,
            attempt_id: Uuid::parse_str(&attempt).map_err(internal)?,
            root,
            mode,
            started_at,
            needs_review,
            runtime_pid,
        })
    })
    .collect()
}

pub(super) fn blocking_in(
    c: &Connection,
    target: &WorkspaceTarget,
) -> Result<Option<WorkspaceBlocker>> {
    let task = leases_in(c, "WHERE l.root=?1 AND (l.mode='shared' OR ?2='shared') ORDER BY l.needs_review DESC,l.started_at,l.task_id LIMIT 1", params![target.root,target.mode])?.pop();
    if let Some(task) = task {
        return Ok(Some(WorkspaceBlocker::Task(task)));
    }
    if target.mode == "shared" {
        return Ok(session_leases_in(c, "WHERE root=?1", [&target.root])?
            .pop()
            .map(WorkspaceBlocker::Session));
    }
    Ok(None)
}

fn session_leases_in(
    c: &Connection,
    filter: &str,
    args: impl rusqlite::Params,
) -> Result<Vec<SessionWorkspaceLease>> {
    let mut query = c.prepare(&format!("SELECT session_id,lease_id,turn_id,root,started_at,needs_review,runtime_pid FROM session_workspace_leases {filter}")).map_err(internal)?;
    let rows = query
        .query_map(args, |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })
        .map_err(internal)?;
    rows.map(|row| {
        let (session, lease, turn, root, started_at, needs_review, runtime_pid) =
            row.map_err(internal)?;
        Ok(SessionWorkspaceLease {
            session_id: Uuid::parse_str(&session).map_err(internal)?,
            lease_id: Uuid::parse_str(&lease).map_err(internal)?,
            turn_id: turn
                .as_deref()
                .map(Uuid::parse_str)
                .transpose()
                .map_err(internal)?,
            root,
            started_at,
            needs_review,
            runtime_pid,
        })
    })
    .collect()
}

/// Older Daemons did not keep a session process fence. Preserve every
/// possibly running session, including aliases sharing one directory, on
/// upgrade or restore. The owner can review those original session IDs.
pub(super) fn backfill_session_workspaces(c: &Connection) -> Result<()> {
    let mut q = c.prepare(
        "SELECT s.session_id,json_extract(s.record_json,'$.active_turn_id'),s.updated_at,
                coalesce(json_extract(s.record_json,'$.cwd'),json_extract(a.config_json,'$.project.root'))
         FROM sessions s LEFT JOIN agents a ON a.agent_id=s.agent_id
         WHERE s.status IN ('running','waiting_permission')",
    ).map_err(internal)?;
    let records = q
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })
        .map_err(internal)?;
    for record in records {
        let (session, turn, updated_at, cwd) = record.map_err(internal)?;
        let Some(cwd) = cwd else {
            continue;
        };
        let root = root_key(Path::new(&cwd))?;
        c.execute(
            "INSERT INTO session_workspace_leases(session_id,lease_id,turn_id,root,started_at,needs_review) VALUES(?1,?2,?3,?4,?5,1)",
            params![session,Uuid::new_v4().to_string(),turn,root,updated_at],
        ).map_err(internal)?;
    }
    Ok(())
}

pub(super) fn reserve_in(
    c: &Connection,
    task: &TaskRecord,
    target: &WorkspaceTarget,
) -> Result<()> {
    let attempt = task
        .last_attempt_id
        .ok_or_else(|| MeshError::input("workspace occupant requires a tracked attempt"))?;
    c.execute(
        "INSERT INTO workspace_leases(task_id,attempt_id,root,mode,started_at) SELECT ?1,?2,?3,?4,started_at FROM task_attempts WHERE attempt_id=?2 ON CONFLICT(task_id) DO NOTHING",
        params![task.task_id.to_string(),attempt.to_string(),target.root,target.mode],
    ).map_err(internal)?;
    Ok(())
}

pub(super) fn finish_in(c: &Connection, task: &TaskRecord) -> Result<()> {
    // A prepared task can fail before spawning. An interrupted preparation
    // may still have a live Git child; an unconfirmed process also keeps its lease.
    let id = task.task_id.to_string();
    c.execute(
        "DELETE FROM workspace_leases WHERE task_id=?1 AND (phase='stopped' OR (phase='preparing' AND ?2))",
        params![id,task.status != TaskStatus::Unknown],
    ).map_err(internal)?;
    c.execute(
        "UPDATE workspace_leases SET needs_review=1 WHERE task_id=?1",
        [&id],
    )
    .map_err(internal)?;
    Ok(())
}

impl Store {
    pub fn require_unoccupied_workspace(&self, path: &Path) -> Result<()> {
        let key = root_key(path)?;
        self.read(|c| Self::require_free_in(c, &key))
    }

    fn require_free_in(c: &Connection, key: &str) -> Result<()> {
        let occupied: bool = c
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM workspace_leases WHERE root=?1 UNION ALL SELECT 1 FROM session_workspace_leases WHERE root=?1)",
                    [key],
                    |row| row.get(0),
                )
                .map_err(internal)?;
        if occupied {
            return Err(MeshError::new(
                ErrorCode::TaskConflict,
                "this repository still has a held workspace",
            ));
        }
        Ok(())
    }

    /// Serialize the final owner write with local task/session claims and revocation.
    /// Network transfer and human review must finish before this short fence.
    pub fn apply_workspace_return(
        &self,
        project: &hmesh_core::projects::Project,
        target: &NodeCard,
        envelope: &Envelope<TaskSubmit>,
        review: &str,
        apply: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let key = root_key(&project.path)?;
        let peer = target.node_id;
        self.transaction(|tx| {
            Self::require_free_in(tx,&key)?;
            let active:bool=tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM projects WHERE project_id=?1 AND path=?2 AND hidden=0)
                AND (?3=?4 OR EXISTS(SELECT 1 FROM trusted_peers WHERE peer_node_id=?3 AND public_key_fingerprint=?5 AND status='trusted'))",
                params![project.project_id,project.path.to_str(),peer.to_string(),envelope.sender_node_id.to_string(),target.fingerprint],
                |row|row.get(0)).map_err(internal)?;
            if !active {
                return Err(MeshError::new(ErrorCode::PermissionDenied,"workspace source or peer changed"));
            }
            if let Some(origin)=envelope.origin_authorization
                && native_delegation::origin_in(tx,origin.profile_id,peer!=envelope.sender_node_id)? != origin {
                return Err(MeshError::new(ErrorCode::PermissionDenied,"original delegation changed"));
            }
            let target=format!("{}:{review}",envelope.request_id);
            let replay:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM audit_records WHERE action='workspace.pull.apply' AND target=?1)",[&target],|row|row.get(0)).map_err(internal)?;
            if replay {
                return Err(MeshError::new(ErrorCode::TaskConflict,"workspace output already applied"));
            }
            audit_in(tx,None,"workspace.pull.apply",&target,"owner-confirmed",envelope.request_id)?;
            apply()
        })
    }
    pub fn workspace_leases(&self) -> Result<Vec<WorkspaceLease>> {
        self.read(|c| {
            leases_in(
                c,
                "ORDER BY l.needs_review DESC,l.started_at,l.task_id LIMIT 100",
                [],
            )
        })
    }

    pub fn workspace_lease(&self, task_id: Uuid) -> Result<Option<WorkspaceLease>> {
        self.read(|c| Ok(leases_in(c, "WHERE l.task_id=?1", [task_id.to_string()])?.pop()))
    }

    /// Claim the same directory namespace used by tasks. A detached worktree
    /// uses its own files, while creation of those worktrees keeps its Git lock.
    pub fn reserve_session_workspace(
        &self,
        id: Uuid,
        lease: Uuid,
        turn: Option<Uuid>,
        path: &Path,
    ) -> Result<Option<WorkspaceWait>> {
        let root = root_key(path)?;
        let turn = turn.map(|id| id.to_string());
        self.transaction(|tx| {
            let session = id.to_string();
            let lease = lease.to_string();
            let occupied: Option<(i64, bool)> = tx.query_row(
                "SELECT started_at,needs_review FROM (
                      SELECT started_at,needs_review FROM workspace_leases WHERE root=?1 AND mode='shared'
                      UNION ALL SELECT started_at,needs_review FROM session_workspace_leases WHERE root=?1 OR session_id=?2
                  ) ORDER BY needs_review DESC,started_at LIMIT 1",
                params![root,session], |r| Ok((r.get(0)?,r.get(1)?)),
            ).optional().map_err(internal)?;
            if let Some((occupied_since, needs_review)) = occupied {
                let since = tx.query_row(
                    "INSERT INTO session_workspace_waits VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(session_id) DO UPDATE SET
                       lease_id=excluded.lease_id,turn_id=excluded.turn_id,since=CASE WHEN session_workspace_waits.lease_id=excluded.lease_id THEN session_workspace_waits.since ELSE excluded.since END,
                       occupied_since=excluded.occupied_since,needs_review=excluded.needs_review
                     WHERE session_workspace_waits.lease_id<>excluded.lease_id OR session_workspace_waits.occupied_since<>excluded.occupied_since OR session_workspace_waits.needs_review<>excluded.needs_review RETURNING since",
                    params![session,lease,turn,now(),occupied_since,needs_review], |r|r.get(0),
                ).optional().map_err(internal)?;
                let since = match since {
                    Some(since) => since,
                    None => tx.query_row("SELECT since FROM session_workspace_waits WHERE session_id=?1", [&session], |r|r.get(0)).map_err(internal)?,
                };
                return Ok(Some(WorkspaceWait { since, occupied_since, needs_review }));
            }
            tx.execute("DELETE FROM session_workspace_waits WHERE session_id=?1", [&session]).map_err(internal)?;
            tx.execute("INSERT INTO session_workspace_leases(session_id,lease_id,turn_id,root,started_at) VALUES(?1,?2,?3,?4,?5)", params![session,lease,turn,root,now()]).map_err(internal)?;
            Ok(None)
        })
    }

    pub fn session_workspace_wait(
        &self,
        id: Uuid,
        turn: Option<Uuid>,
    ) -> Result<Option<WorkspaceWait>> {
        self.read(|c| c.query_row(
            "SELECT since,occupied_since,needs_review FROM session_workspace_waits WHERE session_id=?1 AND turn_id IS ?2",
            params![id.to_string(), turn.map(|id| id.to_string())], |r| Ok(WorkspaceWait { since:r.get(0)?,occupied_since:r.get(1)?,needs_review:r.get(2)? }),
        ).optional().map_err(internal))
    }

    pub fn task_workspace_wait(&self, id: Uuid) -> Result<Option<WorkspaceWait>> {
        self.read(|c| {
            let task = task_in(c, id)?;
            if task.status != TaskStatus::Queued {
                return Ok(None);
            }
            let Some(target) = target_in(c, &task)? else {
                return Ok(None);
            };
            let blocker = blocking_in(c, &target)?;
            Ok(blocker.map(|blocker| WorkspaceWait {
                since: task.updated_at,
                occupied_since: blocker.started_at(),
                needs_review: blocker.needs_review(),
            }))
        })
    }

    pub fn session_workspace_leases(&self) -> Result<Vec<SessionWorkspaceLease>> {
        self.read(|c| {
            session_leases_in(
                c,
                "ORDER BY needs_review DESC,started_at,session_id LIMIT 100",
                [],
            )
        })
    }

    pub fn session_workspace_lease(&self, id: Uuid) -> Result<Option<SessionWorkspaceLease>> {
        self.read(|c| Ok(session_leases_in(c, "WHERE session_id=?1", [id.to_string()])?.pop()))
    }

    pub fn session_workspace_process(&self, lease: Uuid, pid: u32) -> Result<()> {
        self.read(|c| {
            let changed = c.execute("UPDATE session_workspace_leases SET runtime_pid=?2 WHERE lease_id=?1 AND needs_review=0", params![lease.to_string(),pid]).map_err(internal)?;
            if changed == 1 { Ok(()) } else { Err(MeshError::new(ErrorCode::TaskConflict, "session workspace lease expired before ACP started")) }
        })
    }

    pub fn finish_session_workspace(&self, lease: Uuid, stopped: bool) -> Result<()> {
        self.transaction(|tx| {
            let id = lease.to_string();
            tx.execute(
                "DELETE FROM session_workspace_waits WHERE lease_id=?1",
                [&id],
            )
            .map_err(internal)?;
            let sql = if stopped {
                "DELETE FROM session_workspace_leases WHERE lease_id=?1"
            } else {
                "UPDATE session_workspace_leases SET needs_review=1 WHERE lease_id=?1"
            };
            tx.execute(sql, [&id]).map_err(internal)?;
            Ok(())
        })
    }

    pub fn recover_session_workspaces(&self) -> Result<()> {
        self.transaction(|tx| {
            tx.execute("UPDATE session_workspace_leases SET needs_review=1", [])
                .map_err(internal)?;
            tx.execute("DELETE FROM session_workspace_waits", [])
                .map_err(internal)?;
            Ok(())
        })
    }

    pub fn release_reviewed_session_workspace(&self, id: Uuid, lease: Uuid) -> Result<()> {
        self.transaction(|tx| {
            let changed = tx.execute("DELETE FROM session_workspace_leases WHERE session_id=?1 AND lease_id=?2 AND needs_review=1", params![id.to_string(),lease.to_string()]).map_err(internal)?;
            if changed != 1 { return Err(MeshError::new(ErrorCode::TaskConflict, "workspace is not held for review by that session lease")); }
            audit_in(tx,None,"workspace.session.release",&id.to_string(),"owner-confirmed",lease)?;
            Ok(())
        })
    }

    /// Check the captured configuration before it can touch a directory. Changes
    /// to the agent registry cannot silently move a claimed attempt to a new root.
    pub fn assert_workspace_lease(&self, task: &TaskRecord, config: &AgentConfig) -> Result<()> {
        let expected = WorkspaceTarget::from_config(task, config)?;
        let lease = self
            .workspace_lease(task.task_id)?
            .ok_or_else(|| MeshError::new(ErrorCode::TaskConflict, "workspace lease is missing"))?;
        if Some(lease.attempt_id) != task.last_attempt_id
            || lease.needs_review
            || lease.root != expected.root
            || lease.mode != expected.mode
        {
            return Err(MeshError::new(
                ErrorCode::TaskConflict,
                "workspace configuration changed after task claim",
            ));
        }
        Ok(())
    }

    pub fn workspace_process_starting(
        &self,
        attempt: Uuid,
        captured: &AgentConfig,
    ) -> Result<bool> {
        self.transaction(|tx| {
            let lost = || MeshError::new(ErrorCode::TaskConflict, "workspace lease lost before starting the Agent");
            let id: Option<String> = tx.query_row(
                "SELECT w.task_id FROM workspace_leases w JOIN task_attempts a USING(attempt_id)
                 WHERE w.attempt_id=?1 AND w.phase='preparing' AND w.needs_review=0 AND a.runtime_pid IS NULL",
                [attempt.to_string()], |r| r.get(0),
            ).optional().map_err(internal)?;
            let id = Uuid::parse_str(&id.ok_or_else(lost)?).map_err(internal)?;
            let task = task_in(tx, id)?;
            if task.last_attempt_id != Some(attempt) { return Err(lost()); }
            if task.status == TaskStatus::Cancelling {
                transition_in(tx, task, TaskStatus::Cancelled, None)?;
                return Ok(false);
            }
            if task.status != TaskStatus::Running { return Err(lost()); }
            use hmesh_core::task_approval::ApprovalStop;
            let reason = match task_approvals::binding_in(tx, id)? {
                Some(Some(_)) => {
                    let text: String = tx.query_row("SELECT config_json FROM agents WHERE agent_id=?1",
                        [task.agent_id.to_string()], |r| r.get(0)).map_err(internal)?;
                    let config: AgentConfig = decode(&text)?;
                    (encode(&config)? != encode(captured)?)
                        .then_some(ApprovalStop::ExecutionConfigurationChanged)
                }
                Some(None) => Some(ApprovalStop::LegacyApproval),
                None => None,
            };
            if let Some(reason) = reason {
                task_approvals::record_stop_in(tx, task, attempt, reason)?;
                return Ok(false);
            }
            tx.execute("UPDATE workspace_leases SET phase='may_be_running' WHERE attempt_id=?1",
                [attempt.to_string()]).map_err(internal)?;
            Ok(true)
        })
    }

    pub fn workspace_process_stopped(&self, attempt: Uuid) -> Result<()> {
        self.read(|c| {
            let changed = c.execute(
                "UPDATE workspace_leases SET phase='stopped' WHERE attempt_id=?1 AND phase='may_be_running' AND needs_review=0",
                [attempt.to_string()],
            ).map_err(internal)?;
            if changed != 1 { return Err(MeshError::new(ErrorCode::TaskConflict,"workspace lease lost before confirming Agent cleanup")); }
            Ok(())
        })
    }

    pub fn release_reviewed_workspace(&self, id: Uuid, attempt: Uuid) -> Result<()> {
        self.transaction(|tx| {
            let task = task_in(tx, id)?;
            if !task.status.is_terminal() || task.last_attempt_id != Some(attempt) {
                return Err(MeshError::new(ErrorCode::TaskConflict,"workspace can only be released for the matching terminal attempt"));
            }
            let changed = tx.execute(
                "DELETE FROM workspace_leases WHERE task_id=?1 AND attempt_id=?2 AND needs_review=1",
                params![id.to_string(),attempt.to_string()],
            ).map_err(internal)?;
            if changed != 1 { return Err(MeshError::new(ErrorCode::TaskConflict,"workspace is not held for review")); }
            append_in(tx,&task,"workspace",json!({"released_by_owner":true,"attempt_id":attempt}))?;
            audit_in(tx,None,"workspace.release",&id.to_string(),"owner-confirmed",Uuid::new_v4())?;
            Ok(())
        })
    }
}
