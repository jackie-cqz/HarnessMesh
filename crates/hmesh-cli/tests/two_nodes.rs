//! Real OS processes and TLS. No model/API credentials and no mocked transport.
use hmesh_core::*;
use hmesh_security::Instance;
use hmesh_transport::Client;
use serde_json::{Value, json};
use std::{
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn watch_drains_all_byte_bounded_event_pages_after_task_completion() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("watch node");
    cli(&dir, &["init", "--name", "watch-node", "--port", "0"]);
    let instance = Instance::load(&dir).unwrap();
    let store = hmesh_store::Store::open(&dir.join("state.sqlite3")).unwrap();
    // Seed an explicitly synthetic finished task; this tests CLI replay, not a model.
    let envelope = Envelope::new(
        instance.card.node_id,
        "task.submit",
        TaskSubmit::new(uuid::Uuid::new_v4(), "fixture", "synthetic pagination"),
    );
    let task = store
        .admit(instance.card.node_id, &envelope, false, 20)
        .unwrap();
    store.claim_next().unwrap().unwrap();
    for index in 0..24 {
        store
            .append_event(
                task.task_id,
                "run",
                json!({"index":index,"text":"\u{0000}".repeat(10000)}),
            )
            .unwrap();
    }
    store
        .transition(
            task.task_id,
            TaskStatus::Failed,
            Some(MeshError::new(
                ErrorCode::AgentUnavailable,
                "synthetic pagination fixture",
            )),
        )
        .unwrap();
    let _daemon = daemon(&dir);
    ready(&dir).await;
    let output = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::process::Command::new(env!("CARGO_BIN_EXE_hmesh"))
            .arg("--json")
            .arg("--data-dir")
            .arg(&dir)
            .args(["task", "watch", &task.task_id.to_string()])
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        output.status.code(),
        Some(5),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let records: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let indices: Vec<_> = records
        .iter()
        .filter_map(|event| event.pointer("/payload/index").and_then(Value::as_u64))
        .collect();
    assert_eq!(indices, (0..24).collect::<Vec<_>>());
    assert_eq!(records.last().unwrap()["status"], "FAILED");
    let last_seq = records
        .iter()
        .filter_map(|row| row["seq"].as_i64())
        .max()
        .unwrap();
    drop(_daemon);
    std::fs::remove_file(dir.join("daemon.json")).unwrap();
    let _restarted = daemon(&dir);
    ready(&dir).await;
    let restored = cli(&dir, &["task", "show", &task.task_id.to_string()]);
    assert_eq!(restored["status"], "FAILED");
    let tail = cli(
        &dir,
        &[
            "task",
            "events",
            &task.task_id.to_string(),
            "--after",
            &last_seq.to_string(),
        ],
    );
    assert!(tail.as_array().unwrap().is_empty());
}

