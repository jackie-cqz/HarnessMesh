//! Live, permission-scoped directory and continuation for existing sessions.
//!
//! Routes use both node and session IDs. A newly shared session is never
//! mirrored into the origin's legacy session store.
use super::*;
use crate::capabilities;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/local/peers/{peer}/session-shares",
            get(owner_shares).post(owner_save_share),
        )
        .route("/local/session-directory", post(owner_list))
        .route(
            "/local/session-directory/{node}/{id}/events",
            get(owner_events),
        )
        .route(
            "/local/session-directory/{node}/{id}/prompt",
            post(owner_prompt),
        )
        .route("/hmesh/v1/session-directory", post(peer_list))
        .route("/hmesh/v1/session-directory/{id}/events", get(peer_events))
        .route("/hmesh/v1/session-directory/{id}/prompt", post(peer_prompt))
        .route(
            "/hmesh/v1/native/session-directory/{profile}",
            post(native_peer_list),
        )
        .route(
            "/hmesh/v1/native/session-directory/{profile}/{id}/events",
            get(native_peer_events),
        )
}

async fn owner_shares(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(peer): Path<Uuid>,
) -> ApiResult<Vec<SessionShare>> {
    s.owner(&headers, &c)?;
    s.store.peer(peer)?;
    Ok(Json(
        s.current_policy()
            .session_shares
            .into_iter()
            .filter(|share| share.peer == peer)
            .collect(),
    ))
}

async fn owner_save_share(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(peer): Path<Uuid>,
    Json(share): Json<SessionShare>,
) -> ApiResult<Value> {
    s.owner(&headers, &c)?;
    if share.peer != peer || s.store.peer(peer)?.status != "trusted" {
        return Err(err(
            ErrorCode::PermissionDenied,
            "peer is not currently trusted",
        ));
    }
    let keep = share.access.any();
    if keep && !shared_folder(&s, peer, &s.store.session(share.session)?) {
        return Err(
            MeshError::input("the session project is not available to this computer").into(),
        );
    }
    {
        let mut current = s.policy.write().map_err(crate::internal)?;
        s.refresh_policy(&mut current)?;
        let mut policy = current.clone();
        policy
            .session_shares
            .retain(|entry| entry.peer != peer || entry.session != share.session);
        if keep {
            policy.session_shares.push(share.clone());
        }
        policy.validate()?;
        crate::atomic_write(
            &crate::policy_path(&s.instance),
            toml::to_string_pretty(&policy)
                .map_err(crate::internal)?
                .as_bytes(),
        )
        .map_err(crate::internal)?;
        s.adopt_policy(&mut current, policy)?;
    }
    super::reap_shared_pending(&s);
    s.store.audit(
        Some(s.card().node_id),
        "session.share",
        &share.session.to_string(),
        if keep { "updated" } else { "revoked" },
        Uuid::new_v4(),
    )?;
    Ok(Json(json!({"shared":keep})))
}

fn missing() -> MeshError {
    MeshError::new(
        ErrorCode::TaskUnknown,
        "session is unavailable in this scope",
    )
}

fn shared_folder(s: &AppState, peer: Uuid, record: &SessionRecord) -> bool {
    let root = record.cwd.clone().or_else(|| {
        s.store
            .agent(record.agent_id)
            .ok()
            .map(|(_, config)| config.project.root)
    });
    let Some(root) = root.and_then(|root| std::fs::canonicalize(root).ok()) else {
        return false;
    };
    if s.store
        .device_grant(peer)
        .is_ok_and(|grant| grant == Some(true))
    {
        return s
            .store
            .agent_access_scope(peer, record.agent_id, Some(&record.project_id))
            .is_ok_and(
                |scope| matches!(scope, Some((_, path, AgentAccessMode::Use)) if path == root),
            );
    }
    s.store
        .project_at(&root)
        .ok()
        .flatten()
        .is_some_and(|project| {
            project.project_id == record.project_id && project.shared && !project.hidden
        })
}

