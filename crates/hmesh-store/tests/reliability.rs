use hmesh_core::*;
use hmesh_store::{SnapshotEntry, Store};
use serde_json::json;
use std::time::{Duration, Instant};
use uuid::Uuid;
fn request(project: &str, agent: Uuid) -> Envelope<TaskSubmit> {
    Envelope::new(
        Uuid::new_v4(),
        "task.submit",
        TaskSubmit::new(agent, project, "explicit fixture only"),
    )
}
fn agent(store: &Store, project: &str, root: &std::path::Path) -> Uuid {
    let id = Uuid::new_v4();
    let config:AgentConfig=serde_json::from_value(json!({"agent":{"name":format!("agent-{id}"),"harness":"pi","project_id":project},"project":{"root":root,"allowed_tools":["read"]},"adapter":{"executable":std::env::current_exe().unwrap(),"model":"fixture","provider":"fixture"}})).unwrap();
    let card:AgentCard=serde_json::from_value(json!({"agent_id":id,"node_id":Uuid::new_v4(),"name":config.agent.name,"harness":"pi","project_ids":[project],"availability":"fixture","capabilities":[],"probe":{"installed":true,"version":"fixture","version_supported":true,"protocol_probe":"fixture","authentication":"fixture","managed_run":"fixture","streaming":"fixture","cancel":"fixture","session_resume":"fixture","unavailable_reason":null}})).unwrap();
    store.register_agent(&card, &config).unwrap();
    id
}

#[test]
fn native_directory_filters_actual_ownership_and_never_takes_over_a_legacy_session() {
    use hmesh_core::native_delegation::OriginAuthorization;
    use hmesh_core::sessions::{SessionDirectoryQuery, SessionRecord};
    use hmesh_store::TurnRequestAdmission;

    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("node")).unwrap();
    let agent = agent(&store, "fixture", temp.path());
    let sender = Uuid::new_v4();
    let executor = Uuid::new_v4();
    let profile = Uuid::new_v4();
    let other = Uuid::new_v4();
    let fixture_session = || -> SessionRecord {
        serde_json::from_value(json!({
            "session_id":Uuid::new_v4(),"node_id":executor,"agent_id":agent,"agent_name":"fixture",
            "project_id":"fixture","origin":{"node_id":sender,"kind":"agent","root_node_id":sender},
            "approver":"local","status":"running","title":"fixture","turns":0,
            "active_turn_id":Uuid::new_v4(),"created_at":now(),"updated_at":now()
        }))
        .unwrap()
    };
    let native = fixture_session();
    let legacy = fixture_session();
    store.create_session(&legacy).unwrap();
    store.set_native_receiver(agent, true).unwrap();
    for source in [profile, other] {
        store
            .set_native_receiver_grant(sender, source, agent, "fixture", None, true)
            .unwrap();
    }
    let admit = |session: &SessionRecord, create| {
        store
            .admit_session_turn_with_grant(
                session,
                create,
                TurnRequestAdmission {
                    sender,
                    request: Uuid::new_v4(),
                    digest: "fixture",
                    epoch: None,
                    origin_authorization: Some(OriginAuthorization {
                        profile_id: profile,
                        generation: 0,
                    }),
                    expected_default_project: None,
                    parent_turn: None,
                },
                &[],
            )
            .unwrap();
    };
    admit(&native, true);
    admit(&legacy, false);
    assert_eq!(
        store.native_session_owner(native.session_id).unwrap(),
        Some(profile)
    );
    assert_eq!(store.native_session_owner(legacy.session_id).unwrap(), None);

    let ids = |origin, source| {
        store
            .session_directory(&SessionDirectoryQuery::default(), origin, &[], source)
            .unwrap()
            .into_iter()
            .map(|session| session.session_id)
            .collect::<std::collections::BTreeSet<_>>()
    };
    assert_eq!(
        ids(Some(sender), Some((sender, profile))),
        [native.session_id, legacy.session_id].into()
    );
    assert_eq!(
        ids(None, Some((sender, profile))),
        [native.session_id].into()
    );
    assert_eq!(
        ids(Some(sender), Some((sender, other))),
        [legacy.session_id].into()
    );
    assert_eq!(ids(Some(sender), None), [legacy.session_id].into());
    store
        .set_native_receiver_grant(sender, profile, agent, "fixture", None, false)
        .unwrap();
    assert!(ids(Some(sender), Some((sender, profile))).is_empty());
}

#[test]
fn expired_snapshot_does_not_reopen_when_a_pre_purge_backup_is_restored() {
    let temp = tempfile::tempdir().unwrap();
    let db_path = temp.path().join("live");
    let store = Store::open(&db_path).unwrap().with_artifact_retention(60);
    let executor = Uuid::new_v4();
    let envelope = request("fixture", agent(&store, "fixture", temp.path()));
    let task = store.admit(executor, &envelope, false, 20).unwrap();
    let attempt = store
        .claim_next()
        .unwrap()
        .unwrap()
        .last_attempt_id
        .unwrap();
    let body = br#"{"status":"ok"}"#;
    store
        .complete_with_artifacts(
            task.task_id,
            attempt,
            "digest",
            &[SnapshotEntry {
                name: "out.json".into(),
                bytes: Some(body.to_vec()),
                error: None,
            }],
        )
        .unwrap();
    let captured = store.artifact_set(task.task_id).unwrap().unwrap();
    assert_eq!(captured.expires_at, Some(captured.captured_at + 60));
    let evidence = json!({"task_id":task.task_id,"attempt_id":attempt,"passed":true});
    store.record_verification(task.task_id, &evidence).unwrap();
    let expired_at = now() - 1;
    let backup = temp.path().join("older-backup");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute(
        "UPDATE artifact_sets SET created_at=?1,expires_at=?2 WHERE task_id=?3",
        rusqlite::params![expired_at - 60, expired_at, task.task_id.to_string()],
    )
    .unwrap();
    conn.execute("VACUUM INTO ?1", [backup.to_str().unwrap()])
        .unwrap();
    let chunk = store
        .artifact_chunk(task.task_id, attempt, "out.json", 0)
        .unwrap()
        .unwrap();
    assert_eq!(chunk.error.as_deref(), Some("expired"));
    assert!(chunk.bytes.is_none());
    Store::prepare_restored_state(&backup).unwrap();
    let restored = Store::open(&backup).unwrap();
    let set = restored.artifact_set(task.task_id).unwrap().unwrap();
    assert_eq!(
        (set.attempt_id, set.expires_at),
        (attempt, Some(expired_at))
    );
    assert_eq!(set.entries[0].error.as_deref(), Some("expired"));
    assert_eq!(
        set.entries[0].sha256,
        Some(hmesh_security::sha256_hex(body))
    );
    assert_eq!(set.entries[0].size_bytes, Some(body.len()));
    assert!(set.entries[0].bytes.is_none());
    assert_eq!(
        restored.verifications(task.task_id).unwrap(),
        vec![evidence]
    );
    assert_eq!(restored.attempt_count(task.task_id).unwrap(), 1);
}

