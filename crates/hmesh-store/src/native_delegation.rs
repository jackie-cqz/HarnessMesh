//! Durable profile consent, request binding, delivery acknowledgements and start permits.
use super::*;
use hmesh_core::native_delegation::{
    DelegationKind, DelegationScope, DetachCleanup, DeviceDirectoryChange, NativeProfile,
    OriginAuthorization, PresenceCard, RequestBinding, StartCheck,
};

// Reserve the nil profile for rules explicitly granted to a paired device.
// Legacy rules retain their exact source profile and directory binding.
pub(super) const DEVICE_PROFILE: &str = "00000000-0000-0000-0000-000000000000";

fn denied() -> MeshError {
    MeshError::new(
        ErrorCode::PermissionDenied,
        "origin Agent's delegation authorization is unavailable or withdrawn",
    )
}

pub(super) fn profile_in(c: &Connection, id: Uuid) -> Result<NativeProfile> {
    let body: Option<String> = c
        .query_row(
            "SELECT profile_json FROM native_profiles WHERE profile_id=?1",
            [id.to_string()],
            |row| row.get(0),
        )
        .optional()
        .map_err(internal)?;
    decode(&body.ok_or_else(denied)?)
}

fn write_profile(tx: &Connection, profile: &NativeProfile) -> Result<()> {
    tx.execute(
        "UPDATE native_profiles SET profile_json=?2 WHERE profile_id=?1",
        params![profile.profile_id.to_string(), encode(profile)?],
    )
    .map_err(internal)?;
    Ok(())
}

fn single_product(harness: HarnessKind) -> bool {
    harness != HarnessKind::Acp
}

fn primary_in(c: &Connection, harness: HarnessKind) -> Result<Option<NativeProfile>> {
    c.query_row(
        "SELECT n.profile_json FROM native_agent_primary p JOIN native_profiles n USING(profile_id) WHERE p.harness=?1",
        [harness.as_str()],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map_err(internal)?
    .map(|body| decode(&body))
    .transpose()
}

pub(super) fn profile_selected(c: &Connection, profile: &NativeProfile) -> Result<bool> {
    if !single_product(profile.harness) {
        return Ok(true);
    }
    Ok(primary_in(c, profile.harness)?
        .is_some_and(|primary| primary.profile_id == profile.profile_id))
}

fn native_profiles_in(c: &Connection) -> Result<Vec<NativeProfile>> {
    let mut query = c
        .prepare("SELECT profile_json FROM native_profiles ORDER BY profile_id")
        .map_err(internal)?;
    query
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(internal)?
        .map(|row| decode(&row.map_err(internal)?))
        .collect()
}

fn receiver_idle(c: &Connection, agent: Uuid) -> Result<()> {
    super::ensure_agent_tasks_idle(c, agent)?;
    let busy: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions WHERE agent_id=?1 AND status IN ('pending_approval','running','waiting_permission','cancelling'))",
        [agent.to_string()], |row| row.get(0),
    ).map_err(internal)?;
    if busy {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "finish or stop the Agent's active sessions first",
        ));
    }
    Ok(())
}

fn receiver_selected(c: &Connection, agent: Uuid) -> Result<bool> {
    let product = c
        .query_row(
            "SELECT json_extract(config_json,'$.agent.harness') FROM agents WHERE agent_id=?1",
            [agent.to_string()],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(internal)?;
    let Some(kind) = product
        .as_deref()
        .and_then(|name| HarnessKind::find(hmesh_core::agents::CATALOG, name))
        .filter(|kind| single_product(*kind))
    else {
        return Ok(true);
    };
    if let Some(profile) = primary_in(c, kind)? {
        if profile.receiver_agent_id.unwrap_or(profile.profile_id) == agent {
            return Ok(!profile.detached);
        }
        // Before an initiating profile has acquired an ACP receiver, an
        // already configured standalone receiver remains usable.
        if profile.detached
            || profile.receiver_agent_id.is_some()
            || c.query_row(
                "SELECT EXISTS(SELECT 1 FROM agents WHERE agent_id=?1)",
                [profile.profile_id.to_string()],
                |row| row.get::<_, bool>(0),
            )
            .map_err(internal)?
        {
            return Ok(false);
        }
    }
    c.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM native_profiles n
              WHERE json_extract(n.profile_json,'$.harness')=?1
                AND NOT coalesce(json_extract(n.profile_json,'$.detached'),0)
                AND NOT EXISTS(SELECT 1 FROM native_agent_primary p WHERE p.profile_id=n.profile_id))
         AND NOT EXISTS(SELECT 1 FROM native_receivers r JOIN agents a USING(agent_id)
              WHERE r.enabled AND a.agent_id<>?2 AND json_extract(a.config_json,'$.agent.harness')=?1)",
        params![kind.as_str(), agent.to_string()], |row| row.get(0),
    ).map_err(internal)
}

fn change_scope(
    tx: &Connection,
    node: Uuid,
    profile: &mut NativeProfile,
    scope: DelegationScope,
    discoverable: bool,
) -> Result<()> {
    for cross in [false, true] {
        if profile.scope.permits(cross) && !scope.permits(cross) {
            tx.execute(
                "UPDATE native_delegations SET revoked=1,nonce=NULL,permitted=0 WHERE sender=?1 AND profile_id=?2
                 AND generation=?3 AND (executor<>sender)=?4",
                params![node.to_string(), profile.profile_id.to_string(), generation(profile, cross), cross],
            )
            .map_err(internal)?;
            if cross {
                profile.cross_generation += 1;
            } else {
                profile.local_generation += 1;
            }
        }
    }
    profile.scope = scope;
    profile.discoverable = discoverable;
    Ok(())
}

fn change_receiver(tx: &Transaction<'_>, agent: Uuid, enabled: bool) -> Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO native_receivers VALUES(?1,?2)",
        params![agent.to_string(), enabled],
    )
    .map_err(internal)?;
    if !enabled {
        revoke_receiver_in(tx, agent, None, None)?;
    }
    Ok(())
}

fn detached_receiver(c: &Connection, profile: &NativeProfile) -> Result<Option<Uuid>> {
    let id = profile.profile_id;
    let agent = profile.receiver_agent_id.unwrap_or(id);
    let exclusive: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agents WHERE agent_id=?1)
            AND NOT EXISTS(SELECT 1 FROM native_profiles WHERE profile_id<>?2
                AND coalesce(json_extract(profile_json,'$.detached'),0)=0
                AND coalesce(json_extract(profile_json,'$.receiver_agent_id'),profile_id)=?1)",
            params![agent.to_string(), id.to_string()],
            |row| row.get(0),
        )
        .map_err(internal)?;
    if !exclusive {
        return Ok(None);
    }
    let busy: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE agent_id=?1
            AND status IN ('pending_approval','running','waiting_permission'))",
            [agent.to_string()],
            |row| row.get(0),
        )
        .map_err(internal)?;
    if busy {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "finish or stop the Agent's active sessions before detaching",
        ));
    }
    Ok(Some(agent))
}

fn generation(profile: &NativeProfile, cross: bool) -> i64 {
    if cross {
        profile.cross_generation
    } else {
        profile.local_generation
    }
}

fn authorized_origin_profile(c: &Connection, id: Uuid, cross: bool) -> Result<NativeProfile> {
    let profile = profile_in(c, id)?;
    if profile.detached
        || !profile_selected(c, &profile)?
        || profile.registered_at.is_none()
        || !profile.scope.permits(cross)
    {
        return Err(denied());
    }
    Ok(profile)
}

pub(super) fn origin_in(c: &Connection, id: Uuid, cross: bool) -> Result<OriginAuthorization> {
    let profile = authorized_origin_profile(c, id, cross)?;
    Ok(OriginAuthorization {
        profile_id: id,
        generation: generation(&profile, cross),
    })
}

