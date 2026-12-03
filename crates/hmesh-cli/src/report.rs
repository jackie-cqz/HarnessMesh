//! `hmesh report`: an agent tells this computer's HarnessMesh where its work
//! stands, and the panel's 进展 page shows it.
//!
//! Hooks call it after every turn: `--from claude-code` reads the event a
//! Claude Code hook receives on stdin, `--from codex` the JSON Codex hands its
//! `notify` program as the last argument. A hook must never get in the
//! agent's way: it prints nothing on stdout (Claude Code would add it to the
//! conversation), says what went wrong on stderr, and exits 0.
//!
//! Inside a session HarnessMesh runs (`HMESH_SESSION_ID` is set) the daemon
//! already follows every turn: hooks stay quiet there, and a report made by
//! hand is noted on that session's own thread.
use hmesh_core::progress::*;
use hmesh_core::*;
use hmesh_security::Instance;
use serde_json::Value;
use std::path::Path;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use uuid::Uuid;

/// Everything a hook does, reading its input included, ends within this.
pub const HOOK_DEADLINE: Duration = Duration::from_secs(4);
/// A hook event larger than this is not read further.
const MAX_HOOK_INPUT_BYTES: u64 = 4 * 1024 * 1024;
/// How long the daemon has to take a report.
const POST_SECONDS: u64 = 3;

/// Where a hook's event comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hook {
    ClaudeCode,
    Codex,
}
impl Hook {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "claude-code" => Some(Self::ClaudeCode),
            "codex" => Some(Self::Codex),
            _ => None,
        }
    }
}

/// The session HarnessMesh runs this command in, if any.
pub fn current_session() -> Option<Uuid> {
    std::env::var(SESSION_ENV)
        .ok()
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
}

/// A folder as the same folder reads everywhere: symbolic links resolved.
pub fn folder(path: &Path) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn base(client: &str, agent: &str, cwd: Option<&str>, state: ProgressState) -> ProgressReport {
    ProgressReport {
        thread: None,
        client: Some(client.to_owned()),
        agent: Some(agent.to_owned()),
        folder: cwd
            .filter(|c| !c.trim().is_empty())
            .map(|c| folder(Path::new(c))),
        title: None,
        prompt: None,
        state,
        summary: String::new(),
        links: vec![],
        session: None,
    }
}

/// An answer's words, more than the computer keeps: it cuts them only after
/// taking out the secrets it knows, so no part of one is left behind here.
fn summary(answer: &str) -> String {
    progress_summary_within(answer, MAX_REPORTED_SUMMARY_CHARS)
}

/// What a Claude Code hook event says about the work, or `None` for an event
/// that says nothing worth showing.
///
/// The work is filed under `project_dir` (Claude Code's `CLAUDE_PROJECT_DIR`)
/// when given: the folder Claude Code was started in, where its MCP servers
/// run too, even after the agent changed into a subfolder.
fn from_claude_code(
    event: &Value,
    project_dir: Option<&str>,
    include_content: bool,
) -> Option<ProgressReport> {
    let cwd = project_dir
        .filter(|dir| !dir.trim().is_empty())
        .or(event["cwd"].as_str());
    let report = |state| base("claude-code", "Claude Code", cwd, state);
    match event["hook_event_name"].as_str()? {
        "UserPromptSubmit" => {
            let mut report = report(ProgressState::Working);
            // What a person or program asked; a turn the agent gave itself
            // (a wake-up, a task notice) only starts work.
            if include_content && matches!(event["source"].as_str(), None | Some("user" | "sdk")) {
                report.prompt = event["prompt"].as_str().map(str::to_owned);
            }
            Some(report)
        }
        "Stop" => {
            // Work left running in the background is not done yet.
            let busy = event["background_tasks"]
                .as_array()
                .is_some_and(|tasks| !tasks.is_empty());
            let mut report = report(if busy {
                ProgressState::Working
            } else {
                ProgressState::Done
            });
            if include_content {
                report.summary = summary(event["last_assistant_message"].as_str().unwrap_or(""));
            }
            Some(report)
        }
        "StopFailure" => {
            let mut report = report(ProgressState::Blocked);
            if include_content {
                let error = event["error"].as_str().unwrap_or("error");
                report.summary = match event["error_details"].as_str().map(str::trim) {
                    Some(details) if !details.is_empty() => format!("{error}: {details}"),
                    _ => error.to_owned(),
                };
            }
            Some(report)
        }
        // A permission or a question waits for the person.
        "Notification"
            if matches!(
                event["notification_type"].as_str(),
                Some("permission_prompt" | "elicitation_dialog")
            ) =>
        {
            let mut report = report(ProgressState::Waiting);
            if include_content {
                report.summary = event["message"].as_str().unwrap_or("").to_owned();
            }
            Some(report)
        }
        _ => None,
    }
}