#[test]
fn old_dsh_verification_never_advertises_acp_until_explicit_update() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("node.sqlite3");
    let store = Store::open(&db).unwrap();
    let id = agent(&store, "project", temp.path());
    let (mut card, mut config) = store.agent(id).unwrap();
    card.harness = HarnessKind::Dsh;
    card.availability = "idle".into();
    card.probe.managed_run = "passed".into();
    card.probe.protocol_probe = "passed_real_run".into();
    config.agent.harness = HarnessKind::Dsh;
    let historical_config = serde_json::to_string(&config).unwrap();
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection
        .execute(
            "UPDATE agents SET card_json=?1, config_json=?2 WHERE agent_id=?3",
            rusqlite::params![
                serde_json::to_string(&card).unwrap(),
                historical_config,
                id.to_string()
            ],
        )
        .unwrap();
    assert!(!store.agent(id).unwrap().0.probe.version_supported);
    let old = store.agents().unwrap().pop().unwrap();
    assert_eq!(old.probe.protocol_probe, "legacy_dsh_headless");
    assert_eq!(old.probe.managed_run, "passed");
    let stored: String = connection
        .query_row(
            "SELECT config_json FROM agents WHERE agent_id=?1",
            [id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored, historical_config);
    config.prepare_registration().unwrap();
    card.probe.protocol_probe = "acp_initialize_passed".into();
    card.probe.managed_run = "not_checked".into();
    store.replace_agent(&card, &config).unwrap();
    let (updated, stored) = Store::open(&db).unwrap().agent(id).unwrap();
    assert!(updated.probe.version_supported);
    assert_eq!(stored.adapter.args, ["--profile", "acp"]);
}
#[test]
fn completion_snapshot_is_attempt_bound_sealed_and_atomic_on_write_failure() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("db");
    let store = Store::open(&path).unwrap();
    let agent = agent(&store, "one", temp.path());
    let task = store
        .admit(Uuid::new_v4(), &request("one", agent), false, 20)
        .unwrap();
    let active = store.claim_next().unwrap().unwrap();
    let entry = SnapshotEntry {
        name: "out/result.json".into(),
        bytes: Some(br#"{"status":"ok"}"#.to_vec()),
        error: None,
    };
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TRIGGER fail_snapshot BEFORE INSERT ON artifact_snapshots BEGIN SELECT RAISE(ABORT,'injected write failure'); END;").unwrap();
    assert!(
        store
            .complete_with_artifacts(
                task.task_id,
                active.last_attempt_id.unwrap(),
                "captured-config",
                &[entry]
            )
            .is_err()
    );
    assert_eq!(
        store.task(task.task_id).unwrap().status,
        TaskStatus::Running
    );
    assert!(store.artifact_set(task.task_id).unwrap().is_none());
    db.execute_batch("DROP TRIGGER fail_snapshot").unwrap();
    let entry = SnapshotEntry {
        name: "out/result.json".into(),
        bytes: Some(b"original bytes".to_vec()),
        error: None,
    };
    store
        .complete_with_artifacts(
            task.task_id,
            active.last_attempt_id.unwrap(),
            "captured-config",
            &[entry],
        )
        .unwrap();
    assert!(
        store
            .complete_with_artifacts(task.task_id, Uuid::new_v4(), "changed", &[])
            .is_err()
    );
    drop(store);
    let store = Store::open(&path).unwrap();
    let snapshot = store.artifact_set(task.task_id).unwrap().unwrap();
    assert_eq!(snapshot.attempt_id, active.last_attempt_id.unwrap());
    assert_eq!(snapshot.configuration_sha256, "captured-config");
    assert_eq!(
        snapshot.entries[0].bytes.as_deref(),
        Some(b"original bytes".as_slice())
    );
}
#[test]
fn scoped_admission_is_atomic_and_duplicates_still_resolve_at_capacity() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("db");
    drop(Store::open(&path).unwrap());
    let id = Uuid::new_v4();
    let mut limits = RuntimeOptions {
        max_queue_depth: 100,
        ..Default::default()
    };
    limits.project_limits.insert(
        "one".into(),
        QueueLimits {
            max_queue_depth: 2,
            ..Default::default()
        },
    );
    let requests: Vec<_> = (0..16).map(|_| request("one", id)).collect();
    let threads: Vec<_> = requests
        .iter()
        .cloned()
        .map(|r| {
            let path = path.clone();
            let limits = limits.clone();
            std::thread::spawn(move || {
                Store::open(&path)
                    .unwrap()
                    .admit_with_limits(Uuid::new_v4(), &r, true, &limits)
                    .ok()
                    .map(|_| r)
            })
        })
        .collect();
    let admitted: Vec<_> = threads
        .into_iter()
        .filter_map(|t| t.join().unwrap())
        .collect();
    assert_eq!(admitted.len(), 2);
    let store = Store::open(&path).unwrap();
    assert!(
        store
            .admit_with_limits(Uuid::new_v4(), &admitted[0], true, &limits)
            .is_ok()
    );
    assert_eq!(store.tasks().unwrap().len(), 2);
}
#[test]
fn round_robin_projects_and_shared_directory_exclusion_survive_reopen() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("db");
    let store = Store::open(&path).unwrap();
    let a = agent(&store, "a", temp.path());
    let b = agent(&store, "b", temp.path());
    for _ in 0..3 {
        store
            .admit(Uuid::new_v4(), &request("a", a), false, 20)
            .unwrap();
    }
    store
        .admit(Uuid::new_v4(), &request("b", b), false, 20)
        .unwrap();
    let limits = RuntimeOptions {
        max_concurrent_runs: 2,
        ..Default::default()
    };
    let first = store.claim_next_with_limits(&limits).unwrap().unwrap();
    assert!(store.claim_next_with_limits(&limits).unwrap().is_none());
    assert!(
        store.queue_status(&limits).unwrap()["waiting"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["reason"] == "shared_workspace")
    );
    store
        .transition(first.task_id, TaskStatus::Failed, None)
        .unwrap();
    drop(store);
    let store = Store::open(&path).unwrap();
    let second = store.claim_next_with_limits(&limits).unwrap().unwrap();
    assert_ne!(first.project_id, second.project_id);
}

