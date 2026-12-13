//! Agent discovery is owner-only. Scanning never changes existing Agent configuration or grants.
use super::*;
use futures_util::{StreamExt, stream};
use hmesh_core::agent_inventory::{
    AcpState, AgentInventory, AgentInventoryEntry, AgentScan, McpConnectRequest, McpDetachPreview,
    McpInstallPreview, McpInstallRequest, McpState, ReceiverPreparation, Registration,
};
use hmesh_core::native_delegation::{
    DetachStep, NativeProfile, PROFILE_DIRECTORY, profile_credential_name,
};
use hmesh_runtime::agent_inventory::{Candidate, NativeMcpBinding};
use hmesh_store::{InventoryBinding, InventoryRegistration};
use std::{collections::HashSet, path::PathBuf, process::Stdio, sync::atomic::Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/local/agent-inventory", get(read).post(scan))
        .route("/local/agent-inventory/{profile_id}/bind", post(bind))
        .route(
            "/local/agent-inventory/onboard/{harness}",
            get(inspect_selected).post(prepare_receiver),
        )
        .route(
            "/local/agent-inventory/setup/{harness}",
            post(setup_profile),
        )
        .route(
            "/local/agent-inventory/mcp/{harness}",
            get(preview_mcp).post(apply_mcp),
        )
        .route("/local/native/profiles/{id}/select", post(select_primary))
        .route(
            "/local/native/profiles/{id}/detach",
            get(preview_detach).post(detach),
        )
        .route("/local/native/profiles/{id}/verify-mcp", post(verify_mcp))
        .route("/local/agent-inventory/legacy-mcp", get(legacy_mcp))
        .route(
            "/local/agent-inventory/legacy-mcp/{harness}/detach",
            get(preview_legacy_detach).post(detach_legacy),
        )
}

async fn setup_profile(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(harness): Path<HarnessKind>,
) -> ApiResult<hmesh_core::native_delegation::NativeProfile> {
    s.owner(&headers, &c)?;
    let _guard = local_config_change(&s)?;
    let id = install_profile(&s, harness)?;
    if s.store.native_profile_credential(id)?.is_some() {
        let profile = s.store.native_profile(id)?;
        if profile.harness != harness {
            return Err(
                MeshError::input("the existing MCP profile belongs to another client").into(),
            );
        }
        let entry = selected(&s, harness)?.entry;
        if profile.installation.is_some()
            || (!profile.detached
                && (profile.registered_at.is_some() || profile.mcp_verified_at.is_some())
                && !configuration_matches(&profile, &entry))
        {
            return Err(MeshError::input(
                "use agent connect-mcp to review or switch the current Agent configuration",
            )
            .into());
        }
        return Ok(Json(native_delegation::reactivate_profile(&s, profile)?));
    }
    Ok(Json(native_delegation::provision(
        &s,
        id,
        harness,
        harness.to_string(),
    )?))
}

fn install_profile(s: &AppState, harness: HarnessKind) -> Result<Uuid> {
    if let Some(profile) = s.store.primary_native_profile(harness)? {
        if profile.detach_pending() {
            return Err(MeshError::new(
                ErrorCode::TaskConflict,
                "finish Agent cleanup before reconnecting",
            ));
        }
        return Ok(profile.profile_id);
    }
    if s.store
        .native_profiles()?
        .iter()
        .any(|profile| profile.harness == harness)
    {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "select which existing native Agent to keep first",
        ));
    }
    let entry = hmesh_runtime::agent_inventory::selected(&s.instance.dir, harness)
        .ok_or_else(|| MeshError::input("unsupported native client"))?
        .entry;
    if let Some(id) = entry.native_profile_id {
        return Ok(id);
    }
    if let InventoryRegistration::Bound(binding) =
        s.store
            .inventory_registration(&entry.profile_id, harness, entry.adapter_path.as_deref())?
    {
        return Ok(binding.card.agent_id);
    }
    let digest = hmesh_security::sha256_hex(
        format!("native-product-v1:{}:{}", s.instance.card.node_id, harness).as_bytes(),
    );
    let mut bytes = [0; 16];
    hex::decode_to_slice(&digest[..32], &mut bytes).expect("sha256 hex");
    Ok(uuid::Builder::from_custom_bytes(bytes).into_uuid())
}

