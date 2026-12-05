//! Progress threads: what each agent is doing, kept here and read by paired
//! computers.
//!
//! Sessions HarnessMesh runs keep their thread up to date through
//! [`session_saved`], [`turn_started`] and [`turn_finished`]; other agents
//! report with `hmesh report` or the `mesh_report` MCP tool. A paired
//! computer reads this computer's threads, and only speaks for its own.
use crate::{Actor, ApiError, ApiResult, AppState, sessions::sharing};
use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::HeaderMap,
    routing::{get, post},
};
use hmesh_core::progress::*;
use hmesh_core::sessions::{SessionRecord, SessionStatus};
use hmesh_core::*;
use hmesh_runtime::redact_text as redact;
use hmesh_transport::ConnectionIdentity;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Bytes of threads this computer hands a paired one: well under the 1 MiB
/// one reply may carry.
const SHARED_BYTES: usize = 384 * 1024;
/// Bytes of threads one board carries, every computer's together.
const BOARD_BYTES: usize = 768 * 1024;
/// How long a paired computer has to answer.
const PEER_DEADLINE: std::time::Duration = std::time::Duration::from_secs(3);
const SCOPED_PEER_ROUTE: &str = "/hmesh/v1/progress/scoped";
/// Events of a finished turn read for its digest.
const DIGEST_EVENTS: usize = 5000;

async fn native_observation_scope(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
) -> ApiResult<hmesh_core::progress::native_usage::Scope> {
    let profile = observation_profile(&s, &headers, &c)?;
    Ok(Json(s.store.native_usage_scope(profile)?))
}

fn observation_profile(
    s: &AppState,
    headers: &HeaderMap,
    c: &ConnectionIdentity,
) -> std::result::Result<Uuid, ApiError> {
    crate::native_delegation::caller(s, headers, c)?.ok_or_else(|| {
        MeshError::new(
            ErrorCode::Unauthenticated,
            "native observation needs a profile credential",
        )
        .into()
    })
}

async fn native_observation(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Json(body): Json<hmesh_core::progress::native_usage::Observation>,
) -> ApiResult<Value> {
    let id = observation_profile(&s, &headers, &c)?;
    let profile = s.store.native_profile(id)?;
    let at = now();
    body.validate(at)?;
    if profile.registered_at.is_none() {
        return Err(MeshError::new(
            ErrorCode::Unauthenticated,
            "connect the native MCP profile before observing usage",
        )
        .into());
    }
    let thread_id = format!(
        "report:observation:{id}:{}",
        hmesh_security::sha256_hex(body.session.as_bytes())
    );
    let existing = s.store.progress_thread(&thread_id)?;
    let project = body
        .folder
        .and_then(|folder| std::fs::canonicalize(folder).ok())
        .and_then(|root| s.store.project_at(&root).ok().flatten())
        .filter(|project| !project.hidden)
        .map(|project| project.project_id);
    let summary = body
        .note
        .as_deref()
        .map(|note| clean(&known_secrets(&s), note, MAX_PROGRESS_SUMMARY_CHARS))
        .or_else(|| {
            matches!(body.state, ProgressState::Done | ProgressState::Closed)
                .then(|| existing.as_ref().map(|thread| thread.summary.clone()))
                .flatten()
        })
        .unwrap_or_default();
    let mut thread = ProgressThread {
        thread_id,
        node_id: s.card().node_id,
        source: ProgressSource::Report,
        agent: profile.label,
        client: Some(profile.harness.as_str().into()),
        session_id: None,
        project,
        title: "原生会话".into(),
        state: body.state,
        summary,
        reply_preview: None,
        request: None,
        session_phase: None,
        detail: ProgressDetail::default(),
        links: vec![],
        reported: None,
        created_at: existing.as_ref().map_or(at, |thread| thread.created_at),
        updated_at: at,
        history: vec![],
    };
    s.store
        .put_native_observation(id, &mut thread, body.sample.as_ref())?;
    Ok(Json(json!({"recorded":true,"thread_id":thread.thread_id})))
}

pub fn session_thread_id(id: Uuid) -> String {
    format!("session:{id}")
}

/// A local session's record was saved: its thread follows.
pub fn session_saved(s: &AppState, record: &SessionRecord) {
    let _ = update_session(s, record, |_| {});
}

/// A turn begins with what the person asked; the last turn's details and
/// whatever the agent reported about it are over.
pub fn turn_started(s: &AppState, id: Uuid, prompt: &str) {
    let Ok(record) = s.store.session(id) else {
        return;
    };
    let secrets = crate::sessions::agent_secrets(s, record.agent_id);
    let prompt = clean(&secrets, first_line_text(prompt), MAX_PROGRESS_TITLE_CHARS);
    let _ = update_session(s, &record, |thread| {
        thread.detail = ProgressDetail {
            prompt: (!prompt.is_empty()).then_some(prompt),
            ..ProgressDetail::default()
        };
        thread.reported = None;
        thread.links.clear();
    });
}