pub(super) fn bind_in(
    tx: &Transaction<'_>,
    sender: Uuid,
    executor: Uuid,
    binding: RequestBinding,
    execution: Option<Uuid>,
    from_origin: bool,
) -> Result<()> {
    // A live delivery cannot also be attached to an ACP turn.
    if execution.is_some() && binding.kind==DelegationKind::Session && tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM live_orders WHERE id=?1 UNION ALL SELECT 1 FROM live_origins WHERE id=?1)",
        [binding.request_id.to_string()],|r|r.get::<_,bool>(0)).map_err(internal)?{
        return Err(MeshError::new(ErrorCode::TaskConflict,"request is bound to a native host"))
    }
    if from_origin
        && origin_in(tx, binding.origin.profile_id, sender != executor)? != binding.origin
    {
        return Err(denied());
    }
    let key = params![
        sender.to_string(),
        binding.kind.as_str(),
        binding.request_id.to_string()
    ];
    let old: Option<(String, String, i64, bool)> = tx
        .query_row(
            "SELECT executor,profile_id,generation,revoked FROM native_delegations
         WHERE sender=?1 AND kind=?2 AND request_id=?3",
            key,
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(internal)?;
    if let Some((node, profile, version, revoked)) = old {
        if revoked {
            return Err(denied());
        }
        if node != executor.to_string()
            || profile != binding.origin.profile_id.to_string()
            || version != binding.origin.generation
        {
            return Err(MeshError::new(
                ErrorCode::TaskConflict,
                "original request belongs to a different delegation authorization",
            ));
        }
        if let Some(id) = execution {
            let matches: bool = tx
                .query_row(
                    "SELECT execution_id IS NULL OR execution_id=?4 FROM native_delegations
                WHERE sender=?1 AND kind=?2 AND request_id=?3",
                    params![
                        sender.to_string(),
                        binding.kind.as_str(),
                        binding.request_id.to_string(),
                        id.to_string()
                    ],
                    |r| r.get(0),
                )
                .map_err(internal)?;
            if !matches {
                return Err(MeshError::new(
                    ErrorCode::TaskConflict,
                    "request is bound to a different execution ID",
                ));
            }
            tx.execute(
                "UPDATE native_delegations SET execution_id=?4 WHERE sender=?1 AND kind=?2 AND request_id=?3 AND execution_id IS NULL",
                params![sender.to_string(), binding.kind.as_str(), binding.request_id.to_string(), id.to_string()],
            ).map_err(internal)?;
        }
    } else {
        tx.execute(
            "INSERT INTO native_delegations(sender,kind,request_id,executor,profile_id,generation,execution_id)
             VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![sender.to_string(), binding.kind.as_str(), binding.request_id.to_string(), executor.to_string(),
                binding.origin.profile_id.to_string(), binding.origin.generation, execution.map(|id| id.to_string())],
        ).map_err(internal)?;
    }
    Ok(())
}

pub(super) fn is_bound_in(
    c: &Connection,
    sender: Uuid,
    kind: DelegationKind,
    request: Uuid,
) -> Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM native_delegations WHERE sender=?1 AND kind=?2 AND request_id=?3)",
        params![sender.to_string(),kind.as_str(),request.to_string()], |row| row.get(0),
    ).map_err(internal)
}

pub(super) fn require_legacy_in(
    c: &Connection,
    sender: Uuid,
    kind: DelegationKind,
    request: Uuid,
) -> Result<()> {
    if is_bound_in(c, sender, kind, request)? {
        return Err(denied());
    }
    Ok(())
}

pub(super) fn revoked_in(c: &Connection, kind: DelegationKind, id: Uuid) -> Result<bool> {
    c.query_row("SELECT EXISTS(SELECT 1 FROM native_delegations WHERE kind=?1 AND execution_id=?2 AND revoked)",
        params![kind.as_str(),id.to_string()], |r| r.get(0)).map_err(internal)
}

fn millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

/// Reserve a scheduling slot, then require an independent fresh permit after
/// workspace and executable preparation. Only Launch records a process start.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StartAction {
    Observe,
    Reserve,
    Ready,
    Launch,
}

pub(super) fn start_in(
    c: &Connection,
    kind: DelegationKind,
    id: Uuid,
    action: StartAction,
) -> Result<bool> {
    struct StartState {
        is_local: bool,
        profile: String,
        generation: i64,
        deadline: i64,
        permitted: bool,
        reserved: bool,
        started: bool,
        revoked: bool,
    }
    let row=c.query_row(
        "SELECT sender=executor,profile_id,generation,COALESCE(deadline_ms,0),permitted,reserved,started,revoked
         FROM native_delegations WHERE kind=?1 AND execution_id=?2",
        params![kind.as_str(),id.to_string()],
        |row| Ok(StartState { is_local:row.get(0)?,profile:row.get(1)?,generation:row.get(2)?,
            deadline:row.get(3)?,permitted:row.get(4)?,reserved:row.get(5)?,started:row.get(6)?,revoked:row.get(7)? }),
    ).optional().map_err(internal)?;
    let Some(state) = row else {
        return Ok(true);
    };
    if state.revoked {
        return if matches!(action, StartAction::Ready | StartAction::Launch) {
            Err(denied())
        } else {
            Ok(false)
        };
    }
    if state.started
        || (state.reserved && matches!(action, StartAction::Observe | StartAction::Reserve))
    {
        return Ok(true);
    }
    let now = millis();
    let allowed = if state.is_local {
        origin_in(c, Uuid::parse_str(&state.profile).map_err(internal)?, false)
            .is_ok_and(|authorization| authorization.generation == state.generation)
    } else {
        state.deadline > now && state.permitted
    };
    if allowed && matches!(action, StartAction::Reserve | StartAction::Launch) {
        c.execute("UPDATE native_delegations SET reserved=1,started=?3,nonce=NULL,deadline_ms=NULL,permitted=0
            WHERE kind=?1 AND execution_id=?2",
            params![kind.as_str(),id.to_string(),action==StartAction::Launch]).map_err(internal)?;
    } else if !allowed && !state.is_local && state.deadline <= now && action != StartAction::Observe
    {
        c.execute(
            "UPDATE native_delegations SET nonce=?3,deadline_ms=?4,permitted=0
            WHERE kind=?1 AND execution_id=?2",
            params![
                kind.as_str(),
                id.to_string(),
                Uuid::new_v4().to_string(),
                now + 5_000
            ],
        )
        .map_err(internal)?;
    }
    Ok(allowed)
}

fn parse_binding(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String, String, i64)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
}

fn binding(row: (String, String, String, i64)) -> Result<RequestBinding> {
    let (kind, request, profile, generation) = row;
    Ok(RequestBinding {
        kind: if kind == "task" {
            DelegationKind::Task
        } else {
            DelegationKind::Session
        },
        request_id: Uuid::parse_str(&request).map_err(internal)?,
        origin: OriginAuthorization {
            profile_id: Uuid::parse_str(&profile).map_err(internal)?,
            generation,
        },
    })
}

fn revoke_receiver_in(
    tx: &Transaction<'_>,
    agent: Uuid,
    scope: Option<(Uuid, Option<Uuid>, &str)>,
    kind: Option<DelegationKind>,
) -> Result<()> {
    let (node, profile, project) = scope.map_or((None, None, None), |(node, profile, project)| {
        (
            Some(node.to_string()),
            profile.map(|profile| profile.to_string()),
            Some(project),
        )
    });
    tx.execute(
        "UPDATE native_delegations AS d SET revoked=1,permitted=0,nonce=NULL
        WHERE d.execution_id IS NOT NULL AND (?2 IS NULL OR d.sender=?2)
        AND (?3 IS NULL OR d.profile_id=?3)
        AND (?5 IS NULL OR d.kind=?5)
        AND (?2 IS NULL OR NOT EXISTS (SELECT 1 FROM device_grants b WHERE b.peer_id=?2 AND b.enabled))
        AND (?2 IS NULL OR NOT EXISTS (
            SELECT 1 FROM native_receiver_grants g
            JOIN agents a ON a.agent_id=g.agent_id
            LEFT JOIN projects p ON p.project_id=g.project_id AND p.hidden=0
            WHERE g.node_id=d.sender AND g.profile_id IN (d.profile_id,?6)
              AND g.agent_id=?1 AND g.project_id=?4 AND g.kind=d.kind
              AND g.project_root=CASE WHEN a.project_id=g.project_id THEN json_extract(a.config_json,'$.project.root') ELSE p.path END
        ))
        AND ((d.kind='task' AND d.input_agent=?1 AND (?4 IS NULL OR d.input_project=?4))
          OR (d.kind='task' AND EXISTS(SELECT 1 FROM tasks t WHERE t.task_id=d.execution_id
                  AND json_extract(t.record_json,'$.agent_id')=?1
                  AND (?4 IS NULL OR json_extract(t.record_json,'$.project_id')=?4)))
          OR (d.kind='session' AND EXISTS(SELECT 1 FROM session_turn_requests r
                  WHERE r.turn_id=d.execution_id AND json_extract(r.receipt_json,'$.agent_id')=?1
                  AND (?4 IS NULL OR json_extract(r.receipt_json,'$.project_id')=?4))))",
        params![
            agent.to_string(),
            node,
            profile,
            project,
            kind.map(DelegationKind::as_str),
            DEVICE_PROFILE
        ],
    )
    .map_err(internal)?;
    Ok(())
}