async fn inspect_selected(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(harness): Path<HarnessKind>,
) -> ApiResult<Value> {
    s.owner(&headers, &c)?;
    let candidate = selected(&s, harness)?;
    let profile = s.store.primary_native_profile(harness)?;
    let current_configuration = match profile {
        Some(profile) => {
            !hmesh_core::agent_inventory::MCP_INSTALL_KINDS.contains(&harness.as_str())
                || configuration_matches(&profile, &candidate.entry)
                || s.store
                    .active_native_credential(profile.profile_id)?
                    .is_none()
        }
        None => true,
    };
    Ok(Json(
        json!({"entry":candidate.entry,"has_default_directory":default_project(&s)?.is_some(),
        "current_configuration":current_configuration}),
    ))
}

fn configuration_matches(
    profile: &hmesh_core::native_delegation::NativeProfile,
    entry: &AgentInventoryEntry,
) -> bool {
    profile
        .configuration_key
        .as_ref()
        .is_none_or(|key| key == &entry.profile_id)
        && entry.native_profile_id == Some(profile.profile_id)
        && entry.mcp_installation == profile.installation
}

fn selected(s: &AppState, harness: HarnessKind) -> Result<Candidate> {
    hmesh_runtime::agent_inventory::selected(&s.instance.dir, harness)
        .ok_or_else(|| MeshError::input("unsupported native client"))
}

async fn prepare_receiver(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(harness): Path<HarnessKind>,
    Json(request): Json<ReceiverPreparation>,
) -> ApiResult<AgentInventoryEntry> {
    s.owner(&headers, &c)?;
    if s.instance.config.outbound_only() || s.restore_review.is_some() || *s.shutdown.borrow() {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "this node cannot register a receiver",
        )
        .into());
    }
    let mut candidate = selected(&s, harness)?;
    let _guard = local_config_change(&s)?;
    let primary = s.store.primary_native_profile(harness)?;
    if primary.is_none()
        && s.store
            .native_profiles()?
            .iter()
            .any(|p| p.harness == harness)
    {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "select which existing native Agent to keep first",
        )
        .into());
    }
    if primary.as_ref().is_some_and(NativeProfile::detach_pending) {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "finish Agent cleanup before reconnecting",
        )
        .into());
    }
    if primary
        .as_ref()
        .filter(|profile| !profile.detached)
        .is_some_and(|profile| {
            profile
                .configuration_key
                .as_ref()
                .is_some_and(|key| key != &candidate.entry.profile_id)
        })
    {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "switch the current Agent to this client configuration before enabling reception",
        )
        .into());
    }
    let reattach = primary.as_ref().filter(|profile| profile.detached);
    if let Some(id) = request.profile_id {
        let profile = s.store.native_profile(id)?;
        if profile.harness != harness
            || profile.detached
            || !s.store.native_profile_selected(&profile)?
            || (profile.registered_at.is_none() && profile.mcp_verified_at.is_none())
        {
            return Err(MeshError::input("select a verified MCP profile for this client").into());
        }
        candidate.entry.native_profile_id = Some(id);
        candidate.entry.mcp_installation = profile.installation;
    } else if let Some(profile) = primary.as_ref() {
        candidate.entry.native_profile_id = Some(profile.profile_id);
        candidate.entry.mcp_installation = profile.installation;
    }
    let project = match request.project_id {
        Some(id) => {
            let saved = s.store.project(&id)?;
            let root = (!saved.hidden)
                .then(|| existing_directory(&saved.path))
                .flatten()
                .ok_or_else(|| {
                    MeshError::new(
                        ErrorCode::ProjectNotFound,
                        "the selected project directory is unavailable",
                    )
                })?;
            Some((root, Some(id)))
        }
        None => default_project(&s)?.map(|root| (root, None)),
    };
    let candidate = candidate.observe().await;
    if candidate.entry.acp != AcpState::InitializePassed {
        return Ok(Json(candidate.entry));
    }
    if let Some(profile) = reattach {
        if project.is_none() {
            let mut entry = candidate.entry;
            entry.registration = Registration::NeedsProject;
            return Ok(Json(entry));
        }
        s.store.reattach_receiver_only(profile.profile_id)?;
    }
    let entry = reconcile(
        &s,
        candidate,
        project
            .as_ref()
            .map(|(root, id)| (root.as_path(), id.as_deref())),
        &shared_agents(&s)?,
        true,
    );
    if reattach.is_some()
        && let Some(agent) = entry.agent_id
        && matches!(
            entry.registration,
            Registration::Local | Registration::Shared
        )
        && let Some((_, Some(id))) = project
    {
        s.store.set_session_default_project(agent, Some(&id))?;
    }
    Ok(Json(entry))
}

