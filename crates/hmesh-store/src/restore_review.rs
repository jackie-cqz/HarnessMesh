//! Isolate an offline restore before its saved work or authorizations can run.
use super::*;
use hmesh_core::{
    development::WorkflowRun,
    sessions::{SessionRecord, SessionStatus, SessionTurnStatus},
};
use rusqlite::OpenFlags;
use serde::Deserialize;

const UNCERTAIN: &str = "backup restored from an earlier point. Reconcile the original execution before submitting new work";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestoreReview {
    pub review_id: Uuid,
    pub restored_at: i64,
    pub tasks_to_reconcile: usize,
    pub sessions_to_reconcile: usize,
    pub workflows_to_reconcile: usize,
    pub previously_shared_projects: Vec<String>,
}

fn review_in(c: &Connection) -> Result<Option<RestoreReview>> {
    let json: Option<String> = c
        .query_row(
            "SELECT record_json FROM restore_review WHERE singleton=1",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    json.as_deref().map(decode).transpose()
}

fn quarantine_tasks(tx: &Transaction) -> Result<usize> {
    let mut q = tx.prepare("SELECT record_json FROM tasks WHERE status IN ('CREATED','PENDING_APPROVAL','QUEUED','RUNNING','WAITING_INPUT','CANCELLING')").map_err(internal)?;
    let tasks = q
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(internal)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(internal)?;
    for row in &tasks {
        let task: TaskRecord = decode(row)?;
        if task.last_attempt_id.is_some()
            && let Some(target) = workspace_leases::target_in(tx, &task)?
        {
            workspace_leases::reserve_in(tx, &task, &target)?;
        }
        transition_in(
            tx,
            task,
            TaskStatus::Unknown,
            Some(MeshError::new(ErrorCode::TaskUnknown, UNCERTAIN)),
        )?;
    }
    Ok(tasks.len())
}

fn quarantine_sessions(tx: &Transaction) -> Result<usize> {
    let mut q = tx.prepare("SELECT record_json FROM sessions WHERE status IN ('pending_approval','running','waiting_permission')").map_err(internal)?;
    let rows = q
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(internal)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(internal)?;
    for row in &rows {
        let mut session: SessionRecord = decode(row)?;
        session.status = if session.status == SessionStatus::PendingApproval
            && session.shared_turn_from.is_none()
        {
            SessionStatus::Closed
        } else {
            SessionStatus::Idle
        };
        session.pending_message = None;
        session.shared_turn_from = None;
        session.stop_requested = None;
        session.last_stop_reason = Some("restore_review".into());
        session.last_error = Some(UNCERTAIN.into());
        session.updated_at = now();
        let events = [(
            "status",
            json!({"status":session.status,"message":UNCERTAIN}),
        )];
        if let Some(turn) = session.active_turn_id.take() {
            session_turns::finish_in(
                tx,
                &session,
                turn,
                SessionTurnOutcome {
                    status: SessionTurnStatus::Interrupted,
                    final_text: None,
                    stop_reason: Some("restore_review".into()),
                    error: Some(UNCERTAIN.into()),
                },
                &events,
            )?;
        } else {
            sessions::update_session_in(tx, &session)?;
            sessions::append_events_in(tx, session.session_id, &events)?;
        }
    }
    Ok(rows.len())
}

fn quarantine_workflows(tx: &Transaction) -> Result<usize> {
    let mut q = tx.prepare("SELECT record_json FROM managed_records WHERE kind='workflow' AND json_extract(record_json,'$.state') NOT IN ('completed','cancelled','result_unconfirmed')").map_err(internal)?;
    let rows = q
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(internal)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(internal)?;
    for row in &rows {
        let mut run: WorkflowRun = decode(row)?;
        run.state = "result_unconfirmed".into();
        run.last_error = Some(ErrorCode::TaskUnknown);
        run.updated_at = now();
        run.revision += 1;
        tx.execute(
            "UPDATE managed_records SET record_json=?2 WHERE kind='workflow' AND id=?1",
            params![run.spec.id.to_string(), encode(&run)?],
        )
        .map_err(internal)?;
    }
    Ok(rows.len())
}

impl Store {
    /// Publish the restore guard and quarantine saved execution in the same
    /// transaction, before the staging directory is visible to a daemon.
    pub fn prepare_restored_state(path: &Path) -> Result<RestoreReview> {
        let store = Self::open(path)?;
        let review = store.transaction(|tx| {
            let review_id = Uuid::new_v4();
            execution_ledger::rotate_restored_ledger(tx, review_id)?;
            // Legacy backups did not record a retention window. Use a bounded
            // deadline from their original capture while peer access is closed.
            tx.execute(
                "UPDATE artifact_sets SET expires_at=CASE WHEN created_at>0 THEN created_at+?1 ELSE 0 END
                 WHERE expires_at IS NULL",
                [DEFAULT_ARTIFACT_RETENTION_SECONDS],
            ).map_err(internal)?;
            reliability::expire_artifact_bodies_in(tx, now())?;
            let mut previously_shared_projects = {
                let mut q = tx.prepare("SELECT project_id FROM projects WHERE shared=1 ORDER BY project_id").map_err(internal)?;
                q.query_map([], |r| r.get(0)).map_err(internal)?
                    .collect::<rusqlite::Result<Vec<String>>>().map_err(internal)?
            };
            tx.execute_batch(
                "UPDATE projects SET shared=0 WHERE shared=1;
                 DELETE FROM outbound_input_reviews;
                 DELETE FROM native_receiver_grants;
                 DELETE FROM device_grants;
                 UPDATE native_receivers SET enabled=0;
                 UPDATE native_discovery SET enabled=0,cards_json=NULL,expires_at=NULL;
                 UPDATE native_profiles SET profile_json=json_set(profile_json,
                     '$.scope','denied','$.local_generation',abs(random()),'$.cross_generation',abs(random()));
                 UPDATE native_delegations SET revoked=1, delivered=0, nonce=NULL, permitted=0;

                 DELETE FROM node_secrets WHERE name='find_key';
                 DELETE FROM pair_challenges;
                 UPDATE pair_requests SET record_json=json_set(record_json,'$.status',
                    CASE json_extract(record_json,'$.direction') WHEN 'incoming' THEN 'declined' ELSE 'cancelled' END)
                 WHERE json_extract(record_json,'$.status')='pending';",
            ).map_err(internal)?;
            let previous = review_in(tx)?;
            if let Some(previous) = &previous {
                previously_shared_projects.extend(previous.previously_shared_projects.iter().cloned());
                previously_shared_projects.sort();
                previously_shared_projects.dedup();
            }
            let review = RestoreReview {
                review_id,
                restored_at: now(),
                tasks_to_reconcile: quarantine_tasks(tx)? + previous.as_ref().map_or(0, |r| r.tasks_to_reconcile),
                sessions_to_reconcile: quarantine_sessions(tx)? + previous.as_ref().map_or(0, |r| r.sessions_to_reconcile),
                workflows_to_reconcile: quarantine_workflows(tx)? + previous.as_ref().map_or(0, |r| r.workflows_to_reconcile),
                previously_shared_projects,
            };
            tx.execute("INSERT OR REPLACE INTO restore_review VALUES(1,?1)", [encode(&review)?]).map_err(internal)?;
            Ok(review)
        })?;
        // Restore publishes only this database file.
        store.read(|c| {
            c.execute_batch("PRAGMA journal_mode=DELETE;")
                .map_err(internal)
        })?;
        Ok(review)
    }

    pub fn restore_review(&self) -> Result<Option<RestoreReview>> {
        self.read(review_in)
    }

    /// Check a node directory without creating a database or migrating it.
    pub fn read_restore_review(path: &Path) -> Result<Option<RestoreReview>> {
        let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(internal)?;
        let exists: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='restore_review' AND type='table')",
            [], |r| r.get(0),
        ).map_err(internal)?;
        if exists { review_in(&c) } else { Ok(None) }
    }

    pub fn finish_restore_review(&self, owner: Uuid, id: Uuid, retained: &[Uuid]) -> Result<()> {
        self.transaction(|tx| {
            if review_in(tx)?.is_none_or(|review| review.review_id != id) {
                return Err(MeshError::new(
                    ErrorCode::TaskConflict,
                    "restore review has changed",
                ));
            }
            let mut q = tx
                .prepare("SELECT peer_node_id FROM trusted_peers WHERE status='trusted'")
                .map_err(internal)?;
            let peers = q
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(internal)?
                .map(|row| Uuid::parse_str(&row.map_err(internal)?).map_err(internal))
                .collect::<Result<Vec<_>>>()?;
            if retained.iter().any(|id| !peers.contains(id)) {
                return Err(MeshError::input(
                    "only peers trusted in the backup can be retained",
                ));
            }
            for peer in peers.into_iter().filter(|id| !retained.contains(id)) {
                tx.execute(
                    "UPDATE trusted_peers SET status='revoked' WHERE peer_node_id=?1",
                    [peer.to_string()],
                )
                .map_err(internal)?;
                audit_in(
                    tx,
                    Some(owner),
                    "backup.peer",
                    &peer.to_string(),
                    "revoked",
                    id,
                )?;
            }
            for peer in retained {
                audit_in(
                    tx,
                    Some(owner),
                    "backup.peer",
                    &peer.to_string(),
                    "retained",
                    id,
                )?;
            }
            // Restoring a peer's identity does not resurrect grants that
            // might have been revoked after this backup.
            tx.execute("DELETE FROM agent_access", [])
                .map_err(internal)?;
            tx.execute("DELETE FROM restore_review WHERE singleton=1", [])
                .map_err(internal)?;
            audit_in(
                tx,
                Some(owner),
                "backup.resume",
                &id.to_string(),
                "reviewed",
                id,
            )
        })
    }
}
