//! Owner-only evidence from local product configuration and a model-free ACP probe.
use crate::HarnessKind;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

pub const FEATURE: &str = "agent-inventory-v1";
pub const MCP_INSTALL_FEATURE: &str = "native-mcp-install-v1";
pub const MCP_VERIFY_FEATURE: &str = "native-mcp-verify-v1";
pub const MCP_DETACH_FEATURE: &str = "native-mcp-detach-v1";
pub const DETACH_CLEANUP_FEATURE: &str = "native-detach-cleanup-v1";
pub const LEGACY_MCP_DETACH_FEATURE: &str = "legacy-mcp-detach-v1";
pub const GUIDED_FEATURE: &str = "guided-agent-onboarding-v1";
pub const SINGLE_AGENT_FEATURE: &str = "single-native-agent-v1";

pub const MCP_INSTALL_KINDS: &[&str] = &["pi", "dsh", "opencode", "codex", "claude-code"];

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiverPreparation {
    pub profile_id: Option<Uuid>,
    pub project_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct McpInstallRequest {
    pub confirm: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct McpConnectRequest {
    pub confirm: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub switch: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct McpDetachPreview {
    pub paths: Vec<PathBuf>,
    pub confirm: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct McpInstallPreview {
    pub harness: HarnessKind,
    pub state: McpState,
    pub config: PathBuf,
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub confirm: Option<String>,
    pub installed: bool,
    #[serde(default)]
    pub switch_required: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpState {
    NotConfigured,
    Configured,
    OtherNode,
    Disabled,
    Unresolved,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpState {
    NotInstalled,
    InitializePassed,
    ProtocolUnsupported,
    ProbeFailed,
    ProductMissing,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentCapabilities {
    pub new_session: Option<bool>,
    pub list_sessions: Option<bool>,
    pub resume_session: Option<bool>,
    pub cancel: Option<bool>,
    pub usage: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Registration {
    NotRegistered,
    NeedsProject,
    NeedsBinding,
    Local,
    Shared,
    Disabled,
    Retired,
    RegistrationFailed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentInventoryEntry {
    pub profile_id: String,
    #[serde(default)]
    pub native_profile_id: Option<Uuid>,
    #[serde(default)]
    pub mcp_installation: Option<Uuid>,
    pub harness: HarnessKind,
    pub product_path: Option<PathBuf>,
    pub adapter_path: Option<PathBuf>,
    pub acp: AcpState,
    pub acp_version: Option<String>,
    pub separate_adapter: bool,
    pub mcp: McpState,
    pub mcp_config: Option<PathBuf>,
    pub capabilities: AgentCapabilities,
    pub registration: Registration,
    pub agent_id: Option<Uuid>,
    pub project_id: Option<String>,
    pub login: Option<String>,
    pub managed_run: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentInventory {
    pub scanned_at: Option<i64>,
    pub scanning: bool,
    pub default_project: Option<PathBuf>,
    pub entries: Vec<AgentInventoryEntry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentScan {
    pub project: Option<PathBuf>,
}
