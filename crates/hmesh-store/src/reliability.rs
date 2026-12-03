use super::*;

pub struct SnapshotEntry {
    pub name: String,
    pub bytes: Option<Vec<u8>>,
    pub error: Option<String>,
}
#[derive(Debug, Clone)]
pub struct SnapshotRecord {
    pub name: String,
    pub bytes: Option<Vec<u8>>,
    pub error: Option<String>,
    pub size_bytes: Option<usize>,
    pub sha256: Option<String>,
}
pub struct ArtifactSet {
    pub attempt_id: Uuid,
    pub configuration_sha256: String,
    pub captured_at: i64,
    pub expires_at: Option<i64>,
    pub entries: Vec<SnapshotRecord>,
}

pub struct ArtifactChunk {
    pub size: Option<usize>,
    pub bytes: Option<Vec<u8>>,
    pub error: Option<String>,
}

pub(super) fn scoped_admission(
    c: &Connection,
    request: &TaskSubmit,
    limits: &RuntimeOptions,
) -> Result<()> {
    let project = limits
        .project_limits
        .get(&request.project_id)
        .cloned()
        .unwrap_or_default();
    let agent = limits
        .agent_limits
        .get(&request.target_agent_id)
        .cloned()
        .unwrap_or_default();
    for (field, value, maximum) in [
        (
            "project_id",
            request.project_id.clone(),
            project.max_queue_depth,
        ),
        (
            "agent_id",
            request.target_agent_id.to_string(),
            agent.max_queue_depth,
        ),
    ] {
        let count: usize = c.query_row(&format!("SELECT count(*) FROM tasks WHERE status IN ('PENDING_APPROVAL','QUEUED','RUNNING','CANCELLING','WAITING_INPUT') AND json_extract(record_json,'$.{field}')=?1"), [value], |r|r.get(0)).map_err(internal)?;
        if count >= maximum {
            return Err(MeshError::new(
                ErrorCode::RateLimited,
                format!("{field} queue capacity reached"),
            ));
        }
    }
    Ok(())
}

fn all_in(c: &Connection, condition: &str) -> Result<Vec<TaskRecord>> {
    let mut q = c
        .prepare(&format!(
            "SELECT record_json FROM tasks WHERE {condition} ORDER BY created_at,task_id"
        ))
        .map_err(internal)?;
    q.query_map([], |r| r.get::<_, String>(0))
        .map_err(internal)?
        .map(|r| decode(&r.map_err(internal)?))
        .collect()
}
fn wait_reason(
    task: &TaskRecord,
    active: &[TaskRecord],
    limits: &RuntimeOptions,
) -> Option<&'static str> {
    if active.len() >= limits.max_concurrent_runs {
        return Some("global_limit");
    }
    let project = limits
        .project_limits
        .get(&task.project_id)
        .cloned()
        .unwrap_or_default();
    let agent = limits
        .agent_limits
        .get(&task.agent_id)
        .cloned()
        .unwrap_or_default();
    if active
        .iter()
        .filter(|t| t.agent_id == task.agent_id)
        .count()
        >= agent.max_concurrent_runs
    {
        return Some("agent_limit");
    }
    if active
        .iter()
        .filter(|t| t.project_id == task.project_id)
        .count()
        >= project.max_concurrent_runs
    {
        return Some("project_limit");
    }
    None
}
impl Store {
    /// Select the retention window for snapshots sealed through this handle.
    /// The deadline on snapshots already sealed remains unchanged.
    pub fn with_artifact_retention(mut self, seconds: u32) -> Self {
        self.artifact_retention_seconds = seconds;
        self
    }

    pub fn expire_artifact_bodies(&self) -> Result<()> {
        self.transaction(|tx| expire_artifact_bodies_in(tx, now()))
    }

