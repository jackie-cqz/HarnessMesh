//! Explicitly shared original windows. The daemon never opens a replacement
//! conversation if a host goes away. A claim is a durable, single-use intent.
use super::*;
use hmesh_core::native_delegation::OriginAuthorization;
use hmesh_store::live::{Ledger, Records::*};
use ring::{digest, hmac};
mod bridge;
mod returns;
mod route;
use bridge::bridge;
use route::{forward, permit, route};

pub(super) async fn observe_event(
    s: &AppState,
    profile: Uuid,
    node_id: Uuid,
    request_id: Uuid,
) -> Result<(String, bool)> {
    let req = route::Route {
        profile: None,
        node_id,
        op: route::Op::Get { request_id },
    };
    let result = route::dispatch(s, profile, req, None)
        .await
        .map_err(|e| e.0)?
        .0;
    let status: Status =
        serde_json::from_value(result["status"].clone()).map_err(|_| conflict())?;
    Ok((
        result["status"].as_str().unwrap_or("checking").to_owned(),
        status.done(),
    ))
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/local/native-sessions/monitor", get(monitor))
        .route("/local/native-sessions/manage", post(manage))
        .route("/local/native-sessions/bridge", post(bridge))
        .route("/local/native-sessions/route", post(route))
        .route("/hmesh/v1/live-sessions/forward", post(forward))
        .route("/hmesh/v1/live-sessions/permit", post(permit))
}
fn denied() -> MeshError {
    MeshError::new(
        ErrorCode::PermissionDenied,
        "live session authorization unavailable or expired",
    )
}
fn conflict() -> MeshError {
    MeshError::new(
        ErrorCode::TaskConflict,
        "live session, writer or request changed; inspect the original receipt",
    )
}
fn unknown() -> MeshError {
    MeshError::new(ErrorCode::TaskUnknown, "no matching live request")
}
fn hash(data: &[u8]) -> String {
    hex::encode(digest::digest(&digest::SHA256, data))
}
const LEASE: i64 = 16;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
enum Mode {
    #[default]
    Live,
    Create,
    Resume,
    Default,
}
#[derive(Serialize, Deserialize)]
struct Host {
    #[serde(default)]
    mode: Mode,
    session_ref: Uuid,
    profile: Uuid,
    installation: Option<Uuid>,
    project_id: String,
    path: String,
    agent: String,
    title: String,
    version: String,
    capabilities: Vec<String>,
    identity_hash: String,
    binding: Option<String>,
    #[serde(default)]
    invalidated: bool,
    verified_at: Option<i64>,
    executable: Option<BinaryProof>,
    writer: Uuid,
    busy: bool,
    seen: i64,
}
#[derive(Serialize, Deserialize)]
struct BinaryProof {
    path: std::path::PathBuf,
    modified_ns: u64,
    version: String,
}
impl BinaryProof {
    fn unchanged(&self) -> bool {
        self.path
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
            .is_some_and(|d| self.modified_ns as u128 == d.as_nanos())
    }
}
impl Host {
    fn verified(&self) -> bool {
        self.mode != Mode::Live
            || (self
                .verified_at
                .is_some_and(|t| (0..3600).contains(&(now() - t)))
                && self.executable.as_ref().is_some_and(BinaryProof::unchanged))
    }
    fn save(&self, db: &Ledger) -> Result<()> {
        db.host(
            self.session_ref,
            &self.identity_hash,
            self.profile,
            &self.project_id,
            self,
        )
    }
    fn current(&self, db: &Ledger) -> Result<bool> {
        if self.invalidated || (self.mode == Mode::Live && db.plugin(self.profile)? != self.binding)
        {
            return Ok(false);
        }
        Ok(db.host_current(
            self.profile,
            self.installation,
            &self.project_id,
            &self.path,
        )? && (self.mode != Mode::Default
            || db.is_default(self.profile, &self.project_id, &self.path)?))
    }
    fn online(&self) -> bool {
        !self.invalidated && (0..LEASE).contains(&(now() - self.seen)) && self.supported()
    }
    fn supported(&self) -> bool {
        if self.mode != Mode::Live {
            return self.agent == "pi"
                && self.version == "1.4.0"
                && self.capabilities.iter().any(|cap| cap == "report")
                && self.capabilities.iter().any(|cap| {
                    cap == if self.mode == Mode::Resume {
                        "resume"
                    } else {
                        "create"
                    }
                });
        }
        matches!(
            (self.agent.as_str(), self.version.as_str()),
            ("pi", "1.4.0") | ("dsh", "0.2.2-rc.5")
        ) && ["wake", "queue", "report"]
            .iter()
            .all(|need| self.capabilities.iter().any(|cap| cap == need))
    }
    fn card(&self) -> Value {
        json!({"session_ref":self.session_ref,"project_id":self.project_id,"agent":self.agent,"title":self.title,
        "version":self.version,"capabilities":self.capabilities,"online":self.online(),"busy":self.busy,"mode":self.mode})
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Status {
    PendingApproval,
    Queued,
    Claimed,
    Running,
    Checking,
    Stopping,
    Completed,
    Failed,
    Cancelled,
    Revoked,
}
use Status::*;
impl Status {
    fn active(self) -> bool {
        matches!(self, Claimed | Running | Checking | Stopping)
    }
    fn done(self) -> bool {
        matches!(self, Completed | Failed | Cancelled | Revoked)
    }
}
#[derive(Serialize, Deserialize)]
struct Order {
    request_id: Uuid,
    session_ref: Uuid,
    source: Uuid,
    origin: OriginAuthorization,
    grant: Uuid,
    digest: String,
    message: String,
    status: Status,
    approved: bool,
    #[serde(default)]
    verification: bool,
    approval_deadline: i64,
    turn_id: Option<String>,
    preview: Option<String>,
    updated_at: i64,
    revision: u64,
    revoked: bool,
    stop_sent: bool,
}
impl Order {
    fn save(&mut self, db: &Ledger) -> Result<()> {
        self.updated_at = now();
        self.revision += 1;
        if self.status.done() {
            self.message.clear()
        }
        db.save_order(self.request_id, self.session_ref, self)
    }
    fn valid(&self, db: &Ledger, local: Uuid) -> Result<Option<bool>> {
        if self.verification {
            return Ok((!self.revoked && self.source == local).then_some(false));
        }
        if self.revoked || !db.active(self.source, self.request_id)? {
            return Ok(None);
        }
        Ok(db
            .grant(
                self.session_ref,
                self.source,
                self.origin.profile_id,
                self.source == local,
            )?
            .filter(|(id, _)| *id == self.grant)
            .map(|(_, allow)| allow))
    }
    fn stop(&mut self, db: &Ledger, revoke: bool) -> Result<()> {
        if revoke {
            self.revoked = true;
            self.preview = None;
        }
        if !self.status.done() {
            self.status = if self.status.active() {
                Stopping
            } else if revoke {
                Revoked
            } else {
                Cancelled
            };
        }
        self.save(db)
    }
    // The writer lock survives lost connections. An expired heartbeat is not
    // proof that a native inference stopped, or that it never started.
    fn refresh(&mut self, db: &Ledger, host: Option<&Host>, local: Uuid) -> Result<()> {
        if self.status == PendingApproval && now() >= self.approval_deadline {
            self.stop(db, false)?;
        }
        if !self.revoked && (self.valid(db, local)?.is_none() || host.is_none()) {
            self.stop(db, true)?;
        }
        if matches!(self.status, Claimed | Running) && !host.is_some_and(Host::online) {
            self.status = Checking;
            self.save(db)?;
        }
        Ok(())
    }
    fn receipt(&self, host: Option<&Host>, local: Uuid) -> Value {
        let mut v = json!({"request_id":self.request_id,"session_ref":self.session_ref,"source":self.source,
            "target":local,"mode":host.map(|h|h.mode).unwrap_or_default(),"status":self.status,"revision":self.revision,"updated_at":self.updated_at,
            "delivery":if self.revoked{"blocked"}else if self.status.done(){"available"}else if self.status==Checking{"checking"}else{"pending"}});
        if !self.revoked {
            if let Some(h) = host {
                v["title"] = json!(h.title);
                v["project_id"] = json!(h.project_id);
                v["agent"] = json!(h.agent);
            }
            if let Some(text) = &self.preview {
                v["preview"] = json!(text)
            }
            if let Some(turn) = &self.turn_id {
                v["turn_ref"] = json!(hash(turn.as_bytes()))
            }
        }
        v
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Admin {
    Activate {
        profile: Uuid,
        binding: String,
    },
    Verify {
        session_ref: Uuid,
        executable: BinaryProof,
    },
    List,
    Default {
        profile: Uuid,
        project: String,
    },
    Share {
        session_ref: Uuid,
        source: Uuid,
        profile: Uuid,
        allow_result: bool,
    },
    Unshare {
        session_ref: Uuid,
        source: Uuid,
        profile: Uuid,
    },
    Release {
        session_ref: Uuid,
    },
    Inspect {
        request_id: Uuid,
    },
    Reject {
        request_id: Uuid,
    },
    Approve {
        request_id: Uuid,
    },
    Stop {
        request_id: Uuid,
    },
    Reconcile {
        request_id: Uuid,
    },
}
async fn manage(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    h: HeaderMap,
    Json(op): Json<Admin>,
) -> ApiResult<Value> {
    s.owner(&h, &c)?;
    let local = s.instance.card.node_id;
    let result = s.store.live(|db| {
        match op {
            Admin::Activate{profile,binding}=>{
                if binding.len()!=64 || !binding.bytes().all(|b|b.is_ascii_hexdigit()){return Err(denied())}
                db.activate(profile,&binding)?;
            }
            Admin::Verify{session_ref,executable}=>{
                let mut host=db.find::<Host>(Hosts,session_ref)?.ok_or_else(unknown)?;
                if host.mode!=Mode::Live || host.busy || !host.online() || !host.current(db)? || host.version!=executable.version ||
                    !executable.unchanged() || !db.pending::<Order>(session_ref)?.is_empty(){return Err(conflict())}
                host.verified_at=None;
                host.executable=Some(executable);
                host.save(db)?;
                let request_id=Uuid::new_v4();
                let message=format!("Local HarnessMesh verification {request_id}. Reply only HMESH_OK. Do not use tools.");
                let mut order=Order{request_id,session_ref,source:local,origin:OriginAuthorization{profile_id:host.profile,generation:0},
                   grant:Uuid::nil(),digest:hash(message.as_bytes()),message,status:Queued,verification:true,approved:true,
                   approval_deadline:now()+120,turn_id:None,preview:None,updated_at:now(),revision:0,revoked:false,stop_sent:false};
                order.save(db)?;
                return Ok(order.receipt(Some(&host),local))
            }
            Admin::Default { profile, project } => db.set_default(profile, &project)?,
            Admin::List => {
                let mut cards = vec![];
                for host in db.list::<Host>(Hosts, None)? {
                    let mut card = host.card();
                    card["profile"] = json!(host.profile);
                    card["current"] = json!(host.current(db)?);
                    card["verified"]=json!(host.verified() && host.current(db)?);
                    card["verified_at"]=json!(host.verified_at);
                    card["default"] =
                        json!(db.is_default(host.profile, &host.project_id, &host.path)?);
                    cards.push(card);
                }
                return Ok(json!({"sessions":cards}));
            }
            Admin::Share {
                session_ref,
                source,
                profile,
                ..
            }
            | Admin::Unshare {
                session_ref,
                source,
                profile,
            } => {
                let host = db.find::<Host>(Hosts, session_ref)?.ok_or_else(unknown)?;
                let allow = if let Admin::Share { allow_result, .. } = op {
                    if !host.online() || !host.verified()
                        || !host.current(db)?
                        || (source == local && profile == host.profile)
                    {
                        return Err(denied());
                    }
                    Some(allow_result)
                } else {
                    None
                };
                db.share(session_ref, source, profile, allow)?;
                if allow.is_some()
                    && db
                        .grant(session_ref, source, profile, source == local)?
                        .is_none()
                {
                    return Err(denied());
                }
                for mut o in db.list::<Order>(Orders, Some(session_ref))? {
                    o.refresh(db, Some(&host), local)?;
                }
            }
            Admin::Release { session_ref } => {
                if db.find::<Host>(Hosts, session_ref)?.is_none() {
                    return Err(unknown());
                }
                for mut o in db.list::<Order>(Orders, Some(session_ref))? {
                    if o.status.active() {
                        return Err(conflict());
                    }
                    o.stop(db, true)?;
                }
                db.remove_host(session_ref)?;
            }
            Admin::Approve { request_id }
            | Admin::Inspect { request_id }
            | Admin::Reject { request_id }
            | Admin::Stop { request_id }
            | Admin::Reconcile { request_id } => {
                let mut o = db.find::<Order>(Orders, request_id)?.ok_or_else(unknown)?;
                let host = db.find::<Host>(Hosts, o.session_ref)?.ok_or_else(unknown)?;
                o.refresh(db, Some(&host), local)?;
                match op {
                    Admin::Approve { .. }
                        if o.status == PendingApproval && host.online() && host.current(db)? =>
                    {
                        o.approved = true;
                        o.status = Queued;
                        o.save(db)?;
                    }
                    Admin::Inspect { .. } if o.status == PendingApproval && !o.revoked => {
                        // Owner-only review. Never include incoming prompts in monitor snapshots.
                        let mut detail = o.receipt(Some(&host), local);
                        detail["message"] = json!(o.message);
                        detail["source_profile"] = json!(o.origin.profile_id);
                        detail["expires_at"] = json!(o.approval_deadline);
                        return Ok(detail);
                    }
                    Admin::Reject { .. } if o.status == PendingApproval => o.stop(db, false)?,
                    Admin::Stop { .. } => o.stop(db, false)?,
                    Admin::Reconcile { .. } if o.status.active() => {
                        bridge::reconcile(db, &s, &host, &mut o)?
                    }
                    _ => return Err(conflict()),
                }
                return Ok(o.receipt(Some(&host), local));
            }
        }
        Ok(json!({"ok":true}))
    })?;
    Ok(Json(result))
}

async fn monitor(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    h: HeaderMap,
) -> ApiResult<Value> {
    s.owner(&h, &c)?;
    let local = s.instance.card.node_id;
    let mut rows = s.store.live(|db| {
        let mut rows = vec![];
        for mut o in db.list::<Order>(Orders, None)? {
            if o.verification {
                continue;
            }
            let host = db.find::<Host>(Hosts, o.session_ref)?;
            if o.status == PendingApproval && now() >= o.approval_deadline {
                o.status = Cancelled;
            }
            if o.valid(db, local)?.is_none() || host.is_none() {
                o.revoked = true;
                if !o.status.done() {
                    o.status = if o.status.active() { Stopping } else { Revoked }
                }
            } else if matches!(o.status, Claimed | Running)
                && !host.as_ref().is_some_and(Host::online)
            {
                o.status = Checking
            }
            rows.push(o.receipt(host.as_ref(), local));
        }
        for item in db.list::<route::Outbox>(Origins, None)? {
            if item.node_id != local {
                rows.push(item.metadata(db, local)?)
            }
        }
        Ok(rows)
    })?;
    let projects = s.store.projects()?;
    for row in &mut rows {
        if let Some(project) = projects
            .iter()
            .find(|p| !p.hidden && row["project_id"] == p.project_id)
        {
            row["project_name"] = json!(project.name);
        }
    }
    Ok(Json(json!({"requests":rows})))
}
