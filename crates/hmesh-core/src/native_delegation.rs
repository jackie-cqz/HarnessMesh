//! Wire types for profile-scoped native MCP delegation.
use crate::HarnessKind;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const FEATURE: &str = "native-delegation-v1";
pub const DEVICE_PERMISSIONS_FEATURE: &str = "native-device-permissions-v1";
pub const DEVICE_GRANT_FEATURE: &str = "device-grants-v1";
pub const BEARER_SCHEME: &str = "hmesh-native:";
pub const PROFILE_DIRECTORY: &str = "mcp-profiles";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceGrant {
    Ungranted,
    Legacy,
    Enabled,
    Disabled,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DelegationScope {
    #[default]
    Denied,
    Local,
    CrossComputer,
}

impl DelegationScope {
    pub fn permits(self, cross_computer: bool) -> bool {
        match self {
            Self::Denied => false,
            Self::Local => !cross_computer,
            Self::CrossComputer => true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NativeProfile {
    pub profile_id: Uuid,
    /// Preserve both identifiers when attaching a previously installed profile to an existing receiver.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receiver_agent_id: Option<Uuid>,
    pub harness: HarnessKind,
    pub label: String,
    pub registered_at: Option<i64>,
    pub last_connected_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_verified_at: Option<i64>,
    pub discoverable: bool,
    pub scope: DelegationScope,
    pub local_generation: i64,
    pub cross_generation: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub detached: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detached_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detach_cleanup: Option<DetachCleanup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installation: Option<Uuid>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DetachStep {
    #[default]
    Pending,
    Complete,
    Failed {
        error: String,
    },
}

impl DetachStep {
    pub fn complete(&self) -> bool {
        matches!(self, Self::Complete)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetachCleanup {
    pub receiver: Option<Uuid>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_mcp: bool,
    pub mcp: DetachStep,
    pub acp: DetachStep,
}

impl DetachCleanup {
    pub fn complete(&self) -> bool {
        self.mcp.complete() && self.acp.complete()
    }
}

impl NativeProfile {
    pub fn detach_pending(&self) -> bool {
        self.detach_cleanup
            .as_ref()
            .is_some_and(|cleanup| !cleanup.complete())
    }
}

pub fn profile_credential_name(id: Uuid, installation: Option<Uuid>) -> String {
    installation.map_or_else(
        || id.to_string(),
        |installation| format!("{id}.{installation}"),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OriginAuthorization {
    pub profile_id: Uuid,
    pub generation: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DelegationKind {
    Task,
    Session,
}
impl DelegationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Session => "session",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceDirectoryChange {
    pub project: String,
    pub expected: Vec<DelegationKind>,
    pub operations: Vec<DelegationKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestBinding {
    pub kind: DelegationKind,
    pub request_id: Uuid,
    pub origin: OriginAuthorization,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartCheck {
    pub binding: RequestBinding,
    pub nonce: Uuid,
    /// Executor-local children confirm against the original outbound request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_request_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresenceCard {
    pub profile_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receiver_agent_id: Option<Uuid>,
    pub harness: HarnessKind,
    pub label: String,
    pub last_connected_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observed_at: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
    #[serde(default)]
    pub accepts_delegation: bool,
}
