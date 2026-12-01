//! Provider profiles for Kimi Code CLI and MiniMax Code. Each registration
//! keeps its own stable data root so ACP can still find earlier sessions.
use super::{AgentService, Protocol, write_private};
use crate::prepare::native_path;
use anyhow::{Context, Result};
use hmesh_core::HarnessKind;
use hmesh_core::service::{MODE_AGENT_LOGIN, MODE_CUSTOM};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Map, Value, json};
use std::path::Path;
use tokio::process::Command;
use uuid::Uuid;

pub(super) fn official(harness: HarnessKind) -> (Protocol, &'static str) {
    match harness {
        HarnessKind::Kimi => (Protocol::OpenAi, "https://api.moonshot.ai/v1"),
        HarnessKind::Minimax => (Protocol::Anthropic, "https://api.minimax.io/anthropic"),
        _ => unreachable!("only Kimi and MiniMax use these profiles"),
    }
}

fn route(service: &AgentService, harness: HarnessKind) -> Result<(Protocol, &str)> {
    if service.mode == MODE_CUSTOM {
        Ok((
            service.custom_protocol(harness)?,
            service
                .base_url
                .as_deref()
                .context("missing provider address")?,
        ))
    } else {
        Ok(official(harness))
    }
}

// Both CLIs may reload config.yaml/config.toml while an older session is
// still running. A key reference tied to the origin prevents that process
// from using its original credential with a replacement endpoint.
pub(super) fn credential_variable(service: &AgentService, harness: HarnessKind) -> Result<String> {
    let (_, address) = route(service, harness)?;
    Ok(format!(
        "HMESH_PROVIDER_KEY_{}",
        hmesh_security::sha256_hex(address.as_bytes()).to_ascii_uppercase()
    ))
}

// MiniMax ACP's modelConfigValue uses JavaScript encodeURIComponent.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

pub(super) fn model_value(harness: HarnessKind, model: &str) -> String {
    if harness == HarnessKind::Minimax {
        // The runtime reports the default custom model variant as an empty
        // string. ACP encodes that explicitly as `:v:`.
        format!(
            "m:custom_provider%3Ahmesh:{}:v:",
            utf8_percent_encode(model, URI_COMPONENT)
        )
    } else {
        format!("hmesh/{model}")
    }
}