fn receiver_allowed_in(
    c: &Connection,
    node: Uuid,
    profile: Uuid,
    agent: Uuid,
    project: &str,
    kind: Option<DelegationKind>,
) -> Result<bool> {
    if !receiver_selected(c, agent)? {
        return Ok(false);
    }
    let local: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM agents WHERE agent_id=?1 AND json_extract(card_json,'$.node_id')=?2)",
        params![agent.to_string(), node.to_string()],
        |r| r.get(0),
    ).map_err(internal)?;
    if local {
        let caller = match authorized_origin_profile(c, profile, false) {
            Ok(caller) => caller,
            Err(error) if error.code == ErrorCode::PermissionDenied => return Ok(false),
            Err(error) => return Err(error),
        };
        if caller.receiver_agent_id.unwrap_or(caller.profile_id) == agent {
            return Ok(false);
        }
        return c.query_row(
            "SELECT EXISTS(SELECT 1 FROM native_receivers r JOIN agents a USING(agent_id)
             WHERE r.enabled AND a.agent_id=?1
             AND (a.project_id=?2 OR EXISTS(SELECT 1 FROM projects p WHERE p.project_id=?2 AND NOT p.hidden)))",
            params![agent.to_string(), project], |r| r.get(0),
        ).map_err(internal);
    }
    c.query_row(
            "SELECT EXISTS(SELECT 1 FROM native_device_projects d JOIN agents a USING(agent_id)
             WHERE d.peer_id=?1 AND d.agent_id=?3 AND d.project_id=?4
             AND (?5 IS NULL OR ?5='session' OR a.project_id=d.project_id))
             OR (NOT EXISTS(SELECT 1 FROM device_grants WHERE peer_id=?1)
             AND EXISTS(SELECT 1 FROM native_receiver_grants g JOIN native_receivers r USING(agent_id)
             JOIN agents a USING(agent_id) LEFT JOIN projects p ON p.project_id=g.project_id AND p.hidden=0
             WHERE r.enabled AND g.node_id=?1 AND g.profile_id IN (?2,?6) AND g.agent_id=?3 AND g.project_id=?4 AND (?5 IS NULL OR g.kind=?5)
               AND g.project_root=CASE WHEN a.project_id=g.project_id THEN json_extract(a.config_json,'$.project.root') ELSE p.path END))",
            params![node.to_string(),profile.to_string(),agent.to_string(),project,kind.map(DelegationKind::as_str),DEVICE_PROFILE], |row| row.get(0),
        ).map_err(internal)
}

pub(super) fn remove_device_receiver_grants(
    tx: &Transaction<'_>,
    node: Uuid,
    agent: Uuid,
    project: &str,
) -> Result<()> {
    let changed = tx.execute(
        "DELETE FROM native_receiver_grants WHERE node_id=?1 AND agent_id=?2 AND project_id=?3 AND profile_id=?4",
        params![node.to_string(),agent.to_string(),project,DEVICE_PROFILE],
    ).map_err(internal)?;
    if changed > 0 {
        revoke_receiver_in(tx, agent, Some((node, None, project)), None)?;
    }
    Ok(())
}

fn check_device_grant(c: &Connection, node: Uuid, agent: Uuid) -> Result<()> {
    let eligible: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM native_receivers WHERE agent_id=?1 AND enabled)
         AND EXISTS(SELECT 1 FROM trusted_peers WHERE peer_node_id=?2 AND status='trusted')",
            params![agent.to_string(), node.to_string()],
            |row| row.get(0),
        )
        .map_err(internal)?;
    if !eligible || !receiver_selected(c, agent)? {
        return Err(MeshError::new(
            ErrorCode::PermissionDenied,
            "enable reception and select a paired computer before granting access",
        ));
    }
    Ok(())
}

fn write_receiver_grant(
    tx: &Transaction<'_>,
    node: Uuid,
    profile: Uuid,
    agent: Uuid,
    project: &str,
    kind: DelegationKind,
    enabled: bool,
) -> Result<()> {
    let key = params![
        node.to_string(),
        profile.to_string(),
        agent.to_string(),
        project,
        kind.as_str()
    ];
    if enabled {
        let updates=tx.execute("INSERT INTO native_receiver_grants
            SELECT ?1,?2,?3,?4,CASE WHEN a.project_id=?4 THEN json_extract(a.config_json,'$.project.root') ELSE p.path END,?5
            FROM agents a LEFT JOIN projects p ON p.project_id=?4 AND p.hidden=0
            WHERE a.agent_id=?3 AND (a.project_id=?4 OR p.path IS NOT NULL)
            ON CONFLICT(node_id,profile_id,agent_id,project_id,kind) DO UPDATE SET project_root=excluded.project_root",key).map_err(internal)?;
        if updates == 0 {
            return Err(MeshError::new(
                ErrorCode::ProjectNotFound,
                "the chosen Agent project is unavailable",
            ));
        }
    } else {
        tx.execute("DELETE FROM native_receiver_grants WHERE node_id=?1 AND profile_id=?2 AND agent_id=?3 AND project_id=?4 AND kind=?5",key).map_err(internal)?;
    }
    Ok(())
}

pub(super) fn require_receiver_in(
    c: &Connection,
    node: Uuid,
    profile: Uuid,
    agent: Uuid,
    project: &str,
    kind: DelegationKind,
) -> Result<()> {
    if !receiver_allowed_in(c, node, profile, agent, project, Some(kind))? {
        return Err(denied());
    }
    Ok(())
}

/// The server-side origin and immediate parent of a managed ACP turn.
#[derive(Debug, Clone, Copy)]
pub struct ManagedTurn {
    pub sender: Uuid,
    pub origin: OriginAuthorization,
    pub parent: Option<Uuid>,
    pub revoked: bool,
}

fn managed_turn_in(c: &Connection, turn: Uuid) -> Result<Option<ManagedTurn>> {
    let row = c
        .query_row(
            "SELECT sender,profile_id,generation,parent_turn_id,revoked FROM native_delegations
        WHERE kind='session' AND execution_id=?1",
            [turn.to_string()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()
        .map_err(internal)?;
    row.map(|(sender, profile, generation, parent, revoked)| {
        Ok(ManagedTurn {
            sender: Uuid::parse_str(&sender).map_err(internal)?,
            origin: OriginAuthorization {
                profile_id: Uuid::parse_str(&profile).map_err(internal)?,
                generation,
            },
            parent: parent
                .map(|id| Uuid::parse_str(&id).map_err(internal))
                .transpose()?,
            revoked,
        })
    })
    .transpose()
}

pub(super) fn can_inherit_in(c: &Connection, turn: Uuid) -> Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM native_delegations d
        JOIN session_turn_requests r ON r.turn_id=d.execution_id
        JOIN sessions s ON s.session_id=r.session_id
        WHERE d.kind='session' AND d.execution_id=?1 AND d.started AND NOT d.revoked
          AND json_extract(s.record_json,'$.active_turn_id')=?1
          AND json_extract(s.record_json,'$.stop_requested') IS NULL
          AND s.status IN ('running','waiting_permission'))",
        [turn.to_string()],
        |row| row.get(0),
    )
    .map_err(internal)
}