async fn preview_mcp(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(harness): Path<HarnessKind>,
) -> ApiResult<McpInstallPreview> {
    s.owner(&headers, &c)?;
    let (_, binding) = mcp_binding(&s, harness)?;
    Ok(Json(
        hmesh_runtime::agent_inventory::connect_mcp(&s.instance.dir, harness, None, binding)
            .await?,
    ))
}

fn mcp_binding(s: &AppState, harness: HarnessKind) -> Result<(String, NativeMcpBinding)> {
    let id = install_profile(s, harness)?;
    let entry = selected(s, harness)?.entry;
    let profile = s.store.primary_native_profile(harness)?;
    let has_credential = s.store.active_native_credential(id)?.is_some();
    let current = profile
        .as_ref()
        .is_some_and(|profile| has_credential && configuration_matches(profile, &entry));
    let switch_required = !current
        && profile.as_ref().is_some_and(|profile| {
            !profile.detached
                && (profile
                    .configuration_key
                    .as_ref()
                    .is_some_and(|key| key != &entry.profile_id)
                    || (profile.configuration_key.is_none()
                        && (profile.registered_at.is_some() || profile.mcp_verified_at.is_some())))
        });
    let previous = profile.as_ref().and_then(|profile| profile.installation);
    let installation = if current {
        previous
    } else {
        let digest = hmesh_security::sha256_hex(
            format!(
                "native-installation-v1:{id}:{}:{}",
                entry.profile_id,
                previous.unwrap_or_default()
            )
            .as_bytes(),
        );
        let mut bytes = [0; 16];
        hex::decode_to_slice(&digest[..32], &mut bytes).expect("sha256 hex");
        Some(uuid::Builder::from_custom_bytes(bytes).into_uuid())
    };
    Ok((
        entry.profile_id,
        NativeMcpBinding {
            profile_id: id,
            installation,
            replace_local: !current && entry.native_profile_id.is_some(),
            switch_required,
        },
    ))
}

async fn apply_mcp(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(harness): Path<HarnessKind>,
    Json(request): Json<McpConnectRequest>,
) -> ApiResult<McpInstallPreview> {
    s.owner(&headers, &c)?;
    if request.confirm.len() != 64 || !request.confirm.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(MeshError::input("expected a confirmation from the native MCP preview").into());
    }
    let _guard = local_config_change(&s)?;
    let (key, binding) = mcp_binding(&s, harness)?;
    let profile_id = binding.profile_id;
    let switching = binding.switch_required;
    let installation = binding.installation;
    let profile = s.store.primary_native_profile(harness)?;
    if switching {
        if !request.switch {
            return Err(MeshError::new(
                ErrorCode::TaskConflict,
                "explicitly confirm switching the active Agent configuration",
            )
            .into());
        }
        s.store.check_native_configuration_switch(
            profile.as_ref().expect("switching requires a profile"),
        )?;
    }
    let result = hmesh_runtime::agent_inventory::connect_mcp(
        &s.instance.dir,
        harness,
        Some(&request.confirm),
        binding,
    )
    .await?;
    if result.installed {
        let previous = match profile {
            Some(profile) => profile,
            None => native_delegation::provision(&s, profile_id, harness, harness.to_string())?,
        };
        let installation = installation.expect("configuration writes have an installation ID");
        let (secret, digest, path) =
            native_delegation::profile_credential(&s, profile_id, Some(installation))?;
        atomic_write(&path, secret.as_bytes()).map_err(internal)?;
        s.store.install_native_configuration(
            s.card().node_id,
            &previous,
            key,
            installation,
            &digest,
        )?;
        if switching {
            sessions::close_agent_sessions(
                &s,
                previous.receiver_agent_id.unwrap_or(profile_id),
                "Agent switched its native client configuration",
            );
        }
        let old_path = path.with_file_name(hmesh_core::native_delegation::profile_credential_name(
            profile_id,
            previous.installation,
        ));
        if old_path != path {
            let _ = fs::remove_file(old_path);
        }
        s.native_connections
            .lock()
            .unwrap()
            .retain(|(id, _), _| *id != profile_id);
        native_delegation::reap(&s)?;
    }
    Ok(Json(result))
}

