//! Keeps native profile credentials and peer control exchange outside owner RPCs.
use super::*;
use hmesh_core::native_delegation::{
    BEARER_SCHEME, DelegationKind, DelegationScope, DeviceDirectoryChange, DeviceGrant,
    NativeProfile, OriginAuthorization, PROFILE_DIRECTORY, PresenceCard, RequestBinding,
    StartCheck, profile_credential_name,
};
use ring::hmac;
use std::path::PathBuf;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/local/native/profiles", get(profiles).post(create_profile))
        .route("/local/native/profiles/{id}", post(set_profile))
        .route("/local/native/profiles/{id}/rotate", post(rotate_profile))
        .route(
            "/local/native/profiles/{id}/usage-scope",
            post(set_usage_scope),
        )
        .route("/local/native/connect", post(connect))
        .route("/local/native/self", get(self_scope))
        .route(
            "/local/native/receivers/{id}",
            get(receiver_settings).post(set_receiver),
        )
        .route("/local/peers/{id}/device-grant", post(set_device_grant))
        .route(
            "/local/native/discovery/{id}",
            get(cached_cards).post(set_discovery),
        )
        .route("/hmesh/v1/native/control", post(control))
        .route("/hmesh/v1/native/agents/{profile}", get(scoped_agents))
        .route(
            "/local/native/discovery/{id}/settings",
            get(discovery_settings),
        )
        .route(
            "/hmesh/v1/native/requests/{kind}/{id}/waiting-origin",
            get(waiting_origin),
        )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceGrantChange {
    enabled: bool,
}

async fn set_device_grant(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(peer): Path<Uuid>,
    Json(change): Json<DeviceGrantChange>,
) -> ApiResult<DeviceGrant> {
    s.owner(&headers, &c)?;
    s.store.set_device_grant(peer, change.enabled)?;
    s.agent_network.changed.notify_one();
    s.store.expire_revoked_tasks()?;
    reap(&s)?;
    Ok(Json(s.store.device_grant_status(peer)?))
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("authorization")?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")?
        .strip_prefix(BEARER_SCHEME)
}

fn unauthorized() -> ApiError {
    MeshError::new(
        ErrorCode::Unauthenticated,
        "a valid native MCP profile credential is required",
    )
    .into()
}

pub(super) fn caller(
    s: &AppState,
    h: &HeaderMap,
    c: &ConnectionIdentity,
) -> std::result::Result<Option<Uuid>, ApiError> {
    let Some(token) = bearer(h) else {
        return Ok(None);
    };
    if !c.address.ip().is_loopback()
        || c.fingerprint.as_deref() != Some(&s.instance.card.fingerprint)
    {
        return Err(unauthorized());
    }
    let (id, secret) = token.split_once(':').ok_or_else(unauthorized)?;
    let id = Uuid::parse_str(id).map_err(|_| unauthorized())?;
    if secret.len() != 64 || !secret.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(unauthorized());
    }
    let expected = s
        .store
        .active_native_credential(id)?
        .ok_or_else(unauthorized)?;
    let expected = hex::decode(expected).map_err(internal)?;
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    hmac::verify(&key, id.as_bytes(), &expected).map_err(|_| unauthorized())?;
    Ok(Some(id))
}

pub(super) fn owner_or_caller(
    s: &AppState,
    h: &HeaderMap,
    c: &ConnectionIdentity,
) -> std::result::Result<Option<Uuid>, ApiError> {
    let profile = caller(s, h, c)?;
    if profile.is_none() {
        s.owner(h, c)?;
    }
    Ok(profile)
}

pub(super) fn source(
    s: &AppState,
    h: &HeaderMap,
    c: &ConnectionIdentity,
    target: Uuid,
) -> std::result::Result<Option<OriginAuthorization>, ApiError> {
    owner_or_caller(s, h, c)?
        .map(|id| s.store.native_origin(id, target != s.card().node_id))
        .transpose()
        .map_err(Into::into)
}

pub(super) fn require_request(
    s: &AppState,
    h: &HeaderMap,
    c: &ConnectionIdentity,
    kind: DelegationKind,
    id: Uuid,
) -> std::result::Result<Option<Uuid>, ApiError> {
    let caller = owner_or_caller(s, h, c)?;
    if let Some(profile) = caller
        && s.store.native_request_owner(s.card().node_id, kind, id)? != Some(profile)
    {
        return Err(MeshError::new(
            ErrorCode::TaskUnknown,
            "unknown request for this Agent profile",
        )
        .into());
    }
    Ok(caller)
}

pub(super) fn require_legacy_allowed(s: &AppState, actor: Actor, agent: Uuid) -> Result<()> {
    if !actor.owner && s.store.native_receiver_configured(agent)? {
        return Err(MeshError::new(
            ErrorCode::PermissionDenied,
            "this Agent requires a profile-authenticated delegation",
        ));
    }
    Ok(())
}

pub(super) fn require_receiver(
    s: &AppState,
    sender: Uuid,
    proof: OriginAuthorization,
    kind: DelegationKind,
    agent: Uuid,
    project: &str,
) -> Result<()> {
    if proof.profile_id.is_nil()
        || proof.generation < 0
        || !s
            .store
            .native_receiver_allowed(sender, proof.profile_id, agent, project, Some(kind))?
    {
        return Err(MeshError::new(
            ErrorCode::PermissionDenied,
            "the receiving Agent has not granted this native profile access to the project",
        ));
    }
    let (card, _) = s.store.agent(agent)?;
    if !receiver_configuration_current(s, card.harness, agent)?
        || !card.probe.version_supported
        || card.probe.managed_run != "passed"
        || !matches!(card.availability.as_str(), "idle" | "busy")
    {
        return Err(MeshError::new(
            ErrorCode::AgentUnavailable,
            "the receiving Agent must pass a managed run on this computer",
        ));
    }
    Ok(())
}

fn receiver_configuration_current(s: &AppState, harness: HarnessKind, agent: Uuid) -> Result<bool> {
    let profile = s.store.primary_native_profile(harness)?;
    let key = profile.as_ref().and_then(|profile| {
        (profile.receiver_agent_id.unwrap_or(profile.profile_id) == agent)
            .then_some(profile.configuration_key.as_ref())
            .flatten()
    });
    Ok(key.is_none_or(|key| {
        hmesh_runtime::agent_inventory::native_configuration_key(harness).as_ref() == Some(key)
    }))
}

