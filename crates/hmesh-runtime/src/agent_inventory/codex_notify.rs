//! Manage the Codex root `notify` value alongside its scoped MCP entry.
use super::{mcp, mcp_install, user_home};
use hmesh_core::{ErrorCode, HarnessKind, MeshError, Result, agent_inventory::McpState};
use serde::{Deserialize, Serialize};
use std::{
    ops::Range,
    path::{Path, PathBuf},
};
use uuid::Uuid;

type Notifier = toml::Spanned<Vec<String>>;

#[derive(Deserialize)]
struct Config {
    notify: Option<Notifier>,
}

#[derive(Serialize)]
pub struct NotificationPreview {
    config: PathBuf,
    installed: bool,
    confirm: Option<String>,
}

/// Upgrade a previously connected Codex configuration through the same atomic
/// file write used for the MCP entry.
pub fn enable_codex_notifications(
    node: &Path,
    profile: Uuid,
    installation: Option<Uuid>,
    confirm: Option<&str>,
) -> Result<NotificationPreview> {
    let home = user_home();
    let codex = HarnessKind::find(hmesh_core::agents::CATALOG, "codex").expect("built-in harness");
    let config = mcp::profile(codex, home.as_deref())
        .ok_or_else(invalid)?
        .sources
        .remove(0);
    let target = mcp_install::resolved_file(&config)?;
    let before = mcp::bounded_config(&config)
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    let entry = mcp::Format::Toml
        .entry(&before)
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    if mcp::stdio_target(&entry, node, home.as_deref(), None) != McpState::Configured
        || mcp::configured_profile_id(&entry) != Some(profile)
        || mcp::uuid_arg(&entry, "--installation") != installation
        || entry["enabled"].as_bool() == Some(false)
    {
        return Err(MeshError::input(
            "connect this Codex MCP profile before enabling its completion notifications",
        ));
    }
    let executable = std::env::current_exe().map_err(|_| invalid())?;
    let after = install(&before, &executable, node, profile, installation)?;
    if after == before && confirm.is_none() {
        return Ok(NotificationPreview {
            config,
            installed: true,
            confirm: None,
        });
    }
    let challenge = hmesh_security::sha256_hex(
        &serde_json::to_vec(&("codex-notify-v1", &config, &target, &before, &after))
            .map_err(|_| invalid())?,
    );
    if let Some(confirm) = confirm {
        if confirm != challenge {
            return Err(MeshError::new(
                ErrorCode::TaskConflict,
                "Codex configuration changed; preview again",
            ));
        }
        mcp_install::write_config(&config, &target, Some(&before), &after)?;
    }
    Ok(NotificationPreview {
        config,
        installed: confirm.is_some(),
        confirm: confirm.is_none().then_some(challenge),
    })
}

pub(super) fn install(
    before: &str,
    executable: &Path,
    node: &Path,
    profile: Uuid,
    installation: Option<Uuid>,
) -> Result<String> {
    let (text, offset, notify) = parse(before)?;
    let path = |path: &Path| {
        crate::prepare::native_path(path)
            .into_os_string()
            .into_string()
            .map_err(|_| invalid())
    };
    let previous = original(text, notify.as_ref());
    let mut command = vec![
        path(executable)?,
        "--data-dir".into(),
        path(node)?,
        "native".into(),
        "codex-notify".into(),
        profile.to_string(),
        "--previous".into(),
        previous.unwrap_or_default().to_owned(),
    ];
    if let Some(installation) = installation {
        command.extend(["--installation".into(), installation.to_string()]);
    }
    command.push("--".into());
    if notify
        .as_ref()
        .is_some_and(|notify| notify.get_ref() == &command)
    {
        return Ok(before.to_owned());
    }
    let assignment =
        toml::to_string(&serde_json::json!({"notify":command})).map_err(|_| invalid())?;
    let value = assignment
        .strip_prefix("notify = ")
        .ok_or_else(invalid)?
        .trim_end();
    let mut after = before.to_owned();
    if let Some(notify) = notify {
        after.replace_range(shift(notify.span(), offset), value);
    } else {
        after.insert_str(offset, &assignment);
    }
    Ok(after)
}

