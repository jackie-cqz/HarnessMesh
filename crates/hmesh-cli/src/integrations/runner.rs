//! Explicit capability checks and verified, tool-isolated Pi background turns.
//! Native output is untrusted. A positive exit code, an accepted message,
//! or a matching session ID alone never completes a request.
use super::*;
use hmesh_security::{atomic_write, write_private_new};
use std::{io::Read, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::timeout,
};

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
}
pub(super) fn supported(id: &str) -> bool {
    matches!(
        id,
        "pi" | "codex" | "claude-code" | "opencode" | "minimax" | "zcode" | "qoder" | "trae"
    )
}

#[derive(Serialize, Deserialize)]
struct Session {
    id: String,
    binding: String,
    project: String,
    path: PathBuf,
    first_request: Uuid,
    pending: Option<Uuid>,
    #[serde(default)]
    pi_digest: Option<String>,
    #[serde(default)]
    native_turn_id: Option<String>,
}

fn session_path(local: &Local<'_>, id: &str) -> PathBuf {
    local
        .root
        .join(format!("session-{}.json", sha256_hex(id.as_bytes())))
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    ensure!(
        path.canonicalize()? == path && path.metadata()?.len() <= 32768,
        "invalid local receipt"
    );
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn request_path(root: &Path, request: Uuid) -> PathBuf {
    root.join(format!("request-{request}.json"))
}

pub(super) fn receipt(root: &Path, request: Uuid) -> Result<Value> {
    read(&request_path(root, request))
}

fn session_digest(path: &Path, target: &str, project: &Path) -> Result<String> {
    use std::io::BufRead;
    ensure!(
        path.canonicalize()? == path && path.is_file(),
        "invalid native session file"
    );
    let mut line = String::new();
    let file = fs::File::open(path)?;
    std::io::BufReader::new(std::io::Read::take(file, 16_384)).read_line(&mut line)?;
    let header: Value = serde_json::from_str(&line)?;
    ensure!(
        header["type"] == "session" && header["id"] == target && header["cwd"] == json!(project),
        "Pi session header does not match its recorded project and ID"
    );
    hmesh_security::file_sha256(path, 64 * 1024 * 1024)
}

// The CLI stream has no turn identifier. Correlate the accepted answer with
// the final native assistant message and preserve its real session entry ID.
fn pi_turn(path: &Path, outcome: &Turn) -> Result<String> {
    use std::io::BufRead;
    ensure!(
        path.canonicalize()? == path && path.metadata()?.len() <= 64 * 1024 * 1024,
        "invalid Pi session"
    );
    let file = fs::File::open(path)?;
    let mut last = None;
    for line in std::io::BufReader::new(std::io::Read::take(file, 64 * 1024 * 1024)).lines() {
        let line = line?;
        if !line.trim().is_empty() {
            last = Some(line);
        }
    }
    let entry: Value = serde_json::from_str(&last.context("empty session")?)?;
    let msg = &entry["message"];
    ensure!(
        entry["type"] == "message" && msg["role"] == "assistant" && msg["stopReason"] == "stop",
        "no terminal assistant entry"
    );
    let text = msg["content"]
        .as_array()
        .context("missing text")?
        .iter()
        .filter(|p| p["type"] == "text")
        .filter_map(|p| p["text"].as_str())
        .collect::<String>();
    ensure!(text == outcome.text, "Pi stream and session disagree");
    let native = entry["id"]
        .as_str()
        .filter(|id| valid_id(id))
        .context("no assistant entry ID")?;
    Ok(format!("{}:{native}", outcome.id))
}

fn target_session(
    local: &Local<'_>,
    project: &Project,
    key: &str,
    target: &str,
) -> Result<Session> {
    ensure!(valid_id(target), "invalid native session ID");
    let path = session_path(local, target);
    ensure!(
        path.try_exists()?,
        "unknown session, only IDs created by this local check can resume"
    );
    let record: Session = read(&path)?;
    ensure!(
        record.id == target
            && record.binding == key
            && record.project == project.project_id
            && record.path == project.path
            && record.pending.is_none(),
        "session busy or binding changed"
    );
    if local.pack.id == "pi" {
        let file = local
            .root
            .join(format!("pi-{}.jsonl", record.first_request));
        let digest = session_digest(&file, target, &project.path)?;
        ensure!(
            record.pi_digest.as_ref() == Some(&digest),
            "Pi session changed outside this receiver"
        );
    }
    Ok(record)
}

pub(super) fn check_target(
    local: &Local<'_>,
    project: &Project,
    key: &str,
    resume: Option<&str>,
) -> Result<()> {
    if let Some(target) = resume {
        target_session(local, project, key, target)?;
    }
    Ok(())
}

pub(super) async fn check(
    local: &Local<'_>,
    project: Project,
    request: Uuid,
    resume: Option<&str>,
    expect_binding: Option<&str>,
    message: Option<String>,
) -> Result<Value> {
    let profile = local.active()?;
    let id = &local.pack.id;
    ensure!(
        supported(id),
        "this product has no enabled structured CLI check"
    );
    ensure!(resume.is_none_or(valid_id), "invalid native session ID");
    let prompt = match message {
        Some(text) => text,
        None => {
            let mut text = String::new();
            std::io::stdin().take(16385).read_to_string(&mut text)?;
            text
        }
    };
    ensure!(
        !prompt.trim().is_empty() && prompt.len() <= 16384 && !prompt.contains('\0'),
        "expected 1..16384 prompt bytes"
    );
    let prompt = if expect_binding.is_some() {
        ensure!(
            id == "pi"
                && !prompt.trim_start().starts_with(['/', '!', '@'])
                && !prompt
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r')),
            "host commands or control bytes cannot be delegated"
        );
        format!("HarnessMesh remote message. Respond in text only.\n\n{prompt}")
    } else {
        prompt
    };
    let digest = sha256_hex(
        json!([
            id,
            profile.profile_id,
            profile.installation,
            profile.detached_at,
            project.project_id,
            project.path,
            resume,
            expect_binding,
            prompt
        ])
        .to_string()
        .as_bytes(),
    );
    let journal = request_path(&local.root, request);
    if journal.try_exists()? {
        let mut result = receipt(&local.root, request)?;
        ensure!(
            result["input_sha256"] == digest,
            "request ID belongs to a different input"
        );
        result["replayed"] = json!(true);
        return Ok(result);
    }
    let exe = probe::detect(local.pack).await?;
    let entry = local
        .pack
        .entries
        .iter()
        .find(|e| e.kind == "cli")
        .context("no native CLI entry")?;
    ensure!(
        entry.versions.is_empty() || entry.versions.contains(&exe.version),
        "unsupported CLI version"
    );
    let key = probe::binding(local.node, local.pack, profile, &exe, "cli");
    if let Some(expected) = expect_binding {
        ensure!(expected == key, "Pi background client binding changed");
        probe::require_background(local, &exe, &key, resume)?;
    }
    let mut previous = resume
        .map(|target| target_session(local, &project, &key, target))
        .transpose()?;
    if let Some(record) = previous.as_mut() {
        record.pending = Some(request);
    }
    let action = if resume.is_some() { "resume" } else { "create" };
    let first = previous.as_ref().map_or(request, |r| r.first_request);
    let pi_file = local.root.join(format!("pi-{first}.jsonl"));
    let mut cmd = Command::new(&exe.path);
    cmd.current_dir(&project.path)
        .kill_on_drop(true)
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .stdin(Stdio::piped())
        .env_remove(hmesh_core::progress::MANAGED_MCP_ENV)
        .env_remove(hmesh_core::progress::SESSION_ENV);
    let stdin = configure(&mut cmd, id, &pi_file, resume, &prompt)?;
    let mut result = json!({"product":id,"action":action,"request_id":request,
        "input_sha256":digest,"profile_id":profile.profile_id,"binding":key,
        "project":project.project_id,"session_id":resume,"status":"needs_reconciliation",
        "started_at":hmesh_core::now()});
    // Do not retain a previously successful check if this turn fails or its outcome is unknown.
    probe::invalidate(&local.root, action)?;
    probe::invalidate(&local.root, "report")?;
    write_private_new(&journal, &serde_json::to_vec(&result)?)?;
    if let Some(record) = &previous {
        atomic_write(
            &session_path(local, &record.id),
            &serde_json::to_vec(record)?,
        )?;
    }
    // No automatic fallback after this boundary, including timeout, crash,
    // response loss, failed native authentication or an unexpected ID.
    let attempt = invoke(cmd, stdin.then_some(prompt))
        .await
        .and_then(|bytes| decode(id, &bytes, resume, &project.path));
    let mut outcome = match attempt {
        Ok(turn) => turn,
        Err(_) => return Ok(result),
    };
    let current: Vec<Profile> = local.client.get("/local/native/profiles").await?;
    let Some(now) = select(&current, id)?.filter(|p| !p.native.detached) else {
        return Ok(result);
    };
    if probe::binding(local.node, local.pack, &now.native, &exe, "cli") != key {
        return Ok(result);
    }
    if !matches!(super::project(local.client,&project.project_id).await, Ok(current) if current.path==project.path)
    {
        return Ok(result);
    }
    if id == "pi" {
        let Ok(turn_id) = pi_turn(&pi_file, &outcome) else {
            return Ok(result);
        };
        if previous.as_ref().and_then(|r| r.native_turn_id.as_ref()) == Some(&turn_id) {
            return Ok(result);
        }
        outcome.turn_id = Some(turn_id);
    }
    let session = session_path(local, &outcome.id);
    let record = Session {
        id: outcome.id.clone(),
        binding: key.clone(),
        project: project.project_id,
        pi_digest: if id == "pi" {
            Some(session_digest(&pi_file, &outcome.id, &project.path)?)
        } else {
            None
        },
        path: project.path,
        first_request: first,
        native_turn_id: outcome.turn_id.clone(),
        pending: None,
    };
    if previous.is_none() {
        write_private_new(&session, &serde_json::to_vec(&record)?)?;
    } else {
        atomic_write(&session, &serde_json::to_vec(&record)?)?;
    }
    result["status"] = json!("completed");
    result["session_id"] = json!(outcome.id);
    result["native_turn_id"] = json!(outcome.turn_id);
    result["output_sha256"] = json!(sha256_hex(outcome.text.as_bytes()));
    result["completed_at"] = json!(hmesh_core::now());
    atomic_write(&journal, &serde_json::to_vec(&result)?)?;
    probe::record(local, &key, action, request)?;
    probe::record(local, &key, "report", request)?;
    // The native application retains the session. Do not duplicate its text
    // in the evidence store. A replay returns the digest, never another turn.
    result["text"] = json!(outcome.text);
    Ok(result)
}

fn configure(
    cmd: &mut Command,
    id: &str,
    pi_file: &Path,
    resume: Option<&str>,
    prompt: &str,
) -> Result<bool> {
    let mut input = true;
    let flag = match id {
        "pi" => {
            ensure!(
                pi_file.try_exists()? == resume.is_some() && !pi_file.is_symlink(),
                "Pi session file missing or replaced"
            );
            cmd.args([
                "-p",
                "--mode",
                "json",
                "--no-extensions",
                "--no-tools",
                "--no-mcp",
                "--no-context-files",
                "--no-themes",
                "--no-prompt-templates",
                "--no-skills",
                "--offline",
                "--no-approve",
                "--session",
            ])
            .arg(pi_file);
            return Ok(true);
        }
        "codex" | "trae" => {
            cmd.args([
                "exec",
                "--sandbox",
                "read-only",
                "--json",
                "-c",
                "mcp_servers={}",
            ]);
            if let Some(target) = resume {
                cmd.args(["resume", target]);
            }
            cmd.arg("-");
            return Ok(true);
        }
        "claude-code" => {
            cmd.args([
                "-p",
                "--permission-mode",
                "plan",
                "--strict-mcp-config",
                "--tools",
                "",
                "--output-format",
                "json",
            ]);
            "--resume"
        }
        "opencode" => {
            cmd.args(["run", "--format", "json", "--agent", "plan"]);
            "--session"
        }
        "minimax" => {
            cmd.args([
                "exec",
                "--input",
                "-",
                "--output-format",
                "json",
                "--max-steps",
                "1",
            ]);
            "--session"
        }
        "zcode" | "qoder" => {
            // These front ends accept a prompt argument. Never treat text
            // supplied on stdin as a flag (or a shell command).
            ensure!(
                !prompt.trim_start().starts_with('-'),
                "invalid prompt for this client"
            );
            if id == "zcode" {
                cmd.args(["--mode", "plan", "--json", "--no-color", "--prompt", prompt]);
            } else {
                cmd.args([
                    "--tools",
                    "",
                    "--strict-mcp-config",
                    "--output-format",
                    "json",
                    "-p",
                    prompt,
                ]);
            }
            input = false;
            "--resume"
        }
        _ => bail!("unsupported CLI check"),
    };
    if let Some(target) = resume {
        cmd.args([flag, target]);
    }
    Ok(input)
}

async fn invoke(mut cmd: Command, prompt: Option<String>) -> Result<Vec<u8>> {
    let mut child = cmd.spawn()?;
    timeout(Duration::from_secs(120), async {
        let mut input = child.stdin.take().unwrap();
        if let Some(text) = prompt {
            input.write_all(text.as_bytes()).await?;
        }
        drop(input);
        let mut bytes = Vec::new();
        let limit = 2 * 1024 * 1024;
        child
            .stdout
            .take()
            .unwrap()
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .await?;
        ensure!(
            bytes.len() as u64 <= limit && child.wait().await?.success(),
            "no bounded response from native client"
        );
        Ok(bytes)
    })
    .await?
}

#[derive(Default)]
struct Turn {
    id: String,
    turn_id: Option<String>,
    text: String,
}

impl Turn {
    fn bind(&mut self, id: &Value) -> Result<()> {
        let id = id
            .as_str()
            .filter(|s| valid_id(s))
            .context("missing native session ID")?;
        ensure!(
            self.id.is_empty() || self.id == id,
            "native CLI switched sessions"
        );
        self.id = id.into();
        Ok(())
    }
    fn answer(&mut self, value: &Value) {
        if let Some(text) = value.as_str() {
            self.text.push_str(text);
        }
    }
}

fn decode(id: &str, bytes: &[u8], expected: Option<&str>, cwd: &Path) -> Result<Turn> {
    let mut turn = Turn::default();
    let mut delivered = false;
    if matches!(id, "zcode" | "qoder" | "claude-code" | "minimax") {
        let value: Value = serde_json::from_slice(bytes)?;
        ensure!(
            value["error"].is_null() && value["is_error"] != true && value["success"] != false,
            "native client rejected"
        );
        match id {
            "zcode" => {
                turn.bind(&value["sessionId"])?;
                turn.answer(&value["response"]);
                turn.turn_id = value["turnId"].as_str().map(str::to_owned);
            }
            "minimax" => {
                turn.bind(&value["sessionId"])?;
                ensure!(
                    value["schemaVersion"] == 1
                        && value["type"] == "exec.result"
                        && value["status"] == "succeeded",
                    "not complete"
                );
                turn.answer(&value["output"]);
                turn.turn_id = value["turnId"].as_str().map(str::to_owned);
            }
            _ => {
                turn.bind(&value["session_id"])?;
                ensure!(
                    value["type"] == "result" && value["subtype"] == "success",
                    "no successful result"
                );
                turn.answer(&value["result"]);
                turn.turn_id = value["uuid"].as_str().map(str::to_owned);
            }
        }
        delivered = true;
    } else {
        for line in std::str::from_utf8(bytes)?
            .lines()
            .filter(|s| !s.trim().is_empty())
        {
            let v: Value = serde_json::from_str(line)?;
            let event = v["type"].as_str().context("missing event type")?;
            ensure!(
                !matches!(event, "error" | "turn.failed" | "abort") && v["error"].is_null(),
                "native turn failed"
            );
            match id {
                "pi" => match event {
                    "session" => {
                        ensure!(
                            v["cwd"] == json!(cwd),
                            "actual cwd does not match the project"
                        );
                        turn.bind(&v["id"])?;
                    }
                    "turn_end" => {
                        let msg = &v["message"];
                        ensure!(
                            msg["role"] == "assistant" && msg["stopReason"] == "stop" && !delivered,
                            "unexpected Pi turn"
                        );
                        for part in msg["content"].as_array().context("missing text")? {
                            if part["type"] == "text" {
                                turn.answer(&part["text"]);
                            }
                        }
                        delivered = true;
                    }
                    _ => {}
                },
                "opencode" => {
                    turn.bind(&v["sessionID"])?;
                    if event == "text" {
                        turn.answer(&v["part"]["text"]);
                    }
                    if event == "step_finish" && v["part"]["reason"] == "stop" {
                        turn.turn_id = v["part"]["messageID"].as_str().map(str::to_owned);
                        delivered = true;
                    }
                }
                "codex" | "trae" => match event {
                    "thread.started" => turn.bind(&v["thread_id"])?,
                    "item.completed" if v["item"]["type"] == "agent_message" => {
                        turn.answer(&v["item"]["text"])
                    }
                    "turn.completed" => {
                        ensure!(!delivered, "multiple turns");
                        delivered = true;
                    }
                    _ => {}
                },
                _ => bail!("unsupported stream"),
            }
        }
    }
    ensure!(
        delivered
            && valid_id(&turn.id)
            && !turn.text.trim().is_empty()
            && expected.is_none_or(|s| s == turn.id),
        "unconfirmed native result"
    );
    Ok(turn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trae_resume_uses_the_named_subcommand_and_piped_input() {
        let target = "3246a680-d58b-4bfe-9bf6-96a35b2531e1";
        let mut cmd = Command::new("traecli");
        assert!(
            configure(
                &mut cmd,
                "trae",
                Path::new(""),
                Some(target),
                "private input"
            )
            .unwrap()
        );
        let args: Vec<_> = cmd.as_std().get_args().collect();
        assert_eq!(
            args,
            [
                "exec",
                "--sandbox",
                "read-only",
                "--json",
                "-c",
                "mcp_servers={}",
                "resume",
                target,
                "-"
            ]
        );
    }

    #[test]
    fn qoder_runs_without_local_or_mcp_tools() {
        let mut cmd = Command::new("qoder");
        assert!(!configure(&mut cmd, "qoder", Path::new(""), None, "hello").unwrap());
        let args: Vec<_> = cmd.as_std().get_args().collect();
        assert!(args.windows(2).any(|pair| pair == ["--tools", ""]));
        assert!(args.iter().any(|arg| *arg == "--strict-mcp-config"));
        assert!(!args.iter().any(|arg| *arg == "--permission-mode"));
    }
}
