use hmesh_core::{Envelope, NodeConfig, TaskRecord, TaskStatus, TaskSubmit};
use hmesh_security::Instance;
use hmesh_store::Store;
use serde_json::{Value, json};
use std::{
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};
use uuid::Uuid;

const CLI: &str = env!("CARGO_BIN_EXE_hmesh");

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn cli(node: &Path, arguments: &[&str]) -> Value {
    let output = Command::new(CLI)
        .arg("--data-dir")
        .arg(node)
        .arg("--json")
        .args(arguments)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

async fn start(node: &Path) -> (Daemon, hmesh_transport::Client) {
    let mut daemon = Daemon(
        Command::new(CLI)
            .arg("--data-dir")
            .arg(node)
            .args(["daemon", "start"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let client = tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            assert!(
                daemon.0.try_wait().unwrap().is_none(),
                "Daemon failed to start"
            );
            if let Some(client) = hmesh_daemon::running(node).await {
                return client;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("Daemon did not become ready");
    (daemon, client)
}

async fn stop(mut daemon: Daemon, client: &hmesh_transport::Client) {
    client
        .post::<_, Value>("/local/stop", &json!({}))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            if let Some(exit) = daemon.0.try_wait().unwrap() {
                assert!(exit.success(), "Daemon exited with {exit}");
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("Daemon did not stop");
}

async fn task(client: &hmesh_transport::Client, id: Uuid) -> TaskRecord {
    client.get(&format!("/local/tasks/{id}")).await.unwrap()
}

#[tokio::test]
async fn admission_and_queue_stay_frozen_until_reviewed_build_resumes() {
    let root = tempfile::tempdir().unwrap();
    let node = root.path().join("node");
    let mut config = NodeConfig::default();
    config.node.listen_port = 0;
    let instance = Instance::init(&node, config).unwrap();
    let db = instance.dir.join("state.sqlite3");
    let store = Store::open(&db).unwrap();
    let enqueue = |approval| {
        let envelope = Envelope::new(
            Uuid::new_v4(),
            "task.submit",
            TaskSubmit::new(Uuid::new_v4(), "fixture", "test maintenance fence"),
        );
        store
            .admit(instance.card.node_id, &envelope, approval, 20)
            .unwrap()
            .task_id
    };
    let queued = enqueue(false);
    let pending = enqueue(true);
    drop(store);

    let saved = cli(&node, &["maintenance", "begin"]);
    let id = saved["maintenance"]["maintenance_id"].as_str().unwrap();
    let digest = saved["maintenance"]["build_sha256"].as_str().unwrap();
    let (daemon, client) = start(&node).await;
    let status: Value = client.get("/local/maintenance").await.unwrap();
    assert_eq!(status["phase"], "frozen");
    assert_eq!(status["build"]["sha256"], digest);
    assert_eq!(status["pid"], daemon.0.id());

    for path in [
        "/local/tasks/submit".to_owned(),
        format!("/local/tasks/{pending}/approve"),
        "/local/sessions".to_owned(),
        format!("/local/sessions/{pending}/prompt"),
    ] {
        let denial = client
            .post::<_, Value>(&path, &json!({}))
            .await
            .unwrap_err();
        assert_eq!(denial.code, hmesh_core::ErrorCode::TaskConflict);
        assert!(denial.message.contains("in maintenance"));
    }
    tokio::time::sleep(Duration::from_millis(320)).await;
    let waiting = task(&client, queued).await;
    assert_eq!(waiting.status, TaskStatus::Queued);
    assert_eq!(waiting.last_attempt_id, None);
    assert_eq!(
        task(&client, pending).await.status,
        TaskStatus::PendingApproval
    );
    stop(daemon, &client).await;

    let mut fence = Instance::load(&node).unwrap().config.maintenance.unwrap();
    let original = fence.build_sha256.replace("0".repeat(64));
    hmesh_daemon::maintenance::write_fence(&node, &fence).unwrap();
    let wrong_build = Command::new(CLI)
        .arg("--data-dir")
        .arg(&node)
        .args(["daemon", "start"])
        .output()
        .unwrap();
    assert!(!wrong_build.status.success());
    assert!(
        String::from_utf8_lossy(&wrong_build.stderr).contains("does not match the build selected"),
    );
    fence.build_sha256 = original;
    hmesh_daemon::maintenance::write_fence(&node, &fence).unwrap();

    let (daemon, client) = start(&node).await;
    let status: Value = client.get("/local/maintenance").await.unwrap();
    assert_eq!(status["maintenance"]["maintenance_id"], id);
    assert_eq!(status["phase"], "frozen");
    assert_eq!(task(&client, queued).await.last_attempt_id, None);
    let stale = json!({"maintenance_id":id,"build_sha256":"0".repeat(64)});
    assert!(
        client
            .post::<_, Value>("/local/maintenance/resume", &stale)
            .await
            .is_err()
    );

    let resume = json!({"maintenance_id":id,"build_sha256":digest});
    let open: Value = client
        .post("/local/maintenance/resume", &resume)
        .await
        .unwrap();
    assert_eq!(open["phase"], "open");
    let after = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let observed = task(&client, queued).await;
            if observed.status.is_terminal() {
                return observed;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap();
    // No agent was configured. A single failed attempt demonstrates that
    // normal scheduling resumed without requiring a real model or runner.
    assert_eq!(after.status, TaskStatus::Failed);
    assert!(after.last_attempt_id.is_some());
    let attempts: i64 = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT count(*) FROM task_attempts WHERE task_id=?1",
            [queued.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(attempts, 1);
    assert_eq!(
        task(&client, pending).await.status,
        TaskStatus::PendingApproval
    );

    let status: Value = client
        .post("/local/maintenance/begin", &json!({}))
        .await
        .unwrap();
    assert_eq!(status["phase"], "frozen");
    assert_ne!(status["maintenance"]["maintenance_id"], id);
    assert!(
        client
            .post::<_, Value>("/local/maintenance/resume", &resume)
            .await
            .is_err()
    );
    stop(daemon, &client).await;
}
