//! Remove the exact local MCP registration from the client's configuration.
use super::{mcp, mcp_install, user_home};
use hmesh_core::{
    ErrorCode, HarnessKind, MeshError, Result,
    agent_inventory::{MCP_INSTALL_KINDS, McpDetachPreview, McpState},
};
use jsonc_parser::cst::{CstObject, CstObjectProp, CstRootNode};
use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};
use uuid::Uuid;
use yaml_rust2::{Yaml, YamlLoader};

#[derive(Serialize)]
struct Edit {
    path: PathBuf,
    target: PathBuf,
    before: String,
    after: String,
}

pub async fn disconnect_mcp(
    node: &Path,
    harness: HarnessKind,
    profile_id: Option<Uuid>,
    confirm: Option<&str>,
) -> Result<McpDetachPreview> {
    let node = node.to_owned();
    let confirm = confirm.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        let home = user_home();
        let mut edits = Vec::new();
        if let Some(profile) = mcp::profile(harness, home.as_deref()) {
            let owned = |entry: &Value| matches_binding(entry, &node, home.as_deref(), profile_id);
            if matches!(profile.format, mcp::Format::OpenCode)
                && let Ok(content) = std::env::var("OPENCODE_CONFIG_CONTENT")
                && profile
                    .format
                    .entry(&content)
                    .ok()
                    .flatten()
                    .is_some_and(|entry| owned(&entry))
            {
                return Err(MeshError::input(
                    "remove the HarnessMesh entry from OPENCODE_CONFIG_CONTENT before detaching",
                ));
            }
            for path in profile.sources {
                let Some(before) = mcp::bounded_config(&path).map_err(|_| invalid())? else {
                    continue;
                };
                let Some(entry) = profile.format.entry(&before).map_err(|_| invalid())? else {
                    continue;
                };
                if !owned(&entry) {
                    continue;
                }
                let target = mcp_install::resolved_file(&path)?;
                if edits.iter().any(|edit: &Edit| edit.target == target) {
                    continue;
                }
                let after = remove_entry(profile.format, &before, &entry).ok_or_else(invalid)?;
                let after = if harness.as_str() == "codex"
                    && let Some(id) = profile_id
                {
                    super::codex_notify::restore(
                        &after,
                        &node,
                        id,
                        mcp::uuid_arg(&entry, "--installation"),
                    )?
                } else {
                    after
                };
                if profile
                    .format
                    .entry(&after)
                    .map_err(|_| invalid())?
                    .is_some()
                {
                    return Err(invalid());
                }
                edits.push(Edit {
                    path,
                    target,
                    before,
                    after,
                });
            }
        }
        let challenge = hmesh_security::sha256_hex(
            &serde_json::to_vec(&("native-mcp-detach-v1", &node, harness, profile_id, &edits))
                .map_err(|_| MeshError::input("cannot fingerprint native configuration"))?,
        );
        if let Some(confirm) = confirm {
            if confirm != challenge {
                return Err(MeshError::new(
                    ErrorCode::TaskConflict,
                    "native MCP configuration changed; preview again",
                ));
            }
            for edit in &edits {
                mcp_install::write_config(
                    &edit.path,
                    &edit.target,
                    Some(&edit.before),
                    &edit.after,
                )?;
            }
        }
        Ok(McpDetachPreview {
            paths: edits.into_iter().map(|edit| edit.path).collect(),
            confirm: challenge,
        })
    })
    .await
    .map_err(|_| MeshError::input("native configuration work did not complete"))?
}

fn matches_binding(entry: &Value, node: &Path, home: Option<&Path>, id: Option<Uuid>) -> bool {
    mcp::configured_profile_id(entry) == id
        && mcp::stdio_target(entry, node, home, None) == McpState::Configured
}

/// Old entries for this node, including disabled entries. They have no scoped
/// profile to enumerate from the store.
pub async fn legacy_mcp_clients(node: &Path) -> Result<Vec<HarnessKind>> {
    let node = node.to_owned();
    tokio::task::spawn_blocking(move || {
        let home = user_home();
        MCP_INSTALL_KINDS
            .iter()
            .filter_map(|kind| HarnessKind::find(hmesh_core::agents::CATALOG, kind))
            .filter(|kind| {
                mcp::profile(*kind, home.as_deref()).is_some_and(|profile| {
                    profile.sources.iter().any(|path| {
                        mcp::bounded_config(path)
                            .ok()
                            .flatten()
                            .and_then(|text| profile.format.entry(&text).ok().flatten())
                            .is_some_and(|entry| {
                                matches_binding(&entry, &node, home.as_deref(), None)
                            })
                    })
                })
            })
            .collect()
    })
    .await
    .map_err(|_| MeshError::input("native configuration work did not complete"))
}

