//! Agent and project scopes are separate from TLS trust and approval mode.
use super::*;

pub(crate) fn denied() -> MeshError {
    MeshError::new(
        ErrorCode::PermissionDenied,
        "this Agent and project are not authorized for the current computer",
    )
}

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/local/peers/{id}/agent-access", get(list).post(set))
}

pub(crate) fn can_use(s: &AppState, actor: Actor, agent: Uuid, project: &str) -> bool {
    actor.owner
        || matches!(
            s.store
                .agent_access_scope(actor.node_id, agent, Some(project)),
            Ok(Some((_, _, AgentAccessMode::Use)))
        )
}

pub(crate) fn require_use(s: &AppState, actor: Actor, agent: Uuid, project: &str) -> Result<()> {
    if can_use(s, actor, agent, project) {
        Ok(())
    } else {
        Err(denied())
    }
}

pub(super) fn visible(s: &AppState, actor: Actor) -> Result<Vec<AgentCard>> {
    let mut cards = s.store.agents()?;
    if !actor.owner {
        let grants = s.store.effective_agent_access(actor.node_id)?;
        cards.retain_mut(|card| {
            let for_agent = || {
                grants
                    .iter()
                    .filter(|grant| grant.agent_id == card.agent_id)
            };
            let default = card.project_ids.first().cloned();
            let has_use = for_agent().any(|grant| grant.mode == AgentAccessMode::Use);
            let mut projects: Vec<_> = for_agent().map(|grant| grant.project_id.clone()).collect();
            if let Some(index) = projects
                .iter()
                .position(|project| Some(project) == default.as_ref())
            {
                projects[..=index].rotate_right(1);
            }
            card.project_ids = projects;
            if !has_use {
                card.availability = "discover_only".into();
                card.capabilities.clear();
                card.config_options.clear();
                card.service_configured = false;
                card.default_model = None;
                card.own_login = None;
                card.probe = ProbeReport {
                    installed: false,
                    version: None,
                    version_supported: false,
                    protocol_probe: "not_disclosed".into(),
                    authentication: "not_disclosed".into(),
                    managed_run: "not_disclosed".into(),
                    streaming: "not_disclosed".into(),
                    cancel: "not_disclosed".into(),
                    session_resume: "not_disclosed".into(),
                    unavailable_reason: None,
                };
            }
            !card.project_ids.is_empty()
        });
    }
    let marker = hmesh_core::sessions::DEFAULT_PROJECT_CAPABILITY;
    for card in &mut cards {
        card.capabilities.retain(|entry| !entry.starts_with(marker));
        let (_, settings) = s.store.agent(card.agent_id)?;
        let project = settings.agent.session_project_id();
        if actor.owner || card.project_ids.iter().any(|id| id == project) {
            card.capabilities.push(format!("{marker}{project}"));
        }
        if actor.owner && s.store.native_receiver_enabled(card.agent_id)? {
            card.capabilities.push("native-receiver-enabled".into());
        }
    }
    Ok(cards)
}

async fn list(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(peer): Path<Uuid>,
) -> ApiResult<Vec<Value>> {
    s.owner(&headers, &c)?;
    Ok(Json(s.store.agent_access_review(peer)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    agent_id: Uuid,
    project_id: String,
    mode: AgentAccessMode,
}

async fn set(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(peer): Path<Uuid>,
    Json(change): Json<Change>,
) -> ApiResult<AgentAccess> {
    s.owner(&headers, &c)?;
    let grant = AgentAccess {
        peer_id: peer,
        agent_id: change.agent_id,
        project_id: change.project_id,
        mode: change.mode,
    };
    s.store.set_agent_access(&grant)?;
    s.agent_network.changed.notify_one();
    s.store.expire_revoked_tasks()?;
    sessions::reap_shared_pending(&s);
    Ok(Json(grant))
}