/// A turn ended: what it changed, how much of its plan is done, what failed.
pub fn turn_finished(s: &AppState, id: Uuid) {
    let Ok(record) = s.store.session(id) else {
        return;
    };
    let digest = digest(s, id);
    let _ = update_session(s, &record, |thread| {
        let prompt = thread.detail.prompt.take();
        thread.detail = ProgressDetail { prompt, ..digest };
    });
}

/// The first line with words on it, uncut: cut only after secrets are
/// taken out, so no part of one is left behind.
fn first_line_text(text: &str) -> &str {
    text.lines().find(|l| !l.trim().is_empty()).unwrap_or("")
}
fn first_line(text: &str) -> String {
    progress_text(first_line_text(text), MAX_PROGRESS_TITLE_CHARS)
}

/// What the person sees for a session, from its record.
fn session_state(record: &SessionRecord, detail: &ProgressDetail) -> (ProgressState, String) {
    if record.stop_requested.is_some() && record.status.is_busy() {
        return (ProgressState::Working, "正在停止".into());
    }
    let asked = detail.prompt.as_deref();
    match record.status {
        SessionStatus::PendingApproval => (ProgressState::Waiting, "等待批准后开始".into()),
        SessionStatus::Running => (
            ProgressState::Working,
            asked.map_or_else(|| "正在处理".into(), |p| format!("正在处理：{p}")),
        ),
        SessionStatus::WaitingPermission => (
            ProgressState::Waiting,
            asked.map_or_else(|| "等待工具授权".into(), |p| format!("等待工具授权：{p}")),
        ),
        SessionStatus::Closed => (ProgressState::Closed, "会话已关闭".into()),
        SessionStatus::Idle => {
            if let Some(error) = record.last_error.as_deref() {
                (
                    ProgressState::Blocked,
                    progress_text(error, MAX_PROGRESS_SUMMARY_CHARS),
                )
            } else if record.last_stop_reason.as_deref() == Some("cancelled") {
                (ProgressState::Done, "本轮已停止".into())
            } else if record.turns == 0 {
                (ProgressState::Waiting, "等第一条消息".into())
            } else {
                let said = record
                    .last_final_text
                    .as_deref()
                    .map(progress_summary)
                    .filter(|s| !s.is_empty());
                (
                    ProgressState::Done,
                    said.unwrap_or_else(|| "这一轮完成".into()),
                )
            }
        }
    }
}

fn update_session(
    s: &AppState,
    record: &SessionRecord,
    change: impl FnOnce(&mut ProgressThread),
) -> Result<()> {
    let thread_id = session_thread_id(record.session_id);
    let existing = s.store.progress_thread(&thread_id)?;
    // A session that never started has nothing to say yet.
    if existing.is_none() && record.status == SessionStatus::Idle && record.turns == 0 {
        return Ok(());
    }
    let title = s
        .store
        .session_marks()
        .ok()
        .and_then(|marks| {
            marks
                .into_iter()
                .find(|m| m.session_id == record.session_id)
                .and_then(|m| m.title)
        })
        .unwrap_or_else(|| record.title.clone());
    let project = record
        .cwd
        .as_deref()
        .and_then(|cwd| s.store.project_at(cwd).ok().flatten())
        .map(|p| p.name)
        .unwrap_or_else(|| record.project_id.clone());
    let at = now();
    let mut thread = existing.clone().unwrap_or_else(|| ProgressThread {
        thread_id,
        node_id: s.instance.card.node_id,
        source: ProgressSource::Session,
        agent: record.agent_name.clone(),
        client: None,
        session_id: Some(record.session_id),
        project: None,
        title: String::new(),
        state: ProgressState::Working,
        summary: String::new(),
        reply_preview: None,
        request: None,
        session_phase: None,
        detail: ProgressDetail::default(),
        links: vec![],
        reported: None,
        created_at: record.created_at,
        updated_at: at,
        history: vec![],
    });
    thread.agent = progress_text(&record.agent_name, MAX_PROGRESS_NAME_CHARS);
    thread.project = Some(progress_text(&project, MAX_PROGRESS_NAME_CHARS));
    let secrets = crate::sessions::agent_secrets(s, record.agent_id);
    thread.title = clean(&secrets, first_line_text(&title), MAX_PROGRESS_TITLE_CHARS);
    if let Some(text) = record.last_final_text.as_deref() {
        thread.reply_preview =
            Some(progress_summary(&redact(&secrets, text))).filter(|preview| !preview.is_empty());
    }
    change(&mut thread);
    thread.detail.turns = Some(record.turns);
    let (state, summary) = session_state(record, &thread.detail);
    remember(&mut thread, existing.as_ref());
    thread.state = state;
    thread.summary = summary;
    if existing.as_ref() != Some(&thread) {
        thread.updated_at = at;
        s.store.put_progress_thread(&thread)?;
    }
    Ok(())
}