pub(super) fn bind_child_in(
    tx: &Transaction<'_>,
    parent: Uuid,
    binding: RequestBinding,
    turn: Uuid,
    session: &hmesh_core::sessions::SessionRecord,
) -> Result<()> {
    let scope = managed_turn_in(tx, parent)?.ok_or_else(denied)?;
    if !can_inherit_in(tx, parent)?
        || scope.origin != binding.origin
        || binding.kind != DelegationKind::Session
        || scope.sender != session.origin.root_node_id
    {
        return Err(denied());
    }
    require_receiver_in(
        tx,
        scope.sender,
        scope.origin.profile_id,
        session.agent_id,
        &session.project_id,
        DelegationKind::Session,
    )?;
    let root_request: String = tx
        .query_row(
            "SELECT COALESCE(root_request_id,request_id) FROM native_delegations
        WHERE kind='session' AND execution_id=?1",
            [parent.to_string()],
            |r| r.get(0),
        )
        .map_err(internal)?;
    bind_in(
        tx,
        scope.sender,
        session.node_id,
        binding,
        Some(turn),
        scope.sender == session.node_id,
    )?;
    tx.execute(
        "UPDATE native_delegations SET parent_turn_id=?2,root_request_id=?3
        WHERE kind='session' AND execution_id=?1",
        params![turn.to_string(), parent.to_string(), root_request],
    )
    .map_err(internal)?;
    Ok(())
}

pub(super) fn stop_children_in(c: &Connection, parent: Uuid) -> Result<()> {
    // The migration's trigger cascades an inherited withdrawal down the chain.
    c.execute(
        "UPDATE native_delegations SET revoked=1,nonce=NULL,permitted=0
        WHERE parent_turn_id=?1 AND NOT revoked",
        [parent.to_string()],
    )
    .map_err(internal)?;
    Ok(())
}

impl Store {
    pub fn native_managed_turn(&self, turn: Uuid) -> Result<Option<ManagedTurn>> {
        self.read(|c| managed_turn_in(c, turn))
    }

