//! Direct, audience-scoped discovery over already paired transports.
use super::*;
use futures_util::{StreamExt, stream};
use hmesh_core::agent_network::{
    Candidate, CandidateActionOwner, CandidateCheck, CandidateNode, CandidateNodeStatus,
    CandidateOperation, CandidateQuery, CandidateReply, CandidateSelection, CandidateState,
    DIRECTORY_TTL_SECONDS, FEATURE, Publication, SELECTION_TTL_SECONDS,
};
use hmesh_core::native_delegation::OriginAuthorization;
use ring::{hmac, rand};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const LOCAL_PATH: &str = "/local/agent-network/candidates";
const PEER_PATH: &str = "/hmesh/v1/agent-network/candidates";
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);
const OBSERVATION_TTL: Duration = Duration::from_secs(DIRECTORY_TTL_SECONDS as u64);
const MAX_CANDIDATES: usize = 128;

pub(super) struct DirectoryState {
    epoch: Uuid,
    revision: AtomicU64,
    lookups: AtomicU64,
    pub(super) seal: hmac::Key,
    known: Mutex<HashMap<Uuid, PeerObservation>>,
    inspections: Arc<tokio::sync::Semaphore>,
    pub(super) changed: tokio::sync::Notify,
}

#[derive(Default)]
struct PeerObservation {
    published: Option<Observation>,
    withdraw_through: u64,
}

struct Observation {
    publication: Publication,
    lookup: u64,
    retired_epochs: HashSet<Uuid>,
    seen: Instant,
    at: i64,
}

impl DirectoryState {
    pub(super) fn new() -> Result<Self> {
        use rand::SecureRandom;
        let mut secret = [0_u8; 32];
        rand::SystemRandom::new().fill(&mut secret).map_err(|_| {
            MeshError::new(
                ErrorCode::Internal,
                "could not initialize candidate sealing",
            )
        })?;
        Ok(Self {
            epoch: Uuid::new_v4(),
            revision: AtomicU64::new(1),
            lookups: AtomicU64::new(1),
            seal: hmac::Key::new(hmac::HMAC_SHA256, &secret),
            known: Mutex::new(HashMap::new()),
            inspections: Arc::new(tokio::sync::Semaphore::new(8)),
            changed: tokio::sync::Notify::new(),
        })
    }

    pub(super) fn withdraw(&self, node: Uuid) {
        // A withdrawal in native control wins over an earlier in-flight
        // candidate answer. It cannot refresh any task capability facts.
        let through = self.lookups.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut known) = self.known.lock() {
            let observation = known.entry(node).or_default();
            observation.withdraw_through = observation.withdraw_through.max(through);
        }
    }

    fn publication(&self) -> Publication {
        Publication {
            epoch: self.epoch,
            revision: self.revision.fetch_add(1, Ordering::Relaxed),
        }
    }

    fn accept(&self, node: Uuid, publication: Publication, lookup: u64) -> bool {
        if publication.epoch.is_nil() || publication.revision == 0 {
            return false;
        }
        let Ok(mut known) = self.known.lock() else {
            return false;
        };
        let known = known.entry(node).or_default();
        if lookup <= known.withdraw_through {
            return false;
        }
        let Some(current) = known.published.as_mut() else {
            known.published = Some(Observation {
                publication,
                lookup,
                retired_epochs: HashSet::new(),
                seen: Instant::now(),
                at: now(),
            });
            return true;
        };
        if current.publication.epoch == publication.epoch {
            if publication.revision <= current.publication.revision {
                return false;
            }
        } else {
            if lookup <= current.lookup || current.retired_epochs.contains(&publication.epoch) {
                return false;
            }
            current.retired_epochs.insert(current.publication.epoch);
        }
        current.lookup = current.lookup.max(lookup);
        current.publication = publication;
        current.seen = Instant::now();
        current.at = now();
        true
    }

    fn unavailable(&self, node: Uuid) -> CandidateNode {
        let known = self.known.lock().ok();
        let previous = known
            .as_ref()
            .and_then(|known| known.get(&node))
            .and_then(|peer| peer.published.as_ref());
        let status =
            if previous.is_some_and(|observation| observation.seen.elapsed() >= OBSERVATION_TTL) {
                CandidateNodeStatus::Stale
            } else {
                CandidateNodeStatus::Unreachable
            };
        CandidateNode {
            node_id: node,
            status,
            observed_at: previous.map(|observation| observation.at),
            publication: None,
            candidates: Vec::new(),
        }
    }

    fn issue(&self, mut selection: CandidateSelection) -> Result<CandidateSelection> {
        selection.seal = hex::encode(hmac::sign(&self.seal, &selection_bytes(&selection)?));
        Ok(selection)
    }

    fn verify(
        &self,
        selection: &CandidateSelection,
        node_id: Uuid,
        sender_node_id: Uuid,
        origin: Option<OriginAuthorization>,
    ) -> Result<()> {
        let invalid = || {
            MeshError::new(
                ErrorCode::PermissionDenied,
                "candidate selection expired or belongs to another target or caller; find a fresh candidate",
            )
        };
        if selection.node_id != node_id
            || selection.sender_node_id != sender_node_id
            || selection.origin != origin
            || origin.is_none()
            || selection.publication.epoch != self.epoch
            || selection.expires_at <= now()
            || selection.seal.len() != 64
        {
            return Err(invalid());
        }
        let seal = hex::decode(&selection.seal).map_err(|_| invalid())?;
        hmac::verify(&self.seal, &selection_bytes(selection)?, &seal).map_err(|_| invalid())
    }
}

