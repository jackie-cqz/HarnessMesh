//! Fixed capability checks are restrictions on a selected task.
use crate::{MeshError, Result, agent_network::CandidateSelection};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const FEATURE: &str = "agent-network-task-v1";
const WINDOWS_SDK: &str = "windows-sdk";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolchainRequirement {
    pub key: String,
    pub version: String,
}

impl ToolchainRequirement {
    /// A three-component SDK version is shorthand for a zero fourth component.
    pub fn windows_sdk_version(&self) -> Result<String> {
        if self.key != WINDOWS_SDK || !self.version.starts_with("10.0.") {
            return Err(MeshError::input(
                "expected a Windows SDK 10.0 toolchain version",
            ));
        }
        let parts = self.version.split('.').collect::<Vec<_>>();
        if !(3..=4).contains(&parts.len())
            || parts.iter().any(|part| {
                part.parse::<u16>()
                    .ok()
                    .is_none_or(|value| value.to_string() != *part)
            })
        {
            return Err(MeshError::input(
                "Windows SDK version must have three or four numeric components",
            ));
        }
        Ok(if parts.len() == 3 {
            format!("{}.0", self.version)
        } else {
            self.version.clone()
        })
    }

    pub fn validate(&self) -> Result<()> {
        self.windows_sdk_version().map(|_| ())
    }
}

/// Local owner registration on a fixed recipe. The SDK root is never published.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolchainProbe {
    pub key: String,
    pub version: String,
    pub sdk_root: PathBuf,
}

impl ToolchainProbe {
    pub fn validate(&self) -> Result<()> {
        self.requirement().validate()?;
        if !self.sdk_root.is_absolute() {
            return Err(MeshError::input(
                "Windows SDK probe requires an absolute local SDK root",
            ));
        }
        Ok(())
    }

    pub fn requirement(&self) -> ToolchainRequirement {
        ToolchainRequirement {
            key: self.key.clone(),
            version: self.version.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkTaskContract {
    pub selection: CandidateSelection,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolchainEvidence {
    pub key: String,
    pub version: String,
    pub target_arch: String,
    pub fingerprint_sha256: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdk_versions_have_a_single_path_safe_representation() {
        let mut requirement = ToolchainRequirement {
            key: "windows-sdk".into(),
            version: "10.0.26100".into(),
        };
        assert_eq!(requirement.windows_sdk_version().unwrap(), "10.0.26100.0");
        for version in [
            "10.0.26100.0/../x",
            "10.0.26100.01",
            "10.0.+26100",
            "10.0.66100",
            "10.0",
            "11.0.26100",
        ] {
            requirement.version = version.into();
            assert!(requirement.validate().is_err(), "{version}");
        }
        requirement.version = "10.0.26100".into();
        requirement.key = "owner-provided-command".into();
        assert!(requirement.validate().is_err());
    }
}
