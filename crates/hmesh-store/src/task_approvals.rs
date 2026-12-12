use super::*;
use hmesh_core::task_approval::{ApprovalBinding, ApprovalStop, ApprovalStopEvidence};

impl Store {
    /// An outer `Some` with no binding identifies an approval from before the upgrade.
    pub fn task_approval_binding(&self, task: Uuid) -> Result<Option<Option<ApprovalBinding>>> {
        self.read(|conn| binding_in(conn, task))
    }

    /// Save proof only while the same attempt holds the before-spawn fence.
    pub fn stop_invalidated_approval(&self, task: &TaskRecord, reason: ApprovalStop) -> Result<()> {
        self.transaction(|tx| {
            let current = task_in(tx, task.task_id)?;
            if current.status == TaskStatus::Cancelling && current.last_attempt_id == task.last_attempt_id {
                transition_in(tx, current, TaskStatus::Cancelled, None)?;
                return Ok(());
            }
            let attempt = task.last_attempt_id.ok_or_else(|| MeshError::new(ErrorCode::TaskConflict, "approval check has no execution attempt"))?;
            let before_launch = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspace_leases w JOIN task_attempts a USING(attempt_id)
                    WHERE w.task_id=?1 AND w.attempt_id=?2 AND w.phase='preparing'
                      AND w.needs_review=0 AND a.runtime_pid IS NULL)",
                params![task.task_id.to_string(),attempt.to_string()], |r| r.get::<_,bool>(0),
            ).map_err(internal)?;
            if current.status != TaskStatus::Running || current.last_attempt_id != Some(attempt) || !before_launch {
                return Err(MeshError::new(ErrorCode::TaskConflict, "cannot prove the attempt stopped before launch"));
            }
            record_stop_in(tx, current, attempt, reason)
        })
    }

    pub fn approval_stop(&self, task: &TaskRecord) -> Result<Option<ApprovalStopEvidence>> {
        self.read(|c| approval_stop_in(c, task))
    }

    /// Preliminary check for a draft. Admission repeats it in its own transaction.
    pub fn validate_task_replacement(
        &self,
        node: Uuid,
        origin: Uuid,
        task: &TaskSubmit,
    ) -> Result<()> {
        if task.replaces_request_id.is_none() {
            return Ok(());
        }
        self.read(|c| validate_replacement_in(c, node, origin, task.task_id, task))
    }
}

pub(super) fn binding_in(conn: &Connection, task: Uuid) -> Result<Option<Option<ApprovalBinding>>> {
    let row: Option<Option<String>> = conn
        .query_row(
            "SELECT binding_json FROM task_approvals WHERE task_id=?1",
            [task.to_string()],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    row.map(|binding| binding.as_deref().map(decode).transpose())
        .transpose()
}

/// The caller holds a transaction and has already checked the same preparing lease.
pub(super) fn record_stop_in(
    tx: &Transaction<'_>,
    task: TaskRecord,
    attempt: Uuid,
    reason: ApprovalStop,
) -> Result<()> {
    let evidence = ApprovalStopEvidence {
        reason,
        attempt_id: Some(attempt),
        observed_at: now(),
    };
    let changed = tx.execute(
        "UPDATE task_approvals SET stopped_before_launch_json=?2 WHERE task_id=?1 AND stopped_before_launch_json IS NULL",
        params![task.task_id.to_string(), encode(&evidence)?],
    ).map_err(internal)?;
    if changed != 1 {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "no active approval for this attempt",
        ));
    }
    transition_in(
        tx,
        task,
        TaskStatus::Failed,
        Some(MeshError::new(
            ErrorCode::PermissionDenied,
            reason.message(),
        )),
    )?;
    Ok(())
}

fn approval_stop_in(conn: &Connection, task: &TaskRecord) -> Result<Option<ApprovalStopEvidence>> {
    if task.status == TaskStatus::Expired && task.last_attempt_id.is_none() {
        return Ok(Some(ApprovalStopEvidence {
            reason: if task
                .error
                .as_ref()
                .is_some_and(|e| e.message == super::write_grants::WITHDRAWN)
            {
                ApprovalStop::ExecutionAuthorizationChanged
            } else {
                ApprovalStop::Expired
            },
            attempt_id: None,
            observed_at: task.updated_at,
        }));
    }
    if task.status != TaskStatus::Failed {
        return Ok(None);
    }
    let evidence: Option<String> = conn.query_row(
        "SELECT stopped_before_launch_json FROM task_approvals WHERE task_id=?1 AND stopped_before_launch_json IS NOT NULL",
        [task.task_id.to_string()], |r| r.get(0),
    ).optional().map_err(internal)?;
    let evidence: Option<ApprovalStopEvidence> = evidence.as_deref().map(decode).transpose()?;
    Ok(evidence
        .filter(|proof| proof.attempt_id.is_some() && proof.attempt_id == task.last_attempt_id))
}

pub(super) fn validate_replacement_in(
    conn: &Connection,
    node: Uuid,
    origin: Uuid,
    request: Uuid,
    task: &TaskSubmit,
) -> Result<()> {
    let Some(previous) = task.replaces_request_id else {
        return Ok(());
    };
    let invalid = || {
        MeshError::new(
            ErrorCode::TaskConflict,
            "the original request has no matching approval stop before launch",
        )
    };
    if previous == request {
        return Err(invalid());
    }
    let original: Option<String> = conn
        .query_row(
            "SELECT task_id FROM request_dedup WHERE sender_node_id=?1 AND request_id=?2",
            params![origin.to_string(), previous.to_string()],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    let original = Uuid::parse_str(&original.ok_or_else(invalid)?).map_err(internal)?;
    let original = task_in(conn, original)?;
    if original.target_node_id != node
        || original.origin_node_id != origin
        || original.agent_id != task.target_agent_id
        || original.project_id != task.project_id
        || approval_stop_in(conn, &original)?.is_none()
    {
        return Err(invalid());
    }
    let prior = original.request;
    if prior.network.is_some() {
        return Err(MeshError::input(
            "a capability-selected task requires fresh discovery and a new unlinked request",
        ));
    }
    if prior.input_patch.is_some() && task.input_patch.is_none()
        || prior.git_version.is_some() && task.git_version.is_none()
        || prior.test_recipe.is_some() && task.test_recipe.is_none()
        || prior.acceptance_contract.is_some() && task.acceptance_contract.is_none()
        || !prior.inputs.is_empty() && task.inputs.is_empty()
        || prior.expected_artifacts.iter().flatten().any(|path| {
            !task
                .expected_artifacts
                .iter()
                .flatten()
                .any(|current| current == path)
        })
        || prior
            .expected_tools
            .as_ref()
            .is_some_and(|tools| task.expected_tools.as_ref() != Some(tools))
    {
        return Err(MeshError::input(
            "a replacement must preserve the original execution constraints and explicitly bind new Git input, when needed",
        ));
    }
    Ok(())
}
