//! One durable request per prompt for the native MCP entry point.
use super::*;
use crate::{capabilities, native_delegation};
use hmesh_core::native_delegation::{DelegationKind, FEATURE, OriginAuthorization};
use hmesh_store::OutboundRequestKind;

const PEER_ROUTE: &str = "/hmesh/v1/session-requests";

pub(super) struct Admission<'a> {
    sender: Uuid,
    request: Uuid,
    digest: &'a str,
    epoch: i64,
    origin_authorization: Option<OriginAuthorization>,
    expected_default_project: Option<&'a str>,
    parent_turn: Option<Uuid>,
}

impl<'a> Admission<'a> {
    pub(super) fn child(
        scope: hmesh_store::native_delegation::ManagedTurn,
        parent: Uuid,
        request: Uuid,
        digest: &'a str,
        epoch: i64,
    ) -> Self {
        Self {
            sender: scope.sender,
            request,
            digest,
            epoch,
            origin_authorization: Some(scope.origin),
            expected_default_project: None,
            parent_turn: Some(parent),
        }
    }

    pub(super) fn persist(
        &self,
        s: &AppState,
        record: &mut SessionRecord,
        create: bool,
        events: &[(&str, Value)],
    ) -> Result<()> {
        record.active_turn_id = Some(Uuid::new_v4());
        record.updated_at = now();
        s.store.admit_session_turn_with_grant(
            record,
            create,
            hmesh_store::TurnRequestAdmission {
                sender: self.sender,
                request: self.request,
                digest: self.digest,
                epoch: Some(self.epoch),
                origin_authorization: self.origin_authorization,
                expected_default_project: self.expected_default_project,
                parent_turn: self.parent_turn,
            },
            events,
        )?;
        session_changed(s, record);
        Ok(())
    }
}

fn unknown() -> MeshError {
    MeshError::new(ErrorCode::TaskUnknown, "unknown session request")
}

fn project_use_denied() -> MeshError {
    MeshError::new(
        ErrorCode::PermissionDenied,
        "session request access has been withdrawn",
    )
}

fn view(s: &AppState, actor: Actor, receipt: SessionTurnReceipt) -> Result<SessionTurnReceipt> {
    let record = s.store.session(receipt.session_id)?;
    let policy = s.current_policy();
    let access = sharing::access(s, &policy, actor, &record);
    if !access.any() {
        return Err(project_use_denied());
    }
    Ok(
        if sharing::read_current_result(&policy, actor, &record, access) {
            receipt
        } else {
            receipt.metadata()
        },
    )
}

