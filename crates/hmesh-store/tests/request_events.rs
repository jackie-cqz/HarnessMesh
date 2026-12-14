use hmesh_core::request_events::{Command::*, Kind};
use hmesh_store::Store;
use rusqlite::{Connection, params};
use serde_json::json;
use uuid::Uuid;

#[test]
fn upgrading_keeps_old_receipts_private_and_revoke_beats_an_inflight_observation() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("node.sqlite3");
    drop(Store::open(&path).unwrap());
    let db = Connection::open(&path).unwrap();
    db.execute_batch(include_str!("fixtures/drop_request_events.sql"))
        .unwrap();
    let sender = Uuid::new_v4();
    let profile = Uuid::new_v4();
    let request_id = Uuid::new_v4();
    db.execute(
        "INSERT INTO native_delegations(sender,kind,request_id,executor,profile_id,generation)
        VALUES(?1,'task',?2,?1,?3,0)",
        params![
            sender.to_string(),
            request_id.to_string(),
            profile.to_string()
        ],
    )
    .unwrap();
    db.execute(
        "INSERT INTO outbound_tasks(task_id,peer_id,request_id,envelope_json)
        VALUES(?1,?2,?1,'{}')",
        params![request_id.to_string(), sender.to_string()],
    )
    .unwrap();
    let store = Store::open(&path).unwrap();
    let sub = Subscribe {
        kind: Kind::Task,
        request_id,
    };
    let list = List { after: 0 };
    assert!(
        store
            .request_events(sender, Uuid::new_v4(), sub, 10)
            .is_err()
    );
    assert!(
        store
            .request_events(
                sender,
                profile,
                Subscribe {
                    kind: Kind::Live,
                    request_id
                },
                10
            )
            .is_err()
    );
    store.request_events(sender, profile, sub, 10).unwrap();
    let w = store.due_watches(sender, 10).unwrap().pop().unwrap();
    for at in 10..14 {
        store.record_watch(&w, "running", false, at).unwrap()
    }
    let page = store.request_events(sender, profile, list, 15).unwrap();
    assert_eq!(page["events"].as_array().unwrap().len(), 1);
    assert_eq!(page["events"][0]["request_id"], json!(request_id));
    let after = page["next_after"].as_u64().unwrap();
    assert_eq!(
        store
            .request_events(sender, profile, List { after }, 16)
            .unwrap()["events"],
        json!([])
    );
    let ack = Ack {
        event_id: serde_json::from_value(page["events"][0]["event_id"].clone()).unwrap(),
    };
    store.request_events(sender, profile, ack, 16).unwrap();
    drop(store);
    let store = Store::open(&path).unwrap();
    store.record_watch(&w, "running", false, 18).unwrap();
    assert_eq!(
        store.request_events(sender, profile, list, 18).unwrap()["events"],
        json!([])
    );
    store.record_watch(&w, "checking", false, 20).unwrap();
    db.execute("UPDATE native_delegations SET revoked=1", [])
        .unwrap();
    store.record_watch(&w, "succeeded", true, 21).unwrap();
    assert!(store.request_events(sender, profile, sub, 22).is_err());
    assert_eq!(
        store.request_events(sender, profile, list, 22).unwrap()["events"],
        json!([])
    );
    assert!(store.due_watches(sender, 62).unwrap().is_empty());
}
