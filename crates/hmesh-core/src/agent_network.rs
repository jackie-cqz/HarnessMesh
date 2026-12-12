//! Read-only discovery and executor-issued selection for private Agent networks.
use crate::executor_capability::ToolchainRequirement;
use crate::native_delegation::{DelegationKind, OriginAuthorization};
use crate::{GitVersionRequirement, HarnessKind, MeshError, Result, TaskSubmit, test_recipe};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const FEATURE: &str = "agent-network-v1";
pub const DIRECTORY_TTL_SECONDS: i64 = 15;
pub const SELECTION_TTL_SECONDS: i64 = 300;
pub const TEST_EVIDENCE_KIND: &str = "test-evidence";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateOperation {
    Test,
    Session,
}

impl CandidateOperation {
    pub fn delegation_kind(self) -> DelegationKind {
        match self {
            Self::Test => DelegationKind::Task,
            Self::Session => DelegationKind::Session,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecipeRequirement {
    pub key: String,
    pub revision: u32,
}

impl RecipeRequirement {
    pub fn reference(&self) -> test_recipe::RecipeRef {
        test_recipe::RecipeRef {
            recipe_id: self.key.clone(),
            revision: self.revision,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateRequirements {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolchain: Option<ToolchainRequirement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe: Option<RecipeRequirement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateQuery {
    pub operation: CandidateOperation,
    pub project_ref: String,
    #[serde(default)]
    pub requirements: CandidateRequirements,
}

impl CandidateQuery {
    pub fn validate(&self) -> Result<()> {
        crate::projects::validate_project_id(&self.project_ref)?;
        let r = &self.requirements;
        if let Some(os) = &r.os {
            crate::validate_name(os)?;
        }
        match self.operation {
            CandidateOperation::Session => {
                if r.git_commit.is_some()
                    || r.recipe.is_some()
                    || r.toolchain.is_some()
                    || r.artifact_kind.is_some()
                {
                    return Err(MeshError::input(
                        "session discovery only supports the OS requirement",
                    ));
                }
            }
            CandidateOperation::Test => {
                let (Some(commit), Some(recipe), Some(TEST_EVIDENCE_KIND)) =
                    (&r.git_commit, &r.recipe, r.artifact_kind.as_deref())
                else {
                    return Err(MeshError::input(
                        "test discovery requires a pinned Git commit, recipe revision, and test-evidence artifact",
                    ));
                };
                GitVersionRequirement::Pinned {
                    commit: commit.clone(),
                }
                .validate()?;
                recipe.reference().validate()?;
                if let Some(toolchain) = &r.toolchain {
                    toolchain.validate()?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Publication {
    pub epoch: Uuid,
    pub revision: u64,
}

/// An executor seals these observations for one target and issuing audience.
/// This lease is only for first admission. Every write still checks current
/// policy; replays, approvals and execution have their own existing guards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateSelection {
    pub node_id: Uuid,
    pub agent_id: Uuid,
    pub project_id: String,
    pub query: CandidateQuery,
    pub sender_node_id: Uuid,
    pub origin: Option<OriginAuthorization>,
    pub publication: Publication,
    pub expires_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolchain_sha256: Option<String>,
    pub seal: String,
}

impl CandidateSelection {
    pub fn validate_task_shape(&self, task: &TaskSubmit) -> Result<()> {
        self.query.validate()?;
        let r = &self.query.requirements;
        let aligns = self.query.operation == CandidateOperation::Test
            && task.target_agent_id == self.agent_id
            && task.project_id == self.project_id
            && task.requires_approval
            && task.inputs.is_empty()
            && task.expected_tools.is_none()
            && task.source_session_id.is_none()
            && task.acceptance_contract.is_none()
            && task.replaces_request_id.is_none()
            && match (r.toolchain.as_ref(), self.toolchain_sha256.as_deref()) {
                (None, None) => true,
                (Some(_), Some(digest)) => {
                    digest.len() == 64
                        && digest.bytes().all(|byte| {
                            byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
                        })
                }
                _ => false,
            }
            && r.recipe
                .as_ref()
                .is_some_and(|recipe| task.test_recipe.as_ref() == Some(&recipe.reference()))
            && matches!(
                &task.git_version,
                Some(GitVersionRequirement::Pinned { commit })
                    if r.git_commit.as_ref().is_some_and(|required| commit.eq_ignore_ascii_case(required))
            )
            && task.expected_artifacts.as_deref().is_some_and(|artifacts| {
                matches!(artifacts, [path] if path == std::path::Path::new(test_recipe::EVIDENCE_PATH))
            });
        if aligns {
            Ok(())
        } else {
            Err(MeshError::input(
                "a selected task must use its bound Agent, project, pinned commit, recipe, local approval and fixed evidence only",
            ))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateCheck {
    pub code: String,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint_sha256: Option<String>,
}

impl CandidateCheck {
    pub fn new(code: impl Into<String>, passed: bool) -> Self {
        Self {
            code: code.into(),
            passed,
            observed_at: None,
            fingerprint_sha256: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateState {
    Ready,
    Queued,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateActionOwner {
    Caller,
    ExecutionOwner,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub node_id: Uuid,
    pub agent_id: Uuid,
    pub agent_ref: String,
    pub project_id: String,
    pub name: String,
    pub harness: HarnessKind,
    pub state: CandidateState,
    pub requires_approval: bool,
    pub checks: Vec<CandidateCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<CandidateActionOwner>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<CandidateSelection>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateNodeStatus {
    Available,
    Hidden,
    Unknown,
    Unreachable,
    Stale,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateNode {
    pub node_id: Uuid,
    pub status: CandidateNodeStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publication: Option<Publication>,
    pub candidates: Vec<Candidate>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateReply {
    pub nodes: Vec<CandidateNode>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_test_restricts_commit_recipe_and_output_surface() {
        let commit = "abcd1234".repeat(5);
        let agent = Uuid::new_v4();
        let project = "registered-project";
        let recipe = RecipeRequirement {
            key: "registered-recipe".into(),
            revision: 7,
        };
        let mut selection = CandidateSelection {
            node_id: Uuid::new_v4(),
            agent_id: agent,
            project_id: project.into(),
            query: CandidateQuery {
                operation: CandidateOperation::Test,
                project_ref: "logical-project".into(),
                requirements: CandidateRequirements {
                    os: Some("windows".into()),
                    toolchain: Some(ToolchainRequirement {
                        key: "windows-sdk".into(),
                        version: "10.0.26100".into(),
                    }),
                    git_commit: Some(commit.clone()),
                    recipe: Some(recipe.clone()),
                    artifact_kind: Some(TEST_EVIDENCE_KIND.into()),
                },
            },
            sender_node_id: Uuid::new_v4(),
            origin: None,
            publication: Publication {
                epoch: Uuid::new_v4(),
                revision: 1,
            },
            expires_at: 0,
            toolchain_sha256: Some("ab".repeat(32)),
            seal: String::new(),
        };
        let mut task = TaskSubmit::new(agent, project, "run the fixed recipe");
        task.git_version = Some(GitVersionRequirement::Pinned { commit });
        task.test_recipe = Some(recipe.reference());
        task.requires_approval = true;
        task.expected_artifacts = Some(vec![test_recipe::EVIDENCE_PATH.into()]);
        selection.validate_task_shape(&task).unwrap();

        let mut extra_output = task.clone();
        extra_output
            .expected_artifacts
            .as_mut()
            .unwrap()
            .push("private.txt".into());
        assert!(selection.validate_task_shape(&extra_output).is_err());
        let mut changed_recipe = task.clone();
        changed_recipe.test_recipe.as_mut().unwrap().revision += 1;
        assert!(selection.validate_task_shape(&changed_recipe).is_err());
        let mut changed_project = task.clone();
        changed_project.project_id = "other-project".into();
        assert!(selection.validate_task_shape(&changed_project).is_err());
        selection.toolchain_sha256 = None;
        assert!(selection.validate_task_shape(&task).is_err());
    }
}