#[test]
fn recovery_retains_original_workspace_and_releases_only_the_matched_attempt() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("db");
    let original = temp.path().join("original");
    let moved = temp.path().join("moved");
    std::fs::create_dir(&original).unwrap();
    std::fs::create_dir(&moved).unwrap();
    #[cfg(unix)]
    let alias = {
        let alias = temp.path().join("alias");
        std::os::unix::fs::symlink(&original, &alias).unwrap();
        alias
    };
    #[cfg(not(unix))]
    let alias = original.join(".");
    let store = Store::open(&db).unwrap();
    let a = agent(&store, "a", &original);
    let b = agent(&store, "b", &alias);
    let limits = RuntimeOptions {
        max_concurrent_runs: 2,
        ..Default::default()
    };
    let first = store
        .admit(Uuid::new_v4(), &request("a", a), false, 20)
        .unwrap();
    let running = store.claim_next_with_limits(&limits).unwrap().unwrap();
    let attempt = running.last_attempt_id.unwrap();
    assert!(
        store
            .workspace_process_starting(attempt, &store.agent(a).unwrap().1)
            .unwrap()
    );
    store.record_pid(attempt, 123).unwrap();
    let (_, mut configuration) = store.agent(a).unwrap();
    configuration.project.root = moved;
    assert!(
        store
            .assert_workspace_lease(&running, &configuration)
            .is_err()
    );
    let waiting = store
        .admit(Uuid::new_v4(), &request("b", b), false, 20)
        .unwrap();
    assert!(store.claim_next_with_limits(&limits).unwrap().is_none());
    assert!(
        store
            .release_reviewed_workspace(first.task_id, attempt)
            .is_err()
    );
    drop(store);
    let store = Store::open(&db).unwrap();
    assert_eq!(store.recover_interrupted().unwrap(), 1);
    assert_eq!(
        store.task(first.task_id).unwrap().status,
        TaskStatus::Unknown
    );
    assert!(store.claim_next_with_limits(&limits).unwrap().is_none());
    let blocked = &store.queue_status(&limits).unwrap()["waiting"][0];
    assert_eq!(blocked["reason"], "workspace_recovery");
    assert_eq!(blocked["workspace_blocker"]["attempt_id"], json!(attempt));
    assert!(
        store
            .release_reviewed_workspace(first.task_id, Uuid::new_v4())
            .is_err()
    );
    store
        .release_reviewed_workspace(first.task_id, attempt)
        .unwrap();
    assert_eq!(
        store
            .claim_next_with_limits(&limits)
            .unwrap()
            .unwrap()
            .task_id,
        waiting.task_id
    );
    assert_eq!(store.attempt_count(first.task_id).unwrap(), 1);
}

#[test]
fn isolated_attempts_share_a_repo_and_confirmed_stops_release_workspace_even_on_unknown() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("db")).unwrap();
    let first = agent(&store, "first", temp.path());
    let second = agent(&store, "second", temp.path());
    let limits = RuntimeOptions {
        max_concurrent_runs: 2,
        ..Default::default()
    };
    for (project, agent) in [("first", first), ("second", second)] {
        let mut task = request(project, agent);
        task.payload.git_version = Some(GitVersionRequirement::Pinned {
            commit: "a".repeat(40),
        });
        store.admit(Uuid::new_v4(), &task, false, 20).unwrap();
    }
    let a = store.claim_next_with_limits(&limits).unwrap().unwrap();
    let b = store.claim_next_with_limits(&limits).unwrap().unwrap();
    assert_ne!(a.last_attempt_id, b.last_attempt_id);
    assert!(
        store
            .workspace_leases()
            .unwrap()
            .iter()
            .all(|lease| lease.mode == "isolated")
    );
    let attempt = a.last_attempt_id.unwrap();
    assert!(
        store
            .workspace_process_starting(attempt, &store.agent(a.agent_id).unwrap().1)
            .unwrap()
    );
    store.workspace_process_stopped(attempt).unwrap();
    store
        .transition(a.task_id, TaskStatus::Unknown, None)
        .unwrap();
    assert!(store.workspace_lease(a.task_id).unwrap().is_none());
}
#[test]
fn migration_failure_rolls_back_entire_new_schema_and_can_be_retried() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("db");
    let db = rusqlite::Connection::open(&path).unwrap();
    for sql in [
        include_str!("../migrations/001_initial.sql"),
        include_str!("../migrations/002_outbound.sql"),
        include_str!("../migrations/003_tool_submissions.sql"),
        include_str!("../migrations/004_managed.sql"),
        include_str!("../migrations/005_lifecycle.sql"),
        include_str!("../migrations/006_observation.sql"),
    ] {
        db.execute_batch(sql).unwrap();
    }
    db.execute_batch("CREATE TABLE artifact_snapshots (sentinel TEXT); INSERT INTO artifact_snapshots VALUES('preserve');").unwrap();
    assert!(Store::open(&path).is_err());
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        6
    );
    assert!(
        !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='artifact_sets')",
            [],
            |r| r.get::<_, bool>(0)
        )
        .unwrap()
    );
    assert_eq!(
        db.query_row("SELECT sentinel FROM artifact_snapshots", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "preserve"
    );
    db.execute_batch("DROP TABLE artifact_snapshots").unwrap();
    assert!(Store::open(&path).is_ok());
}
#[test]
fn schema_13_upgrade_rolls_back_all_new_tables_if_receipt_migration_fails() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("legacy");
    let db = rusqlite::Connection::open(&path).unwrap();
    for sql in [
        include_str!("../migrations/001_initial.sql"),
        include_str!("../migrations/002_outbound.sql"),
        include_str!("../migrations/003_tool_submissions.sql"),
        include_str!("../migrations/004_managed.sql"),
        include_str!("../migrations/005_lifecycle.sql"),
        include_str!("../migrations/006_observation.sql"),
        include_str!("../migrations/007_reliability.sql"),
        include_str!("../migrations/008_development.sql"),
        include_str!("../migrations/009_sessions.sql"),
        include_str!("../migrations/010_projects.sql"),
        include_str!("../migrations/011_peer_addresses.sql"),
        include_str!("../migrations/012_peer_finding.sql"),
        include_str!("../migrations/013_progress.sql"),
    ] {
        db.execute_batch(sql).unwrap();
    }
    db.execute_batch("CREATE TABLE session_turn_requests (sentinel TEXT); INSERT INTO session_turn_requests VALUES('preserve');").unwrap();
    assert!(Store::open(&path).is_err());
    let version = || {
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(version(), 13);
    let new_tables = || {
        db.query_row("SELECT count(*) FROM sqlite_master WHERE name IN ('input_patches','workspace_leases','outbound_session_requests')",[],|r| r.get::<_,i64>(0)).unwrap()
    };
    assert_eq!(new_tables(), 0);
    assert_eq!(
        db.query_row("SELECT sentinel FROM session_turn_requests", [], |r| r
            .get::<_, String>(
            0
        ))
        .unwrap(),
        "preserve"
    );
    db.execute_batch("DROP TABLE session_turn_requests")
        .unwrap();
    assert!(Store::open(&path).is_ok());
    assert_eq!(version(), hmesh_store::SCHEMA_VERSION);
    assert_eq!(new_tables(), 3);
}