    pub fn require_native_turn_write_grant(&self, turn: Uuid) -> Result<()> {
        self.read(|c| {
            let (sender, epoch, shared): (String, i64, bool) = c
                .query_row(
                    "SELECT sender,turn_write_epoch,turn_shared_scope FROM native_delegations
                 WHERE kind='session' AND execution_id=?1 AND NOT revoked",
                    [turn.to_string()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(internal)?
                .ok_or_else(denied)?;
            let receipt = super::session_turns::by_turn(c, turn)?;
            super::write_grants::check_native_turn(
                c,
                &receipt,
                Uuid::parse_str(&sender).map_err(internal)?,
                epoch,
                shared,
            )
        })
    }

    pub fn native_child_turn(&self, session: Uuid) -> Result<Option<Uuid>> {
        self.read(|c| {
            let turn: Option<String> = c
                .query_row(
                    "SELECT d.execution_id FROM native_delegations d
                JOIN session_turn_requests r ON r.turn_id=d.execution_id
                WHERE r.session_id=?1 AND d.kind='session' AND d.parent_turn_id IS NOT NULL",
                    [session.to_string()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(internal)?;
            turn.map(|id| Uuid::parse_str(&id).map_err(internal))
                .transpose()
        })
    }

    pub fn stop_native_session_children(&self, session: Uuid) -> Result<()> {
        self.transaction(|tx| {
            tx.execute("UPDATE native_delegations SET revoked=1,nonce=NULL,permitted=0
                WHERE parent_turn_id IN (SELECT turn_id FROM session_turn_requests WHERE session_id=?1)
                   AND NOT revoked",[session.to_string()]).map_err(internal)?;
            Ok(())
        })
    }

    pub fn register_native_input(
        &self,
        sender: Uuid,
        executor: Uuid,
        patch: &hmesh_core::input_patch::PatchBinding,
        binding: RequestBinding,
    ) -> Result<()> {
        self.transaction(|tx| {
            require_receiver_in(
                tx,
                sender,
                binding.origin.profile_id,
                patch.agent_id,
                &patch.project_id,
                DelegationKind::Task,
            )?;
            bind_in(tx, sender, executor, binding, Some(patch.task_id), false)?;
            tx.execute(
                "UPDATE native_delegations SET input_agent=?2,input_project=?3
                WHERE kind='task' AND execution_id=?1 AND input_agent IS NULL",
                params![
                    patch.task_id.to_string(),
                    patch.agent_id.to_string(),
                    patch.project_id
                ],
            )
            .map_err(internal)?;
            Ok(())
        })
    }

    pub fn native_input_current(&self, submission: Uuid) -> Result<()> {
        self.read(|c| {
            if revoked_in(c, DelegationKind::Task, submission)? {
                Err(denied())
            } else {
                Ok(())
            }
        })
    }

    pub fn native_profile(&self, id: Uuid) -> Result<NativeProfile> {
        self.read(|c| profile_in(c, id))
    }

    pub fn add_native_profile(&self, profile: &NativeProfile, digest: &str) -> Result<()> {
        self.transaction(|tx| {
            if single_product(profile.harness) && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM native_profiles WHERE json_extract(profile_json,'$.harness')=?1)",
                [profile.harness.as_str()], |row| row.get::<_, bool>(0),
            ).map_err(internal)? {
                return Err(MeshError::new(ErrorCode::TaskConflict, "this product already has a native Agent; use or switch its current connection"));
            }
            tx.execute(
                "INSERT INTO native_profiles VALUES(?1,?2,?3)",
                params![profile.profile_id.to_string(), digest, encode(profile)?],
            )
            .map_err(internal)?;
            if single_product(profile.harness) {
                tx.execute("INSERT INTO native_agent_primary VALUES (?1,?2)",
                    params![profile.harness.as_str(), profile.profile_id.to_string()]).map_err(internal)?;
            }
            Ok(())
        })
    }

    pub fn native_profiles(&self) -> Result<Vec<NativeProfile>> {
        self.read(native_profiles_in)
    }

    pub fn primary_native_profile(&self, harness: HarnessKind) -> Result<Option<NativeProfile>> {
        self.read(|c| primary_in(c, harness))
    }

    pub fn native_profile_selected(&self, profile: &NativeProfile) -> Result<bool> {
        self.read(|c| profile_selected(c, profile))
    }

    pub fn selected_native_profiles(&self) -> Result<Vec<NativeProfile>> {
        self.read(|c| {
            let mut selected = Vec::new();
            for profile in native_profiles_in(c)? {
                if !profile.detached && profile_selected(c, &profile)? {
                    selected.push(profile);
                }
            }
            Ok(selected)
        })
    }

    pub fn active_native_credential(&self, id: Uuid) -> Result<Option<String>> {
        self.read(|c| {
            let Ok(profile) = profile_in(c, id) else {
                return Ok(None);
            };
            if profile.detached || !profile_selected(c, &profile)? {
                return Ok(None);
            }
            c.query_row(
                "SELECT credential_sha256 FROM native_profiles WHERE profile_id=?1 AND credential_sha256<>''",
                [id.to_string()],
                |row| row.get(0),
            )
            .optional()
            .map_err(internal)
        })
    }

    pub fn choose_native_primary(&self, node: Uuid, id: Uuid) -> Result<NativeProfile> {
        self.transaction(|tx| {
            let winner = profile_in(tx, id)?;
            if !single_product(winner.harness) {
                return Err(MeshError::input(
                    "this client does not use a named product registration",
                ));
            }
            if let Some(current) = primary_in(tx, winner.harness)? {
                return if current.profile_id == id {
                    Ok(current)
                } else {
                    Err(MeshError::new(
                        ErrorCode::TaskConflict,
                        "the product Agent has already been selected",
                    ))
                };
            }
            let winner_agent = winner.receiver_agent_id.unwrap_or(id);
            for mut other in native_profiles_in(tx)?
                .into_iter()
                .filter(|profile| profile.harness == winner.harness && profile.profile_id != id)
            {
                let agent = other.receiver_agent_id.unwrap_or(other.profile_id);
                if agent != winner_agent
                    && tx
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM agents WHERE agent_id=?1)",
                            [agent.to_string()],
                            |row| row.get::<_, bool>(0),
                        )
                        .map_err(internal)?
                {
                    receiver_idle(tx, agent)?;
                    super::retire_agent_in(tx, agent, false)?;
                    change_receiver(tx, agent, false)?;
                }
                change_scope(tx, node, &mut other, DelegationScope::Denied, false)?;
                other.detached = true;
                write_profile(tx, &other)?;
                tx.execute(
                    "UPDATE native_profiles SET credential_sha256='' WHERE profile_id=?1",
                    [other.profile_id.to_string()],
                )
                .map_err(internal)?;
            }
            tx.execute(
                "INSERT INTO native_agent_primary VALUES (?1,?2)",
                params![winner.harness.as_str(), id.to_string()],
            )
            .map_err(internal)?;
            audit_in(
                tx,
                Some(node),
                "native.primary.select",
                &id.to_string(),
                "owner-approved",
                Uuid::new_v4(),
            )?;
            Ok(winner)
        })
    }

    pub fn check_native_configuration_switch(&self, profile: &NativeProfile) -> Result<()> {
        self.read(|c| receiver_idle(c, profile.receiver_agent_id.unwrap_or(profile.profile_id)))
    }

    pub fn install_native_configuration(
        &self,
        node: Uuid,
        expected: &NativeProfile,
        key: String,
        installation: Uuid,
        digest: &str,
    ) -> Result<NativeProfile> {
        self.transaction(|tx| {
            let mut profile = profile_in(tx, expected.profile_id)?;
            if !profile_selected(tx, &profile)?
                || profile.detach_pending()
                || profile.installation != expected.installation
                || profile.configuration_key != expected.configuration_key
                || profile.detached != expected.detached
            {
                return Err(MeshError::new(
                    ErrorCode::TaskConflict,
                    "the native Agent changed; preview again",
                ));
            }
            if !profile.detached
                && profile.configuration_key.as_ref().map_or(
                    profile.registered_at.is_some() || profile.mcp_verified_at.is_some(),
                    |previous| previous != &key,
                )
            {
                let agent = profile.receiver_agent_id.unwrap_or(profile.profile_id);
                receiver_idle(tx, agent)?;
                change_scope(tx, node, &mut profile, DelegationScope::Denied, false)?;
                if let Some(body) = tx
                    .query_row(
                        "SELECT card_json FROM agents WHERE agent_id=?1",
                        [agent.to_string()],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(internal)?
                {
                    let mut card: AgentCard = decode(&body)?;
                    if card.availability != "retired" && card.availability != "disabled" {
                        card.availability = "unverified".into();
                    }
                    card.probe.managed_run = "not_checked".into();
                    card.probe.authentication = "not_checked".into();
                    tx.execute(
                        "UPDATE agents SET card_json=?2 WHERE agent_id=?1",
                        params![agent.to_string(), encode(&card)?],
                    )
                    .map_err(internal)?;
                    change_receiver(tx, agent, false)?;
                    tx.execute(
                        "DELETE FROM native_receiver_grants WHERE agent_id=?1",
                        [agent.to_string()],
                    )
                    .map_err(internal)?;
                }
            }
            profile.detached = false;
            profile.detach_cleanup = None;
            profile.registered_at = None;
            profile.last_connected_at = None;
            profile.mcp_verified_at = None;
            profile.configuration_key = Some(key);
            profile.installation = Some(installation);
            write_profile(tx, &profile)?;
            tx.execute(
                "UPDATE native_profiles SET credential_sha256=?2 WHERE profile_id=?1",
                params![profile.profile_id.to_string(), digest],
            )
            .map_err(internal)?;
            audit_in(
                tx,
                Some(node),
                "native.configuration.install",
                &profile.profile_id.to_string(),
                "owner-approved",
                Uuid::new_v4(),
            )?;
            Ok(profile)
        })
    }

    pub fn native_profile_credential(&self, id: Uuid) -> Result<Option<String>> {
        self.read(|c| {
            c.query_row(
                "SELECT credential_sha256 FROM native_profiles WHERE profile_id=?1",
                [id.to_string()],
                |row| row.get(0),
            )
            .optional()
            .map_err(internal)
        })
    }

    pub fn replace_native_profile_credential(
        &self,
        id: Uuid,
        digest: &str,
    ) -> Result<NativeProfile> {
        self.transaction(|tx| {
            let mut profile = profile_in(tx, id)?;
            profile.mcp_verified_at = None;
            write_profile(tx, &profile)?;
            tx.execute(
                "UPDATE native_profiles SET credential_sha256=?2 WHERE profile_id=?1",
                params![id.to_string(), digest],
            )
            .map_err(internal)?;
            Ok(profile)
        })
    }

    pub fn note_native_connection(&self, id: Uuid) -> Result<NativeProfile> {
        self.transaction(|tx| {
            let mut profile = profile_in(tx, id)?;
            if profile.detached || !profile_selected(tx, &profile)? {
                return Err(denied());
            }
            let time = now();
            profile.registered_at.get_or_insert(time);
            profile.last_connected_at = Some(time);
            tx.execute(
                "UPDATE native_profiles SET profile_json=?2 WHERE profile_id=?1",
                params![id.to_string(), encode(&profile)?],
            )
            .map_err(internal)?;
            Ok(profile)
        })
    }

    pub fn note_native_mcp_verification(&self, id: Uuid) -> Result<NativeProfile> {
        self.transaction(|tx| {
            let mut profile = profile_in(tx, id)?;
            if profile.detached || !profile_selected(tx, &profile)? {
                return Err(denied());
            }
            profile.mcp_verified_at = Some(now());
            write_profile(tx, &profile)?;
            Ok(profile)
        })
    }

    pub fn bind_native_receiver_identity(&self, id: Uuid, agent: Uuid) -> Result<()> {
        self.transaction(|tx| {
            let mut profile = profile_in(tx, id)?;
            if !profile_selected(tx, &profile)? {
                return Err(denied());
            }
            if profile
                .receiver_agent_id
                .is_some_and(|existing| existing != agent)
            {
                return Err(MeshError::input(
                    "native profile already has a different receiver",
                ));
            }
            if id != agent && profile.receiver_agent_id.is_none() {
                profile.receiver_agent_id = Some(agent);
                tx.execute(
                    "UPDATE native_profiles SET profile_json=?2 WHERE profile_id=?1",
                    params![id.to_string(), encode(&profile)?],
                )
                .map_err(internal)?;
            }
            Ok(())
        })
    }

    pub fn set_native_scope(
        &self,
        node: Uuid,
        id: Uuid,
        scope: DelegationScope,
        discoverable: bool,
    ) -> Result<NativeProfile> {
        self.transaction(|tx| {
            let mut profile = profile_in(tx, id)?;
            if profile.detached || !profile_selected(tx, &profile)? {
                return Err(denied());
            }
            if profile.installation.is_some()
                && profile.registered_at.is_none()
                && profile.mcp_verified_at.is_none()
                && (scope != DelegationScope::Denied || discoverable)
            {
                return Err(MeshError::new(
                    ErrorCode::AgentUnavailable,
                    "verify the installed native MCP configuration before authorizing this Agent",
                ));
            }
            change_scope(tx, node, &mut profile, scope, discoverable)?;
            write_profile(tx, &profile)?;
            Ok(profile)
        })
    }

    pub fn reactivate_native_profile(&self, id: Uuid, digest: &str) -> Result<NativeProfile> {
        self.transaction(|tx| {
            let mut profile = profile_in(tx, id)?;
            if !profile_selected(tx, &profile)? {
                return Err(denied());
            }
            if profile.detach_pending() {
                return Err(MeshError::new(
                    ErrorCode::TaskConflict,
                    "finish Agent cleanup before reconnecting",
                ));
            }
            if profile.detached {
                profile.detached = false;
                profile.detach_cleanup = None;
                profile.registered_at = None;
                profile.last_connected_at = None;
                profile.mcp_verified_at = None;
                write_profile(tx, &profile)?;
                tx.execute(
                    "UPDATE native_profiles SET credential_sha256=?2 WHERE profile_id=?1",
                    params![id.to_string(), digest],
                )
                .map_err(internal)?;
            }
            Ok(profile)
        })
    }

    /// Reopen only the receiver lane after cleanup. Keep the previous MCP installation
    /// ID so a subsequent install rotates it, and leave the old credential revoked.
    pub fn reattach_receiver_only(&self, id: Uuid) -> Result<NativeProfile> {
        self.transaction(|tx| {
            let mut profile = profile_in(tx, id)?;
            if !profile_selected(tx, &profile)? || !profile.detached {
                return Err(MeshError::new(
                    ErrorCode::TaskConflict,
                    "native Agent changed; reload its settings",
                ));
            }
            if profile.detach_pending() {
                return Err(MeshError::new(
                    ErrorCode::TaskConflict,
                    "finish Agent cleanup before reconnecting",
                ));
            }
            profile.detached = false;
            profile.detach_cleanup = None;
            profile.configuration_key = None;
            profile.registered_at = None;
            profile.last_connected_at = None;
            profile.mcp_verified_at = None;
            profile.scope = DelegationScope::Denied;
            profile.discoverable = false;
            write_profile(tx, &profile)?;
            tx.execute(
                "UPDATE native_profiles SET credential_sha256='' WHERE profile_id=?1",
                [id.to_string()],
            )
            .map_err(internal)?;
            Ok(profile)
        })
    }

    pub fn check_native_detach(&self, id: Uuid) -> Result<NativeProfile> {
        self.read(|c| {
            let profile = profile_in(c, id)?;
            if !profile_selected(c, &profile)? {
                return Err(denied());
            }
            if !profile.detached
                && let Some(agent) = detached_receiver(c, &profile)?
            {
                super::ensure_agent_tasks_idle(c, agent)?;
            }
            Ok(profile)
        })
    }

    pub fn check_receiver_detach(&self, agent: Uuid) -> Result<()> {
        self.read(|c| receiver_idle(c, agent))
    }

    pub fn detach_native_profile(
        &self,
        node: Uuid,
        expected: &NativeProfile,
        standalone: bool,
    ) -> Result<NativeProfile> {
        let id = expected.profile_id;
        self.transaction(|tx| {
            if standalone {
                receiver_idle(tx, id)?;
                tx.execute(
                    "INSERT INTO native_profiles VALUES(?1,'',?2)",
                    params![id.to_string(), encode(expected)?],
                ).map_err(internal)?;
                if single_product(expected.harness) {
                    tx.execute("INSERT INTO native_agent_primary VALUES (?1,?2)",
                        params![expected.harness.as_str(), id.to_string()]).map_err(internal)?;
                }
            }
            let mut profile = profile_in(tx, id)?;
            if !profile_selected(tx, &profile)? {
                return Err(denied());
            }
            if profile.detached {
                return Ok(profile);
            }
            let receiver = detached_receiver(tx, &profile)?;
            if let Some(agent_id) = receiver {
                super::retire_agent_in(tx, agent_id, false)?;
                change_receiver(tx, agent_id, false)?;
                tx.execute(
                    "INSERT INTO session_marks (session_id, hidden, updated_at)
                     SELECT session_id, 1, ?2 FROM sessions WHERE agent_id=?1
                     ON CONFLICT(session_id) DO UPDATE SET hidden=1, updated_at=excluded.updated_at",
                    params![agent_id.to_string(), now()],
                )
                .map_err(internal)?;
            }
            change_scope(tx, node, &mut profile, DelegationScope::Denied, false)?;
            profile.detached = true;
            profile.detached_at = Some(now());
            profile.detach_cleanup = Some(DetachCleanup {
                receiver,
                legacy_mcp: standalone,
                mcp: Default::default(),
                acp: Default::default(),
            });
            write_profile(tx, &profile)?;
            tx.execute(
                "UPDATE native_profiles SET credential_sha256='' WHERE profile_id=?1",
                [id.to_string()],
            )
            .map_err(internal)?;
            audit_in(
                tx,
                Some(node),
                "native.detach",
                &id.to_string(),
                "owner-approved",
                Uuid::new_v4(),
            )?;
            Ok(profile)
        })
    }

    pub fn save_native_detach_cleanup(&self, id: Uuid, cleanup: &DetachCleanup) -> Result<()> {
        self.transaction(|tx| {
            let mut profile = profile_in(tx, id)?;
            if !profile.detach_pending() {
                return Err(MeshError::new(
                    ErrorCode::TaskConflict,
                    "Agent cleanup is no longer pending",
                ));
            }
            profile.detach_cleanup = Some(cleanup.clone());
            write_profile(tx, &profile)
        })
    }

    pub fn native_origin(&self, id: Uuid, cross: bool) -> Result<OriginAuthorization> {
        self.read(|c| origin_in(c, id, cross))
    }

    pub fn set_native_receiver(&self, agent: Uuid, enabled: bool) -> Result<()> {
        self.transaction(|tx| {
            if enabled && !receiver_selected(tx, agent)? {
                return Err(MeshError::new(
                    ErrorCode::TaskConflict,
                    "this product already has another Agent selected for reception",
                ));
            }
            change_receiver(tx, agent, enabled)
        })
    }

    pub fn set_native_receiver_grant(
        &self,
        node: Uuid,
        profile: Uuid,
        agent: Uuid,
        project: &str,
        kind: Option<DelegationKind>,
        enabled: bool,
    ) -> Result<()> {
        self.set_native_receiver_grants(node, profile, agent, &[project.to_owned()], kind, enabled)
    }

    pub fn set_native_receiver_grants(
        &self,
        node: Uuid,
        profile: Uuid,
        agent: Uuid,
        projects: &[String],
        kind: Option<DelegationKind>,
        enabled: bool,
    ) -> Result<()> {
        self.transaction(|tx| {
            if profile.is_nil() && enabled {
                check_device_grant(tx, node, agent)?;
            }
            let operations = [DelegationKind::Task, DelegationKind::Session];
            let local = !enabled && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM agents WHERE agent_id=?1 AND json_extract(card_json,'$.node_id')=?2)",
                params![agent.to_string(), node.to_string()], |row| row.get::<_,bool>(0),
            ).map_err(internal)?;
            for project in projects {
                for operation in operations.into_iter().filter(|operation|kind.is_none_or(|kind|kind==*operation)) {
                    write_receiver_grant(tx,node,profile,agent,project,operation,enabled)?;
                }
                if !enabled && !local {
                    let profile = (!profile.is_nil()).then_some(profile);
                    revoke_receiver_in(tx,agent,Some((node,profile,project)),kind)?;
                }
            }
            Ok(())
        })
    }