fn selection_bytes(selection: &CandidateSelection) -> Result<Vec<u8>> {
    let mut claims = selection.clone();
    claims.seal.clear();
    serde_json::to_vec(&claims).map_err(|error| internal(error).0)
}

pub(super) fn verify_selection(
    s: &AppState,
    selection: &CandidateSelection,
    sender_node_id: Uuid,
    origin: Option<OriginAuthorization>,
) -> Result<()> {
    s.agent_network
        .verify(selection, s.card().node_id, sender_node_id, origin)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PairedQuery {
    target_node_id: Uuid,
    origin: Option<OriginAuthorization>,
    query: CandidateQuery,
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(LOCAL_PATH, post(local))
        .route(PEER_PATH, post(incoming))
}

fn node_status(node: Uuid, status: CandidateNodeStatus) -> CandidateNode {
    CandidateNode {
        node_id: node,
        status,
        observed_at: None,
        publication: None,
        candidates: Vec::new(),
    }
}

fn discovery_shared(s: &AppState, actor: Actor) -> Result<bool> {
    if actor.owner {
        return Ok(true);
    }
    Ok(s.store.peer(actor.node_id)?.status == "trusted"
        && s.store.native_discovery_enabled(actor.node_id)?)
}

fn can_discover(s: &AppState, actor: Actor, agent: Uuid, project: &str) -> Result<bool> {
    Ok(actor.owner
        || s.store
            .agent_access_scope(actor.node_id, agent, Some(project))?
            .is_some())
}

fn use_check(
    s: &AppState,
    actor: Actor,
    origin: Option<OriginAuthorization>,
    kind: hmesh_core::native_delegation::DelegationKind,
    agent: Uuid,
    project: &str,
) -> Result<CandidateCheck> {
    if s.task_decision(actor) == Decision::Denied
        || !agent_access::can_use(s, actor, agent, project)
    {
        return Ok(CandidateCheck::new("USE_NOT_AUTHORIZED", false));
    }
    let reception = match origin {
        Some(origin) => {
            native_delegation::require_receiver(s, actor.node_id, origin, kind, agent, project)
        }
        None => native_delegation::require_legacy_allowed(s, actor, agent),
    };
    Ok(match reception {
        Ok(()) => CandidateCheck::new("AUTHORIZED", true),
        Err(error) if error.code == ErrorCode::PermissionDenied => {
            CandidateCheck::new("NATIVE_RECEIVER_NOT_AUTHORIZED", false)
        }
        Err(error) if error.code == ErrorCode::AgentUnavailable => {
            CandidateCheck::new("ACP_VERIFICATION_REQUIRED", false)
        }
        Err(error) => return Err(error),
    })
}

fn inspect_node(
    s: &AppState,
    actor: Actor,
    origin: Option<OriginAuthorization>,
    query: &CandidateQuery,
) -> Result<CandidateNode> {
    let node = s.card().node_id;
    // Number the snapshot before inspection so a slow, earlier read cannot
    // replace a newer scope/withdrawal observation at the requester.
    let publication = s.agent_network.publication();
    let mut reply = node_status(node, CandidateNodeStatus::Hidden);
    reply.publication = Some(publication);
    if !discovery_shared(s, actor)? {
        return Ok(reply);
    }
    reply.status = CandidateNodeStatus::Available;
    let kind = query.operation.delegation_kind();
    let own_agent = if actor.owner {
        origin
            .map(|origin| s.store.native_profile(origin.profile_id))
            .transpose()?
            .map(|profile| profile.receiver_agent_id.unwrap_or(profile.profile_id))
    } else {
        None
    };
    for (agent, project) in executor_capability::project_bindings(s, &query.project_ref)? {
        if own_agent == Some(agent) || !can_discover(s, actor, agent, &project)? {
            continue;
        }
        let (card, config) = s.store.agent(agent)?;
        let authorization = use_check(s, actor, origin, kind, agent, &project)?;
        let permitted = authorization.passed;
        let mut checks = vec![authorization];
        if permitted {
            let currently_available = card.probe.installed
                && card.probe.version_supported
                && card.probe.managed_run == "passed"
                && matches!(card.availability.as_str(), "idle" | "busy")
                && config.project.root.is_dir()
                && discovery::executable_present(&config);
            checks.push(CandidateCheck::new("AGENT_AVAILABLE", currently_available));
            if currently_available {
                checks.extend(executor_capability::inspect_candidate(
                    s, actor, query, agent, &project,
                )?);
            }
        }
        reply.candidates.push(Candidate {
            node_id: node,
            agent_id: agent,
            agent_ref: format!("{node}/{agent}"),
            project_id: project,
            name: card.name,
            harness: card.harness,
            state: match (
                checks.iter().all(|check| check.passed),
                card.availability.as_str(),
            ) {
                (true, "busy") => CandidateState::Queued,
                (true, _) => CandidateState::Ready,
                (false, _) => CandidateState::Blocked,
            },
            requires_approval: permitted
                && (query.operation == CandidateOperation::Test
                    || s.task_decision(actor) == Decision::ApprovalRequired),
            checks,
            blocked_by: None,
            selection: None,
        });
        if reply.candidates.len() == MAX_CANDIDATES {
            break;
        }
    }

    // Probes may take time. Recheck visibility and authorization before
    // disclosing findings or issuing an authenticated selection.
    if !discovery_shared(s, actor)? {
        reply.status = CandidateNodeStatus::Hidden;
        reply.candidates.clear();
        return Ok(reply);
    }
    let bindings: HashSet<_> = executor_capability::project_bindings(s, &query.project_ref)?
        .into_iter()
        .collect();
    let mut visible = Vec::new();
    for mut candidate in reply.candidates {
        if !bindings.contains(&(candidate.agent_id, candidate.project_id.clone()))
            || !can_discover(s, actor, candidate.agent_id, &candidate.project_id)?
        {
            continue;
        }
        let authorization = use_check(
            s,
            actor,
            origin,
            kind,
            candidate.agent_id,
            &candidate.project_id,
        )?;
        if !authorization.passed {
            candidate.checks = vec![authorization];
            candidate.state = CandidateState::Blocked;
            candidate.requires_approval = false;
        }
        if candidate.state != CandidateState::Blocked
            && query.operation == CandidateOperation::Test
            && origin.is_some()
        {
            let toolchain_sha256 = candidate
                .checks
                .iter()
                .find(|check| check.passed && check.code == "TOOLCHAIN_UNAVAILABLE")
                .and_then(|check| check.fingerprint_sha256.clone());
            if query.requirements.toolchain.is_some() == toolchain_sha256.is_some() {
                candidate.selection = Some(s.agent_network.issue(CandidateSelection {
                    node_id: node,
                    agent_id: candidate.agent_id,
                    project_id: candidate.project_id.clone(),
                    query: query.clone(),
                    sender_node_id: actor.node_id,
                    origin,
                    publication,
                    expires_at: now() + SELECTION_TTL_SECONDS,
                    toolchain_sha256,
                    seal: String::new(),
                })?);
            } else {
                candidate.state = CandidateState::Blocked;
                candidate
                    .checks
                    .push(CandidateCheck::new("TOOLCHAIN_NOT_OBSERVED", false));
            }
        }
        if candidate.state == CandidateState::Blocked {
            candidate.blocked_by = Some(
                if candidate.checks.iter().any(|check| {
                    !check.passed
                        && matches!(
                            check.code.as_str(),
                            "OS_MISMATCH" | "ARTIFACT_KIND_UNSUPPORTED"
                        )
                }) {
                    CandidateActionOwner::Caller
                } else {
                    CandidateActionOwner::ExecutionOwner
                },
            );
        }
        visible.push(candidate);
    }
    reply.candidates = visible;
    reply.observed_at = Some(now());
    Ok(reply)
}

async fn inspect(
    s: AppState,
    actor: Actor,
    origin: Option<OriginAuthorization>,
    query: CandidateQuery,
) -> ApiResult<CandidateNode> {
    let node = s.card().node_id;
    let Ok(slot) = s.agent_network.inspections.clone().try_acquire_owned() else {
        return Ok(Json(node_status(node, CandidateNodeStatus::Unknown)));
    };
    let reply = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        inspect_node(&s, actor, origin, &query)
    })
    .await
    .map_err(internal)??;
    Ok(Json(reply))
}