#[test]
fn concurrent_claim_cancel_load_keeps_one_attempt_and_contiguous_history() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("db");
    let store = Store::open(&path).unwrap();
    let limits = RuntimeOptions {
        max_concurrent_runs: 4,
        max_queue_depth: 100,
        ..Default::default()
    };
    for n in 0..80 {
        store
            .admit_with_limits(
                Uuid::new_v4(),
                &request(&format!("project-{}", n % 8), Uuid::new_v4()),
                false,
                &limits,
            )
            .unwrap();
    }
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let path = path.clone();
            let limits = limits.clone();
            std::thread::spawn(move || {
                let store = Store::open(&path).unwrap();
                let deadline = Instant::now() + Duration::from_secs(45);
                loop {
                    assert!(Instant::now() < deadline, "concurrent queue did not drain");
                    let claimed = match store.claim_next_with_limits(&limits) {
                        Err(error)
                            if error.code == ErrorCode::Internal
                                && error.message == "persistence: database is locked" =>
                        {
                            // The queue executor polls again after a transient claim error.
                            std::thread::sleep(Duration::from_millis(100));
                            continue;
                        }
                        result => result.unwrap(),
                    };
                    if let Some(task) = claimed {
                        store
                            .transition(task.task_id, TaskStatus::Cancelling, None)
                            .unwrap();
                        store
                            .transition(task.task_id, TaskStatus::Cancelled, None)
                            .unwrap();
                    } else if store
                        .tasks()
                        .unwrap()
                        .iter()
                        .all(|t| t.status.is_terminal())
                    {
                        break;
                    }
                    // Exercise concurrent claims at a bounded cadence, like the queue executor.
                    // Uninterrupted BEGIN IMMEDIATE polling can starve cancellation writers.
                    std::thread::sleep(Duration::from_millis(100));
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    for task in store.tasks().unwrap() {
        assert_eq!(task.status, TaskStatus::Cancelled);
        assert_eq!(store.attempt_count(task.task_id).unwrap(), 1);
    }
    let db = rusqlite::Connection::open(path).unwrap();
    let broken:i64=db.query_row("SELECT count(*) FROM (SELECT task_id,count(*) n,max(seq) last FROM task_events GROUP BY task_id HAVING n!=last)",[],|r|r.get(0)).unwrap();
    assert_eq!(broken, 0);
}

#[test]
fn recent_requests_upgrade_preserves_a_legacy_turn_without_inventing_times() {
    use hmesh_core::{recent_requests::RecentRequestsQuery, sessions::*};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.sqlite3");
    let store = Store::open(&path).unwrap();
    let node = Uuid::new_v4();
    let remote = Uuid::new_v4();
    let request = SessionTurnRequest {
        request_id: Uuid::new_v4(),
        node_id: remote,
        target: SessionTurnTarget::Append {
            session_id: Uuid::new_v4(),
        },
        message: "old local draft".into(),
        expected_ledger: None,
        origin_authorization: None,
    };
    store.remember_session_request(&request).unwrap();
    drop(store);
    let legacy = rusqlite::Connection::open(&path).unwrap();
    legacy
        .execute_batch(concat!(
            include_str!("fixtures/drop_request_events.sql"),
            include_str!("fixtures/drop_live_sessions.sql"),
            include_str!("fixtures/drop_write_grants.sql")
        ))
        .unwrap();
    legacy
        .execute_batch(
            "ALTER TABLE outbound_session_requests DROP COLUMN requested_at;
        ALTER TABLE outbound_session_requests DROP COLUMN last_observed_at;
        DROP TABLE task_approvals;
        DROP TABLE test_delivery; DROP TABLE agent_inventory_profiles; DROP TABLE agent_inventory_settings;
        DROP TABLE outbound_input_reviews; DROP TABLE session_workspace_waits; DROP TABLE session_workspace_leases;
        ALTER TABLE artifact_snapshots DROP COLUMN size_bytes;
        ALTER TABLE artifact_snapshots DROP COLUMN sha256;
        PRAGMA user_version=20;",
        )
        .unwrap();
    drop(legacy);

    let upgraded = Store::open(&path).unwrap();
    let page = upgraded
        .recent_requests(node, &RecentRequestsQuery::default())
        .unwrap();
    assert_eq!(page.requests.len(), 1);
    let row = &page.requests[0];
    assert_eq!(row.request_id, request.request_id);
    assert_eq!(row.node_id, remote);
    assert_eq!(row.observation, "reserved");
    assert_eq!(row.requested_at, None);
    assert_eq!(row.last_observed_at, None);
    assert_eq!(
        upgraded
            .outbound_session_request(request.request_id)
            .unwrap()
            .unwrap()
            .0,
        request
    );
}

#[test]
fn upgrading_preserves_each_legacy_active_session_on_a_shared_directory() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("node.db");
    let store = Store::open(&path).unwrap();
    let agent = agent(&store, "project", dir.path());
    let node = Uuid::new_v4();
    let queued = store
        .admit(node, &request("project", agent), false, 20)
        .unwrap();
    drop(store);

    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(concat!(
        include_str!("fixtures/drop_request_events.sql"),
        include_str!("fixtures/drop_live_sessions.sql"),
        include_str!("fixtures/drop_write_grants.sql")
    ))
    .unwrap();
    db.execute_batch("DROP TABLE outbound_input_reviews; DROP TABLE session_workspace_waits; DROP TABLE session_workspace_leases; PRAGMA user_version=24;").unwrap();
    let legacy_turn = Uuid::new_v4();
    for (status, body) in [
        ("running", json!({"active_turn_id":legacy_turn})),
        ("waiting_permission", json!({"cwd":dir.path()})),
        ("pending_approval", json!({"cwd":dir.path()})),
    ] {
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?5)",
            rusqlite::params![
                Uuid::new_v4().to_string(),
                agent.to_string(),
                status,
                now(),
                body.to_string()
            ],
        )
        .unwrap();
    }
    drop(db);

    let upgraded = Store::open(&path).unwrap();
    let leases = upgraded.session_workspace_leases().unwrap();
    assert_eq!(leases.len(), 2);
    assert!(
        leases
            .iter()
            .all(|lease| lease.needs_review && lease.runtime_pid.is_none())
    );
    assert!(
        leases
            .iter()
            .any(|lease| lease.turn_id == Some(legacy_turn))
    );
    for lease in leases {
        assert!(upgraded.claim_next().unwrap().is_none());
        upgraded
            .release_reviewed_session_workspace(lease.session_id, lease.lease_id)
            .unwrap();
    }
    assert_eq!(
        upgraded.claim_next().unwrap().unwrap().task_id,
        queued.task_id
    );
}