    pub fn update_native_device_directories(
        &self,
        node: Uuid,
        agent: Uuid,
        changes: &[DeviceDirectoryChange],
    ) -> Result<()> {
        self.transaction(|tx| {
            check_device_grant(tx, node, agent)?;
            let mut query = tx
                .prepare(
                    "SELECT kind FROM native_receiver_grants WHERE node_id=?1 AND profile_id=?2
                 AND agent_id=?3 AND project_id=?4",
                )
                .map_err(internal)?;
            for change in changes {
                let current = query
                    .query_map(
                        params![
                            node.to_string(),
                            DEVICE_PROFILE,
                            agent.to_string(),
                            change.project
                        ],
                        |row| row.get::<_, String>(0),
                    )
                    .map_err(internal)?
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(internal)?;
                let matches = |operations: &[DelegationKind]| {
                    current.len() == operations.len()
                        && operations
                            .iter()
                            .all(|kind| current.iter().any(|saved| saved == kind.as_str()))
                };
                if matches(&change.operations) {
                    continue;
                }
                if !matches(&change.expected) {
                    return Err(MeshError::new(
                        ErrorCode::TaskConflict,
                        "directory permissions changed; refresh and review them before saving",
                    ));
                }
                for kind in [DelegationKind::Task, DelegationKind::Session] {
                    let was_enabled = change.expected.contains(&kind);
                    let enable = change.operations.contains(&kind);
                    if was_enabled != enable {
                        write_receiver_grant(
                            tx,
                            node,
                            Uuid::nil(),
                            agent,
                            &change.project,
                            kind,
                            enable,
                        )?;
                        if !enable {
                            revoke_receiver_in(
                                tx,
                                agent,
                                Some((node, None, &change.project)),
                                Some(kind),
                            )?;
                        }
                    }
                }
            }
            Ok(())
        })
    }

    pub fn native_receiver_enabled(&self, agent: Uuid) -> Result<bool> {
        self.read(|c| {
            if !receiver_selected(c, agent)? {
                return Ok(false);
            }
            c.query_row(
                "SELECT EXISTS(SELECT 1 FROM native_receivers WHERE agent_id=?1 AND enabled)",
                [agent.to_string()],
                |row| row.get(0),
            )
            .map_err(internal)
        })
    }

    pub fn native_receiver_grants(&self, agent: Uuid) -> Result<Vec<serde_json::Value>> {
        self.read(|c| {
            let mut q = c
                .prepare(
                    "SELECT node_id,profile_id,project_id,kind,project_root
                FROM native_receiver_grants WHERE agent_id=?1
                ORDER BY node_id,profile_id,project_id,kind",
                )
                .map_err(internal)?;
            let rows = q
                .query_map([agent.to_string()], |row| {
                    let profile: String = row.get(1)?;
                    Ok(serde_json::json!({
                        "source_node": row.get::<_, String>(0)?,
                        "source_profile": (profile != DEVICE_PROFILE).then_some(profile),
                        "project": row.get::<_, String>(2)?,
                        "operation": row.get::<_, String>(3)?,
                        "path": row.get::<_, String>(4)?,
                    }))
                })
                .map_err(internal)?;
            rows.collect::<rusqlite::Result<_>>().map_err(internal)
        })
    }

