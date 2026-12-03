//! Read-only delivery of sealed task snapshots, with a separate export grant.
use super::*;
use base64::Engine;
use std::path::PathBuf;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeliveryQuery {
    artifact_id: Option<String>,
    #[serde(default)]
    offset: u32,
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/local/requests/{id}/artifacts", get(outgoing))
        .route("/hmesh/v1/tasks/{id}/delivery", get(incoming))
}

fn valid_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

impl DeliveryQuery {
    fn validate(&self) -> Result<()> {
        if self.offset > hmesh_core::MAX_ARTIFACT_BYTES
            || self.artifact_id.as_deref().is_some_and(|id| !valid_id(id))
            || (self.artifact_id.is_none() && self.offset != 0)
        {
            return Err(MeshError::input("invalid artifact ID or byte offset"));
        }
        Ok(())
    }
}

fn artifact_id(task: Uuid, attempt: Uuid, name: &str) -> String {
    hmesh_security::sha256_hex(format!("artifact-v1:{task}:{attempt}:{name}").as_bytes())
}

async fn outgoing(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(request_id): Path<Uuid>,
    Query(query): Query<DeliveryQuery>,
) -> ApiResult<Value> {
    let profile = crate::native_delegation::require_request(
        &s,
        &headers,
        &c,
        hmesh_core::native_delegation::DelegationKind::Task,
        request_id,
    )?;
    query.validate()?;
    let (peer, envelope) = s.store.outbound_request(request_id)?;
    let id = envelope.payload.task_id;
    let mut value = if let Some(client) = outbound_client(&s, id)? {
        capabilities::require(&client, peer, &[capabilities::SNAPSHOT_DELIVERY]).await?;
        let mut path = format!("/hmesh/v1/tasks/{id}/delivery");
        if let Some(artifact) = &query.artifact_id {
            path.push_str(&format!("?artifact_id={artifact}&offset={}", query.offset));
        }
        let answer: Value = client.get(&path).await.map_err(|error| {
            if capabilities::route_absent(&error) {
                MeshError::new(
                    ErrorCode::UnsupportedVersion,
                    "executor does not provide artifact delivery",
                )
            } else {
                error
            }
        })?;
        if answer["task_id"] != json!(id) || answer.as_object().is_none() {
            return Err(MeshError::new(
                ErrorCode::TaskConflict,
                "artifact response did not match the request",
            )
            .into());
        }
        answer
    } else {
        let task = s.store.task(id)?;
        deliver_task(
            &s,
            Actor {
                node_id: s.card().node_id,
                owner: profile.is_none(),
            },
            &task,
            query,
        )?
    };
    value["request_id"] = json!(request_id);
    Ok(Json(value))
}

async fn incoming(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<DeliveryQuery>,
) -> ApiResult<Value> {
    let actor = s.actor(&headers, &c)?;
    query.validate()?;
    Ok(Json(deliver(&s, actor, id, query)?))
}

fn deliver(s: &AppState, actor: Actor, id: Uuid, query: DeliveryQuery) -> Result<Value> {
    let task = s.task_access(actor, id).map_err(|e| e.0)?;
    deliver_task(s, actor, &task, query)
}