#[test]
fn migration_requires_review_for_preexisting_owner_approval_only() {
    use hmesh_core::task_approval::ApprovalStop;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("node.db");
    let store = Store::open(&path).unwrap();
    let agent = agent(&store, "one", dir.path());
    let node = Uuid::new_v4();
    let approved = store.admit(node, &request("one", agent), true, 20).unwrap();
    store.approve_pending(approved.task_id, 600).unwrap();
    let automatic = store
        .admit(node, &request("one", agent), false, 20)
        .unwrap();
    drop(store);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(concat!(
        include_str!("fixtures/drop_request_events.sql"),
        include_str!("fixtures/drop_live_sessions.sql"),
        include_str!("fixtures/drop_write_grants.sql")
    ))
    .unwrap();
    db
        .execute_batch(
            "DROP TABLE task_approvals; DROP TABLE test_delivery; DROP TABLE agent_inventory_profiles; DROP TABLE agent_inventory_settings;
            DROP TABLE outbound_input_reviews; DROP TABLE session_workspace_waits; DROP TABLE session_workspace_leases;
            ALTER TABLE artifact_snapshots DROP COLUMN size_bytes;
            ALTER TABLE artifact_snapshots DROP COLUMN sha256;
            PRAGMA user_version=21;",
        )
        .unwrap();

    let store = Store::open(&path).unwrap();
    assert_eq!(
        store.task_approval_binding(approved.task_id).unwrap(),
        Some(None)
    );
    assert_eq!(
        store.task_approval_binding(automatic.task_id).unwrap(),
        None
    );
    let (_, captured) = store.agent(agent).unwrap();
    for _ in 0..2 {
        let running = store.claim_next().unwrap().unwrap();
        let attempt = running.last_attempt_id.unwrap();
        if running.task_id == automatic.task_id {
            assert!(
                store
                    .workspace_process_starting(attempt, &captured)
                    .unwrap()
            );
            store.workspace_process_stopped(attempt).unwrap();
            store
                .transition(running.task_id, TaskStatus::Succeeded, None)
                .unwrap();
        } else {
            assert_eq!(running.task_id, approved.task_id);
            assert!(
                !store
                    .workspace_process_starting(attempt, &captured)
                    .unwrap()
            );
            let stopped = store.task(running.task_id).unwrap();
            let proof = store.approval_stop(&stopped).unwrap().unwrap();
            assert_eq!(proof.reason, ApprovalStop::LegacyApproval);
            assert_eq!(proof.attempt_id, Some(attempt));
        }
    }
}

