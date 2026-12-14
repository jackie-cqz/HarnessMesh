//! Passive local configuration discovery and model-free ACP initialization.
mod codex_notify;
mod mcp;
mod mcp_detach;
mod mcp_install;

pub use codex_notify::enable_codex_notifications;
pub use mcp::diagnostic_binding;
pub use mcp_detach::{disconnect_mcp, legacy_mcp_clients};
pub use mcp_install::{NativeMcpBinding, connect_mcp};

use hmesh_core::{
    AgentConfig, ProbeReport,
    agent_inventory::{AcpState, AgentInventoryEntry, Registration},
    agents::{CATALOG, DetectedAgent, HarnessKind},
};
use serde_json::json;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

pub struct Candidate {
    pub entry: AgentInventoryEntry,
    pub adapter: Option<DetectedAgent>,
    pub probe: Option<ProbeReport>,
}

impl Candidate {
    pub fn config(
        &self,
        root: &Path,
        project_id: &str,
        node_name: &str,
    ) -> anyhow::Result<AgentConfig> {
        let adapter = self
            .adapter
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("ACP entry is missing"))?;
        let short = &self.entry.profile_id[..12];
        let kind = self
            .entry
            .harness
            .spec()
            .setup_name
            .unwrap_or(self.entry.harness.as_str());
        let mut name = format!("{node_name}-{kind}");
        if name.len() > 128 {
            name = format!("{kind}-{short}");
        }
        Ok(serde_json::from_value(json!({
            "agent": {"name":name,"harness":self.entry.harness,"project_id":project_id},
            "project":{"root":root,"allowed_tools":["read","write","edit"]},
            "adapter":{"executable":adapter.executable,"node_executable":adapter.node,"args":adapter.harness.spec().args}
        }))?)
    }

    pub async fn observe(mut self) -> Self {
        let Some(adapter) = self.adapter.as_ref() else {
            return self;
        };
        if self.entry.product_path.is_none() && self.entry.separate_adapter {
            self.entry.acp = AcpState::ProductMissing;
            return self;
        }
        match observe_acp(adapter).await {
            Ok((mut report, capabilities)) => {
                self.entry.acp = if report.version_supported {
                    AcpState::InitializePassed
                } else if report.protocol_probe.starts_with("acp_protocol_") {
                    AcpState::ProtocolUnsupported
                } else {
                    AcpState::ProbeFailed
                };
                // Agent-controlled initialize text is never kept as an inventory diagnostic.
                report.version = report.version.filter(|value| {
                    value.len() <= 32
                        && !value.is_empty()
                        && value
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'+'))
                });
                report.unavailable_reason = Some("Automatic ACP check only initialized the adapter; no managed run has been verified".into());
                self.entry.acp_version = report.version.clone();
                self.entry.capabilities = capabilities;
                self.probe = Some(report);
            }
            Err(_) => self.entry.acp = AcpState::ProbeFailed,
        }
        self
    }
}

async fn observe_acp(
    adapter: &DetectedAgent,
) -> anyhow::Result<(ProbeReport, hmesh_core::agent_inventory::AgentCapabilities)> {
    let cwd = tempfile::tempdir()?;
    let resolved = hmesh_adapters::resolve_executable_with_node(
        adapter.harness,
        &adapter.executable,
        adapter.node.as_deref(),
    )?;
    let mut command = resolved.command();
    command
        .args(adapter.harness.spec().args)
        .current_dir(cwd.path());
    quiet_agent_env(&mut command, cwd.path());
    hmesh_adapters::probe_command_details(command).await
}

fn quiet_agent_env(command: &mut tokio::process::Command, home: &Path) {
    command.env_clear();
    for key in [
        "PATH",
        "SYSTEMROOT",
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "TMPDIR",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    for key in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "PI_CODING_AGENT_DIR",
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
        "DSH_HOME",
    ] {
        command.env(key, home);
    }
    command
        .env("PI_OFFLINE", "1")
        .env("OPENCODE_DISABLE_AUTOUPDATE", "true")
        .env("OPENCODE_DISABLE_MODELS_FETCH", "true")
        .env("DSH_TELEMETRY_DISABLED", "1");
}