async fn select_primary(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(_): Json<Value>,
) -> ApiResult<hmesh_core::native_delegation::NativeProfile> {
    s.owner(&headers, &c)?;
    let _guard = local_config_change(&s)?;
    let profile = s.store.choose_native_primary(s.card().node_id, id)?;
    native_delegation::reap(&s)?;
    Ok(Json(profile))
}

async fn preview_detach(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<Value> {
    s.owner(&headers, &c)?;
    let (profile, standalone) = detach_profile(&s, id)?;
    let (plan, confirm) = plan_detach(&s, &profile, standalone).await;
    let paths = plan
        .as_ref()
        .and_then(|plan| plan.as_ref().ok())
        .map(|plan| &plan.paths);
    let problem = plan
        .as_ref()
        .and_then(|plan| plan.as_ref().err())
        .map(|error| &error.message);
    Ok(Json(json!({
        "paths": paths.map_or(&[][..], Vec::as_slice),
        "standalone":standalone,
        "mcp_problem": problem,
        "confirm": confirm,
        "cleanup": profile.detach_cleanup,
    })))
}

fn detach_profile(s: &AppState, id: Uuid) -> Result<(NativeProfile, bool)> {
    if s.store.native_profile_credential(id)?.is_some() {
        return Ok((s.store.check_native_detach(id)?, false));
    }
    let (card, config) = s.store.agent(id)?;
    let harness = config.agent.harness;
    if s.store.primary_native_profile(harness)?.is_some() {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "detach the selected Agent profile instead",
        ));
    }
    s.store.check_receiver_detach(id)?;
    Ok((native_delegation::new_profile(id, harness, card.name), true))
}

async fn plan_detach(
    s: &AppState,
    profile: &NativeProfile,
    standalone: bool,
) -> (Option<Result<McpDetachPreview>>, String) {
    let legacy = standalone
        || profile
            .detach_cleanup
            .as_ref()
            .is_some_and(|state| state.legacy_mcp);
    let mcp_done = profile.detached
        && profile
            .detach_cleanup
            .as_ref()
            .is_none_or(|state| state.mcp.complete());
    let plan = if mcp_done {
        None
    } else {
        Some(
            hmesh_runtime::agent_inventory::disconnect_mcp(
                &s.instance.dir,
                profile.harness,
                (!legacy).then_some(profile.profile_id),
                None,
            )
            .await,
        )
    };
    let configuration = match &plan {
        Some(Ok(preview)) => preview.confirm.as_str(),
        Some(Err(error)) => error.message.as_str(),
        None => "already cleaned",
    };
    let confirm = hmesh_security::sha256_hex(
        format!(
            "native-detach-v2:{}:{}:{legacy}:{configuration}",
            profile.profile_id,
            profile.installation.unwrap_or_default(),
        )
        .as_bytes(),
    );
    (plan, confirm)
}

async fn verify_mcp(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<hmesh_core::native_delegation::NativeProfile> {
    s.owner(&headers, &c)?;
    let _guard = local_config_change(&s)?;
    let profile = s.store.native_profile(id)?;
    if profile.detached || !s.store.native_profile_selected(&profile)? {
        return Err(MeshError::input("reconnect this native MCP profile first").into());
    }
    let entry = selected(&s, profile.harness)?.entry;
    if entry.mcp != McpState::Configured || !configuration_matches(&profile, &entry) {
        return Err(
            MeshError::input("native MCP configuration no longer matches this profile").into(),
        );
    }
    let checked = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        initialize_mcp(&s.instance.dir, id, profile.installation),
    )
    .await;
    if !matches!(checked, Ok(Ok(()))) {
        return Err(
            MeshError::new(ErrorCode::AgentUnavailable, "local MCP handshake failed").into(),
        );
    }
    Ok(Json(s.store.note_native_mcp_verification(id)?))
}