pub(super) fn check_execution(
    s: &AppState,
    kind: DelegationKind,
    id: Uuid,
    sender: Uuid,
    agent: Uuid,
    project: &str,
) -> Result<()> {
    if let Some((profile, revoked)) = s.store.native_execution_origin(kind, id)? {
        if revoked {
            return Err(MeshError::new(
                ErrorCode::PermissionDenied,
                "origin Agent's delegation authorization was withdrawn",
            ));
        }
        require_receiver(
            s,
            sender,
            OriginAuthorization {
                profile_id: profile,
                generation: 0,
            },
            kind,
            agent,
            project,
        )?;
    }
    Ok(())
}

async fn self_scope(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    h: HeaderMap,
) -> ApiResult<Value> {
    let profile = caller(&s, &h, &c)?.ok_or_else(unauthorized)?;
    let p = s.store.native_profile(profile)?;
    Ok(Json(json!({"scope":p.scope,"harness":p.harness})))
}

async fn profiles(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    h: HeaderMap,
) -> ApiResult<Vec<Value>> {
    s.owner(&h, &c)?;
    let online = {
        let mut connections = s.native_connections.lock().unwrap();
        expire_connections(&mut connections);
        connections.clone()
    };
    let mut profiles = Vec::new();
    for profile in s.store.native_profiles()? {
        let selected = s.store.native_profile_selected(&profile)?;
        let mut value = json!(profile);
        value["selected"] = json!(selected);
        value["needs_selection"] =
            json!(!selected && s.store.primary_native_profile(profile.harness)?.is_none());
        value["usage_scope"] = json!(s.store.native_usage_scope(profile.profile_id)?);
        value["connection_state"] = json!(if profile.detached {
            "detached"
        } else if !selected {
            "needs_selection"
        } else if s
            .store
            .active_native_credential(profile.profile_id)?
            .is_none()
        {
            "not_configured"
        } else if online.keys().any(|(id, _)| *id == profile.profile_id) {
            "online"
        } else if profile.registered_at.is_some() {
            "disconnected"
        } else {
            "awaiting_connection"
        });
        let digests = online
            .iter()
            .filter(|((id, _), _)| *id == profile.profile_id)
            .map(|(_, (_, hash))| hash.as_deref())
            .collect::<Vec<_>>();
        if !digests.is_empty() {
            let build = maintenance::running_build().map_err(internal)?;
            value["mcp_build"] = json!(
                if digests.iter().flatten().any(|sha| **sha != build.sha256) {
                    "different"
                } else if digests.contains(&None) {
                    "unknown"
                } else {
                    "match"
                }
            );
        }
        profiles.push(value);
    }
    Ok(Json(profiles))
}

async fn set_usage_scope(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(scope): Json<hmesh_core::progress::native_usage::Scope>,
) -> ApiResult<Value> {
    s.owner(&headers, &c)?;
    s.store.set_native_usage_scope(id, scope)?;
    Ok(Json(json!({"usage_scope":scope})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewProfile {
    harness: HarnessKind,
    label: String,
    agent_id: Option<Uuid>,
}

async fn create_profile(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    h: HeaderMap,
    Json(request): Json<NewProfile>,
) -> ApiResult<NativeProfile> {
    s.owner(&h, &c)?;
    let _guard = crate::agent_inventory::local_config_change(&s)?;
    if request.harness != HarnessKind::Acp
        && !hmesh_core::agent_inventory::MCP_INSTALL_KINDS.contains(&request.harness.as_str())
        && let Some(profile) = s.store.primary_native_profile(request.harness)?
        && profile.detached
        && request
            .agent_id
            .is_none_or(|id| id == profile.profile_id || Some(id) == profile.receiver_agent_id)
    {
        return Ok(Json(reactivate_profile(&s, profile)?));
    }
    let id = if let Some(id) = request.agent_id {
        let (card, _) = s.store.agent(id)?;
        if card.harness != request.harness {
            return Err(MeshError::input("existing Agent uses a different harness").into());
        }
        id
    } else {
        Uuid::new_v4()
    };
    Ok(Json(provision(&s, id, request.harness, request.label)?))
}

pub(super) fn provision(
    s: &AppState,
    id: Uuid,
    harness: HarnessKind,
    label: String,
) -> std::result::Result<NativeProfile, ApiError> {
    if label.trim().is_empty() || label.len() > 120 || label.chars().any(char::is_control) {
        return Err(
            MeshError::input("profile label must contain 1 to 120 bytes of display text").into(),
        );
    }
    if s.store.native_profiles()?.len() >= 128 {
        return Err(
            MeshError::new(ErrorCode::RateLimited, "native MCP profile limit reached").into(),
        );
    }
    if s.store.native_profile_credential(id)?.is_some() {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "this native MCP profile is already bound",
        )
        .into());
    }
    let profile = new_profile(id, harness, label);
    let (secret, digest, path) = profile_credential(s, profile.profile_id, None)?;
    hmesh_security::write_private_new(&path, secret.as_bytes()).map_err(internal)?;
    if let Err(error) = s.store.add_native_profile(&profile, &digest) {
        let _ = fs::remove_file(path);
        return Err(error.into());
    }
    s.agent_network.changed.notify_one();
    Ok(profile)
}

pub(super) fn new_profile(id: Uuid, harness: HarnessKind, label: String) -> NativeProfile {
    NativeProfile {
        profile_id: id,
        receiver_agent_id: None,
        harness,
        label,
        registered_at: None,
        last_connected_at: None,
        mcp_verified_at: None,
        discoverable: false,
        scope: DelegationScope::Denied,
        local_generation: 0,
        cross_generation: 0,
        detached: false,
        detached_at: None,
        detach_cleanup: None,
        configuration_key: None,
        installation: None,
    }
}

pub(super) fn profile_credential(
    s: &AppState,
    id: Uuid,
    installation: Option<Uuid>,
) -> std::result::Result<(String, String, PathBuf), ApiError> {
    let secret = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let digest = hex::encode(hmac::sign(&key, id.as_bytes()).as_ref());
    let dir = s.instance.dir.join(PROFILE_DIRECTORY);
    fs::create_dir_all(&dir).map_err(internal)?;
    hmesh_security::secure_directory(&dir).map_err(internal)?;
    Ok((
        secret,
        digest,
        dir.join(profile_credential_name(id, installation)),
    ))
}

pub(super) fn reactivate_profile(
    s: &AppState,
    profile: NativeProfile,
) -> std::result::Result<NativeProfile, ApiError> {
    if profile.detach_pending() {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "finish Agent cleanup before reconnecting",
        )
        .into());
    }
    if !profile.detached {
        return Ok(profile);
    }
    let (secret, digest, path) = profile_credential(s, profile.profile_id, profile.installation)?;
    atomic_write(&path, secret.as_bytes()).map_err(internal)?;
    s.store
        .reactivate_native_profile(profile.profile_id, &digest)
        .map_err(Into::into)
}