fn invalid() -> MeshError {
    MeshError::input("could not safely isolate the HarnessMesh MCP entry in native configuration")
}

pub(super) fn remove_entry(format: mcp::Format, before: &str, entry: &Value) -> Option<String> {
    let text = before.strip_prefix('\u{FEFF}').unwrap_or(before);
    let removed = match format {
        mcp::Format::Json => remove_json(text, &["mcpServers"], entry)?,
        mcp::Format::OpenCode => remove_json(text, &["mcp"], entry)
            .or_else(|| remove_json(text, &["mcp", "servers"], entry))?,
        mcp::Format::Toml => remove_toml(text)?,
        mcp::Format::Dsh => remove_dsh(text, entry)?,
    };
    Some(format!("{}{removed}", &before[..before.len() - text.len()]))
}

fn property(object: &CstObject, name: &str) -> Option<CstObjectProp> {
    let mut matches = object
        .properties()
        .into_iter()
        .filter(|property| property.decoded_name().as_deref() == Some(name));
    let target = matches.next()?;
    matches.next().is_none().then_some(target)
}

fn remove_json(text: &str, parents: &[&str], entry: &Value) -> Option<String> {
    let root = CstRootNode::parse(text, &Default::default()).ok()?;
    let mut object = root.object_value()?;
    for parent in parents {
        object = property(&object, parent)?.object_value()?;
    }
    let server = property(&object, "harnessmesh")?;
    let value: Value =
        jsonc_parser::parse_to_serde_value(&server.value()?.to_string(), &Default::default())
            .ok()?;
    if &value != entry {
        return None;
    }
    server.remove();
    Some(root.to_string())
}

fn remove_toml(text: &str) -> Option<String> {
    let mut expected = toml::from_str::<toml::Table>(text).ok()?;
    expected
        .get_mut("mcp_servers")?
        .as_table_mut()?
        .remove("harnessmesh")?;
    let mut headers = Vec::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let header = line.split('#').next()?.trim();
        if let Some(key) = header.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            let owned = [
                "mcp_servers.harnessmesh",
                "mcp_servers.\"harnessmesh\"",
                "mcp_servers.'harnessmesh'",
            ]
            .into_iter()
            .any(|name| {
                key == name
                    || key
                        .strip_prefix(name)
                        .is_some_and(|rest| rest.starts_with('.'))
            });
            headers.push((offset, owned));
        }
        offset += line.len();
    }
    let mut after = text.to_owned();
    for (i, (start, owned)) in headers.iter().enumerate().rev() {
        if *owned {
            let end = headers.get(i + 1).map_or(text.len(), |next| next.0);
            after.replace_range(*start..definition_end(text, *start, end), "");
        }
    }
    let actual = toml::from_str::<toml::Table>(&after).ok()?;
    if !actual.contains_key("mcp_servers")
        && expected
            .get("mcp_servers")
            .and_then(toml::Value::as_table)
            .is_some_and(toml::Table::is_empty)
    {
        expected.remove("mcp_servers");
    }
    (expected == actual).then_some(after)
}

fn definition_end(text: &str, start: usize, end: usize) -> usize {
    let definition = &text[start..end];
    let keep = definition
        .split_inclusive('\n')
        .rev()
        .take_while(|line| line.trim().is_empty() || line.trim_start().starts_with('#'))
        .map(str::len)
        .sum::<usize>();
    end - keep
}