async fn initialize_mcp(
    dir: &std::path::Path,
    id: Uuid,
    installation: Option<Uuid>,
) -> anyhow::Result<()> {
    let mut command = tokio::process::Command::new(std::env::current_exe()?);
    command
        .arg("--data-dir")
        .arg(dir)
        .args(["mcp", "--profile", &id.to_string()]);
    if let Some(installation) = installation {
        command.args(["--installation", &installation.to_string()]);
    }
    let mut child = command
        .env_remove(hmesh_core::progress::MANAGED_MCP_ENV)
        .env_remove(hmesh_core::progress::SESSION_ENV)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut input = child.stdin.take().expect("piped stdin");
    input.write_all(concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","clientInfo":{"name":"HarnessMesh setup","version":"1"},"_meta":{"harnessmesh/verify-only":true}}}"#,
        "\n"
    ).as_bytes()).await?;
    input.shutdown().await?;
    drop(input);
    let mut output = Vec::new();
    child
        .stdout
        .take()
        .expect("piped stdout")
        .take(65537)
        .read_to_end(&mut output)
        .await?;
    anyhow::ensure!(output.len() <= 65536 && child.wait().await?.success());
    let response: Value = serde_json::from_slice(&output)?;
    anyhow::ensure!(
        response["id"] == 1 && response["result"]["serverInfo"]["name"] == "harnessmesh",
        "MCP initialization returned an unexpected response"
    );
    Ok(())
}

fn detach_guard<'a>(
    s: &'a AppState,
    request: &McpInstallRequest,
) -> std::result::Result<tokio::sync::SemaphorePermit<'a>, ApiError> {
    if request.confirm.len() != 64 || !request.confirm.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(
            MeshError::input("expected a confirmation from the native MCP detach preview").into(),
        );
    }
    local_config_change(s)
}

pub(super) fn local_config_change(
    s: &AppState,
) -> std::result::Result<tokio::sync::SemaphorePermit<'_>, ApiError> {
    if s.restore_review.is_some() || *s.shutdown.borrow() {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "node is stopping or under restore review",
        )
        .into());
    }
    s.integration_slots.try_acquire().map_err(|_| {
        MeshError::new(
            ErrorCode::TaskConflict,
            "a local Agent configuration change is already in progress",
        )
        .into()
    })
}

async fn detach(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(request): Json<McpInstallRequest>,
) -> ApiResult<Value> {
    s.owner(&headers, &c)?;
    let _guard = detach_guard(&s, &request)?;
    let (profile, standalone) = detach_profile(&s, id)?;
    let (plan, confirm) = plan_detach(&s, &profile, standalone).await;
    if confirm != request.confirm {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "native MCP configuration changed; preview again",
        )
        .into());
    }
    let profile = s
        .store
        .detach_native_profile(s.card().node_id, &profile, standalone)?;
    s.native_connections
        .lock()
        .unwrap()
        .retain(|(profile, _), _| *profile != id);
    let mut removed = Vec::new();
    if let Some(mut cleanup) = profile.detach_cleanup.clone() {
        if let Some(plan) = plan {
            cleanup.mcp = match plan {
                Ok(plan) => match detach_mcp(&s, &profile, cleanup.legacy_mcp, &plan.confirm).await
                {
                    Ok(paths) => {
                        removed = paths;
                        DetachStep::Complete
                    }
                    Err(error) => DetachStep::Failed {
                        error: error.message,
                    },
                },
                Err(error) => DetachStep::Failed {
                    error: error.message,
                },
            };
            s.store.save_native_detach_cleanup(id, &cleanup)?;
        }
        if !cleanup.acp.complete() {
            cleanup.acp = match detach_acp(&s, profile.harness, cleanup.receiver).await {
                Ok(()) => DetachStep::Complete,
                Err(error) => DetachStep::Failed {
                    error: error.message,
                },
            };
            s.store.save_native_detach_cleanup(id, &cleanup)?;
        }
        return Ok(Json(
            json!({"profile_id":id,"detached":cleanup.complete(),"cleanup":cleanup,"removed_paths":removed}),
        ));
    }
    Ok(Json(
        json!({"profile_id":id,"detached":true,"removed_paths":removed}),
    ))
}