fn admit(s: &AppState, actor: Actor, body: &SessionTurnRequest) -> Result<SessionTurnReceipt> {
    body.validate()?;
    let epoch = s.write_grant_epoch()?;
    if body.node_id != s.instance.card.node_id {
        return Err(MeshError::input(
            "session request names a different executor",
        ));
    }
    let decision = s.task_decision(actor);
    if decision == Decision::Denied {
        return Err(project_use_denied());
    }
    capabilities::check_ledger(s, body.expected_ledger)?;
    let mut input = body.clone();
    input.expected_ledger = None;
    let payload = serde_json::to_vec(&input).map_err(|error| crate::internal(error).0)?;
    let digest = hmesh_security::sha256_hex(&payload);
    let lookup = || -> Result<Option<SessionTurnReceipt>> {
        let Some((saved, record)) = s
            .store
            .session_turn_receipt(actor.node_id, body.request_id)?
        else {
            return Ok(None);
        };
        if saved != digest {
            return Err(MeshError::new(
                ErrorCode::TaskConflict,
                "request_id is already bound to different session input",
            ));
        }
        Ok(Some(view(s, actor, record)?))
    };
    if let Some(receipt) = lookup()? {
        return Ok(receipt);
    }
    let tracked = Admission {
        sender: actor.node_id,
        request: body.request_id,
        digest: &digest,
        epoch,
        origin_authorization: body.origin_authorization,
        parent_turn: None,
        expected_default_project: match &body.target {
            SessionTurnTarget::OpenDefault {
                expected_project_id,
                ..
            } => Some(expected_project_id.as_str()),
            _ => None,
        },
    };
    let open = |agent_id, place: projects::Place| {
        if let Some(proof) = body.origin_authorization {
            let default;
            let project = match place.project_id.as_deref() {
                Some(id) => id,
                None => {
                    default = s.store.agent(agent_id)?.1.agent.project_id;
                    &default
                }
            };
            native_delegation::require_receiver(
                s,
                actor.node_id,
                proof,
                DelegationKind::Session,
                agent_id,
                project,
            )?;
        } else {
            native_delegation::require_legacy_allowed(s, actor, agent_id)?;
        }
        open_here(
            s,
            Uuid::new_v4(),
            agent_id,
            SessionOrigin {
                node_id: actor.node_id,
                root_node_id: actor.node_id,
                kind: OriginKind::Human,
                label: None,
                chain: vec![],
            },
            if body.origin_authorization.is_some() {
                Approver::Local
            } else {
                Approver::Origin
            },
            decision == Decision::ApprovalRequired,
            Some(body.message.clone()),
            BTreeMap::new(),
            place,
            Some(&tracked),
        )
    };
    let submitted = match &body.target {
        SessionTurnTarget::Open {
            agent_id,
            project_id,
        } => open(
            *agent_id,
            projects::authorized_place(s, actor, *agent_id, project_id.as_deref())?,
        ),
        SessionTurnTarget::OpenDefault {
            agent_id,
            expected_project_id,
        } => open(
            *agent_id,
            projects::authorized_default_place(s, actor, *agent_id, expected_project_id)?,
        ),
        SessionTurnTarget::Append { session_id } => {
            let record = s.store.session(*session_id).map_err(|err| {
                if err.code == ErrorCode::TaskUnknown {
                    project_use_denied()
                } else {
                    err
                }
            })?;
            let native_owner = s.store.native_session_owner(record.session_id)?;
            if native_owner.is_some_and(|profile| {
                record.origin.node_id != actor.node_id
                    || body
                        .origin_authorization
                        .is_none_or(|proof| proof.profile_id != profile)
            }) {
                return Err(project_use_denied());
            }
            if let Some(proof) = body.origin_authorization {
                native_delegation::require_receiver(
                    s,
                    actor.node_id,
                    proof,
                    DelegationKind::Session,
                    record.agent_id,
                    &record.project_id,
                )?;
                if actor.owner && native_owner.is_none() {
                    return Err(project_use_denied());
                }
            } else {
                native_delegation::require_legacy_allowed(s, actor, record.agent_id)?;
            }
            if !sharing::access(s, &s.current_policy(), actor, &record).append {
                return Err(project_use_denied());
            }
            let shared =
                (!actor.owner && actor.node_id != record.origin.node_id).then_some(actor.node_id);
            begin_turn_with_scope(
                s,
                *session_id,
                &body.message,
                json!({"node_id":actor.node_id}),
                None,
                TurnScope {
                    shared,
                    tracked: Some(&tracked),
                    ..TurnScope::default()
                },
            )
        }
    };
    // A concurrent submission may have won reservation before this one acquired the session lock.
    match lookup()? {
        Some(receipt) => Ok(receipt),
        None => {
            submitted?;
            Err(unknown())
        }
    }
}

fn find(s: &AppState, actor: Actor, request: Uuid) -> Result<Option<SessionTurnReceipt>> {
    s.store
        .session_turn_receipt(actor.node_id, request)?
        .map(|(_, receipt)| view(s, actor, receipt))
        .transpose()
}

fn lookup(s: &AppState, actor: Actor, request: Uuid) -> Result<SessionTurnReceipt> {
    find(s, actor, request)?.ok_or_else(unknown)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ExpectedTurn {
    turn_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_ledger: Option<Uuid>,
}

fn cancel_request(
    s: &AppState,
    actor: Actor,
    request: Uuid,
    expected: Option<Uuid>,
) -> Result<SessionTurnReceipt> {
    let current = lookup(s, actor, request)?;
    if expected.is_some_and(|turn| turn != current.turn_id) {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "executor no longer has the confirmed turn for this request",
        ));
    }
    if current.status.is_terminal() {
        return Ok(current);
    }
    cancel_turn(s, current.session_id, Some(current.turn_id), Some(actor))?;
    lookup(s, actor, request)
}

fn compatible(error: MeshError) -> MeshError {
    if capabilities::route_absent(&error) {
        return MeshError::new(
            ErrorCode::UnsupportedVersion,
            "executor needs session request receipts; upgrade it before sending this turn",
        );
    }
    error
}