/// What a Codex `notify` event says: a finished turn.
fn from_codex(event: &Value, include_content: bool) -> Option<ProgressReport> {
    if event["type"] != "agent-turn-complete" {
        return None;
    }
    let mut report = base("codex", "Codex", event["cwd"].as_str(), ProgressState::Done);
    if include_content {
        report.summary = summary(event["last-assistant-message"].as_str().unwrap_or(""));
        report.prompt = event["input-messages"]
            .as_array()
            .and_then(|messages| {
                messages
                    .iter()
                    .rev()
                    .filter_map(Value::as_str)
                    .find(|m| !m.trim().is_empty())
            })
            .map(str::to_owned);
    }
    Some(report)
}

/// Hand a report to this computer's daemon.
pub async fn send(dir: &Path, report: &ProgressReport) -> Result<ProgressThread> {
    let instance = Instance::load(dir).map_err(|error| {
        MeshError::new(
            ErrorCode::Internal,
            format!("no HarnessMesh node at {} ({error})", dir.display()),
        )
    })?;
    let client = hmesh_daemon::local_client(&instance).map_err(|error| {
        MeshError::new(
            ErrorCode::PeerUnreachable,
            format!("the HarnessMesh daemon is not running ({error})"),
        )
    })?;
    client
        .post_with_timeout("/local/progress", report, POST_SECONDS)
        .await
}

async fn read_stdin() -> Result<Value> {
    let mut bytes = vec![];
    tokio::io::stdin()
        .take(MAX_HOOK_INPUT_BYTES)
        .read_to_end(&mut bytes)
        .await
        .map_err(|error| MeshError::input(format!("could not read the hook event: {error}")))?;
    serde_json::from_slice(&bytes)
        .map_err(|error| MeshError::input(format!("the hook event is not JSON: {error}")))
}

/// Report what a hook event says. Never fails: problems go to stderr.
pub async fn hook(dir: &Path, from: Hook, payload: Option<&str>, include_content: bool) {
    if current_session().is_some() {
        return;
    }
    let work = async {
        let event = match from {
            Hook::ClaudeCode => read_stdin().await?,
            Hook::Codex => serde_json::from_str(payload.unwrap_or("")).map_err(|error| {
                MeshError::input(format!(
                    "Codex passes its event as the last argument; that is not JSON: {error}"
                ))
            })?,
        };
        let report = match from {
            Hook::ClaudeCode => from_claude_code(
                &event,
                std::env::var("CLAUDE_PROJECT_DIR").ok().as_deref(),
                include_content,
            ),
            Hook::Codex => from_codex(&event, include_content),
        };
        if let Some(report) = report {
            send(dir, &report).await?;
        }
        Ok::<_, MeshError>(())
    };
    match tokio::time::timeout(HOOK_DEADLINE, work).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => eprintln!("hmesh report: {}", error.message),
        Err(_) => eprintln!(
            "hmesh report: gave up after {} seconds",
            HOOK_DEADLINE.as_secs()
        ),
    }
}

