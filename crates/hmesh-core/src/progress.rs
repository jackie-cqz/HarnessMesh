//! Progress: what each agent on each computer is doing, one line per piece of
//! work (a "thread"). Sessions HarnessMesh runs keep theirs up to date on
//! their own; agents running elsewhere (a terminal, an IDE) report through
//! `hmesh report` or the `mesh_report` MCP tool.
//!
//! A thread crosses to paired computers, which may run another version: its
//! types accept fields they do not know, and a state they do not know reads
//! as [`ProgressState::Other`]. Everything an agent says is untrusted text.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub mod native_usage;

/// Set on every agent process HarnessMesh runs, naming the session it runs:
/// `hmesh report` there speaks for that session.
pub const SESSION_ENV: &str = "HMESH_SESSION_ID";
/// A Daemon-issued MCP credential for the ACP process, or a marker denying
/// MCP access for a managed execution without a session.
pub const MANAGED_MCP_ENV: &str = "HMESH_MANAGED_MCP";
pub const MANAGED_MCP_SCHEME: &str = "managed-session:";

/// Sharing an independent report is an owner decision for a specific peer.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportShare {
    pub peer: Uuid,
    pub thread: String,
    #[serde(default)]
    pub content: bool,
}

pub fn valid_thread_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_PROGRESS_KEY_BYTES
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
}

