//! `hmesh report` as agents' hooks run it, and `mesh_report` as an MCP client
//! calls it: real CLI processes against a real daemon. No model is called.
use hmesh_core::progress::*;
use hmesh_core::*;
use hmesh_security::Instance;
use serde_json::{Value, json};
use std::{
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{io::AsyncWriteExt, process::Command};

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

/// `hmesh <args>` with `input` on stdin, in `cwd`.
async fn hmesh(dir: &Path, cwd: &Path, args: &[&str], input: &str, env: &[(&str, &str)]) -> Run {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hmesh"));
    command
        .arg("--data-dir")
        .arg(dir)
        .args(args)
        .current_dir(cwd)
        .env_remove(SESSION_ENV)
        .env_remove("CLAUDE_PROJECT_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (name, value) in env {
        command.env(name, value);
    }
    let mut child = command.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).await.unwrap();
    drop(stdin);
    let output = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

async fn board(instance: &Instance) -> ProgressBoard {
    hmesh_daemon::local_client(instance)
        .unwrap()
        .get("/local/progress")
        .await
        .unwrap()
}

fn thread<'a>(board: &'a ProgressBoard, client: &str) -> Vec<&'a ProgressThread> {
    board
        .threads
        .iter()
        .filter(|t| t.client.as_deref() == Some(client))
        .collect()
}