fn established(s: &AppState, actor: Actor, record: &SessionRecord) -> bool {
    actor.owner || (record.origin.node_id == actor.node_id && check_place(s, record).is_ok())
}

fn grant<'a>(policy: &'a Policy, actor: Actor, record: &SessionRecord) -> Option<&'a SessionShare> {
    policy
        .session_shares
        .iter()
        .find(|share| share.peer == actor.node_id && share.session == record.session_id)
}

pub(crate) fn access(
    s: &AppState,
    policy: &Policy,
    actor: Actor,
    record: &SessionRecord,
) -> SessionAccess {
    if s.task_decision(actor) == Decision::Denied {
        return SessionAccess::default();
    }
    let mode = if actor.owner {
        AgentAccessMode::Use
    } else {
        match s
            .store
            .agent_access_scope(actor.node_id, record.agent_id, Some(&record.project_id))
        {
            Ok(Some((_, _, mode))) => mode,
            _ => return SessionAccess::default(),
        }
    };
    if established(s, actor, record) {
        return SessionAccess::FULL;
    }
    if record.origin.node_id == actor.node_id && mode == AgentAccessMode::Discover {
        return SessionAccess {
            list: true,
            ..SessionAccess::default()
        };
    }
    if !shared_folder(s, actor.node_id, record) {
        return SessionAccess::default();
    }
    grant(policy, actor, record).map_or_else(SessionAccess::default, |share| SessionAccess {
        append: share.access.append && share.use_context && mode == AgentAccessMode::Use,
        ..share.access
    })
}

pub(crate) fn read_current_result(
    policy: &Policy,
    actor: Actor,
    record: &SessionRecord,
    access: SessionAccess,
) -> bool {
    access.read_history
        || (access.any()
            && grant(policy, actor, record).is_some_and(|share| share.read_current_result))
}

pub(crate) fn read_usage(
    s: &AppState,
    policy: &Policy,
    actor: Actor,
    record: &SessionRecord,
    access: SessionAccess,
) -> bool {
    access.any()
        && (established(s, actor, record)
            || grant(policy, actor, record).is_some_and(|share| share.read_usage))
}

pub(super) fn append_allowed(s: &AppState, peer: Uuid, record: &SessionRecord) -> bool {
    let actor = Actor {
        node_id: peer,
        owner: false,
    };
    access(s, &s.current_policy(), actor, record).append
}

fn list(
    s: &AppState,
    actor: Actor,
    filter: SessionDirectoryQuery,
    profile: Option<Uuid>,
) -> Result<SessionDirectoryPage> {
    filter.validate()?;
    let node_id = s.instance.card.node_id;
    if filter.node_id.is_some_and(|id| id != node_id) {
        return Err(MeshError::input(
            "session directory filter names another executor",
        ));
    }
    let policy = s.current_policy();
    let explicitly_listed: Vec<_> = policy
        .session_shares
        .iter()
        .filter(|share| !actor.owner && share.peer == actor.node_id && share.access.list)
        .filter(|share| {
            s.store
                .session(share.session)
                .is_ok_and(|record| shared_folder(s, actor.node_id, &record))
        })
        .map(|share| share.session)
        .collect();
    let mut records = s.store.session_directory(
        &filter,
        (!actor.owner).then_some(actor.node_id),
        &explicitly_listed,
        profile.map(|profile| (actor.node_id, profile)),
    )?;
    let limit = filter.limit.unwrap_or(30);
    let more = records.len() > limit;
    records.truncate(limit);
    let mut sessions = Vec::with_capacity(records.len());
    for record in records {
        // A project share may have changed while the query was running.
        let access = access(s, &policy, actor, &record);
        if !access.list {
            continue;
        }
        let card = s.store.agent(record.agent_id).ok().map(|(card, _)| card);
        let ready = card.is_some_and(|card| {
            card.probe.version_supported
                && (record.agent_session_id.is_none()
                    || card.probe.session_resume != "not_supported"
                    || (profile.is_none()
                        && s.sessions
                            .live(record.session_id)
                            .is_some_and(|live| live.conn.alive())))
                && if profile.is_some() {
                    card.probe.managed_run == "passed"
                        && matches!(card.availability.as_str(), "idle" | "busy")
                } else {
                    !matches!(card.availability.as_str(), "disabled" | "retired")
                }
        });
        sessions.push(SessionSummary {
            node_id,
            session_id: record.session_id,
            agent_id: record.agent_id,
            project_id: record.project_id,
            title: if access.read_history {
                clip(&record.title, 240).0
            } else {
                "共享会话".into()
            },
            updated_at: record.updated_at,
            status: record.status,
            access,
            can_continue: access.append && ready && record.status == SessionStatus::Idle,
        });
    }
    let next_cursor = sessions
        .last()
        .filter(|_| more)
        .map(|last| SessionDirectoryCursor {
            updated_at: last.updated_at,
            session_id: last.session_id,
        });
    Ok(SessionDirectoryPage {
        node_id,
        sessions,
        next_cursor,
    })
}

