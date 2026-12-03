//! Transport frozen owner-approved Git inputs before submitting their task.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use hmesh_core::input_patch::{CHUNK_BYTES, PatchBinding};
use hmesh_core::native_delegation::{DelegationKind, RequestBinding};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Chunk {
    binding: PatchBinding,
    offset: usize,
    data_base64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_ledger: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native_binding: Option<RequestBinding>,
}

#[derive(Serialize, Deserialize)]
struct Cursor {
    next_offset: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResumeProbe {
    binding: PatchBinding,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_ledger: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native_binding: Option<RequestBinding>,
}

#[derive(Serialize, Deserialize)]
struct ResumeCursor {
    next_offset: usize,
    prefix_sha256: String,
}

#[derive(Serialize)]
pub(super) struct TransferProgress {
    received_bytes: usize,
    size_bytes: usize,
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/hmesh/v1/input-patches/chunk", post(incoming))
        .route("/hmesh/v1/input-patches/cursor", post(cursor))
}

pub(super) fn binding(task: &TaskSubmit) -> Option<PatchBinding> {
    PatchBinding::for_task(task)
}

pub(super) fn permits(s: &AppState, actor: Actor, binding: &PatchBinding) -> bool {
    agent_access::can_use(s, actor, binding.agent_id, &binding.project_id)
        && (actor.owner
            || s.current_policy().patch_imports.iter().any(|rule| {
                rule.peer == actor.node_id
                    && rule.agent == binding.agent_id
                    && rule.project == binding.project_id
            }))
}

fn denied() -> MeshError {
    MeshError::new(
        ErrorCode::PermissionDenied,
        "the executor has not authorized Git input for this peer, Agent and project",
    )
}

pub(super) fn enforce_grant(s: &AppState, actor: Actor, task: &TaskSubmit) -> Result<()> {
    if let Some(binding) = binding(task)
        && !permits(s, actor, &binding)
    {
        return Err(denied());
    }
    Ok(())
}

pub(super) fn enforce_input(s: &AppState, actor: Actor, task: &TaskSubmit) -> Result<()> {
    enforce_grant(s, actor, task)?;
    if let Some(binding) = binding(task) {
        s.store
            .require_input_write_grant(actor.node_id, s.instance.card.node_id, &binding)?;
        let bytes = s
            .store
            .frozen_input_patch(actor.node_id, s.instance.card.node_id, &binding)?;
        hmesh_runtime::input_patch::check_bytes(&binding.patch, &bytes)
            .map_err(|e| MeshError::input(e.to_string()))?;
    }
    Ok(())
}

fn authorize_transfer(
    s: &AppState,
    actor: Actor,
    binding: &PatchBinding,
    ledger: Option<Uuid>,
) -> Result<()> {
    capabilities::check_ledger(s, ledger)?;
    if !permits(s, actor, binding)
        || s.store.agent(binding.agent_id)?.1.agent.project_id != binding.project_id
    {
        return Err(denied());
    }
    binding.patch.validate()
}

fn check_native_transfer(
    s: &AppState,
    actor: Actor,
    patch: &PatchBinding,
    native: Option<RequestBinding>,
) -> Result<()> {
    if let Some(native) = native {
        if native.kind != DelegationKind::Task {
            return Err(MeshError::input("Git input requires a task request"));
        }
        native_delegation::require_receiver(
            s,
            actor.node_id,
            native.origin,
            DelegationKind::Task,
            patch.agent_id,
            &patch.project_id,
        )?;
        s.store
            .register_native_input(actor.node_id, s.card().node_id, patch, native)?;
    } else {
        native_delegation::require_legacy_allowed(s, actor, patch.agent_id)?;
        if s.store
            .native_execution_origin(DelegationKind::Task, patch.task_id)?
            .is_some()
        {
            return Err(denied());
        }
    }
    s.store.native_input_current(patch.task_id)
}

async fn cursor(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Json(probe): Json<ResumeProbe>,
) -> ApiResult<ResumeCursor> {
    let actor = s.actor(&headers, &c)?;
    authorize_transfer(&s, actor, &probe.binding, probe.expected_ledger)?;
    check_native_transfer(&s, actor, &probe.binding, probe.native_binding)?;
    let (next_offset, prefix_sha256) =
        s.store
            .staged_input_prefix(actor.node_id, s.instance.card.node_id, &probe.binding)?;
    Ok(Json(ResumeCursor {
        next_offset,
        prefix_sha256,
    }))
}

async fn incoming(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Json(chunk): Json<Chunk>,
) -> ApiResult<Cursor> {
    let actor = s.actor(&headers, &c)?;
    let epoch = s.write_grant_epoch()?;
    authorize_transfer(&s, actor, &chunk.binding, chunk.expected_ledger)?;
    check_native_transfer(&s, actor, &chunk.binding, chunk.native_binding)?;
    if chunk.data_base64.len() > CHUNK_BYTES.div_ceil(3) * 4 {
        return Err(MeshError::input("Git input chunk is too large").into());
    }
    let bytes = STANDARD
        .decode(&chunk.data_base64)
        .map_err(|_| MeshError::input("invalid Git input chunk encoding"))?;
    if bytes.len() > CHUNK_BYTES {
        return Err(MeshError::input("Git input chunk is too large").into());
    }
    let target = s.instance.card.node_id;
    let next_offset = s.store.stage_peer_input_patch(
        actor.node_id,
        target,
        &chunk.binding,
        chunk.offset,
        &bytes,
        epoch,
    )?;
    if next_offset == chunk.binding.patch.size_bytes {
        let bytes = s
            .store
            .frozen_input_patch(actor.node_id, target, &chunk.binding)?;
        hmesh_runtime::input_patch::check_bytes(&chunk.binding.patch, &bytes)
            .map_err(|e| MeshError::input(e.to_string()))?;
    }
    Ok(Json(Cursor { next_offset }))
}

pub(super) async fn upload(
    s: &AppState,
    client: &Client,
    peer: Uuid,
    envelope: &Envelope<TaskSubmit>,
) -> Result<()> {
    let Some(binding) = binding(&envelope.payload) else {
        return Ok(());
    };
    let bytes = s.store.approved_outbound_input(peer, envelope, &binding)?;
    hmesh_runtime::input_patch::check_bytes(&binding.patch, &bytes)
        .map_err(|e| MeshError::input(e.to_string()))?;
    let native = envelope.origin_authorization.map(|origin| RequestBinding {
        kind: DelegationKind::Task,
        request_id: envelope.request_id,
        origin,
    });
    let mut offset =
        match verified_offset(client, &binding, envelope.expected_ledger, native, &bytes).await {
            Ok(offset) => offset,
            Err(error) if capabilities::route_absent(&error) => 0,
            Err(error) => return Err(error),
        };
    while offset < bytes.len() {
        if let Some(proof) = envelope.origin_authorization {
            s.store
                .native_retry_allowed(envelope.sender_node_id, peer, proof)?;
        }
        s.store.require_outbound_input_review(peer, envelope)?;
        let end = (offset + CHUNK_BYTES).min(bytes.len());
        let chunk = Chunk {
            binding: binding.clone(),
            offset,
            data_base64: STANDARD.encode(&bytes[offset..end]),
            expected_ledger: envelope.expected_ledger,
            native_binding: native,
        };
        let cursor: Cursor = client.post("/hmesh/v1/input-patches/chunk", &chunk).await?;
        if !(end..=bytes.len()).contains(&cursor.next_offset) {
            return Err(MeshError::new(
                ErrorCode::TaskConflict,
                "executor returned an invalid Git input cursor",
            ));
        }
        offset = cursor.next_offset;
    }
    if let Some(proof) = envelope.origin_authorization {
        s.store
            .native_retry_allowed(envelope.sender_node_id, peer, proof)?;
    }
    s.store.require_outbound_input_review(peer, envelope)
}

async fn verified_offset(
    client: &Client,
    binding: &PatchBinding,
    expected_ledger: Option<Uuid>,
    native_binding: Option<RequestBinding>,
    bytes: &[u8],
) -> Result<usize> {
    let cursor: ResumeCursor = client
        .post(
            "/hmesh/v1/input-patches/cursor",
            &ResumeProbe {
                binding: binding.clone(),
                expected_ledger,
                native_binding,
            },
        )
        .await?;
    if bytes
        .get(..cursor.next_offset)
        .is_none_or(|prefix| hmesh_security::sha256_hex(prefix) != cursor.prefix_sha256)
    {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "executor's saved Git input prefix does not match the frozen bytes",
        ));
    }
    Ok(cursor.next_offset)
}

pub(super) async fn observe_upload(
    s: &AppState,
    client: &Client,
    peer: Uuid,
    envelope: &Envelope<TaskSubmit>,
    executor_ledger: Uuid,
) -> Option<TransferProgress> {
    let binding = binding(&envelope.payload)?;
    let bytes = s
        .store
        .approved_outbound_input(peer, envelope, &binding)
        .ok()?;
    hmesh_runtime::input_patch::check_bytes(&binding.patch, &bytes).ok()?;
    let received_bytes = verified_offset(
        client,
        &binding,
        Some(executor_ledger),
        envelope.origin_authorization.map(|origin| RequestBinding {
            kind: DelegationKind::Task,
            request_id: envelope.request_id,
            origin,
        }),
        &bytes,
    )
    .await
    .ok()?;
    s.store.require_outbound_input_review(peer, envelope).ok()?;
    Some(TransferProgress {
        received_bytes,
        size_bytes: bytes.len(),
    })
}
