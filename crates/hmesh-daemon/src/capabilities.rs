//! Peer wire contracts, advertised separately from the stable pairing card.
use super::*;

const PEER_ROUTE: &str = "/hmesh/v1/capabilities";

pub(crate) const SESSION_DIRECTORY: &str = "session-directory-v1";
pub(crate) const SESSION_REQUESTS: &str = "session-requests-v1";
pub(crate) const SESSION_DEFAULT_PROJECT: &str = "session-default-project-v1";
pub(crate) const SESSION_REQUEST_CANCEL: &str = "session-request-cancel-v1";
pub(crate) const SCOPED_PROGRESS: &str = "scoped-progress-v1";
pub(crate) const GIT_VERSION: &str = "task-git-version-v1";
pub(crate) const GIT_INPUT: &str = "task-git-input-v1";
pub(crate) use hmesh_core::ARTIFACT_DELIVERY_FEATURE as SNAPSHOT_DELIVERY;
pub(crate) const TASK_ACCEPTANCE: &str = "task-acceptance-v1";
pub(crate) const VERIFICATION_DISCLOSURE: &str = "task-verification-disclosure-v1";
pub(crate) const EXECUTION_LEDGER: &str = "execution-ledger-v1";
pub(crate) const RECEIPT_LEDGER: &str = "receipt-ledger-observation-v1";
pub(crate) const TEST_RECIPES: &str = "test-recipes-v1";
pub(crate) const AGENT_PROJECT_ACCESS: &str = "agent-project-access-v1";
pub(crate) const NATIVE_AGENT_DIRECTORY: &str = "native-agent-directory-v1";
pub(crate) use hmesh_core::task_approval::REPLACEMENT_FEATURE as TASK_REPLACEMENT;

pub(crate) const LIVE_SESSIONS: &str = "live-sessions-v1";
const FEATURES: &[&str] = &[
    LIVE_SESSIONS,
    SESSION_DIRECTORY,
    SESSION_REQUESTS,
    SESSION_DEFAULT_PROJECT,
    hmesh_core::native_delegation::FEATURE,
    SESSION_REQUEST_CANCEL,
    SCOPED_PROGRESS,
    GIT_VERSION,
    GIT_INPUT,
    hmesh_core::input_patch::WORKSPACE_RETURN_FEATURE,
    SNAPSHOT_DELIVERY,
    TASK_ACCEPTANCE,
    VERIFICATION_DISCLOSURE,
    EXECUTION_LEDGER,
    RECEIPT_LEDGER,
    TEST_RECIPES,
    hmesh_core::test_recipe::DELIVERY_OBSERVATION,
    TASK_REPLACEMENT,
    AGENT_PROJECT_ACCESS,
    NATIVE_AGENT_DIRECTORY,
    hmesh_core::executor_capability::FEATURE,
    hmesh_core::agent_network::FEATURE,
];

#[derive(Deserialize, Serialize)]
pub(crate) struct Capabilities {
    node_id: Uuid,
    daemon_version: String,
    features: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    execution_ledger: Option<Uuid>,
}

impl Capabilities {
    pub(crate) fn supports(&self, feature: &str) -> bool {
        self.features.iter().any(|entry| entry == feature)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "state", content = "receipt", rename_all = "snake_case")]