fn deliver_task(
    s: &AppState,
    actor: Actor,
    task: &TaskRecord,
    query: DeliveryQuery,
) -> Result<Value> {
    let id = task.task_id;
    let (_, config) = s.store.agent(task.agent_id)?;
    let mut permitted = allowed_paths(s, actor, &task.request, &config);
    if permitted.is_empty() {
        return Err(MeshError::new(
            ErrorCode::PermissionDenied,
            "no task snapshot is currently authorized for delivery",
        ));
    }
    if task.status != TaskStatus::Succeeded {
        if task.request.test_recipe.is_none() || !task.status.is_terminal() {
            return Err(MeshError::new(
                ErrorCode::TaskConflict,
                "no completion snapshot is available for this execution",
            ));
        }
        permitted.retain(|path| *path == hmesh_core::test_recipe::EVIDENCE_PATH);
        if permitted.is_empty() {
            return Err(MeshError::new(
                ErrorCode::PermissionDenied,
                "sealed test evidence is not authorized for delivery",
            ));
        }
    }
    let attempt = task.last_attempt_id.ok_or_else(|| {
        MeshError::new(
            ErrorCode::TaskConflict,
            "task does not have a captured attempt",
        )
    })?;
    if let Some(wanted) = query.artifact_id.as_deref() {
        let path = permitted
            .into_iter()
            .find(|name| artifact_id(id, attempt, name) == wanted)
            .ok_or_else(|| {
                MeshError::new(
                    ErrorCode::PermissionDenied,
                    "artifact is unknown or is no longer authorized",
                )
            })?;
        let entry = s.store.artifact_chunk(id, attempt, path, query.offset)?;
        let Some(entry) = entry else {
            return Ok(
                json!({"task_id":id,"attempt_id":attempt,"artifact_id":wanted,"state":"not_captured"}),
            );
        };
        let Some(size) = entry.size else {
            return Ok(
                json!({"task_id":id,"attempt_id":attempt,"artifact_id":wanted,"state":unavailable(entry.error.as_deref())}),
            );
        };
        let offset = query.offset as usize;
        if offset > size {
            return Err(MeshError::input("byte offset exceeds this snapshot's size"));
        }
        let bytes = entry.bytes.unwrap_or_default();
        let next = offset + bytes.len();
        return Ok(json!({
            "task_id":id,"attempt_id":attempt,"artifact_id":wanted,"state":"available",
            "size_bytes":size,"offset":offset,"next_offset":(next < size).then_some(next),
            "data_base64":base64::engine::general_purpose::STANDARD.encode(bytes)
        }));
    }
    let Some(set) = s
        .store
        .artifact_set(id)?
        .filter(|set| set.attempt_id == attempt)
    else {
        let observation = if permitted.contains(&hmesh_core::test_recipe::EVIDENCE_PATH) {
            s.store.test_delivery(task)?
        } else {
            None
        };
        return Ok(
            json!({"task_id":id,"attempt_id":attempt,"state":"not_captured",
            "artifacts":[],"test_delivery":observation}),
        );
    };
    let workspace = s.store.workspace(id)?.unwrap_or_default();
    let artifacts: Vec<Value> = permitted.into_iter().map(|name| {
        let entry = set.entries.iter().find(|entry| entry.name == name);
        let id = artifact_id(id, attempt, name);
        if let Some(entry) = entry.filter(|entry| entry.bytes.is_some()) {
            let source = if name == hmesh_core::test_recipe::EVIDENCE_PATH { "test_recipe" } else { "project_file" };
            json!({"artifact_id":id,"path":name,"state":"available","size_bytes":entry.size_bytes,"sha256":entry.sha256,"source":source})
        } else {
            let mut item=json!({"artifact_id":id,"path":name,"state":unavailable(entry.and_then(|entry| entry.error.as_deref()))});
            if let Some(entry) = entry.filter(|entry| entry.sha256.is_some()) {
                item["size_bytes"]=json!(entry.size_bytes);
                item["sha256"]=json!(entry.sha256);
            }
            item
        }
    }).collect();
    Ok(json!({
        "task_id":id,"attempt_id":attempt,"state":"completion_snapshot","captured_at":set.captured_at,
        "expires_at":set.expires_at,
        "artifacts":artifacts,"actual_git":workspace["actual_git"],"input_patch_sha256":workspace["input_patch_sha256"],
        "acceptance":acceptance::visible_summary(s, actor, task)?
    }))
}

pub(super) fn allowed_paths<'a>(
    s: &AppState,
    actor: Actor,
    task: &'a TaskSubmit,
    config: &AgentConfig,
) -> Vec<&'a str> {
    if config.agent.project_id != task.project_id {
        return Vec::new();
    }
    let policy = s.current_policy();
    task.expected_artifacts
        .iter()
        .flatten()
        .filter(|path| config.project.artifact_paths.contains(path))
        .filter(|path| permits_export(&policy, actor, task, path))
        .filter_map(|path| path.to_str())
        .collect()
}

/// Existing tasks without a path manifest can still use explicitly exported
/// files for legacy verification. Binary delivery requires declared paths.
pub(super) fn readable_paths(
    s: &AppState,
    actor: Actor,
    task: &TaskRecord,
) -> Result<Vec<PathBuf>> {
    let (_, config) = s.store.agent(task.agent_id)?;
    if config.agent.project_id != task.project_id {
        return Ok(Vec::new());
    }
    let policy = s.current_policy();
    Ok(config
        .project
        .artifact_paths
        .into_iter()
        .filter(|path| {
            (actor.owner
                || task
                    .request
                    .expected_artifacts
                    .as_ref()
                    .is_none_or(|paths| paths.contains(path)))
                && permits_export(&policy, actor, &task.request, path)
        })
        .collect())
}

fn permits_export(
    policy: &Policy,
    actor: Actor,
    task: &TaskSubmit,
    path: &std::path::Path,
) -> bool {
    actor.owner
        || policy.artifact_exports.iter().any(|grant| {
            grant.peer == actor.node_id
                && grant.agent == task.target_agent_id
                && grant.project == task.project_id
                && grant.paths.iter().any(|allowed| allowed == path)
        })
}

pub(super) fn unavailable(error: Option<&str>) -> &'static str {
    match error {
        Some("purged_by_owner") => "purged_by_owner",
        Some("expired") => "expired",
        Some("snapshot_corrupt") => "snapshot_corrupt",
        Some(_) => "unavailable_at_completion",
        None => "not_captured",
    }
}