async fn detach_mcp(
    s: &AppState,
    profile: &NativeProfile,
    legacy: bool,
    confirm: &str,
) -> Result<Vec<PathBuf>> {
    let removed = hmesh_runtime::agent_inventory::disconnect_mcp(
        &s.instance.dir,
        profile.harness,
        (!legacy).then_some(profile.profile_id),
        Some(confirm),
    )
    .await?;
    let path = s
        .instance
        .dir
        .join(PROFILE_DIRECTORY)
        .join(profile_credential_name(
            profile.profile_id,
            profile.installation,
        ));
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => {
            return Err(MeshError::input(
                "could not remove the local MCP credential file",
            ));
        }
    }
    Ok(removed.paths)
}

async fn detach_acp(s: &AppState, harness: HarnessKind, receiver: Option<Uuid>) -> Result<()> {
    if let Some(receiver) = receiver {
        sessions::close_for_detached_agent(s, receiver).await?;
    } else {
        native_delegation::reap(s)?;
    }
    let active = s
        .store
        .agents()?
        .into_iter()
        .map(|agent| {
            s.store
                .agent(agent.agent_id)
                .map(|(_, config)| config.adapter.executable)
        })
        .collect::<Result<Vec<_>>>()?;
    let dir = s.instance.dir.clone();
    tokio::task::spawn_blocking(move || {
        hmesh_runtime::agent_install::remove_managed(&dir, harness, &active)
    })
    .await
    .map_err(|_| MeshError::input("managed ACP cleanup did not complete"))?
    .map_err(|error| MeshError::input(error.to_string()))
}

async fn legacy_mcp(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
) -> ApiResult<Vec<HarnessKind>> {
    s.owner(&headers, &c)?;
    Ok(Json(
        hmesh_runtime::agent_inventory::legacy_mcp_clients(&s.instance.dir).await?,
    ))
}

async fn preview_legacy_detach(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(harness): Path<HarnessKind>,
) -> ApiResult<McpDetachPreview> {
    s.owner(&headers, &c)?;
    Ok(Json(
        hmesh_runtime::agent_inventory::disconnect_mcp(&s.instance.dir, harness, None, None)
            .await?,
    ))
}

async fn detach_legacy(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(harness): Path<HarnessKind>,
    Json(request): Json<McpInstallRequest>,
) -> ApiResult<McpDetachPreview> {
    s.owner(&headers, &c)?;
    let _guard = detach_guard(&s, &request)?;
    Ok(Json(
        hmesh_runtime::agent_inventory::disconnect_mcp(
            &s.instance.dir,
            harness,
            None,
            Some(&request.confirm),
        )
        .await?,
    ))
}

async fn read(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
) -> ApiResult<AgentInventory> {
    s.owner(&headers, &c)?;
    Ok(Json(current(&s)?))
}

