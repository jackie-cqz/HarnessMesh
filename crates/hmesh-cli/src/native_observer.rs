use anyhow::{Context, Result};
use hmesh_core::{
    native_delegation::NativeProfile,
    progress::{
        MANAGED_MCP_ENV, ProgressState,
        native_usage::{MAX_NOTE_BYTES, Observation},
        valid_thread_key,
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::OpenOptions,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub async fn observe(dir: &Path, profile: Uuid, installation: Option<Uuid>) -> Result<Value> {
    let mut bytes = Vec::new();
    std::io::stdin().take(16_385).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() <= 16_384, "native observation exceeds 16 KiB");
    let body: Observation = serde_json::from_slice(&bytes).context("invalid native observation")?;
    hmesh_mcp::observe_native(dir, profile, installation, &body).await
}

pub async fn codex_notify(
    dir: &Path,
    profile: Uuid,
    installation: Option<Uuid>,
    previous: &str,
    event: &str,
) -> Result<()> {
    let forward = async {
        if previous.is_empty() {
            return Ok(());
        }
        #[derive(Deserialize)]
        struct Previous {
            notify: Vec<String>,
        }
        let previous: Previous = toml::from_str(&format!("notify = {previous}"))
            .map_err(|_| anyhow::anyhow!("invalid previous Codex notifier configuration"))?;
        if let Some((command, args)) = previous.notify.split_first() {
            let status = tokio::process::Command::new(command)
                .args(args)
                .arg(event)
                .status()
                .await
                .context("could not run the previous Codex notifier")?;
            anyhow::ensure!(
                status.success(),
                "the previous Codex notifier returned {status}"
            );
        }
        Ok(())
    };
    let report = async {
        if crate::report::current_session().is_some() || std::env::var_os(MANAGED_MCP_ENV).is_some()
        {
            return;
        }
        if let Some(body) = codex_observation(event) {
            let result = tokio::time::timeout(
                crate::report::HOOK_DEADLINE,
                hmesh_mcp::observe_native_with_note(dir, profile, installation, body, || {
                    codex_reply(event)
                }),
            )
            .await;
            if !matches!(result, Ok(Ok(_))) {
                eprintln!("hmesh: Codex completion observation was not recorded");
            }
        }
    };
    let (forwarded, ()) = tokio::join!(forward, report);
    forwarded
}

fn codex_observation(event: &str) -> Option<Observation> {
    #[derive(Deserialize)]
    struct Event {
        #[serde(rename = "type")]
        kind: String,
        #[serde(rename = "thread-id")]
        thread: String,
        cwd: Option<PathBuf>,
    }
    let event: Event = serde_json::from_str(event).ok()?;
    (event.kind == "agent-turn-complete" && valid_thread_key(&event.thread)).then(|| Observation {
        session: event.thread,
        state: ProgressState::Done,
        folder: event.cwd.filter(|path| path.is_absolute()),
        sample: None,
        note: None,
    })
}

fn codex_reply(event: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Reply {
        #[serde(rename = "last-assistant-message")]
        text: Option<String>,
    }
    let reply: Reply = serde_json::from_str(event).ok()?;
    let text = reply.text.as_deref()?.trim();
    let mut end = text.len().min(MAX_NOTE_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (end != 0).then(|| text[..end].to_owned())
}

pub fn export(dir: &Path, profile: &NativeProfile, output: &Path, content: bool) -> Result<Value> {
    let code = match profile.harness.as_str() {
        "pi" => include_str!("native_observers/pi.js"),
        "dsh" => include_str!("native_observers/dsh.js"),
        _ => anyhow::bail!("native observation export supports Pi and DSH"),
    };
    let settings = json!({
        "binary": std::env::current_exe()?,
        "node": dir.canonicalize()?,
        "profile": profile.profile_id,
        "installation": profile.installation,
        "content":content,
    });
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)?;
    writeln!(file, "const config = {settings};")?;
    file.write_all(include_str!("native_observers/common.js").as_bytes())?;
    file.write_all(code.as_bytes())?;
    Ok(
        json!({"output":output,"harness":profile.harness,"profile_id":profile.profile_id,"includes_content":content}),
    )
}