/// What the thread said before goes to its history when it says something else.
fn remember(thread: &mut ProgressThread, before: Option<&ProgressThread>) {
    let Some(before) = before else {
        return;
    };
    if thread
        .history
        .last()
        .is_some_and(|e| e.state == before.state && e.summary == before.summary)
    {
        return;
    }
    thread.history.push(ProgressEntry {
        at: before.updated_at,
        state: before.state,
        summary: before.summary.clone(),
    });
    let extra = thread.history.len().saturating_sub(MAX_PROGRESS_HISTORY);
    thread.history.drain(..extra);
}

/// The last turn of a session, from its recorded events.
fn digest(s: &AppState, id: Uuid) -> ProgressDetail {
    let start = s
        .store
        .last_session_event_seq(id, "user_message")
        .ok()
        .flatten()
        .unwrap_or(0);
    #[derive(Default)]
    struct Step {
        status: Option<String>,
        kind: Option<String>,
        files: BTreeSet<String>,
    }
    let mut tools: BTreeMap<String, Step> = BTreeMap::new();
    let mut plan: Option<Vec<Value>> = None;
    let mut usage = None;
    let mut after = start;
    let mut read = 0;
    while read < DIGEST_EVENTS {
        let Ok(events) = s.store.session_events(id, after, 500) else {
            break;
        };
        let Some(last) = events.last() else {
            break;
        };
        after = last.seq;
        read += events.len();
        for event in events {
            let p = &event.payload;
            match event.kind.as_str() {
                "tool_call" | "tool_call_update" => {
                    let Some(call) = p["id"].as_str() else {
                        continue;
                    };
                    let tool = tools.entry(call.to_owned()).or_default();
                    if let Some(status) = p["status"].as_str() {
                        tool.status = Some(status.to_owned());
                    }
                    if let Some(kind) = p["kind"].as_str() {
                        tool.kind = Some(kind.to_owned());
                    }
                    for diff in p["diffs"].as_array().into_iter().flatten() {
                        if let Some(path) = diff["path"].as_str() {
                            tool.files.insert(path.to_owned());
                        }
                    }
                    if matches!(tool.kind.as_deref(), Some("edit" | "delete" | "move")) {
                        for place in p["locations"].as_array().into_iter().flatten() {
                            if let Some(path) = place["path"].as_str() {
                                tool.files.insert(path.to_owned());
                            }
                        }
                    }
                }
                "plan" => plan = p["entries"].as_array().cloned(),
                "usage" => usage = Some(p.clone()),
                _ => {}
            }
        }
    }
    let files: BTreeSet<String> = tools
        .values()
        .flat_map(|t| t.files.iter().cloned())
        .collect();
    let shown = |path: &str| {
        let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
        let tail = parts[parts.len().saturating_sub(2)..].join("/");
        progress_text(&tail, MAX_PROGRESS_TITLE_CHARS)
    };
    ProgressDetail {
        prompt: None,
        plan_done: plan.as_ref().map(|entries| {
            entries
                .iter()
                .filter(|e| e["status"] == "completed")
                .count() as u32
        }),
        plan_total: plan.as_ref().map(|entries| entries.len() as u32),
        files_changed: files.len() as u32,
        files: files
            .iter()
            .take(MAX_PROGRESS_FILES)
            .map(|f| shown(f))
            .collect(),
        failed_steps: tools
            .values()
            .filter(|t| t.status.as_deref() == Some("failed"))
            .count() as u32,
        turns: None,
        usage,
    }
}

/// Everything secret this computer knows of: its agents' keys and services.
fn known_secrets(s: &AppState) -> Vec<String> {
    s.store
        .agents()
        .map(|agents| {
            agents
                .iter()
                .flat_map(|card| crate::sessions::agent_secrets(s, card.agent_id))
                .collect()
        })
        .unwrap_or_default()
}

fn clean(secrets: &[String], text: &str, limit: usize) -> String {
    progress_text(&redact(secrets, text), limit)
}

/// The thread key of a report: as given, or the client and folder it came from.
fn report_key(report: &ProgressReport) -> Result<String> {
    if let Some(key) = report.thread.as_deref() {
        let key = key.trim();
        if !valid_thread_key(key) {
            return Err(MeshError::input(
                "a thread key is 1 to 128 letters, digits, '.', '_', ':' or '-'",
            ));
        }
        return Ok(key.to_owned());
    }
    let seed = format!(
        "{}\u{0}{}",
        report.client.as_deref().unwrap_or("agent"),
        report.folder.as_deref().unwrap_or("")
    );
    let hash = ring::digest::digest(&ring::digest::SHA256, seed.as_bytes());
    Ok(hex::encode(&hash.as_ref()[..8]))
}

