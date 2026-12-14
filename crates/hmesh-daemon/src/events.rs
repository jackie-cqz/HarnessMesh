//! Observe only existing outbound reservations. No submission, retry, or
//! content delivery. Each receipt path retains its ledger and authority checks.
use super::*;
use futures_util::{StreamExt, stream};
use hmesh_core::request_events::{Command, Kind};
use hmesh_store::request_events::Watch;
use std::time::Duration;

pub(super) async fn command(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    h: HeaderMap,
    Json(cmd): Json<Command>,
) -> ApiResult<Value> {
    let profile = native_delegation::caller(&s, &h, &c)?.ok_or_else(|| {
        MeshError::new(ErrorCode::PermissionDenied, "a native profile is required")
    })?;
    Ok(Json(s.store.request_events(
        s.card().node_id,
        profile,
        cmd,
        now(),
    )?))
}

async fn check(s: &AppState, w: &Watch) -> Result<(String, bool)> {
    let cross = w.executor != s.card().node_id;
    s.store.native_origin(w.profile, cross)?;
    if cross && s.store.peer(w.executor)?.status != "trusted" {
        return Err(MeshError::new(
            ErrorCode::PermissionDenied,
            "peer no longer trusted",
        ));
    }
    let id = w.request_id;
    let checking = ("checking".to_string(), false);
    match w.kind {
        Kind::Task => {
            let (peer, envelope) = s.store.outbound_request(id)?;
            if peer != w.executor {
                return Ok(checking);
            }
            let client = outbound_client(s, envelope.payload.task_id).map_err(|e| e.0)?;
            let receipt = observe_task_request(s, peer, &envelope, client.as_ref()).await?;
            if matches!(receipt.state, TaskObservationState::Confirmed)
                && let Some(t) = receipt.record
            {
                let label = json!(t.status)
                    .as_str()
                    .unwrap_or("UNKNOWN")
                    .to_ascii_lowercase();
                return Ok((label, t.status.is_terminal()));
            }
            Ok(checking)
        }
        Kind::Session => {
            let result = sessions::turns::read_origin(s, id, false)
                .await
                .map_err(|e| e.0)?
                .0;
            if result["observation"] != "confirmed" || result["node_id"] != json!(w.executor) {
                return Ok(checking);
            }
            if result.get("workspace_wait").is_some() {
                return Ok(("waiting_workspace".into(), false));
            }
            if result["execution_wait"] == "waiting_origin_confirmation" {
                return Ok(("waiting_origin_confirmation".into(), false));
            }
            let status: hmesh_core::sessions::SessionTurnStatus =
                serde_json::from_value(result["status"].clone()).map_err(|e| internal(e).0)?;
            Ok((
                result["status"].as_str().unwrap_or("checking").to_owned(),
                status.is_terminal(),
            ))
        }
        Kind::Live => live::observe_event(s, w.profile, w.executor, id).await,
    }
}

async fn tick(s: &AppState) -> Result<()> {
    let fence = s.maintenance.read().await;
    if maintenance::paused(&fence) || s.restore_review.is_some() {
        return Ok(());
    }
    let due = s.store.due_watches(s.card().node_id, now())?;
    stream::iter(due)
        .for_each_concurrent(8, |w| async move {
            let (state, terminal) = match tokio::time::timeout(Duration::from_secs(7), check(s, &w))
                .await
            {
                Ok(Ok(result)) => result,
                Ok(Err(e)) if e.code == ErrorCode::PermissionDenied => ("blocked".into(), false),
                _ => ("checking".into(), false),
            };
            if let Err(e) = s.store.record_watch(&w, &state, terminal, now()) {
                tracing::warn!(code=?e.code,"cannot persist request event")
            }
        })
        .await;
    Ok(())
}

pub(super) async fn run(s: AppState, mut stop: watch::Receiver<bool>) {
    loop {
        tokio::select! {
            _=stop.changed()=>break,
            _=tokio::time::sleep(Duration::from_secs(1))=>{
                if let Err(e)=tick(&s).await{tracing::warn!(code=?e.code,"cannot read request subscriptions")}
            }
        }
    }
}