    pub fn claim_next_with_limits(&self, limits: &RuntimeOptions) -> Result<Option<TaskRecord>> {
        self.transaction(|tx| {
            let active=all_in(tx,"status IN ('RUNNING','CANCELLING','WAITING_INPUT')")?;
            let mut queued=all_in(tx,"status='QUEUED'")?;
            let mut ranked=Vec::new();
            for task in queued.drain(..) {
                let ordinal:i64=tx.query_row("SELECT ordinal FROM project_dispatch WHERE project_id=?1",[&task.project_id],|r|r.get(0)).optional().map_err(internal)?.unwrap_or(0);
                ranked.push((ordinal,task));
            }
            ranked.sort_by_key(|(ordinal,t)|(*ordinal,t.created_at,t.task_id));
            for (_,mut task) in ranked {
                if super::write_grants::task_revoked(tx, &task)? || native_delegation::revoked_in(tx, hmesh_core::native_delegation::DelegationKind::Task, task.task_id)? {
                    super::write_grants::expire_task(tx, task)?;
                    continue;
                }
                if wait_reason(&task,&active,limits).is_some() {continue;}
                let workspace=workspace_leases::target_in(tx,&task)?;
                if let Some(target)=&workspace && workspace_leases::blocking_in(tx,target)?.is_some() {continue;}
                if !native_delegation::start_in(tx, hmesh_core::native_delegation::DelegationKind::Task, task.task_id, native_delegation::StartAction::Reserve)? {continue;}
                task.last_attempt_id=Some(Uuid::new_v4());
                let task=transition_in(tx,task,TaskStatus::Running,None)?;
                tx.execute("INSERT INTO task_attempts(attempt_id,task_id,status,started_at) VALUES(?1,?2,'RUNNING',?3)",params![task.last_attempt_id.map(|id|id.to_string()),task.task_id.to_string(),now()]).map_err(internal)?;
                if let Some(target)=&workspace {workspace_leases::reserve_in(tx,&task,target)?;}
                tx.execute("INSERT INTO project_dispatch(project_id,ordinal) VALUES(?1,(SELECT COALESCE(max(ordinal),0)+1 FROM project_dispatch)) ON CONFLICT(project_id) DO UPDATE SET ordinal=excluded.ordinal",[&task.project_id]).map_err(internal)?;
                return Ok(Some(task));
            }
            Ok(None)
        })
    }
    pub fn queue_status(&self, limits: &RuntimeOptions) -> Result<Value> {
        self.read(|c| {
            let active=all_in(c,"status IN ('RUNNING','CANCELLING','WAITING_INPUT')")?;
            let queued=all_in(c,"status='QUEUED'")?;
            let mut rows=Vec::new();
            for task in queued {
                let blocker=match workspace_leases::target_in(c,&task)? {
                    Some(target)=>workspace_leases::blocking_in(c,&target)?,
                    None=>None,
                };
                let reason=match &blocker {
                    Some(lease) if lease.needs_review()=>"workspace_recovery",
                    Some(_)=>"shared_workspace",
                    None=>wait_reason(&task,&active,limits).unwrap_or(
                        if native_delegation::start_in(c,hmesh_core::native_delegation::DelegationKind::Task,task.task_id,native_delegation::StartAction::Observe)? {
                            "ready"
                        } else { "waiting_origin_confirmation" }
                    ),
                };
                let mut row=json!({"task_id":task.task_id,"project_id":task.project_id,"agent_id":task.agent_id,"reason":reason});
                if let Some(lease)=blocker {
                    row["workspace_blocker"]=lease.view();
                }
                rows.push(row);
            }
            Ok(json!({"running":active.len(),"limits":limits,"waiting":rows}))
        })
    }
    /// Commit a successful completion and its entire artifact set together. Never overwrite a sealed set.
    pub fn complete_with_artifacts(
        &self,
        id: Uuid,
        attempt: Uuid,
        digest: &str,
        entries: &[SnapshotEntry],
    ) -> Result<TaskRecord> {
        self.seal_artifacts(id, attempt, digest, entries, None)
    }

    pub fn complete_test(
        &self,
        evidence: hmesh_core::test_recipe::TestEvidence,
        digest: &str,
        entries: &[SnapshotEntry],
    ) -> Result<TaskRecord> {
        self.seal_artifacts(
            evidence.task_id,
            evidence.attempt_id,
            digest,
            entries,
            Some(evidence),
        )
    }