#[test]
fn launch_fence_checks_approval_configuration_and_prestart_cancel() {
    use hmesh_core::task_approval::{ApprovalBinding, ApprovalStop};

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("node.db")).unwrap();
    let agent = agent(&store, "one", dir.path());
    let node = Uuid::new_v4();
    let admit = || {
        let task = store.admit(node, &request("one", agent), true, 20).unwrap();
        let (_, config) = store.agent(agent).unwrap();
        let binding = ApprovalBinding {
            configuration_sha256: "fixture-binding".into(),
            model_service_sha256: None,
            execution_sha256: None,
        };
        store
            .approve_pending_with_binding(task.task_id, 600, &binding)
            .unwrap();
        (store.claim_next().unwrap().unwrap(), config)
    };
    let (first, captured) = admit();
    store
        .set_artifact_paths(agent, &["out/added.json".into()])
        .unwrap();
    assert!(
        !store
            .workspace_process_starting(first.last_attempt_id.unwrap(), &captured)
            .unwrap()
    );
    let stopped = store.task(first.task_id).unwrap();
    assert_eq!(
        store.approval_stop(&stopped).unwrap().unwrap().reason,
        ApprovalStop::ExecutionConfigurationChanged
    );
    let (cancelled, captured) = admit();
    store.request_cancel(cancelled.task_id).unwrap();
    assert!(
        !store
            .workspace_process_starting(cancelled.last_attempt_id.unwrap(), &captured)
            .unwrap()
    );
    assert_eq!(
        store.task(cancelled.task_id).unwrap().status,
        TaskStatus::Cancelled
    );
    assert!(
        store
            .approval_stop(&store.task(cancelled.task_id).unwrap())
            .unwrap()
            .is_none()
    );
    let (started, captured) = admit();
    assert!(
        store
            .workspace_process_starting(started.last_attempt_id.unwrap(), &captured)
            .unwrap()
    );
    assert!(
        store
            .stop_invalidated_approval(&started, ApprovalStop::ExecutionConfigurationChanged)
            .is_err()
    );
}

#[test]
fn expired_approval_can_be_replaced_only_by_its_origin_and_scope() {
    use hmesh_core::task_approval::ApprovalStop;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("node.db")).unwrap();
    let agent = agent(&store, "one", dir.path());
    let node = Uuid::new_v4();
    let prior = request("one", agent);
    let task = store.admit(node, &prior, true, 20).unwrap();
    assert_eq!(
        store
            .expire_pending_approvals_at(300, task.created_at + 300)
            .unwrap(),
        1
    );
    let expired = store.task(task.task_id).unwrap();
    let proof = store.approval_stop(&expired).unwrap().unwrap();
    assert_eq!(proof.reason, ApprovalStop::Expired);
    assert_eq!(proof.attempt_id, None);

    let mut replacement = request("one", agent);
    replacement.payload.replaces_request_id = Some(prior.request_id);
    replacement.payload.requires_approval = true;
    assert_eq!(
        store.admit(node, &replacement, true, 20).unwrap_err().code,
        ErrorCode::TaskConflict
    );
    replacement.sender_node_id = prior.sender_node_id;
    assert_eq!(
        store
            .admit(Uuid::new_v4(), &replacement, true, 20)
            .unwrap_err()
            .code,
        ErrorCode::TaskConflict
    );
    assert!(store.admit(node, &replacement, false, 20).is_err());
    let accepted = store.admit(node, &replacement, true, 20).unwrap();
    assert_eq!(accepted.status, TaskStatus::PendingApproval);
    assert_eq!(
        store.admit(node, &prior, true, 20).unwrap().status,
        TaskStatus::Expired
    );
}

#[test]
fn checker_exit_survives_rolled_back_seal_and_executor_restart() {
    use hmesh_core::test_recipe::*;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("node.db");
    let store = Store::open(&path).unwrap();
    let agent = agent(&store, "tests", dir.path());
    let node = Uuid::new_v4();
    let commit = "a".repeat(40);
    let reference = RecipeRef {
        recipe_id: "fixture".into(),
        revision: 1,
    };
    let active = |store: &Store| {
        let mut envelope = request("tests", agent);
        envelope.payload.requires_approval = true;
        envelope.payload.git_version = Some(GitVersionRequirement::Pinned {
            commit: commit.clone(),
        });
        envelope.payload.expected_artifacts = Some(vec![EVIDENCE_PATH.into()]);
        envelope.payload.test_recipe = Some(reference.clone());
        let task = store.admit(node, &envelope, true, 20).unwrap();
        store
            .approve_pending_with_configuration(task.task_id, 600, Some("reviewed"))
            .unwrap();
        store.claim_next().unwrap().unwrap()
    };
    let evidence = |task: &TaskRecord| TestEvidence {
        recipe: RecipeCard {
            reference: reference.clone(),
            agent_id: agent,
            project_id: "tests".into(),
            checker_sha256: "b".repeat(64),
        },
        task_id: task.task_id,
        attempt_id: task.last_attempt_id.unwrap(),
        executed_commit: commit.clone(),
        input_patch_sha256: None,
        exit_code: Some(0),
        verdict: TestVerdict::Passed,
        tests: Some(TestCounts {
            total: 1,
            failed: 0,
        }),
        failures: vec![],
        captured_at: now(),
        toolchain: None,
    };
    let exit = TestProcessExit {
        exit_code: Some(0),
        observed_at: now(),
    };
    let failed = active(&store);
    let attempt = failed.last_attempt_id.unwrap();
    store
        .record_test_process_exit(failed.task_id, attempt, exit)
        .unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TRIGGER fail_test_seal BEFORE INSERT ON artifact_snapshots BEGIN SELECT RAISE(ABORT,'injected snapshot write failure'); END;").unwrap();
    assert!(
        store
            .complete_test(evidence(&failed), "reviewed", &[])
            .is_err()
    );
    assert_eq!(
        store.test_delivery(&failed).unwrap().unwrap().state,
        TestSealState::AwaitingSeal
    );
    assert!(store.artifact_set(failed.task_id).unwrap().is_none());
    store
        .fail_test_delivery(failed.task_id, attempt, Some(exit), true)
        .unwrap();
    assert!(
        store
            .complete_test(evidence(&failed), "reviewed", &[])
            .is_err()
    );
    db.execute_batch("DROP TRIGGER fail_test_seal;").unwrap();

    let interrupted = active(&store);
    store
        .record_test_process_exit(
            interrupted.task_id,
            interrupted.last_attempt_id.unwrap(),
            exit,
        )
        .unwrap();
    drop(store);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.recover_interrupted().unwrap(), 1);
    for (prior, state) in [
        (failed, TestSealState::SealFailed),
        (interrupted, TestSealState::SealInterrupted),
    ] {
        let current = store.task(prior.task_id).unwrap();
        let saved = store.test_delivery(&current).unwrap().unwrap();
        assert_eq!(saved.attempt_id, prior.last_attempt_id.unwrap());
        assert_eq!(saved.state, state);
        assert_eq!(saved.process_exit, Some(exit));
        assert!(store.artifact_set(current.task_id).unwrap().is_none());
        assert_eq!(store.attempt_count(current.task_id).unwrap(), 1);
    }

    let sealed = active(&store);
    store
        .record_test_process_exit(sealed.task_id, sealed.last_attempt_id.unwrap(), exit)
        .unwrap();
    store
        .complete_test(evidence(&sealed), "reviewed", &[])
        .unwrap();
    drop(store);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.recover_interrupted().unwrap(), 0);
    let current = store.task(sealed.task_id).unwrap();
    assert_eq!(current.status, TaskStatus::Succeeded);
    assert_eq!(
        store.test_delivery(&current).unwrap().unwrap().state,
        TestSealState::Sealed
    );
    assert_eq!(
        store
            .artifact_set(sealed.task_id)
            .unwrap()
            .unwrap()
            .attempt_id,
        sealed.last_attempt_id.unwrap()
    );
}