/// A report from an agent this computer's owner runs. Within a session
/// HarnessMesh runs, it is the agent's own word about that session.
pub fn report(
    s: &AppState,
    report: ProgressReport,
    session: Option<Uuid>,
) -> Result<ProgressThread> {
    if matches!(report.state, ProgressState::Closed | ProgressState::Other) {
        return Err(MeshError::input(
            "state is one of working, waiting, blocked or done",
        ));
    }
    let secrets = known_secrets(s);
    let summary = clean(&secrets, &report.summary, MAX_PROGRESS_SUMMARY_CHARS);
    let prompt = report
        .prompt
        .as_deref()
        .map(|p| clean(&secrets, first_line_text(p), MAX_PROGRESS_TITLE_CHARS))
        .filter(|p| !p.is_empty());
    let links: Vec<ProgressLink> = report
        .links
        .iter()
        .filter(|l| {
            l.url.len() <= MAX_PROGRESS_LINK_BYTES
                && url::Url::parse(&l.url)
                    .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.password().is_none())
        })
        .take(MAX_PROGRESS_LINKS)
        .map(|l| ProgressLink {
            label: clean(&secrets, &l.label, 40),
            url: redact(&secrets, &l.url),
        })
        .collect();
    let at = now();
    if let Some(session) = session {
        // Inside a session: noted on the session's own thread.
        let record = s.store.session(session)?;
        if record.status == SessionStatus::Closed {
            return Err(MeshError::input("the session is closed"));
        }
        let entry = ProgressEntry {
            at,
            state: report.state,
            summary: if summary.is_empty() {
                prompt.clone().unwrap_or_default()
            } else {
                summary
            },
        };
        update_session(s, &record, |thread| {
            thread.reported = Some(entry);
            if !links.is_empty() {
                thread.links = links;
            }
        })?;
        return s
            .store
            .progress_thread(&session_thread_id(session))?
            .ok_or_else(|| {
                MeshError::new(ErrorCode::TaskUnknown, "the session has no thread yet")
            });
    }
    let thread_id = format!("report:{}", report_key(&report)?);
    let existing = s.store.progress_thread(&thread_id)?;
    let client = report
        .client
        .as_deref()
        .map(|c| clean(&secrets, c, MAX_PROGRESS_NAME_CHARS))
        .filter(|c| !c.is_empty());
    let folder = report.folder.as_deref().and_then(|f| {
        std::path::Path::new(f.trim_end_matches(['/', '\\']))
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| clean(&secrets, n, MAX_PROGRESS_NAME_CHARS))
    });
    let named = report
        .agent
        .as_deref()
        .map(|a| clean(&secrets, a, MAX_PROGRESS_NAME_CHARS))
        .filter(|a| !a.is_empty());
    let agent = named
        .clone()
        .or_else(|| client.clone())
        .unwrap_or_else(|| "Agent".into());
    let mut thread = existing.clone().unwrap_or_else(|| ProgressThread {
        thread_id,
        node_id: s.instance.card.node_id,
        source: ProgressSource::Report,
        agent: agent.clone(),
        client: client.clone(),
        session_id: None,
        project: folder.clone(),
        title: String::new(),
        state: report.state,
        summary: String::new(),
        reply_preview: None,
        request: None,
        session_phase: None,
        detail: ProgressDetail::default(),
        links: vec![],
        reported: None,
        created_at: at,
        updated_at: at,
        history: vec![],
    });
    // A report without a name keeps the one the thread has.
    if let Some(named) = named {
        thread.agent = named;
    }
    if client.is_some() {
        thread.client = client;
    }
    if folder.is_some() {
        thread.project = folder;
    }
    if let Some(title) = report
        .title
        .as_deref()
        .map(|t| clean(&secrets, first_line_text(t), MAX_PROGRESS_TITLE_CHARS))
        .filter(|t| !t.is_empty())
    {
        thread.title = title;
    }
    if let Some(prompt) = &prompt {
        thread.detail.prompt = Some(prompt.clone());
        if report.title.is_none() {
            // The turn it reports on is what the work is now about.
            thread.title = prompt.clone();
        }
    }
    if thread.title.is_empty() {
        thread.title = first_line(if summary.is_empty() {
            "进行中的工作"
        } else {
            &summary
        });
    }
    if !links.is_empty() {
        thread.links = links;
    }
    let summary = if summary.is_empty() {
        match (report.state, prompt.as_deref()) {
            (ProgressState::Working, Some(p)) => format!("正在处理：{p}"),
            (ProgressState::Working, None) => "正在处理".into(),
            (ProgressState::Waiting, _) => "等你回复".into(),
            (ProgressState::Blocked, _) => "卡住了".into(),
            _ => "这一轮完成".into(),
        }
    } else {
        summary
    };
    remember(&mut thread, existing.as_ref());
    thread.state = report.state;
    thread.summary = summary;
    thread.updated_at = at;
    s.store.put_progress_thread(&thread)?;
    Ok(thread)
}

