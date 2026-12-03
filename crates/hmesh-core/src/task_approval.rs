//! Portable evidence for approvals that ended before work began.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const REPLACEMENT_FEATURE: &str = "task-approval-replacement-v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalBinding {
    pub configuration_sha256: String,
    pub model_service_sha256: Option<String>,
    /// Resolved launch program and entry, including file contents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_sha256: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStop {
    Expired,
    LegacyApproval,
    ExecutionConfigurationChanged,
    ExecutionAuthorizationChanged,
    GitVersionChanged,
}

impl ApprovalStop {
    pub fn message(self) -> &'static str {
        match self {
            Self::Expired => "pending approval expired before execution",
            Self::LegacyApproval => {
                "the previous approval did not record its execution configuration"
            }
            Self::ExecutionConfigurationChanged => "execution configuration changed after approval",
            Self::ExecutionAuthorizationChanged => "execution conditions are no longer authorized",
            Self::GitVersionChanged => "execution Git version changed after approval",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalStopEvidence {
    pub reason: ApprovalStop,
    pub attempt_id: Option<Uuid>,
    pub observed_at: i64,
}