async fn rotate_profile(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Json(_): Json<Value>,
) -> ApiResult<NativeProfile> {
    s.owner(&h, &c)?;
    let _guard = crate::agent_inventory::local_config_change(&s)?;
    let profile = s.store.native_profile(id)?;
    if profile.detached || !s.store.native_profile_selected(&profile)? {
        return Err(MeshError::input(
            "reconnect the detached profile before rotating its credential",
        )
        .into());
    }
    let (secret, digest, path) = profile_credential(&s, id, profile.installation)?;
    atomic_write(&path, secret.as_bytes()).map_err(internal)?;
    let profile = s.store.replace_native_profile_credential(id, &digest)?;
    s.native_connections
        .lock()
        .unwrap()
        .retain(|(profile, _), _| *profile != id);
    s.store.audit(
        None,
        "native.credential.rotate",
        &id.to_string(),
        "updated",
        Uuid::new_v4(),
    )?;
    Ok(Json(profile))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileChange {
    scope: DelegationScope,
    discoverable: bool,
}

async fn set_profile(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Json(change): Json<ProfileChange>,
) -> ApiResult<NativeProfile> {
    s.owner(&h, &c)?;
    let profile =
        s.store
            .set_native_scope(s.card().node_id, id, change.scope, change.discoverable)?;
    s.agent_network.changed.notify_one();
    s.store.audit(
        None,
        "native.delegation.change",
        &id.to_string(),
        "updated",
        Uuid::new_v4(),
    )?;
    reap(&s)?;
    Ok(Json(profile))
}

pub(super) type NativeConnections = HashMap<(Uuid, Uuid), (std::time::Instant, Option<String>)>;

fn expire_connections(connections: &mut NativeConnections) {
    connections.retain(|_, (last_seen, _)| last_seen.elapsed().as_secs() < 45);
}

#[derive(Deserialize)]
struct ConnectionUpdate {
    build_sha256: Option<String>,
    connection_id: Option<Uuid>,
    #[serde(default)]
    disconnected: bool,
    #[serde(default)]
    verification_only: bool,
}

async fn connect(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    h: HeaderMap,
    Json(update): Json<ConnectionUpdate>,
) -> ApiResult<Value> {
    let profile = caller(&s, &h, &c)?.ok_or_else(unauthorized)?;
    if update.verification_only {
        return Ok(Json(json!({"connection_leases": false})));
    }
    let Some(id) = update.connection_id else {
        let profile = s.store.note_native_connection(profile)?;
        s.agent_network.changed.notify_one();
        return Ok(Json(json!(profile)));
    };
    let mut connections = s.native_connections.lock().unwrap();
    expire_connections(&mut connections);
    let key = (profile, id);
    if update.disconnected {
        if connections.remove(&key).is_some() {
            s.agent_network.changed.notify_one();
        }
        return Ok(Json(json!(s.store.native_profile(profile)?)));
    }
    let value = if connections.contains_key(&key) {
        s.store.native_profile(profile)?
    } else {
        let value = s.store.note_native_connection(profile)?;
        s.agent_network.changed.notify_one();
        value
    };
    let hash = update
        .build_sha256
        .filter(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()));
    connections.insert(key, (std::time::Instant::now(), hash));
    let mut reply = json!(value);
    reply["connection_leases"] = json!(true);
    Ok(Json(reply))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReceiverChange {
    enabled: bool,
    source_node: Option<Uuid>,
    source_profile: Option<Uuid>,
    project: Option<String>,
    projects: Option<Vec<String>>,
    operation: Option<DelegationKind>,
    directories: Option<Vec<DeviceDirectoryChange>>,
}

fn check_receiver_project(s: &AppState, config: &AgentConfig, project: &str) -> Result<()> {
    let available = if project == config.agent.project_id {
        config.project.root.is_dir()
    } else {
        s.store
            .project(project)
            .is_ok_and(|value| !value.hidden && value.path.is_dir())
    };
    if available {
        Ok(())
    } else {
        Err(MeshError::new(
            ErrorCode::ProjectNotFound,
            "the selected project's directory is unavailable",
        ))
    }
}

async fn set_receiver(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Json(change): Json<ReceiverChange>,
) -> ApiResult<Value> {
    s.owner(&h, &c)?;
    let (card, mut config) = s.store.agent(id)?;
    if change.enabled && !receiver_configuration_current(&s, card.harness, id)? {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "switch the current Agent to this client configuration before enabling reception",
        )
        .into());
    }
    let projects = match (change.project, change.projects) {
        (Some(project), None) => Some(vec![project]),
        (None, projects) => projects,
        _ => return Err(MeshError::input("provide either project or projects").into()),
    };
    match (
        change.source_node,
        change.source_profile,
        projects,
        change.directories,
    ) {
        (None, None, None, None) if change.operation.is_none() => {
            if change.enabled {
                config.project.root = std::fs::canonicalize(&config.project.root)
                    .ok()
                    .filter(|path| path.is_dir())
                    .ok_or_else(|| {
                        MeshError::new(
                            ErrorCode::ProjectNotFound,
                            "the registered project directory is unavailable",
                        )
                    })?;
                if config.agent.session_project_id() != config.agent.project_id {
                    let project = s.store.project(config.agent.session_project_id())?;
                    if project.hidden || !project.path.is_dir() {
                        return Err(MeshError::new(
                            ErrorCode::ProjectNotFound,
                            "the default session project directory is unavailable",
                        )
                        .into());
                    }
                }
                let checked_config = serde_json::to_vec(&config).map_err(internal)?;
                let probe = hmesh_adapters::probe(
                    &config,
                    &s.instance
                        .dir
                        .join("probes")
                        .join(Uuid::new_v4().to_string()),
                )
                .await
                .map_err(|_| {
                    MeshError::new(
                        ErrorCode::AgentUnavailable,
                        "the selected ACP entry could not be initialized",
                    )
                })?;
                if !probe.version_supported
                    || card.probe.managed_run != "passed"
                    || !matches!(card.availability.as_str(), "idle" | "busy")
                {
                    return Err(MeshError::new(
                        ErrorCode::AgentUnavailable,
                        "run Agent verification on this computer before enabling native reception",
                    )
                    .into());
                }
                let (latest_card, latest) = s.store.agent(id)?;
                if serde_json::to_vec(&latest).map_err(internal)? != checked_config
                    || latest_card.probe.managed_run != "passed"
                    || !matches!(latest_card.availability.as_str(), "idle" | "busy")
                {
                    return Err(MeshError::new(
                        ErrorCode::TaskConflict,
                        "Agent configuration changed during the ACP check",
                    )
                    .into());
                }
            }
            s.store.set_native_receiver(id, change.enabled)?
        }
        (Some(node), None, None, Some(directories))
            if change.enabled && change.operation.is_none() =>
        {
            if node == s.card().node_id {
                return Err(MeshError::input(
                    "native Agents on this computer already have local access",
                )
                .into());
            }
            require_trusted(&s, node)?;
            if !(1..=128).contains(&directories.len()) {
                return Err(MeshError::input("select between 1 and 128 projects").into());
            }
            let mut seen = std::collections::HashSet::new();
            for directory in &directories {
                hmesh_core::projects::validate_project_id(&directory.project)?;
                if !seen.insert(&directory.project)
                    || [&directory.expected, &directory.operations]
                        .iter()
                        .any(|ops| ops.len() > 2 || ops.len() == 2 && ops[0] == ops[1])
                {
                    return Err(MeshError::input(
                        "directory permissions must not contain duplicate entries",
                    )
                    .into());
                }
                if directory.operations.contains(&DelegationKind::Task)
                    && directory.project != config.agent.project_id
                {
                    return Err(MeshError::input(
                        "one-shot task permissions apply only to the Agent's registered directory",
                    )
                    .into());
                }
                if directory
                    .operations
                    .iter()
                    .any(|kind| !directory.expected.contains(kind))
                {
                    check_receiver_project(&s, &config, &directory.project)?;
                }
            }
            s.store
                .update_native_device_directories(node, id, &directories)?;
        }
        (Some(node), profile, Some(mut projects), None) => {
            require_trusted(&s, node)?;
            if node == s.card().node_id {
                let profile = profile.ok_or_else(|| {
                    MeshError::input("native Agents on this computer already have local access")
                })?;
                s.store.native_profile(profile)?;
            } else if profile.is_some_and(|id| id.is_nil()) {
                return Err(MeshError::input("omit source_profile to authorize a device").into());
            }
            if projects.is_empty() || projects.len() > 128 {
                return Err(MeshError::input("select between 1 and 128 projects").into());
            }
            projects.sort_unstable();
            projects.dedup();
            for project in &projects {
                hmesh_core::projects::validate_project_id(project)?;
                if !change.enabled {
                    continue;
                }
                if profile.is_none()
                    && project != &config.agent.project_id
                    && change.operation != Some(DelegationKind::Session)
                {
                    return Err(MeshError::input(
                        "one-shot task permissions apply only to the Agent's registered directory",
                    )
                    .into());
                }
                check_receiver_project(&s, &config, project)?;
            }
            s.store.set_native_receiver_grants(
                node,
                profile.unwrap_or(Uuid::nil()),
                id,
                &projects,
                change.operation,
                change.enabled,
            )?;
        }
        _ => {
            return Err(
                MeshError::input("specify source_node and project for a device grant").into(),
            );
        }
    }
    s.agent_network.changed.notify_one();
    s.store.audit(
        None,
        "native.receiver.change",
        &id.to_string(),
        "updated",
        Uuid::new_v4(),
    )?;
    reap(&s)?;
    Ok(Json(json!({"agent_id":id,"enabled":change.enabled})))
}