pub(crate) enum Receipt<T> {
    Found(T),
    Missing,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct LedgerReceipt<T> {
    pub execution_ledger: Option<Uuid>,
    #[serde(flatten)]
    pub observation: Receipt<T>,
}

pub(crate) async fn read_receipt<T: serde::de::DeserializeOwned>(
    client: &Client,
    path: &str,
) -> Result<LedgerReceipt<T>> {
    match client
        .get::<LedgerReceipt<T>>(&format!("{path}/observation"))
        .await
    {
        Ok(mut observed) => {
            observed.execution_ledger = observed.execution_ledger.filter(|id| !id.is_nil());
            Ok(observed)
        }
        Err(error) if route_absent(&error) => {
            let observation = match client.get::<T>(path).await {
                Ok(receipt) => Receipt::Found(receipt),
                Err(error) if error.code == ErrorCode::TaskUnknown => Receipt::Missing,
                Err(error) => return Err(error),
            };
            Ok(LedgerReceipt {
                execution_ledger: None,
                observation,
            })
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn route_absent(error: &MeshError) -> bool {
    (error.code == ErrorCode::InvalidInput
        && error.message == "request does not match the route contract or body limit")
        || (error.code == ErrorCode::PeerUnreachable
            && error.message.starts_with("peer returned HTTP 404"))
}

pub(crate) async fn probe(client: &Client, node: Uuid) -> Result<Option<Capabilities>> {
    match client.get::<Capabilities>(PEER_ROUTE).await {
        Ok(found) if found.node_id == node => Ok(Some(found)),
        Ok(_) => Err(MeshError::new(
            ErrorCode::TaskConflict,
            "capability response names a different executor",
        )),
        Err(error) if route_absent(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) fn check(found: Option<&Capabilities>, required: &[&str]) -> Result<()> {
    let missing: Vec<_> = required
        .iter()
        .copied()
        .filter(|feature| !found.is_some_and(|peer| peer.supports(feature)))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(MeshError::new(
        ErrorCode::UnsupportedVersion,
        format!(
            "executor needs a HarnessMesh upgrade for {}",
            missing.join(", ")
        ),
    ))
}

pub(crate) async fn require(client: &Client, node: Uuid, required: &[&str]) -> Result<()> {
    if required.is_empty() {
        return Ok(());
    }
    let found = probe(client, node).await?;
    check(found.as_ref(), required)
}

pub(crate) async fn probe_ledger(
    client: &Client,
    node: Uuid,
    required: &[&str],
) -> Result<Option<Uuid>> {
    let found = probe(client, node).await?;
    check(found.as_ref(), required)?;
    match found {
        Some(peer) if peer.supports(EXECUTION_LEDGER) => peer
            .execution_ledger
            .filter(|id| !id.is_nil())
            .map(Some)
            .ok_or_else(|| {
                MeshError::new(
                    ErrorCode::UnsupportedVersion,
                    "executor advertised a ledger without a valid ID",
                )
            }),
        _ => Ok(None),
    }
}

pub(crate) fn check_ledger(s: &AppState, expected: Option<Uuid>) -> Result<()> {
    if expected.is_some_and(|ledger| ledger != s.execution_ledger) {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "executor restored a different execution ledger; reconcile the original request",
        ));
    }
    Ok(())
}

pub(crate) fn for_task(task: &TaskSubmit) -> Vec<&'static str> {
    let mut features = Vec::new();
    if task.git_version.is_some() {
        features.push(GIT_VERSION);
    }
    if task.input_patch.is_some() {
        features.push(GIT_INPUT);
    }
    if task.acceptance_contract.is_some() {
        features.push(TASK_ACCEPTANCE);
    }
    if task.test_recipe.is_some() {
        features.push(TEST_RECIPES);
    }
    if task.replaces_request_id.is_some() {
        features.push(TASK_REPLACEMENT);
    }
    if task.network.is_some() {
        features.extend([
            hmesh_core::executor_capability::FEATURE,
            EXECUTION_LEDGER,
            RECEIPT_LEDGER,
        ]);
    }
    features
}

async fn advertised(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
) -> ApiResult<Capabilities> {
    let actor = s.actor(&headers, &c)?;
    if !actor.owner && s.store.peer(actor.node_id)?.status != "trusted" {
        return Err(
            MeshError::new(ErrorCode::PermissionDenied, "peer is not currently trusted").into(),
        );
    }
    Ok(Json(Capabilities {
        node_id: s.instance.card.node_id,
        daemon_version: env!("CARGO_PKG_VERSION").into(),
        features: FEATURES.iter().map(|name| (*name).into()).collect(),
        execution_ledger: Some(s.execution_ledger),
    }))
}

async fn peer_capabilities(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(node): Path<Uuid>,
) -> ApiResult<Value> {
    s.owner(&headers, &c)?;
    let peer = s.store.peer(node)?;
    if peer.status != "trusted" {
        return Err(
            MeshError::new(ErrorCode::PermissionDenied, "peer is not currently trusted").into(),
        );
    }
    if !s.reaches(&peer) {
        return Ok(Json(
            json!({"node_id":node,"status":"outbound_only","features":[]}),
        ));
    }
    let result = probe(&s.peer_client(&peer)?, node).await?;
    let value = match result {
        Some(found) => {
            json!({"node_id":node,"status":"advertised","daemon_version":found.daemon_version,"features":found.features,"execution_ledger":found.execution_ledger})
        }
        None => json!({"node_id":node,"status":"legacy","features":[]}),
    };
    Ok(Json(value))
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(PEER_ROUTE, get(advertised))
        .route("/local/peers/{id}/capabilities", get(peer_capabilities))
}
