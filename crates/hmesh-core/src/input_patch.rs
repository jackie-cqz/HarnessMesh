//! A frozen Git input is a constraint on one already registered execution target.
use crate::{MeshError, Result, TaskSubmit, git_version::is_full_commit};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::PathBuf};
use uuid::Uuid;

pub const WORKSPACE_RETURN_FEATURE: &str = "workspace-return-v1";
pub const MAX_BYTES: usize = 4 * 1024 * 1024;
pub const CHUNK_BYTES: usize = 64 * 1024;
pub const MAX_PATHS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputPatch {
    pub base_commit: String,
    pub paths: Vec<String>,
    pub sha256: String,
    pub size_bytes: usize,
}

impl InputPatch {
    pub fn validate(&self) -> Result<()> {
        validate_paths(&self.paths)?;
        if !is_full_commit(&self.base_commit)
            || !(1..=MAX_BYTES).contains(&self.size_bytes)
            || self.sha256.len() != 64
            || !self
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(MeshError::input(
                "invalid Git input commit, size, or SHA-256",
            ));
        }
        Ok(())
    }
}

pub fn validate_paths(paths: &[String]) -> Result<()> {
    let mut seen = BTreeSet::new();
    if paths.is_empty()
        || paths.len() > MAX_PATHS
        || paths.iter().any(|path| {
            path.len() > 512
                || !seen.insert(path.to_ascii_lowercase())
                || !path.split('/').all(portable_component)
        })
    {
        return Err(MeshError::input(
            "Git input requires 1..32 distinct portable tracked file paths",
        ));
    }
    Ok(())
}

fn portable_component(component: &str) -> bool {
    if component.is_empty()
        || component.len() > 128
        || component.ends_with(['.', ' '])
        || !component
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._- ".contains(&b))
    {
        return false;
    }
    let lower = component.to_ascii_lowercase();
    let stem = lower.split('.').next().unwrap_or_default().trim_end();
    lower != ".git"
        && lower != ".gitattributes"
        && !matches!(stem, "con" | "prn" | "aux" | "nul")
        && !["com", "lpt"].iter().any(|prefix| {
            stem.strip_prefix(prefix)
                .is_some_and(|n| n.len() == 1 && n.bytes().all(|b| b.is_ascii_digit()))
        })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchBinding {
    pub task_id: Uuid,
    pub agent_id: Uuid,
    pub project_id: String,
    pub patch: InputPatch,
}

impl PatchBinding {
    pub fn for_task(task: &TaskSubmit) -> Option<Self> {
        task.input_patch.as_ref().map(|patch| Self {
            task_id: task.task_id,
            agent_id: task.target_agent_id,
            project_id: task.project_id.clone(),
            patch: patch.clone(),
        })
    }
}

/// Details reviewed on the source machine. This metadata never travels with
/// the peer request. Only the frozen patch manifest crosses that boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutboundInputScope {
    pub request_id: Uuid,
    pub sender_node_id: Uuid,
    pub target_node_id: Uuid,
    pub target_fingerprint: String,
    pub source_agent_id: Uuid,
    pub source_project_id: String,
    pub source_root: PathBuf,
    pub binding: PatchBinding,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchImport {
    pub peer: Uuid,
    pub agent: Uuid,
    pub project: String,
}
