//! The checker process and the artifact transaction have separate lifetimes.
use super::*;
use hmesh_core::test_recipe::{EVIDENCE_PATH, TestDelivery, TestProcessExit, TestSealState};

impl Store {
    pub fn record_test_process_exit(
        &self,
        task_id: Uuid,
        attempt_id: Uuid,
        exit: TestProcessExit,
    ) -> Result<()> {
        self.transaction(|tx| {
            active_attempt(tx, task_id, attempt_id)?;
            record_in(tx, attempt_id, Some(exit), None)
        })
    }

    pub fn fail_test_delivery(
        &self,
        task_id: Uuid,
        attempt_id: Uuid,
        exit: Option<TestProcessExit>,
        process_tree_stopped: bool,
    ) -> Result<()> {
        let result = self.transaction(|tx| {
            let task = active_attempt(tx, task_id, attempt_id)?;
            if process_tree_stopped {
                tx.execute(
                    "UPDATE workspace_leases SET phase='stopped' WHERE attempt_id=?1 AND phase='may_be_running' AND needs_review=0",
                    [attempt_id.to_string()],
                ).map_err(internal)?;
            }
            record_in(tx, attempt_id, exit, Some(now()))?;
            let next = match (process_tree_stopped, task.status) {
                (true, TaskStatus::Running) => TaskStatus::Failed,
                (true, TaskStatus::Cancelling) => TaskStatus::Cancelled,
                _ => TaskStatus::Unknown,
            };
            transition_in(tx, task, next, Some(MeshError::new(
                ErrorCode::Internal, "test evidence could not be sealed",
            )))?;
            Ok(())
        });
        if let Ok(mut pending) = self.unrecorded_test_failures.lock() {
            if result
                .as_ref()
                .is_err_and(|error| error.code == ErrorCode::Internal)
            {
                pending.entry(attempt_id).or_insert(TestDelivery {
                    attempt_id,
                    process_exit: exit,
                    state: TestSealState::StorageUnavailable,
                    seal_failed_at: Some(now()),
                });
            } else {
                pending.remove(&attempt_id);
            }
        }
        result
    }

    pub fn test_delivery(&self, task: &TaskRecord) -> Result<Option<TestDelivery>> {
        let Some(attempt) = task
            .last_attempt_id
            .filter(|_| task.request.test_recipe.is_some())
        else {
            return Ok(None);
        };
        let pending = self
            .unrecorded_test_failures
            .lock()
            .ok()
            .and_then(|pending| pending.get(&attempt).cloned());
        self.read(|conn| {
            let (sealed, exited_at, exit_code, seal_failed_at): (bool, Option<i64>, Option<i32>, Option<i64>) = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM artifact_sets s JOIN artifact_snapshots a USING(task_id)
                               WHERE s.task_id=t.task_id AND s.attempt_id=t.attempt_id AND a.name=?3),
                        d.process_exited_at,d.exit_code,d.seal_failed_at
                 FROM task_attempts t LEFT JOIN test_delivery d USING(attempt_id)
                 WHERE t.task_id=?1 AND t.attempt_id=?2",
                params![task.task_id.to_string(),attempt.to_string(),EVIDENCE_PATH],
                |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
            ).map_err(internal)?;
            let state = if sealed {
                TestSealState::Sealed
            } else if seal_failed_at.is_some() {
                TestSealState::SealFailed
            } else if let Some(mut pending) = pending.filter(|_| !task.status.is_terminal()) {
                if let Some(observed_at) = exited_at {
                    pending.process_exit = Some(TestProcessExit { observed_at, exit_code });
                }
                return Ok(Some(pending));
            } else if task.status == TaskStatus::Unknown || (task.status.is_terminal() && exited_at.is_some()) {
                TestSealState::SealInterrupted
            } else if exited_at.is_some() {
                TestSealState::AwaitingSeal
            } else {
                return Ok(None);
            };
            Ok(Some(TestDelivery {
                attempt_id: attempt,
                process_exit: exited_at.map(|observed_at| TestProcessExit { observed_at, exit_code }),
                state,
                seal_failed_at,
            }))
        })
    }
}

fn active_attempt(conn: &Connection, id: Uuid, attempt: Uuid) -> Result<TaskRecord> {
    let task = task_in(conn, id)?;
    if task.last_attempt_id != Some(attempt)
        || task.request.test_recipe.is_none()
        || !matches!(task.status, TaskStatus::Running | TaskStatus::Cancelling)
    {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "test delivery attempt is no longer active",
        ));
    }
    Ok(task)
}

fn record_in(
    conn: &Connection,
    attempt: Uuid,
    exit: Option<TestProcessExit>,
    seal_failed_at: Option<i64>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO test_delivery VALUES (?1,?2,?3,?4)
         ON CONFLICT(attempt_id) DO UPDATE SET
             exit_code=CASE WHEN test_delivery.process_exited_at IS NULL THEN excluded.exit_code ELSE test_delivery.exit_code END,
             process_exited_at=coalesce(test_delivery.process_exited_at,excluded.process_exited_at),
             seal_failed_at=coalesce(test_delivery.seal_failed_at,excluded.seal_failed_at)",
        params![attempt.to_string(),exit.map(|item| item.observed_at),exit.and_then(|item| item.exit_code),seal_failed_at],
    ).map_err(internal)?;
    Ok(())
}
