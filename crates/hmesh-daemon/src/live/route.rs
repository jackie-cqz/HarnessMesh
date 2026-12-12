//! Routing for a single explicit destination. A failed send can only be
//! followed by a status lookup using its original, caller-chosen request ID.
use super::*;

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Op {
    Find {
        #[serde(default)]
        mode: Mode,
    },
    Send {
        #[serde(default)]
        mode: Mode,
        request_id: Uuid,
        session_ref: Uuid,
        selection: String,
        message: String,
    },
    Get {
        request_id: Uuid,
    },
    Cancel {
        request_id: Uuid,
    },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Route {
    pub(super) profile: Option<Uuid>,
    pub(super) node_id: Uuid,
    pub(super) op: Op,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Packet {
    origin: OriginAuthorization,
    op: Op,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Outbox {
    #[serde(default)]
    mode: Mode,
    pub request_id: Uuid,
    pub node_id: Uuid,
    pub origin: OriginAuthorization,
    pub session_ref: Uuid,
    digest: String,
    pub revision: u64,
    pub status: Status,
    pub updated_at: i64,
    pub stopped: bool,
    #[serde(default)]
    pub subscription: Option<returns::Subscription>,
}
impl Outbox {
    pub(super) fn metadata(&self, db: &Ledger, local: Uuid) -> Result<Value> {
        let active = db.active(local, self.request_id)?;
        let delivery = if !active {
            "blocked"
        } else if let Some(sub) = &self.subscription {
            sub.status()
        } else if self.status.done() {
            "available"
        } else if self.revision == 0 {
            "checking"
        } else {
            "pending"
        };
        Ok(
            json!({"request_id":self.request_id,"session_ref":self.session_ref,"target":self.node_id,
            "source":local,"mode":self.mode,"status":if !self.status.done() && now()-self.updated_at>LEASE{Checking}else{self.status},"updated_at":self.updated_at,
            "delivery":delivery}),
        )
    }
    pub(super) fn save(&self, db: &Ledger) -> Result<()> {
        db.save_origin(self.request_id, self.origin.profile_id, self.node_id, self)
    }
}
fn fingerprint(session: Uuid, message: &str) -> String {
    hash(format!("{session}|{message}").as_bytes())
}

pub(super) async fn route(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Json(req): Json<Route>,
) -> ApiResult<Value> {
    let caller = native_delegation::owner_or_caller(&s, &headers, &c)?;
    if caller.is_some() && req.profile.is_some() {
        return Err(denied().into());
    }
    let profile = caller.or(req.profile).ok_or_else(denied)?;
    dispatch(&s, profile, req, None).await
}
pub(super) async fn dispatch(
    s: &AppState,
    profile: Uuid,
    mut req: Route,
    subscription: Option<returns::Subscription>,
) -> ApiResult<Value> {
    let local = s.instance.card.node_id;
    let node = req.node_id;
    let cross = node != local;
    let origin = s.store.native_origin(profile, cross)?;
    if cross && !s.store.native_discovery_enabled(node)? {
        return Err(denied().into());
    }
    if cross && matches!(req.op, Op::Find { .. } | Op::Send { .. }) {
        capabilities::require(
            &s.peer_client(&s.store.peer(node)?)?,
            node,
            &[capabilities::LIVE_SESSIONS],
        )
        .await?;
    }
    let id = match req.op {
        Op::Find { .. } => None,
        Op::Send {
            mode,
            request_id,
            session_ref,
            ref message,
            ..
        } => {
            if request_id.is_nil() || session_ref.is_nil() {
                return Err(MeshError::input("expected non-nil request and session IDs").into());
            }
            validate(message)?;
            let digest = fingerprint(session_ref, message);
            let resend = s.store.live(|db| {
                if let Some(item) = db.find::<Outbox>(Origins, request_id)? {
                    if item.mode != mode
                        || item.node_id != node
                        || item.origin != origin
                        || item.digest != digest
                        || !db.active(local, request_id)?
                    {
                        return Err(conflict());
                    }
                    return Ok(true);
                }
                if db.active(local, request_id)? {
                    return Err(conflict());
                }
                db.bind(local, node, origin, request_id, true)?;
                Outbox {
                    mode,
                    request_id,
                    node_id: node,
                    origin,
                    session_ref,
                    digest,
                    revision: 0,
                    status: Checking,
                    updated_at: now(),
                    stopped: false,
                    subscription,
                }
                .save(db)?;
                Ok(false)
            })?;
            if resend {
                req.op = Op::Get { request_id };
            }
            Some(request_id)
        }
        Op::Get { request_id } | Op::Cancel { request_id } => {
            s.store.live(|db| {
                let mut item = db
                    .find::<Outbox>(Origins, request_id)?
                    .ok_or_else(unknown)?;
                if item.node_id != node || item.origin != origin || !db.active(local, request_id)? {
                    return Err(denied());
                }
                if matches!(req.op, Op::Cancel { .. }) {
                    item.stopped = true;
                    if let Some(sub) = &mut item.subscription {
                        sub.block()
                    }
                    item.save(db)?;
                }
                Ok(())
            })?;
            Some(request_id)
        }
    };
    let packet = Packet { origin, op: req.op };
    let mut result: Value = if cross {
        s.peer_client(&s.store.peer(node)?)?
            .post("/hmesh/v1/live-sessions/forward", &packet)
            .await?
    } else {
        receive(
            s,
            Actor {
                node_id: local,
                owner: true,
            },
            packet,
        )?
    };
    if s.store.native_origin(profile, cross)? != origin {
        return Err(denied().into());
    }
    if let Some(id) = id {
        s.store.live(|db| {
            let mut item = db.find::<Outbox>(Origins, id)?.ok_or_else(unknown)?;
            if !db.active(local, id)?
                || result["session_ref"] != json!(item.session_ref)
                || result["target"] != json!(node)
                || result["source"] != json!(local)
                || result["request_id"] != json!(id)
            {
                return Err(denied());
            }
            let revision = result["revision"].as_u64().ok_or_else(conflict)?;
            let status: Status =
                serde_json::from_value(result["status"].clone()).map_err(|_| conflict())?;
            if revision < item.revision || (item.status.done() && item.status != status) {
                return Err(conflict());
            }
            if let Some(sub) = &mut item.subscription {
                if result["delivery"] == "blocked" {
                    sub.block()
                } else {
                    result["delivery"] = json!(sub.status())
                }
            }
            item.status = status;
            item.revision = revision;
            item.updated_at = now();
            item.save(db)
        })?;
    }
    Ok(Json(result))
}

pub(super) async fn forward(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    h: HeaderMap,
    Json(p): Json<Packet>,
) -> ApiResult<Value> {
    let actor = s.actor(&h, &c)?;
    if actor.owner || !s.store.native_discovery_enabled(actor.node_id)? {
        return Err(denied().into());
    }
    Ok(Json(receive(&s, actor, p)?))
}
fn validate(message: &str) -> Result<()> {
    if message.len() > 65536 || message.trim().is_empty() {
        return Err(MeshError::input("live message must be 1 to 65536 bytes"));
    }
    Ok(())
}
fn claims(a: Uuid, origin: OriginAuthorization, h: &Host, grant: Uuid, until: i64) -> String {
    format!(
        "live-v1|{a}|{}|{}|{}|{}|{grant}|{until}",
        origin.profile_id, origin.generation, h.session_ref, h.writer
    )
}
fn receive(s: &AppState, a: Actor, p: Packet) -> Result<Value> {
    let local = s.instance.card.node_id;
    let source = a.node_id;
    let origin = p.origin;
    let policy = s.task_decision(a);
    let key = &s.agent_network.seal;
    s.store.live(|db| match p.op {
        Op::Find { mode } => {
            if policy == Decision::Denied {
                return Err(denied());
            }
            let mut cards = vec![];
            let mut blocked=vec![];
            for host in db.list::<Host>(Hosts, None)? {
                let Some((grant, allow)) =
                    db.grant(host.session_ref, source, origin.profile_id, a.owner)?
                else {
                    continue;
                };
                if host.mode!=mode{continue}
                if !host.online() || !host.verified() || !host.current(db)? {
                    blocked.push(json!({"session_ref":host.session_ref,"reason":if !host.supported(){"unsupported_entry"}else if !host.online(){"offline"}else{"binding_changed"}}));
                    continue;
                }
                let mut card = host.card();
                let until = now() + 60;
                let sign = hmac::sign(key, claims(source, origin, &host, grant, until).as_bytes());
                card["selection"] = json!(format!("{until}.{}", hex::encode(sign)));
                card["node_id"] = json!(local);
                card["allow_result"] = json!(allow);
                card["approval_required"] = json!(policy == Decision::ApprovalRequired);
                cards.push(card)
            }
            Ok(json!({"protocol":"live-v1","sessions":cards,"blocked":blocked}))
        }
        Op::Send {
            mode,
            request_id,
            session_ref,
            message,
            selection,
        } => {
            if request_id.is_nil() || session_ref.is_nil() {
                return Err(denied());
            }
            validate(&message)?;
            if policy == Decision::Denied || selection.len() > 100 {
                return Err(denied());
            }
            let host = db.find::<Host>(Hosts, session_ref)?.ok_or_else(denied)?;
            if host.mode!=mode || !host.online() || !host.verified() || !host.current(db)? {
                return Err(denied());
            }
            if mode != Mode::Live
                && (message.len() > 16000
                    || message.trim_start().starts_with(['/', '!', '@'])
                    || message
                        .chars()
                        .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n')))
            {
                return Err(MeshError::input("invalid background message"));
            }
            let (grant, _) = db
                .grant(session_ref, source, origin.profile_id, a.owner)?
                .ok_or_else(denied)?;
            let (until, sig) = selection.split_once('.').ok_or_else(denied)?;
            let until = until.parse::<i64>().map_err(|_| denied())?;
            if !(now()..=now() + 60).contains(&until) {
                return Err(denied());
            }
            hmac::verify(
                key,
                claims(source, origin, &host, grant, until).as_bytes(),
                &hex::decode(sig).map_err(|_| denied())?,
            )
            .map_err(|_| denied())?;
            let digest = fingerprint(session_ref, &message);
            if let Some(o) = db.find::<Order>(Orders, request_id)? {
                if o.source != source
                    || o.origin != origin
                    || o.digest != digest
                    || o.valid(db, local)?.is_none()
                {
                    return Err(conflict());
                }
                return Ok(o.receipt(Some(&host), local));
            }
            if !a.owner && db.active(source, request_id)? {
                return Err(conflict());
            }
            if db.pending::<Order>(session_ref)?.len()>=64{
                return Err(MeshError::new(ErrorCode::AgentUnavailable,"native session queue is full"))
            }
            db.bind(source, local, origin, request_id, false)?;
            let mut o = Order {
                request_id,
                session_ref,
                source,
                origin,
                grant,
                digest,
                message,
                status: if policy == Decision::ApprovalRequired {
                    PendingApproval
                } else {
                    Queued
                },
                verification:false,
                approved: false,
                approval_deadline:now()+s.instance.config.security.pending_approval_ttl_seconds as i64,
                turn_id: None,
                preview: None,
                updated_at: now(),
                revision: 0,
                revoked: false,
                stop_sent: false,
            };
            o.save(db)?;
            Ok(o.receipt(Some(&host), local))
        }
        Op::Get { request_id } | Op::Cancel { request_id } => {
            let mut o = db.find::<Order>(Orders, request_id)?.ok_or_else(unknown)?;
            if o.source != source || o.origin != origin {
                return Err(denied());
            }
            let host = db.find::<Host>(Hosts, o.session_ref)?;
            o.refresh(db, host.as_ref(), local)?;
            if matches!(p.op, Op::Cancel { .. }) && !o.status.done() {
                o.stop(db, false)?
            }
            Ok(o.receipt(host.as_ref(), local))
        }
    })
}

#[derive(Serialize, Deserialize)]
pub(super) struct Check {
    request_id: Uuid,
    origin: OriginAuthorization,
    session_ref: Uuid,
    digest: String,
}
fn allowed(s: &AppState, executor: Uuid, check: Check) -> Result<bool> {
    let local = s.instance.card.node_id;
    if executor != local && !s.store.native_discovery_enabled(executor)? {
        return Ok(false);
    }
    if s.store
        .native_origin(check.origin.profile_id, executor != local)
        .ok()
        != Some(check.origin)
    {
        return Ok(false);
    }
    s.store.live(|db| {
        let item = db
            .find::<Outbox>(Origins, check.request_id)?
            .ok_or_else(unknown)?;
        Ok(!item.stopped
            && !item.status.done()
            && item.node_id == executor
            && item.origin == check.origin
            && item.digest == check.digest
            && item.session_ref == check.session_ref
            && db.active(local, check.request_id)?)
    })
}
pub(super) async fn permit(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    h: HeaderMap,
    Json(check): Json<Check>,
) -> ApiResult<bool> {
    let actor = s.actor(&h, &c)?;
    if actor.owner {
        return Err(denied().into());
    }
    Ok(Json(allowed(&s, actor.node_id, check)?))
}
pub(super) async fn can_start(s: &AppState, o: &Order) -> Result<bool> {
    let local = s.instance.card.node_id;
    let check = Check {
        request_id: o.request_id,
        origin: o.origin,
        session_ref: o.session_ref,
        digest: o.digest.clone(),
    };
    if o.verification {
        return Ok(o.source == local && o.approval_deadline >= now());
    }
    if o.source == local {
        return allowed(s, local, check);
    }
    if !s.store.native_discovery_enabled(o.source)? {
        return Ok(false);
    }
    s.peer_client(&s.store.peer(o.source)?)?
        .post("/hmesh/v1/live-sessions/permit", &check)
        .await
}
