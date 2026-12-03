//! Owner-granted access to a specific Agent in a specific project.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentAccessMode {
    Private,
    Discover,
    Use,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentAccess {
    pub peer_id: Uuid,
    pub agent_id: Uuid,
    pub project_id: String,
    pub mode: AgentAccessMode,
}
