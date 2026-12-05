//! Add one reviewed stdio entry to a native user profile.
use super::{mcp, on_path, quiet_agent_env, user_home};
use hmesh_core::{
    ErrorCode, HarnessKind, MeshError, Result,
    agent_inventory::{MCP_INSTALL_KINDS, McpInstallPreview, McpState},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command};

#[derive(Clone, Copy)]
enum Layout {
    Pi,
    Claude,
    Codex,
    Dsh,
    OpenCode1,
    OpenCode2,
}

pub struct NativeMcpBinding {
    pub profile_id: uuid::Uuid,
    pub installation: Option<uuid::Uuid>,
    pub replace_local: bool,
    pub switch_required: bool,
}

pub async fn connect_mcp(
    node: &Path,
    harness: HarnessKind,
    confirm: Option<&str>,
    binding: NativeMcpBinding,
) -> Result<McpInstallPreview> {
    if !MCP_INSTALL_KINDS.contains(&harness.as_str()) {
        return Err(MeshError::input("unsupported native MCP client"));
    }
    let search = std::env::var_os("PATH");
    let home = user_home();
    let profile = mcp::profile(harness, home.as_deref())
        .ok_or_else(|| MeshError::input("this computer has no accessible user profile"))?;
    let product = match harness.as_str() {
        "pi" => on_path("pi", search.as_deref()),
        "codex" => on_path("codex", search.as_deref()),
        "claude-code" => on_path("claude", search.as_deref()),
        _ => crate::agent_install::detect(node)
            .into_iter()
            .find(|agent| agent.harness == harness)
            .map(|agent| agent.executable),
    }
    .ok_or_else(|| {
        MeshError::input("install the native client before connecting its MCP profile")
    })?;
    let layout = layout(harness, &product).await?;
    let node = node.to_owned();
    let confirm = confirm.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        let (state, observed_path, _, _) =
            profile.evidence(&node, home.as_deref(), search.as_deref());
        let path = match state {
            McpState::NotConfigured if matches!(layout, Layout::OpenCode1 | Layout::OpenCode2) => {
                // Preserve the user's format. A local JSONC file wins over its JSON counterpart.
                if profile.sources.len() == 3 {
                    profile.sources[2].clone()
                } else if profile.sources[0].is_file() && !profile.sources[1].exists() {
                    profile.sources[0].clone()
                } else {
                    profile.sources[1].clone()
                }
            }
            _ => observed_path.unwrap_or_else(|| profile.sources[0].clone()),
        };
        let executable = crate::prepare::native_path(&std::env::current_exe().map_err(|_| {
            MeshError::input("cannot determine the current HarnessMesh executable")
        })?);
        let executable_text = path_text(&executable)?;
        let native_node = crate::prepare::native_path(&node);
        let mut args = vec![
            "mcp".into(),
            "--data-dir".into(),
            path_text(&native_node)?.to_owned(),
            "--profile".into(),
            binding.profile_id.to_string(),
        ];
        if let Some(installation) = binding.installation {
            args.extend(["--installation".into(), installation.to_string()]);
        }
        let mut preview = McpInstallPreview {
            harness,
            state,
            config: path.clone(),
            executable: executable.clone(),
            args,
            confirm: None,
            installed: false,
            switch_required: binding.switch_required,
        };
        let replacing = state == McpState::Configured && binding.replace_local;
        if state != McpState::NotConfigured && !replacing {
            if confirm.is_some() && state != McpState::Configured {
                return Err(changed());
            }
            return Ok(preview);
        }
        let target = resolved_file(&path)?;
        let before = mcp::bounded_config(&path)
            .map_err(|_| MeshError::input("native configuration cannot be safely read"))?;
        let after = if replacing {
            let original = before.as_deref().ok_or_else(changed)?;
            let entry = profile
                .format
                .entry(original)
                .ok()
                .flatten()
                .ok_or_else(changed)?;
            let id = mcp::configured_profile_id(&entry).ok_or_else(|| {
                MeshError::input("remove the unscoped HarnessMesh entry before switching")
            })?;
            if id == binding.profile_id
                && mcp::uuid_arg(&entry, "--installation") == binding.installation
            {
                original.to_owned()
            } else {
                let removed = super::mcp_detach::remove_entry(profile.format, original, &entry)
                    .ok_or_else(changed)?;
                layout.insert(Some(&removed), executable_text, &preview.args)?
            }
        } else {
            layout.insert(before.as_deref(), executable_text, &preview.args)?
        };
        let after = if matches!(layout, Layout::Codex) {
            super::codex_notify::install(
                &after,
                &executable,
                &node,
                binding.profile_id,
                binding.installation,
            )?
        } else {
            after
        };
        if !profile
            .format
            .entry(&after)
            .ok()
            .flatten()
            .is_some_and(|entry| {
                mcp::target(&entry, &node, home.as_deref(), search.as_deref())
                    == McpState::Configured
            })
        {
            return Err(MeshError::input(
                "the new MCP entry could not be verified in the native format",
            ));
        }
        let approval = hmesh_security::sha256_hex(
            &serde_json::to_vec(&("native-mcp-install-v1", &path, &target, &before, &after))
                .map_err(|_| MeshError::input("cannot fingerprint native configuration"))?,
        );
        let Some(confirm) = confirm else {
            preview.confirm = Some(approval);
            return Ok(preview);
        };
        if confirm != approval {
            return Err(changed());
        }
        write_config(&path, &target, before.as_deref(), &after)?;
        preview.state = McpState::Configured;
        preview.installed = true;
        Ok(preview)
    })
    .await
    .map_err(|_| MeshError::input("native configuration work did not complete"))?
}