async fn receiver_settings(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<Value> {
    s.owner(&headers, &c)?;
    let (card, config) = s.store.agent(id)?;
    let local = s.card().node_id;
    let enabled = s.store.native_receiver_enabled(id)?;
    let mut sources = vec![
        json!({"node_id":local,"cards":s.store.selected_native_profiles()?.into_iter().filter(|p| p.registered_at.is_some()).map(|p| json!({"profile_id":p.profile_id,"label":p.label})).collect::<Vec<_>>()}),
    ];
    let peers = s.store.peers()?;
    let devices: Vec<_> = peers
        .iter()
        .filter(|peer| peer.status == "trusted")
        .map(|peer| json!({"node_id":peer.card.node_id,"name":peer.card.display_name}))
        .collect();
    for peer in peers.iter().filter(|peer| peer.status == "trusted") {
        let id = peer.card.node_id;
        sources.push(json!({"node_id":id,"cards":s.store.native_cards(id)?}));
    }
    let mut grants = s.store.native_receiver_grants(id)?;
    for grant in &mut grants {
        let node =
            serde_json::from_value::<Uuid>(grant["source_node"].clone()).map_err(internal)?;
        let profile = serde_json::from_value::<Option<Uuid>>(grant["source_profile"].clone())
            .map_err(internal)?
            .unwrap_or(Uuid::nil());
        let operation = serde_json::from_value::<DelegationKind>(grant["operation"].clone())
            .map_err(internal)?;
        let project = grant["project"].as_str().unwrap_or_default();
        let actor = Actor {
            node_id: node,
            owner: node == local,
        };
        let reason = if !enabled {
            Some("receiver_disabled")
        } else if !actor.owner && s.task_decision(actor) == Decision::Denied {
            Some("device_denied")
        } else if node != local && !crate::agent_access::can_use(&s, actor, id, project) {
            Some("peer_project_denied")
        } else if card.probe.managed_run != "passed"
            || !matches!(card.availability.as_str(), "idle" | "busy")
        {
            Some("agent_unverified")
        } else if !s
            .store
            .native_receiver_allowed(node, profile, id, project, Some(operation))?
        {
            Some("project_changed")
        } else {
            None
        };
        grant["blocked_by"] = json!(reason);
    }
    Ok(Json(json!({
        "enabled":enabled,
        "configured":s.store.native_receiver_configured(id)?,
        "own_project_id":config.agent.project_id,
        "own_project_path":config.project.root,
        "workspace":hmesh_core::projects::AgentWorkspace::from(&config.project),
        "default_project_id":config.agent.session_project_id(),
        "grants":grants,"sources":sources,"devices":devices,"directory_editor":true,
    })))
}

fn require_trusted(s: &AppState, node: Uuid) -> Result<()> {
    if node != s.card().node_id && s.store.peer(node)?.status != "trusted" {
        return Err(MeshError::new(
            ErrorCode::PermissionDenied,
            "peer is not trusted",
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Discover {
    enabled: bool,
}

async fn set_discovery(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Json(request): Json<Discover>,
) -> ApiResult<Value> {
    s.owner(&h, &c)?;
    require_trusted(&s, id)?;
    s.store.set_native_discovery(id, request.enabled)?;
    s.agent_network.changed.notify_one();
    if !request.enabled {
        s.agent_network.withdraw(id);
    }
    if !request.enabled
        && let Ok(peer) = s.store.peer(id)
        && let Ok(client) = s.peer_client(&peer)
    {
        tokio::spawn(async move {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                client.post::<_, Reply>("/hmesh/v1/native/control", &Request::default()),
            )
            .await;
        });
    }
    Ok(Json(json!({"enabled":request.enabled})))
}

async fn cached_cards(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<Vec<PresenceCard>> {
    if let Some(profile) = owner_or_caller(&s, &h, &c)? {
        s.store.native_origin(profile, id != s.card().node_id)?;
    }
    require_trusted(&s, id)?;
    Ok(Json(if id == s.card().node_id {
        cards(&s, id)?
    } else {
        s.store.native_cards(id)?
    }))
}

async fn scoped_agents(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(profile): Path<Uuid>,
) -> ApiResult<Vec<AgentCard>> {
    let actor = s.actor(&headers, &c)?;
    require_trusted(&s, actor.node_id)?;
    let mut cards = crate::agent_access::visible(&s, actor)?;
    for card in &mut cards {
        card.project_ids.retain(|project| {
            crate::agent_access::can_use(&s, actor, card.agent_id, project)
                && s.store
                    .native_receiver_allowed(actor.node_id, profile, card.agent_id, project, None)
                    .unwrap_or(false)
        });
    }
    cards.retain(|card| !card.project_ids.is_empty());
    Ok(Json(cards))
}

async fn discovery_settings(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<Value> {
    s.owner(&headers, &c)?;
    require_trusted(&s, id)?;
    Ok(Json(json!({
        "enabled":s.store.native_discovery_enabled(id)?,
        "cards":s.store.native_card_observations(id)?,
    })))
}

pub(super) fn cards(s: &AppState, peer: Uuid) -> Result<Vec<PresenceCard>> {
    let device_grant = s.store.device_grant(peer)?;
    Ok(s.store
        .selected_native_profiles()?
        .into_iter()
        .filter_map(|profile| {
            let agent = profile.receiver_agent_id.unwrap_or(profile.profile_id);
            Some(PresenceCard {
                profile_id: profile.profile_id,
                receiver_agent_id: profile.receiver_agent_id,
                harness: profile.harness,
                label: profile.label,
                last_connected_at: profile
                    .last_connected_at
                    .filter(|_| profile.discoverable || profile.installation.is_some())?,
                last_observed_at: None,
                stale: false,
                accepts_delegation: receiver_configuration_current(s, profile.harness, agent)
                    .unwrap_or(false)
                    && s.store.native_receiver_enabled(agent).unwrap_or(false)
                    && s.store.agent(agent).is_ok_and(|(card, _)| {
                        card.probe.version_supported
                            && card.probe.managed_run == "passed"
                            && matches!(card.availability.as_str(), "idle" | "busy")
                    })
                    && device_grant.unwrap_or_else(|| {
                        s.store.native_receiver_grants(agent).is_ok_and(|grants| {
                            grants.into_iter().any(|grant| {
                                let project = grant["project"].as_str().unwrap_or_default();
                                let Ok(source) = serde_json::from_value::<Option<Uuid>>(
                                    grant["source_profile"].clone(),
                                ) else {
                                    return false;
                                };
                                grant["source_node"] == json!(peer)
                                    && crate::agent_access::can_use(
                                        s,
                                        Actor {
                                            node_id: peer,
                                            owner: peer == s.card().node_id,
                                        },
                                        agent,
                                        project,
                                    )
                                    && s.store
                                        .native_receiver_allowed(
                                            peer,
                                            source.unwrap_or(Uuid::nil()),
                                            agent,
                                            project,
                                            None,
                                        )
                                        .unwrap_or(false)
                            })
                        })
                    }),
            })
        })
        .take(128)
        .collect())
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    discovery: bool,
    cards: Option<Vec<PresenceCard>>,
    revocations: Vec<RequestBinding>,
    start_permits: Vec<StartCheck>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    discovery: bool,
    cards: Option<Vec<PresenceCard>>,
    acknowledged: Vec<RequestBinding>,
    waiting: Vec<StartCheck>,
}

pub(super) fn reap(s: &AppState) -> Result<()> {
    s.store.reap_native_tasks()?;
    sessions::reap_shared_pending(s);
    sessions::reap_native_pending(s);
    sessions::reap_running_native_sessions(s);
    Ok(())
}

async fn waiting_origin(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    h: HeaderMap,
    Path((kind, id)): Path<(DelegationKind, Uuid)>,
) -> ApiResult<bool> {
    let actor = s.actor(&h, &c)?;
    Ok(Json(s.store.native_waiting_on_origin(
        actor.node_id,
        s.card().node_id,
        kind,
        id,
    )?))
}

pub(super) async fn remote_waiting_origin(client: &Client, kind: DelegationKind, id: Uuid) -> bool {
    client
        .get::<bool>(&format!(
            "/hmesh/v1/native/requests/{}/{id}/waiting-origin",
            kind.as_str()
        ))
        .await
        .unwrap_or(false)
}

async fn control(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    h: HeaderMap,
    Json(request): Json<Request>,
) -> ApiResult<Reply> {
    let actor = s.actor(&h, &c)?;
    if actor.owner
        || request.revocations.len() > 128
        || request.start_permits.len() > 128
        || request.cards.as_ref().is_some_and(|cards| {
            cards.len() > 128
                || cards
                    .iter()
                    .any(|card| card.label.len() > 120 || card.label.chars().any(char::is_control))
        })
    {
        return Err(MeshError::input("invalid paired native control exchange").into());
    }
    let peer = actor.node_id;
    let local = s.card().node_id;
    s.store
        .apply_native_revocations(peer, local, &request.revocations)?;
    reap(&s)?;
    if let Some(_dispatch) = crate::maintenance::dispatch(&s).await {
        s.store
            .apply_native_start_checks(peer, local, &request.start_permits)?;
    }
    let discovery = s.store.native_discovery_enabled(peer)?;
    if !discovery || !request.discovery {
        s.agent_network.withdraw(peer);
    }
    if discovery && (!request.discovery || request.cards.is_some()) {
        s.store
            .save_native_cards(peer, request.cards.as_deref().filter(|_| request.discovery))?;
    }
    // Advertise consent first. Cards cross the wire only after the peer also declares consent.
    Ok(Json(Reply {
        discovery,
        cards: if request.discovery && discovery {
            Some(cards(&s, peer)?)
        } else {
            None
        },
        acknowledged: request.revocations,
        waiting: s.store.native_start_checks(peer, local)?,
    }))
}

async fn exchange(s: &AppState, peer: &Peer) -> Result<()> {
    let remote = peer.card.node_id;
    let local = s.card().node_id;
    let client = s.peer_client(peer)?;
    let discovery = s.store.native_discovery_enabled(remote)?;
    let revocations = s.store.pending_native_revocations(local, remote)?;
    if !discovery && revocations.is_empty() && !s.store.has_native_outbound(local, remote)? {
        return Ok(());
    }
    let mut request = Request {
        discovery,
        revocations,
        ..Default::default()
    };
    let reply: Reply = client.post("/hmesh/v1/native/control", &request).await?;
    // Only acknowledge entries actually sent in this exchange.
    s.store.acknowledge_native_revocations(
        local,
        remote,
        &reply
            .acknowledged
            .into_iter()
            .filter(|entry| request.revocations.contains(entry))
            .collect::<Vec<_>>(),
    )?;
    if discovery {
        s.store
            .save_native_cards(remote, reply.cards.as_deref().filter(|_| reply.discovery))?;
    }
    if !discovery || !reply.discovery {
        s.agent_network.withdraw(remote);
    }
    request.revocations.clear();
    if discovery && reply.discovery {
        request.cards = Some(cards(s, remote)?);
    }
    let dispatch = crate::maintenance::dispatch(s).await;
    if dispatch.is_some() {
        for check in reply.waiting.into_iter().take(128) {
            if s.store.verify_native_start(local, remote, &check)? {
                request.start_permits.push(check);
            }
        }
    }
    if request.cards.is_some() || !request.start_permits.is_empty() {
        let _: Reply = client.post("/hmesh/v1/native/control", &request).await?;
    }
    Ok(())
}

pub(super) async fn run(s: AppState) {
    let mut stop = s.shutdown.subscribe();
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = stop.changed() => break,
            _ = tick.tick() => {},
            _ = s.agent_network.changed.notified() => {},
        }
        sessions::reap_native_pending(&s);
        sessions::reap_running_native_sessions(&s);
        let Ok(peers) = s.store.peers() else {
            continue;
        };
        let peers = peers
            .into_iter()
            .filter(|peer| peer.status == "trusted" && s.reaches(peer));
        use futures_util::{StreamExt, stream};
        let state = &s;
        let exchanges = stream::iter(peers).for_each_concurrent(8, |peer| async move {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(4), exchange(state, &peer))
                .await;
        });
        tokio::select! { _ = stop.changed() => break, _ = exchanges => {} }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn socket(instance: &mut Instance) -> TcpListener {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        instance.card.endpoint = format!("https://{}", listener.local_addr().unwrap());
        listener
    }

    fn serve_fixture(
        instance: Arc<Instance>,
        store: Store,
        listener: TcpListener,
        stop: watch::Sender<bool>,
    ) -> (AppState, tokio::task::JoinHandle<anyhow::Result<()>>) {
        let state = AppState::load(instance.clone(), store.clone(), stop.clone()).unwrap();
        let listening = tokio::spawn(hmesh_transport::serve(
            listener,
            router(state.clone()),
            Arc::new(move || instance.server_config(&store.peers()?)),
            stop.subscribe(),
        ));
        (state, listening)
    }

    fn scoped_client(instance: &Instance, profile: Uuid) -> Client {
        let path = instance
            .dir
            .join(PROFILE_DIRECTORY)
            .join(profile.to_string());
        let secret = fs::read_to_string(path).unwrap();
        Client::local_scoped(
            instance,
            &instance.card.endpoint,
            &instance.card.fingerprint,
            &format!("{BEARER_SCHEME}{profile}:{secret}"),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn outbound_only_native_profile_discovers_and_revokes_over_paired_tls() {
        let temp = tempfile::tempdir().unwrap();
        let mut config = NodeConfig::default();
        config.node.network = "direct".into();
        let mut a = Instance::init(&temp.path().join("origin"), config).unwrap();
        let mut b = Instance::init(&temp.path().join("executor"), NodeConfig::default()).unwrap();
        let a_socket = socket(&mut a).await;
        let b_socket = socket(&mut b).await;
        let (a, b) = (Arc::new(a), Arc::new(b));
        let (a_store, b_store) = (
            Store::open(&a.dir.join("state.sqlite3")).unwrap(),
            Store::open(&b.dir.join("state.sqlite3")).unwrap(),
        );
        a_store.trust_peer(&b.card).unwrap();
        b_store.trust_peer(&a.card).unwrap();
        let (stop, _) = watch::channel(false);
        let (origin, a_worker) = serve_fixture(a.clone(), a_store.clone(), a_socket, stop.clone());
        let (executor, b_worker) =
            serve_fixture(b.clone(), b_store.clone(), b_socket, stop.clone());
        let id = Uuid::new_v4();
        let config: AgentConfig = serde_json::from_value(json!({
            "agent":{"name":"windows-fixture","harness":"pi","project_id":"demo"},
            "project":{"root":temp.path(),"allowed_tools":["read"]},
            "adapter":{"executable":std::env::current_exe().unwrap()}
        }))
        .unwrap();
        let card = registered_card(
            &executor,
            id,
            &config,
            ProbeReport {
                installed: true,
                version: Some("fixture".into()),
                version_supported: true,
                protocol_probe: "passed".into(),
                authentication: "fixture".into(),
                managed_run: "passed".into(),
                streaming: "supported".into(),
                cancel: "supported".into(),
                session_resume: "supported".into(),
                unavailable_reason: None,
            },
        );
        b_store.register_agent(&card, &config).unwrap();
        b_store
            .update_agent_card(id, |card| card.availability = "idle".into())
            .unwrap();
        b_store
            .set_agent_access(&AgentAccess {
                peer_id: a.card.node_id,
                agent_id: id,
                project_id: "demo".into(),
                mode: AgentAccessMode::Use,
            })
            .unwrap();
        let first = provision(
            &origin,
            Uuid::new_v4(),
            HarnessKind::Pi,
            "same label".into(),
        )
        .unwrap();
        let second = provision(
            &origin,
            Uuid::new_v4(),
            HarnessKind::Codex,
            "same label".into(),
        )
        .unwrap();
        assert_ne!(first.profile_id, second.profile_id);
        let profile = scoped_client(&a, first.profile_id);
        let second_profile = scoped_client(&a, second.profile_id);
        let body = || {
            let mut task = TaskSubmit::new(id, "demo", "test fixture only");
            task.requires_approval = true;
            RemoteTask {
                peer_id: b.card.node_id,
                request_id: Uuid::new_v4(),
                task,
            }
        };
        assert!(
            profile
                .post::<_, Value>("/local/tasks/submit", &body())
                .await
                .is_err()
        );
        let connected: NativeProfile = profile
            .post("/local/native/connect", &json!({}))
            .await
            .unwrap();
        let repeated: NativeProfile = profile
            .post("/local/native/connect", &json!({}))
            .await
            .unwrap();
        assert_eq!(connected.profile_id, first.profile_id);
        assert_eq!(connected.registered_at, repeated.registered_at);
        assert!(
            profile
                .get::<Value>("/local/native/profiles")
                .await
                .is_err()
        );
        let _: NativeProfile = second_profile
            .post("/local/native/connect", &json!({}))
            .await
            .unwrap();
        a_store
            .set_native_scope(
                a.card.node_id,
                first.profile_id,
                DelegationScope::CrossComputer,
                true,
            )
            .unwrap();
        a_store
            .set_native_scope(
                a.card.node_id,
                second.profile_id,
                DelegationScope::CrossComputer,
                false,
            )
            .unwrap();
        a_store.set_native_discovery(b.card.node_id, true).unwrap();
        let peer = a_store.peer(b.card.node_id).unwrap();
        exchange(&origin, &peer).await.unwrap();
        assert!(b_store.native_cards(a.card.node_id).unwrap().is_empty());
        b_store.set_native_discovery(a.card.node_id, true).unwrap();
        let target_presence = provision(&executor, id, HarnessKind::Pi, "receiver".into()).unwrap();
        b_store
            .note_native_connection(target_presence.profile_id)
            .unwrap();
        b_store
            .set_native_scope(b.card.node_id, id, DelegationScope::Denied, true)
            .unwrap();
        exchange(&origin, &peer).await.unwrap();
        assert_eq!(
            b_store.native_cards(a.card.node_id).unwrap()[0].profile_id,
            first.profile_id
        );
        assert_eq!(
            a_store.native_cards(b.card.node_id).unwrap()[0].profile_id,
            id
        );

        b_store.set_native_receiver(id, true).unwrap();
        assert!(
            profile
                .post::<_, TaskRecord>("/local/tasks/submit", &body())
                .await
                .is_err()
        );
        b_store
            .set_native_receiver_grant(a.card.node_id, first.profile_id, id, "demo", None, true)
            .unwrap();
        exchange(&origin, &peer).await.unwrap();
        assert!(a_store.native_cards(b.card.node_id).unwrap()[0].accepts_delegation);
        let directory =
            Client::new(&a, &b.card.endpoint, &b.card.fingerprint, false, false).unwrap();
        let visible: Vec<AgentCard> = directory
            .get(&format!("/hmesh/v1/native/agents/{}", first.profile_id))
            .await
            .unwrap();
        assert_eq!(visible[0].project_ids, ["demo"]);
        let hidden: Vec<AgentCard> = directory
            .get(&format!("/hmesh/v1/native/agents/{}", second.profile_id))
            .await
            .unwrap();
        assert!(hidden.is_empty());
        let task = body();
        let receipt: TaskRecord = profile.post("/local/tasks/submit", &task).await.unwrap();
        assert_eq!(receipt.status, TaskStatus::PendingApproval);
        assert!(
            second_profile
                .get::<Value>(&format!("/local/requests/{}", task.request_id))
                .await
                .is_err()
        );
        assert!(
            second_profile
                .post::<_, TaskRecord>("/local/tasks/submit", &body())
                .await
                .is_err()
        );
        let legacy = Client::new(&a, &b.card.endpoint, &b.card.fingerprint, false, false).unwrap();
        let envelope = Envelope::new(a.card.node_id, "task.submit", body().task);
        assert!(
            legacy
                .post::<_, TaskRecord>("/hmesh/v1/tasks", &envelope)
                .await
                .is_err()
        );

        b_store.approve_pending(receipt.task_id, 60).unwrap();
        assert!(b_store.claim_next().unwrap().is_none());
        a_store
            .set_native_scope(
                a.card.node_id,
                first.profile_id,
                DelegationScope::Denied,
                true,
            )
            .unwrap();
        assert_eq!(
            b_store.task(receipt.task_id).unwrap().status,
            TaskStatus::Queued
        );
        exchange(&origin, &peer).await.unwrap();
        assert_eq!(
            b_store.task(receipt.task_id).unwrap().status,
            TaskStatus::Expired
        );
        assert_eq!(b_store.attempt_count(receipt.task_id).unwrap(), 0);
        assert!(
            a_store
                .pending_native_revocations(a.card.node_id, b.card.node_id)
                .unwrap()
                .is_empty()
        );
        a_store
            .set_native_scope(
                a.card.node_id,
                first.profile_id,
                DelegationScope::CrossComputer,
                true,
            )
            .unwrap();
        assert!(
            profile
                .post::<_, TaskRecord>("/local/tasks/submit", &task)
                .await
                .is_err()
        );
        let replacement = body();
        let received: TaskRecord = profile
            .post("/local/tasks/submit", &replacement)
            .await
            .unwrap();
        b_store.approve_pending(received.task_id, 60).unwrap();
        assert!(b_store.claim_next().unwrap().is_none());
        exchange(&origin, &peer).await.unwrap();
        assert_eq!(
            b_store.claim_next().unwrap().unwrap().task_id,
            received.task_id
        );
        assert_eq!(b_store.attempt_count(received.task_id).unwrap(), 1);

        // An old queue permit does not allow the process to start if the
        // source link disappears during preparation.
        assert!(
            !b_store
                .native_execution_begun(DelegationKind::Task, received.task_id)
                .unwrap()
        );
        assert!(
            !b_store
                .native_launch_ready(DelegationKind::Task, received.task_id)
                .unwrap()
        );
        assert!(
            !b_store
                .native_begin_execution(DelegationKind::Task, received.task_id)
                .unwrap()
        );
        a_store
            .set_native_scope(
                a.card.node_id,
                first.profile_id,
                DelegationScope::Denied,
                true,
            )
            .unwrap();
        exchange(&origin, &peer).await.unwrap();
        assert!(
            b_store
                .native_begin_execution(DelegationKind::Task, received.task_id)
                .is_err()
        );
        assert!(
            !b_store
                .native_execution_begun(DelegationKind::Task, received.task_id)
                .unwrap()
        );

        // Choosing one's own local receipt does not grant owner-only evidence.
        let local_id = Uuid::new_v4();
        let mut local_config = config.clone();
        local_config.project.artifact_paths = vec!["out.json".into()];
        let mut local_card = card.clone();
        local_card.agent_id = local_id;
        local_card.node_id = a.card.node_id;
        local_card.availability = "idle".into();
        a_store.register_agent(&local_card, &local_config).unwrap();
        a_store.set_native_receiver(local_id, true).unwrap();
        a_store
            .set_native_receiver_grant(
                a.card.node_id,
                first.profile_id,
                local_id,
                "demo",
                Some(DelegationKind::Task),
                true,
            )
            .unwrap();
        a_store
            .set_native_scope(
                a.card.node_id,
                first.profile_id,
                DelegationScope::Local,
                true,
            )
            .unwrap();
        let mut local = body();
        local.peer_id = a.card.node_id;
        local.task.target_agent_id = local_id;
        local.task.expected_artifacts = Some(vec!["out.json".into()]);
        local.task.acceptance_contract = Some(TaskAcceptanceContract {
            artifact: "out.json".into(),
            expected: json!({"ok":true}),
        });
        let local_receipt: TaskRecord = profile.post("/local/tasks/submit", &local).await.unwrap();
        a_store.approve_pending(local_receipt.task_id, 60).unwrap();
        let attempt = a_store
            .claim_next()
            .unwrap()
            .unwrap()
            .last_attempt_id
            .unwrap();
        a_store
            .complete_with_artifacts(
                local_receipt.task_id,
                attempt,
                "fixture",
                &[hmesh_store::SnapshotEntry {
                    name: "out.json".into(),
                    bytes: Some(br#"{"ok":true}"#.to_vec()),
                    error: None,
                }],
            )
            .unwrap();
        a_store
            .append_event(
                local_receipt.task_id,
                "result",
                json!({"text":"Scoped result", "truncated":false}),
            )
            .unwrap();
        assert_ne!(local_receipt.task_id, local.request_id);
        let result_path = format!("/local/tasks/{}/result", local_receipt.task_id);
        assert_eq!(
            profile.get::<Value>(&result_path).await.unwrap()["final_text"],
            "Scoped result"
        );
        assert_eq!(
            second_profile
                .get::<Value>(&result_path)
                .await
                .unwrap_err()
                .code,
            ErrorCode::TaskUnknown
        );
        let delivery_path = format!("/local/requests/{}/artifacts", local.request_id);
        assert_eq!(
            profile.get::<Value>(&delivery_path).await.unwrap_err().code,
            ErrorCode::PermissionDenied
        );
        let verify_path = format!("/local/requests/{}/verify", local.request_id);
        assert_eq!(
            profile
                .post::<_, Value>(&verify_path, &json!({}))
                .await
                .unwrap_err()
                .code,
            ErrorCode::PermissionDenied
        );
        let owner = Client::new(&a, &a.card.endpoint, &a.card.fingerprint, false, true).unwrap();
        assert_eq!(
            owner.get::<Value>(&delivery_path).await.unwrap()["request_id"],
            json!(local.request_id)
        );

        stop.send(true).unwrap();
        a_worker.await.unwrap().unwrap();
        b_worker.await.unwrap().unwrap();
    }
}
