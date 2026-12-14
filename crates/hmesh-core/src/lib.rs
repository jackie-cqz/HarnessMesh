//! Harness-independent contracts. No network, process or credential access.
mod network;
pub use ipnet::IpNet;
pub use network::{
    LocalNetwork, MAX_NETWORK_NAME_BYTES, MAX_TRUSTED_NETWORKS, TrustedNetwork,
    default_allowed_sources, forget_network, is_private_address, is_tailnet_ip,
    normalize_hardware_address, recognize, trust_network,
};
pub mod agent_network;
pub mod agents;
pub mod development;
pub mod executor_capability;
mod git_version;
pub mod input_patch;
pub mod managed;
pub mod progress;
pub mod projects;
pub mod recent_requests;
mod relay;
pub mod request_events;
pub use relay::{
    MAX_RELAYS, RELAY_SCHEME, RELAY_TOKEN_BYTES, RelayAddress, RelayHost, is_relay_address,
    parse_relay_pair_code, relay_pair_code, shown_address,
};
pub mod service;
pub mod sessions;
pub mod task_approval;
pub use git_version::{GitVersionRequirement, GitVersionState};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    net::{IpAddr, Ipv4Addr},
    path::PathBuf,
};
use uuid::Uuid;

pub const PROTOCOL: &str = "hmesh/1";
pub const MAX_GOAL_BYTES: usize = 65536;
pub const MAX_RUN_OUTPUT_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_EVENT_PAYLOAD_BYTES: usize = 64 * 1024;
pub const MAX_ARTIFACT_BYTES: u32 = 10 * 1024 * 1024;
pub const ARTIFACT_CHUNK_BYTES: u32 = 64 * 1024;
pub const ARTIFACT_DELIVERY_FEATURE: &str = "task-snapshot-delivery-v1";
pub const DEFAULT_ARTIFACT_RETENTION_SECONDS: u32 = 30 * 24 * 60 * 60;
pub type Result<T> = std::result::Result<T, MeshError>;

pub fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    InvalidInput,
    Unauthenticated,
    PermissionDenied,
    PeerUnreachable,
    AgentUnavailable,
    AdapterNotSupported,
    ProjectNotFound,
    ApprovalRequired,
    TaskConflict,
    TaskUnknown,
    ServiceExpired,
    ServiceUnhealthy,
    UnsupportedVersion,
    RateLimited,
    FailedNeedsInput,
    Internal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshError {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    pub trace_id: Uuid,
}
impl MeshError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: false,
            trace_id: Uuid::new_v4(),
        }
    }
    pub fn input(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidInput, message)
    }
}
impl fmt::Display for MeshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}
impl std::error::Error for MeshError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaskStatus {
    Created,
    PendingApproval,
    Queued,
    Running,
    WaitingInput,
    Cancelling,
    Succeeded,
    Failed,
    Cancelled,
    Rejected,
    Expired,
    Unknown,
}
impl TaskStatus {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded
                | Self::Failed
                | Self::Cancelled
                | Self::Rejected
                | Self::Expired
                | Self::Unknown
        )
    }
    pub fn can_transition_to(self, next: Self) -> bool {
        use TaskStatus::*;
        matches!(
            (self, next),
            (Created, PendingApproval | Queued | Expired | Unknown)
                | (
                    PendingApproval,
                    Queued | Rejected | Expired | Cancelled | Unknown
                )
                | (Queued, Running | Expired | Cancelled | Unknown)
                | (
                    Running,
                    Succeeded | Failed | Cancelling | WaitingInput | Unknown
                )
                | (WaitingInput, Running | Failed | Cancelling | Unknown)
                | (Cancelling, Cancelled | Unknown)
        )
    }
}

pub use agents::{AgentKindNote, AgentSpec, CATALOG, DetectedAgent, HarnessKind};
pub mod agent_access;
pub mod agent_inventory;
pub use agent_access::{AgentAccess, AgentAccessMode};