/// This computer's threads as others may see them: hidden sessions left out.
fn own_threads(s: &AppState) -> Result<Vec<ProgressThread>> {
    let hidden: BTreeSet<Uuid> = s
        .store
        .session_marks()?
        .into_iter()
        .filter(|m| m.hidden)
        .map(|m| m.session_id)
        .collect();
    let node = s.instance.card.node_id;
    let retired: BTreeSet<_> = s
        .store
        .retired_agents()?
        .into_iter()
        .map(|card| card.agent_id)
        .collect();
    let detached: BTreeMap<_, _> = s
        .store
        .native_profiles()?
        .into_iter()
        .filter_map(|profile| {
            profile
                .detached_at
                .map(|at| (profile.profile_id, (profile.detached, at)))
        })
        .collect();
    Ok(s.store
        .progress_threads(hmesh_store::MAX_PROGRESS_THREADS)?
        .into_iter()
        .filter(|t| t.node_id == node && !t.session_id.is_some_and(|id| hidden.contains(&id)))
        .filter_map(|mut thread| {
            if native_progress_profile(&thread.thread_id)
                .and_then(|id| detached.get(&id))
                .is_some_and(|(detached, at)| *detached || thread.updated_at <= *at)
            {
                return None;
            }
            if let Some(session) = thread.session_id.and_then(|id| s.store.session(id).ok()) {
                if retired.contains(&session.agent_id) {
                    return None;
                }
                project_session_thread(s, &session, &mut thread, None);
            }
            Some(thread)
        })
        .collect())
}

fn native_progress_profile(thread: &str) -> Option<Uuid> {
    let id = thread
        .strip_prefix("report:native:")
        .or_else(|| thread.strip_prefix("report:observation:"))?
        .split(':')
        .next()?;
    Uuid::parse_str(id).ok()
}

fn project_session_thread(
    s: &AppState,
    session: &SessionRecord,
    thread: &mut ProgressThread,
    sender: Option<Uuid>,
) {
    thread.request = s
        .store
        .latest_session_turn(session.session_id, sender, false)
        .ok()
        .flatten()
        .map(|(source_node_id, receipt)| ProgressRequest {
            request_id: receipt.request_id,
            source_node_id,
        });
    thread.session_phase = session
        .stop_requested
        .map(|_| "cancelling")
        .or_else(|| {
            (session.status == SessionStatus::Running
                && s.store
                    .session_workspace_wait(session.session_id, session.active_turn_id)
                    .ok()
                    .flatten()
                    .is_some())
            .then_some("waiting_workspace")
        })
        .or_else(|| {
            let request = thread.request.as_ref()?;
            (session.status == SessionStatus::Running
                && s.store
                    .native_waiting_on_origin(
                        request.source_node_id,
                        session.node_id,
                        hmesh_core::native_delegation::DelegationKind::Session,
                        request.request_id,
                    )
                    .unwrap_or(false))
            .then_some("waiting_origin_confirmation")
        })
        .or(match session.status {
            SessionStatus::PendingApproval => Some("pending_approval"),
            SessionStatus::WaitingPermission => Some("waiting_permission"),
            _ => None,
        })
        .map(str::to_owned);
    if thread.reply_preview.is_none() {
        thread.reply_preview = session
            .last_final_text
            .as_deref()
            .map(progress_summary)
            .filter(|preview| !preview.is_empty());
    }
}

