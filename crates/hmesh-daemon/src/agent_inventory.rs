//! Agent discovery is owner-only. Scanning never changes existing Agent configuration or grants.
use super::*;
use futures_util::{StreamExt, stream};
use hmesh_core::agent_inventory::{
    AcpState, AgentInventory, AgentInventoryEntry, AgentScan, McpDetachPreview, McpInstallPreview,
    McpInstallRequest, McpState, ReceiverPreparation, Registration,
};
use hmesh_runtime::agent_inventory::Candidate;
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
    let id = install_profile(&s, harness)?;
    if s.store.native_profile_credential(id)?.is_some() {
        let profile = s.store.native_profile(id)?;
        if profile.harness != harness {
            return Err(
                MeshError::input("the existing MCP profile belongs to another client").into(),
            );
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
        format!(
            "native-mcp-v2:{}:{}",
            s.instance.card.node_id, entry.profile_id
        )
        .as_bytes(),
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
    Ok(Json(
        json!({"entry":candidate.entry,"has_default_directory":default_project(&s)?.is_some()}),
    ))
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
    if let Some(id) = request.profile_id {
        let profile = s.store.native_profile(id)?;
        if profile.harness != harness
            || profile.detached
            || (profile.registered_at.is_none() && profile.mcp_verified_at.is_none())
        {
            return Err(MeshError::input("select a verified MCP profile for this client").into());
        }
        candidate.entry.native_profile_id = Some(id);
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
    let entry = reconcile(
        &s,
        candidate,
        project
            .as_ref()
            .map(|(root, id)| (root.as_path(), id.as_deref())),
        &shared_agents(&s)?,
        true,
    );
    Ok(Json(entry))
}

async fn preview_mcp(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(harness): Path<HarnessKind>,
) -> ApiResult<McpInstallPreview> {
    s.owner(&headers, &c)?;
    Ok(Json(
        hmesh_runtime::agent_inventory::connect_mcp(
            &s.instance.dir,
            harness,
            None,
            install_profile(&s, harness)?,
        )
        .await?,
    ))
}

async fn apply_mcp(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(harness): Path<HarnessKind>,
    Json(request): Json<McpInstallRequest>,
) -> ApiResult<McpInstallPreview> {
    s.owner(&headers, &c)?;
    if *s.shutdown.borrow() {
        return Err(MeshError::new(ErrorCode::TaskConflict, "node is stopping").into());
    }
    if request.confirm.len() != 64 || !request.confirm.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(MeshError::input("expected a confirmation from the native MCP preview").into());
    }
    let _guard = s.integration_slots.try_acquire().map_err(|_| {
        MeshError::new(
            ErrorCode::TaskConflict,
            "a local Agent configuration change is already in progress",
        )
    })?;
    let profile_id = install_profile(&s, harness)?;
    let preview =
        hmesh_runtime::agent_inventory::connect_mcp(&s.instance.dir, harness, None, profile_id)
            .await?;
    if preview.state == McpState::NotConfigured {
        if preview.confirm.as_deref() != Some(&request.confirm) {
            return Err(MeshError::new(
                ErrorCode::TaskConflict,
                "the native MCP entry changed; request a fresh preview",
            )
            .into());
        }
        if s.store.native_profile_credential(profile_id)?.is_none() {
            native_delegation::provision(&s, profile_id, harness, harness.to_string())?;
        }
    }
    let result = hmesh_runtime::agent_inventory::connect_mcp(
        &s.instance.dir,
        harness,
        Some(&request.confirm),
        profile_id,
    )
    .await?;
    if result.installed {
        let profile = s.store.native_profile(profile_id)?;
        native_delegation::reactivate_profile(&s, profile)?;
    }
    Ok(Json(result))
}

async fn preview_detach(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<McpDetachPreview> {
    s.owner(&headers, &c)?;
    let profile = s.store.check_native_detach(id)?;
    Ok(Json(
        hmesh_runtime::agent_inventory::disconnect_mcp(
            &s.instance.dir,
            profile.harness,
            Some(id),
            None,
        )
        .await?,
    ))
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
    if profile.detached {
        return Err(MeshError::input("reconnect this native MCP profile first").into());
    }
    let entry = selected(&s, profile.harness)?.entry;
    if entry.mcp != McpState::Configured || entry.native_profile_id != Some(id) {
        return Err(
            MeshError::input("native MCP configuration no longer matches this profile").into(),
        );
    }
    let checked = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        initialize_mcp(&s.instance.dir, id),
    )
    .await;
    if !matches!(checked, Ok(Ok(()))) {
        return Err(
            MeshError::new(ErrorCode::AgentUnavailable, "local MCP handshake failed").into(),
        );
    }
    Ok(Json(s.store.note_native_mcp_verification(id)?))
}

async fn initialize_mcp(dir: &std::path::Path, id: Uuid) -> anyhow::Result<()> {
    let mut child = tokio::process::Command::new(std::env::current_exe()?)
        .arg("--data-dir")
        .arg(dir)
        .args(["mcp", "--profile", &id.to_string()])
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

fn local_config_change(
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
    let profile = s.store.check_native_detach(id)?;
    let removed = hmesh_runtime::agent_inventory::disconnect_mcp(
        &s.instance.dir,
        profile.harness,
        Some(id),
        Some(&request.confirm),
    )
    .await?;
    let profile = s.store.detach_native_profile(s.card().node_id, id)?;
    s.native_connections
        .lock()
        .unwrap()
        .retain(|(profile, _), _| *profile != id);
    let receiver = profile.receiver_agent_id.unwrap_or(id);
    if s.store.agent_retired(receiver)? {
        sessions::close_for_detached_agent(&s, receiver);
    }
    native_delegation::reap(&s)?;
    Ok(Json(
        json!({"profile_id":id,"detached":true,"removed_paths":removed.paths}),
    ))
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
        if profile.harness != entry.harness || profile.detached {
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