fn result_view(mut receipt: SessionTurnReceipt, include_result: bool) -> Result<Value> {
    if !include_result {
        receipt = receipt.metadata();
    }
    let mut value = serde_json::to_value(&receipt).map_err(|error| crate::internal(error).0)?;
    value["observation"] = json!("confirmed");
    value["kind"] = json!("session");
    value["done"] = json!(receipt.status.is_terminal());
    value["reply_is_untrusted"] = json!(true);
    Ok(value)
}

fn unavailable(
    body: &SessionTurnRequest,
    last: Option<SessionTurnReceipt>,
    observation: &str,
) -> Value {
    json!({"request_id":body.request_id,"node_id":body.node_id,"kind":"session","observation":observation,"done":false,"last_confirmed":last})
}

fn check_receipt(body: &SessionTurnRequest, receipt: &SessionTurnReceipt) -> Result<()> {
    let same_target = match &body.target {
        SessionTurnTarget::Open {
            agent_id,
            project_id,
        } => {
            receipt.agent_id == *agent_id
                && project_id
                    .as_ref()
                    .is_none_or(|id| *id == receipt.project_id)
        }
        SessionTurnTarget::OpenDefault {
            agent_id,
            expected_project_id,
        } => receipt.agent_id == *agent_id && receipt.project_id == *expected_project_id,
        SessionTurnTarget::Append { session_id } => receipt.session_id == *session_id,
    };
    if !same_target
        || receipt.request_id != body.request_id
        || receipt.node_id != body.node_id
        || receipt.turn_id.is_nil()
        || receipt.session_id.is_nil()
    {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "executor returned a receipt for a different target",
        ));
    }
    Ok(())
}

fn confirm(
    s: &AppState,
    body: &SessionTurnRequest,
    receipt: SessionTurnReceipt,
    include_result: bool,
) -> Result<Value> {
    check_receipt(body, &receipt)?;
    if let Some(previous) = s.store.observe_session_turn(&receipt)? {
        let mut value = unavailable(body, Some(previous), "result_unconfirmed");
        value["executor_observation"] = json!(receipt.metadata());
        return Ok(value);
    }
    let mut view = result_view(receipt, include_result)?;
    view["last_observed_at"] = json!(now());
    Ok(view)
}

enum RemoteOperation {
    Submit,
    Read,
    Cancel(Option<Uuid>),
}

fn local_ledger_matches(s: &AppState, body: &SessionTurnRequest) -> Result<bool> {
    s.store.outbound_ledger_matches(
        OutboundRequestKind::Session,
        body.request_id,
        body.node_id,
        Some(s.execution_ledger),
    )
}

async fn remote_operation(
    s: &AppState,
    body: &SessionTurnRequest,
    operation: RemoteOperation,
) -> Result<(Result<SessionTurnReceipt>, bool)> {
    let node = body.node_id;
    let id = body.request_id;
    let client = peer_client(s, node).map_err(|error| error.0)?;
    let required: &[&str] = match operation {
        RemoteOperation::Submit if matches!(body.target, SessionTurnTarget::OpenDefault { .. }) => {
            &[
                capabilities::SESSION_REQUESTS,
                capabilities::SESSION_DEFAULT_PROJECT,
            ]
        }
        RemoteOperation::Submit => &[capabilities::SESSION_REQUESTS],
        RemoteOperation::Cancel(_) => &[
            capabilities::SESSION_REQUESTS,
            capabilities::SESSION_REQUEST_CANCEL,
        ],
        RemoteOperation::Read => &[],
    };
    let mut required = required.to_vec();
    if matches!(operation, RemoteOperation::Submit)
        && let Some(proof) = body.origin_authorization
    {
        s.store
            .native_retry_allowed(s.card().node_id, node, proof)?;
        required.push(FEATURE);
    }
    let advertised = if required.is_empty() {
        None
    } else {
        capabilities::probe_ledger(&client, node, &required).await?
    };
    if matches!(operation, RemoteOperation::Submit)
        && s.store
            .reserve_first_dispatch(OutboundRequestKind::Session, id, node, advertised)?
    {
        return Ok((post_remote_turn(&client, body, advertised).await, false));
    }

    let path = format!("{PEER_ROUTE}/{id}");
    let observed = capabilities::read_receipt::<SessionTurnReceipt>(&client, &path)
        .await
        .map_err(compatible)?;
    let ledger = observed.execution_ledger;
    match observed.observation {
        capabilities::Receipt::Found(receipt) => {
            if let RemoteOperation::Cancel(turn_id) = operation {
                check_receipt(body, &receipt)?;
                let result = client
                    .post(
                        &format!("{path}/cancel"),
                        &ExpectedTurn {
                            turn_id: turn_id.or(Some(receipt.turn_id)),
                            expected_ledger: ledger.or(advertised),
                        },
                    )
                    .await
                    .map_err(compatible);
                return Ok((result, false));
            }
            Ok((Ok(receipt), false))
        }
        capabilities::Receipt::Missing => {
            let matches = ledger.is_some()
                && s.store.outbound_ledger_matches(
                    OutboundRequestKind::Session,
                    id,
                    node,
                    ledger,
                )?;
            if matches && matches!(operation, RemoteOperation::Submit) {
                return Ok((post_remote_turn(&client, body, ledger).await, false));
            }
            Ok((Err(unknown()), matches))
        }
    }
}