#[test]
fn schema_31_duplicate_native_profiles_require_owner_selection() {
    use hmesh_core::native_delegation::{DelegationScope, NativeProfile};

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("legacy.sqlite3");
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let single = Uuid::new_v4();
    let manual = Uuid::new_v4();
    let node = Uuid::new_v4();
    let make_profile = |id, harness| NativeProfile {
        profile_id: id,
        receiver_agent_id: None,
        harness,
        label: format!("Legacy {harness}"),
        registered_at: Some(10),
        last_connected_at: Some(10),
        mcp_verified_at: None,
        discoverable: true,
        scope: DelegationScope::CrossComputer,
        local_generation: 1,
        cross_generation: 2,
        detached: false,
        detached_at: None,
        detach_cleanup: None,
        configuration_key: None,
        installation: None,
    };
    drop(Store::open(&path).unwrap());
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(concat!(
            include_str!("fixtures/drop_request_events.sql"),
            include_str!("fixtures/drop_live_sessions.sql")
        ))
        .unwrap();
        db.execute_batch("DROP VIEW native_device_projects; DROP TABLE device_grants; DROP TABLE native_agent_primary; PRAGMA user_version=31;")
            .unwrap();
        for (id, harness) in [
            (first, HarnessKind::Pi),
            (second, HarnessKind::Pi),
            (single, HarnessKind::Dsh),
            (manual, HarnessKind::Kimi),
        ] {
            let body = serde_json::to_string(&make_profile(id, harness)).unwrap();
            db.execute(
                "INSERT INTO native_profiles VALUES (?1, ?2, ?3)",
                rusqlite::params![id.to_string(), "legacy-digest", body],
            )
            .unwrap();
        }
    }

    let migrated = Store::open(&path).unwrap();
    assert_eq!(
        migrated
            .primary_native_profile(HarnessKind::Kimi)
            .unwrap()
            .unwrap()
            .profile_id,
        manual
    );
    assert_eq!(
        migrated
            .primary_native_profile(HarnessKind::Dsh)
            .unwrap()
            .unwrap()
            .profile_id,
        single
    );
    assert!(
        migrated
            .primary_native_profile(HarnessKind::Pi)
            .unwrap()
            .is_none()
    );
    for id in [first, second] {
        assert!(migrated.active_native_credential(id).unwrap().is_none());
        assert!(migrated.native_origin(id, true).is_err());
    }
    assert_eq!(
        migrated
            .choose_native_primary(node, second)
            .unwrap()
            .profile_id,
        second
    );
    assert!(migrated.active_native_credential(second).unwrap().is_some());
    assert_eq!(migrated.native_origin(second, true).unwrap().generation, 2);
    let archived = migrated.native_profile(first).unwrap();
    assert!(archived.detached);
    assert_eq!(archived.registered_at, Some(10));
    assert_eq!(archived.scope, DelegationScope::Denied);
    assert!(migrated.active_native_credential(first).unwrap().is_none());
    assert!(migrated.choose_native_primary(node, first).is_err());
    assert_eq!(migrated.native_profiles().unwrap().len(), 4);
}

#[test]
fn queued_task_blocks_standalone_receiver_detach() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("node")).unwrap();
    let receiver = agent(&store, "fixture", temp.path());
    let task = store
        .admit(Uuid::new_v4(), &request("fixture", receiver), false, 20)
        .unwrap();
    assert_eq!(task.status, TaskStatus::Queued);
    assert_eq!(
        store.check_receiver_detach(receiver).unwrap_err().code,
        ErrorCode::TaskConflict
    );
}

