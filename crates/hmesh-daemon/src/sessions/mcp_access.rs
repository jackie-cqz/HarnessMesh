//! A process credential shared by native and injected MCP servers. It can
//! only use the session routes that explicitly check its scope.
use super::*;
use hmesh_core::progress::MANAGED_MCP_SCHEME;
use ring::{hmac, rand::SystemRandom};

pub(super) struct ProcessGrant {
    key: hmac::Key,
    pub(super) origin: Uuid,
    pub(super) turn: Option<Uuid>,
}

pub(super) fn origin(record: &SessionRecord) -> Uuid {
    record
        .shared_turn_from
        .unwrap_or(record.origin.root_node_id)
}

impl ProcessGrant {
    pub(super) fn new(record: &SessionRecord, turn: Option<Uuid>) -> hmesh_core::Result<Self> {
        let key = hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new()).map_err(|_| {
            MeshError::new(ErrorCode::Internal, "cannot issue a managed MCP credential")
        })?;
        Ok(Self {
            key,
            origin: origin(record),
            turn,
        })
    }

    pub(super) fn credential(&self, id: Uuid) -> String {
        let tag = hmac::sign(&self.key, id.as_bytes());
        format!("{MANAGED_MCP_SCHEME}{id}:{}", hex::encode(tag.as_ref()))
    }
}

pub(crate) struct Scope {
    parent: Uuid,
    process: Arc<Live>,
}

pub(crate) fn denied() -> ApiError {
    err(
        ErrorCode::PermissionDenied,
        "operation is outside the managed MCP scope",
    )
}

fn invalid_credential() -> ApiError {
    err(
        ErrorCode::Unauthenticated,
        "managed MCP credential is unavailable or expired",
    )
}

pub(crate) fn access(
    s: &AppState,
    headers: &HeaderMap,
    c: &ConnectionIdentity,
) -> std::result::Result<Option<Scope>, ApiError> {
    let bearer = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    let Some(value) = bearer.and_then(|v| v.strip_prefix(MANAGED_MCP_SCHEME)) else {
        s.owner(headers, c)?;
        return Ok(None);
    };
    if !c.address.ip().is_loopback()
        || c.fingerprint.as_deref() != Some(&s.instance.card.fingerprint)
    {
        return Err(invalid_credential());
    }
    let (id, tag) = value.split_once(':').ok_or_else(invalid_credential)?;
    let parent = Uuid::parse_str(id).map_err(|_| invalid_credential())?;
    let mut bytes = [0; 32];
    hex::decode_to_slice(tag, &mut bytes).map_err(|_| invalid_credential())?;
    let process = s.sessions.live(parent).ok_or_else(invalid_credential)?;
    hmac::verify(&process.mcp.key, parent.as_bytes(), &bytes).map_err(|_| invalid_credential())?;
    let scope = Scope { parent, process };
    scope.current(s)?;
    Ok(Some(scope))
}

impl Scope {
    pub(crate) fn parent(&self) -> Uuid {
        self.parent
    }

    pub(crate) fn native_parent(
        &self,
        s: &AppState,
    ) -> std::result::Result<Option<(Uuid, hmesh_store::native_delegation::ManagedTurn)>, ApiError>
    {
        let Some(turn) = self.process.mcp.turn else {
            return Ok(None);
        };
        self.current(s)?;
        let origin = s.store.native_managed_turn(turn)?.ok_or_else(denied)?;
        Ok(Some((turn, origin)))
    }

    pub(super) fn origin(&self) -> Uuid {
        self.process.mcp.origin
    }

    pub(crate) fn current(&self, s: &AppState) -> std::result::Result<SessionRecord, ApiError> {
        if !self.process.conn.alive()
            || !s
                .sessions
                .live(self.parent)
                .is_some_and(|live| Arc::ptr_eq(&live, &self.process))
        {
            return Err(invalid_credential());
        }
        let record = s
            .store
            .session(self.parent)
            .map_err(|_| invalid_credential())?;
        if !record.status.is_open()
            || record.stop_requested.is_some()
            || origin(&record) != self.process.mcp.origin
            || self
                .process
                .mcp
                .turn
                .is_some_and(|turn| record.active_turn_id != Some(turn))
        {
            return Err(invalid_credential());
        }
        if self.origin() != s.card().node_id
            && s.task_decision(Actor {
                node_id: self.process.mcp.origin,
                owner: false,
            }) == Decision::Denied
        {
            return Err(denied());
        }
        if let Some(turn) = self.process.mcp.turn
            && !s.store.native_execution_begun(
                hmesh_core::native_delegation::DelegationKind::Session,
                turn,
            )?
        {
            return Err(invalid_credential());
        }
        check_turn_access(s, &record)?;
        Ok(record)
    }

    pub(super) fn local_only(&self, s: &AppState) -> bool {
        self.process.mcp.turn.is_some() || self.process.mcp.origin != s.instance.card.node_id
    }

    pub(super) fn child_peer(
        &self,
        s: &AppState,
        id: Uuid,
    ) -> std::result::Result<Option<Uuid>, ApiError> {
        self.current(s)?;
        let (child, peer) = match s.store.session(id) {
            Ok(child) => (child, None),
            Err(error) if error.code == ErrorCode::TaskUnknown && !self.local_only(s) => {
                let (peer, record) = s.store.remote_session(id)?.ok_or_else(denied)?;
                if peer != record.node_id {
                    return Err(denied());
                }
                (record, Some(peer))
            }
            Err(_) => return Err(denied()),
        };
        if child.origin.chain.last().map(|link| link.session_id) != Some(self.parent)
            || origin(&child) != self.process.mcp.origin
        {
            return Err(denied());
        }
        let child_turn = s.store.native_child_turn(id)?;
        let child_parent = child_turn
            .map(|turn| s.store.native_managed_turn(turn))
            .transpose()?
            .flatten()
            .and_then(|scope| scope.parent);
        if self.process.mcp.turn != child_parent || (child_turn.is_some() && child_parent.is_none())
        {
            return Err(denied());
        }
        if self.local_only(s) {
            check_turn_access(s, &child)?;
        }
        Ok(peer)
    }
}

pub(super) async fn context(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
) -> ApiResult<Value> {
    let scope = access(&s, &headers, &c)?.ok_or_else(denied)?;
    let record = scope.current(&s)?;
    Ok(Json(json!({
        "node_id":record.node_id, "agent_id":record.agent_id, "local_only":scope.local_only(&s)
    })))
}
