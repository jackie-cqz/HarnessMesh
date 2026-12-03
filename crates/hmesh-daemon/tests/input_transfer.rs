//! Lose an acknowledgement after the actual peer router has saved the chunk.
use axum::{
    body::{Body, Bytes, to_bytes},
    extract::{Request, State},
    middleware::{self, Next},
    response::Response,
};
use hmesh_core::{
    input_patch::{CHUNK_BYTES, OutboundInputScope, PatchBinding, PatchImport},
    *,
};
use hmesh_daemon::{AppState, RemoteTask};
use hmesh_security::Instance;
use hmesh_store::Store;
use hmesh_transport::{Client, serve};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::Path,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tokio::{net::TcpListener, sync::watch, task::JoinHandle};
use uuid::Uuid;

struct LostAck {
    lose_at: usize,
    lost: AtomicBool,
    report_wrong_prefix: AtomicBool,
    sent_offsets: Mutex<Vec<usize>>,
    admissions: AtomicUsize,
}

async fn lose_ack(State(fault): State<Arc<LostAck>>, request: Request, next: Next) -> Response {
    if request.method() != axum::http::Method::POST {
        return next.run(request).await;
    }
    match request.uri().path() {
        "/hmesh/v1/tasks" => {
            fault.admissions.fetch_add(1, Ordering::Relaxed);
            next.run(request).await
        }
        "/hmesh/v1/input-patches/cursor" if fault.report_wrong_prefix.load(Ordering::Relaxed) => {
            let response = next.run(request).await;
            assert!(response.status().is_success());
            let body = to_bytes(response.into_body(), 1024).await.unwrap();
            let mut cursor: Value = serde_json::from_slice(&body).unwrap();
            cursor["prefix_sha256"] = json!("f".repeat(64));
            axum::response::IntoResponse::into_response(axum::Json(cursor))
        }
        "/hmesh/v1/input-patches/chunk" => {
            let (parts, body) = request.into_parts();
            let body = to_bytes(body, 1024 * 1024).await.unwrap();
            let offset = serde_json::from_slice::<Value>(&body).unwrap()["offset"]
                .as_u64()
                .unwrap() as usize;
            fault.sent_offsets.lock().unwrap().push(offset);
            let response = next.run(Request::from_parts(parts, Body::from(body))).await;
            if offset == fault.lose_at
                && response.status().is_success()
                && !fault.lost.swap(true, Ordering::Relaxed)
            {
                return Response::new(Body::from_stream(futures_util::stream::once(async {
                    Err::<Bytes, _>(io::Error::new(
                        io::ErrorKind::ConnectionReset,
                        "lost chunk reply",
                    ))
                })));
            }
            response
        }
        _ => next.run(request).await,
    }
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "user.name=Fixture",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn fixture_config(root: &Path) -> AgentConfig {
    serde_json::from_value(json!({
        "agent":{"name":"upload-fixture","harness":"acp","project_id":"demo"},
        "project":{"root":root,"allowed_tools":["read"]},
        "adapter":{"executable":std::env::current_exe().unwrap(),"provider":"fixture","model":"fixture"}
    })).unwrap()
}

async fn node(dir: &Path) -> (Arc<Instance>, Store, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut instance = Instance::init(dir, NodeConfig::default()).unwrap();
    instance.card.endpoint = format!("https://{}", listener.local_addr().unwrap());
    let store = Store::open(&dir.join("state.sqlite3")).unwrap();
    (Arc::new(instance), store, listener)
}

fn start(
    instance: &Arc<Instance>,
    store: &Store,
    listener: TcpListener,
    fault: Option<Arc<LostAck>>,
) -> (watch::Sender<bool>, JoinHandle<anyhow::Result<()>>) {
    let (stop, receiver) = watch::channel(false);
    let state = AppState::load(instance.clone(), store.clone(), stop.clone()).unwrap();
    let mut router = hmesh_daemon::router(state);
    if let Some(fault) = fault {
        router = router.layer(middleware::from_fn_with_state(fault, lose_ack));
    }
    let (instance, store) = (instance.clone(), store.clone());
    let server = tokio::spawn(serve(
        listener,
        router,
        Arc::new(move || instance.server_config(&store.peers()?)),
        receiver,
    ));
    (stop, server)
}

#[tokio::test]
async fn resume_sends_only_missing_bytes_after_a_middle_ack_is_lost() {
    check_resume(false).await;
}

#[tokio::test]
async fn resume_admits_without_reupload_after_the_final_ack_is_lost() {
    check_resume(true).await;
}

async fn check_resume(final_ack: bool) {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    let project = root.path().join("project");
    fs::create_dir(&source).unwrap();
    git(&source, &["init"]);
    fs::write(source.join("draft.txt"), "before\n").unwrap();
    git(&source, &["add", "draft.txt"]);
    git(&source, &["commit", "-m", "base"]);
    git(root.path(), &["clone", "source", "project"]);
    fs::write(
        source.join("draft.txt"),
        "selected content\n".repeat(13_000),
    )
    .unwrap();
    let (patch, bytes) =
        hmesh_runtime::input_patch::preview(&fixture_config(&source), vec!["draft.txt".into()])
            .unwrap();
    let all_offsets: Vec<usize> = (0..bytes.len()).step_by(CHUNK_BYTES).collect();
    assert!(all_offsets.len() > 3);
    let interrupted_part = if final_ack { all_offsets.len() - 1 } else { 1 };
    let interrupted_at = all_offsets[interrupted_part];
    let durable_offset = (interrupted_at + CHUNK_BYTES).min(bytes.len());
    let fault = Arc::new(LostAck {
        lose_at: interrupted_at,
        lost: AtomicBool::new(false),
        report_wrong_prefix: AtomicBool::new(false),
        sent_offsets: Mutex::default(),
        admissions: AtomicUsize::new(0),
    });
    let (a, origin_store, a_listener) = node(&root.path().join("a")).await;
    let (b, executor_store, b_listener) = node(&root.path().join("b")).await;
    origin_store.trust_peer(&b.card).unwrap();
    executor_store.trust_peer(&a.card).unwrap();
    let agent = Uuid::new_v4();
    let card: AgentCard = serde_json::from_value(json!({
        "agent_id":agent,"node_id":b.card.node_id,"name":"upload-fixture","harness":"acp","project_ids":["demo"],
        "availability":"idle","capabilities":[],
        "probe":{"installed":true,"version":"fixture","version_supported":true,"protocol_probe":"fixture","authentication":"fixture","managed_run":"passed","streaming":"fixture","cancel":"not_checked","session_resume":"unsupported"}
    })).unwrap();
    executor_store
        .register_agent(&card, &fixture_config(&project))
        .unwrap();
    executor_store
        .set_agent_access(&AgentAccess {
            peer_id: a.card.node_id,
            agent_id: agent,
            project_id: "demo".into(),
            mode: AgentAccessMode::Use,
        })
        .unwrap();
    let (a_stop, a_server) = start(&a, &origin_store, a_listener, None);
    let (b_stop, b_server) = start(&b, &executor_store, b_listener, Some(fault.clone()));
    let owner = Client::new(&a, &a.card.endpoint, &a.card.fingerprint, false, true).unwrap();
    let execution_owner =
        Client::new(&b, &b.card.endpoint, &b.card.fingerprint, false, true).unwrap();
    let policy = Policy {
        patch_imports: vec![PatchImport {
            peer: a.card.node_id,
            agent,
            project: "demo".into(),
        }],
        ..Policy::default()
    };
    execution_owner
        .post::<_, Policy>("/local/policy", &policy)
        .await
        .unwrap();

    let mut task = TaskSubmit::new(agent, "demo", "Upload test fixture");
    task.requires_approval = true;
    task.git_version = Some(GitVersionRequirement::Pinned {
        commit: patch.base_commit.clone(),
    });
    task.input_patch = Some(patch);
    let id = task.task_id;
    let binding = PatchBinding::for_task(&task).unwrap();
    let submit = RemoteTask {
        peer_id: b.card.node_id,
        request_id: Uuid::new_v4(),
        task,
    };
    let scope = OutboundInputScope {
        request_id: submit.request_id,
        sender_node_id: a.card.node_id,
        source_agent_id: Uuid::new_v4(),
        source_project_id: "demo".into(),
        source_root: source.canonicalize().unwrap(),
        target_node_id: b.card.node_id,
        target_fingerprint: b.card.fingerprint.clone(),
        binding,
    };
    let review = origin_store.preview_outbound_input(&scope).unwrap();
    origin_store
        .confirm_outbound_input(&scope, review.review_id, &bytes)
        .unwrap();
    let lost = owner
        .post::<_, TaskRecord>("/local/tasks/submit", &submit)
        .await
        .unwrap_err();
    assert_eq!(lost.code, ErrorCode::PeerUnreachable);
    assert!(fault.lost.load(Ordering::Relaxed));
    assert_eq!(
        *fault.sent_offsets.lock().unwrap(),
        all_offsets[..=interrupted_part]
    );
    assert_eq!(fault.admissions.load(Ordering::Relaxed), 0);
    assert!(executor_store.tasks().unwrap().is_empty());
    let (saved, digest) = executor_store
        .staged_input_prefix(a.card.node_id, b.card.node_id, &scope.binding)
        .unwrap();
    assert_eq!(saved, durable_offset);
    assert_eq!(digest, hmesh_security::sha256_hex(&bytes[..saved]));

    a_stop.send(true).unwrap();
    a_server.await.unwrap().unwrap();
    drop(origin_store);
    let restarted_store = Store::open(&a.dir.join("state.sqlite3")).unwrap();
    let restarted_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("https://{}", restarted_listener.local_addr().unwrap());
    let (a_stop, a_server) = start(&a, &restarted_store, restarted_listener, None);
    let owner = Client::new(&a, &endpoint, &a.card.fingerprint, false, true).unwrap();
    let request = format!("/local/requests/{}", submit.request_id);
    let progress: Value = owner.get(&request).await.unwrap();
    assert_eq!(progress["observation"], "not_found_at_executor");
    assert_eq!(
        progress["input_transfer"],
        json!({"received_bytes":saved,"size_bytes":bytes.len()})
    );
    assert_eq!(fault.admissions.load(Ordering::Relaxed), 0);
    assert_eq!(
        *fault.sent_offsets.lock().unwrap(),
        all_offsets[..=interrupted_part]
    );

    let recover = format!("{request}/recover");
    if !final_ack {
        fault.report_wrong_prefix.store(true, Ordering::Relaxed);
        let progress: Value = owner.get(&request).await.unwrap();
        assert!(progress["input_transfer"].is_null());
        let error = owner
            .post::<_, TaskRecord>(&recover, &json!({}))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::TaskConflict);
        assert_eq!(fault.admissions.load(Ordering::Relaxed), 0);
        assert_eq!(
            *fault.sent_offsets.lock().unwrap(),
            all_offsets[..=interrupted_part]
        );
        fault.report_wrong_prefix.store(false, Ordering::Relaxed);
    }
    let receipt: TaskRecord = owner.post(&recover, &json!({})).await.unwrap();
    assert_eq!(receipt.task_id, id);
    assert_eq!(receipt.status, TaskStatus::PendingApproval);
    assert_eq!(receipt.last_attempt_id, None);
    assert_eq!(*fault.sent_offsets.lock().unwrap(), all_offsets);
    assert_eq!(
        executor_store
            .frozen_input_patch(a.card.node_id, b.card.node_id, &scope.binding)
            .unwrap(),
        bytes
    );
    let duplicate: TaskRecord = owner.post(&recover, &json!({})).await.unwrap();
    assert_eq!(duplicate.task_id, receipt.task_id);
    assert_eq!(duplicate.created_at, receipt.created_at);
    assert_eq!(fault.admissions.load(Ordering::Relaxed), 1);
    assert_eq!(executor_store.tasks().unwrap().len(), 1);
    assert_eq!(*fault.sent_offsets.lock().unwrap(), all_offsets);

    a_stop.send(true).unwrap();
    b_stop.send(true).unwrap();
    a_server.await.unwrap().unwrap();
    b_server.await.unwrap().unwrap();
}