async fn scan(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Json(request): Json<AgentScan>,
) -> ApiResult<AgentInventory> {
    s.owner(&headers, &c)?;
    start(&s, request.project)?;
    Ok(Json(current(&s)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bind {
    agent_id: Uuid,
}

async fn bind(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(profile_id): Path<String>,
    Json(request): Json<Bind>,
) -> ApiResult<AgentInventory> {
    s.owner(&headers, &c)?;
    let entry = s
        .store
        .agent_inventory()?
        .entries
        .into_iter()
        .find(|entry| entry.profile_id == profile_id)
        .ok_or_else(|| MeshError::input("scan for this Agent profile before binding"))?;
    if let Some(id) = entry.native_profile_id {
        let (_, config) = s.store.agent(request.agent_id)?;
        if config.agent.harness != entry.harness || config.is_legacy_dsh() {
            return Err(MeshError::input(
                "select an Agent with this product's current ACP registration",
            )
            .into());
        }
        s.store
            .bind_native_receiver_identity(id, request.agent_id)?;
    } else {
        s.store
            .bind_inventory_agent(&profile_id, entry.harness, request.agent_id)?;
    }
    Ok(Json(current(&s)?))
}

fn current(s: &AppState) -> Result<AgentInventory> {
    let mut report = s.store.agent_inventory()?;
    report.scanning = s.inventory_scanning.load(Ordering::Acquire);
    report.default_project = default_project(s)?;
    let shared = shared_agents(s)?;
    for entry in &mut report.entries {
        if let InventoryRegistration::Bound(binding) = registration(s, entry)? {
            apply_binding(entry, &binding, &shared);
        }
    }
    Ok(report)
}

fn registration(s: &AppState, entry: &AgentInventoryEntry) -> Result<InventoryRegistration> {
    if let Some(id) = entry.native_profile_id {
        if s.store.native_profile_credential(id)?.is_none() {
            return Ok(InventoryRegistration::NeedsBinding);
        }
        let profile = s.store.native_profile(id)?;
        if profile.harness != entry.harness
            || profile.detached
            || !s.store.native_profile_selected(&profile)?
            || !configuration_matches(&profile, entry)
        {
            return Ok(InventoryRegistration::NeedsBinding);
        }
        s.store.scoped_inventory_registration(
            &binding_key(entry),
            entry.harness,
            profile.receiver_agent_id.unwrap_or(id),
        )
    } else {
        s.store.inventory_registration(
            &entry.profile_id,
            entry.harness,
            entry.adapter_path.as_deref(),
        )
    }
}

fn binding_key(entry: &AgentInventoryEntry) -> String {
    match entry.native_profile_id {
        Some(id) => hmesh_security::sha256_hex(format!("native-inventory:{id}").as_bytes()),
        None => entry.profile_id.clone(),
    }
}

pub(super) fn start(s: &AppState, project: Option<PathBuf>) -> Result<()> {
    if s.restore_review.is_some() || *s.shutdown.borrow() {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "inventory is unavailable while the node is stopping or under restore review",
        ));
    }
    let project = project
        .as_deref()
        .map(|path| {
            if !path.is_absolute() {
                return Err(MeshError::input(
                    "inventory project requires an absolute path",
                ));
            }
            existing_directory(path)
                .ok_or_else(|| MeshError::input("inventory project is not an accessible directory"))
        })
        .transpose()?;
    if s.inventory_scanning.swap(true, Ordering::AcqRel) {
        return if project.is_some() {
            Err(MeshError::new(
                ErrorCode::TaskConflict,
                "wait for the current Agent inventory scan to finish before changing projects",
            ))
        } else {
            Ok(())
        };
    }
    if let Some(root) = project.as_deref()
        && let Err(error) = s.store.set_inventory_project(root)
    {
        s.inventory_scanning.store(false, Ordering::Release);
        return Err(error);
    }
    let state = s.clone();
    tokio::spawn(async move {
        let mut stop = state.shutdown.subscribe();
        if !*stop.borrow() {
            tokio::select! {
                _ = stop.changed() => {},
                scan = observe(&state) => if let Err(error) = scan {
                    tracing::warn!(code=?error.code,"Agent inventory scan did not complete");
                },
            }
        }
        state.inventory_scanning.store(false, Ordering::Release);
    });
    Ok(())
}

async fn observe(s: &AppState) -> Result<()> {
    let node = s.instance.dir.clone();
    let candidates =
        tokio::task::spawn_blocking(move || hmesh_runtime::agent_inventory::discover(&node))
            .await
            .map_err(|error| internal(error).0)?;
    let project = default_project(s)?;
    let shared = shared_agents(s)?;
    let mut observed = stream::iter(candidates)
        .map(Candidate::observe)
        .buffer_unordered(3);
    let mut entries = Vec::new();
    while let Some(candidate) = observed.next().await {
        entries.push(reconcile(
            s,
            candidate,
            project.as_deref().map(|path| (path, None)),
            &shared,
            false,
        ));
    }
    entries.sort_by_key(|entry| entry.harness.as_str());
    s.store.save_agent_inventory(&AgentInventory {
        scanned_at: Some(now()),
        scanning: false,
        default_project: project,
        entries,
    })
}

fn reconcile(
    s: &AppState,
    candidate: Candidate,
    project: Option<(&std::path::Path, Option<&str>)>,
    shared: &HashSet<Uuid>,
    explicit_receiver: bool,
) -> AgentInventoryEntry {
    let mut entry = candidate.entry.clone();
    let eligible = entry.acp == AcpState::InitializePassed
        && (explicit_receiver || entry.mcp == McpState::Configured);
    let mut apply = || -> Result<Registration> {
        let found = registration(s, &entry)?;
        match found {
            InventoryRegistration::Bound(mut binding) => {
                if eligible && entry.native_profile_id.is_none() {
                    s.store.bind_inventory_agent(
                        &entry.profile_id,
                        entry.harness,
                        binding.card.agent_id,
                    )?;
                }
                if let Some(id) = entry.native_profile_id {
                    s.store
                        .bind_native_receiver_identity(id, binding.card.agent_id)?;
                    let profile = s.store.native_profile(id)?;
                    if explicit_receiver
                        && eligible
                        && project.is_some()
                        && profile.detached_at.is_some()
                        && binding.card.availability == "retired"
                    {
                        binding.card = s.store.retire_agent(binding.card.agent_id, true)?;
                    }
                }
                apply_binding(&mut entry, &binding, shared);
                return Ok(entry.registration);
            }
            InventoryRegistration::NeedsBinding => return Ok(Registration::NeedsBinding),
            InventoryRegistration::Available => {}
        }
        if !eligible || s.instance.config.outbound_only() {
            return Ok(Registration::NotRegistered);
        }
        let Some((project, saved_id)) = project else {
            return Ok(Registration::NeedsProject);
        };
        let Some(probe) = candidate.probe.clone() else {
            return Ok(Registration::NotRegistered);
        };
        let digest = hmesh_security::sha256_hex(project.to_string_lossy().as_bytes());
        let generated_id = format!("inventory-{}", &digest[..16]);
        let project_id = saved_id.unwrap_or(&generated_id);
        let mut config = candidate
            .config(project, project_id, &s.instance.card.display_name)
            .map_err(|error| internal(error).0)?;
        if let Some(id) = entry.native_profile_id {
            // Separate user profiles of one product can share the same local executable.
            let suffix = id.simple().to_string();
            let name = if config.agent.name.len() > 115 {
                entry.harness.as_str()
            } else {
                &config.agent.name
            };
            config.agent.name = format!("{name}-{}", &suffix[..12]);
        }
        let card = registered_card(
            s,
            entry.native_profile_id.unwrap_or_else(Uuid::new_v4),
            &config,
            probe,
        );
        match s.store.register_inventory_agent(
            &binding_key(&entry),
            &card,
            &config,
            entry.native_profile_id.is_some(),
        )? {
            InventoryRegistration::Bound(binding) => {
                apply_binding(&mut entry, &binding, shared);
                Ok(entry.registration)
            }
            InventoryRegistration::NeedsBinding => Ok(Registration::NeedsBinding),
            InventoryRegistration::Available => Ok(Registration::RegistrationFailed),
        }
    };
    entry.registration = match apply() {
        Ok(status) => status,
        Err(error) => {
            tracing::warn!(code=?error.code, "could not reconcile inventory entry");
            Registration::RegistrationFailed
        }
    };
    entry
}

fn apply_binding(
    entry: &mut AgentInventoryEntry,
    binding: &InventoryBinding,
    shared: &HashSet<Uuid>,
) {
    let card = &binding.card;
    entry.agent_id = Some(card.agent_id);
    entry.project_id = Some(binding.config.agent.project_id.clone());
    entry.login = card.own_login.clone();
    entry.managed_run = Some(card.probe.managed_run.clone());
    if card.probe.managed_run == "passed" {
        entry.capabilities.new_session = Some(true);
    }
    if card.probe.cancel == "passed" {
        entry.capabilities.cancel = Some(true);
    }
    entry.registration = match card.availability.as_str() {
        "disabled" => Registration::Disabled,
        "retired" => Registration::Retired,
        _ if shared.contains(&card.agent_id) => Registration::Shared,
        _ => Registration::Local,
    };
}

fn shared_agents(s: &AppState) -> Result<HashSet<Uuid>> {
    let mut shared = HashSet::new();
    for peer in s
        .store
        .peers()?
        .into_iter()
        .filter(|peer| peer.status == "trusted")
    {
        shared.extend(
            s.store
                .effective_agent_access(peer.card.node_id)?
                .into_iter()
                .map(|grant| grant.agent_id),
        );
    }
    Ok(shared)
}

fn default_project(s: &AppState) -> Result<Option<PathBuf>> {
    let root = s
        .store
        .inventory_project()?
        .unwrap_or_else(|| s.instance.dir.join("project"));
    Ok(existing_directory(&root))
}

fn existing_directory(path: &std::path::Path) -> Option<PathBuf> {
    fs::canonicalize(path).ok().filter(|root| root.is_dir())
}