fn path_text(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| MeshError::input("native MCP configuration requires UTF-8 paths"))
}

async fn layout(harness: HarnessKind, product: &Path) -> Result<Layout> {
    match harness.as_str() {
        "pi" if product_output(product, "--help")
            .await
            .is_some_and(|output| {
                output
                    .lines()
                    .any(|line| line.trim_start().starts_with("pi mcp "))
            }) =>
        {
            Ok(Layout::Pi)
        }
        "pi" => Err(MeshError::input(
            "this Pi executable did not advertise native MCP support",
        )),
        "dsh" => Ok(Layout::Dsh),
        "claude-code" => Ok(Layout::Claude),
        "codex" => Ok(Layout::Codex),
        "opencode" => match product_output(product, "--version")
            .await
            .and_then(|output| {
                output
                    .lines()
                    .next()?
                    .trim()
                    .trim_start_matches('v')
                    .split('.')
                    .next()?
                    .parse::<u8>()
                    .ok()
            }) {
            Some(1) => Ok(Layout::OpenCode1),
            Some(2) => Ok(Layout::OpenCode2),
            _ => Err(MeshError::input(
                "could not distinguish OpenCode v1 and v2 configuration formats",
            )),
        },
        _ => unreachable!("validated supported client"),
    }
}

async fn product_output(executable: &Path, option: &str) -> Option<String> {
    let cwd = tempfile::tempdir().ok()?;
    let mut command = Command::new(executable);
    quiet_agent_env(&mut command, cwd.path());
    command
        .arg(option)
        .current_dir(cwd.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let mut child = command.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let mut bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(8), async {
        stdout.take(64 * 1024 + 1).read_to_end(&mut bytes).await?;
        child.wait().await
    })
    .await
    .ok()?
    .ok()?
    .success()
    .then_some(())?;
    (bytes.len() <= 64 * 1024).then_some(())?;
    String::from_utf8(bytes).ok()
}

fn changed() -> MeshError {
    MeshError::new(
        ErrorCode::TaskConflict,
        "native MCP configuration changed; preview again",
    )
}

