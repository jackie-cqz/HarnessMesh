//! Persistent queue executor and bounded, individually tracked managed runs.
pub mod acp_conn;
pub mod agent_install;
pub mod agent_inventory;
pub mod executor_capability;
mod prepare;
pub use prepare::{RedactedStream, inspect_references, redact_text};
pub use prepare::{agent_command, agent_launch, apply_env, run_secrets};
pub mod git_version;
pub mod input_patch;
pub mod mcp_bridge;
pub mod process_tree;
pub mod service;
pub mod task_approval;
pub mod test_recipe;
pub mod verification;
pub mod workspace;
pub mod workspace_return;
use hmesh_adapters::{JsonlDecoder, ObservedEvent, native_record_limit};
use hmesh_core::*;
use hmesh_store::Store;
use process_tree::ProcessTree;
use serde_json::json;
use std::{path::PathBuf, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::watch,
    task::JoinSet,
};

pub type ExecutionAuthorizer = Arc<dyn Fn(&TaskRecord) -> Result<()> + Send + Sync>;
/// The daemon's local model relay (see [`service::AgentService::relayed`]).
pub type RelayFn =
    dyn Fn(&str, &str, service::Protocol) -> anyhow::Result<service::Relayed> + Send + Sync;
pub type ServiceRelay = Arc<RelayFn>;
/// Allows the Daemon to synchronize claims with its maintenance fence.
pub type QueueClaimer =
    Arc<dyn Fn(&Store, &RuntimeOptions) -> Result<Option<TaskRecord>> + Send + Sync>;

pub async fn run_queue(
    store: Store,
    data_dir: PathBuf,
    limits: RuntimeOptions,
    authorize: ExecutionAuthorizer,
    relay: Option<ServiceRelay>,
    shutdown: watch::Receiver<bool>,
) {
    run_queue_with_claimer(
        store,
        data_dir,
        limits,
        authorize,
        relay,
        Arc::new(Store::claim_next_with_limits),
        shutdown,
    )
    .await;
}

pub async fn run_queue_with_claimer(
    store: Store,
    data_dir: PathBuf,
    limits: RuntimeOptions,
    authorize: ExecutionAuthorizer,
    relay: Option<ServiceRelay>,
    claim: QueueClaimer,
    mut shutdown: watch::Receiver<bool>,
) {
    let store = store.with_artifact_retention(limits.artifact_retention_seconds);
    let mut workers = JoinSet::new();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    let mut retention = tokio::time::interval(Duration::from_secs(60));
    retention.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            changed = shutdown.changed() => { if changed.is_err() || *shutdown.borrow() { break; } }
            _ = retention.tick() => {
                if let Err(error) = store.expire_artifact_bodies() {
                    tracing::warn!(code=?error.code, "could not purge expired artifact bodies");
                }
            }
            _ = tick.tick(), if workers.len() < limits.max_concurrent_runs => {
                match claim(&store, &limits) {
                    Ok(Some(task)) => {
                        let store = store.clone(); let dir = data_dir.clone(); let stop = shutdown.clone(); let authorize=authorize.clone(); let relay=relay.clone();
                        workers.spawn(async move {
                            let result=execute(&store,&dir,&task,stop, &authorize, relay.as_deref()).await;
                            if let Err(error) = result {
                                let current = store.task(task.task_id);
                                if let Ok(current) = current && !current.status.is_terminal() {
                                    let next = if current.status == TaskStatus::Cancelling || error.code==ErrorCode::TaskUnknown { TaskStatus::Unknown } else { TaskStatus::Failed };
                                    let _ = store.transition(task.task_id, next, Some(error));
                                }
                            }
                        });
                    }
                    Ok(None) => {}
                    Err(error) => tracing::error!(code=?error.code, "queue claim failed"),
                }
            }
            Some(result) = workers.join_next(), if !workers.is_empty() => {
                if result.is_err() { tracing::error!("managed-run worker panicked; recovery required"); }
            }
        }
    }
    while workers.join_next().await.is_some() {}
}