fn scope_thread(
    s: &AppState,
    actor: Actor,
    policy: &Policy,
    mut thread: ProgressThread,
) -> Option<ProgressThread> {
    let content = match (thread.source, thread.session_id) {
        (ProgressSource::Session, Some(id)) => {
            let session = s.store.session(id).ok()?;
            let access = sharing::access(s, policy, actor, &session);
            if !access.list {
                return None;
            }
            project_session_thread(s, &session, &mut thread, Some(actor.node_id));
            if !access.read_history {
                // A grant to read the caller's results cannot disclose replies
                // from other callers or from the executor's own conversation.
                thread.reply_preview = None;
                if sharing::read_current_result(policy, actor, &session, access) {
                    thread.reply_preview = s
                        .store
                        .latest_session_turn(id, Some(actor.node_id), true)
                        .ok()
                        .flatten()
                        .and_then(|(_, receipt)| receipt.final_text)
                        .map(|text| progress_summary(&text))
                        .filter(|preview| !preview.is_empty());
                }
            }
            let usage = sharing::read_usage(s, policy, actor, &session, access)
                .then(|| thread.detail.usage.take())
                .flatten();
            // Session history grants cover conversation, not tool or self-report details.
            thread.detail = ProgressDetail {
                prompt: thread.detail.prompt.take(),
                turns: thread.detail.turns,
                usage,
                ..ProgressDetail::default()
            };
            thread.project = Some(session.project_id);
            thread.links.clear();
            thread.reported = None;
            if session.last_error.is_some() {
                thread.summary = "执行遇到问题".into();
            }
            access.read_history
        }
        (ProgressSource::Report, None) => {
            policy
                .report_shares
                .iter()
                .find(|share| share.peer == actor.node_id && share.thread == thread.thread_id)?
                .content
        }
        _ => return None,
    };
    if !content {
        // Titles, identities and links in reports can all be derived from text.
        if thread.source == ProgressSource::Report {
            thread.agent = "Agent".into();
            thread.client = None;
            thread.project = None;
        }
        thread.title = match thread.source {
            ProgressSource::Session => "共享会话",
            _ => "共享进展",
        }
        .into();
        thread.summary.clear();
        thread.detail = ProgressDetail {
            usage: thread.detail.usage.take(),
            ..ProgressDetail::default()
        };
        thread.reported = None;
        thread.links.clear();
    }
    Some(thread)
}

/// Threads as they leave this computer, without their history: the most
/// recent that fit in `budget` bytes, closed sessions only after every
/// other thread. Also says how many were left out.
fn fitting(mut threads: Vec<ProgressThread>, budget: usize) -> (Vec<ProgressThread>, usize) {
    threads.sort_by(|a, b| {
        (a.state == ProgressState::Closed)
            .cmp(&(b.state == ProgressState::Closed))
            .then(b.updated_at.cmp(&a.updated_at))
            .then(a.thread_id.cmp(&b.thread_id))
    });
    // Kept in that order until one does not fit: what is left out is
    // always the closed and the least recently updated.
    let total = threads.len();
    let mut left = budget;
    let mut kept = vec![];
    for mut thread in threads {
        thread.history.clear();
        let size = serde_json::to_vec(&thread).map_or(usize::MAX, |b| b.len() + 1);
        if size > left {
            break;
        }
        left -= size;
        kept.push(thread);
    }
    let omitted = total - kept.len();
    (kept, omitted)
}

/// Why a paired computer's threads could not be read. A version without
/// progress has no such route: it answers that the request does not match
/// a route (an unknown GET has no body to be wrong), or a bare 404, or in a
/// shape this one does not know. Anything else is not reaching it.
pub fn peer_status(error: &MeshError) -> &'static str {
    match error.code {
        ErrorCode::UnsupportedVersion => "unsupported",
        ErrorCode::InvalidInput if error.message.contains("does not match the route contract") => {
            "unsupported"
        }
        ErrorCode::PeerUnreachable if error.message.contains("HTTP 404") => "unsupported",
        _ => "unreachable",
    }
}

/// The owner's board: this computer's threads and every paired computer's.
async fn board(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
) -> ApiResult<ProgressBoard> {
    s.owner(&headers, &c)?;
    let trusted: Vec<_> = s
        .store
        .peers()?
        .into_iter()
        .filter(|p| p.status == "trusted")
        .collect();
    // Each computer gets an equal part of what one board may carry.
    let share = BOARD_BYTES / (1 + trusted.iter().filter(|p| s.reaches(p)).count());
    let (mut threads, mut omitted) = fitting(own_threads(&s)?, share);
    let mut peers = vec![];
    let mut lookups = tokio::task::JoinSet::new();
    for peer in trusted {
        let name = peer.card.display_name.clone();
        let node = peer.card.node_id;
        if !s.reaches(&peer) {
            peers.push(PeerProgress {
                node_id: node,
                name,
                status: "one_way".into(),
                message: Some("this computer only connects out".into()),
            });
            continue;
        }
        let client = s.peer_client(&peer);
        lookups.spawn(async move {
            let fetched = match client {
                Ok(client) => match tokio::time::timeout(PEER_DEADLINE, async {
                    crate::capabilities::require(
                        &client,
                        node,
                        &[crate::capabilities::SCOPED_PROGRESS],
                    )
                    .await?;
                    client.get::<ProgressShare>(SCOPED_PEER_ROUTE).await
                })
                .await
                {
                    Ok(result) => result,
                    Err(_) => Err(MeshError::new(
                        ErrorCode::PeerUnreachable,
                        "did not answer within 3 seconds",
                    )),
                },
                Err(error) => Err(error),
            };
            (node, name, fetched)
        });
    }
    while let Some(done) = lookups.join_next().await {
        let Ok((node, name, fetched)) = done else {
            continue;
        };
        match fetched {
            Ok(shared) => {
                // A computer speaks for itself only.
                omitted += shared.omitted;
                let (theirs, left_out) = fitting(
                    shared
                        .threads
                        .into_iter()
                        .filter(|t| t.node_id == node)
                        .collect(),
                    share,
                );
                threads.extend(theirs);
                omitted += left_out;
                peers.push(PeerProgress {
                    node_id: node,
                    name,
                    status: "ok".into(),
                    message: None,
                });
            }
            Err(error) => {
                let status = peer_status(&error);
                peers.push(PeerProgress {
                    node_id: node,
                    name,
                    status: status.into(),
                    message: (status == "unreachable").then_some(error.message),
                });
            }
        }
    }
    peers.sort_by(|a, b| a.name.cmp(&b.name).then(a.node_id.cmp(&b.node_id)));
    threads.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then(a.thread_id.cmp(&b.thread_id))
    });
    Ok(Json(ProgressBoard {
        node_id: s.instance.card.node_id,
        threads,
        peers,
        omitted,
        observed_at: now(),
    }))
}