async fn incoming(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Json(envelope): Json<PairedQuery>,
) -> ApiResult<CandidateNode> {
    let actor = s.actor(&headers, &c)?;
    if actor.owner
        || envelope.target_node_id != s.card().node_id
        || envelope
            .origin
            .is_some_and(|origin| origin.profile_id.is_nil() || origin.generation < 0)
    {
        return Err(MeshError::input("invalid paired candidate query").into());
    }
    envelope.query.validate()?;
    inspect(s, actor, envelope.origin, envelope.query).await
}

async fn fetch(s: &AppState, peer: Peer, envelope: PairedQuery) -> CandidateNode {
    let node = peer.card.node_id;
    let lookup = s.agent_network.lookups.fetch_add(1, Ordering::Relaxed);
    let fetch = async {
        let client = s.peer_client(&peer)?;
        capabilities::require(&client, node, &[FEATURE]).await?;
        let reply: CandidateNode = client.post(PEER_PATH, &envelope).await?;
        Ok::<_, MeshError>(reply)
    };
    let result = tokio::time::timeout(DISCOVERY_TIMEOUT, fetch).await;
    match result {
        Ok(Ok(mut reply)) if reply.node_id == node => {
            if reply.status == CandidateNodeStatus::Unknown && reply.publication.is_none() {
                return node_status(node, CandidateNodeStatus::Unknown);
            }
            if !reply
                .publication
                .is_some_and(|published| s.agent_network.accept(node, published, lookup))
            {
                return node_status(node, CandidateNodeStatus::Stale);
            }
            if reply.status != CandidateNodeStatus::Available {
                reply.candidates.clear();
                reply.observed_at = None;
            } else {
                reply.candidates.retain(|candidate| {
                    candidate.node_id == node
                        && candidate.agent_ref == format!("{node}/{}", candidate.agent_id)
                        && candidate.selection.as_ref().is_none_or(|selection| {
                            selection.node_id == node
                                && selection.agent_id == candidate.agent_id
                                && selection.project_id == candidate.project_id
                                && selection.sender_node_id == s.card().node_id
                                && selection.query == envelope.query
                                && selection.origin == envelope.origin
                                && reply.publication == Some(selection.publication)
                        })
                });
                // Use the receiving clock. Peers may have different wall times.
                reply.observed_at = Some(now());
            }
            reply
        }
        Ok(Err(error)) if error.code == ErrorCode::UnsupportedVersion => {
            node_status(node, CandidateNodeStatus::Unknown)
        }
        _ => s.agent_network.unavailable(node),
    }
}

