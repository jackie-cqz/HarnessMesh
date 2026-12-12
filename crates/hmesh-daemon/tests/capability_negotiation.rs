//! Exercise a mixed peer contract over pinned mutual TLS. The older peer
//! records any protected command it was sent, even on an unavailable route.
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{StatusCode, Uri},
    response::IntoResponse,
    routing::{get, post},
};
use hmesh_core::{
    input_patch::{InputPatch, OutboundInputScope, PatchBinding},
    sessions::{SessionTurnRequest, SessionTurnTarget},
    *,
};
use hmesh_daemon::{AppState, RemoteTask};
use hmesh_security::Instance;
use hmesh_store::{OutboundRequestKind, Store};
use hmesh_transport::{Client, serve};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tokio::{net::TcpListener, sync::watch};
use uuid::Uuid;

struct OlderPeer {
    node: Uuid,
    advertisement: Mutex<Option<Value>>,
    record: Mutex<Option<TaskRecord>>,
    submits: AtomicUsize,
    preflights: AtomicUsize,
    protected_calls: AtomicUsize,
}

async fn advertised(State(old): State<Arc<OlderPeer>>) -> impl IntoResponse {
    match old.advertisement.lock().unwrap().clone() {
        Some(data) => Json(data).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn submit(
    State(old): State<Arc<OlderPeer>>,
    Json(envelope): Json<Envelope<TaskSubmit>>,
) -> Json<TaskRecord> {
    old.submits.fetch_add(1, Ordering::Relaxed);
    let task = TaskRecord {
        task_id: envelope.payload.task_id,
        origin_node_id: envelope.sender_node_id,
        target_node_id: old.node,
        agent_id: envelope.payload.target_agent_id,
        project_id: envelope.payload.project_id.clone(),
        status: TaskStatus::PendingApproval,
        created_at: now(),
        updated_at: now(),
        last_attempt_id: None,
        request: envelope.payload,
        error: None,
    };
    *old.record.lock().unwrap() = Some(task.clone());
    Json(task)
}

async fn read(State(old): State<Arc<OlderPeer>>, Path(id): Path<Uuid>) -> impl IntoResponse {
    match old
        .record
        .lock()
        .unwrap()
        .as_ref()
        .filter(|task| task.task_id == id)
        .cloned()
    {
        Some(task) => Json(task).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": MeshError::new(ErrorCode::TaskUnknown, "unknown task")})),
        )
            .into_response(),
    }
}

async fn preflight(
    State(old): State<Arc<OlderPeer>>,
    uri: Uri,
    Json(envelope): Json<Envelope<TaskSubmit>>,
) -> Json<Value> {
    assert_eq!(
        uri.query(),
        None,
        "optional new query fields must be stripped for old peers"
    );
    assert!(envelope.payload.git_version.is_none());
    old.preflights.fetch_add(1, Ordering::Relaxed);
    Json(
        json!({"ready":true,"agent_id":envelope.payload.target_agent_id,"project_id":envelope.payload.project_id,"requires_approval":true,"configuration_sha256":null,"checks":[],"observed_at":now()}),
    )
}

async fn protected(State(old): State<Arc<OlderPeer>>) -> StatusCode {
    old.protected_calls.fetch_add(1, Ordering::Relaxed);
    StatusCode::NOT_FOUND
}

async fn unknown_turn() -> impl IntoResponse {
    (
        StatusCode::NOT_FOUND,
        Json(json!({"error":MeshError::new(ErrorCode::TaskUnknown, "unknown session request")})),
    )
}

async fn listener(instance: &mut Instance) -> TcpListener {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    instance.card.endpoint = format!("https://{}", socket.local_addr().unwrap());
    socket
}

#[tokio::test]
async fn older_peers_keep_basic_workflows_without_receiving_new_operations() {
    let root = tempfile::tempdir().unwrap();
    let mut a = Instance::init(&root.path().join("current"), NodeConfig::default()).unwrap();
    let mut b = Instance::init(&root.path().join("old"), NodeConfig::default()).unwrap();
    let a_socket = listener(&mut a).await;
    let b_socket = listener(&mut b).await;
    let (a, b) = (Arc::new(a), Arc::new(b));
    let (a_store, b_store) = (
        Store::open(&a.dir.join("state.sqlite3")).unwrap(),
        Store::open(&b.dir.join("state.sqlite3")).unwrap(),
    );
    a_store.trust_peer(&b.card).unwrap();
    b_store.trust_peer(&a.card).unwrap();
    a_store.set_native_discovery(b.card.node_id, true).unwrap();
    let old = Arc::new(OlderPeer {
        node: b.card.node_id,
        advertisement: Mutex::new(None),
        record: Mutex::new(None),
        submits: AtomicUsize::new(0),
        preflights: AtomicUsize::new(0),
        protected_calls: AtomicUsize::new(0),
    });
    let old_app = Router::new()
        .route("/hmesh/v1/capabilities", get(advertised))
        .route("/hmesh/v1/tasks", post(submit))
        .route("/hmesh/v1/tasks/{id}", get(read))
        .route("/hmesh/v1/tasks/preflight", post(preflight))
        .route("/hmesh/v1/input-patches/chunk", post(protected))
        .route("/hmesh/v1/input-patches/cursor", post(protected))
        .route("/hmesh/v1/session-requests", post(protected))
        .route("/hmesh/v1/session-requests/{id}", get(unknown_turn))
        .route("/hmesh/v1/session-directory/{id}/prompt", post(protected))
        .route("/hmesh/v1/tasks/{id}/delivery", get(protected))
        .route("/hmesh/v1/progress", get(protected))
        .route("/hmesh/v1/progress/scoped", get(protected))
        .route("/hmesh/v1/agent-network/candidates", post(protected))
        .with_state(old.clone());
    let (stop, receiving) = watch::channel(false);
    let tls_a = {
        let a = a.clone();
        let store = a_store.clone();
        Arc::new(move || a.server_config(&store.peers()?))
    };
    let tls_b = {
        let b = b.clone();
        Arc::new(move || b.server_config(&b_store.peers()?))
    };
    let a_server = tokio::spawn(serve(
        a_socket,
        hmesh_daemon::router(AppState::load(a.clone(), a_store.clone(), stop.clone()).unwrap()),
        tls_a,
        receiving,
    ));
    let b_server = tokio::spawn(serve(b_socket, old_app, tls_b, stop.subscribe()));
    let owner = Client::new(&a, &a.card.endpoint, &a.card.fingerprint, false, true).unwrap();
    let paired = Client::new(&b, &a.card.endpoint, &a.card.fingerprint, false, false).unwrap();
    let incoming: Value = paired.get("/hmesh/v1/capabilities").await.unwrap();
    assert_eq!(incoming["node_id"], json!(a.card.node_id));
    assert!(
        incoming["features"]
            .as_array()
            .unwrap()
            .contains(&json!("task-git-input-v1"))
    );
    let readonly = Client::new(&b, &a.card.endpoint, &a.card.fingerprint, true, false).unwrap();
    assert_eq!(
        readonly
            .get::<Value>("/hmesh/v1/capabilities")
            .await
            .unwrap_err()
            .code,
        ErrorCode::Unauthenticated
    );
    let peer_path = format!("/local/peers/{}/capabilities", b.card.node_id);
    let report: Value = owner.get(&peer_path).await.unwrap();
    assert_eq!(report["status"], "legacy");
    let lookup: Value = owner
        .post(
            "/local/agent-network/candidates",
            &json!({"operation":"session","project_ref":"demo"}),
        )
        .await
        .unwrap();
    let legacy = lookup["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["node_id"] == json!(b.card.node_id))
        .unwrap();
    assert_eq!(legacy["status"], "unknown");
    assert_eq!(legacy["candidates"], json!([]));
    assert_eq!(old.protected_calls.load(Ordering::Relaxed), 0);
    let agent = Uuid::new_v4();
    let ordinary = RemoteTask {
        peer_id: b.card.node_id,
        request_id: Uuid::new_v4(),
        task: TaskSubmit::new(agent, "demo", "ordinary fixture"),
    };
    let report: Value = owner
        .post(
            "/local/tasks/preflight?observe_git=true&observe_delivery=true",
            &ordinary,
        )
        .await
        .unwrap();
    assert_eq!(report["ready"], true);
    assert!(report.get("git_version").is_none() && report.get("exportable_artifacts").is_none());
    let accepted: TaskRecord = owner.post("/local/tasks/submit", &ordinary).await.unwrap();
    assert_eq!(accepted.task_id, ordinary.task.task_id);

    let mut replacement = TaskSubmit::new(agent, "demo", "replacement fixture");
    replacement.replaces_request_id = Some(ordinary.request_id);
    replacement.requires_approval = true;
    let replacement = RemoteTask {
        peer_id: b.card.node_id,
        request_id: replacement.task_id,
        task: replacement,
    };
    let report: Value = owner
        .post("/local/tasks/preflight", &replacement)
        .await
        .unwrap();
    assert_eq!(report["checks"][0]["code"], "PEER_CAPABILITY_REQUIRED");
    assert_eq!(
        owner
            .post::<_, Value>("/local/tasks/submit", &replacement)
            .await
            .unwrap_err()
            .code,
        ErrorCode::UnsupportedVersion
    );

    let mut guarded = TaskSubmit::new(agent, "demo", "private versioned input");
    let base = "a".repeat(40);
    let bytes = b"fixture patch bytes";
    let patch = InputPatch {
        base_commit: base.clone(),
        paths: vec!["draft.txt".into()],
        sha256: hmesh_security::sha256_hex(bytes),
        size_bytes: bytes.len(),
    };
    guarded.git_version = Some(GitVersionRequirement::Pinned { commit: base });
    guarded.input_patch = Some(patch.clone());
    guarded.requires_approval = true;
    let binding = PatchBinding {
        task_id: guarded.task_id,
        agent_id: agent,
        project_id: "demo".into(),
        patch,
    };
    let guarded = RemoteTask {
        peer_id: b.card.node_id,
        request_id: Uuid::new_v4(),
        task: guarded,
    };
    let scope = OutboundInputScope {
        request_id: guarded.request_id,
        sender_node_id: a.card.node_id,
        source_agent_id: Uuid::new_v4(),
        source_project_id: "fixture".into(),
        source_root: root.path().canonicalize().unwrap(),
        target_node_id: b.card.node_id,
        target_fingerprint: b.card.fingerprint.clone(),
        binding,
    };
    let review = a_store.preview_outbound_input(&scope).unwrap();
    a_store
        .confirm_outbound_input(&scope, review.review_id, bytes)
        .unwrap();
    let report: Value = owner
        .post("/local/tasks/preflight", &guarded)
        .await
        .unwrap();
    assert_eq!(report["checks"][0]["code"], "PEER_CAPABILITY_REQUIRED");
    assert_eq!(
        owner
            .post::<_, Value>("/local/tasks/submit", &guarded)
            .await
            .unwrap_err()
            .code,
        ErrorCode::UnsupportedVersion
    );

    let turn = SessionTurnRequest {
        request_id: Uuid::new_v4(),
        node_id: b.card.node_id,
        target: SessionTurnTarget::Open {
            agent_id: agent,
            project_id: None,
        },
        message: "private session text".into(),
        expected_ledger: None,
        origin_authorization: None,
    };
    assert_eq!(
        owner
            .post::<_, Value>("/local/session-requests", &turn)
            .await
            .unwrap_err()
            .code,
        ErrorCode::UnsupportedVersion
    );
    assert_eq!(
        owner
            .post::<_, Value>(
                &format!(
                    "/local/session-directory/{}/{}/prompt",
                    b.card.node_id,
                    Uuid::new_v4()
                ),
                &json!({"message":"private append"})
            )
            .await
            .unwrap_err()
            .code,
        ErrorCode::UnsupportedVersion
    );
    assert_eq!(
        owner
            .get::<Value>(&format!(
                "/local/requests/{}/artifacts",
                ordinary.request_id
            ))
            .await
            .unwrap_err()
            .code,
        ErrorCode::UnsupportedVersion
    );
    let progress: Value = owner.get("/local/progress").await.unwrap();
    assert_eq!(progress["peers"][0]["status"], "unsupported");

    *old.advertisement.lock().unwrap() = Some(
        json!({"node_id":b.card.node_id,"daemon_version":"test","features":["task-git-version-v1"]}),
    );
    let missing = owner
        .post::<_, Value>("/local/tasks/submit", &guarded)
        .await
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::UnsupportedVersion);
    assert!(missing.message.ends_with("task-git-input-v1"));
    *old.advertisement.lock().unwrap() = Some(
        json!({"node_id":a.card.node_id,"daemon_version":"test","features":["session-requests-v1"]}),
    );
    assert_eq!(
        owner
            .post::<_, Value>("/local/session-requests", &turn)
            .await
            .unwrap_err()
            .code,
        ErrorCode::TaskConflict
    );
    assert_eq!(old.protected_calls.load(Ordering::Relaxed), 0);
    assert_eq!(old.preflights.load(Ordering::Relaxed), 1);

    // A known accepted task disappearing after executor restore is ambiguous.
    *old.record.lock().unwrap() = None;
    let receipt_path = format!("/local/requests/{}", ordinary.request_id);
    let receipt: Value = owner.get(&receipt_path).await.unwrap();
    assert_eq!(receipt["observation"], "result_unconfirmed");
    assert_eq!(
        owner
            .post::<_, Value>(&format!("{receipt_path}/recover"), &json!({}))
            .await
            .unwrap_err()
            .code,
        ErrorCode::TaskConflict
    );
    assert_eq!(
        owner
            .post::<_, Value>("/local/tasks/submit", &ordinary)
            .await
            .unwrap_err()
            .code,
        ErrorCode::TaskConflict
    );
    assert_eq!(old.submits.load(Ordering::Relaxed), 1);

    // An older peer can echo the expected ledger in its advertisement but
    // cannot prove its separate missing receipt came from that same ledger.
    let ledger = Uuid::new_v4();
    *old.advertisement.lock().unwrap() = Some(json!({
        "node_id":b.card.node_id,"daemon_version":"test",
        "features":["session-requests-v1","execution-ledger-v1"],"execution_ledger":ledger,
    }));
    let unacknowledged = RemoteTask {
        peer_id: b.card.node_id,
        request_id: Uuid::new_v4(),
        task: TaskSubmit::new(agent, "demo", "previously attempted on v1 peer"),
    };
    let mut envelope = Envelope::new(a.card.node_id, "task.submit", unacknowledged.task.clone());
    envelope.request_id = unacknowledged.request_id;
    a_store
        .remember_outbound(b.card.node_id, &envelope)
        .unwrap();
    a_store.remember_session_request(&turn).unwrap();
    for (kind, id) in [
        (OutboundRequestKind::Task, unacknowledged.request_id),
        (OutboundRequestKind::Session, turn.request_id),
    ] {
        assert!(
            a_store
                .reserve_first_dispatch(kind, id, b.card.node_id, Some(ledger))
                .unwrap()
        );
    }
    let task_path = format!("/local/requests/{}", unacknowledged.request_id);
    let missing: Value = owner.get(&task_path).await.unwrap();
    assert_eq!(missing["observation"], "result_unconfirmed");
    let missing: Value = owner
        .get(&format!("/local/session-requests/{}", turn.request_id))
        .await
        .unwrap();
    assert_eq!(missing["observation"], "result_unconfirmed");
    assert_eq!(
        owner
            .post::<_, Value>(&format!("{task_path}/recover"), &json!({}))
            .await
            .unwrap_err()
            .code,
        ErrorCode::TaskConflict
    );
    assert_eq!(
        owner
            .post::<_, Value>("/local/tasks/submit", &unacknowledged)
            .await
            .unwrap_err()
            .code,
        ErrorCode::TaskConflict
    );
    let retry: Value = owner.post("/local/session-requests", &turn).await.unwrap();
    assert_eq!(retry["observation"], "result_unconfirmed");
    assert_eq!(old.submits.load(Ordering::Relaxed), 1);
    assert_eq!(old.protected_calls.load(Ordering::Relaxed), 0);

    stop.send(true).unwrap();
    a_server.await.unwrap().unwrap();
    b_server.await.unwrap().unwrap();
}