    fn seal_artifacts(
        &self,
        id: Uuid,
        attempt: Uuid,
        digest: &str,
        entries: &[SnapshotEntry],
        test: Option<hmesh_core::test_recipe::TestEvidence>,
    ) -> Result<TaskRecord> {
        use hmesh_core::test_recipe::{EVIDENCE_PATH, TestVerdict};
        let reserved = if test.is_some() {
            hmesh_core::test_recipe::MAX_REPORT_BYTES
        } else {
            0
        };
        if entries.len() + usize::from(test.is_some()) > 16
            || entries
                .iter()
                .map(|e| e.bytes.as_ref().map_or(0, Vec::len))
                .sum::<usize>()
                > 32 * 1024 * 1024 - reserved
            || entries.iter().any(|e| {
                e.bytes.as_ref().is_some_and(|b| b.len() > 10 * 1024 * 1024)
                    || e.name.is_empty()
                    || e.name == EVIDENCE_PATH
                    || std::path::Path::new(&e.name)
                        .components()
                        .any(|c| !matches!(c, std::path::Component::Normal(_)))
            })
        {
            return Err(MeshError::input("artifact snapshot limits exceeded"));
        }
        self.transaction(|tx| {
            let task = task_in(tx, id)?;
            if task.last_attempt_id != Some(attempt)
                || !(task.status == TaskStatus::Running
                    || (test.is_some() && task.status == TaskStatus::Cancelling))
                || task.request.test_recipe.as_ref()
                    != test.as_ref().map(|receipt| &receipt.recipe.reference)
            {
                return Err(MeshError::new(
                    ErrorCode::TaskConflict,
                    "completion attempt is no longer active",
                ));
            }
            let captured_at = now();
            let expires_at = captured_at + i64::from(self.artifact_retention_seconds);
            tx.execute(
                "INSERT INTO artifact_sets(task_id,attempt_id,config_digest,created_at,expires_at) VALUES(?1,?2,?3,?4,?5)",
                params![id.to_string(), attempt.to_string(), digest, captured_at, expires_at],
            )
            .map_err(internal)?;
            for entry in entries {
                if test.as_ref().is_some_and(|e| {
                    e.verdict != TestVerdict::Passed || task.status == TaskStatus::Cancelling
                }) {
                    break;
                }
                snapshot_in(
                    tx,
                    id,
                    &entry.name,
                    entry.bytes.as_deref(),
                    entry.error.as_deref(),
                )?;
            }
            if let Some(mut test) = test {
                if task.status == TaskStatus::Cancelling
                    && !matches!(
                        test.verdict,
                        TestVerdict::ProcessUnknown | TestVerdict::Interrupted
                    )
                {
                    test.verdict = TestVerdict::Cancelled;
                }
                let (next, error) = match test.verdict {
                    TestVerdict::Passed => (TaskStatus::Succeeded, None),
                    TestVerdict::Cancelled => (TaskStatus::Cancelled, None),
                    TestVerdict::ProcessUnknown | TestVerdict::Interrupted => (
                        TaskStatus::Unknown,
                        Some(MeshError::new(
                            ErrorCode::TaskUnknown,
                            "test process completion could not be confirmed",
                        )),
                    ),
                    _ => (
                        TaskStatus::Failed,
                        Some(MeshError::new(
                            ErrorCode::FailedNeedsInput,
                            "test recipe did not pass. Check the sealed test evidence",
                        )),
                    ),
                };
                let bytes = serde_json::to_vec(&test).map_err(internal)?;
                if bytes.len() > reserved {
                    return Err(MeshError::input(
                        "test evidence is over the snapshot budget",
                    ));
                }
                snapshot_in(tx, id, EVIDENCE_PATH, Some(&bytes), None)?;
                let task = if next == TaskStatus::Cancelled && task.status == TaskStatus::Running {
                    transition_in(tx, task, TaskStatus::Cancelling, None)?
                } else {
                    task
                };
                return transition_in(tx, task, next, error);
            }
            Self::mark_agent_verified_in(tx, task.agent_id)?;
            transition_in(tx, task, TaskStatus::Succeeded, None)
        })
    }
    pub fn artifact_set(&self, id: Uuid) -> Result<Option<ArtifactSet>> {
        self.read(|c| {
            let set: Option<(String, String, i64, Option<i64>)> = c.query_row(
                "SELECT attempt_id,config_digest,created_at,expires_at FROM artifact_sets WHERE task_id=?1",
                [id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            ).optional().map_err(internal)?;
            let Some((attempt, digest, captured_at, expires_at)) = set else {
                return Ok(None);
            };
            let mut q = c.prepare(
                "SELECT name,CASE WHEN ?2 THEN NULL ELSE bytes END,
                        CASE WHEN ?2 AND bytes IS NOT NULL THEN 'expired' ELSE error END,
                        size_bytes,sha256 FROM artifact_snapshots WHERE task_id=?1 ORDER BY name",
            ).map_err(internal)?;
            let entries=q.query_map(params![id.to_string(), expires_at.is_some_and(|expiry| expiry <= now())],|r|Ok(SnapshotRecord{name:r.get(0)?,bytes:r.get(1)?,error:r.get(2)?,size_bytes:r.get(3)?,sha256:r.get(4)?})).map_err(internal)?
                .map(|row| row.map(check_snapshot)).collect::<std::result::Result<Vec<_>,_>>().map_err(internal)?;
            Ok(Some(ArtifactSet {
                attempt_id: Uuid::parse_str(&attempt).map_err(internal)?,
                configuration_sha256: digest,
                captured_at,
                expires_at,
                entries,
            }))
        })
    }
    pub fn artifact_chunk(
        &self,
        task: Uuid,
        attempt: Uuid,
        path: &str,
        offset: u32,
    ) -> Result<Option<ArtifactChunk>> {
        self.read(|c| {
            c.query_row(
                "SELECT CASE WHEN a.expires_at IS NULL OR a.expires_at>?6 THEN length(s.bytes) END,
                        CASE WHEN a.expires_at IS NULL OR a.expires_at>?6 THEN substr(s.bytes,?4,?5) END,
                        CASE WHEN a.expires_at<=?6 AND s.bytes IS NOT NULL THEN 'expired' ELSE s.error END,
                        s.size_bytes,s.sha256
                 FROM artifact_snapshots s JOIN artifact_sets a USING(task_id)
                 WHERE s.task_id=?1 AND a.attempt_id=?2 AND s.name=?3",
                params![task.to_string(),attempt.to_string(),path,i64::from(offset)+1,hmesh_core::ARTIFACT_CHUNK_BYTES,now()],
                |row| {
                    let size = row.get::<_, Option<usize>>(0)?;
                    let bytes = row.get::<_, Option<Vec<u8>>>(1)?;
                    let error = row.get::<_, Option<String>>(2)?;
                    let recorded_size = row.get::<_, Option<usize>>(3)?;
                    let recorded_sha256 = row.get::<_, Option<String>>(4)?;
                    let complete = bytes.as_deref().filter(|body| offset == 0 && size == Some(body.len()));
                    let mismatches = recorded_sha256.as_ref().zip(complete)
                        .is_some_and(|(hash, body)| *hash != hmesh_security::sha256_hex(body));
                    if error.is_none() && (mismatches || (recorded_size.is_some() && recorded_size != size)) {
                        return Ok(ArtifactChunk { size:None, bytes:None, error:Some("snapshot_corrupt".into()) });
                    }
                    Ok(ArtifactChunk { size, bytes, error })
                },
            ).optional().map_err(internal)
        })
    }
    pub fn workspace_put(&self, id: Uuid, record: &Value) -> Result<()> {
        self.read(|c|{c.execute("INSERT INTO workspaces VALUES(?1,?2) ON CONFLICT(task_id) DO UPDATE SET record_json=excluded.record_json",params![id.to_string(),encode(record)?]).map_err(internal)?;Ok(())})
    }
    pub fn workspace(&self, id: Uuid) -> Result<Option<Value>> {
        self.read(|c| {
            c.query_row(
                "SELECT record_json FROM workspaces WHERE task_id=?1",
                [id.to_string()],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(internal)?
            .map(|v| decode(&v))
            .transpose()
        })
    }
}

pub(super) fn expire_artifact_bodies_in(conn: &Connection, checked_at: i64) -> Result<()> {
    conn.execute(
        "UPDATE artifact_snapshots SET bytes=NULL,error='expired' WHERE bytes IS NOT NULL
         AND task_id IN (SELECT task_id FROM artifact_sets WHERE expires_at<=?1)",
        [checked_at],
    )
    .map_err(internal)?;
    Ok(())
}

fn snapshot_in(
    conn: &Connection,
    id: Uuid,
    name: &str,
    bytes: Option<&[u8]>,
    error: Option<&str>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO artifact_snapshots(task_id,name,bytes,error,size_bytes,sha256) VALUES(?1,?2,?3,?4,?5,?6)",
        params![id.to_string(),name,bytes,error,bytes.map(<[u8]>::len),bytes.map(hmesh_security::sha256_hex)],
    ).map_err(internal)?;
    Ok(())
}

pub(super) fn backfill_snapshot_identities(conn: &Connection) -> Result<()> {
    let mut query = conn.prepare(
        "SELECT task_id,name,bytes FROM artifact_snapshots WHERE bytes IS NOT NULL AND sha256 IS NULL",
    ).map_err(internal)?;
    let pending = query
        .query_map([], |row| {
            let bytes: Vec<u8> = row.get(2)?;
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                bytes.len(),
                hmesh_security::sha256_hex(&bytes),
            ))
        })
        .map_err(internal)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(internal)?;
    let mut update = conn
        .prepare(
            "UPDATE artifact_snapshots SET size_bytes=?3,sha256=?4 WHERE task_id=?1 AND name=?2",
        )
        .map_err(internal)?;
    for (id, name, size, hash) in pending {
        update
            .execute(params![id, name, size, hash])
            .map_err(internal)?;
    }
    Ok(())
}