pub(super) fn resolved_file(path: &Path) -> Result<PathBuf> {
    match fs::symlink_metadata(path) {
        Ok(_) => fs::canonicalize(path)
            .map_err(|_| MeshError::input("native configuration target is inaccessible")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(path.to_owned()),
        Err(_) => Err(MeshError::input(
            "native configuration target is inaccessible",
        )),
    }
}

pub(super) fn write_config(
    path: &Path,
    target: &Path,
    before: Option<&str>,
    after: &str,
) -> Result<()> {
    let failed = |_| MeshError::input("could not save native MCP configuration");
    let parent = target
        .parent()
        .ok_or_else(|| MeshError::input("native configuration needs a parent directory"))?;
    fs::create_dir_all(parent).map_err(failed)?;
    let existing = if before.is_some() {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(target)
            .map_err(failed)?;
        file.try_lock().map_err(|_| {
            MeshError::new(
                ErrorCode::TaskConflict,
                "native configuration is being saved; preview again",
            )
        })?;
        Some(file)
    } else {
        None
    };
    let mut temp = if cfg!(windows) && before.is_some() {
        // Create a regular file because Windows uses std::fs::rename below,
        // outside tempfile's attribute-resetting persist implementation.
        tempfile::Builder::new().make_in(parent, |path| {
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(path)
        })
    } else {
        tempfile::NamedTempFile::new_in(parent)
    }
    .map_err(failed)?;
    temp.write_all(after.as_bytes()).map_err(failed)?;
    if let Some(file) = &existing {
        temp.as_file()
            .set_permissions(file.metadata().map_err(failed)?.permissions())
            .map_err(failed)?;
    }
    temp.as_file().sync_all().map_err(failed)?;
    if resolved_file(path)? != target || !config_unchanged(path, existing.as_ref(), before) {
        return Err(changed());
    }
    if before.is_some() {
        // On Windows, std::fs::rename can replace an open target. Keep its
        // lock active through the rename so another editor cannot write it.
        fs::rename(temp.path(), target).map_err(|error| {
            MeshError::input(format!("could not replace native configuration: {error}"))
        })?;
        temp.disable_cleanup(true);
    } else {
        temp.persist_noclobber(target).map_err(|error| {
            if error.error.kind() == std::io::ErrorKind::AlreadyExists {
                changed()
            } else {
                failed(error.error)
            }
        })?;
    }
    Ok(())
}

#[cfg(not(windows))]
fn config_unchanged(path: &Path, _locked: Option<&fs::File>, before: Option<&str>) -> bool {
    mcp::bounded_config(path).is_ok_and(|contents| contents.as_deref() == before)
}

#[cfg(windows)]
fn config_unchanged(path: &Path, locked: Option<&fs::File>, before: Option<&str>) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };

    fn file_id(file: &fs::File) -> Option<(u64, [u8; 16])> {
        let mut info = FILE_ID_INFO::default();
        // SAFETY: the handle is borrowed from a live File and the output is a
        // writable FILE_ID_INFO of the exact size expected by FileIdInfo.
        let found = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                std::ptr::from_mut(&mut info).cast(),
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            )
        };
        (found != 0).then_some((info.VolumeSerialNumber, info.FileId.Identifier))
    }

    let Some((locked, before)) = locked.zip(before) else {
        return mcp::bounded_config(path).is_ok_and(|contents| contents.is_none());
    };
    // An exclusive Windows lock blocks reads from another handle, even in
    // this process. Compare identities to detect replacement at the path.
    let current = fs::File::open(path).ok().and_then(|file| file_id(&file));
    current.is_some()
        && current == file_id(locked)
        && mcp::read_config(locked).as_deref() == Ok(before)
}

impl Layout {
    fn insert(self, before: Option<&str>, command: &str, args: &[String]) -> Result<String> {
        let stdio = || json!({"command": command, "args": args});
        let opencode = || {
            let argv: Vec<_> = std::iter::once(command)
                .chain(args.iter().map(String::as_str))
                .collect();
            json!({"type": "local", "command": argv})
        };
        match self {
            Self::Pi => add_json(before, &["mcpServers", "harnessmesh"], stdio(), false),
            Self::Claude => add_json(
                before,
                &["mcpServers", "harnessmesh"],
                json!({"type":"stdio","command":command,"args":args}),
                false,
            ),
            Self::Codex => {
                let mut table = toml::Table::new();
                table.insert("command".into(), toml::Value::String(command.to_owned()));
                table.insert(
                    "args".into(),
                    toml::Value::try_from(args)
                        .map_err(|_| MeshError::input("invalid MCP arguments"))?,
                );
                let entry = toml::to_string(&table)
                    .map_err(|_| MeshError::input("invalid MCP arguments"))?;
                Ok(format!(
                    "{}\n[mcp_servers.harnessmesh]\n{entry}",
                    before.unwrap_or_default()
                ))
            }
            Self::OpenCode1 => add_json(before, &["mcp", "harnessmesh"], opencode(), true),
            Self::OpenCode2 => {
                add_json(before, &["mcp", "servers", "harnessmesh"], opencode(), true)
            }
            Self::Dsh => {
                let text = before.unwrap_or_default();
                let row = format!(
                    "- insert:\n    - id: mcp-harnessmesh\n      name: '@deepseek-ai/dsh-mcp-client'\n      config:\n        serverName: harnessmesh\n        transport: stdio\n        command: {}\n        args: {}\n",
                    json!(command),
                    json!(args),
                );
                let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
                let row = row.replace('\n', newline);
                let mut output = text.to_owned();
                let mut offset = 0;
                for line in text.split_inclusive('\n') {
                    let body = line.trim_end();
                    if body == "[]" {
                        // Replace the empty flow form and leave its surrounding comments in place.
                        output.replace_range(offset..offset + line.len(), &row);
                        return Ok(output);
                    }
                    if body
                        .strip_prefix("...")
                        .is_some_and(|rest| rest.is_empty() || rest.trim_start().starts_with('#'))
                    {
                        output.insert_str(offset, &row);
                        return Ok(output);
                    }
                    offset += line.len();
                }
                if !output.is_empty() && !output.ends_with('\n') {
                    output.push_str(newline);
                }
                output.push_str(&row);
                Ok(output)
            }
        }
    }
}