#[test]
fn native_revocation_survives_disconnect_and_fences_approval_queue_and_running() {
    use hmesh_core::native_delegation::{DelegationKind, DelegationScope, NativeProfile};

    let temp = tempfile::tempdir().unwrap();
    let source_path = temp.path().join("source.sqlite3");
    let source = Store::open(&source_path).unwrap();
    let executor_path = temp.path().join("executor.sqlite3");
    let executor = Store::open(&executor_path).unwrap();
    let sender = Uuid::new_v4();
    let target = Uuid::new_v4();
    let profile = Uuid::new_v4();
    source
        .add_native_profile(
            &NativeProfile {
                receiver_agent_id: None,
                profile_id: profile,
                harness: HarnessKind::Pi,
                label: "Pi fixture".into(),
                registered_at: None,
                last_connected_at: None,
                mcp_verified_at: None,
                scope: DelegationScope::Denied,
                local_generation: 0,
                cross_generation: 0,
                detached: false,
                detached_at: None,
                detach_cleanup: None,
                configuration_key: None,
                installation: None,
                discoverable: false,
            },
            "fixture",
        )
        .unwrap();
    assert!(source.native_origin(profile, false).is_err());
    let connected = source.note_native_connection(profile).unwrap();
    assert_eq!(connected.profile_id, profile);
    source
        .set_native_scope(sender, profile, DelegationScope::CrossComputer, true)
        .unwrap();
    let grant = source.native_origin(profile, true).unwrap();
    let local_grant = source.native_origin(profile, false).unwrap();
    let agent = agent(&executor, "native", temp.path());
    executor.set_native_receiver(agent, true).unwrap();
    executor
        .set_native_receiver_grant(sender, profile, agent, "native", None, true)
        .unwrap();
    let prepare = |approve| {
        let mut wire = Envelope::new(
            sender,
            "task.submit",
            TaskSubmit::new(agent, "native", "scoped fixture"),
        );
        wire.origin_authorization = Some(grant);
        source.remember_outbound(target, &wire).unwrap();
        executor.admit(target, &wire, approve, 20).unwrap();
        wire
    };
    let pending = prepare(true);
    let running = prepare(false);
    assert!(executor.claim_next().unwrap().is_none());
    assert_eq!(executor.attempt_count(running.payload.task_id).unwrap(), 0);
    assert_eq!(
        executor.queue_status(&RuntimeOptions::default()).unwrap()["waiting"][0]["reason"],
        "waiting_origin_confirmation"
    );
    let challenge = executor
        .native_start_checks(sender, target)
        .unwrap()
        .pop()
        .unwrap();
    assert!(
        source
            .verify_native_start(sender, target, &challenge)
            .unwrap()
    );
    executor
        .apply_native_start_checks(sender, target, &[challenge])
        .unwrap();
    let started = executor.claim_next().unwrap().unwrap();
    assert_eq!(started.task_id, running.payload.task_id);
    assert_eq!(executor.attempt_count(started.task_id).unwrap(), 1);
    assert!(
        !executor
            .native_execution_begun(DelegationKind::Task, started.task_id)
            .unwrap()
    );
    assert!(
        !executor
            .native_launch_ready(DelegationKind::Task, started.task_id)
            .unwrap()
    );
    let launch = executor
        .native_start_checks(sender, target)
        .unwrap()
        .pop()
        .unwrap();
    assert!(source.verify_native_start(sender, target, &launch).unwrap());
    executor
        .apply_native_start_checks(sender, target, &[launch])
        .unwrap();
    assert!(
        executor
            .native_begin_execution(DelegationKind::Task, started.task_id)
            .unwrap()
    );
    let queued = prepare(true);
    executor
        .approve_pending(queued.payload.task_id, 60)
        .unwrap();

    source
        .set_native_scope(sender, profile, DelegationScope::Local, true)
        .unwrap();
    assert_eq!(source.native_origin(profile, false).unwrap(), local_grant);
    assert!(source.native_retry_allowed(sender, target, grant).is_err());
    // Network is absent. Executor has no reason to stop the already-started job.
    assert_eq!(
        executor.task(started.task_id).unwrap().status,
        TaskStatus::Running
    );
    assert_eq!(executor.attempt_count(queued.payload.task_id).unwrap(), 0);
    drop(source);
    let source = Store::open(&source_path).unwrap();
    let revocations = source.pending_native_revocations(sender, target).unwrap();
    assert_eq!(revocations.len(), 3);

    // The first durable delivery can lose its response, then be replayed verbatim.
    executor
        .apply_native_revocations(sender, target, &revocations)
        .unwrap();
    drop(executor);
    let executor = Store::open(&executor_path).unwrap();
    executor
        .apply_native_revocations(sender, target, &revocations)
        .unwrap();
    executor.reap_native_tasks().unwrap();
    source
        .acknowledge_native_revocations(sender, target, &revocations)
        .unwrap();
    assert!(
        source
            .pending_native_revocations(sender, target)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        source
            .native_delivery_state(
                sender,
                hmesh_core::native_delegation::DelegationKind::Task,
                queued.request_id
            )
            .unwrap(),
        Some("delivered")
    );
    for pending in [pending, queued] {
        let id = pending.payload.task_id;
        assert_eq!(executor.task(id).unwrap().status, TaskStatus::Expired);
        assert!(executor.approve_pending(id, 60).is_err());
        assert_eq!(executor.attempt_count(id).unwrap(), 0);
        assert!(executor.admit(target, &pending, false, 20).is_err());
    }
    assert_eq!(
        executor.task(started.task_id).unwrap().status,
        TaskStatus::Cancelling
    );
    source
        .set_native_scope(sender, profile, DelegationScope::CrossComputer, true)
        .unwrap();
    let reopened = source.native_origin(profile, true).unwrap();
    assert_ne!(reopened, grant);
    let mut attempted_resurrection = running;
    attempted_resurrection.origin_authorization = Some(reopened);
    assert!(
        source
            .remember_outbound(target, &attempted_resurrection)
            .is_err()
    );
    assert!(
        executor
            .admit(target, &attempted_resurrection, false, 20)
            .is_err()
    );
}

#[test]
fn workspace_return_fences_running_tasks_and_rolls_back_failed_owner_reviews() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("state")).unwrap();
    let path = temp.path().canonicalize().unwrap();
    let id = agent(&store, "repo", &path);
    let project = store
        .add_project(&projects::Project {
            project_id: "repo".into(),
            path,
            name: "Fixture".into(),
            source: projects::ProjectSource::Agent,
            pinned: false,
            hidden: false,
            shared: false,
            position: 0,
            created_at: now(),
            agent_ids: vec![id],
        })
        .unwrap();
    let envelope = request("repo", id);
    let target = NodeCard {
        node_id: envelope.sender_node_id,
        version: "1".into(),
        display_name: "test".into(),
        certificate_pem: String::new(),
        fingerprint: String::new(),
        endpoint: String::new(),
    };
    let apply = |review: &str| {
        store.apply_workspace_return(&project, &target, &envelope, review, || Ok(()))
    };
    assert!(
        store
            .apply_workspace_return(&project, &target, &envelope, "one", || Err(
                MeshError::input("failed write")
            ))
            .is_err()
    );
    apply("one").unwrap();
    assert_eq!(apply("one").unwrap_err().code, ErrorCode::TaskConflict);
    store.admit(target.node_id, &envelope, false, 10).unwrap();
    store.claim_next().unwrap().unwrap();
    assert_eq!(
        store
            .apply_workspace_return(&project, &target, &envelope, "two", || panic!(
                "attempt owns this directory"
            ))
            .unwrap_err()
            .code,
        ErrorCode::TaskConflict
    );
}