async fn local(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Json(query): Json<CandidateQuery>,
) -> ApiResult<CandidateReply> {
    let profile = native_delegation::owner_or_caller(&s, &headers, &c)?;
    query.validate()?;
    let here = s.card().node_id;
    let local_origin = profile
        .map(|id| s.store.native_origin(id, false))
        .transpose()?;
    let crossing = profile
        .map(|id| s.store.native_origin(id, true))
        .transpose();
    let cross_origin = match crossing {
        Ok(proof) => proof,
        Err(error) if error.code == ErrorCode::PermissionDenied => None,
        Err(error) => return Err(error.into()),
    };

    let peers = if profile.is_none() || cross_origin.is_some() {
        s.store.peers()?
    } else {
        Vec::new()
    };
    let visible_peers = peers.into_iter().filter(|peer| {
        peer.status == "trusted"
            && s.store
                .native_discovery_enabled(peer.card.node_id)
                .unwrap_or(false)
    });
    let state = &s;
    let query_ref = &query;
    let remote = stream::iter(visible_peers)
        .map(|peer| async move {
            if !state.reaches(&peer) {
                return state.agent_network.unavailable(peer.card.node_id);
            }
            let envelope = PairedQuery {
                target_node_id: peer.card.node_id,
                origin: cross_origin,
                query: query_ref.clone(),
            };
            fetch(state, peer, envelope).await
        })
        .buffer_unordered(8)
        .collect::<Vec<_>>();
    let actor = Actor {
        node_id: here,
        owner: true,
    };
    let (local, mut remote) = tokio::join!(
        inspect(s.clone(), actor, local_origin, query.clone()),
        remote
    );
    let Json(local) = local?;
    if let Some(id) = profile {
        if s.store.native_origin(id, false).ok() != local_origin {
            return Err(MeshError::new(
                ErrorCode::PermissionDenied,
                "this native profile changed its discovery scope during the lookup",
            )
            .into());
        }
        if s.store.native_origin(id, true).ok() != cross_origin {
            remote.clear();
        }
    }
    remote.retain(|node| {
        s.store
            .native_discovery_enabled(node.node_id)
            .unwrap_or(false)
            && s.store
                .peer(node.node_id)
                .is_ok_and(|peer| peer.status == "trusted")
    });
    remote.sort_by_key(|node| node.node_id);
    let nodes = std::iter::once(local).chain(remote).collect();
    Ok(Json(CandidateReply { nodes }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hmesh_core::{
        agent_network::{CandidateRequirements, RecipeRequirement},
        native_delegation::{BEARER_SCHEME, DelegationScope, PROFILE_DIRECTORY},
    };

    const PROJECT_REF: &str = "demo-repository";

    fn session_query() -> CandidateQuery {
        CandidateQuery {
            operation: CandidateOperation::Session,
            project_ref: PROJECT_REF.into(),
            requirements: CandidateRequirements {
                os: Some(std::env::consts::OS.into()),
                ..Default::default()
            },
        }
    }

    fn test_query() -> CandidateQuery {
        CandidateQuery {
            operation: CandidateOperation::Test,
            project_ref: PROJECT_REF.into(),
            requirements: CandidateRequirements {
                git_commit: Some("abcd1234".repeat(5)),
                recipe: Some(RecipeRequirement {
                    key: "fixed-tests".into(),
                    revision: 1,
                }),
                artifact_kind: Some(hmesh_core::agent_network::TEST_EVIDENCE_KIND.into()),
                ..Default::default()
            },
        }
    }

    #[test]
    fn old_revisions_and_retired_publication_epochs_cannot_resurface() {
        let directory = DirectoryState::new().unwrap();
        let node = Uuid::new_v4();
        let epoch = Uuid::new_v4();
        let restarted = Uuid::new_v4();
        let initial = Publication { epoch, revision: 1 };
        let withdrawn = Publication { epoch, revision: 3 };
        assert!(directory.accept(node, initial, 1));
        assert!(directory.accept(node, withdrawn, 3));
        assert!(!directory.accept(node, withdrawn, 4));
        assert!(!directory.accept(node, initial, 2));
        let later = Publication {
            epoch: restarted,
            revision: 1,
        };
        assert!(!directory.accept(node, later, 2));
        assert!(directory.accept(node, later, 4));
        assert!(!directory.accept(node, withdrawn, 5));
    }

    #[test]
    fn unreachable_observations_never_keep_candidates_eligible() {
        let directory = DirectoryState::new().unwrap();
        let node = Uuid::new_v4();
        let publication = Publication {
            epoch: Uuid::new_v4(),
            revision: 1,
        };
        assert!(directory.accept(node, publication, 1));
        let unreachable = directory.unavailable(node);
        assert_eq!(unreachable.status, CandidateNodeStatus::Unreachable);
        assert!(unreachable.observed_at.is_some());
        assert!(unreachable.candidates.is_empty());
        directory
            .known
            .lock()
            .unwrap()
            .get_mut(&node)
            .unwrap()
            .published
            .as_mut()
            .unwrap()
            .seen -= OBSERVATION_TTL;
        assert_eq!(
            directory.unavailable(node).status,
            CandidateNodeStatus::Stale
        );
    }

    #[test]
    fn native_control_withdrawal_invalidates_older_in_flight_reads() {
        let directory = DirectoryState::new().unwrap();
        let node = Uuid::new_v4();
        let publication = directory.publication();
        let old_lookup = directory.lookups.fetch_add(1, Ordering::Relaxed);
        directory.withdraw(node);
        assert!(!directory.accept(node, publication, old_lookup));
        let new_lookup = directory.lookups.fetch_add(1, Ordering::Relaxed);
        assert!(directory.accept(node, directory.publication(), new_lookup));
    }

    #[test]
    fn sealed_selection_names_one_origin_and_target_contract() {
        let directory = DirectoryState::new().unwrap();
        let node = Uuid::new_v4();
        let sender = Uuid::new_v4();
        let origin = Some(OriginAuthorization {
            profile_id: Uuid::new_v4(),
            generation: 1,
        });
        let selection = CandidateSelection {
            node_id: node,
            agent_id: Uuid::new_v4(),
            project_id: "target-project".into(),
            query: test_query(),
            sender_node_id: sender,
            origin,
            publication: directory.publication(),
            expires_at: now() + SELECTION_TTL_SECONDS,
            toolchain_sha256: None,
            seal: String::new(),
        };
        selection.query.validate().unwrap();
        let issued = directory.issue(selection.clone()).unwrap();
        directory.verify(&issued, node, sender, origin).unwrap();
        assert!(
            directory
                .verify(&issued, Uuid::new_v4(), sender, origin)
                .is_err()
        );
        assert!(
            directory
                .verify(&issued, node, Uuid::new_v4(), origin)
                .is_err()
        );
        assert!(directory.verify(&issued, node, sender, None).is_err());
        let restarted = DirectoryState::new().unwrap();
        assert!(restarted.verify(&issued, node, sender, origin).is_err());
        let mut tampered = issued.clone();
        tampered
            .query
            .requirements
            .recipe
            .as_mut()
            .unwrap()
            .revision += 1;
        assert!(directory.verify(&tampered, node, sender, origin).is_err());
        let mut expired = selection;
        expired.expires_at = now();
        let expired = directory.issue(expired).unwrap();
        assert!(directory.verify(&expired, node, sender, origin).is_err());
    }

    async fn fixture_node(root: &FilePath) -> (AppState, TcpListener) {
        let mut instance = Instance::init(root, NodeConfig::default()).unwrap();
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        instance.card.endpoint = format!("https://{}", socket.local_addr().unwrap());
        let store = Store::open(&instance.dir.join("state.sqlite3")).unwrap();
        let (stop, _) = watch::channel(false);
        let state = AppState::load(Arc::new(instance), store, stop).unwrap();
        (state, socket)
    }

    fn serve_fixture(
        state: &AppState,
        socket: TcpListener,
    ) -> tokio::task::JoinHandle<anyhow::Result<()>> {
        let instance = state.instance.clone();
        let store = state.store.clone();
        tokio::spawn(hmesh_transport::serve(
            socket,
            router(state.clone()),
            Arc::new(move || instance.server_config(&store.peers()?)),
            state.shutdown.subscribe(),
        ))
    }

    fn register_fixture(executor: &AppState, project_id: &str) -> Uuid {
        let id = Uuid::new_v4();
        let project_root = executor.instance.dir.join("private-project-root");
        fs::create_dir(&project_root).unwrap();
        let config: AgentConfig = serde_json::from_value(json!({
            "agent":{"name":"identical-agent-name","harness":"acp","project_id":project_id},
            "project":{"root":project_root,"logical_ref":PROJECT_REF, "allowed_tools":["read"]},
            "adapter":{"executable":std::env::current_exe().unwrap(), "args":["private-launch-argument-canary"]}
        })).unwrap();
        let mut card = registered_card(
            executor,
            id,
            &config,
            ProbeReport {
                installed: true,
                version: Some("fixture".into()),
                version_supported: true,
                protocol_probe: "acp_initialize_passed".into(),
                authentication: "fixture".into(),
                managed_run: "passed".into(),
                streaming: "supported".into(),
                cancel: "supported".into(),
                session_resume: "supported".into(),
                unavailable_reason: None,
            },
        );
        card.availability = "idle".into();
        executor.store.register_agent(&card, &config).unwrap();
        executor.store.set_native_receiver(id, true).unwrap();
        id
    }

    fn grant(executor: &AppState, sender: Uuid, agent: Uuid, project: &str, mode: AgentAccessMode) {
        executor
            .store
            .set_agent_access(&AgentAccess {
                peer_id: sender,
                agent_id: agent,
                project_id: project.into(),
                mode,
            })
            .unwrap();
    }

    fn result_for(reply: &CandidateReply, node: Uuid) -> &CandidateNode {
        reply
            .nodes
            .iter()
            .find(|entry| entry.node_id == node)
            .unwrap()
    }

    #[tokio::test]
    async fn three_paired_tls_nodes_discover_without_transitive_grants() {
        let root = tempfile::tempdir().unwrap();
        let (a, a_socket) = fixture_node(&root.path().join("origin")).await;
        let (b, b_socket) = fixture_node(&root.path().join("executor")).await;
        let (c, c_socket) = fixture_node(&root.path().join("contrast")).await;
        let (a_id, b_id, c_id) = (a.card().node_id, b.card().node_id, c.card().node_id);
        for executor in [&b, &c] {
            a.store.trust_peer(&executor.card()).unwrap();
            executor.store.trust_peer(&a.card()).unwrap();
            a.store
                .set_native_discovery(executor.card().node_id, true)
                .unwrap();
            executor.store.set_native_discovery(a_id, true).unwrap();
        }
        assert!(b.store.peer(c_id).is_err());
        assert!(c.store.peer(b_id).is_err());
        let b_agent = register_fixture(&b, "test-project-b");
        let c_agent = register_fixture(&c, "test-project-c");
        grant(&b, a_id, b_agent, "test-project-b", AgentAccessMode::Use);
        grant(
            &c,
            a_id,
            c_agent,
            "test-project-c",
            AgentAccessMode::Discover,
        );
        let profile =
            native_delegation::provision(&a, Uuid::new_v4(), HarnessKind::Pi, "initiator".into())
                .unwrap();
        a.store.note_native_connection(profile.profile_id).unwrap();
        a.store
            .set_native_scope(
                a_id,
                profile.profile_id,
                DelegationScope::CrossComputer,
                true,
            )
            .unwrap();
        b.store
            .set_native_receiver_grant(
                a_id,
                profile.profile_id,
                b_agent,
                "test-project-b",
                Some(CandidateOperation::Session.delegation_kind()),
                true,
            )
            .unwrap();
        let credential = fs::read_to_string(
            a.instance
                .dir
                .join(PROFILE_DIRECTORY)
                .join(profile.profile_id.to_string()),
        )
        .unwrap();
        let client = Client::local_scoped(
            &a.instance,
            &a.card().endpoint,
            &a.card().fingerprint,
            &format!("{BEARER_SCHEME}{}:{credential}", profile.profile_id),
        )
        .unwrap();
        let a_server = serve_fixture(&a, a_socket);
        let b_server = serve_fixture(&b, b_socket);
        let first_c = tokio::spawn(hmesh_transport::serve(
            c_socket,
            Router::new(),
            Arc::new({
                let c = c.clone();
                move || c.instance.server_config(&c.store.peers()?)
            }),
            c.shutdown.subscribe(),
        ));
        let query = session_query();
        let first: CandidateReply = client.post(LOCAL_PATH, &query).await.unwrap();
        assert_eq!(
            result_for(&first, c_id).status,
            CandidateNodeStatus::Unknown
        );
        let first_b = &result_for(&first, b_id).candidates[0];
        assert_eq!(first_b.state, CandidateState::Ready);
        assert_eq!(first_b.agent_ref, format!("{b_id}/{b_agent}"));
        c.shutdown.send(true).unwrap();
        first_c.await.unwrap().unwrap();

        let replacement_socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut replacement = Instance::load(&c.instance.dir).unwrap();
        replacement.card.endpoint = format!("https://{}", replacement_socket.local_addr().unwrap());
        assert!(a.store.update_peer_card(&replacement.card).unwrap());
        let (replacement_stop, _) = watch::channel(false);
        let c = AppState::load(Arc::new(replacement), c.store.clone(), replacement_stop).unwrap();
        let c_server = serve_fixture(&c, replacement_socket);
        let second: CandidateReply = client.post(LOCAL_PATH, &query).await.unwrap();
        let contrasted = &result_for(&second, c_id).candidates[0];
        assert_eq!(contrasted.state, CandidateState::Blocked);
        assert_eq!(
            contrasted.checks,
            [CandidateCheck::new("USE_NOT_AUTHORIZED", false)]
        );
        assert!(contrasted.selection.is_none());
        let body = serde_json::to_string(&second).unwrap();
        assert!(!body.contains("private-project-root"));
        assert!(!body.contains("private-launch-argument-canary"));

        grant(
            &c,
            a_id,
            c_agent,
            "test-project-c",
            AgentAccessMode::Private,
        );
        let private: CandidateReply = client.post(LOCAL_PATH, &query).await.unwrap();
        assert_eq!(
            result_for(&private, c_id).status,
            CandidateNodeStatus::Available
        );
        assert!(result_for(&private, c_id).candidates.is_empty());
        assert!(
            !serde_json::to_string(&private)
                .unwrap()
                .contains("test-project-c")
        );

        c.store.set_native_discovery(a_id, false).unwrap();
        let withdrawn: CandidateReply = client.post(LOCAL_PATH, &query).await.unwrap();
        assert_eq!(
            result_for(&withdrawn, c_id).status,
            CandidateNodeStatus::Hidden
        );
        assert!(result_for(&withdrawn, c_id).candidates.is_empty());
        assert_eq!(
            result_for(&withdrawn, b_id).candidates[0].state,
            CandidateState::Ready
        );
        assert_eq!(
            result_for(&withdrawn, b_id).candidates[0].agent_id,
            first_b.agent_id
        );
        assert!(a.store.tasks().unwrap().is_empty());
        assert!(b.store.tasks().unwrap().is_empty());
        assert!(c.store.tasks().unwrap().is_empty());

        c.shutdown.send(true).unwrap();
        c_server.await.unwrap().unwrap();
        let offline: CandidateReply = client.post(LOCAL_PATH, &query).await.unwrap();
        assert!(matches!(
            result_for(&offline, c_id).status,
            CandidateNodeStatus::Unreachable | CandidateNodeStatus::Stale
        ));
        assert!(result_for(&offline, c_id).candidates.is_empty());
        assert_eq!(
            result_for(&offline, b_id).candidates[0].state,
            CandidateState::Ready
        );
        a.shutdown.send(true).unwrap();
        b.shutdown.send(true).unwrap();
        a_server.await.unwrap().unwrap();
        b_server.await.unwrap().unwrap();
    }
}