/// `label=url`, or a bare URL labelled with its host.
pub fn link(text: &str) -> Result<ProgressLink> {
    let (label, url) = match text.split_once('=') {
        Some((label, url)) if !label.contains("://") => (label.trim().to_owned(), url.trim()),
        _ => (String::new(), text.trim()),
    };
    let parsed = url::Url::parse(url)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .ok_or_else(|| MeshError::input(format!("not an http or https link: {url}")))?;
    let label = if label.is_empty() {
        parsed.host_str().unwrap_or("link").to_owned()
    } else {
        label
    };
    Ok(ProgressLink {
        label,
        url: url.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn from_claude_code_test(event: &Value) -> Option<ProgressReport> {
        from_claude_code(event, None, true)
    }

    #[test]
    fn the_folder_claude_code_started_in_files_the_work() {
        let event = json!({"hook_event_name":"Stop","cwd":"/nowhere/shop/src/deep"});
        let filed = from_claude_code(&event, Some("/nowhere/shop"), false).unwrap();
        assert_eq!(filed.folder.as_deref(), Some("/nowhere/shop"));
        let fallback = from_claude_code(&event, Some(" "), false).unwrap();
        assert_eq!(fallback.folder.as_deref(), Some("/nowhere/shop/src/deep"));
    }

    #[test]
    fn a_long_answer_is_left_for_the_computer_to_cut() {
        let long = "word ".repeat(2000);
        let done = from_claude_code_test(
            &json!({"hook_event_name":"Stop","cwd":"/x","last_assistant_message":long}),
        )
        .unwrap();
        assert!(done.summary.chars().count() > MAX_PROGRESS_SUMMARY_CHARS);
        assert_eq!(done.summary.chars().count(), MAX_REPORTED_SUMMARY_CHARS);
    }

    #[test]
    fn claude_code_hooks_say_what_the_turn_did() {
        let start = from_claude_code_test(&json!({
            "hook_event_name":"UserPromptSubmit","session_id":"s","cwd":"/nowhere/shop",
            "prompt":"Fix the checkout\nmore detail","source":"user"
        }))
        .unwrap();
        assert_eq!(start.state, ProgressState::Working);
        assert_eq!(
            start.prompt.as_deref(),
            Some("Fix the checkout\nmore detail")
        );
        assert_eq!(start.client.as_deref(), Some("claude-code"));
        assert_eq!(start.folder.as_deref(), Some("/nowhere/shop"));

        let woke = from_claude_code_test(&json!({
            "hook_event_name":"UserPromptSubmit","cwd":"/x","prompt":"<task-notification>","source":"system"
        }))
        .unwrap();
        assert_eq!(woke.prompt, None);

        let done = from_claude_code_test(&json!({
            "hook_event_name":"Stop","cwd":"/x","stop_hook_active":false,
            "last_assistant_message":"## Done\n\nThe **checkout** works."
        }))
        .unwrap();
        assert_eq!(done.state, ProgressState::Done);
        assert_eq!(done.summary, "Done The checkout works.");

        let busy = from_claude_code_test(&json!({
            "hook_event_name":"Stop","cwd":"/x","background_tasks":[{"id":"b"}]
        }))
        .unwrap();
        assert_eq!(busy.state, ProgressState::Working);

        let failed = from_claude_code_test(&json!({
            "hook_event_name":"StopFailure","cwd":"/x","error":"rate_limit","error_details":"429 Too Many Requests"
        }))
        .unwrap();
        assert_eq!(failed.state, ProgressState::Blocked);
        assert_eq!(failed.summary, "rate_limit: 429 Too Many Requests");

        let asks = from_claude_code_test(&json!({
            "hook_event_name":"Notification","cwd":"/x","notification_type":"permission_prompt",
            "message":"Claude needs your permission to use Bash"
        }))
        .unwrap();
        assert_eq!(asks.state, ProgressState::Waiting);

        for quiet in [
            json!({"hook_event_name":"Notification","notification_type":"idle_prompt","message":"waiting"}),
            json!({"hook_event_name":"PreToolUse","tool_name":"Bash"}),
            json!({"no":"event"}),
        ] {
            assert_eq!(from_claude_code_test(&quiet), None);
        }
    }

    #[test]
    fn a_codex_notification_is_a_finished_turn() {
        let event = json!({
            "type":"agent-turn-complete","thread-id":"t","turn-id":"1","cwd":"/nowhere/api",
            "input-messages":["first ask","rename the handler"],
            "last-assistant-message":"Renamed `handle` to `serve`."
        });
        let private = from_codex(&event, false).unwrap();
        assert_eq!(private.state, ProgressState::Done);
        assert_eq!(private.prompt, None);
        assert!(private.summary.is_empty());
        let report = from_codex(&event, true).unwrap();
        assert_eq!(report.state, ProgressState::Done);
        assert_eq!(report.client.as_deref(), Some("codex"));
        assert_eq!(report.prompt.as_deref(), Some("rename the handler"));
        assert_eq!(report.summary, "Renamed handle to serve.");
        assert_eq!(
            from_codex(&json!({"type":"approval-requested"}), false),
            None
        );
    }

    #[test]
    fn links_are_web_links() {
        let named = link("PR=https://example.com/pr/1").unwrap();
        assert_eq!(
            (named.label.as_str(), named.url.as_str()),
            ("PR", "https://example.com/pr/1")
        );
        let bare = link("https://ci.example.com/run?a=b").unwrap();
        assert_eq!(bare.label, "ci.example.com");
        assert_eq!(bare.url, "https://ci.example.com/run?a=b");
        assert!(link("file:///etc/passwd").is_err());
        assert!(link("x=javascript:alert(1)").is_err());
    }
}