fn cli(dir: &Path, args: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_hmesh"))
        .arg("--data-dir")
        .arg(dir)
        .arg("--json")
        .args(args)
        .output()
        .expect("CLI process");
    assert!(
        output.status.success(),
        "CLI failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("JSON output")
}
fn daemon(dir: &Path) -> Daemon {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hmesh"));
    command
        .arg("--data-dir")
        .arg(dir)
        .args(["daemon", "start"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    Daemon(command.spawn().expect("daemon process"))
}
async fn ready(dir: &Path) -> NodeCard {
    let card = dir.join("daemon.json");
    // Startup fingerprints the debug binary and opens the database before it
    // publishes the listener. Both are slower on cold hosted Windows runners.
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Ok(bytes) = std::fs::read(&card)
                && let Ok(card) = serde_json::from_slice::<NodeCard>(&bytes)
            {
                return card;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("daemon did not publish {}", card.display()))
}

async fn rejected_start(dir: &Path) {
    let mut process = daemon(dir);
    for _ in 0..100 {
        if let Some(status) = process.0.try_wait().expect("observe rejected daemon") {
            assert!(!status.success(), "conflicting daemon must fail explicitly");
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("conflicting daemon did not fail within its startup deadline");
}

#[tokio::test]
async fn native_mcp_only_source_previews_an_explicit_local_project() {
    use hmesh_core::{
        native_delegation::{DelegationScope, NativeProfile},
        projects::{Project, ProjectSource},
    };
    use hmesh_store::Store;
    use uuid::Uuid;

    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("source-node");
    cli(&dir, &["init", "--name", "source-node", "--port", "0"]);
    let instance = Instance::load(&dir).unwrap();
    let store = Store::open(&dir.join("state.sqlite3")).unwrap();
    let profile = NativeProfile {
        receiver_agent_id: None,
        profile_id: Uuid::new_v4(),
        harness: HarnessKind::Pi,
        label: "Pi".into(),
        registered_at: None,
        last_connected_at: None,
        mcp_verified_at: None,
        discoverable: false,
        scope: DelegationScope::Local,
        local_generation: 1,
        cross_generation: 1,
        detached: false,
        detached_at: None,
        detach_cleanup: None,
        configuration_key: None,
        installation: None,
    };
    store
        .add_native_profile(&profile, "test-only credential digest")
        .unwrap();
    store.note_native_connection(profile.profile_id).unwrap();

    let make_repo = |name: &str, marker: &str| -> String {
        let path = root.path().join(name);
        std::fs::create_dir(&path).unwrap();
        let git = |args: &[&str]| -> String {
            let output = Command::new("git")
                .arg("-C")
                .arg(&path)
                .args([
                    "-c",
                    "user.name=Mesh fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.hooksPath=.git/hmesh-disabled-hooks",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().into()
        };
        git(&["init", "-b", "main"]);
        std::fs::write(path.join("example.txt"), format!("base {marker}\n")).unwrap();
        git(&["add", "example.txt"]);
        git(&["commit", "-m", "base"]);
        let head = git(&["rev-parse", "HEAD"]);
        std::fs::write(path.join("example.txt"), format!("change {marker}\n")).unwrap();
        store
            .add_project(&Project {
                project_id: name.into(),
                name: name.into(),
                path: path.canonicalize().unwrap(),
                source: ProjectSource::Added,
                pinned: false,
                hidden: false,
                shared: false,
                position: 0,
                created_at: now(),
                agent_ids: vec![],
            })
            .unwrap();
        head
    };
    make_repo("default", "unselected marker");
    let expected = make_repo("selected", "selected marker");
    let _daemon = daemon(&dir);
    ready(&dir).await;
    let reply = cli(
        &dir,
        &[
            "workspace",
            "input",
            &Uuid::new_v4().to_string(),
            "--agent",
            &profile.profile_id.to_string(),
            "--peer",
            &instance.card.node_id.to_string(),
            "--target-agent",
            &Uuid::new_v4().to_string(),
            "--project",
            "executor-demo",
            "--source-project",
            "selected",
            "--path",
            "example.txt",
        ],
    );
    assert_eq!(reply["source_project_id"], "selected");
    assert_eq!(reply["input_patch"]["base_commit"], expected);
    let diff = reply["diff"].as_str().unwrap();
    assert!(diff.contains("+change selected marker") && !diff.contains("unselected marker"));
}

#[tokio::test]
async fn restored_executor_does_not_replay_requests_with_lost_acknowledgements() {
    use axum::{Json, extract::Request, http::StatusCode, middleware, response::IntoResponse};
    use hmesh_core::sessions::{SessionTurnRequest, SessionTurnTarget};
    use hmesh_daemon::{AppState, RemoteTask, router};
    use hmesh_store::{OutboundRequestKind, Store};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::{net::TcpListener, sync::watch};
    use uuid::Uuid;

    async fn node(path: &Path) -> (Arc<Instance>, TcpListener) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config = NodeConfig::default();
        config.node.listen_port = listener.local_addr().unwrap().port();
        let instance = Instance::init(path, config).unwrap();
        (Arc::new(instance), listener)
    }
    fn approve_restore(dir: &Path, origin: Uuid) {
        let review = cli(dir, &["backup", "review"]);
        cli(
            dir,
            &[
                "backup",
                "resume",
                "--review-id",
                review["restore_review"]["review_id"].as_str().unwrap(),
                "--policy",
                dir.join("policy.toml").to_str().unwrap(),
                "--keep-peer",
                &origin.to_string(),
            ],
        );
    }
    let root = tempfile::tempdir().unwrap();
    let (a, a_listener) = node(&root.path().join("origin")).await;
    let (b, b_listener) = node(&root.path().join("executor")).await;
    let executor_addr = b_listener.local_addr().unwrap();
    let a_store = Store::open(&a.dir.join("state.sqlite3")).unwrap();
    let b_store = Store::open(&b.dir.join("state.sqlite3")).unwrap();
    a_store.trust_peer(&b.card).unwrap();
    b_store.trust_peer(&a.card).unwrap();
    let policy = Policy {
        peers: PeerAccessPolicy {
            default: PeerAccess::Confirm,
            ..Default::default()
        },
        ..Default::default()
    };
    std::fs::write(
        b.dir.join(&b.config.security.policy_file),
        toml::to_string(&policy).unwrap(),
    )
    .unwrap();
    let project = root.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let agent_id = Uuid::new_v4();
    let config = serde_json::from_value(json!({
        "agent":{"name":"receipt-fixture","harness":"pi","project_id":"demo","mode":"managed"},
        "project":{"root":project,"allowed_tools":["read"],"require_remote_task_approval":true},
        "adapter":{"executable":std::env::current_exe().unwrap(),"provider":"fixture","model":"fixture"}
    })).unwrap();
    let card = serde_json::from_value(json!({
        "agent_id":agent_id,"node_id":b.card.node_id,"name":"receipt-fixture","harness":"pi","project_ids":["demo"],"availability":"idle","capabilities":[],
        "probe":{"installed":true,"version":"fixture","version_supported":true,"protocol_probe":"fixture","authentication":"fixture","managed_run":"passed","streaming":"fixture","cancel":"not_checked","session_resume":"unsupported","unavailable_reason":null}
    })).unwrap();
    b_store.register_agent(&card, &config).unwrap();
    let grant = AgentAccess {
        peer_id: a.card.node_id,
        agent_id,
        project_id: "demo".into(),
        mode: AgentAccessMode::Use,
    };
    b_store.set_agent_access(&grant).unwrap();
    let original_ledger = b_store.execution_ledger().unwrap();
    let backup = root.path().join("backup");
    cli(
        &b.dir,
        &["backup", "create", "--out", backup.to_str().unwrap()],
    );

    let serve = |instance: Arc<Instance>,
                 store: Store,
                 listener,
                 drop_ack: bool,
                 stale_ledger: Option<Uuid>| {
        let (stop, receiver) = watch::channel(false);
        let received = Arc::new(AtomicUsize::new(0));
        let observed = received.clone();
        let app = router(AppState::load(instance.clone(), store.clone(), stop.clone()).unwrap())
            .layer(middleware::from_fn(move |request: Request, next: middleware::Next| {
                let received = received.clone();
                async move {
                    let admit = request.method() == "POST" &&
                        matches!(request.uri().path(), "/hmesh/v1/tasks" | "/hmesh/v1/session-requests");
                    let advertise = request.uri().path() == "/hmesh/v1/capabilities";
                    if admit {
                        received.fetch_add(1, Ordering::Relaxed);
                    }
                    let response = next.run(request).await;
                    if let Some(ledger) = stale_ledger.filter(|_| advertise && response.status().is_success()) {
                        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
                        let mut capabilities: Value = serde_json::from_slice(&bytes).unwrap();
                        capabilities["execution_ledger"] = json!(ledger);
                        return Json(capabilities).into_response();
                    }
                    if admit && response.status().is_success() && drop_ack {
                        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({
                            "error":MeshError::new(ErrorCode::PeerUnreachable, "fixture lost the acknowledgement")
                        }))).into_response();
                    }
                    response
                }
            }));
        let server = tokio::spawn(hmesh_transport::serve(
            listener,
            app,
            Arc::new(move || instance.server_config(&store.peers()?)),
            receiver,
        ));
        (stop, server, observed)
    };
    let (a_stop, a_server, _) = serve(a.clone(), a_store.clone(), a_listener, false, None);
    let (b_stop, b_server, _) = serve(b.clone(), b_store.clone(), b_listener, true, None);
    let origin = Client::new(&a, &a.card.endpoint, &a.card.fingerprint, false, true).unwrap();
    let mut task = RemoteTask {
        request_id: Uuid::new_v4(),
        peer_id: b.card.node_id,
        task: TaskSubmit::new(agent_id, "demo", "lost task receipt"),
    };
    let mut turn = SessionTurnRequest {
        request_id: Uuid::new_v4(),
        node_id: b.card.node_id,
        target: SessionTurnTarget::Open {
            agent_id,
            project_id: None,
        },
        message: "lost turn receipt".into(),
        expected_ledger: None,
        origin_authorization: None,
    };
    let task_id = task.task.task_id;
    let turn_id = turn.request_id;
    assert_eq!(
        origin
            .post::<_, TaskRecord>("/local/tasks/submit", &task)
            .await
            .unwrap_err()
            .code,
        ErrorCode::PeerUnreachable
    );
    let observation: Value = origin.post("/local/session-requests", &turn).await.unwrap();
    assert_eq!(observation["observation"], "executor_unreachable");
    assert_eq!(
        b_store.task(task_id).unwrap().status,
        TaskStatus::PendingApproval
    );
    assert!(
        b_store
            .session_turn_receipt(a.card.node_id, turn_id)
            .unwrap()
            .is_some()
    );
    assert!(a_store.cached_outbound_task(task_id).unwrap().is_none());
    assert!(
        a_store
            .outbound_session_request(turn_id)
            .unwrap()
            .unwrap()
            .1
            .is_none()
    );
    for (kind, id) in [
        (OutboundRequestKind::Task, task.request_id),
        (OutboundRequestKind::Session, turn_id),
    ] {
        assert!(
            a_store
                .outbound_ledger_matches(kind, id, b.card.node_id, Some(original_ledger))
                .unwrap()
        );
        assert!(
            !a_store
                .outbound_ledger_matches(kind, id, b.card.node_id, None)
                .unwrap()
        );
    }

    b_stop.send(true).unwrap();
    b_server.await.unwrap().unwrap();
    drop(b_store);
    std::fs::rename(&b.dir, root.path().join("pre-restore")).unwrap();
    cli(
        &b.dir,
        &["backup", "restore", "--from", backup.to_str().unwrap()],
    );
    let task_path = format!("/local/requests/{}", task.request_id);
    let turn_path = format!("/local/session-requests/{turn_id}");
    {
        let restored = Arc::new(Instance::load(&b.dir).unwrap());
        let b_store = Store::open(&b.dir.join("state.sqlite3")).unwrap();
        let listener = TcpListener::bind(executor_addr).await.unwrap();
        let (b_stop, b_server, sent) = serve(restored, b_store, listener, false, None);
        for path in [&task_path, &turn_path] {
            let status: Value = origin.get(path).await.unwrap();
            assert_eq!(status["observation"], "result_unconfirmed");
        }
        assert_eq!(sent.load(Ordering::Relaxed), 0);
        b_stop.send(true).unwrap();
        b_server.await.unwrap().unwrap();
    }
    approve_restore(&b.dir, a.card.node_id);
    let restored = Arc::new(Instance::load(&b.dir).unwrap());
    assert_eq!(restored.card.node_id, b.card.node_id);
    assert_eq!(restored.card.fingerprint, b.card.fingerprint);
    let b_store = Store::open(&b.dir.join("state.sqlite3")).unwrap();
    assert_ne!(b_store.execution_ledger().unwrap(), original_ledger);
    b_store.set_agent_access(&grant).unwrap();
    let listener = TcpListener::bind(executor_addr).await.unwrap();
    let (b_stop, b_server, sent) = serve(
        restored.clone(),
        b_store.clone(),
        listener,
        false,
        Some(original_ledger),
    );
    let executor = Client::new(&a, &b.card.endpoint, &b.card.fingerprint, false, false).unwrap();
    let advertised: Value = executor.get("/hmesh/v1/capabilities").await.unwrap();
    assert_eq!(advertised["execution_ledger"], json!(original_ledger));
    let (_, mut stale_task) = a_store.outbound_request(task.request_id).unwrap();
    stale_task.expected_ledger = Some(original_ledger);
    let mut stale_turn = turn.clone();
    stale_turn.expected_ledger = Some(original_ledger);
    assert_eq!(
        executor
            .post::<_, Value>("/hmesh/v1/tasks", &stale_task)
            .await
            .unwrap_err()
            .code,
        ErrorCode::TaskConflict
    );
    assert_eq!(
        executor
            .post::<_, Value>("/hmesh/v1/session-requests", &stale_turn)
            .await
            .unwrap_err()
            .code,
        ErrorCode::TaskConflict
    );
    for path in [&task_path, &turn_path] {
        let status: Value = origin.get(path).await.unwrap();
        assert_eq!(status["observation"], "result_unconfirmed");
    }
    let explicit_writes = sent.load(Ordering::Relaxed);
    assert_eq!(
        origin
            .post::<_, TaskRecord>(&format!("{task_path}/recover"), &json!({}))
            .await
            .unwrap_err()
            .code,
        ErrorCode::TaskConflict
    );
    let status: Value = origin.post("/local/session-requests", &turn).await.unwrap();
    assert_eq!(status["observation"], "result_unconfirmed");
    assert_eq!(
        origin
            .post::<_, TaskRecord>("/local/tasks/submit", &task)
            .await
            .unwrap_err()
            .code,
        ErrorCode::TaskConflict
    );
    assert_eq!(
        sent.load(Ordering::Relaxed),
        explicit_writes,
        "abandoned requests bypassed the coherent observation"
    );
    assert_eq!(
        b_store.task(task_id).unwrap_err().code,
        ErrorCode::TaskUnknown
    );
    assert!(
        b_store
            .session_turn_receipt(a.card.node_id, turn_id)
            .unwrap()
            .is_none()
    );

    b_stop.send(true).unwrap();
    b_server.await.unwrap().unwrap();
    let listener = TcpListener::bind(executor_addr).await.unwrap();
    let (b_stop, b_server, sent) = serve(restored, b_store.clone(), listener, false, None);

    task.request_id = Uuid::new_v4();
    task.task.task_id = Uuid::new_v4();
    turn.request_id = Uuid::new_v4();
    let mut envelope = Envelope::new(a.card.node_id, "task.submit", task.task.clone());
    envelope.request_id = task.request_id;
    a_store
        .remember_outbound(b.card.node_id, &envelope)
        .unwrap();
    a_store.remember_session_request(&turn).unwrap();
    let restored_ledger = b_store.execution_ledger().unwrap();
    for (kind, id) in [
        (OutboundRequestKind::Task, task.request_id),
        (OutboundRequestKind::Session, turn.request_id),
    ] {
        assert!(
            a_store
                .reserve_first_dispatch(kind, id, b.card.node_id, Some(restored_ledger))
                .unwrap()
        );
    }
    let task_path = format!("/local/requests/{}", task.request_id);
    let task_observation: Value = origin.get(&task_path).await.unwrap();
    assert_eq!(task_observation["observation"], "not_found_at_executor");
    let session_observation: Value = origin
        .get(&format!("/local/session-requests/{}", turn.request_id))
        .await
        .unwrap();
    assert_eq!(session_observation["observation"], "not_received");
    let admitted: TaskRecord = origin
        .post(&format!("{task_path}/recover"), &json!({}))
        .await
        .unwrap();
    assert_eq!(admitted.status, TaskStatus::PendingApproval);
    let status: Value = origin.post("/local/session-requests", &turn).await.unwrap();
    assert_eq!(status["observation"], "confirmed");
    let same: Value = origin.post("/local/session-requests", &turn).await.unwrap();
    assert_eq!(same["turn_id"], status["turn_id"]);
    let same: TaskRecord = origin.post("/local/tasks/submit", &task).await.unwrap();
    assert_eq!(same.task_id, admitted.task_id);
    assert_eq!(sent.load(Ordering::Relaxed), 2);
    b_stop.send(true).unwrap();
    b_server.await.unwrap().unwrap();
    drop(b_store);

    // A different ledger can still provide a surviving receipt from its backup.
    let with_receipts = root.path().join("with-receipts");
    cli(
        &b.dir,
        &["backup", "create", "--out", with_receipts.to_str().unwrap()],
    );
    std::fs::rename(&b.dir, root.path().join("before-receipt-restore")).unwrap();
    cli(
        &b.dir,
        &[
            "backup",
            "restore",
            "--from",
            with_receipts.to_str().unwrap(),
        ],
    );
    approve_restore(&b.dir, a.card.node_id);
    let restored = Arc::new(Instance::load(&b.dir).unwrap());
    let b_store = Store::open(&b.dir.join("state.sqlite3")).unwrap();
    assert_ne!(b_store.execution_ledger().unwrap(), restored_ledger);
    b_store.set_agent_access(&grant).unwrap();
    let listener = TcpListener::bind(executor_addr).await.unwrap();
    let (b_stop, b_server, sent) = serve(restored, b_store, listener, false, None);
    let same: Value = origin.get(&task_path).await.unwrap();
    assert_eq!(same["task_id"], json!(admitted.task_id));
    assert_eq!(same["observation"], "confirmed");
    let same: Value = origin
        .get(&format!("/local/session-requests/{}", turn.request_id))
        .await
        .unwrap();
    assert_eq!(same["observation"], "confirmed");
    assert_eq!(same["turn_id"], status["turn_id"]);
    assert_eq!(sent.load(Ordering::Relaxed), 0);
    b_stop.send(true).unwrap();
    a_stop.send(true).unwrap();
    b_server.await.unwrap().unwrap();
    a_server.await.unwrap().unwrap();
}

#[tokio::test]
async fn restored_node_requires_review_and_leaves_saved_work_inactive() {
    use hmesh_core::{
        development::{PlannedTask, TaskTemplate, WorkflowRun, WorkflowSpec, WorkflowStage},
        projects::{Project, ProjectSource},
        sessions::{
            SessionRecord, SessionStatus, SessionTurnRequest, SessionTurnStatus, SessionTurnTarget,
        },
    };
    use hmesh_store::Store;
    use uuid::Uuid;

    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("executor");
    cli(&dir, &["init", "--name", "restore-test", "--port", "0"]);
    let b = Instance::load(&dir).unwrap();
    let a_dir = root.path().join("retained");
    cli(&a_dir, &["init", "--name", "retained", "--port", "0"]);
    let a = Instance::load(&a_dir).unwrap();
    let _origin = daemon(&a_dir);
    let a_card = ready(&a_dir).await;
    let c = Instance::init(&root.path().join("revoked"), NodeConfig::default()).unwrap();
    let store = Store::open(&dir.join("state.sqlite3")).unwrap();
    for peer in [&a_card, &c.card] {
        store.trust_peer(peer).unwrap();
    }
    let sender = a.card.node_id;
    let target = b.card.node_id;
    let agent = Uuid::new_v4();
    let config: AgentConfig = serde_json::from_value(json!({
        "agent":{"name":"fixture","harness":"acp","project_id":"fixture"},
        "project":{"root":std::fs::canonicalize(root.path()).unwrap(),"allowed_tools":["read"]},
        "adapter":{"executable":root.path().join("deliberately-missing-fixture")}
    }))
    .unwrap();
    let card: AgentCard = serde_json::from_value(json!({
        "agent_id":agent,"node_id":target,"name":"fixture","harness":"acp","project_ids":["fixture"],"availability":"idle","capabilities":[],
        "probe":{"installed":true,"version":"fixture","version_supported":true,"protocol_probe":"fixture","authentication":"fixture","managed_run":"passed","streaming":"fixture","cancel":"fixture","session_resume":"fixture","unavailable_reason":null}
    })).unwrap();
    store.register_agent(&card, &config).unwrap();
    let agent_grant = AgentAccess {
        peer_id: sender,
        agent_id: agent,
        project_id: "fixture".into(),
        mode: AgentAccessMode::Use,
    };
    store.set_agent_access(&agent_grant).unwrap();
    let queue_request = Envelope::new(
        sender,
        "task.submit",
        TaskSubmit::new(agent, "fixture", "saved queue"),
    );
    let queued = store.admit(target, &queue_request, false, 20).unwrap();
    let pending = Uuid::new_v4();
    let conversation = Uuid::new_v4();
    let turn = Uuid::new_v4();
    let session: SessionRecord = serde_json::from_value(json!({
        "node_id":target,"agent_id":agent,"agent_name":"fixture","project_id":"fixture",
        "session_id":conversation,"status":"idle","title":"Saved conversation","turns":1,
        "origin":{"node_id":target,"root_node_id":target,"kind":"human","chain":[]},
        "approver":"local","created_at":now(),"updated_at":now(),
        "cwd":std::fs::canonicalize(root.path()).unwrap()
    }))
    .unwrap();
    store.create_session(&session).unwrap();
    store
        .append_session_event(
            conversation,
            "assistant_message",
            &json!({"text":"private snapshot marker"}),
        )
        .unwrap();
    let mut pending_session = session.clone();
    pending_session.session_id = pending;
    pending_session.origin.node_id = sender;
    pending_session.origin.root_node_id = sender;
    pending_session.cwd = None;
    pending_session.status = SessionStatus::PendingApproval;
    pending_session.pending_message = Some("saved approval".into());
    pending_session.active_turn_id = Some(Uuid::new_v4());
    store
        .admit_session_turn(&pending_session, true, sender, turn, "fixture digest", &[])
        .unwrap();
    store
        .add_project(&Project {
            project_id: "fixture".into(),
            name: "fixture".into(),
            path: std::fs::canonicalize(root.path()).unwrap(),
            source: ProjectSource::Agent,
            pinned: false,
            hidden: false,
            shared: true,
            position: 0,
            created_at: now(),
            agent_ids: vec![],
        })
        .unwrap();
    let spec: WorkflowSpec = WorkflowSpec {
        id: Uuid::new_v4(),
        name: "Saved workflow".into(),
        max_total_timeout_seconds: 900,
        stages: vec![WorkflowStage {
            name: "first".into(),
            goal: "saved work".into(),
            repair: None,
            max_repairs: 0,
            template: TaskTemplate {
                id: Uuid::new_v4(),
                revision: 1,
                name: "Fixture".into(),
                peer_id: target,
                agent_id: agent,
                project_id: "fixture".into(),
                goal: "fixture".into(),
                limits: RunLimits::default(),
                expected_tools: None,
                verification: None,
            },
        }],
    };
    let planned = PlannedTask {
        request_id: Uuid::new_v4(),
        peer_id: target,
        task: spec.stages[0]
            .template
            .task(Uuid::new_v4(), "saved work")
            .unwrap(),
    };
    let workflow = spec.id;
    let planned_id = planned.request_id;
    store
        .managed_create(
            "workflow",
            workflow,
            &WorkflowRun {
                spec,
                state: "running".into(),
                stage: 0,
                repair_index: 0,
                plans: vec![vec![planned]],
                reports: vec![],
                last_error: None,
                updated_at: now(),
                revision: 0,
            },
        )
        .unwrap();
    let policy: Policy = serde_json::from_value(json!({"session_shares":[{
        "peer":sender,"session":conversation,"access":{"list":true,"read_history":true}
    }]}))
    .unwrap();
    std::fs::write(dir.join("policy.toml"), toml::to_string(&policy).unwrap()).unwrap();
    let reviewed_policy = root.path().join("reviewed.toml");
    std::fs::write(
        &reviewed_policy,
        toml::to_string(&Policy::default()).unwrap(),
    )
    .unwrap();
    let backup = root.path().join("backup");
    cli(
        &dir,
        &["backup", "create", "--out", backup.to_str().unwrap()],
    );
    let session_path = format!("/hmesh/v1/session-directory/{conversation}/events");
    let peer_client = |peer: &Instance, card: &NodeCard| {
        Client::new(peer, &card.endpoint, &card.fingerprint, false, false).unwrap()
    };

    let mut before = daemon(&dir);
    let card = ready(&dir).await;
    // Ordinary startup still claims saved work. The fixture has no Agent to run.
    for _ in 0..100 {
        if store.task(queued.task_id).unwrap().status.is_terminal() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(store.attempt_count(queued.task_id).unwrap(), 1);
    let latest_task = store.task(queued.task_id).unwrap();
    assert_eq!(latest_task.status, TaskStatus::Failed);
    let a_store = Store::open(&a_dir.join("state.sqlite3")).unwrap();
    a_store.trust_peer(&card).unwrap();
    a_store.remember_outbound(target, &queue_request).unwrap();
    a_store
        .remember_session_request(&SessionTurnRequest {
            request_id: turn,
            node_id: target,
            target: SessionTurnTarget::Open {
                agent_id: agent,
                project_id: None,
            },
            message: "saved approval".into(),
            expected_ledger: None,
            origin_authorization: None,
        })
        .unwrap();
    let old_owner = hmesh_daemon::local_client(&b).unwrap();
    let _: SessionRecord = old_owner
        .post(&format!("/local/sessions/{pending}/reject"), &json!({}))
        .await
        .unwrap();
    let origin = hmesh_daemon::local_client(&a).unwrap();
    let task_receipt = format!("/local/requests/{}", queue_request.request_id);
    let turn_receipt = format!("/local/session-requests/{turn}");
    let latest_task_receipt: Value = origin.get(&task_receipt).await.unwrap();
    let latest_turn_receipt: Value = origin.get(&turn_receipt).await.unwrap();
    assert_eq!(latest_task_receipt["status"], "FAILED");
    assert_eq!(latest_turn_receipt["status"], "rejected");
    assert!(
        peer_client(&a, &card)
            .get::<Value>(&session_path)
            .await
            .is_ok()
    );
    assert!(
        peer_client(&c, &card)
            .get::<Value>("/hmesh/v1/node")
            .await
            .is_ok()
    );
    cli(&dir, &["pair", "revoke", &c.card.node_id.to_string()]);
    cli(
        &dir,
        &["policy", "--file", reviewed_policy.to_str().unwrap()],
    );
    assert!(
        peer_client(&a, &card)
            .get::<Value>(&session_path)
            .await
            .is_err()
    );
    cli(&dir, &["daemon", "stop"]);
    assert!(before.0.wait().unwrap().success());
    drop(store);
    std::fs::rename(&dir, root.path().join("original")).unwrap();
    cli(
        &dir,
        &["backup", "restore", "--from", backup.to_str().unwrap()],
    );
    let review = cli(&dir, &["backup", "review"]);
    let review = &review["restore_review"];
    assert_eq!(review["tasks_to_reconcile"], 1);
    assert_eq!(review["sessions_to_reconcile"], 1);
    assert_eq!(review["workflows_to_reconcile"], 1);
    assert_eq!(review["previously_shared_projects"], json!(["fixture"]));
    let store = Store::open(&dir.join("state.sqlite3")).unwrap();
    let mut reviewing = daemon(&dir);
    let card = ready(&dir).await;
    assert_eq!(
        cli(&dir, &["daemon", "status"])["network"],
        "restore_review"
    );
    assert!(
        peer_client(&a, &card)
            .get::<Value>(&session_path)
            .await
            .is_err()
    );
    let submit = Envelope::new(
        c.card.node_id,
        "task.submit",
        TaskSubmit::new(agent, "fixture", "blocked task"),
    );
    assert!(
        peer_client(&c, &card)
            .post::<_, Value>("/hmesh/v1/tasks", &submit)
            .await
            .is_err()
    );
    let retained = a.card.node_id.to_string();
    let resume = [
        "backup",
        "resume",
        "--review-id",
        review["review_id"].as_str().unwrap(),
        "--policy",
        reviewed_policy.to_str().unwrap(),
        "--keep-peer",
        &retained,
    ];
    assert!(cli_fails(&dir, &resume).contains("stop the local restore review Daemon"));
    cli(&dir, &["daemon", "stop"]);
    assert!(reviewing.0.wait().unwrap().success());
    cli(&dir, &resume);

    let _after = daemon(&dir);
    let card = ready(&dir).await;
    assert_eq!(card.fingerprint, b.card.fingerprint);
    assert!(
        peer_client(&a, &card)
            .get::<Vec<Value>>("/hmesh/v1/agents")
            .await
            .unwrap()
            .is_empty()
    );
    store.set_agent_access(&agent_grant).unwrap();
    a_store.trust_peer(&card).unwrap();
    let task_observation: Value = origin.get(&task_receipt).await.unwrap();
    assert_eq!(task_observation["observation"], "result_unconfirmed");
    assert_eq!(task_observation["status"], "FAILED");
    assert_eq!(
        task_observation["attempt_id"],
        json!(latest_task.last_attempt_id)
    );
    assert_eq!(
        task_observation["last_observed_at"],
        latest_task_receipt["last_observed_at"]
    );
    assert_eq!(
        task_observation["executor_observation"]["status"],
        "UNKNOWN"
    );
    let turn_observation: Value = origin.get(&turn_receipt).await.unwrap();
    assert_eq!(turn_observation["observation"], "result_unconfirmed");
    assert_eq!(turn_observation["last_confirmed"]["status"], "rejected");
    assert_eq!(
        turn_observation["executor_observation"]["status"],
        "interrupted"
    );
    assert!(
        peer_client(&a, &card)
            .get::<Value>("/hmesh/v1/node")
            .await
            .is_ok()
    );
    assert!(
        peer_client(&a, &card)
            .get::<Value>(&session_path)
            .await
            .is_err()
    );
    assert!(
        peer_client(&c, &card)
            .post::<_, Value>("/hmesh/v1/tasks", &submit)
            .await
            .is_err()
    );
    assert_eq!(
        store.task(queued.task_id).unwrap().status,
        TaskStatus::Unknown
    );
    assert_eq!(store.attempt_count(queued.task_id).unwrap(), 0);
    assert!(store.outbound_request(planned_id).is_err());
    let workflow: WorkflowRun = store.managed_get("workflow", workflow).unwrap();
    assert_eq!(workflow.state, "result_unconfirmed");
    assert!(store.session(pending).unwrap().pending_message.is_none());
    assert_eq!(
        store
            .session_turn_receipt(sender, turn)
            .unwrap()
            .unwrap()
            .1
            .status,
        SessionTurnStatus::Interrupted
    );
    assert!(store.projects().unwrap().iter().all(|p| !p.shared));
}

#[tokio::test]
async fn two_daemon_processes_pair_bidirectionally_and_revoke_without_owner_leakage() {
    let root = tempfile::tempdir().expect("tempdir");
    let a_dir = root.path().join("node a");
    let b_dir = root.path().join("node b");
    cli(&a_dir, &["init", "--name", "node-a", "--port", "0"]);
    cli(&b_dir, &["init", "--name", "node-b", "--port", "0"]);
    let _a_daemon = daemon(&a_dir);
    let _b_daemon = daemon(&b_dir);
    let a_card = ready(&a_dir).await;
    let b_card = ready(&b_dir).await;
    rejected_start(&a_dir).await;
    let collision = root.path().join("port collision");
    let port = a_card.endpoint.rsplit(':').next().expect("loopback port");
    cli(&collision, &["init", "--name", "collision", "--port", port]);
    rejected_start(&collision).await;
    let mut a = Instance::load(&a_dir).expect("a");
    let b = Instance::load(&b_dir).expect("b");
    a.card = a_card.clone();
    assert_ne!(a_card.node_id, b_card.node_id);
    assert_ne!(a_card.fingerprint, b_card.fingerprint);
    let anonymous =
        Client::new(&a, &b_card.endpoint, &b_card.fingerprint, true, false).expect("anonymous");
    let error = anonymous
        .get::<Value>("/hmesh/v1/agents")
        .await
        .expect_err("unpaired request");
    assert_eq!(error.code, ErrorCode::Unauthenticated);
    let wrong = Client::new(&a, &b_card.endpoint, &"0".repeat(64), true, false).expect("wrong pin");
    assert!(wrong.get::<Value>("/hmesh/v1/hello").await.is_err());

    let request = cli(
        &a_dir,
        &[
            "pair",
            "request",
            "--peer",
            &b_card.endpoint,
            "--expect-fingerprint",
            &b_card.fingerprint,
        ],
    );
    let request_id = request["request_id"].as_str().expect("request id");
    cli(
        &b_dir,
        &[
            "pair",
            "approve",
            request_id,
            "--expect-fingerprint",
            &a_card.fingerprint,
        ],
    );
    cli(
        &a_dir,
        &[
            "pair",
            "approve",
            request_id,
            "--expect-fingerprint",
            &b_card.fingerprint,
        ],
    );
    let a_to_b = Client::new(&a, &b_card.endpoint, &b_card.fingerprint, false, false)
        .expect("paired client");
    let b_to_a = Client::new(&b, &a_card.endpoint, &a_card.fingerprint, false, false)
        .expect("paired client");
    assert_eq!(
        a_to_b
            .get::<NodeCard>("/hmesh/v1/node")
            .await
            .expect("a to b")
            .node_id,
        b_card.node_id
    );
    assert_eq!(
        b_to_a
            .get::<NodeCard>("/hmesh/v1/node")
            .await
            .expect("b to a")
            .node_id,
        a_card.node_id
    );
    assert_eq!(
        a_to_b
            .get::<Value>("/local/peers")
            .await
            .expect_err("owner-only")
            .code,
        ErrorCode::PermissionDenied
    );

    // Signed challenges are single use, independently of owner approval.
    let challenge: PairChallenge = anonymous
        .get("/hmesh/v1/pair/challenge")
        .await
        .expect("challenge");
    let proof = a.pair_submission(challenge).expect("proof");
    anonymous
        .post::<_, PairRecord>("/hmesh/v1/pair/requests", &proof)
        .await
        .expect("first request");
    assert_eq!(
        anonymous
            .post::<_, Value>("/hmesh/v1/pair/requests", &proof)
            .await
            .expect_err("replay")
            .code,
        ErrorCode::Unauthenticated
    );

    cli(&b_dir, &["pair", "revoke", &a_card.node_id.to_string()]);
    assert!(a_to_b.get::<NodeCard>("/hmesh/v1/node").await.is_err());
    let status = cli(&b_dir, &["daemon", "status"]);
    assert_eq!(status["tailscale"], json!("not_required"));
}

/// The status of one of `dir`'s pair requests, once it is `status` (or the
/// wait runs out).
async fn pair_status(dir: &Path, request_id: &str, status: &str) -> String {
    let mut seen = String::new();
    for _ in 0..40 {
        let pairs = cli(dir, &["pair", "list"]);
        seen = pairs
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["request_id"] == request_id)
            .map(|p| p["status"].as_str().unwrap().to_string())
            .unwrap_or_default();
        if seen == status {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    seen
}

#[tokio::test]
async fn one_approval_on_the_other_computer_pairs_both_ways() {
    let root = tempfile::tempdir().expect("tempdir");
    let dirs: Vec<_> = ["asks", "approves", "declined", "restarts"]
        .iter()
        .map(|name| root.path().join(name))
        .collect();
    for (dir, name) in dirs.iter().zip(["node-a", "node-b", "node-c", "node-d"]) {
        cli(dir, &["init", "--name", name, "--port", "0"]);
    }
    let (a_dir, b_dir, c_dir, d_dir) = (&dirs[0], &dirs[1], &dirs[2], &dirs[3]);
    let _a = daemon(a_dir);
    let _b = daemon(b_dir);
    let _c = daemon(c_dir);
    let mut d = daemon(d_dir);
    let a_card = ready(a_dir).await;
    let b_card = ready(b_dir).await;
    let c_card = ready(c_dir).await;
    ready(d_dir).await;
    let b_code = cli(b_dir, &["pair", "show"])["pair_code"]
        .as_str()
        .expect("pairing code")
        .to_string();
    assert_eq!(
        b_code,
        format!(
            "hmesh://{}/{}",
            b_card.endpoint.trim_start_matches("https://"),
            b_card.fingerprint
        )
    );

    // A pastes B's code. Until B's owner approves, neither side trusts the
    // other, and B reports the request as pending to whoever holds its ID.
    let request = cli(a_dir, &["pair", "request", "--code", &b_code]);
    let id = request["request_id"]
        .as_str()
        .expect("request id")
        .to_string();
    let mut a = Instance::load(a_dir).expect("a");
    a.card = a_card.clone();
    let b = Instance::load(b_dir).expect("b");
    let anonymous =
        Client::new(&a, &b_card.endpoint, &b_card.fingerprint, true, false).expect("anonymous");
    let pending: Value = anonymous
        .get(&format!("/hmesh/v1/pair/requests/{id}"))
        .await
        .expect("status");
    assert_eq!(pending["status"], "pending");
    assert_eq!(
        anonymous
            .get::<Value>(&format!("/hmesh/v1/pair/requests/{}", uuid::Uuid::new_v4()))
            .await
            .expect_err("unknown request")
            .code,
        ErrorCode::InvalidInput
    );
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(pair_status(a_dir, &id, "pending").await, "pending");
    let b_to_a =
        Client::new(&b, &a_card.endpoint, &a_card.fingerprint, false, false).expect("b to a");
    assert!(b_to_a.get::<NodeCard>("/hmesh/v1/node").await.is_err());

    // B approves once; A finishes on its own and both directions work.
    cli(
        b_dir,
        &[
            "pair",
            "approve",
            &id,
            "--expect-fingerprint",
            &a_card.fingerprint,
        ],
    );
    assert_eq!(pair_status(a_dir, &id, "approved").await, "approved");
    let a_to_b =
        Client::new(&a, &b_card.endpoint, &b_card.fingerprint, false, false).expect("a to b");
    assert_eq!(
        a_to_b
            .get::<NodeCard>("/hmesh/v1/node")
            .await
            .expect("a to b")
            .node_id,
        b_card.node_id
    );
    assert_eq!(
        b_to_a
            .get::<NodeCard>("/hmesh/v1/node")
            .await
            .expect("b to a")
            .node_id,
        a_card.node_id
    );
    // Approving by hand afterwards, as before this change, still works.
    let again = cli(
        a_dir,
        &[
            "pair",
            "approve",
            &id,
            "--expect-fingerprint",
            &b_card.fingerprint,
        ],
    );
    assert_eq!(again["status"], "trusted");
    // Revoking B ends A's open requests to it: B approving one of them
    // afterwards does not quietly make A trust B again.
    let late = cli(a_dir, &["pair", "request", "--code", &b_code]);
    let late = late["request_id"].as_str().unwrap().to_string();
    cli(a_dir, &["pair", "revoke", &b_card.node_id.to_string()]);
    assert_eq!(pair_status(a_dir, &late, "cancelled").await, "cancelled");
    cli(
        b_dir,
        &[
            "pair",
            "approve",
            &late,
            "--expect-fingerprint",
            &a_card.fingerprint,
        ],
    );
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(pair_status(a_dir, &late, "cancelled").await, "cancelled");
    assert!(b_to_a.get::<NodeCard>("/hmesh/v1/node").await.is_err());

    // B declines C: C learns it and trusts nothing.
    let declined = cli(c_dir, &["pair", "request", "--code", &b_code]);
    let declined = declined["request_id"].as_str().unwrap().to_string();
    cli(b_dir, &["pair", "decline", &declined]);
    assert_eq!(pair_status(c_dir, &declined, "declined").await, "declined");
    let b_to_c =
        Client::new(&b, &c_card.endpoint, &c_card.fingerprint, false, false).expect("b to c");
    assert!(b_to_c.get::<NodeCard>("/hmesh/v1/node").await.is_err());

    // C cancels its own request: even if B approves it afterwards, C does
    // not start trusting B.
    let cancelled = cli(c_dir, &["pair", "request", "--code", &b_code]);
    let cancelled = cancelled["request_id"].as_str().unwrap().to_string();
    cli(c_dir, &["pair", "decline", &cancelled]);
    cli(
        b_dir,
        &[
            "pair",
            "approve",
            &cancelled,
            "--expect-fingerprint",
            &c_card.fingerprint,
        ],
    );
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(
        pair_status(c_dir, &cancelled, "cancelled").await,
        "cancelled"
    );
    assert!(b_to_c.get::<NodeCard>("/hmesh/v1/node").await.is_err());

    // D asks, stops before B approves, and finishes after it starts again.
    let waiting = cli(d_dir, &["pair", "request", "--code", &b_code]);
    let waiting = waiting["request_id"].as_str().unwrap().to_string();
    let d_fingerprint = Instance::load(d_dir).unwrap().card.fingerprint;
    let _ = d.0.kill();
    let _ = d.0.wait();
    let _ = std::fs::remove_file(d_dir.join("daemon.json"));
    cli(
        b_dir,
        &[
            "pair",
            "approve",
            &waiting,
            "--expect-fingerprint",
            &d_fingerprint,
        ],
    );
    d = daemon(d_dir);
    ready(d_dir).await;
    assert_eq!(pair_status(d_dir, &waiting, "approved").await, "approved");
    drop(d);
}

/// The stderr of a CLI call that must fail.
fn cli_fails(dir: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_hmesh"))
        .arg("--data-dir")
        .arg(dir)
        .arg("--json")
        .args(args)
        .output()
        .expect("CLI process");
    assert!(!output.status.success(), "CLI unexpectedly succeeded");
    String::from_utf8_lossy(&output.stderr).into_owned()
}
fn code_of(dir: &Path) -> String {
    cli(dir, &["pair", "show"])["pair_code"]
        .as_str()
        .expect("pairing code")
        .to_string()
}

#[tokio::test]
async fn a_computer_that_only_connects_out_pairs_and_calls_but_lets_nothing_in() {
    let root = tempfile::tempdir().expect("tempdir");
    let a_dir = root.path().join("calls out");
    let b_dir = root.path().join("shares");
    // The "only MCP" install: Tailscale network, nothing listening on it.
    // An explicit Tailnet address keeps Tailscale itself out of the test.
    cli(
        &a_dir,
        &[
            "init",
            "--name",
            "calls-out",
            "--port",
            "0",
            "--network",
            "tailscale",
            "--outbound-only",
            "--tailnet-address",
            "100.64.0.7",
        ],
    );
    cli(&b_dir, &["init", "--name", "shares", "--port", "0"]);
    let _a = daemon(&a_dir);
    let _b = daemon(&b_dir);
    let a_card = ready(&a_dir).await;
    let b_card = ready(&b_dir).await;
    assert!(hmesh_security::endpoint_is_loopback(&a_card.endpoint));
    assert_eq!(cli(&a_dir, &["daemon", "status"])["outbound_only"], true);
    assert_eq!(cli(&b_dir, &["daemon", "status"])["outbound_only"], false);

    // Nobody pairs into it...
    let refused = cli_fails(&b_dir, &["pair", "request", "--code", &code_of(&a_dir)]);
    assert!(refused.contains("PERMISSION_DENIED"), "{refused}");

    // ...but it pairs out, and the other side's one approval is enough.
    let request = cli(&a_dir, &["pair", "request", "--code", &code_of(&b_dir)]);
    let id = request["request_id"].as_str().unwrap().to_string();
    cli(
        &b_dir,
        &[
            "pair",
            "approve",
            &id,
            "--expect-fingerprint",
            &a_card.fingerprint,
        ],
    );
    assert_eq!(pair_status(&a_dir, &id, "approved").await, "approved");
    let mut a = Instance::load(&a_dir).expect("a");
    a.card = a_card.clone();
    let b = Instance::load(&b_dir).expect("b");
    let a_to_b =
        Client::new(&a, &b_card.endpoint, &b_card.fingerprint, false, false).expect("a to b");
    assert_eq!(
        a_to_b
            .get::<NodeCard>("/hmesh/v1/node")
            .await
            .expect("a reaches b")
            .node_id,
        b_card.node_id
    );
    let listed = cli(&a_dir, &["agents", "list", "--all"]);
    assert!(
        listed.to_string().contains(&b_card.node_id.to_string()),
        "{listed}"
    );

    // Not even the computer it paired with gets in.
    let b_to_a =
        Client::new(&b, &a_card.endpoint, &a_card.fingerprint, false, false).expect("b to a");
    assert_eq!(
        b_to_a
            .get::<NodeCard>("/hmesh/v1/node")
            .await
            .unwrap_err()
            .code,
        ErrorCode::PermissionDenied
    );
    let anonymous =
        Client::new(&b, &a_card.endpoint, &a_card.fingerprint, true, false).expect("anonymous");
    assert_eq!(
        anonymous
            .get::<Value>("/hmesh/v1/hello")
            .await
            .unwrap_err()
            .code,
        ErrorCode::PermissionDenied
    );
    // Its owner still drives it.
    assert_eq!(cli(&a_dir, &["peers", "list"]).as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_computer_that_moved_tells_the_computers_it_paired_with() {
    let root = tempfile::tempdir().expect("tempdir");
    let a_dir = root.path().join("stays");
    let b_dir = root.path().join("moves");
    cli(&a_dir, &["init", "--name", "stays", "--port", "0"]);
    cli(&b_dir, &["init", "--name", "moves", "--port", "0"]);
    let _a = daemon(&a_dir);
    let mut b = daemon(&b_dir);
    let a_card = ready(&a_dir).await;
    let old = ready(&b_dir).await;
    let request = cli(&a_dir, &["pair", "request", "--code", &code_of(&b_dir)]);
    let id = request["request_id"].as_str().unwrap().to_string();
    cli(
        &b_dir,
        &[
            "pair",
            "approve",
            &id,
            "--expect-fingerprint",
            &a_card.fingerprint,
        ],
    );
    assert_eq!(pair_status(&a_dir, &id, "approved").await, "approved");

    // B comes back on another port (port 0 picks a new one).
    let _ = b.0.kill();
    let _ = b.0.wait();
    let _ = std::fs::remove_file(b_dir.join("daemon.json"));
    b = daemon(&b_dir);
    let moved = ready(&b_dir).await;
    assert_ne!(moved.endpoint, old.endpoint);
    let mut known = String::new();
    for _ in 0..40 {
        known = cli(&a_dir, &["peers", "list"])[0]["card"]["endpoint"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        if known == moved.endpoint {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert_eq!(known, moved.endpoint, "A still has B's old address");
    let mut a = Instance::load(&a_dir).expect("a");
    a.card = a_card;
    let a_to_b = Client::new(&a, &known, &moved.fingerprint, false, false).expect("a to b");
    assert_eq!(
        a_to_b
            .get::<NodeCard>("/hmesh/v1/node")
            .await
            .expect("a reaches b")
            .node_id,
        moved.node_id
    );
    drop(b);
}

/// A direct network (a LAN, ZeroTier, WireGuard...): the pairing handshake
/// answers only while the owner has pairing open, and paired computers then
/// talk as on any other network.
#[tokio::test]
async fn a_direct_computer_answers_pairing_only_while_its_owner_has_it_open() {
    let root = tempfile::tempdir().expect("tempdir");
    let a_dir = root.path().join("laptop");
    let b_dir = root.path().join("studio");
    // Loopback stands in for a LAN address; the rules are the same. A fixed
    // port, so the studio is found again after it restarts.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("free port")
        .local_addr()
        .expect("port")
        .port()
        .to_string();
    cli(
        &b_dir,
        &[
            "init",
            "--name",
            "studio",
            "--port",
            &port,
            "--network",
            "direct",
            "--listen-address",
            "127.0.0.1",
        ],
    );
    cli(
        &a_dir,
        &[
            "init",
            "--name",
            "laptop",
            "--port",
            "0",
            "--network",
            "direct",
            "--outbound-only",
        ],
    );
    let _a = daemon(&a_dir);
    let b = daemon(&b_dir);
    let a_card = ready(&a_dir).await;
    let b_card = ready(&b_dir).await;
    let status = cli(&b_dir, &["daemon", "status"]);
    assert_eq!(status["network"], "direct");
    assert_eq!(status["pairing_window"]["required"], true);
    assert!(status["pairing_window"]["closes_at"].is_null(), "{status}");
    assert!(
        status["allowed_sources"]
            .as_array()
            .is_some_and(|s| !s.is_empty())
    );

    // Closed: neither a pair request nor an anonymous hello is answered.
    let code = hmesh_security::pair_code(&b_card);
    let refused = cli_fails(&a_dir, &["pair", "request", "--code", &code]);
    assert!(refused.contains("pairing is closed"), "{refused}");
    let a = Instance::load(&a_dir).expect("a");
    let anonymous =
        Client::new(&a, &b_card.endpoint, &b_card.fingerprint, true, false).expect("anonymous");
    assert_eq!(
        anonymous
            .get::<Value>("/hmesh/v1/hello")
            .await
            .unwrap_err()
            .code,
        ErrorCode::PermissionDenied
    );
    // Nor the other two steps, asked for directly.
    assert_eq!(
        anonymous
            .get::<Value>("/hmesh/v1/pair/challenge")
            .await
            .unwrap_err()
            .code,
        ErrorCode::PermissionDenied
    );
    let mut asker = Instance::load(&a_dir).expect("a");
    asker.card = a_card.clone();
    let submission = asker
        .pair_submission(PairChallenge {
            nonce: uuid::Uuid::new_v4(),
            node_id: b_card.node_id,
            expires_at: 0,
        })
        .expect("submission");
    assert_eq!(
        anonymous
            .post::<_, Value>("/hmesh/v1/pair/requests", &submission)
            .await
            .unwrap_err()
            .code,
        ErrorCode::PermissionDenied
    );

    // Its owner opens it (the panel's 配对新电脑 does the same).
    let shown = cli(&b_dir, &["pair", "show"]);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64;
    assert!(
        shown["pairing_window"]["closes_at"]
            .as_i64()
            .is_some_and(|t| t > now),
        "{shown}"
    );
    let request = cli(&a_dir, &["pair", "request", "--code", &code]);
    let id = request["request_id"].as_str().unwrap().to_string();
    cli(
        &b_dir,
        &[
            "pair",
            "approve",
            &id,
            "--expect-fingerprint",
            &a_card.fingerprint,
        ],
    );
    assert_eq!(pair_status(&a_dir, &id, "approved").await, "approved");
    let mut a = Instance::load(&a_dir).expect("a");
    a.card = a_card;
    let a_to_b =
        Client::new(&a, &b_card.endpoint, &b_card.fingerprint, false, false).expect("a to b");
    assert_eq!(
        a_to_b
            .get::<NodeCard>("/hmesh/v1/node")
            .await
            .expect("a reaches b")
            .node_id,
        b_card.node_id
    );

    // Restarted, the studio's pairing window is closed: the laptop still
    // sees it online and reads its agents, by its certificate.
    drop(b);
    let _ = std::fs::remove_file(b_dir.join("daemon.json"));
    let _b = daemon(&b_dir);
    ready(&b_dir).await;
    assert!(cli(&b_dir, &["daemon", "status"])["pairing_window"]["closes_at"].is_null());
    let peers = cli(&a_dir, &["peers", "list"]);
    assert_eq!(peers[0]["node_connectivity"], "online", "{peers}");
    assert_eq!(peers[0]["registry_readable"], true, "{peers}");
}

/// A direct node set up for an address this computer no longer has (a new
/// DHCP lease) says so instead of failing to bind.
#[test]
fn a_direct_computer_whose_address_is_gone_says_how_to_fix_it() {
    let root = tempfile::tempdir().expect("tempdir");
    let dir = root.path().join("moved");
    // 192.0.2.0/24 is reserved for documentation; no computer has it.
    cli(
        &dir,
        &[
            "init",
            "--name",
            "moved",
            "--port",
            "0",
            "--network",
            "direct",
            "--listen-address",
            "192.0.2.10",
            "--allow-from",
            "192.0.2.0/24",
        ],
    );
    let output = Command::new(env!("CARGO_BIN_EXE_hmesh"))
        .arg("--data-dir")
        .arg(&dir)
        .args(["daemon", "start"])
        .output()
        .expect("daemon process");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("no longer has the address 192.0.2.10"),
        "{stderr}"
    );
    assert!(stderr.contains("hmesh setup"), "{stderr}");
}

/// Two direct computers on one machine: the studio takes connections (on
/// loopback, standing in for a LAN address, at a fixed port) and the laptop
/// only connects out.
async fn direct_pair(root: &Path) -> (std::path::PathBuf, std::path::PathBuf, String) {
    let a_dir = root.join("laptop");
    let b_dir = root.join("studio");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("free port")
        .local_addr()
        .expect("port")
        .port()
        .to_string();
    cli(
        &b_dir,
        &[
            "init",
            "--name",
            "studio",
            "--port",
            &port,
            "--network",
            "direct",
            "--listen-address",
            "127.0.0.1",
        ],
    );
    cli(
        &a_dir,
        &[
            "init",
            "--name",
            "laptop",
            "--port",
            "0",
            "--network",
            "direct",
            "--outbound-only",
        ],
    );
    (a_dir, b_dir, format!("127.0.0.1:{port}"))
}
fn trusted(dir: &Path) -> Vec<String> {
    cli(dir, &["peers", "list"])
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["status"] == "trusted")
        .map(|p| p["card"]["display_name"].as_str().unwrap().to_owned())
        .collect()
}

/// Pairing with the 6-digit passcode the other computer shows: a wrong one
/// trusts nobody, the right one pairs both ways with no approval, and it
/// works once.
#[tokio::test]
async fn a_computer_pairs_with_the_passcode_the_other_shows_and_nobody_approves() {
    let root = tempfile::tempdir().expect("tempdir");
    let (a_dir, b_dir, address) = direct_pair(root.path()).await;
    let _a = daemon(&a_dir);
    let _b = daemon(&b_dir);
    let a_card = ready(&a_dir).await;
    let b_card = ready(&b_dir).await;

    // Pairing closed: there is no passcode to try, even asked directly.
    let refused = cli_fails(&a_dir, &["pair", "join", &address, "--passcode", "123456"]);
    assert!(refused.contains("pairing is closed"), "{refused}");
    let mut asker = Instance::load(&a_dir).expect("a");
    asker.card = a_card.clone();
    let submission = asker
        .pair_submission(PairChallenge {
            nonce: uuid::Uuid::new_v4(),
            node_id: b_card.node_id,
            expires_at: 0,
        })
        .expect("submission");
    let (_, message) = hmesh_security::passcode::Asker::start(
        "123456",
        &a_card.fingerprint,
        &b_card.fingerprint,
        submission.request_id,
    )
    .expect("asker");
    let anonymous =
        Client::new(&asker, &b_card.endpoint, &b_card.fingerprint, true, false).expect("anonymous");
    assert_eq!(
        anonymous
            .post::<_, Value>(
                "/hmesh/v1/pair/passcode",
                &hmesh_daemon::passcode::PasscodeStart {
                    submission,
                    message
                },
            )
            .await
            .unwrap_err()
            .code,
        ErrorCode::PermissionDenied
    );

    let shown = cli(&b_dir, &["pair", "show"]);
    let passcode = shown["pairing_window"]["passcode"]
        .as_str()
        .unwrap_or_else(|| panic!("no passcode: {shown}"))
        .to_owned();
    assert!(passcode.len() == 6 && passcode.bytes().all(|b| b.is_ascii_digit()));
    assert_eq!(shown["pairing_window"]["tries_left"], 3);
    let wrong = if passcode == "000000" {
        "000001"
    } else {
        "000000"
    };

    // A wrong passcode: refused, and the studio trusts nobody.
    let refused = cli_fails(&a_dir, &["pair", "join", &address, "--passcode", wrong]);
    assert!(refused.contains("passcode did not match"), "{refused}");
    assert!(trusted(&b_dir).is_empty());
    assert!(trusted(&a_dir).is_empty());
    let status = cli(&b_dir, &["daemon", "status"]);
    assert_eq!(status["pairing_window"]["tries_left"], 2, "{status}");

    // The right one: both trust each other, nobody approved anything.
    // Doctor output (shared to get help) never carries the passcode.
    let doctor = cli(&b_dir, &["doctor"]);
    assert_eq!(
        doctor["daemon"]["status"]["pairing_window"]["passcode"], "hidden",
        "{doctor}"
    );
    assert!(!doctor.to_string().contains(&passcode));
    // Typed when asked, not on the command line (out of the shell history).
    let output = {
        use std::io::Write;
        let mut child = Command::new(env!("CARGO_BIN_EXE_hmesh"))
            .arg("--data-dir")
            .arg(&a_dir)
            .args(["--json", "pair", "join", &address])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("CLI process");
        writeln!(child.stdin.take().expect("stdin"), "{passcode}").expect("type passcode");
        child.wait_with_output().expect("CLI output")
    };
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let joined: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(joined["status"], "approved", "{joined}");
    assert_eq!(trusted(&a_dir), ["studio"]);
    assert_eq!(trusted(&b_dir), ["laptop"]);
    let mut a = Instance::load(&a_dir).expect("a");
    a.card = a_card;
    let a_to_b =
        Client::new(&a, &b_card.endpoint, &b_card.fingerprint, false, false).expect("a to b");
    assert_eq!(
        a_to_b
            .get::<NodeCard>("/hmesh/v1/node")
            .await
            .expect("a reaches b")
            .node_id,
        b_card.node_id
    );

    // Used up: no passcode now, and the same one does not pair again.
    let status = cli(&b_dir, &["daemon", "status"]);
    assert!(status["pairing_window"]["passcode"].is_null(), "{status}");
    assert_eq!(status["pairing_window"]["passcode_used"], true, "{status}");
    let again = cli_fails(&a_dir, &["pair", "join", &address, "--passcode", &passcode]);
    assert!(again.contains("no passcode open"), "{again}");
}

/// Three wrong passcodes end the passcode, not pairing: the pairing code
/// still works, so guessing cannot shut the owner out.
#[tokio::test]
async fn three_wrong_passcodes_end_the_passcode_and_pairing_codes_still_work() {
    let root = tempfile::tempdir().expect("tempdir");
    let (a_dir, b_dir, address) = direct_pair(root.path()).await;
    let _a = daemon(&a_dir);
    let _b = daemon(&b_dir);
    ready(&a_dir).await;
    ready(&b_dir).await;
    let passcode = cli(&b_dir, &["pair", "show"])["pairing_window"]["passcode"]
        .as_str()
        .expect("passcode")
        .to_owned();
    let wrong = if passcode == "000000" {
        "000001"
    } else {
        "000000"
    };
    for _ in 0..3 {
        let refused = cli_fails(&a_dir, &["pair", "join", &address, "--passcode", wrong]);
        assert!(refused.contains("passcode did not match"), "{refused}");
    }
    let status = cli(&b_dir, &["daemon", "status"]);
    let window = &status["pairing_window"];
    assert!(window["closes_at"].is_i64(), "{status}");
    assert!(
        window["passcode"].is_null() && window["passcode_used"] == false,
        "{status}"
    );
    // Even the right passcode is too late now.
    let refused = cli_fails(&a_dir, &["pair", "join", &address, "--passcode", &passcode]);
    assert!(refused.contains("no passcode open"), "{refused}");
    assert!(trusted(&b_dir).is_empty());
    // The pairing code still sends a request.
    let code = cli(&b_dir, &["pair", "show"])["pair_code"]
        .as_str()
        .unwrap()
        .to_owned();
    let request = cli(&a_dir, &["pair", "request", "--code", &code]);
    assert_eq!(request["status"], "pending", "{request}");
}

/// A try is spent when a handshake starts: an asker that never sends its
/// confirmation still gets three guesses at most.
#[tokio::test]
async fn handshakes_never_confirmed_still_use_up_the_tries() {
    let root = tempfile::tempdir().expect("tempdir");
    let (a_dir, b_dir, _) = direct_pair(root.path()).await;
    let _a = daemon(&a_dir);
    let _b = daemon(&b_dir);
    let a_card = ready(&a_dir).await;
    let b_card = ready(&b_dir).await;
    cli(&b_dir, &["pair", "show"]);
    let mut asker = Instance::load(&a_dir).expect("a");
    asker.card = a_card.clone();
    let anonymous =
        Client::new(&asker, &b_card.endpoint, &b_card.fingerprint, true, false).expect("anonymous");
    let mut answers = vec![];
    for guess in ["111111", "222222", "333333", "444444"] {
        let challenge: PairChallenge = anonymous
            .get("/hmesh/v1/pair/challenge")
            .await
            .expect("challenge");
        let submission = asker.pair_submission(challenge).expect("submission");
        let (_, message) = hmesh_security::passcode::Asker::start(
            guess,
            &a_card.fingerprint,
            &b_card.fingerprint,
            submission.request_id,
        )
        .expect("asker");
        answers.push(
            anonymous
                .post::<_, Value>(
                    "/hmesh/v1/pair/passcode",
                    &hmesh_daemon::passcode::PasscodeStart {
                        submission,
                        message,
                    },
                )
                .await
                .map(|_| ())
                .map_err(|e| e.code),
        );
    }
    assert_eq!(
        answers,
        [Ok(()), Ok(()), Ok(()), Err(ErrorCode::PermissionDenied)]
    );
    assert_eq!(
        cli(&b_dir, &["daemon", "status"])["pairing_window"]["tries_left"],
        0
    );
}

/// A computer with pairing open is heard nearby, and no longer once its
/// passcode is used. Multicast on loopback works on macOS; other systems
/// may not route it there.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_computer_with_pairing_open_is_heard_nearby_until_its_passcode_is_used() {
    let root = tempfile::tempdir().expect("tempdir");
    // A name of its own: other tests open pairing on computers called
    // `studio` meanwhile, and mDNS would hear those too.
    let (b_dir, address) = direct_named(root.path(), "beacon", "scout");
    let a_dir = root.path().join("scout");
    let _a = daemon(&a_dir);
    let _b = daemon(&b_dir);
    ready(&a_dir).await;
    ready(&b_dir).await;
    let heard = |dir: &Path| -> Vec<String> {
        cli(dir, &["pair", "nearby"])["computers"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["name"] == "beacon")
            .map(|c| c["endpoint"].as_str().unwrap().to_owned())
            .collect()
    };
    // Closed: not announced.
    assert!(heard(&a_dir).is_empty());
    let passcode = cli(&b_dir, &["pair", "show"])["pairing_window"]["passcode"]
        .as_str()
        .expect("passcode")
        .to_owned();
    let mut found = vec![];
    for _ in 0..5 {
        found = heard(&a_dir);
        if !found.is_empty() {
            break;
        }
    }
    assert_eq!(found, [format!("https://{address}")]);
    cli(&a_dir, &["pair", "join", &address, "--passcode", &passcode]);
    let mut gone = false;
    for _ in 0..5 {
        if heard(&a_dir).is_empty() {
            gone = true;
            break;
        }
    }
    assert!(gone, "still announced after its passcode was used");
}

/// Edit `dir`'s node.toml as its owner would, while its daemon is stopped.
fn edit_node(dir: &Path, change: impl FnOnce(&mut toml::Table)) {
    let path = dir.join("node.toml");
    let mut config: toml::Table =
        toml::from_str(&std::fs::read_to_string(&path).expect("node.toml")).expect("TOML");
    change(
        config
            .get_mut("node")
            .and_then(toml::Value::as_table_mut)
            .expect("[node]"),
    );
    std::fs::write(&path, toml::to_string_pretty(&config).expect("TOML")).expect("write");
}
fn stop(daemon: Daemon, dir: &Path) {
    drop(daemon);
    let _ = std::fs::remove_file(dir.join("daemon.json"));
}
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("free port")
        .local_addr()
        .expect("port")
        .port()
}
/// A loopback address where nothing comes back, like an address on a
/// network the computer has left: a listener whose one-place queue is full
/// and never taken, so a new connection's first packet is dropped. Keep the
/// second value for as long as the address should stay silent.
async fn silent_address() -> (
    String,
    (tokio::net::TcpListener, Vec<tokio::net::TcpStream>),
) {
    let socket = tokio::net::TcpSocket::new_v4().expect("socket");
    socket
        .bind("127.0.0.1:0".parse().expect("address"))
        .expect("bind");
    let listener = socket.listen(1).expect("listen");
    let address = listener.local_addr().expect("address");
    let mut queued = Vec::new();
    for _ in 0..64 {
        match tokio::time::timeout(
            Duration::from_millis(300),
            tokio::net::TcpStream::connect(address),
        )
        .await
        {
            Ok(Ok(stream)) => queued.push(stream),
            _ => return (format!("https://{address}"), (listener, queued)),
        }
    }
    panic!("the queue at {address} never filled");
}
/// Pair `a_dir` with the computer at `address` using the passcode `b_dir` shows.
fn join(a_dir: &Path, b_dir: &Path, address: &str) {
    let passcode = cli(b_dir, &["pair", "show"])["pairing_window"]["passcode"]
        .as_str()
        .expect("passcode")
        .to_owned();
    let joined = cli(a_dir, &["pair", "join", address, "--passcode", &passcode]);
    assert_eq!(joined["status"], "approved", "{joined}");
}
/// The one paired computer as `dir` lists it, once `ready` says so (or the
/// wait runs out).
async fn peer_until(dir: &Path, ready: impl Fn(&Value) -> bool) -> Value {
    let mut peer = Value::Null;
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        peer = cli(dir, &["peers", "list"])[0].clone();
        if ready(&peer) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    peer
}

/// A paired computer learns the other's addresses, host names among them,
/// and finds it by name when the address on its card stops answering. The
/// studio moves from 127.0.0.1 to ::1 where `localhost` names both (macOS,
/// Windows); where it names 127.0.0.1 only (some Linux), the other way.
#[tokio::test]
async fn a_computer_finds_a_peer_that_moved_by_its_host_name() {
    use std::net::{Ipv6Addr, ToSocketAddrs};
    if std::net::TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).is_err() {
        eprintln!("skipped: this computer has no IPv6 loopback");
        return;
    }
    let names_v6 = ("localhost", 1)
        .to_socket_addrs()
        .is_ok_and(|mut found| found.any(|a| a.ip() == Ipv6Addr::LOCALHOST));
    let (first, then) = if names_v6 {
        ("127.0.0.1", "::1")
    } else {
        ("::1", "127.0.0.1")
    };
    let authority = |ip: &str| {
        if ip.contains(':') {
            format!("[{ip}]")
        } else {
            ip.to_owned()
        }
    };
    let root = tempfile::tempdir().expect("tempdir");
    let (a_dir, b_dir, address) = direct_pair(root.path()).await;
    let port = address.rsplit(':').next().expect("port").to_owned();
    let address = format!("{}:{port}", authority(first));
    edit_node(&b_dir, |node| {
        node.insert("listen_address".into(), first.into());
        node.insert(
            "host_names".into(),
            toml::Value::Array(vec!["localhost".into()]),
        );
    });
    let a = daemon(&a_dir);
    let b = daemon(&b_dir);
    ready(&a_dir).await;
    let b_card = ready(&b_dir).await;
    assert_eq!(b_card.endpoint, format!("https://{address}"));
    join(&a_dir, &b_dir, &address);
    // The laptop only connects out: it asks the studio for its addresses.
    let by_name = format!("https://localhost:{port}");
    let peer = peer_until(&a_dir, |p| {
        p["routes"]["advertised"]
            .as_array()
            .is_some_and(|a| a.contains(&json!(by_name)))
    })
    .await;
    assert_eq!(
        peer["routes"]["advertised"],
        json!([b_card.endpoint, by_name]),
        "{peer}"
    );

    // While the laptop is off, the studio moves to another address (same
    // port). Nothing listens at the old one any more.
    stop(a, &a_dir);
    stop(b, &b_dir);
    edit_node(&b_dir, |node| {
        node.insert("listen_address".into(), then.into());
    });
    let _b = daemon(&b_dir);
    let moved = ready(&b_dir).await;
    assert_eq!(
        moved.endpoint,
        format!("https://{}:{port}", authority(then))
    );
    assert!(std::net::TcpStream::connect(&address).is_err());
    let _a = daemon(&a_dir);
    ready(&a_dir).await;
    // Called at once: the old address refuses, localhost answers at the new.
    let agents = cli(&a_dir, &["agents", "--peer", &b_card.node_id.to_string()]);
    assert!(agents.is_array(), "{agents}");
    let peer = &cli(&a_dir, &["peers", "list"])[0];
    assert_eq!(peer["card"]["endpoint"], b_card.endpoint, "{peer}");
    assert_eq!(peer["node_connectivity"], "online", "{peer}");
    assert_eq!(peer["registry_readable"], true, "{peer}");
    assert_eq!(peer["routes"]["last_good"], by_name, "{peer}");
    assert!(peer["routes"]["last_good_at"].is_i64(), "{peer}");
}

/// When no address the laptop knows answers, one set by hand does; and an
/// address where another computer answers is passed over.
#[tokio::test]
async fn a_peer_is_reached_at_an_address_set_by_hand_and_never_at_another_computer() {
    let root = tempfile::tempdir().expect("tempdir");
    let (a_dir, b_dir, address) = direct_pair(root.path()).await;
    edit_node(&b_dir, |node| {
        node.insert("host_names".into(), toml::Value::Array(vec![]));
    });
    let a = daemon(&a_dir);
    let b = daemon(&b_dir);
    ready(&a_dir).await;
    let b_card = ready(&b_dir).await;
    join(&a_dir, &b_dir, &address);
    let b_id = b_card.node_id.to_string();

    // The studio comes back on another port; the laptop cannot be told. Nor
    // does it look for the studio on the local network here (that is
    // tested apart): it has forgotten the studio's find key.
    stop(a, &a_dir);
    stop(b, &b_dir);
    let port = free_port();
    edit_node(&b_dir, |node| {
        node.insert("listen_port".into(), toml::Value::Integer(port.into()));
    });
    forget_find_keys(&a_dir);
    let _b = daemon(&b_dir);
    let moved = ready(&b_dir).await;
    assert_eq!(moved.endpoint, format!("https://127.0.0.1:{port}"));
    let a = daemon(&a_dir);
    ready(&a_dir).await;
    let refused = cli_fails(&a_dir, &["agents", "--peer", &b_id]);
    assert!(refused.contains("refused the connection"), "{refused}");

    // Its owner types the new address (with or without https://).
    let set = cli(
        &a_dir,
        &["peers", "address", "studio", &format!("127.0.0.1:{port}")],
    );
    assert_eq!(set["manual"], json!([moved.endpoint]), "{set}");
    assert!(cli(&a_dir, &["agents", "--peer", &b_id]).is_array());
    let peer = &cli(&a_dir, &["peers", "list"])[0];
    assert_eq!(peer["routes"]["manual"], json!([moved.endpoint]), "{peer}");
    assert_eq!(peer["routes"]["last_good"], moved.endpoint, "{peer}");
    assert_eq!(peer["registry_readable"], true, "{peer}");

    // Another computer answers at the address tried first: its certificate
    // is not the studio's, so it is passed over and the next one is used.
    let c_dir = root.path().join("other");
    cli(&c_dir, &["init", "--name", "other", "--port", "0"]);
    let _c = daemon(&c_dir);
    let c_card = ready(&c_dir).await;
    stop(a, &a_dir);
    {
        let store = hmesh_store::Store::open(&a_dir.join("state.sqlite3")).expect("store");
        store
            .remember_route(&b_card.fingerprint, &c_card.endpoint, now())
            .expect("route");
        assert_eq!(
            store.peer_routes(b_card.node_id).expect("routes").last_good,
            Some(c_card.endpoint.clone())
        );
    }
    let a = daemon(&a_dir);
    ready(&a_dir).await;
    assert!(cli(&a_dir, &["agents", "--peer", &b_id]).is_array());
    let peer = &cli(&a_dir, &["peers", "list"])[0];
    assert_eq!(peer["routes"]["last_good"], moved.endpoint, "{peer}");
    assert_eq!(peer["registry_readable"], true, "{peer}");

    // The address tried first sends nothing back (where the studio was
    // reached last is a network the laptop left): the next one answers
    // within the panel's wait, so the studio shows online with its agents.
    let (quiet, _queue) = silent_address().await;
    stop(a, &a_dir);
    hmesh_store::Store::open(&a_dir.join("state.sqlite3"))
        .expect("store")
        .remember_route(&b_card.fingerprint, &quiet, now())
        .expect("route");
    let _a = daemon(&a_dir);
    ready(&a_dir).await;
    let peer = &cli(&a_dir, &["peers", "list"])[0];
    assert_eq!(peer["node_connectivity"], "online", "{peer}");
    assert_eq!(peer["registry_readable"], true, "{peer}");
    assert_eq!(peer["routes"]["last_good"], moved.endpoint, "{peer}");

    // Cleared by hand: only what the studio said remains.
    let cleared = cli(&a_dir, &["peers", "address", &b_id, "--clear"]);
    assert_eq!(cleared["manual"], json!([]), "{cleared}");
    let refused = cli_fails(
        &a_dir,
        &["peers", "address", "studio", "https://user@host:1"],
    );
    assert!(refused.contains("credentials"), "{refused}");
}

/// What this computer sees as its networks while a daemon runs with
/// `HMESH_TEST_NETWORKS` (debug builds only): loopback stands in for a LAN.
fn networks_file(path: &Path, networks: Value) -> std::path::PathBuf {
    let text = serde_json::to_vec_pretty(&networks).expect("JSON");
    // Written whole and renamed into place: the daemon rereads it every few
    // seconds and must never see half of it.
    let partial = path.with_extension("partial");
    std::fs::write(&partial, text).expect("networks file");
    std::fs::rename(&partial, path).expect("networks file");
    path.to_owned()
}
fn ipv6_loopback() -> Value {
    json!({"interface": "lo0", "address": "::1", "subnet": "::1/128"})
}
fn daemon_seeing(dir: &Path, networks: &Path) -> Daemon {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hmesh"));
    command
        .arg("--data-dir")
        .arg(dir)
        .args(["daemon", "start"])
        .env("HMESH_TEST_NETWORKS", networks)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    Daemon(command.spawn().expect("daemon process"))
}
fn has_ipv6_loopback() -> bool {
    let present = std::net::TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, 0)).is_ok();
    if !present {
        eprintln!("skipped: this computer has no IPv6 loopback");
    }
    present
}
fn port_of(endpoint: &str) -> String {
    endpoint.rsplit(':').next().expect("port").to_owned()
}
/// Whether a TCP connection to `address` is closed by the other side at
/// once, before any TLS: a daemon serving TLS there waits for the client's
/// first message instead.
async fn closed_before_tls(address: &str) -> bool {
    use tokio::io::AsyncReadExt;
    let mut stream = tokio::net::TcpStream::connect(address)
        .await
        .expect("TCP connection");
    let mut byte = [0u8; 1];
    match tokio::time::timeout(Duration::from_secs(2), stream.read(&mut byte)).await {
        Ok(Ok(0)) | Ok(Err(_)) => true,
        Ok(Ok(_)) => panic!("{address} sent bytes before the client said anything"),
        Err(_) => false,
    }
}

/// Listening on every interface, a computer opens its port only to the
/// networks it trusts. On one it has not trusted yet, another computer's
/// connection is dropped before TLS, while its owner still reaches it on
/// loopback; trusting the network opens it at once, without a restart.
#[tokio::test]
async fn a_computer_on_every_interface_opens_only_to_networks_it_trusts() {
    if !has_ipv6_loopback() {
        return;
    }
    let root = tempfile::tempdir().expect("tempdir");
    let a_dir = root.path().join("laptop");
    let b_dir = root.path().join("studio");
    let networks = networks_file(
        &root.path().join("studio-networks.json"),
        json!([ipv6_loopback()]),
    );
    cli(
        &b_dir,
        &[
            "init",
            "--name",
            "tower",
            "--port",
            "0",
            "--network",
            "direct",
            "--listen-address",
            "::",
        ],
    );
    edit_node(&b_dir, |node| {
        node.insert("host_names".into(), toml::Value::Array(vec![]));
    });
    cli(
        &a_dir,
        &[
            "init",
            "--name",
            "notebook",
            "--port",
            "0",
            "--network",
            "direct",
            "--outbound-only",
        ],
    );
    let _a = daemon(&a_dir);
    let _b = daemon_seeing(&b_dir, &networks);
    let a_card = ready(&a_dir).await;
    let b_card = ready(&b_dir).await;

    // Its owner reaches it on loopback; it trusts no network yet.
    let status = cli(&b_dir, &["daemon", "status"]);
    assert_eq!(status["networks"]["every_interface"], true, "{status}");
    let port = port_of(status["node"]["endpoint"].as_str().expect("endpoint"));
    let listed = cli(&b_dir, &["networks", "list"]);
    assert_eq!(listed["trusted"], json!([]), "{listed}");
    assert_eq!(listed["current"][0]["subnet"], "::1/128", "{listed}");
    assert_eq!(listed["current"][0]["trusted"], false, "{listed}");
    assert_eq!(listed["suggested"]["subnet"], "::1/128", "{listed}");

    // The laptop, on that network, is cut off before TLS.
    let on_network = format!("[::1]:{port}");
    assert!(
        closed_before_tls(&on_network).await,
        "served an untrusted network"
    );
    let mut a = Instance::load(&a_dir).expect("a");
    a.card = a_card.clone();
    let endpoint = format!("https://{on_network}");
    let hello = Client::new(&a, &endpoint, &b_card.fingerprint, true, false)
        .expect("anonymous")
        .get::<Value>("/hmesh/v1/hello")
        .await
        .unwrap_err();
    assert_eq!(hello.code, ErrorCode::PeerUnreachable, "{hello:?}");

    // Trusted now: the same daemon serves it, and its card names it.
    let trusted = cli(&b_dir, &["networks", "trust", "::1/128", "--name", "test"]);
    assert_eq!(trusted["current"][0]["trusted"], true, "{trusted}");
    assert_eq!(trusted["trusted"][0]["subnet"], "::1/128", "{trusted}");
    assert_eq!(trusted["trusted"][0]["name"], "test", "{trusted}");
    assert!(trusted["suggested"].is_null(), "{trusted}");
    // No gateway seen there: trusted by its subnet alone, and said so.
    assert_eq!(trusted["current"][0]["subnet_only"], true, "{trusted}");
    assert_eq!(trusted["trusted"][0]["subnet_only"], true, "{trusted}");
    assert!(
        trusted["notes"]
            .to_string()
            .contains("::1/128 is trusted by its subnet only"),
        "{trusted}"
    );
    assert_eq!(
        cli(&b_dir, &["networks", "list"])["notes"],
        trusted["notes"]
    );
    assert!(
        !closed_before_tls(&on_network).await,
        "still closed after trusting"
    );
    let card = cli(&b_dir, &["node", "show"]);
    assert_eq!(card["endpoint"], endpoint, "{card}");
    let config: toml::Table =
        toml::from_str(&std::fs::read_to_string(b_dir.join("node.toml")).unwrap()).unwrap();
    assert_eq!(
        config["node"]["trusted_networks"][0]["subnet"].as_str(),
        Some("::1/128"),
        "kept for the next start"
    );

    // Paired and called, neither computer restarted.
    join(&a_dir, &b_dir, &on_network);
    let agents = cli(&a_dir, &["agents", "--peer", &b_card.node_id.to_string()]);
    assert!(agents.is_array(), "{agents}");
    let peer = &cli(&a_dir, &["peers", "list"])[0];
    assert_eq!(peer["card"]["endpoint"], endpoint, "{peer}");
    assert_eq!(peer["registry_readable"], true, "{peer}");

    // Forgotten: closed again at once, and a connection the laptop keeps
    // open over that network is closed too.
    // (HarnessMesh's own client opens a connection per request; this one
    // keeps its connection, as a long request or another client would.)
    let kept = reqwest::Client::builder()
        .use_preconfigured_tls(
            a.client_config(&b_card.fingerprint, false)
                .expect("pinned TLS"),
        )
        .build()
        .expect("client");
    let node = format!("{endpoint}/hmesh/v1/node");
    let served = kept.get(&node).send().await.expect("served while trusted");
    assert!(served.status().is_success(), "{}", served.status());
    served.bytes().await.expect("body");
    let forgotten = cli(&b_dir, &["networks", "forget", "::1/128"]);
    assert_eq!(forgotten["trusted"], json!([]), "{forgotten}");
    assert!(
        closed_before_tls(&on_network).await,
        "open after forgetting"
    );
    tokio::time::sleep(Duration::from_secs(3)).await;
    let after = kept.get(&node).send().await;
    assert!(
        after.is_err(),
        "a connection kept open was still served: {after:?}"
    );
}

/// Two computers on every interface, paired over ::1, that see the networks
/// their files say (`HMESH_TEST_NETWORKS`). The studio also trusts
/// 192.0.2.0/24 (`studio_lan`), where rewriting its file moves it.
struct Moving {
    a_dir: std::path::PathBuf,
    b_dir: std::path::PathBuf,
    b_networks: std::path::PathBuf,
    b_card: NodeCard,
    _daemons: (Daemon, Daemon),
}
async fn paired_while_moving(root: &Path) -> Moving {
    let a_dir = root.join("laptop");
    let b_dir = root.join("studio");
    let a_networks = networks_file(&root.join("laptop-networks.json"), json!([ipv6_loopback()]));
    let b_networks = networks_file(&root.join("studio-networks.json"), json!([ipv6_loopback()]));
    for (dir, name, extra) in [
        (&b_dir, "workshop", vec!["--trust", "192.0.2.0/24"]),
        (&a_dir, "tablet", vec![]),
    ] {
        let mut args = vec![
            "init",
            "--name",
            name,
            "--port",
            "0",
            "--network",
            "direct",
            "--trust",
            "::1/128",
        ];
        args.extend(extra);
        cli(dir, &args);
        edit_node(dir, |node| {
            node.insert("host_names".into(), toml::Value::Array(vec![]));
        });
    }
    let a = daemon_seeing(&a_dir, &a_networks);
    let b = daemon_seeing(&b_dir, &b_networks);
    ready(&a_dir).await;
    let b_card = ready(&b_dir).await;
    let port = port_of(&b_card.endpoint);
    assert_eq!(b_card.endpoint, format!("https://[::1]:{port}"));
    join(&a_dir, &b_dir, &format!("[::1]:{port}"));
    let b_id = b_card.node_id.to_string();
    assert!(cli(&a_dir, &["agents", "--peer", &b_id]).is_array());
    Moving {
        a_dir,
        b_dir,
        b_networks,
        b_card,
        _daemons: (a, b),
    }
}
/// The studio's network in 192.0.2.0/24.
fn studio_lan() -> Value {
    json!({"interface": "en0", "address": "192.0.2.10", "subnet": "192.0.2.0/24",
           "gateway": "192.0.2.1", "gateway_mac": "02:00:5e:00:53:01"})
}

/// A computer on every interface whose address changes tells the computers
/// it is paired with within seconds: its card names the new address, and
/// its address list has every address on its trusted networks.
#[tokio::test]
async fn a_computer_whose_address_changes_tells_its_peers_within_seconds() {
    if !has_ipv6_loopback() {
        return;
    }
    let root = tempfile::tempdir().expect("tempdir");
    let Moving {
        a_dir,
        b_dir,
        b_networks,
        b_card,
        _daemons,
    } = paired_while_moving(root.path()).await;
    let port = port_of(&b_card.endpoint);
    let b_id = b_card.node_id.to_string();

    // The studio's network gives it another address, first in its list.
    let moved = format!("https://192.0.2.10:{port}");
    networks_file(&b_networks, json!([studio_lan(), ipv6_loopback()]));
    let peer = peer_until(&a_dir, |p| {
        p["card"]["endpoint"] == moved
            && p["routes"]["advertised"]
                .as_array()
                .is_some_and(|a| a.contains(&json!(b_card.endpoint)))
    })
    .await;
    assert_eq!(peer["card"]["endpoint"], moved, "{peer}");
    assert_eq!(
        peer["routes"]["advertised"],
        json!([moved, b_card.endpoint]),
        "{peer}"
    );
    assert_eq!(cli(&b_dir, &["node", "show"])["endpoint"], moved);
    // Doctor output is shared to get help: no gateway hardware address in it.
    let doctor = cli(&b_dir, &["doctor"]);
    assert!(
        !doctor.to_string().contains("02:00:5e:00:53:01"),
        "{doctor}"
    );
    assert_eq!(
        doctor["daemon"]["status"]["networks"]["current"][0]["gateway_mac"], "hidden",
        "{doctor}"
    );
    // Still reached where it answers.
    assert!(cli(&a_dir, &["agents", "--peer", &b_id]).is_array());
    let peer = &cli(&a_dir, &["peers", "list"])[0];
    assert_eq!(peer["routes"]["last_good"], b_card.endpoint, "{peer}");
}

/// A computer that moves, moves back and moves again (A, B, A once paired)
/// tells the computers it is paired with every time. The third card names
/// an address a card was already told with, and is told all the same: the
/// other computer's card names it again, and its address list is that
/// address's list again.
#[tokio::test]
async fn a_computer_that_moves_back_and_forth_tells_its_peers_each_time() {
    if !has_ipv6_loopback() {
        return;
    }
    let root = tempfile::tempdir().expect("tempdir");
    let moving = paired_while_moving(root.path()).await;
    let first = moving.b_card.endpoint.clone();
    let moved = format!("https://192.0.2.10:{}", port_of(&first));
    let there = || {
        (
            json!([studio_lan(), ipv6_loopback()]),
            &moved,
            json!([moved, first]),
        )
    };
    let back = (json!([ipv6_loopback()]), &first, json!([first]));
    for (step, (networks, endpoint, advertised)) in [there(), back, there()].into_iter().enumerate()
    {
        networks_file(&moving.b_networks, networks);
        let peer = peer_until(&moving.a_dir, |p| {
            p["card"]["endpoint"] == *endpoint && p["routes"]["advertised"] == advertised
        })
        .await;
        assert_eq!(peer["card"]["endpoint"], *endpoint, "move {step}: {peer}");
        assert_eq!(
            peer["routes"]["advertised"], advertised,
            "move {step}: {peer}"
        );
        assert_eq!(cli(&moving.b_dir, &["node", "show"])["endpoint"], *endpoint);
    }
}

/// A daemon whose log (standard error) is kept in `log`.
fn daemon_logged(dir: &Path, log: &Path) -> Daemon {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .expect("log file");
    let mut command = Command::new(env!("CARGO_BIN_EXE_hmesh"));
    command
        .arg("--data-dir")
        .arg(dir)
        .args(["daemon", "start"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(file);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    Daemon(command.spawn().expect("daemon process"))
}
/// Two direct computers like `direct_pair`, under other names (one that
/// opens pairing must not be called `studio` while the nearby test runs:
/// mDNS would hear two of them). `listens` takes connections on loopback
/// at the returned address, with no host names; `asks` only connects out.
fn direct_named(root: &Path, listens: &str, asks: &str) -> (std::path::PathBuf, String) {
    let dir = root.join(listens);
    let port = free_port().to_string();
    cli(
        &dir,
        &[
            "init",
            "--name",
            listens,
            "--port",
            &port,
            "--network",
            "direct",
            "--listen-address",
            "127.0.0.1",
        ],
    );
    edit_node(&dir, |node| {
        node.insert("host_names".into(), toml::Value::Array(vec![]));
    });
    outbound(root, asks);
    (dir, format!("127.0.0.1:{port}"))
}
/// A direct computer that only connects out.
fn outbound(root: &Path, name: &str) -> std::path::PathBuf {
    let dir = root.join(name);
    cli(
        &dir,
        &[
            "init",
            "--name",
            name,
            "--port",
            "0",
            "--network",
            "direct",
            "--outbound-only",
        ],
    );
    dir
}
/// The find key `dir` keeps for the paired computer `peer`, as told.
fn find_key_of(dir: &Path, peer: uuid::Uuid) -> Option<String> {
    let db = rusqlite::Connection::open(dir.join("state.sqlite3")).expect("database");
    db.query_row(
        "SELECT find_key FROM peer_addresses WHERE peer_node_id=?1",
        [peer.to_string()],
        |r| r.get(0),
    )
    .unwrap_or(None)
}
/// The find key `dir` makes its own mark with.
fn own_find_key(dir: &Path) -> Vec<u8> {
    let db = rusqlite::Connection::open(dir.join("state.sqlite3")).expect("database");
    db.query_row(
        "SELECT value FROM node_secrets WHERE name='find_key'",
        [],
        |r| r.get(0),
    )
    .expect("own find key")
}
/// Forget every paired computer's find key (while `dir`'s daemon is stopped).
fn forget_find_keys(dir: &Path) {
    rusqlite::Connection::open(dir.join("state.sqlite3"))
        .expect("database")
        .execute("UPDATE peer_addresses SET find_key=NULL", [])
        .expect("forget");
}
/// Wait until `ready` says so of `dir`'s find key for `peer`.
async fn find_key_until(dir: &Path, peer: uuid::Uuid, ready: impl Fn(&Option<String>) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut key = find_key_of(dir, peer);
    while !ready(&key) && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(250)).await;
        key = find_key_of(dir, peer);
    }
    assert!(ready(&key), "{key:?}");
}

/// Pairing at an address typed by hand (the panel's 按地址配对): a host
/// name works, and the address is kept as one set by hand; an address that
/// does not answer says where it stopped, and one without a port gets the
/// port setup uses. Neither the passcode nor either find key ever shows up
/// in the logs, the audit, or what doctor prints.
#[tokio::test]
async fn a_computer_pairs_at_a_host_name_typed_by_hand() {
    let root = tempfile::tempdir().expect("tempdir");
    let (b_dir, address) = direct_named(root.path(), "kiosk", "ledger");
    let a_dir = root.path().join("ledger");
    let (a_log, b_log) = (
        root.path().join("ledger.log"),
        root.path().join("kiosk.log"),
    );
    let _a = daemon_logged(&a_dir, &a_log);
    let _b = daemon_logged(&b_dir, &b_log);
    ready(&a_dir).await;
    let b_card = ready(&b_dir).await;
    let port = port_of(&address);

    let closed = free_port();
    let refused = cli_fails(
        &a_dir,
        &[
            "pair",
            "join",
            &format!("localhost:{closed}"),
            "--passcode",
            "123456",
        ],
    );
    assert!(
        refused.contains(&format!(
            "https://localhost:{closed} refused the connection"
        )),
        "{refused}"
    );
    let unnamed = cli_fails(
        &a_dir,
        &["pair", "join", "nowhere.invalid", "--passcode", "123456"],
    );
    assert!(
        unnamed.contains("https://nowhere.invalid:39880 did not resolve"),
        "{unnamed}"
    );

    let passcode = cli(&b_dir, &["pair", "show"])["pairing_window"]["passcode"]
        .as_str()
        .expect("passcode")
        .to_owned();
    let joined = cli(
        &a_dir,
        &[
            "pair",
            "join",
            &format!("LOCALHOST:{port}"),
            "--passcode",
            &passcode,
        ],
    );
    assert_eq!(joined["status"], "approved", "{joined}");
    assert_eq!(trusted(&a_dir), ["kiosk"]);
    assert_eq!(trusted(&b_dir), ["ledger"]);
    let by_name = format!("https://localhost:{port}");
    let peer = &cli(&a_dir, &["peers", "list"])[0];
    assert_eq!(peer["routes"]["manual"], json!([by_name]), "{peer}");
    assert!(cli(&a_dir, &["agents", "--peer", &b_card.node_id.to_string()]).is_array());

    // The kiosk's key, told to the ledger with its address list.
    let key = hex(&own_find_key(&b_dir));
    find_key_until(&a_dir, b_card.node_id, |k| {
        k.as_deref() == Some(key.as_str())
    })
    .await;
    let a_key = hex(&own_find_key(&a_dir));
    let mut shared = String::new();
    for dir in [&a_dir, &b_dir] {
        shared.push_str(&cli(dir, &["doctor"]).to_string());
        shared.push_str(&cli(dir, &["audit"]).to_string());
        shared.push_str(&cli(dir, &["daemon", "status"]).to_string());
        shared.push_str(&cli(dir, &["peers", "list"]).to_string());
    }
    for log in [&a_log, &b_log] {
        shared.push_str(&std::fs::read_to_string(log).expect("log"));
    }
    for dir in [&a_dir, &b_dir] {
        for table in ["audit_records", "task_events", "session_events"] {
            shared.push_str(&table_text(dir, table));
        }
    }
    assert!(
        shared.contains("daemon listening"),
        "the logs were not read"
    );
    assert!(
        table_text(&b_dir, "audit_records").contains("pair.passcode"),
        "the audit was not read"
    );
    for secret in [&key, &a_key, &passcode] {
        assert!(!shared.contains(secret.as_str()), "{secret} was shown");
    }

    // Revoked on the kiosk: it still answers, but not to the ledger's
    // certificate, and the ledger says so.
    let a_id = cli(&a_dir, &["node", "show"])["node_id"]
        .as_str()
        .expect("node id")
        .to_owned();
    cli(&b_dir, &["pair", "revoke", &a_id]);
    let peer = peer_until(&a_dir, |p| {
        p["unreachable_reasons"] == json!(["not_accepted"])
    })
    .await;
    assert_eq!(
        peer["unreachable_reasons"],
        json!(["not_accepted"]),
        "{peer}"
    );
    assert_eq!(peer["status"], "trusted", "{peer}");
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
/// Every row of `table` in `dir`'s database, written out.
fn table_text(dir: &Path, table: &str) -> String {
    let db = rusqlite::Connection::open(dir.join("state.sqlite3")).expect("database");
    let mut rows = db
        .prepare(&format!("SELECT * FROM {table}"))
        .expect("query");
    let columns = rows.column_count();
    let mut text = String::new();
    let mut read = rows.query([]).expect("rows");
    while let Some(row) = read.next().expect("row") {
        for i in 0..columns {
            let value: rusqlite::types::Value = row.get(i).expect("value");
            text.push_str(&format!("{value:?} "));
        }
    }
    text
}

/// Revoking one paired computer tells the others the new find key at once,
/// not at the next five-minute round. The harbor and the quay are on every
/// interface (`HMESH_TEST_NETWORKS` makes ::1 their LAN), so the harbor can
/// call the quay; the skiff only connects out. The harbor revokes the
/// skiff: within seconds the quay keeps the harbor's new key, and the skiff
/// still has only the old one. No mDNS: the key is read where it is kept.
#[tokio::test]
async fn revoking_a_computer_tells_the_others_the_new_find_key_within_seconds() {
    if !has_ipv6_loopback() {
        return;
    }
    let root = tempfile::tempdir().expect("tempdir");
    let mut daemons = Vec::new();
    for name in ["harbor", "quay"] {
        let dir = root.path().join(name);
        cli(
            &dir,
            &[
                "init",
                "--name",
                name,
                "--port",
                "0",
                "--network",
                "direct",
                "--trust",
                "::1/128",
            ],
        );
        edit_node(&dir, |node| {
            node.insert("host_names".into(), toml::Value::Array(vec![]));
        });
        let networks = networks_file(
            &root.path().join(format!("{name}-networks.json")),
            json!([ipv6_loopback()]),
        );
        daemons.push(daemon_seeing(&dir, &networks));
    }
    let (harbor, quay) = (root.path().join("harbor"), root.path().join("quay"));
    let skiff = outbound(root.path(), "skiff");
    daemons.push(daemon(&skiff));
    let harbor_card = ready(&harbor).await;
    ready(&quay).await;
    let skiff_card = ready(&skiff).await;
    let address = format!("[::1]:{}", port_of(&harbor_card.endpoint));
    join(&quay, &harbor, &address);
    join(&skiff, &harbor, &address);
    let first = hex(&own_find_key(&harbor));
    for dir in [&quay, &skiff] {
        find_key_until(dir, harbor_card.node_id, |k| {
            k.as_deref() == Some(first.as_str())
        })
        .await;
    }
    // The rounds pairing started are over: only the revocation starts one.
    tokio::time::sleep(Duration::from_secs(1)).await;

    cli(
        &harbor,
        &["pair", "revoke", &skiff_card.node_id.to_string()],
    );
    let revoked = std::time::Instant::now();
    let second = hex(&own_find_key(&harbor));
    assert_ne!(second, first);
    let mut key = find_key_of(&quay, harbor_card.node_id);
    while key.as_deref() != Some(second.as_str()) && revoked.elapsed() < Duration::from_secs(10) {
        tokio::time::sleep(Duration::from_millis(100)).await;
        key = find_key_of(&quay, harbor_card.node_id);
    }
    assert_eq!(
        key.as_deref(),
        Some(second.as_str()),
        "not told the new key {:?} after the revocation",
        revoked.elapsed()
    );
    assert_eq!(find_key_of(&skiff, harbor_card.node_id), Some(first));
    drop(daemons);
}

/// Paired computers find each other again on the local network (mDNS on
/// loopback, reliable on macOS only). The lantern announces a mark only its
/// paired computers can work out; when every address the rucksack knows
/// stops answering (it came back on another port), the rucksack hears the
/// mark and reaches it there, and keeps that address. The lantern revokes
/// the satchel: its key changes, the rucksack is told the new one, and the
/// satchel, left with the old, cannot tell the new mark or find it. Both
/// only connect out, so they listen on the interface of their default
/// route: here loopback, as `HMESH_TEST_NETWORKS` says.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_paired_computer_found_by_its_mark_and_a_revoked_one_that_cannot() {
    let root = tempfile::tempdir().expect("tempdir");
    let (b_dir, address) = direct_named(root.path(), "lantern", "rucksack");
    let a_dir = root.path().join("rucksack");
    let c_dir = outbound(root.path(), "satchel");
    let b_log = root.path().join("lantern.log");
    let routed = networks_file(
        &root.path().join("routed-networks.json"),
        json!([{"interface": "lo0", "address": "127.0.0.1", "subnet": "127.0.0.0/8",
                "gateway": "127.0.0.1"}]),
    );
    let a = daemon_seeing(&a_dir, &routed);
    let b = daemon_logged(&b_dir, &b_log);
    let _c = daemon_seeing(&c_dir, &routed);
    ready(&a_dir).await;
    let b_card = ready(&b_dir).await;
    let c_card = ready(&c_dir).await;
    join(&a_dir, &b_dir, &address);
    join(&c_dir, &b_dir, &address);
    let first = own_find_key(&b_dir);
    for dir in [&a_dir, &c_dir] {
        find_key_until(dir, b_card.node_id, |k| {
            k.as_deref() == Some(hex(&first).as_str())
        })
        .await;
    }

    // Revoked: a new key. The rucksack only connects out, so it learns the
    // new key when it next asks (at once after a restart); the satchel is
    // not paired with the lantern any more and keeps the old one.
    cli(&b_dir, &["pair", "revoke", &c_card.node_id.to_string()]);
    let second = own_find_key(&b_dir);
    assert_ne!(second, first);
    stop(a, &a_dir);
    let a = daemon_seeing(&a_dir, &routed);
    ready(&a_dir).await;
    find_key_until(&a_dir, b_card.node_id, |k| {
        k.as_deref() == Some(hex(&second).as_str())
    })
    .await;
    assert_eq!(find_key_of(&c_dir, b_card.node_id), Some(hex(&first)));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64;
    use hmesh_daemon::finding::{matches, token, window};
    let mark = token(&second, window(now));
    assert!(matches(&second, &mark, now));
    assert!(
        !matches(&first, &mark, now),
        "the old key tells the new mark"
    );

    // The lantern comes back on another port: nothing either one knows
    // answers. Its mark is announced again there.
    stop(b, &b_dir);
    let port = free_port();
    edit_node(&b_dir, |node| {
        node.insert("listen_port".into(), toml::Value::Integer(port.into()));
    });
    let _b = daemon_logged(&b_dir, &b_log);
    let moved = ready(&b_dir).await;
    assert!(std::net::TcpStream::connect(&address).is_err());
    tokio::time::sleep(Duration::from_secs(1)).await;
    let b_id = b_card.node_id.to_string();
    // Heard within a moment here; a slower computer may listen before the
    // lantern's mark is out, and then looks again only after `LOOK_EVERY`
    // (30 seconds): ask until it answers, a little longer than that.
    let asked = std::time::Instant::now();
    let agents = loop {
        let output = Command::new(env!("CARGO_BIN_EXE_hmesh"))
            .arg("--data-dir")
            .arg(&a_dir)
            .args(["--json", "agents", "--peer", &b_id])
            .output()
            .expect("CLI process");
        if output.status.success() {
            break serde_json::from_slice::<Value>(&output.stdout).expect("JSON output");
        }
        assert!(
            asked.elapsed() < Duration::from_secs(45),
            "never found by its mark: {}\nlantern log:\n{}",
            String::from_utf8_lossy(&output.stderr),
            std::fs::read_to_string(&b_log).unwrap_or_default()
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    assert!(agents.is_array(), "{agents}");
    let peer = &cli(&a_dir, &["peers", "list"])[0];
    assert_eq!(peer["routes"]["last_good"], moved.endpoint, "{peer}");
    assert_eq!(peer["routes"]["advertised"][0], moved.endpoint, "{peer}");
    assert_eq!(peer["node_connectivity"], "online", "{peer}");
    // The satchel hears no mark it can tell.
    let lost = cli_fails(&c_dir, &["agents", "--peer", &b_id]);
    assert!(lost.contains("refused the connection"), "{lost}");
    assert!(lost.contains("not heard on the local network"), "{lost}");
    let peer = &cli(&c_dir, &["peers", "list"])[0];
    assert!(
        !peer["routes"].to_string().contains(&port.to_string()),
        "{peer}"
    );
    let log = std::fs::read_to_string(&b_log).expect("log");
    for key in [&first, &second] {
        assert!(!log.contains(&hex(key)), "a find key was logged");
    }
    drop(a);
}