fn add_json(before: Option<&str>, keys: &[&str], entry: Value, jsonc: bool) -> Result<String> {
    let source = before.unwrap_or("{}\n");
    let text = source.strip_prefix('\u{FEFF}').unwrap_or(source);
    let invalid =
        || MeshError::input("native MCP configuration is ambiguous or has an invalid object");
    if !jsonc && serde_json::from_str::<Value>(text).is_err() {
        return Err(invalid());
    }
    let options = jsonc_parser::ParseOptions {
        allow_missing_commas: false,
        allow_loose_object_property_names: false,
        allow_single_quoted_strings: false,
        ..Default::default()
    };
    let parsed =
        jsonc_parser::parse_to_ast(text, &Default::default(), &options).map_err(|_| invalid())?;
    let mut object = parsed
        .value
        .as_ref()
        .and_then(|value| value.as_object())
        .ok_or_else(invalid)?;
    let mut remaining = keys;
    while let Some((first, rest)) = remaining.split_first() {
        let mut matched = object
            .properties
            .iter()
            .filter(|prop| prop.name.as_str() == *first);
        let Some(property) = matched.next() else {
            break;
        };
        if matched.next().is_some() || rest.is_empty() {
            return Err(invalid());
        }
        object = property.value.as_object().ok_or_else(invalid)?;
        remaining = rest;
    }
    let (first, rest) = remaining
        .split_first()
        .expect("entries have a nonempty object path");
    let value = rest
        .iter()
        .rev()
        .fold(entry, |value, key| json!({(*key): value}));
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let insertion = format!(
        "{newline}  {}: {}{}",
        json!(first),
        value,
        if object.properties.is_empty() {
            newline
        } else {
            ","
        }
    );
    let offset = object.range.start + 1 + source.len() - text.len();
    let mut output = source.to_owned();
    output.insert_str(offset, &insertion);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_config_is_replaced_atomically_while_open() {
        use std::io::Read;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp.json");
        let original = r#"{"mcpServers":{}}"#;
        let updated = r#"{"mcpServers":{"harnessmesh":{"command":"hmesh"}}}"#;
        fs::write(&path, original).unwrap();
        let mut reader = fs::File::open(&path).unwrap();
        write_config(
            &path,
            &resolved_file(&path).unwrap(),
            Some(original),
            updated,
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), updated);
        let mut snapshot = String::new();
        reader.read_to_string(&mut snapshot).unwrap();
        assert_eq!(snapshot, original);
    }

    #[test]
    fn opencode_v2_inserts_under_servers_with_existing_jsonc_intact() {
        let input = "{\n  \"mcp\": {\n    // original server\n    \"servers\": {\"other\": {\"url\": \"https://example.invalid\", \"type\": \"remote\"},},\n  },\n}\n";
        let saved = Layout::OpenCode2
            .insert(Some(input), "/path with spaces/hmesh", &["mcp".into()])
            .unwrap();
        let json: Value = jsonc_parser::parse_to_serde_value(&saved, &Default::default()).unwrap();
        assert_eq!(
            json["mcp"]["servers"]["harnessmesh"]["command"],
            json!(["/path with spaces/hmesh", "mcp"])
        );
        assert_eq!(
            json["mcp"]["servers"]["other"]["url"],
            "https://example.invalid"
        );
        assert!(saved.contains("// original server"));
        assert!(json["mcp"].get("harnessmesh").is_none());
    }
}