async fn owner_list(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Json(filter): Json<SessionDirectoryQuery>,
) -> ApiResult<SessionDirectoryPage> {
    let profile = crate::native_delegation::owner_or_caller(&s, &headers, &c)?;
    filter.validate()?;
    if let Some(node) = filter
        .node_id
        .filter(|node| *node != s.instance.card.node_id)
    {
        let client = peer_client(&s, node)?;
        let path = if let Some(profile) = profile {
            s.store.native_origin(profile, true)?;
            capabilities::require(&client, node, &[hmesh_core::native_delegation::FEATURE]).await?;
            format!("/hmesh/v1/native/session-directory/{profile}")
        } else {
            capabilities::require(&client, node, &[capabilities::SESSION_DIRECTORY]).await?;
            "/hmesh/v1/session-directory".into()
        };
        let page: SessionDirectoryPage = client.post(&path, &filter).await.map_err(unsupported)?;
        if let Some(profile) = profile {
            s.store.native_origin(profile, true)?;
        }
        if page.node_id != node || page.sessions.iter().any(|session| session.node_id != node) {
            return Err(err(
                ErrorCode::TaskConflict,
                "session directory returned a different executor",
            ));
        }
        return Ok(Json(page));
    }
    if let Some(profile) = profile {
        s.store.native_origin(profile, false)?;
    }
    Ok(Json(list(&s, local_actor(&s), filter, profile)?))
}

async fn peer_list(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Json(filter): Json<SessionDirectoryQuery>,
) -> ApiResult<SessionDirectoryPage> {
    let actor = s.actor(&headers, &c)?;
    if s.task_decision(actor) == Decision::Denied {
        return Err(missing().into());
    }
    Ok(Json(list(&s, actor, filter, None)?))
}

fn local_actor(s: &AppState) -> Actor {
    Actor {
        node_id: s.instance.card.node_id,
        owner: true,
    }
}

fn native_peer(
    s: &AppState,
    headers: &HeaderMap,
    c: &ConnectionIdentity,
    profile: Uuid,
) -> std::result::Result<Actor, ApiError> {
    let actor = s.actor(headers, c)?;
    if actor.owner || profile.is_nil() || s.task_decision(actor) == Decision::Denied {
        return Err(missing().into());
    }
    Ok(actor)
}

async fn native_peer_list(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(profile): Path<Uuid>,
    Json(filter): Json<SessionDirectoryQuery>,
) -> ApiResult<SessionDirectoryPage> {
    let actor = native_peer(&s, &headers, &c, profile)?;
    Ok(Json(list(&s, actor, filter, Some(profile))?))
}