/// Characters of a summary kept per thread.
pub const MAX_PROGRESS_SUMMARY_CHARS: usize = 400;
/// Characters of a summary a reporter sends: more than is kept, so the
/// computer takes secrets out before it cuts the rest.
pub const MAX_REPORTED_SUMMARY_CHARS: usize = 4000;
/// Characters of a title, a prompt line or a file name.
pub const MAX_PROGRESS_TITLE_CHARS: usize = 160;
/// Characters of an agent, client or project name.
pub const MAX_PROGRESS_NAME_CHARS: usize = 64;
/// Bytes of a caller-chosen thread key.
pub const MAX_PROGRESS_KEY_BYTES: usize = 128;
pub const MAX_PROGRESS_LINKS: usize = 4;
pub const MAX_PROGRESS_LINK_BYTES: usize = 512;
/// Earlier states kept with a thread.
pub const MAX_PROGRESS_HISTORY: usize = 10;
/// Changed files named in a thread.
pub const MAX_PROGRESS_FILES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgressState {
    /// The agent is at work.
    Working,
    /// The agent waits for a person: an answer, a permission, an approval.
    Waiting,
    /// The agent cannot go on: an error, a missing key, a failed step.
    Blocked,
    /// The agent finished what it was asked (this turn, for a session).
    Done,
    /// The session was closed.
    Closed,
    /// A state a newer version knows and this one does not.
    #[serde(other)]
    Other,
}
impl ProgressState {
    /// Waiting and blocked threads need someone.
    pub fn needs_attention(self) -> bool {
        matches!(self, Self::Waiting | Self::Blocked)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgressSource {
    /// A session HarnessMesh runs: kept up to date by the daemon.
    Session,
    /// An agent's own report: its name, folder and words are its own.
    Report,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProgressDetail {
    /// What the person asked last (first line).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_done: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_total: Option<u32>,
    /// How many files the last turn changed, and the first of their names.
    pub files_changed: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Steps of the last turn that failed.
    pub failed_steps: u32,
    /// Turns the session has had.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turns: Option<u64>,
    /// Last round's reported ACP usage, projected under a separate grant.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressLink {
    pub label: String,
    /// Only `http` and `https`; other links are dropped when reported.
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressEntry {
    pub at: i64,
    pub state: ProgressState,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressThread {
    /// `session:<id>` for a session, `report:<key>` for a report.
    pub thread_id: String,
    /// The computer the agent works on.
    pub node_id: Uuid,
    pub source: ProgressSource,
    /// The agent's name; for a report, as the agent gave it.
    pub agent: String,
    /// The reporting program (`claude-code`, `codex`, an MCP client's name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// The session, for a session's thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<Uuid>,
    /// The project or folder name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub title: String,
    pub state: ProgressState,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<ProgressRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_phase: Option<String>,
    #[serde(default)]
    pub detail: ProgressDetail,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<ProgressLink>,
    /// What the agent itself said during the current turn of a session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported: Option<ProgressEntry>,
    pub created_at: i64,
    pub updated_at: i64,
    /// Earlier states, newest last.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<ProgressEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressRequest {
    pub request_id: Uuid,
    pub source_node_id: Uuid,
}

/// What an agent reports about its work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgressReport {
    /// Groups reports into one thread. Without it, the client and folder do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    /// The reporting program, e.g. `claude-code`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// The agent's name as a person knows it; defaults to the client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The folder the agent works in; only its last part is kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// What the work is about; defaults to the first summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// What the person asked, when a turn starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    pub state: ProgressState,
    #[serde(default)]
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<ProgressLink>,
    /// A session HarnessMesh runs on this computer: the report is that
    /// session's agent speaking about it, noted on the session's thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<Uuid>,
}

/// One paired computer's part of the board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerProgress {
    pub node_id: Uuid,
    pub name: String,
    /// `ok`, `unreachable`, or `unsupported` (a version without progress).
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// What one computer hands a paired one: its most current threads, and how
/// many more it has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressShare {
    pub threads: Vec<ProgressThread>,
    #[serde(default)]
    pub omitted: usize,
}

/// Every thread this computer can see: its own and its paired computers'.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressBoard {
    pub node_id: Uuid,
    /// Without their history: the board shows where things stand now.
    pub threads: Vec<ProgressThread>,
    pub peers: Vec<PeerProgress>,
    /// Threads left out to keep the board within what one reply may carry.
    #[serde(default)]
    pub omitted: usize,
    pub observed_at: i64,
}

/// The name a reporting program goes by, the same whether it reports through
/// a hook or as an MCP client: `codex-mcp-client` is `codex`, `Claude Code`
/// is `claude-code`.
pub fn progress_client(name: &str) -> String {
    let mut name = name.trim().to_lowercase().replace([' ', '_'], "-");
    for suffix in ["-mcp-client", "-mcp"] {
        if let Some(stripped) = name.strip_suffix(suffix)
            && !stripped.is_empty()
        {
            name = stripped.to_owned();
        }
    }
    progress_text(&name, MAX_PROGRESS_NAME_CHARS)
}

/// Cut text to `limit` characters, adding an ellipsis when cut.
pub fn progress_text(text: &str, limit: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(limit.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// A one-paragraph summary of an agent's answer: Markdown markers and code
/// blocks left out, lines joined, cut to the summary limit.
pub fn progress_summary(text: &str) -> String {
    progress_summary_within(text, MAX_PROGRESS_SUMMARY_CHARS)
}

/// [`progress_summary`], cut to `limit` characters instead.
pub fn progress_summary_within(text: &str, limit: usize) -> String {
    let mut lines = vec![];
    let mut in_code = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_code = !in_code;
            continue;
        }
        if in_code || trimmed.is_empty() || trimmed.starts_with('|') {
            if !lines.is_empty() && trimmed.is_empty() && lines.len() >= 3 {
                break;
            }
            continue;
        }
        let mut plain = trimmed
            .trim_start_matches(['#', '>', '-', '*', '+'])
            .trim_start()
            .replace("**", "")
            .replace("__", "")
            .replace('`', "");
        // *emphasis* comes in pairs; a lone star (a * b) is left alone.
        if plain.matches('*').count() % 2 == 0 {
            plain = plain.replace('*', "");
        }
        if !plain.is_empty() {
            lines.push(plain);
        }
        if lines.join(" ").chars().count() > limit {
            break;
        }
    }
    progress_text(&lines.join(" "), limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_from_a_newer_version_still_reads() {
        let state: ProgressState = serde_json::from_str("\"paused\"").unwrap();
        assert_eq!(state, ProgressState::Other);
        let thread: ProgressThread = serde_json::from_value(serde_json::json!({
            "thread_id":"report:x","node_id":Uuid::nil(),"source":"future","agent":"a",
            "title":"t","state":"done","summary":"s","created_at":1,"updated_at":2,
            "someday":true
        }))
        .unwrap();
        assert_eq!(thread.source, ProgressSource::Other);
    }

    #[test]
    fn a_program_has_one_name_through_hooks_and_mcp() {
        assert_eq!(progress_client("codex-mcp-client"), "codex");
        assert_eq!(progress_client("Claude Code"), "claude-code");
        assert_eq!(progress_client("claude-code"), "claude-code");
        assert_eq!(progress_client("gemini_cli_mcp_client"), "gemini-cli");
        assert_eq!(progress_client("-mcp"), "-mcp");
    }

    #[test]
    fn summaries_keep_the_words_not_the_markup() {
        let answer = "## Fixed\n\nThe test failed because `add` **subtracted**.\n\n```rust\nfn add() {}\n```\n- Changed `a - b`, *3 passed*\n\n| a | b |\n";
        assert_eq!(
            progress_summary(answer),
            "Fixed The test failed because add subtracted. Changed a - b, 3 passed"
        );
        assert_eq!(progress_summary("Area is a * b"), "Area is a * b");
        let long = "word ".repeat(400);
        let cut = progress_summary(&long);
        assert_eq!(cut.chars().count(), MAX_PROGRESS_SUMMARY_CHARS);
        assert!(cut.ends_with('…'));
    }
}