fn remove_dsh(text: &str, entry: &Value) -> Option<String> {
    let documents = YamlLoader::load_from_str(text).ok()?;
    let [Yaml::Array(rows)] = documents.as_slice() else {
        return None;
    };
    let mut matches = rows.iter().enumerate().filter(|(_, row)| {
        if let Some(insert) = row["insert"].as_vec() {
            row.as_hash().is_some_and(|mapping| mapping.len() == 1)
                && insert.len() == 1
                && mcp::dsh_server(&insert[0]).as_ref() == Some(entry)
        } else {
            mcp::dsh_server(row).as_ref() == Some(entry)
                && row["config"]["serverName"].as_str() == Some("harnessmesh")
        }
    });
    let index = matches.next()?.0;
    if matches.next().is_some() {
        return None;
    }
    let mut offset = 0;
    let mut starts = Vec::new();
    let mut end = text.len();
    for line in text.split_inclusive('\n') {
        if line
            .strip_prefix('-')
            .is_some_and(|rest| rest.starts_with(char::is_whitespace) || rest.is_empty())
        {
            starts.push(offset);
        } else if line
            .strip_prefix("...")
            .is_some_and(|rest| rest.trim().is_empty() || rest.trim_start().starts_with('#'))
        {
            end = offset;
            break;
        }
        offset += line.len();
    }
    if starts.len() != rows.len() {
        return None;
    }
    let start = starts[index];
    let end = definition_end(text, start, starts.get(index + 1).copied().unwrap_or(end));
    let mut after = text.to_owned();
    let empty = if text.contains("\r\n") {
        "[]\r\n"
    } else {
        "[]\n"
    };
    after.replace_range(start..end, if rows.len() == 1 { empty } else { "" });
    let mut expected = rows.clone();
    expected.remove(index);
    (YamlLoader::load_from_str(&after).ok()? == [Yaml::Array(expected)]).then_some(after)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_detach_matches_only_a_local_unscoped_command() {
        let node = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        let mut entry = serde_json::json!({
            "command":"hmesh","args":["--data-dir",node.path(),"mcp"],"enabled":false
        });
        assert!(matches_binding(&entry, node.path(), None, None));
        assert!(!matches_binding(&entry, other.path(), None, None));
        assert!(!matches_binding(&entry, node.path(), None, Some(id)));
        entry["args"] = serde_json::json!(["--data-dir", node.path(), "mcp", "--profile", id]);
        assert!(matches_binding(&entry, node.path(), None, Some(id)));
        assert!(!matches_binding(&entry, node.path(), None, None));
    }

    #[test]
    fn removes_only_the_native_service_in_each_format() {
        let cases = [
            (
                mcp::Format::Json,
                "\u{feff}{\"mcpServers\":{\"harnessmesh\":{\"command\":\"hmesh\"},\"other\":{\"command\":\"keep-me\"}}}",
                "keep-me",
            ),
            (
                mcp::Format::OpenCode,
                "{\r\n  // unrelated configuration\r\n  \"mcp\": {\"servers\": {\r\n    \"harnessmesh\": {\"command\":[\"hmesh\"]},\r\n    \"other\":{\"command\":[\"keep-me\"]},\r\n  }},\r\n}",
                "// unrelated configuration\r\n",
            ),
            (
                mcp::Format::Toml,
                "[mcp_servers.harnessmesh]\ncommand = \"hmesh\"\n[mcp_servers.harnessmesh.env]\nKEY = \"test\"\n\n# keep this comment\n[mcp_servers.other]\ncommand = \"keep-me\"\n",
                "# keep this comment\n[mcp_servers.other]\ncommand = \"keep-me\"",
            ),
            (
                mcp::Format::Dsh,
                "---\n- insert:\n    - id: mcp-harnessmesh\n      name: '@deepseek-ai/dsh-mcp-client'\n      config:\n        serverName: harnessmesh\n        command: hmesh\n# Keep this DSH service\n- id: other\n  config:\n    value: !!js process.env.KEEP_ME\n...\n",
                "# Keep this DSH service\n- id: other\n  config:\n    value: !!js process.env.KEEP_ME\n",
            ),
        ];
        for (format, before, keep) in cases {
            let entry = format.entry(before).unwrap().unwrap();
            let after = remove_entry(format, before, &entry).unwrap();
            assert!(after.contains(keep));
            assert!(!after.contains("harnessmesh"));
            assert!(format.entry(&after).unwrap().is_none());
            assert_eq!(
                after.starts_with('\u{feff}'),
                before.starts_with('\u{feff}')
            );
        }
    }

    #[test]
    fn ambiguous_configuration_is_left_for_manual_review() {
        let before = r#"{"mcpServers":{"harnessmesh":{"command":"other"},"harnessmesh":{"command":"hmesh"}}}"#;
        let entry = mcp::Format::Json.entry(before).unwrap().unwrap();
        assert!(remove_entry(mcp::Format::Json, before, &entry).is_none());
    }
}