fn unsupported(error: MeshError) -> MeshError {
    if error.code == ErrorCode::InvalidInput
        && error.message == "request does not match the route contract or body limit"
    {
        MeshError::new(
            ErrorCode::UnsupportedVersion,
            "executor does not support routed session discovery and continuation",
        )
    } else {
        error
    }
}

fn scoped_session(
    s: &AppState,
    actor: Actor,
    id: Uuid,
    needed: fn(SessionAccess) -> bool,
) -> Result<SessionRecord> {
    let record = s.store.session(id).map_err(|error| {
        if error.code == ErrorCode::TaskUnknown {
            missing()
        } else {
            error
        }
    })?;
    if s.task_decision(actor) == Decision::Denied
        || !needed(access(s, &s.current_policy(), actor, &record))
    {
        return Err(missing());
    }
    Ok(record)
}

fn shared_view(s: &AppState, actor: Actor, mut record: SessionRecord) -> SessionRecord {
    if !established(s, actor, &record) {
        if !access(s, &s.current_policy(), actor, &record).read_history {
            record.title = "共享会话".into();
            record.last_final_text = None;
            record.last_stop_reason = None;
            record.last_error = None;
        }
        record.approver = Approver::Local;
        record.pending_message = None;
        record.agent_session_id = None;
        record.config_options.clear();
        record.config_values.clear();
        record.origin.label = None;
        record.origin.chain.clear();
    }
    record.for_peer()
}

fn check_native_session(
    s: &AppState,
    actor: Actor,
    profile: Option<Uuid>,
    record: &SessionRecord,
) -> Result<()> {
    if actor.owner && profile.is_none() {
        return Ok(());
    }
    if s.store.native_child_turn(record.session_id)?.is_some() {
        return Err(missing());
    }
    let owner = s.store.native_session_owner(record.session_id)?;
    let allowed = if let Some(profile) = profile {
        let ownership = match owner {
            Some(owner) => owner == profile && actor.node_id == record.origin.node_id,
            None => !actor.owner,
        };
        ownership
            && s.store.native_receiver_allowed(
                actor.node_id,
                profile,
                record.agent_id,
                &record.project_id,
                Some(hmesh_core::native_delegation::DelegationKind::Session),
            )?
    } else {
        owner.is_none()
    };
    if allowed { Ok(()) } else { Err(missing()) }
}

async fn events(
    s: &AppState,
    actor: Actor,
    id: Uuid,
    q: EventQuery,
    profile: Option<Uuid>,
) -> Result<SessionEventPage> {
    if q.after > i64::MAX as u64 {
        return Err(MeshError::input("invalid session event cursor"));
    }
    let needed = if q.status_only {
        SessionAccess::any
    } else {
        |access: SessionAccess| access.read_history
    };
    let record = scoped_session(s, actor, id, needed)?;
    check_native_session(s, actor, profile, &record)?;
    let mut page = if q.status_only || established(s, actor, &record) {
        wait_events(s, id, q.after, q.wait, q.status_only).await?
    } else {
        let policy = s.current_policy();
        let share = access(s, &policy, actor, &record);
        let permit_usage = read_usage(s, &policy, actor, &record, share);
        let mut events = s
            .store
            .conversation_events(id, q.after, MAX_PAGE_EVENTS, permit_usage)?;
        fit_page(&mut events);
        let next = events.last().map_or(q.after, |event| event.seq);
        SessionEventPage {
            session: record,
            events,
            next,
        }
    };
    // Revocation or a project change during a long read stops the response.
    let record = scoped_session(s, actor, id, needed)?;
    check_native_session(s, actor, profile, &record)?;
    let policy = s.current_policy();
    let share = access(s, &policy, actor, &record);
    if !read_usage(s, &policy, actor, &record, share) {
        page.events.retain(|event| event.kind != "usage");
    }
    page.session = shared_view(s, actor, record);
    Ok(page)
}