async fn owner_report(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Json(mut body): Json<ProgressReport>,
) -> ApiResult<ProgressThread> {
    if let Some(profile_id) = crate::native_delegation::caller(&s, &headers, &c)? {
        if body.session.is_some() || body.folder.is_some() {
            return Err(MeshError::new(
                ErrorCode::PermissionDenied,
                "native profile reports cannot override their project or attach to a managed session",
            ).into());
        }
        let profile = s.store.native_profile(profile_id)?;
        if profile.registered_at.is_none() {
            return Err(MeshError::new(
                ErrorCode::Unauthenticated,
                "connect the native profile before reporting",
            )
            .into());
        }
        body.thread = Some(match body.thread {
            Some(thread) => format!("native:{profile_id}:{thread}"),
            None => format!("native:{profile_id}"),
        });
        body.client = Some(profile.harness.as_str().to_owned());
        body.agent = Some(profile.label);
        return Ok(Json(report(&s, body, None)?));
    }
    if let Some(scope) = crate::sessions::mcp_access::access(&s, &headers, &c)?
        && (body.session != Some(scope.parent()) || body.thread.is_some() || body.folder.is_some())
    {
        return Err(crate::sessions::mcp_access::denied());
    }
    let session = body.session;
    Ok(Json(report(&s, body, session)?))
}

/// Both versions of the route use the same executor-side authorization.
async fn peer_threads(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
) -> ApiResult<ProgressShare> {
    let actor = s.actor(&headers, &c)?;
    let threads = if actor.owner {
        own_threads(&s)?
    } else if s.task_decision(actor) != Decision::Denied {
        let policy = s.current_policy();
        own_threads(&s)?
            .into_iter()
            .filter_map(|thread| scope_thread(&s, actor, &policy, thread))
            .collect()
    } else {
        vec![]
    };
    let (threads, omitted) = fitting(threads, SHARED_BYTES);
    Ok(Json(ProgressShare { threads, omitted }))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/local/progress", get(board).post(owner_report))
        .route(
            "/local/progress/native",
            get(native_observation_scope).post(native_observation),
        )
        .route(
            "/local/progress/sessions/{id}/receipt",
            get(execution_receipt),
        )
        .route(
            "/local/progress/sessions/{id}/cancel",
            post(cancel_execution),
        )
        .route("/hmesh/v1/progress", get(peer_threads))
        .route(SCOPED_PEER_ROUTE, get(peer_threads))
}

async fn execution_receipt(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(session): Path<Uuid>,
    Query(request): Query<ProgressRequest>,
) -> ApiResult<hmesh_core::sessions::SessionTurnReceipt> {
    s.owner(&headers, &c)?;
    Ok(Json(read_execution_receipt(&s, session, request)?))
}

fn read_execution_receipt(
    s: &AppState,
    session: Uuid,
    request: ProgressRequest,
) -> Result<hmesh_core::sessions::SessionTurnReceipt> {
    let (_, receipt) = s
        .store
        .session_turn_receipt(request.source_node_id, request.request_id)?
        .filter(|(_, receipt)| receipt.session_id == session)
        .ok_or_else(|| MeshError::new(ErrorCode::TaskUnknown, "no such execution receipt"))?;
    Ok(receipt)
}

