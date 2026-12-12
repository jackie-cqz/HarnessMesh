//! Opt-in failure injection for an isolated three-node acceptance run.
use super::AppState;
use axum::{
    body::Body,
    extract::{Request, State},
    middleware::Next,
    response::Response,
};
use hmesh_core::TaskRecord;
use hmesh_transport::ConnectionIdentity;
use std::{io, path::Path};
use uuid::Uuid;

const DROP_RESPONSE: &str = "HMESH_ACCEPTANCE_DROP_TASK_RESPONSE";
const ISOLATE_PEER: &str = "HMESH_ACCEPTANCE_ISOLATE_PEER";

fn consume_marker(data_dir: &Path, request_id: Uuid, armed_id: Option<&str>) -> bool {
    if armed_id.and_then(|id| Uuid::parse_str(id).ok()) != Some(request_id) {
        return false;
    }
    let dir = data_dir.join("acceptance-faults");
    let armed = dir.join(format!("drop-{request_id}.armed"));
    let hit = dir.join(format!("drop-{request_id}.hit"));
    if hit.exists()
        || !std::fs::symlink_metadata(&armed).is_ok_and(|entry| entry.file_type().is_file())
    {
        return false;
    }
    std::fs::rename(&armed, &hit).is_ok()
}

/// Called only after authenticated remote admission returned a durable record.
pub(crate) fn drop_task_reply(
    data_dir: &Path,
    request_id: Uuid,
    task: &TaskRecord,
) -> Option<Response> {
    if task.task_id != request_id
        || !consume_marker(
            data_dir,
            request_id,
            std::env::var(DROP_RESPONSE).ok().as_deref(),
        )
    {
        return None;
    }
    // The socket cannot produce a complete success response. Return a stream
    // error so the normal client's HTTP read fails and no receipt is confirmed.
    Some(dropped_reply())
}

fn dropped_reply() -> Response {
    let error = io::Error::new(
        io::ErrorKind::ConnectionReset,
        "acceptance: fixture link dropped",
    );
    let body = Body::from_stream(futures_util::stream::once(async move {
        Err::<axum::body::Bytes, _>(error)
    }));
    Response::new(body)
}

/// Model a partition on one authenticated peer link in the isolated build.
/// Local owner calls and all other peer links still use current production routing.
pub(crate) async fn apply_partition(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let endpoint = std::env::var(ISOLATE_PEER)
        .ok()
        .and_then(|id| Uuid::parse_str(&id).ok());
    if let Some(peer_id) = endpoint
        && let Some(connection) = request.extensions().get::<ConnectionIdentity>()
        && let Some(fingerprint) = connection.fingerprint.as_deref()
        && let Ok(peer) = state.store.peer(peer_id)
        && peer.status == "trusted"
        && peer.card.fingerprint == fingerprint
        && std::fs::symlink_metadata(
            state
                .instance
                .dir
                .join("acceptance-faults")
                .join(format!("isolate-{peer_id}.armed")),
        )
        .is_ok_and(|metadata| metadata.file_type().is_file())
    {
        return dropped_reply();
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_request_and_local_one_shot_marker_are_required() {
        let directory = tempfile::tempdir().unwrap();
        let markers = directory.path().join("acceptance-faults");
        std::fs::create_dir(&markers).unwrap();
        let request = Uuid::new_v4();
        let armed = markers.join(format!("drop-{request}.armed"));
        let hit = markers.join(format!("drop-{request}.hit"));
        let selected = request.to_string();

        assert!(!consume_marker(directory.path(), request, Some(&selected)));
        std::fs::write(&armed, "test run").unwrap();
        assert!(!consume_marker(directory.path(), request, None));
        assert!(!consume_marker(
            directory.path(),
            Uuid::new_v4(),
            Some(&selected)
        ));
        assert!(consume_marker(directory.path(), request, Some(&selected)));
        assert!(!armed.exists());
        assert_eq!(std::fs::read_to_string(hit).unwrap(), "test run");
        assert!(!consume_marker(directory.path(), request, Some(&selected)));
    }
}