async fn post_remote_turn(
    client: &Client,
    body: &SessionTurnRequest,
    ledger: Option<Uuid>,
) -> Result<SessionTurnReceipt> {
    let mut wire = body.clone();
    wire.expected_ledger = ledger;
    client.post(PEER_ROUTE, &wire).await.map_err(compatible)
}

async fn owner_submit(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Json(mut body): Json<SessionTurnRequest>,
) -> ApiResult<Value> {
    if body.origin_authorization.is_some() {
        return Err(
            MeshError::input("only the origin daemon supplies profile authorization").into(),
        );
    }
    body.origin_authorization = native_delegation::source(&s, &headers, &c, body.node_id)?;
    body.validate()?;
    if body.expected_ledger.is_some() {
        return Err(MeshError::input(
            "only the origin daemon selects the expected execution ledger",
        )
        .into());
    }
    s.store
        .remember_session_request_from(Some(s.card().node_id), &body)?;
    let last = s
        .store
        .outbound_session_request(body.request_id)?
        .and_then(|(_, last)| last);
    let observed = if body.node_id == s.instance.card.node_id {
        let actor = Actor {
            node_id: s.card().node_id,
            owner: true,
        };
        let matches = s.store.pin_outbound_ledger(
            OutboundRequestKind::Session,
            body.request_id,
            body.node_id,
            Some(s.execution_ledger),
        )?;
        let result = if last.is_some() || !matches {
            lookup(&s, actor, body.request_id)
        } else {
            admit(&s, actor, &body)
        };
        Ok((result, matches))
    } else {
        let operation = if last.is_some() {
            RemoteOperation::Read
        } else {
            RemoteOperation::Submit
        };
        remote_operation(&s, &body, operation).await
    };
    Ok(Json(observe(&s, &body, last, observed, true)?))
}

#[derive(Deserialize)]
struct ObservationQuery {
    #[serde(default)]
    include_result: bool,
}