async fn cancel_execution(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(session): Path<Uuid>,
    Json(request): Json<ProgressRequest>,
) -> ApiResult<Value> {
    s.owner(&headers, &c)?;
    let receipt = read_execution_receipt(&s, session, request)?;
    crate::sessions::cancel_turn(&s, session, Some(receipt.turn_id), None)?;
    Ok(Json(serde_json::json!({"turn_id":receipt.turn_id})))
}
#[cfg(test)]
mod tests {
    use super::*;

    fn thread(id: &str, state: ProgressState, updated_at: i64, words: usize) -> ProgressThread {
        ProgressThread {
            thread_id: id.into(),
            node_id: Uuid::nil(),
            source: ProgressSource::Report,
            agent: "a".into(),
            client: None,
            session_id: None,
            project: None,
            title: id.into(),
            state,
            summary: "字".repeat(words),
            reply_preview: None,
            request: None,
            session_phase: None,
            detail: ProgressDetail::default(),
            links: vec![],
            reported: None,
            created_at: 0,
            updated_at,
            history: vec![ProgressEntry {
                at: 0,
                state,
                summary: "旧".repeat(400),
            }],
        }
    }

    #[test]
    fn what_leaves_a_computer_fits_one_reply_with_current_work_first() {
        let threads = (0..400)
            .map(|i| {
                let state = if i % 4 == 0 {
                    ProgressState::Closed
                } else {
                    ProgressState::Working
                };
                thread(&format!("t{i:03}"), state, i, 400)
            })
            .collect::<Vec<_>>();
        let (kept, omitted) = fitting(threads, SHARED_BYTES);
        assert_eq!(kept.len() + omitted, 400);
        assert!(omitted > 0);
        assert!(serde_json::to_vec(&kept).unwrap().len() <= SHARED_BYTES);
        assert!(kept.iter().all(|t| t.history.is_empty()));
        // Open work first, newest first; closed sessions only after it.
        assert!(kept.iter().all(|t| t.state == ProgressState::Working));
        assert_eq!(kept[0].thread_id, "t399");
        assert!(kept.windows(2).all(|w| w[0].updated_at > w[1].updated_at));
        // A big recent thread that does not fit is not passed over for a
        // smaller, older one.
        let mixed = vec![
            thread("new", ProgressState::Working, 3, 1000),
            thread("big", ProgressState::Working, 2, 100_000),
            thread("old", ProgressState::Working, 1, 10),
        ];
        let (kept, omitted) = fitting(mixed, 10_000);
        assert_eq!(
            (
                kept.iter()
                    .map(|t| t.thread_id.as_str())
                    .collect::<Vec<_>>(),
                omitted
            ),
            (vec!["new"], 2)
        );
    }

    #[test]
    fn an_older_computer_is_told_apart_from_one_out_of_reach() {
        let status = |code, message: &str| peer_status(&MeshError::new(code, message));
        assert_eq!(
            status(
                ErrorCode::InvalidInput,
                "request does not match the route contract or body limit"
            ),
            "unsupported"
        );
        assert_eq!(
            status(
                ErrorCode::PeerUnreachable,
                "peer returned HTTP 404 Not Found"
            ),
            "unsupported"
        );
        assert_eq!(
            status(
                ErrorCode::UnsupportedVersion,
                "peer response does not match the expected contract"
            ),
            "unsupported"
        );
        assert_eq!(
            status(
                ErrorCode::PeerUnreachable,
                "did not answer within 3 seconds"
            ),
            "unreachable"
        );
        assert_eq!(
            status(ErrorCode::InvalidInput, "invalid node"),
            "unreachable"
        );
        assert_eq!(
            status(ErrorCode::PermissionDenied, "peer is not trusted"),
            "unreachable"
        );
    }

    #[test]
    fn a_report_without_a_key_is_grouped_by_client_and_folder() {
        let report = |client: &str, folder: &str| ProgressReport {
            thread: None,
            client: Some(client.into()),
            agent: None,
            folder: Some(folder.into()),
            title: None,
            prompt: None,
            state: ProgressState::Done,
            summary: String::new(),
            links: vec![],
            session: None,
        };
        let key = |r: &ProgressReport| report_key(r).unwrap();
        assert_eq!(
            key(&report("codex", "/w/shop")),
            key(&report("codex", "/w/shop"))
        );
        assert_ne!(
            key(&report("codex", "/w/shop")),
            key(&report("claude-code", "/w/shop"))
        );
        assert_ne!(
            key(&report("codex", "/w/shop")),
            key(&report("codex", "/x/shop"))
        );
        let mut given = report("codex", "/w/shop");
        given.thread = Some("release:2.1".into());
        assert_eq!(key(&given), "release:2.1");
        for bad in ["", "two words", "../x", &"k".repeat(129)] {
            given.thread = Some(bad.into());
            assert!(report_key(&given).is_err(), "{bad:?}");
        }
    }
}