#[tokio::test]
async fn hooks_report_each_turn_and_never_get_in_the_agents_way() {
    let root = tempfile::tempdir().unwrap();
    let mut config = NodeConfig::default();
    config.node.listen_port = 0;
    let instance = Instance::init(&root.path().join("node"), config).unwrap();
    let dir = instance.dir.clone();
    let shop = root.path().join("shop");
    std::fs::create_dir(&shop).unwrap();
    let shop_text = std::fs::canonicalize(&shop)
        .unwrap()
        .to_string_lossy()
        .into_owned();

    // Before the daemon runs, a hook says why on stderr and the agent goes on.
    let started = Instant::now();
    let quiet = hmesh(
        &dir,
        &shop,
        &["report", "--from", "claude-code"],
        &json!({"hook_event_name":"Stop","cwd":shop_text}).to_string(),
        &[],
    )
    .await;
    assert_eq!(quiet.code, 0, "{}", quiet.stderr);
    assert!(quiet.stdout.is_empty());
    assert!(quiet.stderr.contains("not running"), "{}", quiet.stderr);
    assert!(started.elapsed() < Duration::from_secs(10));

    let _daemon = Command::new(env!("CARGO_BIN_EXE_hmesh"))
        .arg("--data-dir")
        .arg(&dir)
        .args(["daemon", "start"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Ok(owner) = hmesh_daemon::local_client(&instance)
                && owner.get::<Value>("/local/status").await.is_ok()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();

    // A hook with its default settings records the state without storing text.
    let private = hmesh(
        &dir,
        &shop,
        &["report", "--from", "claude-code"],
        &json!({"hook_event_name":"UserPromptSubmit","cwd":shop_text,
            "prompt":"fixture-private-native-prompt","source":"user"})
        .to_string(),
        &[],
    )
    .await;
    assert_eq!((private.code, private.stdout.as_str()), (0, ""));
    let seen = board(&instance).await;
    let claude = thread(&seen, "claude-code");
    assert_eq!(claude[0].state, ProgressState::Working);
    assert_eq!(claude[0].summary, "正在处理");
    let saved = hmesh_store::Store::open(&dir.join("state.sqlite3"))
        .unwrap()
        .progress_thread(&claude[0].thread_id)
        .unwrap()
        .unwrap();
    assert!(
        !serde_json::to_string(&saved)
            .unwrap()
            .contains("fixture-private-native-prompt")
    );

    // Claude Code: a turn starts, then ends. Nothing reaches stdout, which
    // Claude Code would add to the conversation.
    let start = hmesh(
        &dir,
        &shop,
        &["report", "--from", "claude-code", "--include-content"],
        &json!({"hook_event_name":"UserPromptSubmit","session_id":"c1","cwd":shop_text,"prompt":"Fix the checkout total\nit is off by one","source":"user"}).to_string(),
        &[],
    )
    .await;
    assert_eq!(
        (start.code, start.stdout.as_str()),
        (0, ""),
        "{}",
        start.stderr
    );
    let seen = board(&instance).await;
    let claude = thread(&seen, "claude-code");
    assert_eq!(claude.len(), 1);
    assert_eq!(claude[0].state, ProgressState::Working);
    assert_eq!(claude[0].source, ProgressSource::Report);
    assert_eq!(claude[0].agent, "Claude Code");
    assert_eq!(claude[0].project.as_deref(), Some("shop"));
    assert_eq!(claude[0].title, "Fix the checkout total");
    assert_eq!(claude[0].summary, "正在处理：Fix the checkout total");

    let done = hmesh(
        &dir,
        &shop,
        &["report", "--from", "claude-code", "--include-content"],
        &json!({"hook_event_name":"Stop","session_id":"c1","cwd":shop_text,"stop_hook_active":false,
            "last_assistant_message":"## Fixed\n\nThe total now **includes** tax.\n\n```js\nx\n```"}).to_string(),
        &[],
    )
    .await;
    assert_eq!(
        (done.code, done.stdout.as_str()),
        (0, ""),
        "{}",
        done.stderr
    );
    let seen = board(&instance).await;
    let claude = thread(&seen, "claude-code");
    assert_eq!(claude.len(), 1, "one folder, one line");
    assert_eq!(claude[0].state, ProgressState::Done);
    assert_eq!(claude[0].summary, "Fixed The total now includes tax.");
    assert_eq!(claude[0].title, "Fix the checkout total");
    // It was at work before: kept with the thread, left off the board.
    let kept = hmesh_store::Store::open(&dir.join("state.sqlite3"))
        .unwrap()
        .progress_thread(&claude[0].thread_id)
        .unwrap()
        .unwrap();
    assert_eq!(kept.history.last().unwrap().state, ProgressState::Working);

    // The agent changed into a subfolder: Claude Code still names the
    // folder it was started in, and the work stays on its line.
    let deeper = shop.join("src");
    std::fs::create_dir(&deeper).unwrap();
    let moved = hmesh(
        &dir,
        &deeper,
        &["report", "--from", "claude-code"],
        &json!({"hook_event_name":"UserPromptSubmit","cwd":deeper,"prompt":"Fix the checkout total","source":"user"}).to_string(),
        &[("CLAUDE_PROJECT_DIR", &shop_text)],
    )
    .await;
    assert_eq!(moved.code, 0, "{}", moved.stderr);
    assert_eq!(thread(&board(&instance).await, "claude-code").len(), 1);

    let failed = hmesh(
        &dir,
        &shop,
        &["report", "--from", "claude-code", "--include-content"],
        &json!({"hook_event_name":"StopFailure","cwd":shop_text,"error":"rate_limit","error_details":"429"}).to_string(),
        &[],
    )
    .await;
    assert_eq!(failed.code, 0);
    let seen = board(&instance).await;
    assert_eq!(
        thread(&seen, "claude-code")[0].state,
        ProgressState::Blocked
    );
    assert_eq!(thread(&seen, "claude-code")[0].summary, "rate_limit: 429");

    // Codex hands its notify program the event as the last argument.
    let api = root.path().join("api");
    std::fs::create_dir(&api).unwrap();
    let codex = hmesh(
        &dir,
        &api,
        &[
            "report",
            "--from",
            "codex",
            "--include-content",
            &json!({"type":"agent-turn-complete","thread-id":"t","turn-id":"1","cwd":api,
                "input-messages":["rename the handler"],"last-assistant-message":"Renamed it."})
            .to_string(),
        ],
        "",
        &[],
    )
    .await;
    assert_eq!(
        (codex.code, codex.stdout.as_str()),
        (0, ""),
        "{}",
        codex.stderr
    );
    let seen = board(&instance).await;
    let codex = thread(&seen, "codex");
    assert_eq!(codex.len(), 1);
    assert_eq!(
        (
            codex[0].state,
            codex[0].summary.as_str(),
            codex[0].title.as_str()
        ),
        (ProgressState::Done, "Renamed it.", "rename the handler")
    );
    assert_eq!(codex[0].project.as_deref(), Some("api"));

    // A broken hook line, or nonsense on stdin, still exits 0.
    for (args, input) in [
        (vec!["report", "--from", "claude-code"], "not json"),
        (vec!["report", "--from", "nobody"], "{}"),
        (vec!["report", "--from", "codex", "--state", "done"], ""),
        (vec!["report", "--from", "codex"], ""),
    ] {
        let run = hmesh(&dir, &shop, &args, input, &[]).await;
        assert_eq!(run.code, 0, "{args:?}: {}", run.stderr);
        assert!(run.stdout.is_empty(), "{args:?}");
        assert!(
            run.stderr.starts_with("hmesh report:"),
            "{args:?}: {}",
            run.stderr
        );
    }

    // Inside a session HarnessMesh runs, the daemon already follows it:
    // hooks there add nothing.
    let before = board(&instance).await.threads.len();
    let inside = hmesh(
        &dir,
        &shop,
        &["report", "--from", "claude-code"],
        &json!({"hook_event_name":"Stop","cwd":root.path().join("elsewhere")}).to_string(),
        &[(SESSION_ENV, &uuid::Uuid::new_v4().to_string())],
    )
    .await;
    assert_eq!((inside.code, inside.stderr.as_str()), (0, ""));
    assert_eq!(board(&instance).await.threads.len(), before);

    // By hand: an unknown session is refused, a plain report is taken.
    let unknown = hmesh(
        &dir,
        &shop,
        &["report", "--state", "done", "--summary", "x"],
        "",
        &[(SESSION_ENV, &uuid::Uuid::new_v4().to_string())],
    )
    .await;
    assert_ne!(unknown.code, 0);
    let manual = hmesh(
        &dir,
        &shop,
        &[
            "--json",
            "report",
            "--state",
            "waiting",
            "--summary",
            "Which tax rate applies in the EU?",
            "--client",
            "My Script",
            "--link",
            "PR=https://example.com/pr/7",
        ],
        "",
        &[],
    )
    .await;
    assert_eq!(manual.code, 0, "{}", manual.stderr);
    let printed: Value = serde_json::from_str(manual.stdout.trim()).unwrap();
    assert_eq!(printed["state"], "waiting");
    let seen = board(&instance).await;
    assert_eq!(seen.threads.len(), before + 1);
    let mine = thread(&seen, "my-script");
    assert_eq!(mine[0].links[0].url, "https://example.com/pr/7");
    for bad in [
        vec!["report", "--state", "closed", "--summary", "x"],
        vec!["report", "--state", "done", "--link", "file:///etc/passwd"],
        vec!["report", "--state", "done", "--thread", "has space"],
    ] {
        assert_ne!(hmesh(&dir, &shop, &bad, "", &[]).await.code, 0, "{bad:?}");
    }

    // An MCP client in the same folder lands on the line its hooks keep.
    let frames = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"claude-code","version":"2"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"mesh_report","arguments":{"state":"blocked","summary":"Needs the staging database password","links":[{"label":"CI","url":"https://ci.example.com/1"},{"label":"x","url":"javascript:alert(1)"}]}}}),
    ]
    .map(|f| f.to_string())
    .join("\n")
        + "\n";
    let mcp = hmesh(&dir, &shop, &["mcp"], &frames, &[]).await;
    assert_eq!(mcp.code, 0, "{}", mcp.stderr);
    let reply: Value = serde_json::from_str(mcp.stdout.lines().nth(1).unwrap()).unwrap();
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let seen = board(&instance).await;
    let claude = thread(&seen, "claude-code");
    assert_eq!(claude.len(), 1, "hooks and MCP keep one line per folder");
    assert_eq!(claude[0].state, ProgressState::Blocked);
    assert_eq!(claude[0].summary, "Needs the staging database password");
    assert_eq!(
        claude[0].agent, "Claude Code",
        "a report without a name keeps it"
    );
    assert_eq!(
        claude[0].links,
        vec![ProgressLink {
            label: "CI".into(),
            url: "https://ci.example.com/1".into()
        }]
    );
}