pub fn discover(data_dir: &Path) -> Vec<Candidate> {
    discover_matching(data_dir, None)
}

pub fn selected(data_dir: &Path, harness: HarnessKind) -> Option<Candidate> {
    discover_matching(data_dir, Some(harness)).pop()
}

pub fn native_configuration_key(harness: HarnessKind) -> Option<String> {
    let profile = mcp::profile(harness, user_home().as_deref())?;
    Some(configuration_key(harness, &profile.identity))
}

fn configuration_key(harness: HarnessKind, identity: &Path) -> String {
    let canonical = identity.ancestors().find_map(|parent| {
        let root = std::fs::canonicalize(parent).ok()?;
        let suffix = identity.strip_prefix(parent).ok()?;
        Some(if suffix.as_os_str().is_empty() {
            root
        } else {
            root.join(suffix)
        })
    });
    hmesh_security::sha256_hex(
        format!(
            "{}\n{}",
            harness.as_str(),
            canonical.as_deref().unwrap_or(identity).display()
        )
        .as_bytes(),
    )
}

fn discover_matching(data_dir: &Path, selected: Option<HarnessKind>) -> Vec<Candidate> {
    let search = std::env::var_os("PATH");
    let selected_catalog = selected.map(|harness| [harness.spec()]);
    let catalog = selected_catalog
        .as_ref()
        .map_or(CATALOG, |specs| &specs[..]);
    let installed = crate::agent_install::detect_in(data_dir, catalog, search.clone());
    let home = user_home();
    catalog
        .iter()
        .filter(|spec| spec.command.is_some())
        .map(|spec| {
            let harness = HarnessKind::of(spec);
            let adapter = installed
                .iter()
                .find(|adapter| adapter.harness == harness)
                .cloned();
            let product_command = match harness.as_str() {
                "claude-code" => Some("claude"),
                "codex" => Some("codex"),
                "pi" => Some("pi"),
                _ => spec
                    .install
                    .and_then(|install| install.needs)
                    .map(|needs| needs.command),
            };
            let product_path = match product_command {
                Some(name) => on_path(name, search.as_deref()),
                None => adapter.as_ref().map(|value| value.executable.clone()),
            };
            let profile = mcp::profile(harness, home.as_deref());
            let (mcp, mcp_config, native_profile_id, mcp_installation) = profile.as_ref().map_or(
                (
                    hmesh_core::agent_inventory::McpState::Manual,
                    None,
                    None,
                    None,
                ),
                |profile| profile.evidence(data_dir, home.as_deref(), search.as_deref()),
            );
            let identity = profile
                .as_ref()
                .map(|profile| profile.identity.as_path())
                .or(home.as_deref())
                .unwrap_or(data_dir);
            let profile_id = configuration_key(harness, identity);
            Candidate {
                entry: AgentInventoryEntry {
                    profile_id,
                    native_profile_id,
                    mcp_installation,
                    harness,
                    product_path,
                    adapter_path: adapter.as_ref().map(|value| value.executable.clone()),
                    separate_adapter: product_command.is_some(),
                    acp: AcpState::NotInstalled,
                    acp_version: None,
                    mcp,
                    mcp_config,
                    capabilities: Default::default(),
                    registration: Registration::NotRegistered,
                    agent_id: None,
                    project_id: None,
                    login: None,
                    managed_run: None,
                },
                adapter,
                probe: None,
            }
        })
        .collect()
}

pub fn user_home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn on_path(command: &str, search: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let search = OsString::from(search?);
    let suffixes: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ""]
    } else {
        &[""]
    };
    std::env::split_paths(&search)
        .filter(|path| path.is_absolute())
        .flat_map(|dir| {
            suffixes
                .iter()
                .map(move |suffix| dir.join(format!("{command}{suffix}")))
        })
        .find(|path| path.is_file())
}