async fn owner_get(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<ObservationQuery>,
) -> ApiResult<Value> {
    native_delegation::require_request(&s, &headers, &c, DelegationKind::Session, id)?;
    read_origin(&s, id, query.include_result).await
}
pub(crate) async fn read_origin(s: &AppState, id: Uuid, include_result: bool) -> ApiResult<Value> {
    let (body, last) = s.store.outbound_session_request(id)?.ok_or_else(unknown)?;
    let observed = if body.node_id == s.instance.card.node_id {
        Ok((
            lookup(
                s,
                Actor {
                    node_id: s.card().node_id,
                    owner: true,
                },
                id,
            ),
            local_ledger_matches(s, &body)?,
        ))
    } else {
        remote_operation(s, &body, RemoteOperation::Read).await
    };
    let mut receipt = observe(s, &body, last, observed, include_result)?;
    if body.origin_authorization.is_some() {
        receipt["revocation_delivery"] = json!(s.store.native_delivery_state(
            s.card().node_id,
            DelegationKind::Session,
            id
        )?);
    }
    if receipt["observation"] == "confirmed" && receipt["status"] == "running" {
        let wait = if body.node_id == s.instance.card.node_id {
            workspace_wait(
                s,
                Actor {
                    node_id: s.card().node_id,
                    owner: true,
                },
                id,
            )?
        } else if let Ok(client) = peer_client(s, body.node_id) {
            if body.origin_authorization.is_some()
                && native_delegation::remote_waiting_origin(&client, DelegationKind::Session, id)
                    .await
            {
                receipt["execution_wait"] = json!("waiting_origin_confirmation");
            }
            client
                .get::<Option<hmesh_store::WorkspaceWait>>(&format!("{PEER_ROUTE}/{id}/workspace"))
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        if let Some(wait) = wait {
            receipt["workspace_wait"] = json!(wait);
        }
    }
    Ok(Json(receipt))
}

fn workspace_wait(
    s: &AppState,
    actor: Actor,
    request: Uuid,
) -> Result<Option<hmesh_store::WorkspaceWait>> {
    let receipt = lookup(s, actor, request)?;
    if receipt.status != SessionTurnStatus::Running {
        return Ok(None);
    }
    s.store
        .session_workspace_wait(receipt.session_id, Some(receipt.turn_id))
}

async fn peer_workspace(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<Option<hmesh_store::WorkspaceWait>> {
    Ok(Json(workspace_wait(&s, s.actor(&headers, &c)?, id)?))
}

fn observe(
    s: &AppState,
    body: &SessionTurnRequest,
    last: Option<SessionTurnReceipt>,
    observed: Result<(Result<SessionTurnReceipt>, bool)>,
    include_result: bool,
) -> Result<Value> {
    let (result, ledger_matches) = observed.unwrap_or_else(|error| (Err(error), false));
    match result {
        Ok(receipt) => confirm(s, body, receipt, include_result),
        Err(error) if error.code == ErrorCode::PeerUnreachable => {
            Ok(unavailable(body, last, "executor_unreachable"))
        }
        Err(error)
            if error.code == ErrorCode::TaskUnknown || crate::peer_needs_restore_review(&error) =>
        {
            let observation =
                if last.is_some() || !ledger_matches || crate::peer_needs_restore_review(&error) {
                    "result_unconfirmed"
                } else {
                    "not_received"
                };
            Ok(unavailable(body, last, observation))
        }
        Err(error) => Err(error),
    }
}

async fn peer_submit(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Json(body): Json<SessionTurnRequest>,
) -> ApiResult<SessionTurnReceipt> {
    Ok(Json(admit(&s, s.actor(&headers, &c)?, &body)?))
}

async fn peer_get(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<SessionTurnReceipt> {
    Ok(Json(lookup(&s, s.actor(&headers, &c)?, id)?))
}

async fn peer_observation(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<capabilities::LedgerReceipt<SessionTurnReceipt>> {
    let observation = find(&s, s.actor(&headers, &c)?, id)?
        .map_or(capabilities::Receipt::Missing, capabilities::Receipt::Found);
    Ok(Json(capabilities::LedgerReceipt {
        execution_ledger: Some(s.execution_ledger),
        observation,
    }))
}

async fn owner_cancel(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<Value> {
    native_delegation::require_request(&s, &headers, &c, DelegationKind::Session, id)?;
    let (body, last) = s.store.outbound_session_request(id)?.ok_or_else(unknown)?;
    let turn_id = last.as_ref().map(|receipt| receipt.turn_id);
    let observed = if body.node_id == s.instance.card.node_id {
        Ok((
            cancel_request(
                &s,
                Actor {
                    node_id: s.card().node_id,
                    owner: true,
                },
                id,
                turn_id,
            ),
            local_ledger_matches(&s, &body)?,
        ))
    } else {
        remote_operation(&s, &body, RemoteOperation::Cancel(turn_id)).await
    };
    Ok(Json(observe(&s, &body, last, observed, false)?))
}

async fn peer_cancel(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(expected): Json<ExpectedTurn>,
) -> ApiResult<SessionTurnReceipt> {
    let actor = s.actor(&headers, &c)?;
    capabilities::check_ledger(&s, expected.expected_ledger)?;
    Ok(Json(cancel_request(&s, actor, id, expected.turn_id)?))
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/local/session-requests", post(owner_submit))
        .route("/local/session-requests/{id}", get(owner_get))
        .route("/local/session-requests/{id}/cancel", post(owner_cancel))
        .route(PEER_ROUTE, post(peer_submit))
        .route("/hmesh/v1/session-requests/{id}", get(peer_get))
        .route(
            "/hmesh/v1/session-requests/{id}/observation",
            get(peer_observation),
        )
        .route(
            "/hmesh/v1/session-requests/{id}/workspace",
            get(peer_workspace),
        )
        .route("/hmesh/v1/session-requests/{id}/cancel", post(peer_cancel))
}