pub(crate) fn configure(
    command: &mut Command,
    data_dir: &Path,
    agent: Uuid,
    harness: HarnessKind,
    service: &AgentService,
) -> Result<()> {
    if service.mode == MODE_AGENT_LOGIN {
        return Ok(());
    }
    let (protocol, address) = route(service, harness)?;
    let key_var = credential_variable(service, harness)?;
    let model = service
        .default_model
        .as_deref()
        .context("missing provider model")?;
    let dir = native_path(&std::fs::canonicalize(data_dir)?)
        .join("agent-profiles")
        .join(agent.to_string())
        .join(harness.as_str());
    let (home_variable, file, config) = if harness == HarnessKind::Kimi {
        let api = match protocol {
            Protocol::OpenAi => "openai",
            Protocol::Responses => "openai_responses",
            Protocol::Anthropic => "anthropic",
        };
        let models: Map<String, Value> = service
            .model_list()
            .into_iter()
            .map(|id| {
                // Upstream requires a context window and defaults to 256 Ki tokens
                // when the owner specifies a new model through KIMI_MODEL_*.
                (
                    model_value(harness, &id),
                    json!({"provider":"hmesh","model":id,"max_context_size":262144}),
                )
            })
            .collect();
        let config = json!({
            "default_model":model_value(harness, model),
            "providers":{"hmesh":{"type":api,"base_url":address,"api_key_env":key_var}},
            "models":models
        });
        (
            "KIMI_CODE_HOME",
            "config.toml",
            toml::to_string(&config)?.into_bytes(),
        )
    } else {
        let api = match protocol {
            Protocol::OpenAi => "openai-completions",
            Protocol::Responses => "openai-responses",
            Protocol::Anthropic => "anthropic-messages",
        };
        let models: Map<String, Value> = service
            .model_list()
            .into_iter()
            .map(|id| (id, json!({})))
            .collect();
        let selected = format!("custom_provider:hmesh/{model}");
        let config = json!({
            "custom_provider":{"hmesh":{"name":"HarnessMesh","api":api,
                "options":{"baseURL":address,"apiKey":format!("${{{key_var}}}")},"models":models}},
            "defaultModel":selected, "defaultLightModel":selected
        });
        (
            "MINIMAX_DATA_DIR",
            "config.yaml",
            serde_json::to_vec_pretty(&config)?,
        )
    };
    let path = dir.join(file);
    write_private(&dir, &path, agent, &config)?;
    command.env(home_variable, dir);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{ManagedModels, update};
    use hmesh_core::service::{MODE_API_KEY, SetAgentService};
    use std::collections::BTreeMap;
    use std::ffi::OsStr;
    use std::fs;

    #[test]
    fn managed_routes_bind_key_references_and_match_the_acp_model_choices() {
        let root = tempfile::tempdir().unwrap();
        let agent = Uuid::new_v4();
        let model = "team/demo.v2";
        let secret = "fixture-private-value";
        for harness in [HarnessKind::Kimi, HarnessKind::Minimax] {
            let kimi = harness == HarnessKind::Kimi;
            let expected = if kimi {
                "hmesh/team/demo.v2"
            } else {
                "m:custom_provider%3Ahmesh:team%2Fdemo.v2:v:"
            };
            let mut previous_key = None;
            for mode in [MODE_API_KEY, MODE_CUSTOM] {
                let mut req = SetAgentService {
                    mode: mode.to_owned(),
                    default_model: Some(model.into()),
                    api_key: Some(secret.into()),
                    ..Default::default()
                };
                if mode == MODE_CUSTOM {
                    req.base_url = Some("https://private.test/v1".into());
                    req.protocol = Some(Protocol::Responses);
                    req.models = vec!["second".into()];
                }
                let service = update(harness, None, req).unwrap().unwrap();
                let env: BTreeMap<_, _> = service
                    .launch_env(harness, None)
                    .unwrap()
                    .into_iter()
                    .collect();
                let key = credential_variable(&service, harness).unwrap();
                assert_eq!(env[&key].as_deref(), Some(secret));
                assert_ne!(previous_key.as_ref(), Some(&key));
                previous_key = Some(key.clone());
                let allowed = ManagedModels::from_service(&service, harness).unwrap();
                assert_eq!(allowed.default, expected);
                assert!(allowed.allows(expected));
                assert!(!allowed.allows("foreign/model"));
                let mut cmd = Command::new("unused");
                configure(&mut cmd, root.path(), agent, harness, &service).unwrap();
                let home = if kimi {
                    "KIMI_CODE_HOME"
                } else {
                    "MINIMAX_DATA_DIR"
                };
                let (_, Some(dir)) = cmd
                    .as_std()
                    .get_envs()
                    .find(|(k, _)| *k == OsStr::new(home))
                    .unwrap()
                else {
                    panic!("missing profile")
                };
                let file = if kimi { "config.toml" } else { "config.yaml" };
                let bytes = fs::read_to_string(Path::new(dir).join(file)).unwrap();
                assert!(!bytes.contains(secret));
                if kimi {
                    let config: toml::Value = toml::from_str(&bytes).unwrap();
                    assert_eq!(config["default_model"].as_str(), Some(expected));
                    assert_eq!(
                        config["providers"]["hmesh"]["api_key_env"].as_str(),
                        Some(key.as_str())
                    );
                    assert_eq!(config["models"][expected]["model"].as_str(), Some(model));
                    assert_eq!(env["KIMI_MODEL_NAME"], None);
                } else {
                    let config: Value = serde_json::from_str(&bytes).unwrap();
                    assert_eq!(config["defaultModel"], "custom_provider:hmesh/team/demo.v2");
                    assert_eq!(
                        config["custom_provider"]["hmesh"]["options"]["apiKey"],
                        format!("${{{key}}}")
                    );
                }
            }
        }
    }
}