fn failure(error: impl std::fmt::Display) -> MeshError {
    MeshError::new(ErrorCode::AgentUnavailable, error.to_string())
}
fn append_text(store: &Store, task_id: uuid::Uuid, text: &str) -> Result<()> {
    let mut remaining = text;
    // JSON escaping uses at most six bytes per input byte; 8 KiB plus the
    // envelope remains below the 64 KiB normalized payload bound.
    while !remaining.is_empty() {
        let mut end = remaining.len().min(8 * 1024);
        while !remaining.is_char_boundary(end) {
            end -= 1;
        }
        store.append_event(
            task_id,
            "run",
            json!({"type":"text_delta","text":&remaining[..end]}),
        )?;
        remaining = &remaining[end..];
    }
    Ok(())
}
/// The final reply is the assistant text after the last tool call; text written
/// before a tool call is usually narration ("let me check…").
#[derive(Default)]
struct ReplyTracker {
    current: String,
    previous: String,
}
impl ReplyTracker {
    fn push(&mut self, text: &str) {
        self.current.push_str(text);
    }
    fn tool_boundary(&mut self) {
        if !self.current.trim().is_empty() {
            self.previous = std::mem::take(&mut self.current);
        } else {
            self.current.clear();
        }
    }
    fn finish(self) -> Option<(String, bool)> {
        let text = if self.current.trim().is_empty() {
            self.previous
        } else {
            self.current
        };
        let mut text = text.trim().to_owned();
        if text.is_empty() {
            return None;
        }
        // Bound the raw bytes, then the JSON-escaped size: escaping can grow text
        // up to six times and one event payload must stay under 64 KiB.
        let mut truncated = false;
        let mut limit = MAX_FINAL_TEXT_BYTES;
        loop {
            if text.len() > limit {
                let mut end = limit;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                text.truncate(end);
                truncated = true;
            }
            let encoded = serde_json::to_string(&text).map_or(usize::MAX, |s| s.len());
            if encoded <= MAX_FINAL_TEXT_ENCODED_BYTES {
                return Some((text, truncated));
            }
            limit = text.len() * MAX_FINAL_TEXT_ENCODED_BYTES / encoded;
        }
    }
}
/// Escaped JSON size of the reply inside one event, leaving room for the envelope.
const MAX_FINAL_TEXT_ENCODED_BYTES: usize = 48 * 1024;
fn append_result(store: &Store, task_id: uuid::Uuid, reply: ReplyTracker) {
    if let Some((text, truncated)) = reply.finish()
        && let Err(error) = store.append_event(
            task_id,
            "result",
            json!({"type":"final_text","text":text,"truncated":truncated}),
        )
    {
        // The reply is a convenience copy; the run outcome must not depend on it.
        tracing::warn!(code=?error.code, "could not record final reply event");
    }
}
fn append_observation(
    store: &Store,
    task_id: uuid::Uuid,
    prepared: &mut prepare::Prepared,
    reply: &mut ReplyTracker,
    event: ObservedEvent,
) -> Result<()> {
    let value = match event {
        ObservedEvent::TextDelta { text } => {
            let text = prepared.redact_stream(&text);
            reply.push(&text);
            return append_text(store, task_id, &text);
        }
        ObservedEvent::ToolEvent { name, phase } => {
            // A tool call ends the assistant's text segment: release text the
            // redactor held back so it lands before the boundary, not after it.
            let held = prepared.flush_text();
            reply.push(&held);
            append_text(store, task_id, &held)?;
            reply.tool_boundary();
            json!({"type":"tool_event","name":prepared.redact(&name),"phase":prepared.redact(&phase)})
        }
        event => serde_json::to_value(event).map_err(failure)?,
    };
    store.append_event(task_id, "run", value)?;
    Ok(())
}
/// A queued permit only reserves preparation. A remote profile must confirm
/// again after preparation, and the one-use proof is consumed just before spawn.
pub(crate) async fn wait_for_native_launch(
    store: &Store,
    task: &TaskRecord,
    shutdown: &mut watch::Receiver<bool>,
    mut local_checks: impl FnMut() -> Result<bool>,
) -> Result<bool> {
    use hmesh_core::native_delegation::DelegationKind;
    if store
        .native_execution_origin(DelegationKind::Task, task.task_id)?
        .is_none()
    {
        return local_checks();
    }
    loop {
        let current = store.task(task.task_id)?;
        if current.status == TaskStatus::Cancelling {
            store.transition(task.task_id, TaskStatus::Cancelled, current.error)?;
            return Ok(false);
        }
        if current.status != TaskStatus::Running {
            return Ok(false);
        }
        if *shutdown.borrow() {
            return Err(MeshError::new(
                ErrorCode::TaskUnknown,
                "daemon stopped while waiting for the origin; no process was started",
            ));
        }
        let allowed = match store.native_launch_ready(DelegationKind::Task, task.task_id) {
            Ok(allowed) => allowed,
            Err(error) if error.code == ErrorCode::PermissionDenied => {
                let current = store.request_cancel(task.task_id)?;
                if current.status == TaskStatus::Cancelling {
                    store.transition(task.task_id, TaskStatus::Cancelled, Some(error))?;
                }
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        if allowed {
            if !local_checks()? {
                return Ok(false);
            }
            if store.native_begin_execution(DelegationKind::Task, task.task_id)? {
                return Ok(true);
            }
        }
        tokio::select! {
            _=shutdown.changed()=>{},
            _=tokio::time::sleep(Duration::from_millis(100))=>{},
        }
    }
}

async fn execute(
    store: &Store,
    data_dir: &std::path::Path,
    task: &TaskRecord,
    mut shutdown: watch::Receiver<bool>,
    authorize: &ExecutionAuthorizer,
    relay: Option<&RelayFn>,
) -> Result<()> {
    let (_, config) = store.agent(task.agent_id)?;
    if !task_approval::check_current_binding(store, data_dir, task, &config)?
        || !task_approval::check_authorization(store, task, authorize)?
    {
        return Ok(());
    }
    let service = task_approval::model_service(data_dir, task)?;
    store.assert_workspace_lease(task, &config)?;
    // Also check the exact configuration captured for this attempt. A later
    // allowlist edit must not make an older captured configuration look ready.
    if task
        .request
        .expected_artifacts
        .as_ref()
        .is_some_and(|paths| {
            paths
                .iter()
                .any(|path| !config.project.artifact_paths.contains(path))
        })
    {
        return Err(MeshError::new(
            ErrorCode::PermissionDenied,
            "required artifact is absent from the captured execution configuration",
        ));
    }
    let budget = store.project_budget(&task.project_id)?;
    let digest = hmesh_security::sha256_hex(&serde_json::to_vec(&config).map_err(failure)?);
    let attempt = task
        .last_attempt_id
        .ok_or_else(|| MeshError::new(ErrorCode::TaskUnknown, "execution attempt lease missing"))?;
    let dir = data_dir.join("runs").join(attempt.to_string());
    if let Some(version) = &task.request.git_version
        && let Err(error) = git_version::enforce(&config, version)
    {
        task_approval::approval_stop_or_error(
            store,
            task,
            hmesh_core::task_approval::ApprovalStop::GitVersionChanged,
            failure(error),
        )?;
        return Ok(());
    }
    if task.request.test_recipe.is_some() {
        return test_recipe::execute(store, task, &config, data_dir, &digest, shutdown, authorize)
            .await;
    }
    let original = config;
    let config = workspace::prepare(store, task, &original, &dir).map_err(failure)?;
    let mut prepared = prepare::prepare(
        &config,
        task,
        &dir,
        data_dir,
        service.as_ref(),
        relay.map(|r| r as service::Relay),
    )
    .map_err(failure)?;
    if let Some(models) = service
        .as_ref()
        .and_then(|s| service::ManagedModels::from_service(s, config.agent.harness))
    {
        prepared.driver.require_model(models.default);
    }
    if *shutdown.borrow() {
        return Err(MeshError::new(
            ErrorCode::TaskUnknown,
            "Daemon stopped during preparation; no prompt was sent",
        ));
    }
    prepared
        .command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    ProcessTree::configure(&mut prepared.command);
    // Workspace preparation may take time; recheck the current grant immediately before spawning.
    if !wait_for_native_launch(store, task, &mut shutdown, || {
        task_approval::ready_to_spawn(store, data_dir, task, &config, authorize)
    })
    .await?
        || !store.workspace_process_starting(attempt, &original)?
    {
        return Ok(());
    }
    let mut child = match prepared.command.spawn() {
        Ok(child) => child,
        Err(_) => {
            store.workspace_process_stopped(attempt)?;
            return Err(failure("harness failed to start"));
        }
    };
    let pid = child.id().ok_or_else(|| failure("child pid unavailable"))?;
    let mut tree = match ProcessTree::attach(&child) {
        Ok(tree) => tree,
        Err(_) => {
            let _ = store.record_pid(attempt, pid);
            let _ = child.kill().await;
            return Err(MeshError::new(
                ErrorCode::TaskUnknown,
                "could not establish process-tree tracking; run aborted before prompt",
            ));
        }
    };
    store.record_pid(attempt, pid)?;
    let mut input = child
        .stdin
        .take()
        .ok_or_else(|| failure("missing harness stdin"))?;
    // ACP is bidirectional: stdin stays open for requests and for answers to
    // the agent's permission requests until the turn settles.
    for frame in prepared.driver.take_outbound() {
        write_frame(&mut input, &frame).await?;
    }
    let mut input = Some(input);
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| failure("missing harness stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| failure("missing harness stderr"))?;
    let max_output = task.request.limits.max_output_bytes;
    let mut diagnostics = tokio::spawn(async move {
        let mut data = vec![];
        let _ = stderr.take(max_output as u64).read_to_end(&mut data).await;
        data
    });
    let record_limit = native_record_limit(max_output);
    let mut decoder = JsonlDecoder::new(record_limit);
    let mut reply = ReplyTracker::default();
    let mut output_bytes = 0;
    let mut buffer = [0u8; 8192];
    let mut exited = None;
    let mut output_closed = false;
    let mut cancellation = false;
    let mut run_error = None;
    // Agents need not exit when stdin closes; stop them shortly after the turn.
    let mut settled_at: Option<tokio::time::Instant> = None;
    let timeout = budget
        .as_ref()
        .map_or(task.request.limits.timeout_seconds, |b| {
            b.max_runtime_seconds
                .min(task.request.limits.timeout_seconds)
        });
    let deadline = tokio::time::sleep(Duration::from_secs(timeout));
    tokio::pin!(deadline);
    let mut inspect = tokio::time::interval(Duration::from_millis(100));
    loop {
        if exited.is_some() && output_closed {
            break;
        }
        tokio::select! {
            biased;
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() { cancellation = true; break; }
            }
            _ = inspect.tick() => { if let Err(error)=tree.refresh() { run_error=Some(MeshError::new(ErrorCode::TaskUnknown,format!("owned descendant tracking failed: {error}"))); break; }
                if store.task(task.task_id)?.status == TaskStatus::Cancelling { cancellation = true; break; }
                if let Err(error) = authorize(task) { run_error = Some(error); break; }
                if settled_at.is_some_and(|at| at.elapsed() >= SETTLED_EXIT_GRACE) { break; } }
            _ = &mut deadline => { run_error = Some(failure("managed run deadline exceeded")); break; }
            status = child.wait(), if exited.is_none() => { exited = Some(status.map_err(|_| failure("cannot observe harness exit"))?); }
            read = stdout.read(&mut buffer), if !output_closed => {
                let read = read.map_err(|_| failure("harness stdout failed"))?;
                if read == 0 { output_closed = true; continue; }
                output_bytes += read;
                if output_bytes > max_output { run_error = Some(MeshError::new(ErrorCode::RateLimited, "managed stdout exceeded output limit")); break; }
                match decoder.push(&buffer[..read]) {
                    Ok(records) => for record in records {
                        for event in prepared.driver.observe(&record) {
                            if let ObservedEvent::Usage{usage}=&event {
                                let mut persisted=usage.clone();persisted.configured_model=config.adapter.model.clone();persisted.configured_provider=config.adapter.provider.clone();
                                if let Err(error)=store.record_usage(task.task_id,attempt,&persisted) {run_error=Some(error);break;}
                                if budget.as_ref().and_then(|b|b.max_reported_tokens).zip(usage.total_tokens).is_some_and(|(cap,total)|total>=cap) {
                                    run_error=Some(MeshError::new(ErrorCode::RateLimited,"reported token observation cap reached; provider billing may exceed this delayed observation"));
                                    break;
                                }
                            }
                            if let Err(error) = append_observation(store, task.task_id, &mut prepared, &mut reply, event) {
                                run_error = Some(error);
                                break;
                            }
                        }
                        if run_error.is_some() { break; }
                        if let Some(stdin) = input.as_mut() {
                            for frame in prepared.driver.take_outbound() {
                                if let Err(error) = write_frame(stdin, &frame).await { run_error = Some(error); break; }
                            }
                        }
                        if run_error.is_some() { break; }
                        if prepared.driver.settled() && settled_at.is_none() {
                            input.take();
                            settled_at = Some(tokio::time::Instant::now());
                        }
                    },
                    Err(error) => { run_error = Some(error); break; }
                }
                if run_error.is_some() { break; }
            }
        }
    }
    input.take();
    // Reclaim tracked child processes even after a successful parent exit.
    let stopped = stop_tree(&mut tree, &mut child).await;
    if stopped {
        store.workspace_process_stopped(attempt)?;
    }
    let diagnostics = match tokio::time::timeout(Duration::from_secs(3), &mut diagnostics).await {
        Ok(Ok(data)) => data,
        _ => {
            diagnostics.abort();
            vec![]
        }
    };
    let text = prepared.flush_text();
    reply.push(&text);
    append_text(store, task.task_id, &text)?;
    store.append_event(
        task.task_id,
        "output_summary",
        json!({
            "stdout_bytes":output_bytes,
            "stdout_limit_bytes":max_output,
            "native_record_limit_bytes":record_limit,
            "largest_complete_record_bytes":decoder.largest_record_bytes(),
            "complete_records":decoder.record_count(),
        }),
    )?;
    // Recorded for every outcome so callers can read the reply without replaying events.
    append_result(store, task.task_id, reply);
    let diagnostic = prepared.redact(&String::from_utf8_lossy(&diagnostics));
    if !diagnostic.is_empty() {
        hmesh_security::atomic_write(&dir.join("stderr.log"), diagnostic.as_bytes())
            .map_err(failure)?;
    }
    if cancellation {
        let current = store.task(task.task_id)?;
        if current.status == TaskStatus::Running {
            store.transition(task.task_id, TaskStatus::Cancelling, None)?;
        }
        store.transition(
            task.task_id,
            if stopped {
                TaskStatus::Cancelled
            } else {
                TaskStatus::Unknown
            },
            if stopped {
                None
            } else {
                Some(MeshError::new(
                    ErrorCode::TaskUnknown,
                    "process-tree shutdown could not be confirmed",
                ))
            },
        )?;
        return Ok(());
    }
    if !stopped {
        store.transition(
            task.task_id,
            TaskStatus::Unknown,
            Some(MeshError::new(
                ErrorCode::TaskUnknown,
                "managed process cleanup is unproven",
            )),
        )?;
        return Ok(());
    }
    if run_error.is_none() {
        run_error = authorize(task).err();
    }
    let result = match run_error {
        Some(error) => Err(error),
        None => decoder.finish().and_then(|_| {
            prepared.driver.finish().map_err(|error| {
                // An agent that crashed mid-turn failed; one that exited
                // cleanly without answering leaves the outcome unknown.
                match exited.and_then(|s| s.code()) {
                    Some(code) if code != 0 && error.code == ErrorCode::TaskUnknown => {
                        MeshError::new(
                            ErrorCode::AgentUnavailable,
                            format!("the agent exited with code {code} before finishing the turn"),
                        )
                    }
                    _ => error,
                }
            })
        }),
    };
    let current = store.task(task.task_id)?;
    if current.status == TaskStatus::Cancelling {
        store.transition(task.task_id, TaskStatus::Cancelled, None)?;
        return Ok(());
    }
    match result {
        Ok(()) => {
            workspace::finish_with_secrets(store, task, &dir, &prepared.secrets)
                .map_err(failure)?;
            let entries = verification::capture(&config);
            for entry in &entries {
                if let Some(bytes) = &entry.bytes {
                    store.append_event(task.task_id,"artifact",json!({"name":entry.name,"sha256":hmesh_security::sha256_hex(bytes),"size_bytes":bytes.len(),"source":"completion-snapshot"}))?;
                } else {
                    store.append_event(task.task_id,"verification",json!({"status":"not_verified","artifact":entry.name,"reason":"unavailable_at_completion"}))?;
                }
            }
            store.complete_with_artifacts(task.task_id, attempt, &digest, &entries)?;
        }
        Err(error) => {
            store.transition(
                task.task_id,
                if error.code == ErrorCode::TaskUnknown {
                    TaskStatus::Unknown
                } else {
                    TaskStatus::Failed
                },
                Some(error),
            )?;
        }
    }
    Ok(())
}
/// How long an agent may keep running after its turn settled and stdin closed.
const SETTLED_EXIT_GRACE: Duration = Duration::from_secs(3);
async fn write_frame(
    stdin: &mut tokio::process::ChildStdin,
    frame: &serde_json::Value,
) -> Result<()> {
    let mut line = serde_json::to_vec(frame).map_err(failure)?;
    line.push(b'\n');
    stdin
        .write_all(&line)
        .await
        .map_err(|_| failure("could not deliver an ACP message to the agent"))?;
    stdin
        .flush()
        .await
        .map_err(|_| failure("could not flush an ACP message to the agent"))
}
async fn stop_tree(tree: &mut ProcessTree, child: &mut tokio::process::Child) -> bool {
    if tree.terminate().is_err() {
        return false;
    }
    if !matches!(
        tokio::time::timeout(Duration::from_secs(3), child.wait()).await,
        Ok(Ok(_))
    ) {
        return false;
    }
    for _ in 0..40 {
        match tree.stopped() {
            Ok(true) => return true,
            Err(_) => return false,
            Ok(false) => tokio::time::sleep(Duration::from_millis(25)).await,
        }
    }
    false
}

#[cfg(test)]
mod reply_tests {
    use super::*;

    #[test]
    fn reply_is_the_text_after_the_last_tool_call_or_the_last_nonempty_segment() {
        let mut reply = ReplyTracker::default();
        reply.push("Let me check.");
        reply.tool_boundary();
        reply.push("  Done: 42.  ");
        assert_eq!(reply.finish(), Some(("Done: 42.".into(), false)));
        // Ending on a tool call keeps the last segment that had text.
        let mut reply = ReplyTracker::default();
        reply.push("Answer first.");
        reply.tool_boundary();
        reply.push("   ");
        reply.tool_boundary();
        assert_eq!(reply.finish(), Some(("Answer first.".into(), false)));
        assert_eq!(ReplyTracker::default().finish(), None);
    }

    #[test]
    fn reply_fits_one_event_even_when_json_escaping_inflates_it() {
        // Control characters escape to six bytes each.
        let mut reply = ReplyTracker::default();
        reply.push(&"\u{1}".repeat(MAX_FINAL_TEXT_BYTES));
        let (text, truncated) = reply.finish().unwrap();
        assert!(truncated);
        assert!(serde_json::to_string(&text).unwrap().len() <= MAX_FINAL_TEXT_ENCODED_BYTES);
        // Multi-byte text is cut on a character boundary.
        let mut reply = ReplyTracker::default();
        reply.push(&"界".repeat(MAX_FINAL_TEXT_BYTES));
        let (text, truncated) = reply.finish().unwrap();
        assert!(truncated && text.len() <= MAX_FINAL_TEXT_BYTES);
        assert!(text.chars().all(|c| c == '界'));
    }
}