fn check_snapshot(mut record: SnapshotRecord) -> SnapshotRecord {
    if let Some(bytes) = record.bytes.as_ref() {
        let hash = hmesh_security::sha256_hex(bytes);
        if record.size_bytes.is_some_and(|size| size != bytes.len())
            || record.sha256.as_ref().is_some_and(|sealed| *sealed != hash)
        {
            record.error = Some("snapshot_corrupt".into());
            record.bytes = None;
        } else {
            record.size_bytes = Some(bytes.len());
            record.sha256 = Some(hash);
        }
    } else if record.size_bytes.is_some() && record.error.is_none() {
        record.error = Some("snapshot_corrupt".into());
    }
    record
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_full_during_completion_rolls_back_the_seal_and_success() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(&temp.path().join("db")).unwrap();
        let envelope = Envelope::new(
            Uuid::new_v4(),
            "task.submit",
            TaskSubmit::new(Uuid::new_v4(), "fixture", "no model"),
        );
        let task = store.admit(Uuid::new_v4(), &envelope, false, 20).unwrap();
        let active = store.claim_next().unwrap().unwrap();
        store
            .read(|c| {
                let pages: i64 = c
                    .pragma_query_value(None, "page_count", |r| r.get(0))
                    .map_err(internal)?;
                c.pragma_update(None, "max_page_count", pages)
                    .map_err(internal)
            })
            .unwrap();
        let entry = SnapshotEntry {
            name: "out.bin".into(),
            bytes: Some(vec![1; 1024 * 1024]),
            error: None,
        };
        let error = store
            .complete_with_artifacts(
                task.task_id,
                active.last_attempt_id.unwrap(),
                "config",
                &[entry],
            )
            .unwrap_err();
        assert!(error.message.to_ascii_lowercase().contains("full"));
        assert_eq!(
            store.task(task.task_id).unwrap().status,
            TaskStatus::Running
        );
        assert!(store.artifact_set(task.task_id).unwrap().is_none());
    }
}