pub(super) fn restore(
    before: &str,
    node: &Path,
    profile: Uuid,
    installation: Option<Uuid>,
) -> Result<String> {
    let (text, offset, notify) = parse(before)?;
    let Some(notify) = notify else {
        return Ok(before.to_owned());
    };
    let Some(wrapper) = wrapper(notify.get_ref()) else {
        return Ok(before.to_owned());
    };
    if crate::prepare::native_path(Path::new(wrapper.node)) != crate::prepare::native_path(node)
        || wrapper.profile != profile
        || wrapper.installation != installation
    {
        return Ok(before.to_owned());
    }
    let span = notify.span();
    let mut after = before.to_owned();
    if wrapper.previous.is_empty()
        && &text[..span.start] == "notify = "
        && text[span.end..].starts_with('\n')
    {
        after.replace_range(offset..offset + span.end + 1, "");
    } else {
        let value = if wrapper.previous.is_empty() {
            "[]"
        } else {
            wrapper.previous
        };
        after.replace_range(shift(span, offset), value);
    }
    parse(&after)?;
    Ok(after)
}

fn parse(before: &str) -> Result<(&str, usize, Option<Notifier>)> {
    let text = before.strip_prefix('\u{FEFF}').unwrap_or(before);
    let Config { notify } = toml::from_str(text).map_err(|_| invalid())?;
    Ok((text, before.len() - text.len(), notify))
}

fn shift(span: Range<usize>, offset: usize) -> Range<usize> {
    span.start + offset..span.end + offset
}

fn original<'a>(text: &'a str, notify: Option<&'a Notifier>) -> Option<&'a str> {
    let notify = notify?;
    Some(wrapper(notify.get_ref()).map_or_else(|| &text[notify.span()], |wrapper| wrapper.previous))
}

struct Wrapper<'a> {
    node: &'a str,
    profile: Uuid,
    installation: Option<Uuid>,
    previous: &'a str,
}

fn wrapper(args: &[String]) -> Option<Wrapper<'_>> {
    let [
        command,
        dir,
        node,
        native,
        event,
        profile,
        flag,
        previous,
        rest @ ..,
    ] = args
    else {
        return None;
    };
    let name = Path::new(command).file_name()?.to_str()?;
    if (!name.eq_ignore_ascii_case("hmesh") && !name.eq_ignore_ascii_case("hmesh.exe"))
        || dir != "--data-dir"
        || native != "native"
        || event != "codex-notify"
        || flag != "--previous"
    {
        return None;
    }
    let installation = match rest {
        [end] if end == "--" => None,
        [flag, id, end] if flag == "--installation" && end == "--" => Some(id.parse().ok()?),
        _ => return None,
    };
    Some(Wrapper {
        node,
        profile: profile.parse().ok()?,
        installation,
        previous,
    })
}

fn invalid() -> MeshError {
    MeshError::input("could not safely edit the Codex notification configuration")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_exact_notifier_and_other_config_when_rebound_and_detached() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp
            .path()
            .join(if cfg!(windows) { "hmesh.exe" } else { "hmesh" });
        let node = tmp.path();
        let profile = Uuid::new_v4();
        let before = "\u{FEFF}# User config\n'notify' = [\n  'original command', # retain comment\n  '--flag', 'two words',\n] # and this\n\n[other]\nnotify = ['project notifier']\n";
        let first = install(before, &bin, node, profile, None).unwrap();
        let installation = Some(Uuid::new_v4());
        let after = install(&first, &bin, node, profile, installation).unwrap();
        assert_eq!(
            install(&after, &bin, node, profile, installation).unwrap(),
            after
        );
        let (_, _, notify) = parse(&after).unwrap();
        let notify = notify.unwrap();
        let active = wrapper(notify.get_ref()).unwrap();
        assert_eq!(active.installation, installation);
        assert!(active.previous.contains("# retain comment"));
        assert_eq!(restore(&after, node, profile, None).unwrap(), after);
        assert_eq!(
            restore(&after, node, profile, installation).unwrap(),
            before
        );
    }

    #[test]
    fn inserts_a_root_notifier_and_restores_an_absent_notifier() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp
            .path()
            .join(if cfg!(windows) { "hmesh.exe" } else { "hmesh" });
        let profile = Uuid::new_v4();
        let before = "# User config\n[other]\nnotify = ['unrelated']\n";
        let after = install(before, &bin, tmp.path(), profile, None).unwrap();
        assert!(parse(&after).unwrap().2.is_some());
        assert_eq!(restore(&after, tmp.path(), profile, None).unwrap(), before);
    }
}