    pub fn native_receiver_configured(&self, agent: Uuid) -> Result<bool> {
        self.read(|c| {
            c.query_row(
                "SELECT EXISTS(SELECT 1 FROM native_receivers WHERE agent_id=?1)",
                [agent.to_string()],
                |row| row.get(0),
            )
            .map_err(internal)
        })
    }

    pub fn native_waiting_on_origin(
        &self,
        sender: Uuid,
        executor: Uuid,
        kind: DelegationKind,
        request: Uuid,
    ) -> Result<bool> {
        self.read(|c| {
            c.query_row(
                "SELECT EXISTS(SELECT 1 FROM native_delegations WHERE
            sender=?1 AND executor=?2 AND kind=?3 AND request_id=?4 AND nonce IS NOT NULL
            AND execution_id IS NOT NULL AND NOT revoked AND NOT started)",
                params![
                    sender.to_string(),
                    executor.to_string(),
                    kind.as_str(),
                    request.to_string()
                ],
                |row| row.get(0),
            )
            .map_err(internal)
        })
    }

    pub fn native_delivery_state(
        &self,
        sender: Uuid,
        kind: DelegationKind,
        request: Uuid,
    ) -> Result<Option<&'static str>> {
        self.read(|c| {
            let data: Option<(String, bool, bool)> = c
                .query_row(
                    "SELECT executor,revoked,delivered
                FROM native_delegations WHERE sender=?1 AND kind=?2 AND request_id=?3",
                    params![sender.to_string(), kind.as_str(), request.to_string()],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(internal)?;
            Ok(data.and_then(|(executor, revoked, delivered)| {
                revoked.then_some(if delivered || executor == sender.to_string() {
                    "delivered"
                } else {
                    "pending_delivery"
                })
            }))
        })
    }

    pub fn native_receiver_allowed(
        &self,
        node: Uuid,
        profile: Uuid,
        agent: Uuid,
        project: &str,
        kind: Option<DelegationKind>,
    ) -> Result<bool> {
        self.read(|c| receiver_allowed_in(c, node, profile, agent, project, kind))
    }

    pub fn native_request_owner(
        &self,
        sender: Uuid,
        kind: DelegationKind,
        request: Uuid,
    ) -> Result<Option<Uuid>> {
        self.read(|c| {
            let id: Option<String> = c
                .query_row(
                    "SELECT profile_id FROM native_delegations
                WHERE sender=?1 AND kind=?2 AND request_id=?3",
                    params![sender.to_string(), kind.as_str(), request.to_string()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(internal)?;
            id.map(|value| Uuid::parse_str(&value).map_err(internal))
                .transpose()
        })
    }

    pub fn owns_native_outbound_task(
        &self,
        sender: Uuid,
        task: Uuid,
        profile: Uuid,
    ) -> Result<bool> {
        self.read(|c| {
            c.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM outbound_tasks t
                    JOIN native_delegations d ON d.request_id=t.request_id AND d.executor=t.peer_id
                    WHERE t.task_id=?1 AND d.sender=?2 AND d.kind='task' AND d.profile_id=?3
                )",
                [task.to_string(), sender.to_string(), profile.to_string()],
                |r| r.get(0),
            )
            .map_err(internal)
        })
    }

    pub fn native_session_owner(&self, id: Uuid) -> Result<Option<Uuid>> {
        self.read(|c| {
            let value: Option<String> = c
                .query_row(
                    "SELECT profile_id FROM native_session_owners WHERE session_id=?1",
                    [id.to_string()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(internal)?;
            value
                .map(|id| Uuid::parse_str(&id).map_err(internal))
                .transpose()
        })
    }

    pub fn native_execution_origin(
        &self,
        kind: DelegationKind,
        id: Uuid,
    ) -> Result<Option<(Uuid, bool)>> {
        self.read(|c| {
            let row: Option<(String,bool)> = c.query_row(
                "SELECT profile_id,revoked FROM native_delegations WHERE kind=?1 AND execution_id=?2",
                params![kind.as_str(),id.to_string()], |r| Ok((r.get(0)?,r.get(1)?))).optional().map_err(internal)?;
            row.map(|(value,revoked)| Ok((Uuid::parse_str(&value).map_err(internal)?,revoked))).transpose()
        })
    }

    pub fn reap_native_tasks(&self) -> Result<()> {
        self.transaction(|tx| {
            let rows:Vec<String>={
                let mut q=tx.prepare("SELECT t.record_json FROM tasks t JOIN native_delegations d ON d.execution_id=t.task_id
                    WHERE d.kind='task' AND d.revoked AND t.status IN ('PENDING_APPROVAL','QUEUED','RUNNING','WAITING_INPUT')").map_err(internal)?;
                q.query_map([],|r| r.get(0)).map_err(internal)?.collect::<rusqlite::Result<_>>().map_err(internal)?
            };
            for row in rows {
                let task:TaskRecord=decode(&row)?;
                let next=match task.status {
                    TaskStatus::PendingApproval | TaskStatus::Queued=>TaskStatus::Expired,
                    _=>TaskStatus::Cancelling,
                };
                transition_in(tx,task,next,Some(denied()))?;
            }
            Ok(())
        })
    }

    pub fn revoked_native_pending_sessions(&self) -> Result<Vec<Uuid>> {
        self.read(|c| {
            let mut q = c
                .prepare(
                    "SELECT s.session_id FROM sessions s JOIN native_delegations d
                ON d.execution_id=json_extract(s.record_json,'$.active_turn_id')
                WHERE d.kind='session' AND d.revoked AND s.status='pending_approval'",
                )
                .map_err(internal)?;
            q.query_map([], |r| r.get::<_, String>(0))
                .map_err(internal)?
                .map(|row| Uuid::parse_str(&row.map_err(internal)?).map_err(internal))
                .collect()
        })
    }

    pub fn revoked_running_native_sessions(&self) -> Result<Vec<(Uuid, Uuid)>> {
        self.read(|c| {
            let mut q=c.prepare("SELECT s.session_id,d.execution_id FROM sessions s
                JOIN native_delegations d ON d.execution_id=json_extract(s.record_json,'$.active_turn_id')
                WHERE d.kind='session' AND d.revoked AND (d.parent_turn_id IS NOT NULL OR EXISTS (
                    SELECT 1 FROM session_write_fences f JOIN write_grant_losses lost
                      ON lost.scope='peer:'||d.sender AND lost.epoch>f.epoch
                    WHERE f.session_id=s.session_id
                ))
                  AND s.status IN ('running','waiting_permission')
                  AND json_extract(s.record_json,'$.stop_requested') IS NULL").map_err(internal)?;
            q.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).map_err(internal)?
                .map(|row| {
                    let (session,turn)=row.map_err(internal)?;
                    Ok((Uuid::parse_str(&session).map_err(internal)?,Uuid::parse_str(&turn).map_err(internal)?))
                }).collect()
        })
    }

    pub fn native_consume_session_start(&self, turn: Uuid) -> Result<bool> {
        self.transaction(|tx| start_in(tx, DelegationKind::Session, turn, StartAction::Reserve))
    }

    pub fn native_launch_ready(&self, kind: DelegationKind, id: Uuid) -> Result<bool> {
        self.transaction(|tx| start_in(tx, kind, id, StartAction::Ready))
    }

    pub fn native_begin_execution(&self, kind: DelegationKind, id: Uuid) -> Result<bool> {
        self.transaction(|tx| start_in(tx, kind, id, StartAction::Launch))
    }

    pub fn native_execution_begun(&self, kind: DelegationKind, id: Uuid) -> Result<bool> {
        self.read(|c| {
            c.query_row(
                "SELECT started AND NOT revoked FROM native_delegations
            WHERE kind=?1 AND execution_id=?2",
                params![kind.as_str(), id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(internal)
            .map(|state| state.unwrap_or(true))
        })
    }

    pub fn native_retry_allowed(
        &self,
        sender: Uuid,
        executor: Uuid,
        proof: OriginAuthorization,
    ) -> Result<()> {
        if self.native_origin(proof.profile_id, sender != executor)? != proof {
            return Err(denied());
        }
        Ok(())
    }

    pub fn has_native_outbound(&self, sender: Uuid, executor: Uuid) -> Result<bool> {
        self.read(|c| {
            c.query_row(
                "SELECT EXISTS(SELECT 1 FROM native_delegations
            WHERE sender=?1 AND executor=?2 AND NOT revoked)",
                params![sender.to_string(), executor.to_string()],
                |r| r.get(0),
            )
            .map_err(internal)
        })
    }

    pub fn pending_native_revocations(
        &self,
        sender: Uuid,
        executor: Uuid,
    ) -> Result<Vec<RequestBinding>> {
        self.read(|c| {
            let mut query = c.prepare("SELECT kind,request_id,profile_id,generation FROM native_delegations
                WHERE sender=?1 AND executor=?2 AND revoked AND NOT delivered ORDER BY request_id LIMIT 128").map_err(internal)?;
            query.query_map(params![sender.to_string(),executor.to_string()], parse_binding).map_err(internal)?
                .map(|row| binding(row.map_err(internal)?)).collect()
        })
    }

    pub fn acknowledge_native_revocations(
        &self,
        sender: Uuid,
        executor: Uuid,
        rows: &[RequestBinding],
    ) -> Result<()> {
        self.transaction(|tx| {
            for row in rows {
                tx.execute(
                    "UPDATE native_delegations SET delivered=1 WHERE sender=?1 AND executor=?2
                    AND kind=?3 AND request_id=?4 AND profile_id=?5 AND generation=?6 AND revoked",
                    params![
                        sender.to_string(),
                        executor.to_string(),
                        row.kind.as_str(),
                        row.request_id.to_string(),
                        row.origin.profile_id.to_string(),
                        row.origin.generation
                    ],
                )
                .map_err(internal)?;
            }
            Ok(())
        })
    }

    pub fn apply_native_revocations(
        &self,
        sender: Uuid,
        executor: Uuid,
        rows: &[RequestBinding],
    ) -> Result<()> {
        self.transaction(|tx| {
            for row in rows {
                tx.execute("INSERT INTO native_delegations(sender,kind,request_id,executor,profile_id,generation,revoked)
                    VALUES(?1,?2,?3,?4,?5,?6,1)
                    ON CONFLICT(sender,kind,request_id) DO UPDATE SET revoked=1,permitted=0,nonce=NULL
                    WHERE executor=excluded.executor AND profile_id=excluded.profile_id AND generation=excluded.generation",
                    params![sender.to_string(),row.kind.as_str(),row.request_id.to_string(),executor.to_string(),
                        row.origin.profile_id.to_string(),row.origin.generation]).map_err(internal)?;
            }
            Ok(())
        })
    }

    pub fn native_start_checks(&self, sender: Uuid, executor: Uuid) -> Result<Vec<StartCheck>> {
        self.read(|c| {
            let mut query = c.prepare("SELECT kind,request_id,profile_id,generation,nonce,root_request_id FROM native_delegations
                WHERE sender=?1 AND executor=?2 AND deadline_ms>?3 AND NOT revoked AND NOT started AND NOT permitted
                ORDER BY request_id LIMIT 128").map_err(internal)?;
            query.query_map(params![sender.to_string(),executor.to_string(),millis()], |r| Ok((parse_binding(r)?,r.get::<_,String>(4)?,r.get::<_,Option<String>>(5)?)))
                .map_err(internal)?.map(|row| {
                    let (data,nonce,root) = row.map_err(internal)?;
                    Ok(StartCheck {binding: binding(data)?,nonce:Uuid::parse_str(&nonce).map_err(internal)?,
                        root_request_id:root.map(|id|Uuid::parse_str(&id).map_err(internal)).transpose()?})
                }).collect()
        })
    }

    pub fn verify_native_start(
        &self,
        sender: Uuid,
        executor: Uuid,
        check: &StartCheck,
    ) -> Result<bool> {
        self.read(|c| {
            let proof = check.binding.origin;
            if !origin_in(c, proof.profile_id, sender != executor)
                .is_ok_and(|current| current == proof)
            {
                return Ok(false);
            }
            if check.root_request_id.is_some() && check.binding.kind != DelegationKind::Session {
                return Ok(false);
            }
            let request_id = check.root_request_id.unwrap_or(check.binding.request_id);
            c.query_row(
                "SELECT EXISTS(SELECT 1 FROM native_delegations WHERE sender=?1 AND executor=?2
                AND kind=?3 AND request_id=?4 AND profile_id=?5 AND generation=?6 AND NOT revoked)",
                params![
                    sender.to_string(),
                    executor.to_string(),
                    check.binding.kind.as_str(),
                    request_id.to_string(),
                    proof.profile_id.to_string(),
                    proof.generation
                ],
                |r| r.get(0),
            )
            .map_err(internal)
        })
    }

    pub fn apply_native_start_checks(
        &self,
        sender: Uuid,
        executor: Uuid,
        checks: &[StartCheck],
    ) -> Result<()> {
        self.transaction(|tx| {
            for check in checks {
                let row = check.binding;
                tx.execute(
                    "UPDATE native_delegations SET permitted=1 WHERE sender=?1 AND executor=?2
                    AND kind=?3 AND request_id=?4 AND profile_id=?5 AND generation=?6 AND nonce=?7
                    AND deadline_ms>?8 AND root_request_id IS ?9 AND NOT revoked AND NOT started",
                    params![
                        sender.to_string(),
                        executor.to_string(),
                        row.kind.as_str(),
                        row.request_id.to_string(),
                        row.origin.profile_id.to_string(),
                        row.origin.generation,
                        check.nonce.to_string(),
                        millis(),
                        check.root_request_id.map(|id| id.to_string())
                    ],
                )
                .map_err(internal)?;
            }
            Ok(())
        })
    }

    pub fn set_native_discovery(&self, peer: Uuid, enabled: bool) -> Result<()> {
        self.transaction(|tx| {
            tx.execute("INSERT INTO native_discovery(peer_id,enabled) VALUES(?1,?2)
                ON CONFLICT(peer_id) DO UPDATE SET enabled=excluded.enabled,cards_json=NULL,expires_at=NULL",
                params![peer.to_string(),enabled]).map_err(internal)?;
            Ok(())
        })
    }

    pub fn native_discovery_enabled(&self, peer: Uuid) -> Result<bool> {
        self.read(|c| {
            c.query_row(
                "SELECT enabled FROM native_discovery WHERE peer_id=?1",
                [peer.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(internal)
            .map(|mode| mode.unwrap_or(false))
        })
    }

    pub fn save_native_cards(&self, peer: Uuid, cards: Option<&[PresenceCard]>) -> Result<()> {
        self.transaction(|tx| {
            tx.execute("UPDATE native_discovery SET cards_json=?2,expires_at=?3 WHERE peer_id=?1 AND enabled",
                params![peer.to_string(),cards.map(|cards| encode(&cards)).transpose()?,now()+15]).map_err(internal)?;
            Ok(())
        })
    }

    pub fn native_cards(&self, peer: Uuid) -> Result<Vec<PresenceCard>> {
        self.read_native_cards(peer, 0)
    }

    pub fn native_card_observations(&self, peer: Uuid) -> Result<Vec<PresenceCard>> {
        self.read_native_cards(peer, 5 * 60)
    }

    fn read_native_cards(&self, peer: Uuid, grace: i64) -> Result<Vec<PresenceCard>> {
        self.read(|c| {
            let observed = now();
            let row: Option<(String,i64)> = c.query_row("SELECT cards_json,expires_at FROM native_discovery WHERE peer_id=?1 AND enabled AND expires_at>?2 AND cards_json IS NOT NULL",
                params![peer.to_string(),observed-grace], |row| Ok((row.get(0)?,row.get(1)?))).optional().map_err(internal)?;
            let Some((body,expiry)) = row else {return Ok(Vec::new());};
            let mut cards: Vec<PresenceCard> = decode(&body)?;
            for card in &mut cards {
                card.stale = expiry <= observed;
                card.last_observed_at = Some(expiry-15);
                if card.stale {card.accepts_delegation = false;}
            }
            Ok(cards)
        })
    }
}
