//! Native product identities and entry-specific evidence are independent of ACP.
use serde_json::{Value, json};
use std::process::Command;
fn run(args: &[&str]) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_hmesh"))
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}
#[test]
fn packs_are_not_acp_aliases() {
    let catalogue = run(&["integrations", "list"]);
    let packs = catalogue["integrations"].as_array().unwrap();
    assert_eq!(packs.len(), 12);
    let existing = run(&["agent", "catalog"]);
    for id in [
        "pi",
        "dsh",
        "codex",
        "claude-code",
        "opencode",
        "kimi",
        "minimax",
        "hermes",
        "trae",
        "qoder",
        "workbuddy",
        "zcode",
    ] {
        let p = packs.iter().find(|p| p["id"] == id).unwrap();
        let kind: hmesh_core::HarnessKind = serde_json::from_value(json!(id)).unwrap();
        assert_eq!(kind.as_str(), id);
        assert_eq!(p["protocol"], 1);
        assert!(
            p["entries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["offers"].as_array().unwrap().contains(&json!("call")))
        );
        if ["trae", "qoder", "workbuddy", "zcode"].contains(&id) {
            assert!(
                !existing["agents"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|a| a["kind"] == id)
            );
            assert!(kind.spec().command.is_none());
        }
    }
}

use hmesh_core::NodeConfig;
use hmesh_security::Instance;
use std::{fs, path::Path, process::Stdio, time::Duration};

fn local(dir: &Path) -> Command {
    let home = dir.parent().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hmesh"));
    cmd.arg("--data-dir")
        .arg(dir)
        .arg("--json")
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("PI_CODING_AGENT_DIR", home.join("pi"))
        .env("DSH_HOME", home.join("dsh"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("CODEX_HOME", home.join("codex"));
    cmd
}
fn operate(dir: &Path, args: &[&str]) -> Value {
    let out = local(dir).arg("integrations").args(args).output().unwrap();
    assert!(
        out.status.success(),
        "{} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

async fn isolated(
    root: &Path,
) -> (
    Instance,
    tokio::process::Child,
    hmesh_transport::Client,
    String,
) {
    let mut config = NodeConfig::default();
    config.node.listen_port = 0;
    let instance = Instance::init(&root.join("node"), config).unwrap();
    let mut cmd = tokio::process::Command::from(local(&instance.dir));
    let daemon = cmd
        .args(["daemon", "start"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let client = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Ok(client) = hmesh_daemon::local_client(&instance)
                && client.get::<Value>("/local/status").await.is_ok()
            {
                break client;
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    })
    .await
    .unwrap();
    let path = root.join("project");
    fs::create_dir(&path).unwrap();
    let project = client
        .post::<_, Value>("/local/projects", &json!({"path":path}))
        .await
        .unwrap();
    (
        instance,
        daemon,
        client,
        project["project_id"].as_str().unwrap().to_owned(),
    )
}

fn apply(dir: &Path, cmd: &[&str]) -> Value {
    let plan = operate(dir, cmd);
    let mut args = cmd.to_vec();
    args.extend(["--confirm", plan["confirm"].as_str().unwrap()]);
    operate(dir, &args)
}

#[tokio::test]
async fn import_is_scoped_and_revocation_retries_only_the_edited_file() {
    let root = tempfile::tempdir().unwrap();
    let (instance, _daemon, client, project) = isolated(root.path()).await;
    let dir = &instance.dir;
    let plan = operate(dir, &["install", "workbuddy"]);
    assert_eq!(plan["vendor_forwarding"], false);
    assert!(!Path::new(plan["file"].as_str().unwrap()).exists());
    assert!(
        !local(dir)
            .args([
                "integrations",
                "install",
                "workbuddy",
                "--confirm",
                "invalid"
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
    let installed = apply(dir, &["install", "workbuddy"]);
    assert_eq!(installed["requires_import"], true);
    let path = Path::new(installed["file"].as_str().unwrap());
    let fragment = fs::read_to_string(path).unwrap();
    assert!(fragment.contains(installed["profile_id"].as_str().unwrap()));
    assert!(!fragment.contains("owner.token"));
    assert_eq!(
        installed["profile_id"],
        apply(dir, &["install", "workbuddy"])["profile_id"]
    );
    assert!(apply(dir, &["detach", "workbuddy"])["detached"] == true);
    assert!(!path.exists());
    assert_eq!(
        installed["profile_id"],
        apply(dir, &["install", "workbuddy"])["profile_id"]
    );

    let profile: Value = client
        .post(
            "/local/native/profiles",
            &json!({"harness":"pi","label":"Test Pi"}),
        )
        .await
        .unwrap();
    let command = ["plugin", "pi", "--project", &project];
    let preview = operate(dir, &command);
    assert_eq!(preview["config"]["HMESH_PROFILE"], profile["profile_id"]);
    assert_eq!(preview["config"]["HMESH_RETURN_TEXT"], "0");
    assert_eq!(preview["config"]["HMESH_RETURN_MODES"], "");
    assert!(
        !local(dir)
            .args([
                "integrations",
                "plugin",
                "pi",
                "--project",
                &project,
                "--return-mode",
                "deliver_result"
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
    let modes = operate(
        dir,
        &[
            "plugin",
            "pi",
            "--project",
            &project,
            "--return-text",
            "--return-mode",
            "notify",
            "--return-mode",
            "deliver_result",
        ],
    );
    assert_eq!(
        modes["config"]["HMESH_RETURN_MODES"],
        "notify,deliver_result"
    );
    assert_ne!(modes["confirm"], preview["confirm"]);
    assert!(
        !local(dir)
            .args([
                "integrations",
                "plugin",
                "pi",
                "--project",
                &project,
                "--return-text",
                "--confirm",
                preview["confirm"].as_str().unwrap()
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
    let plugin = apply(dir, &command);
    let path = Path::new(plugin["launch"][2].as_str().unwrap());
    let body = fs::read(path).unwrap();
    let other = path.with_file_name("bridge.mjs");
    fs::write(path, "edited by the owner").unwrap();
    let detach = apply(dir, &["detach", "pi"]);
    assert_eq!(detach["detached"], false);
    assert_eq!(detach["pending_files"], json!(["index.mjs"]));
    assert_eq!(fs::read_to_string(path).unwrap(), "edited by the owner");
    assert!(!other.exists());
    // Files created after successful cleanup are never removed on retry.
    fs::write(&other, "another file").unwrap();
    fs::write(path, body).unwrap();
    let retry = apply(dir, &["detach", "pi"]);
    assert_eq!(retry["detached"], true);
    assert!(!path.exists());
    assert_eq!(fs::read_to_string(other).unwrap(), "another file");
}

#[cfg(unix)]
#[tokio::test]
async fn local_cli_binds_project_version_and_exact_session_before_reuse() {
    use std::{io::Write, os::unix::fs::PermissionsExt};
    let root = tempfile::tempdir().unwrap();
    let (instance, _daemon, _, project) = isolated(root.path()).await;
    let dir = &instance.dir;
    let script = root.path().join("zcode");
    let binary = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo 1.2.3; exit 0; fi
echo turn >> calls
case "$*" in
 *mismatch*) echo '{"sessionId":"OTHER","response":"wrong target"}' ;;
 *) echo '{"sessionId":"EXACT","turnId":"T","response":"local proof"}' ;;
esac"#;
    fs::write(&script, binary).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    apply(dir, &["install", "zcode"]);
    let check = |request: &str, prompt: &str, target: Option<&str>| {
        let mut cmd = local(dir);
        cmd.env("PATH", root.path()).args([
            "integrations",
            "run",
            "zcode",
            "--allow-model",
            "--project",
            &project,
            "--request-id",
            request,
        ]);
        if let Some(target) = target {
            cmd.args(["--resume", target]);
        }
        let mut p = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        p.stdin
            .take()
            .unwrap()
            .write_all(prompt.as_bytes())
            .unwrap();
        let out = p.wait_with_output().unwrap();
        out.status
            .success()
            .then(|| serde_json::from_slice::<Value>(&out.stdout).unwrap())
    };
    let probe = || {
        let out = local(dir)
            .env("PATH", root.path())
            .args(["integrations", "probe", "zcode"])
            .output()
            .unwrap();
        let data: Value = serde_json::from_slice(&out.stdout).unwrap();
        let entries = data["integrations"][0]["entries"].as_array().unwrap();
        entries.iter().find(|e| e["kind"] == "cli").unwrap()["actions"][0]["verified"] == true
    };
    let new_id = || uuid::Uuid::new_v4().to_string();
    let first = new_id();
    assert!(!probe());
    assert_eq!(
        check(&first, "question", None).unwrap()["session_id"],
        "EXACT"
    );
    assert!(probe());
    let replay = check(&first, "question", None).unwrap();
    assert_eq!(replay["replayed"], true);
    assert!(replay.get("text").is_none());
    assert!(check(&first, "edited", None).is_none());
    assert!(check(&new_id(), "second", Some("OTHER")).is_none());
    assert_eq!(
        check(&new_id(), "second", Some("EXACT")).unwrap()["status"],
        "completed"
    );
    assert_eq!(
        check(&new_id(), "mismatch", Some("EXACT")).unwrap()["status"],
        "needs_reconciliation"
    );
    assert!(check(&new_id(), "reconnect", Some("EXACT")).is_none());
    fs::write(&script, binary.replace("1.2.3", "1.2.4")).unwrap();
    assert!(!probe());
    assert_eq!(
        fs::read_to_string(root.path().join("project/calls"))
            .unwrap()
            .lines()
            .count(),
        3
    );
}

#[cfg(unix)]
#[tokio::test]
async fn pi_background_target_rechecks_proofs_history_project_and_tool_isolation() {
    use std::{io::Write, os::unix::fs::PermissionsExt};
    let root = tempfile::tempdir().unwrap();
    let (instance, _daemon, client, project) = isolated(root.path()).await;
    let profile: Value = client
        .post(
            "/local/native/profiles",
            &json!({"harness":"pi","label":"Background"}),
        )
        .await
        .unwrap();
    let bin = root.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let pi = bin.join("pi");
    fs::write(&pi,r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo 1.4.0; exit 0; fi
case "$*" in
  *--no-extensions*--no-tools*--no-mcp*--no-context-files*--no-prompt-templates*--no-skills*--no-approve*--session*) ;;
  *) exit 1 ;;
esac
while [ "$1" != "--session" ]; do shift; done
file=$2
IFS= read -r first || :
printf '%s\n' "$first" >> calls
header='{"type":"session","id":"PI-SESSION","cwd":"'"$PWD"'"}'
msg='{"role":"assistant","content":[{"type":"text","text":"answer"}],"stopReason":"stop"}'
if [ ! -f "$file" ]; then echo "$header" > "$file"; fi
printf '{"type":"message","id":"msg-%s","message":%s}\n' "$$" "$msg" >> "$file"
echo "$header"
printf '{"type":"turn_end","message":%s}\n' "$msg"
"#).unwrap();
    fs::set_permissions(&pi, fs::Permissions::from_mode(0o700)).unwrap();
    let typed = |action: &str, pid: &str, session: Option<&str>| {
        let mut cmd = local(&instance.dir);
        cmd.env("PATH", &bin)
            .args(["integrations", action, "pi", "--project", pid]);
        if let Some(session) = session {
            cmd.args(["--resume", session]);
        }
        cmd
    };
    let target = |pid: &str, session: Option<&str>| {
        let out = typed("target", pid, session).output().unwrap();
        out.status
            .success()
            .then(|| serde_json::from_slice::<Value>(&out.stdout).unwrap())
    };
    let turn = |prompt: &str, session: Option<&str>, binding: Option<&str>| {
        let mut cmd = typed("run", &project, session);
        if let Some(key) = binding {
            cmd.args(["--expect-binding", key]);
        }
        let mut child = cmd
            .args([
                "--allow-model",
                "--request-id",
                &uuid::Uuid::new_v4().to_string(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(prompt.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        out.status
            .success()
            .then(|| serde_json::from_slice::<Value>(&out.stdout).unwrap())
    };
    let session = Some("PI-SESSION");
    assert!(target(&project, None).is_none());
    let a = turn("first", None, None).unwrap();
    assert_eq!(a["status"], "completed");
    let identity = target(&project, None).unwrap();
    assert_eq!(identity["profile_id"], profile["profile_id"]);
    assert_eq!(identity["version"], "1.4.0");
    let key = identity["binding"].as_str();
    assert!(target(&project, session).is_none());
    assert!(turn("blocked", session, key).is_none());
    let b = turn("resume", session, None).unwrap();
    assert_ne!(a["native_turn_id"], b["native_turn_id"]);
    assert_eq!(target(&project, session).unwrap(), identity);
    assert!(target(&project, Some("other")).is_none());
    let other_dir = root.path().join("second");
    fs::create_dir(&other_dir).unwrap();
    let other: Value = client
        .post("/local/projects", &json!({"path":other_dir}))
        .await
        .unwrap();
    assert!(target(other["project_id"].as_str().unwrap(), session).is_none());
    assert!(turn("blocked", session, Some("stale")).is_none());
    for forbidden in ["/compact", " !whoami", "@file", "x\u{001b}y"] {
        assert!(turn(forbidden, session, key).is_none());
    }
    let remote = turn("hello", session, key).unwrap();
    assert_eq!(remote["status"], "completed");
    assert_ne!(remote["native_turn_id"], b["native_turn_id"]);
    let calls = fs::read_to_string(root.path().join("project/calls")).unwrap();
    assert_eq!(calls.lines().count(), 3);
    assert!(
        calls
            .lines()
            .last()
            .unwrap()
            .starts_with("HarnessMesh remote message")
    );
    let folder = instance.dir.join("integrations/pi");
    let file = folder.join(format!("pi-{}.jsonl", a["request_id"].as_str().unwrap()));
    fs::OpenOptions::new()
        .append(true)
        .open(file)
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    assert!(target(&project, session).is_none());
    assert!(turn("stale session", session, key).is_none());
    fs::remove_file(folder.join("cli-report.json")).unwrap();
    assert!(target(&project, None).is_none());
}

// Exercise the actual MCP binary with the exact generated argv, never a
// vendor client. A successful handshake is deliberately not a call proof.
#[tokio::test]
async fn staged_mcp_fragments_initialize_only_the_named_profile() {
    use tokio::io::AsyncWriteExt;
    let root = tempfile::tempdir().unwrap();
    let (instance, _daemon, client, _project) = isolated(root.path()).await;
    let dir = &instance.dir;
    for id in [
        "zcode",
        "qoder",
        "trae",
        "workbuddy",
        "hermes",
        "kimi",
        "minimax",
    ] {
        let installed = apply(dir, &["install", id]);
        let body = fs::read_to_string(installed["file"].as_str().unwrap()).unwrap();
        let fragment: Value = if id == "trae" {
            toml::from_str(&body).unwrap()
        } else {
            serde_json::from_str(&body).unwrap()
        };
        let key = if matches!(id, "trae" | "hermes") {
            "mcp_servers"
        } else {
            "mcpServers"
        };
        let server = &fragment[key]["harnessmesh"];
        let args = server["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| arg.as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            fs::canonicalize(server["command"].as_str().unwrap()).unwrap(),
            fs::canonicalize(env!("CARGO_BIN_EXE_hmesh")).unwrap()
        );
        assert_eq!(args[2], "mcp");
        assert_eq!(args[3], "--profile");
        assert_eq!(args[4], installed["profile_id"]);
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_hmesh"))
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let frames = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}
"#;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(frames.as_bytes())
            .await
            .unwrap();
        let out = tokio::time::timeout(Duration::from_secs(20), child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert!(out.status.success(), "{id}");
        let frames = String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str::<Value>(s).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(frames[0]["result"]["serverInfo"]["name"], "harnessmesh");
        assert!(
            frames[1]["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == "mesh_live_session")
        );
        let profiles: Vec<Value> = client.get("/local/native/profiles").await.unwrap();
        assert!(
            profiles
                .iter()
                .any(|p| p["profile_id"] == installed["profile_id"]
                    && p["harness"] == id
                    && !p["registered_at"].is_null())
        );
    }
}