/// Look for the catalog's ACP commands on PATH. Nothing is run or installed.
pub fn detect_installed_agents() -> Vec<DetectedAgent> {
    agents::detect_on_path(CATALOG, std::env::var_os("PATH"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeCard {
    pub version: String,
    pub node_id: Uuid,
    pub display_name: String,
    pub fingerprint: String,
    pub certificate_pem: String,
    pub endpoint: String,
}

/// Most addresses in one `PeerAddresses`.
pub const MAX_PEER_ADDRESSES: usize = 16;
/// Longest address in one, in bytes.
pub const MAX_PEER_ADDRESS_BYTES: usize = 300;
/// Every address a computer may be reached at, told only to computers paired
/// with it: its card's address first, then its host names. The card keeps
/// its one address: older versions check cards strictly and reject any
/// field they do not know. Unknown fields here are ignored, so later
/// versions can add to it.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PeerAddresses {
    pub node_id: Uuid,
    /// Grows whenever the list changes; an older list never replaces a newer one.
    pub revision: i64,
    pub addresses: Vec<String>,
    /// The key (64 hex digits) this computer's mark on the local network is
    /// made with, so a computer paired with it can find it there after its
    /// addresses change. Only for paired computers; never logged. A new one
    /// each time this computer revokes a pairing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub find_key: Option<String>,
}
/// The find key and relay tokens stay out of debug output, and so out of logs.
impl std::fmt::Debug for PeerAddresses {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerAddresses")
            .field("node_id", &self.node_id)
            .field("revision", &self.revision)
            .field(
                "addresses",
                &self
                    .addresses
                    .iter()
                    .map(|address| shown_address(address))
                    .collect::<Vec<_>>(),
            )
            .field("find_key", &self.find_key.as_ref().map(|_| "hidden"))
            .finish()
    }
}
/// Bytes in a find key.
pub const FIND_KEY_BYTES: usize = 32;
/// Whether `key` is written as a find key is: 64 lowercase hex digits.
pub fn valid_find_key(key: &str) -> bool {
    key.len() == FIND_KEY_BYTES * 2
        && key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
/// The port `hmesh setup` gives a computer, used for an address written
/// without one.
pub const SETUP_PORT: u16 = 39880;
/// How this computer reaches a paired one, besides its card: the addresses
/// it told this one, the ones this computer's owner set, and the last
/// address that answered.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PeerRoutes {
    pub advertised: Vec<String>,
    pub manual: Vec<String>,
    pub last_good: Option<String>,
    pub last_good_at: Option<i64>,
}
/// A DNS host name an address may use (`studio.local`, `localhost`):
/// dot-separated labels of lowercase letters, digits and hyphens, none
/// empty, longer than 63 bytes or starting or ending with a hyphen, at most
/// 253 bytes in all, and not ending in a number (that reads as an IP).
pub fn valid_host_name(name: &str) -> bool {
    name.len() <= 253
        && name
            .rsplit('.')
            .next()
            .is_some_and(|last| !last.bytes().all(|b| b.is_ascii_digit()))
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

pub mod native_delegation;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope<T> {
    pub version: String,
    pub request_id: Uuid,
    pub sender_node_id: Uuid,
    pub timestamp: i64,
    pub operation: String,
    pub payload: T,
    pub trace_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_ledger: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_authorization: Option<native_delegation::OriginAuthorization>,
}
impl<T> Envelope<T> {
    pub fn new(sender: Uuid, operation: &str, payload: T) -> Self {
        Self {
            version: PROTOCOL.into(),
            request_id: Uuid::new_v4(),
            sender_node_id: sender,
            timestamp: now(),
            operation: operation.into(),
            payload,
            trace_id: Uuid::new_v4(),
            expected_ledger: None,
            origin_authorization: None,
        }
    }
    pub fn validate(&self, sender: Uuid, operation: &str) -> Result<()> {
        if self.version != PROTOCOL {
            return Err(MeshError::new(
                ErrorCode::UnsupportedVersion,
                "unsupported protocol version",
            ));
        }
        if self.sender_node_id != sender {
            return Err(MeshError::new(
                ErrorCode::Unauthenticated,
                "sender does not match TLS identity",
            ));
        }
        if self.operation != operation {
            return Err(MeshError::input("operation does not match route"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunLimits {
    pub timeout_seconds: u64,
    pub max_output_bytes: usize,
}
impl Default for RunLimits {
    fn default() -> Self {
        Self {
            timeout_seconds: 600,
            max_output_bytes: 1048576,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskInput {
    pub r#type: String,
    pub name: String,
    pub value: String,
}

/// An exact JSON subset to check against a declared completion artifact.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskAcceptanceContract {
    pub artifact: PathBuf,
    pub expected: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskSubmit {
    pub task_id: Uuid,
    pub target_agent_id: Uuid,
    pub project_id: String,
    pub goal: String,
    #[serde(default)]
    pub inputs: Vec<TaskInput>,
    #[serde(default)]
    pub limits: RunLimits,
    #[serde(default = "yes")]
    pub requires_approval: bool,
    /// A restriction, never a tool grant. Omitted on ordinary/legacy requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_tools: Option<Vec<String>>,
    /// Required completion artifacts. This restricts a task; it never grants file access.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_artifacts: Option<Vec<PathBuf>>,
    /// Optional execution version restriction, never an instruction to fetch code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_version: Option<GitVersionRequirement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_patch: Option<input_patch::InputPatch>,
    /// Informational origin repository observation frozen with the request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_git: Option<GitVersionState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_session_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acceptance_contract: Option<TaskAcceptanceContract>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_recipe: Option<test_recipe::RecipeRef>,
    /// Executor-issued capability selection. Ordinary task requests omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<executor_capability::NetworkTaskContract>,
    /// A new, explicitly approved request replacing a proven pre-launch stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces_request_id: Option<Uuid>,
}
pub mod test_recipe;
fn yes() -> bool {
    true
}
impl TaskSubmit {
    pub fn new(agent: Uuid, project: &str, goal: &str) -> Self {
        Self {
            task_id: Uuid::new_v4(),
            target_agent_id: agent,
            project_id: project.into(),
            goal: goal.into(),
            inputs: vec![],
            limits: RunLimits::default(),
            // The executor decides from its per-peer access mode. A sender may
            // still opt in to local confirmation by setting this to true.
            requires_approval: false,
            expected_tools: None,
            expected_artifacts: None,
            git_version: None,
            input_patch: None,
            origin_git: None,
            source_session_id: None,
            acceptance_contract: None,
            test_recipe: None,
            network: None,
            replaces_request_id: None,
        }
    }
    pub fn validate(&self) -> Result<()> {
        if self.goal.trim().is_empty() || self.goal.len() > MAX_GOAL_BYTES {
            return Err(MeshError::input("goal must contain 1..65536 UTF-8 bytes"));
        }
        validate_name(&self.project_id)?;
        if let Some(previous) = self.replaces_request_id
            && (previous.is_nil() || !self.requires_approval)
        {
            return Err(MeshError::input(
                "a linked replacement requires an original request ID and local approval",
            ));
        }
        if let Some(version) = &self.git_version {
            version.validate()?;
        }
        let reserves_evidence = self
            .expected_artifacts
            .iter()
            .flatten()
            .any(|path| path == std::path::Path::new(test_recipe::EVIDENCE_PATH));
        if let Some(recipe) = &self.test_recipe {
            recipe.validate()?;
            if !self.requires_approval
                || !matches!(self.git_version, Some(GitVersionRequirement::Pinned { .. }))
                || !reserves_evidence
            {
                return Err(MeshError::input(
                    "test recipes require local approval, a pinned Git commit and the declared test evidence artifact",
                ));
            }
        } else if reserves_evidence {
            return Err(MeshError::input(
                "the test evidence path is reserved for a registered test recipe",
            ));
        }
        if let Some(network) = &self.network {
            network.selection.validate_task_shape(self)?;
        }
        if let Some(patch) = &self.input_patch {
            patch.validate()?;
            if !self.requires_approval
                || !matches!(&self.git_version, Some(GitVersionRequirement::Pinned { commit }) if commit.eq_ignore_ascii_case(&patch.base_commit))
            {
                return Err(MeshError::input(
                    "Git input requires the same pinned commit and local approval",
                ));
            }
        }
        if let Some(origin) = &self.origin_git {
            origin.validate()?;
        }
        if let Some(contract) = &self.acceptance_contract
            && (!self
                .expected_artifacts
                .as_ref()
                .is_some_and(|paths| paths.contains(&contract.artifact))
                || contract
                    .expected
                    .as_object()
                    .is_none_or(|object| object.is_empty() || object.len() > 16)
                || contract.expected.to_string().len() > 8192)
        {
            return Err(MeshError::input(
                "acceptance requires a declared artifact and 1..16 expected JSON fields within 8192 bytes",
            ));
        }
        if let Some(paths) = &self.expected_artifacts {
            let unique: std::collections::BTreeSet<_> = paths.iter().collect();
            if paths.is_empty()
                || paths.len() > 16
                || unique.len() != paths.len()
                || paths.iter().any(|p| !portable_artifact_path(p))
            {
                return Err(MeshError::input(
                    "expected artifacts require 1..16 unique portable relative file paths",
                ));
            }
        }
        if let Some(tools) = &self.expected_tools
            && (tools.len() > 32 || tools.iter().any(|t| validate_name(t).is_err()))
        {
            return Err(MeshError::input("invalid expected tools"));
        }
        if !(1..=1800).contains(&self.limits.timeout_seconds)
            || !(1..=MAX_RUN_OUTPUT_BYTES).contains(&self.limits.max_output_bytes)
        {
            return Err(MeshError::input("task limits exceed local bounds"));
        }
        if self.inputs.len() > 16
            || self
                .inputs
                .iter()
                .any(|i| i.r#type != "text" || i.name.len() > 128 || i.value.len() > MAX_GOAL_BYTES)
        {
            return Err(MeshError::input("unsupported or oversized task inputs"));
        }
        Ok(())
    }
}
pub fn portable_artifact_path(path: &std::path::Path) -> bool {
    path.to_str().is_some_and(|s| {
        !s.is_empty()
            && s.len() <= 1024
            && !s.contains(['\\', ':'])
            && !s.chars().any(char::is_control)
            && path
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
    })
}
pub fn validate_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 128
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        || matches!(name, "." | "..")
    {
        return Err(MeshError::input(
            "name must be 1..128 ASCII letters, digits, dots, hyphens or underscores",
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskRecord {
    pub task_id: Uuid,
    pub origin_node_id: Uuid,
    pub target_node_id: Uuid,
    pub agent_id: Uuid,
    pub project_id: String,
    pub status: TaskStatus,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_attempt_id: Option<Uuid>,
    pub request: TaskSubmit,
    pub error: Option<MeshError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskEvent {
    pub task_id: Uuid,
    pub seq: i64,
    pub event_id: Uuid,
    pub attempt_id: Option<Uuid>,
    pub event_type: String,
    pub payload: serde_json::Value,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    pub default: DefaultPolicy,
    /// Legacy per-project grants. Paired peers no longer need them; they are
    /// still parsed so existing policy files keep loading.
    pub grant: Vec<Grant>,
    /// Pairing is the trust boundary. This only decides whether a paired
    /// peer's task starts immediately or waits for local confirmation.
    pub peers: PeerAccessPolicy,
    /// Explicit permission for a peer to download declared completion snapshots.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub artifact_exports: Vec<ArtifactExport>,
    /// Permit a peer to see only the aggregate verdict of one frozen contract.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub acceptance_exports: Vec<AcceptanceExport>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub patch_imports: Vec<input_patch::PatchImport>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub session_shares: Vec<sessions::SessionShare>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub report_shares: Vec<progress::ReportShare>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub test_recipe_grants: Vec<test_recipe::RecipeGrant>,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            default: DefaultPolicy {
                action: "deny".into(),
            },
            grant: vec![],
            peers: PeerAccessPolicy::default(),
            artifact_exports: vec![],
            acceptance_exports: vec![],
            patch_imports: vec![],
            session_shares: vec![],
            report_shares: vec![],
            test_recipe_grants: vec![],
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerAccess {
    /// Tasks from this paired peer start without a local approval step.
    #[default]
    Auto,
    /// Tasks from this paired peer wait in PENDING_APPROVAL for the local owner.
    Confirm,
}
impl fmt::Display for PeerAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Auto => "auto",
            Self::Confirm => "confirm",
        })
    }
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PeerAccessPolicy {
    /// Applies to every paired peer without an override.
    pub default: PeerAccess,
    /// Per-peer overrides keyed by node ID.
    pub overrides: std::collections::BTreeMap<Uuid, PeerAccess>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DefaultPolicy {
    pub action: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub peer: Uuid,
    pub project: String,
    #[serde(default)]
    pub agent: Option<Uuid>,
    pub actions: Vec<String>,
    #[serde(default = "yes")]
    pub require_approval: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactExport {
    pub peer: Uuid,
    pub agent: Uuid,
    pub project: String,
    pub paths: Vec<PathBuf>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptanceExport {
    pub peer: Uuid,
    /// Identifies a task with an immutable acceptance predicate.
    pub task: Uuid,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Denied,
    ApprovalRequired,
    Allowed,
}
impl Policy {
    pub fn validate(&self) -> Result<()> {
        if self.default.action != "deny" {
            return Err(MeshError::input("default policy must deny"));
        }
        let mut grants = std::collections::BTreeSet::new();
        if self.test_recipe_grants.len() > 256 {
            return Err(MeshError::input("too many test recipe grants"));
        }
        for grant in &self.test_recipe_grants {
            grant.recipe.validate()?;
            if grant.peer.is_nil()
                || !grants.insert((grant.peer, &grant.recipe.recipe_id, grant.recipe.revision))
            {
                return Err(MeshError::input(
                    "test recipe grants require distinct peers and revisions",
                ));
            }
        }
        for g in &self.grant {
            validate_name(&g.project)?;
            if g.actions.is_empty()
                || g.actions
                    .iter()
                    .any(|a| !matches!(a.as_str(), "agent.read" | "task.submit" | "task.diff"))
            {
                return Err(MeshError::input("unsupported policy action"));
            }
        }
        for export in &self.artifact_exports {
            validate_name(&export.project)?;
            if export.peer.is_nil()
                || export.agent.is_nil()
                || export.paths.is_empty()
                || export.paths.len() > 16
                || export
                    .paths
                    .iter()
                    .any(|path| !portable_artifact_path(path))
            {
                return Err(MeshError::input(
                    "artifact export requires a peer, Agent and 1..16 portable paths",
                ));
            }
        }
        let mut acceptance_exports = std::collections::BTreeSet::new();
        if self.acceptance_exports.len() > 512
            || self.acceptance_exports.iter().any(|export| {
                export.peer.is_nil()
                    || export.task.is_nil()
                    || !acceptance_exports.insert((export.peer, export.task))
            })
        {
            return Err(MeshError::input(
                "acceptance exports require distinct peer and frozen task pairs",
            ));
        }
        for import in &self.patch_imports {
            validate_name(&import.project)?;
            if import.peer.is_nil() || import.agent.is_nil() {
                return Err(MeshError::input(
                    "Git input authorization requires a peer, Agent and project",
                ));
            }
        }
        let mut shares = std::collections::BTreeSet::new();
        if self.session_shares.len() > 512
            || self.session_shares.iter().any(|share| {
                share.peer.is_nil()
                    || share.session.is_nil()
                    || !share.access.any()
                    || !shares.insert((share.peer, share.session))
            })
        {
            return Err(MeshError::input(
                "session shares require at most 512 distinct peer/session pairs with explicit access",
            ));
        }
        if self
            .session_shares
            .iter()
            .any(|share| share.access.append && !share.use_context)
        {
            return Err(MeshError::input(
                "shared session append requires explicit use_context consent",
            ));
        }
        let mut reports = std::collections::BTreeSet::new();
        if self.report_shares.len() > 512
            || self.report_shares.iter().any(|share| {
                share.peer.is_nil()
                    || !share
                        .thread
                        .strip_prefix("report:")
                        .is_some_and(progress::valid_thread_key)
                    || !reports.insert((share.peer, share.thread.as_str()))
            })
        {
            return Err(MeshError::input(
                "report shares require at most 512 distinct peer/report thread pairs",
            ));
        }
        Ok(())
    }
    /// Access mode for one paired peer.
    pub fn peer_access(&self, peer: Uuid) -> PeerAccess {
        self.peers
            .overrides
            .get(&peer)
            .copied()
            .unwrap_or(self.peers.default)
    }
    /// Decision for a task from an already authenticated, trusted peer.
    pub fn peer_decision(&self, peer: Uuid) -> Decision {
        match self.peer_access(peer) {
            PeerAccess::Auto => Decision::Allowed,
            PeerAccess::Confirm => Decision::ApprovalRequired,
        }
    }
    /// Evaluation for explicit scoped actions. Pairing alone sets admission.
    pub fn decide(&self, peer: Uuid, project: &str, agent: Uuid, action: &str) -> Decision {
        let grants: Vec<_> = self
            .grant
            .iter()
            .filter(|g| {
                g.peer == peer
                    && g.project == project
                    && g.agent.is_none_or(|id| id == agent)
                    && g.actions.iter().any(|a| a == action)
            })
            .collect();
        if grants.is_empty() {
            Decision::Denied
        } else if grants.iter().any(|g| g.require_approval) {
            Decision::ApprovalRequired
        } else {
            Decision::Allowed
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NodeConfig {
    pub node: NodeOptions,
    pub runtime: RuntimeOptions,
    pub security: SecurityOptions,
    /// Once installed, this field also fences executables that predate maintenance.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maintenance: Option<NodeMaintenance>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeMaintenance {
    pub maintenance_id: Uuid,
    pub started_at: i64,
    pub paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_sha256: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NodeOptions {
    pub name: String,
    pub listen_address: IpAddr,
    pub listen_port: u16,
    /// `loopback` (one computer), `tailscale`, or `direct` (any network
    /// this computer is on: a LAN, ZeroTier, WireGuard, ...).
    pub network: String,
    /// Accept connections from other computers on `listen_address`
    /// (Tailscale and direct networks; the name predates the direct one).
    /// Without it the node only connects out: the "only MCP" install.
    pub expose_to_tailnet: bool,
    pub tailscale_executable: Option<PathBuf>,
    /// This computer's Tailnet IP when it only connects out (Tailscale
    /// network, listening on loopback only). It goes into the certificate,
    /// so the node can later listen on it without new pairings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tailnet_address: Option<IpAddr>,
    /// Direct network: the source ranges other computers may connect from.
    /// Omitted means `default_allowed_sources()`: private networks, overlay
    /// networks and loopback. A public listen address needs them spelled out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_sources: Option<Vec<IpNet>>,
    /// Names paired computers may also reach this one by, at its port (a
    /// `.local` name, a name on a company network). Told only to paired
    /// computers, never put in a card or pairing code. Omitted means this
    /// computer's own name with `.local` when it takes connections from
    /// other computers; `[]` means none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_names: Option<Vec<String>>,
    /// Direct network, listening on every interface (`listen_address` is
    /// `0.0.0.0` or `::`): the networks other computers may connect over.
    /// A connection that arrives on any other network is dropped before
    /// TLS. `[]` trusts none yet: nobody can connect.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trusted_networks: Option<Vec<TrustedNetwork>>,
    /// Relays this computer holds a connection to, as relay codes
    /// (`hmesh-relay://<address>:<port>/<fingerprint>/<token>`, from `hmesh
    /// relay show` on the relay): computers paired with it reach it through
    /// them when nothing else does. Used only by a computer that takes
    /// connections from other computers. Their tokens are secrets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relays: Option<Vec<String>>,
}
impl Default for NodeOptions {
    fn default() -> Self {
        Self {
            name: "local-node".into(),
            listen_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            listen_port: 38880,
            network: "loopback".into(),
            expose_to_tailnet: false,
            tailscale_executable: None,
            tailnet_address: None,
            allowed_sources: None,
            host_names: None,
            trusted_networks: None,
            relays: None,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RuntimeOptions {
    pub max_concurrent_runs: usize,
    pub max_queue_depth: usize,
    #[serde(skip_serializing_if = "default_artifact_retention")]
    pub artifact_retention_seconds: u32,
    pub project_limits: std::collections::BTreeMap<String, QueueLimits>,
    pub agent_limits: std::collections::BTreeMap<Uuid, QueueLimits>,
}
fn default_artifact_retention(seconds: &u32) -> bool {
    *seconds == DEFAULT_ARTIFACT_RETENTION_SECONDS
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QueueLimits {
    pub max_concurrent_runs: usize,
    pub max_queue_depth: usize,
}
impl Default for QueueLimits {
    fn default() -> Self {
        Self {
            max_concurrent_runs: 1,
            max_queue_depth: 20,
        }
    }
}
impl Default for RuntimeOptions {
    fn default() -> Self {
        Self {
            max_concurrent_runs: 1,
            max_queue_depth: 20,
            artifact_retention_seconds: DEFAULT_ARTIFACT_RETENTION_SECONDS,
            project_limits: Default::default(),
            agent_limits: Default::default(),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SecurityOptions {
    pub require_mutual_auth: bool,
    pub policy_file: PathBuf,
    pub default_action: String,
    pub pending_approval_ttl_seconds: u64,
}
impl Default for SecurityOptions {
    fn default() -> Self {
        Self {
            require_mutual_auth: true,
            policy_file: "policy.toml".into(),
            default_action: "deny".into(),
            pending_approval_ttl_seconds: 86400,
        }
    }
}
impl NodeConfig {
    /// Reaches paired computers but accepts no connection from them: the
    /// "only MCP" install, on Tailscale or a direct network.
    pub fn outbound_only(&self) -> bool {
        matches!(self.node.network.as_str(), "tailscale" | "direct") && !self.node.expose_to_tailnet
    }
    /// Other computers connect to `listen_address`, and the owner reaches the
    /// daemon on a separate loopback listener on the same port.
    pub fn listens_for_peers(&self) -> bool {
        matches!(self.node.network.as_str(), "tailscale" | "direct")
            && self.node.expose_to_tailnet
            && !self.node.listen_address.is_loopback()
    }
    /// Listens on every interface of a direct network and opens its port
    /// only to the networks in `trusted_networks`.
    pub fn every_interface(&self) -> bool {
        self.node.network == "direct"
            && self.node.expose_to_tailnet
            && self.node.listen_address.is_unspecified()
            && self.node.trusted_networks.is_some()
    }
    /// The sources a direct node accepts connections from.
    pub fn allowed_sources(&self) -> Vec<IpNet> {
        self.node
            .allowed_sources
            .clone()
            .unwrap_or_else(default_allowed_sources)
    }
    pub fn validate(&self) -> Result<()> {
        validate_name(&self.node.name)?;
        if let Some(maintenance) = &self.maintenance
            && (maintenance.maintenance_id.is_nil()
                || maintenance.started_at <= 0
                || (!maintenance.paused && maintenance.build_sha256.is_none())
                || maintenance.build_sha256.as_ref().is_some_and(|digest| {
                    digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit())
                }))
        {
            return Err(MeshError::input("invalid node maintenance fence"));
        }
        if self.runtime.artifact_retention_seconds == 0 {
            return Err(MeshError::input(
                "artifact retention must be at least one second",
            ));
        }
        if !(1..=604800).contains(&self.security.pending_approval_ttl_seconds) {
            return Err(MeshError::input(
                "pending approval TTL must be 1..604800 seconds",
            ));
        }
        if self
            .security
            .policy_file
            .components()
            .next()
            .is_some_and(|part| part.as_os_str() == "~")
        {
            return Err(MeshError::input(
                "policy_file must be absolute or relative to the instance; ~ is not expanded",
            ));
        }
        let listen = self.node.listen_address;
        let valid_network = match self.node.network.as_str() {
            _ if self.node.network != "direct"
                && (self.node.allowed_sources.is_some()
                    || self.node.trusted_networks.is_some()) =>
            {
                false
            }
            "loopback" if self.node.tailnet_address.is_some() => false,
            "loopback" => self.node.listen_address.is_loopback() && !self.node.expose_to_tailnet,
            "tailscale" if self.node.expose_to_tailnet => {
                is_tailnet_ip(self.node.listen_address)
                    && self
                        .node
                        .tailnet_address
                        .is_none_or(|a| a == self.node.listen_address)
            }
            // Only connects out: listens on loopback for its owner, and other
            // computers cannot reach it.
            "tailscale" => {
                self.node.listen_address.is_loopback()
                    && self.node.tailnet_address.is_some_and(is_tailnet_ip)
            }
            "direct" if self.node.tailnet_address.is_some() => false,
            // Every interface, opened to the trusted networks only.
            "direct" if self.node.expose_to_tailnet && listen.is_unspecified() => {
                self.node.trusted_networks.is_some()
                    && self
                        .node
                        .allowed_sources
                        .as_ref()
                        .is_none_or(|sources| !sources.is_empty())
            }
            // One literal address of this computer. A public one must say who
            // may connect; private, overlay and loopback ones default to
            // those ranges.
            "direct" if self.node.expose_to_tailnet => {
                self.node.trusted_networks.is_none()
                    && !listen.is_multicast()
                    && listen != IpAddr::V4(Ipv4Addr::BROADCAST)
                    && match &self.node.allowed_sources {
                        Some(sources) => !sources.is_empty(),
                        None => is_private_address(listen),
                    }
            }
            // Only connects out, over whatever network reaches its peers.
            "direct" => {
                listen.is_loopback()
                    && self.node.allowed_sources.is_none()
                    && self.node.trusted_networks.is_none()
            }
            _ => false,
        };
        if !valid_network {
            return Err(MeshError::input(
                "use loopback; tailscale listening on one literal Tailnet IP; tailscale or direct that only connects out (loopback listener; tailscale also sets tailnet_address); direct listening on one literal address of this computer (a public one needs allowed_sources); or direct listening on every interface (0.0.0.0 or ::) with trusted_networks; an unspecified address is for that last one only",
            ));
        }
        if let Some(networks) = &self.node.trusted_networks {
            if networks.len() > MAX_TRUSTED_NETWORKS {
                return Err(MeshError::input(format!(
                    "trusted_networks has at most {MAX_TRUSTED_NETWORKS} networks"
                )));
            }
            if let Some(problem) = networks.iter().find_map(TrustedNetwork::problem) {
                return Err(MeshError::input(problem));
            }
        }
        if self.node.host_names.as_ref().is_some_and(|names| {
            names.len() >= MAX_PEER_ADDRESSES || !names.iter().all(|n| valid_host_name(n))
        }) {
            return Err(MeshError::input(format!(
                "host_names are at most {} DNS names of lowercase letters, digits, hyphens and dots, without a port",
                MAX_PEER_ADDRESSES - 1
            )));
        }
        if let Some(relays) = &self.node.relays {
            if relays.len() > MAX_RELAYS {
                return Err(MeshError::input(format!(
                    "relays has at most {MAX_RELAYS} relay codes"
                )));
            }
            for relay in relays {
                RelayAddress::parse(relay)?;
            }
        }
        if self
            .node
            .tailscale_executable
            .as_ref()
            .is_some_and(|p| !p.is_absolute())
        {
            return Err(MeshError::input(
                "tailscale_executable must be an absolute local path",
            ));
        }
        if !self.security.require_mutual_auth || self.security.default_action != "deny" {
            return Err(MeshError::input(
                "mutual authentication and default deny are required",
            ));
        }
        if self.runtime.max_concurrent_runs == 0
            || self.runtime.max_concurrent_runs > 16
            || self.runtime.max_queue_depth == 0
            || self.runtime.max_queue_depth > 1000
        {
            return Err(MeshError::input("invalid local runtime limits"));
        }
        for name in self.runtime.project_limits.keys() {
            validate_name(name)?;
        }
        for limit in self
            .runtime
            .project_limits
            .values()
            .chain(self.runtime.agent_limits.values())
        {
            if !(1..=16).contains(&limit.max_concurrent_runs)
                || !(1..=1000).contains(&limit.max_queue_depth)
            {
                return Err(MeshError::input("invalid project/Agent queue limits"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    pub agent: AgentOptions,
    pub project: ProjectOptions,
    pub adapter: AdapterOptions,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentOptions {
    pub name: String,
    pub harness: HarnessKind,
    pub project_id: String,
    /// Override the default for new sessions without changing the task project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_default_project: Option<String>,
    #[serde(default = "managed")]
    pub mode: String,
    #[serde(default)]
    pub display_capabilities: Vec<String>,
}
impl AgentOptions {
    pub fn session_project_id(&self) -> &str {
        self.session_default_project
            .as_deref()
            .unwrap_or(&self.project_id)
    }
}
fn managed() -> String {
    "managed".into()
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectOptions {
    pub root: PathBuf,
    pub allowed_tools: Vec<String>,
    /// Owner-registered cross-device project reference for capability discovery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logical_ref: Option<String>,
    #[serde(default = "yes")]
    pub require_remote_task_approval: bool,
    #[serde(default)]
    pub artifact_paths: Vec<PathBuf>,
    #[serde(default = "shared_workspace")]
    pub workspace_mode: String,
    #[serde(default)]
    pub git_executable: Option<PathBuf>,
    /// Owner-declared files required by tests running in a pinned worktree.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_checkout_paths: Vec<String>,
}
fn shared_workspace() -> String {
    "shared".into()
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdapterOptions {
    pub executable: PathBuf,
    /// Launch arguments; omitted means the harness kind's ACP default
    /// (`opencode acp`, none for adapters such as `claude-agent-acp`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default)]
    pub node_executable: Option<PathBuf>,
    /// Retired: only the old Pi adapter used it. Rejected by `validate`.
    #[serde(default)]
    pub models_file: Option<PathBuf>,
    /// Model new sessions start with, when the agent offers it as a session
    /// setting. A default model in the agent's model service settings wins.
    #[serde(default)]
    pub model: Option<String>,
    /// Informational; ACP agents use the provider chosen in their own settings.
    #[serde(default)]
    pub provider: Option<String>,
    /// Retired: only the old Pi adapter used it. Rejected by `validate`.
    #[serde(default)]
    pub credential_source: Option<PathBuf>,
    /// Environment variables whose values are redacted from output and must be
    /// present before a run starts. The agent inherits the daemon environment.
    #[serde(default)]
    pub env_allowlist: Vec<String>,
    /// Retired: sessions now receive `hmesh mcp` automatically.
    #[serde(default)]
    pub mesh_server: Option<PathBuf>,
    /// Retired: sessions now receive `hmesh mcp` automatically.
    #[serde(default)]
    pub mesh_scope: Option<PathBuf>,
}

impl AgentConfig {
    /// The retired headless DSH registration format had no adapter arguments.
    pub fn is_legacy_dsh(&self) -> bool {
        self.agent.harness == HarnessKind::Dsh && self.adapter.args.is_empty()
    }

    /// Materialize DSH's default only on explicit owner registration/update.
    /// This keeps historical headless records distinguishable after restart.
    pub fn prepare_registration(&mut self) -> Result<()> {
        if self.is_legacy_dsh() {
            self.adapter.args = self.launch_args();
        }
        self.validate()
    }

    /// Arguments that start this agent in ACP mode.
    pub fn launch_args(&self) -> Vec<String> {
        if self.adapter.args.is_empty() {
            self.agent
                .harness
                .spec()
                .args
                .iter()
                .map(|a| (*a).to_owned())
                .collect()
        } else {
            self.adapter.args.clone()
        }
    }
    pub fn validate(&self) -> Result<()> {
        validate_name(&self.agent.name)?;
        validate_name(&self.agent.project_id)?;
        if let Some(reference) = &self.project.logical_ref {
            validate_name(reference)?;
        }
        if self.is_legacy_dsh() {
            return Err(MeshError::input(
                "legacy headless DSH registration; update this Agent with the official dsh executable to probe its ACP profile, or register it under a new name",
            ));
        }
        if self.agent.harness == HarnessKind::Dsh {
            let positional = self
                .adapter
                .args
                .first()
                .filter(|arg| !arg.starts_with('-'));
            let flags = self.adapter.args.iter().enumerate().filter_map(|(i, arg)| {
                if arg == "--profile" {
                    Some(self.adapter.args.get(i + 1).map_or("", String::as_str))
                } else {
                    arg.strip_prefix("--profile=")
                }
            });
            let mut profiles = positional.map(String::as_str).into_iter().chain(flags);
            if profiles.next() != Some("acp") || profiles.next().is_some() {
                return Err(MeshError::input(
                    "DSH uses its built-in ACP profile; omit adapter.args or select --profile acp",
                ));
            }
        }
        if self.adapter.credential_source.is_some() || self.adapter.models_file.is_some() {
            return Err(MeshError::input(
                "credential_source and models_file belonged to the retired Pi adapter; ACP agents use their own login and model settings",
            ));
        }
        if self.adapter.mesh_server.is_some() || self.adapter.mesh_scope.is_some() {
            return Err(MeshError::input(
                "mesh_server and mesh_scope are retired; every session receives hmesh mcp automatically",
            ));
        }
        if self.adapter.args.len() > 32
            || self
                .adapter
                .args
                .iter()
                .any(|a| a.len() > 1024 || a.contains('\0'))
        {
            return Err(MeshError::input(
                "at most 32 launch arguments of up to 1 KiB each are allowed",
            ));
        }
        if self.agent.mode != "managed"
            || !self.project.root.is_absolute()
            || !self.adapter.executable.is_absolute()
        {
            return Err(MeshError::input(
                "managed mode and absolute local project/executable paths required",
            ));
        }
        if self.project.allowed_tools.is_empty() {
            return Err(MeshError::input("an explicit tool allowlist is required"));
        }
        if self
            .project
            .allowed_tools
            .iter()
            .any(|t| !["read", "write", "edit", "bash", "grep", "find", "ls"].contains(&t.as_str()))
        {
            return Err(MeshError::input("unsupported tool in project allowlist"));
        }
        let unique: std::collections::BTreeSet<_> = self.project.artifact_paths.iter().collect();
        if unique.len() != self.project.artifact_paths.len() {
            return Err(MeshError::input("artifact paths must be unique"));
        }
        if !matches!(
            self.project.workspace_mode.as_str(),
            "shared" | "git-worktree"
        ) || (self.project.workspace_mode == "git-worktree"
            && self
                .project
                .git_executable
                .as_ref()
                .is_none_or(|p| !p.is_absolute()))
            || self
                .project
                .git_executable
                .as_ref()
                .is_some_and(|p| !p.is_absolute())
        {
            return Err(MeshError::input(
                "workspace mode must be shared or git-worktree with an absolute Git executable",
            ));
        }
        if self.project.artifact_paths.len() > 16
            || self.project.artifact_paths.iter().any(|p| {
                p.as_os_str().is_empty()
                    || p.components()
                        .any(|c| !matches!(c, std::path::Component::Normal(_)))
            })
        {
            return Err(MeshError::input(
                "at most 16 relative artifact paths without traversal are allowed",
            ));
        }
        if !self.project.required_checkout_paths.is_empty() {
            input_patch::validate_paths(&self.project.required_checkout_paths).map_err(|_| {
                MeshError::input(
                    "required_checkout_paths must contain distinct portable relative paths",
                )
            })?;
        }
        if let Some(project) = &self.agent.session_default_project {
            projects::validate_project_id(project)?;
        }
        if [
            &self.adapter.node_executable,
            &self.adapter.models_file,
            &self.adapter.credential_source,
            &self.adapter.mesh_server,
            &self.adapter.mesh_scope,
        ]
        .into_iter()
        .flatten()
        .any(|path| !path.is_absolute())
        {
            return Err(MeshError::input(
                "adapter Node, model and credential file paths must be absolute",
            ));
        }
        if self.adapter.env_allowlist.iter().any(|e| {
            e.is_empty()
                || !e
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        }) {
            return Err(MeshError::input("invalid environment allowlist"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeReport {
    pub installed: bool,
    pub version: Option<String>,
    pub version_supported: bool,
    pub protocol_probe: String,
    pub authentication: String,
    pub managed_run: String,
    pub streaming: String,
    pub cancel: String,
    pub session_resume: String,
    pub unavailable_reason: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentCard {
    pub agent_id: Uuid,
    pub node_id: Uuid,
    pub name: String,
    /// The agent's family: other computers may know only the original kinds.
    #[serde(with = "agents::family")]
    pub harness: HarnessKind,
    pub project_ids: Vec<String>,
    pub availability: String,
    pub capabilities: Vec<String>,
    pub probe: ProbeReport,
    /// Settings the agent offered for its most recent new session, with the
    /// agent's own defaults; shown before a session starts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_options: Vec<sessions::ConfigOption>,
    /// Its owner set how this agent reaches its model service. Keys never
    /// leave the agent's computer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub service_configured: bool,
    /// Model new sessions start with, when the owner chose one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// Whether the agent is set up with a login or key of its own
    /// (`configured`, `not_configured` or `unknown`), from the last check on
    /// its computer. Which login and which account stay on that computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_login: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Peer {
    pub card: NodeCard,
    pub status: String,
    pub approved_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairChallenge {
    pub nonce: Uuid,
    pub node_id: Uuid,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeConnectivity {
    Online,
    Unreachable,
    NotProbed,
    /// The peer only connects out (its "only MCP" install); nothing to probe.
    OutboundOnly,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerView {
    #[serde(flatten)]
    pub peer: Peer,
    pub node_connectivity: NodeConnectivity,
    pub registry_readable: bool,
    pub visible_agent_count: Option<usize>,
    pub runnable_agent_count: Option<usize>,
    pub services_status: String,
    /// What this node does with tasks sent by the peer.
    #[serde(default)]
    pub access: PeerAccess,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_grant: Option<native_delegation::DeviceGrant>,
    /// Where this node reaches the peer besides its card.
    #[serde(default)]
    pub routes: PeerRoutes,
    /// Why it could not be reached just now, as the words the panel matches
    /// (see `hmesh_transport::unreachable_reasons`); empty when it was, or
    /// when nothing more is known.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unreachable_reasons: Vec<String>,
}
/// Largest final reply kept in one result event; the full text stays in events.
pub const MAX_FINAL_TEXT_BYTES: usize = 32 * 1024;
/// The last assistant reply of a task, without replaying every event.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskResult {
    pub task: TaskRecord,
    pub final_text: Option<String>,
    #[serde(default)]
    pub truncated: bool,
    /// `result_event`, `assembled_from_events` (older executors) or `none`.
    pub source: String,
}
/// One node in the owner's merged agent directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshNode {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub native_cards: Vec<native_delegation::PresenceCard>,
    pub node_id: Uuid,
    pub name: String,
    pub local: bool,
    pub reachable: bool,
    /// For peers: what this node does with tasks the peer sends here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<PeerAccess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub agents: Vec<AgentCard>,
    /// Projects its agents can work in when asked (`OpenSession.project_id`):
    /// every visible project here, the shared ones on a paired computer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<projects::SharedProject>,
    /// The receiving directory should match projects against each Agent's IDs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scoped_projects: bool,
    /// Which catalog row each agent here comes from, where its card's
    /// harness (its family) does not say it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_kinds: Vec<AgentKindNote>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerAccessRequest {
    pub access: PeerAccess,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairSubmission {
    pub request_id: Uuid,
    pub challenge: PairChallenge,
    pub card: NodeCard,
    pub signature: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairRecord {
    pub request_id: Uuid,
    pub card: NodeCard,
    pub status: String,
    pub direction: String,
    pub expires_at: i64,
}
