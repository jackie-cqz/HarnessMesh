//! Guard the actual cwd from before ACP startup through the last turn update.
use super::*;
use hmesh_store::{Store, WorkspaceWait};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct TurnWorkspace {
    store: Store,
    session: Uuid,
    turn: Option<Uuid>,
    lease: Uuid,
    root: PathBuf,
    may_be_working: AtomicBool,
    finished: bool,
}

fn canonical(path: &Path) -> Result<PathBuf> {
    std::fs::canonicalize(path)
        .ok()
        .filter(|root| root.is_dir())
        .ok_or_else(|| {
            MeshError::new(
                ErrorCode::AgentUnavailable,
                "session workspace is unavailable",
            )
        })
}

fn root(s: &AppState, record: &SessionRecord) -> Result<PathBuf> {
    match &record.cwd {
        Some(cwd) => canonical(cwd),
        None => canonical(&s.store.agent(record.agent_id)?.1.project.root),
    }
}

impl TurnWorkspace {
    pub(super) fn new(s: &AppState, record: &SessionRecord) -> Result<Self> {
        Ok(Self {
            store: s.store.clone(),
            session: record.session_id,
            turn: record.active_turn_id,
            lease: Uuid::new_v4(),
            root: root(s, record)?,
            may_be_working: AtomicBool::new(false),
            finished: false,
        })
    }

    pub(super) fn verify_root(&self, cwd: &Path) -> Result<()> {
        if canonical(cwd)? != self.root {
            return Err(MeshError::new(
                ErrorCode::TaskConflict,
                "session workspace changed while waiting",
            ));
        }
        Ok(())
    }

    pub(super) fn acquire_idle(&self, s: &AppState) -> Result<()> {
        let _guard = s
            .sessions
            .starting
            .lock()
            .map_err(|_| MeshError::new(ErrorCode::Internal, "session lock poisoned"))?;
        let record = s.store.session(self.session)?;
        if *s.shutdown.borrow()
            || record.status != SessionStatus::Idle
            || record.active_turn_id != self.turn
            || root(s, &record)? != self.root
        {
            return Err(MeshError::new(
                ErrorCode::TaskConflict,
                "session changed before agent setup",
            ));
        }
        check_turn_access(s, &record)?;
        if s.store
            .reserve_session_workspace(self.session, self.lease, self.turn, &self.root)?
            .is_some()
        {
            return Err(MeshError::new(
                ErrorCode::TaskConflict,
                "the shared workspace is occupied",
            ));
        }
        Ok(())
    }

    pub(super) async fn acquire(&self, s: &AppState) -> Result<Option<SessionRecord>> {
        let mut last_wait: Option<WorkspaceWait> = None;
        let mut waiting_origin = false;
        let mut wake = s.sessions.watch(self.session);
        let mut shutdown = s.shutdown.subscribe();
        loop {
            {
                let permit = crate::maintenance::dispatch(s).await;
                // Stops, approval updates and admission of a successor use
                // this lock. SQLite arbitrates against the separate task loop.
                let _guard =
                    s.sessions.starting.lock().map_err(|_| {
                        MeshError::new(ErrorCode::Internal, "session lock poisoned")
                    })?;
                let record = s.store.session(self.session)?;
                if *shutdown.borrow()
                    || record.active_turn_id != self.turn
                    || record.status != SessionStatus::Running
                    || record.stop_requested.is_some()
                {
                    return Ok(None);
                }
                check_turn_access(s, &record)?;
                if root(s, &record)? != self.root {
                    return Err(MeshError::new(
                        ErrorCode::TaskConflict,
                        "session workspace changed while waiting",
                    ));
                }
                if permit.is_some() {
                    let wait = s.store.reserve_session_workspace(
                        self.session,
                        self.lease,
                        self.turn,
                        &self.root,
                    )?;
                    if wait != last_wait {
                        let event = match wait {
                            Some(wait) => {
                                json!({"status":"running","phase":"waiting_workspace","workspace_wait":wait,
                                "message":if wait.needs_review { "waiting for the owner to confirm the previous workspace process has stopped" } else { "waiting for the shared workspace" }})
                            }
                            None => {
                                json!({"status":"running","phase":"starting","message":"shared workspace is ready"})
                            }
                        };
                        record_event(s, self.session, "status", event)?;
                        last_wait = wait;
                    }
                    if wait.is_none() {
                        if let Some(turn) = self.turn
                            && !s.store.native_consume_session_start(turn)?
                        {
                            s.store.finish_session_workspace(self.lease, true)?;
                            if !waiting_origin {
                                record_event(
                                    s,
                                    self.session,
                                    "status",
                                    json!({"status":"running","phase":"waiting_origin_confirmation"}),
                                )?;
                                waiting_origin = true;
                            }
                        } else {
                            if waiting_origin {
                                record_event(
                                    s,
                                    self.session,
                                    "status",
                                    json!({"status":"running","phase":"starting"}),
                                )?;
                            }
                            return Ok(Some(record));
                        }
                    }
                }
            }
            // Tasks and other sessions may release this directory. Cross-
            // worker notifications are optional, so retry against durable state.
            tokio::select! {
                _ = wake.changed() => {}
                _ = shutdown.changed() => {}
                _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
        }
    }

    pub(super) fn observe(&self, pid: Option<u32>) -> Result<()> {
        self.may_be_working.store(pid.is_some(), Ordering::Release);
        if let Some(pid) = pid {
            self.store.session_workspace_process(self.lease, pid)?;
        }
        Ok(())
    }

    pub(super) fn quiescent(&self) {
        self.may_be_working.store(false, Ordering::Release);
    }

    pub(super) fn finish(&mut self) {
        if !self.finished {
            match self
                .store
                .finish_session_workspace(self.lease, !self.may_be_working.load(Ordering::Acquire))
            {
                Ok(()) => self.finished = true,
                Err(error) => {
                    tracing::warn!(session_id=%self.session,code=?error.code,"session workspace disposition not saved")
                }
            }
        }
    }
}

impl Drop for TurnWorkspace {
    fn drop(&mut self) {
        self.finish();
    }
}
