//! Owner-reviewed test commands and the sealed evidence from an actual attempt.
use crate::{
    MeshError, Result,
    executor_capability::{ToolchainEvidence, ToolchainProbe},
    validate_name,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

pub const EVIDENCE_PATH: &str = "out/hmesh-test-evidence.json";
pub const MAX_CHECKER_BYTES: u64 = 1024 * 1024;
pub const MAX_REPORT_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecipeRef {
    pub recipe_id: String,
    pub revision: u32,
}

impl RecipeRef {
    pub fn validate(&self) -> Result<()> {
        validate_name(&self.recipe_id)?;
        if !(1..=10_000).contains(&self.revision) {
            return Err(MeshError::input("test recipe revision must be 1..10000"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecipeCard {
    pub reference: RecipeRef,
    pub agent_id: Uuid,
    pub project_id: String,
    pub checker_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestRecipe {
    pub card: RecipeCard,
    pub runner: PathBuf,
    pub checker: PathBuf,
    #[serde(default)]
    pub runner_args: Vec<String>,
    #[serde(default)]
    pub checker_args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolchain_probe: Option<ToolchainProbe>,
}

impl TestRecipe {
    pub fn validate(&self) -> Result<()> {
        self.card.reference.validate()?;
        if let Some(probe) = &self.toolchain_probe {
            probe.validate()?;
        }
        validate_name(&self.card.project_id)?;
        if self.card.agent_id.is_nil()
            || !self.runner.is_absolute()
            || !self.checker.is_absolute()
            || self.card.checker_sha256.len() != 64
            || !self
                .card
                .checker_sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(MeshError::input(
                "test recipe requires a target Agent, absolute runner and checker paths, and a lowercase SHA-256",
            ));
        }
        if self.runner_args.len() + self.checker_args.len() > 32
            || self
                .runner_args
                .iter()
                .chain(&self.checker_args)
                .any(|arg| arg.len() > 1024 || arg.contains('\0'))
        {
            return Err(MeshError::input(
                "test recipe arguments exceed local bounds",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecipeGrant {
    pub peer: Uuid,
    pub recipe: RecipeRef,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestVerdict {
    Passed,
    Failed,
    NoTests,
    InvalidReport,
    OutputLimit,
    TimedOut,
    Cancelled,
    Interrupted,
    Revoked,
    ProcessUnknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestCounts {
    pub total: u32,
    pub failed: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestEvidence {
    pub recipe: RecipeCard,
    pub task_id: Uuid,
    pub attempt_id: Uuid,
    pub executed_commit: String,
    pub input_patch_sha256: Option<String>,
    pub exit_code: Option<i32>,
    pub verdict: TestVerdict,
    pub tests: Option<TestCounts>,
    pub failures: Vec<String>,
    pub captured_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolchain: Option<ToolchainEvidence>,
}

pub const DELIVERY_OBSERVATION: &str = "test-delivery-observation-v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestProcessExit {
    /// The child was reaped. Signals may leave the numeric exit code unknown.
    pub exit_code: Option<i32>,
    pub observed_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestSealState {
    AwaitingSeal,
    StorageUnavailable,
    Sealed,
    SealFailed,
    SealInterrupted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestDelivery {
    pub attempt_id: Uuid,
    pub process_exit: Option<TestProcessExit>,
    pub state: TestSealState,
    pub seal_failed_at: Option<i64>,
}