async fn owner_events(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path((node, id)): Path<(Uuid, Uuid)>,
    Query(q): Query<EventQuery>,
) -> ApiResult<SessionEventPage> {
    let profile = crate::native_delegation::owner_or_caller(&s, &headers, &c)?;
    if let Some(profile) = profile {
        s.store
            .native_origin(profile, node != s.instance.card.node_id)?;
    }
    if node == s.instance.card.node_id {
        let page = events(&s, local_actor(&s), id, q, profile).await?;
        if let Some(profile) = profile {
            s.store.native_origin(profile, false)?;
        }
        return Ok(Json(page));
    }
    let client = peer_client(&s, node)?;
    let path = if let Some(profile) = profile {
        capabilities::require(&client, node, &[hmesh_core::native_delegation::FEATURE]).await?;
        format!("/hmesh/v1/native/session-directory/{profile}/{id}/events")
    } else {
        capabilities::require(&client, node, &[capabilities::SESSION_DIRECTORY]).await?;
        format!("/hmesh/v1/session-directory/{id}/events")
    };
    let page: SessionEventPage = client
        .get(&format!(
            "{path}?after={}&wait={}&status_only={}",
            q.after,
            q.wait.min(MAX_WAIT_SECONDS),
            q.status_only
        ))
        .await
        .map_err(unsupported)?;
    check_route(&page.session, node, id)?;
    if page.events.iter().any(|event| event.session_id != id) {
        return Err(err(
            ErrorCode::TaskConflict,
            "session event belongs to a different session",
        ));
    }
    if let Some(profile) = profile {
        s.store.native_origin(profile, true)?;
    }
    Ok(Json(page))
}

async fn peer_events(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(q): Query<EventQuery>,
) -> ApiResult<SessionEventPage> {
    Ok(Json(events(&s, s.actor(&headers, &c)?, id, q, None).await?))
}

async fn native_peer_events(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path((profile, id)): Path<(Uuid, Uuid)>,
    Query(q): Query<EventQuery>,
) -> ApiResult<SessionEventPage> {
    let actor = native_peer(&s, &headers, &c, profile)?;
    Ok(Json(events(&s, actor, id, q, Some(profile)).await?))
}

fn check_route(record: &SessionRecord, node: Uuid, id: Uuid) -> Result<()> {
    if record.node_id != node || record.session_id != id {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "executor returned a different session",
        ));
    }
    Ok(())
}

fn prompt(s: &AppState, actor: Actor, id: Uuid, body: PromptSession) -> Result<SessionRecord> {
    let record = scoped_session(s, actor, id, |access| access.append)?;
    crate::native_delegation::require_legacy_allowed(s, actor, record.agent_id)?;
    check_native_session(s, actor, None, &record)?;
    let from = json!({"node_id":actor.node_id});
    let started = if established(s, actor, &record) {
        begin_turn(s, id, &body.message, from)?
    } else {
        begin_shared_turn(s, id, actor.node_id, &body.message, false)?
    };
    Ok(shared_view(s, actor, started))
}

async fn owner_prompt(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path((node, id)): Path<(Uuid, Uuid)>,
    Json(body): Json<PromptSession>,
) -> ApiResult<SessionRecord> {
    s.owner(&headers, &c)?;
    if node == s.instance.card.node_id {
        return Ok(Json(prompt(&s, s.actor(&headers, &c)?, id, body)?));
    }
    let client = peer_client(&s, node)?;
    capabilities::require(&client, node, &[capabilities::SESSION_DIRECTORY]).await?;
    let record: SessionRecord = client
        .post(&format!("/hmesh/v1/session-directory/{id}/prompt"), &body)
        .await
        .map_err(unsupported)?;
    check_route(&record, node, id)?;
    Ok(Json(record))
}

async fn peer_prompt(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<PromptSession>,
) -> ApiResult<SessionRecord> {
    Ok(Json(prompt(&s, s.actor(&headers, &c)?, id, body)?))
}
