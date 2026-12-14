use hmesh_core::{HarnessKind, agent_inventory::McpState};
use serde_json::{Value, json};
use std::{
    ffi::OsStr,
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use yaml_rust2::{Yaml, YamlLoader};

const LIMIT: u64 = 512 * 1024;
const SERVER: &str = "harnessmesh";

pub(super) struct Profile {
    pub identity: PathBuf,
    pub sources: Vec<PathBuf>,
    pub format: Format,
}

#[derive(Clone, Copy)]
pub(super) enum Format {
    Toml,
    Json,
    OpenCode,
    Dsh,
}

pub(super) fn profile(kind: HarnessKind, home: Option<&Path>) -> Option<Profile> {
    let home = home?;
    let directory = |variable: &str, default: &str| {
        std::env::var_os(variable)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| home.join(default))
    };
    let (identity, sources, format) = match kind.as_str() {
        "pi" => {
            let base = directory("PI_CODING_AGENT_DIR", ".pi/agent");
            (base.clone(), vec![base.join("mcp.json")], Format::Json)
        }
        "codex" => {
            let base = directory("CODEX_HOME", ".codex");
            (base.clone(), vec![base.join("config.toml")], Format::Toml)
        }
        "claude-code" => {
            let base = directory("CLAUDE_CONFIG_DIR", "");
            (base.clone(), vec![base.join(".claude.json")], Format::Json)
        }
        "opencode" => {
            let global = directory("XDG_CONFIG_HOME", ".config").join("opencode");
            let mut sources = vec![global.join("opencode.json"), global.join("opencode.jsonc")];
            let explicit = std::env::var_os("OPENCODE_CONFIG")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute());
            if let Some(path) = &explicit {
                sources.push(path.clone());
            }
            (explicit.unwrap_or(global), sources, Format::OpenCode)
        }
        "dsh" => {
            let base = directory("DSH_HOME", ".dsh");
            let web = base.join("profiles/web");
            (
                web.clone(),
                vec![web.join("cordis.patch.yml"), base.join("cordis.patch.yml")],
                Format::Dsh,
            )
        }
        _ => return None,
    };
    Some(Profile {
        identity,
        sources,
        format,
    })
}

impl Profile {
    fn read_entry(&self) -> Result<(Option<Value>, Option<PathBuf>), Option<PathBuf>> {
        let mut entry = None;
        let mut source = self.sources.first().cloned();
        for file in &self.sources {
            match bounded_config(file)
                .and_then(|contents| contents.map(|text| self.format.entry(&text)).transpose())
            {
                Ok(Some(Some(value))) => {
                    entry = Some(value);
                    source = Some(file.clone());
                }
                Ok(_) => {}
                Err(()) => return Err(Some(file.clone())),
            }
        }
        if matches!(self.format, Format::OpenCode)
            && let Ok(content) = std::env::var("OPENCODE_CONFIG_CONTENT")
            && !content.trim().is_empty()
        {
            if content.len() as u64 > LIMIT {
                return Err(None);
            }
            match self.format.entry(&content) {
                Ok(Some(value)) => {
                    entry = Some(value);
                    source = None;
                }
                Ok(None) => {}
                Err(()) => return Err(None),
            }
        }
        Ok((entry, source))
    }

    pub fn evidence(
        &self,
        node: &Path,
        home: Option<&Path>,
        search: Option<&OsStr>,
    ) -> (
        McpState,
        Option<PathBuf>,
        Option<uuid::Uuid>,
        Option<uuid::Uuid>,
    ) {
        let (entry, source) = match self.read_entry() {
            Ok(value) => value,
            Err(file) => return (McpState::Unresolved, file, None, None),
        };
        let state = entry.as_ref().map_or(McpState::NotConfigured, |entry| {
            target(entry, node, home, search)
        });
        let identity = (state == McpState::Configured)
            .then(|| entry.as_ref().and_then(configured_profile_id))
            .flatten();
        let installation = identity
            .and(entry.as_ref())
            .and_then(|entry| uuid_arg(entry, "--installation"));
        (state, source, identity, installation)
    }
}

/// Diagnose a single launch entry. Never run an executable from a client config.
pub fn diagnostic_binding(
    node: &Path,
    harness: HarnessKind,
) -> (
    McpState,
    Option<uuid::Uuid>,
    Option<uuid::Uuid>,
    Option<PathBuf>,
) {
    let home = super::user_home();
    let search = std::env::var_os("PATH");
    let Some(profile) = profile(harness, home.as_deref()) else {
        return (McpState::Manual, None, None, None);
    };
    let entry = match profile.read_entry() {
        Ok((Some(entry), _)) => entry,
        Ok((None, _)) => return (McpState::NotConfigured, None, None, None),
        Err(_) => return (McpState::Unresolved, None, None, None),
    };
    let state = target(&entry, node, home.as_deref(), search.as_deref());
    if state != McpState::Configured {
        return (state, None, None, None);
    }
    let executable = entry["command"]
        .as_str()
        .or_else(|| entry["command"][0].as_str())
        .and_then(|name| {
            let path = Path::new(name);
            if path.is_absolute() {
                Some(path.to_owned())
            } else {
                super::on_path(name, search.as_deref())
            }
        });
    (
        state,
        configured_profile_id(&entry),
        uuid_arg(&entry, "--installation"),
        executable,
    )
}

pub(super) fn configured_profile_id(entry: &Value) -> Option<uuid::Uuid> {
    uuid_arg(entry, "--profile")
}

pub(super) fn uuid_arg(entry: &Value, flag: &str) -> Option<uuid::Uuid> {
    let argv = entry["args"]
        .as_array()
        .or_else(|| entry["command"].as_array())?;
    argv.windows(2)
        .find(|pair| pair[0] == flag)
        .and_then(|pair| uuid::Uuid::parse_str(pair[1].as_str()?).ok())
}

pub(super) fn bounded_config(file: &Path) -> Result<Option<String>, ()> {
    // Check the file type before opening, including files kept in dotfile symlinks.
    match fs::metadata(file) {
        Ok(meta) if meta.is_file() && meta.len() <= LIMIT => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        _ => return Err(()),
    }
    read_config(&fs::File::open(file).map_err(|_| ())?).map(Some)
}

pub(super) fn read_config(file: &fs::File) -> Result<String, ()> {
    let mut contents = String::new();
    file.take(LIMIT + 1)
        .read_to_string(&mut contents)
        .map_err(|_| ())?;
    if contents.len() as u64 > LIMIT {
        return Err(());
    }
    Ok(contents)
}

impl Format {
    pub fn entry(self, text: &str) -> Result<Option<Value>, ()> {
        let text = text.trim_start_matches('\u{FEFF}');
        match self {
            Self::Toml => {
                let config: toml::Table = toml::from_str(text).map_err(|_| ())?;
                config
                    .get("mcp_servers")
                    .and_then(|table| table.get(SERVER))
                    .map(|entry| serde_json::to_value(entry).map_err(|_| ()))
                    .transpose()
            }
            Self::Json => {
                let mut config: Value = serde_json::from_str(text).map_err(|_| ())?;
                Ok(config
                    .get_mut("mcpServers")
                    .and_then(|servers| servers.as_object_mut())
                    .and_then(|servers| servers.remove(SERVER)))
            }
            Self::OpenCode => {
                let config: Value = jsonc_parser::parse_to_serde_value(text, &Default::default())
                    .map_err(|_| ())?;
                let Some(mcp) = config.get("mcp") else {
                    return Ok(None);
                };
                let flat = mcp.get(SERVER);
                let nested = mcp.get("servers").and_then(|servers| servers.get(SERVER));
                if flat.is_some() && nested.is_some() {
                    return Err(());
                }
                Ok(flat.or(nested).cloned())
            }
            Self::Dsh => dsh_entry(text),
        }
    }
}

fn dsh_entry(text: &str) -> Result<Option<Value>, ()> {
    let documents = YamlLoader::load_from_str(text).map_err(|_| ())?;
    if documents.is_empty() {
        return Ok(None);
    }
    if documents.len() != 1 {
        return Err(());
    }
    let Some(rows) = documents[0].as_vec() else {
        return Err(());
    };
    let mut entry = None;
    for row in rows {
        // Ordinary Cordis rows and the explicit `insert` patch both occur in user profiles.
        if let Some(insert) = row["insert"].as_vec() {
            for row in insert {
                if let Some(found) = dsh_server(row) {
                    entry = Some(found);
                }
            }
        } else if let Some(found) = dsh_server(row) {
            entry = Some(found);
        } else if row["id"].as_str() == Some("mcp-harnessmesh") {
            // A profile may modify the reserved row without repeating the server name.
            entry = Some(json!({"enabled":row["disabled"].as_bool().map(|value| !value)}));
        }
    }
    Ok(entry)
}

pub(super) fn dsh_server(row: &Yaml) -> Option<Value> {
    let config = &row["config"];
    let source = match row["name"].as_str() {
        Some("@deepseek-ai/dsh-mcp-client" | "@deepseek-ai/dsh-mcp-manager/server")
            if config["serverName"].as_str() == Some(SERVER) =>
        {
            config
        }
        Some("@deepseek-ai/dsh-mcp-manager") => &config["servers"][SERVER],
        None if matches!(row["id"].as_str(), Some("mcp" | "mcp-manager")) => {
            &config["servers"][SERVER]
        }
        _ => return None,
    };
    if source.is_badvalue() {
        return None;
    }
    if source.is_null() {
        return Some(json!({"enabled":false}));
    }
    let args: Option<Vec<_>> = source["args"]
        .as_vec()
        .map(|args| args.iter().map(Yaml::as_str).collect())
        .unwrap_or_else(|| Some(vec![]));
    Some(
        json!({"command":source["command"].as_str(),"args":args,"transport":source["transport"].as_str(),"enabled":if row["disabled"].as_bool() == Some(true) { Some(false) } else { source["enabled"].as_bool() }}),
    )
}

pub(super) fn target(
    entry: &Value,
    node: &Path,
    home: Option<&Path>,
    search: Option<&OsStr>,
) -> McpState {
    if entry["enabled"] == false || entry["disabled"] == true {
        return McpState::Disabled;
    }
    stdio_target(entry, node, home, Some(search))
}

pub(super) fn stdio_target(
    entry: &Value,
    node: &Path,
    home: Option<&Path>,
    search: Option<Option<&OsStr>>,
) -> McpState {
    if entry["url"].is_string()
        || entry["type"] == "remote"
        || entry["transport"] == "streamable-http"
    {
        return McpState::Unresolved;
    }
    let (command, args) = if let Some(argv) = entry["command"].as_array() {
        (
            argv.first().and_then(Value::as_str),
            serde_json::from_value::<Vec<String>>(Value::Array(
                argv.iter().skip(1).cloned().collect(),
            ))
            .ok(),
        )
    } else {
        (
            entry["command"].as_str(),
            if entry.get("args").is_none() {
                Some(vec![])
            } else {
                serde_json::from_value(entry["args"].clone()).ok()
            },
        )
    };
    let (Some(command), Some(args)) = (command, args) else {
        return McpState::Unresolved;
    };
    let command = Path::new(command);
    let Some(name) = command.file_name().and_then(OsStr::to_str) else {
        return McpState::Unresolved;
    };
    if !name.eq_ignore_ascii_case("hmesh") && !name.eq_ignore_ascii_case("hmesh.exe") {
        return McpState::Unresolved;
    }
    if !command.is_absolute() && command.components().count() != 1 {
        return McpState::Unresolved;
    }
    if search.is_some_and(|search| {
        if command.is_absolute() {
            !command.is_file()
        } else {
            super::on_path(name, search).is_none()
        }
    }) {
        return McpState::Unresolved;
    }
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let target = match args.as_slice() {
        ["mcp"] => home.map(|p| p.join(".harnessmesh")),
        ["mcp", "--profile", id] if uuid::Uuid::parse_str(id).is_ok() => {
            home.map(|p| p.join(".harnessmesh"))
        }
        ["mcp", "--data-dir", path] | ["--data-dir", path, "mcp"] => Some(PathBuf::from(path)),
        ["mcp", "--data-dir", path, "--profile", id]
        | ["--data-dir", path, "mcp", "--profile", id]
            if uuid::Uuid::parse_str(id).is_ok() =>
        {
            Some(PathBuf::from(path))
        }
        [
            "mcp",
            "--data-dir",
            path,
            "--profile",
            id,
            "--installation",
            installation,
        ]
        | [
            "--data-dir",
            path,
            "mcp",
            "--profile",
            id,
            "--installation",
            installation,
        ] if uuid::Uuid::parse_str(id).is_ok() && uuid::Uuid::parse_str(installation).is_ok() => {
            Some(PathBuf::from(path))
        }
        ["mcp", flag] | [flag, "mcp"] => flag.strip_prefix("--data-dir=").map(PathBuf::from),
        _ => None,
    };
    let Some(target) = target.filter(|path| path.is_absolute()) else {
        return McpState::Unresolved;
    };
    let same = match (fs::canonicalize(&target), fs::canonicalize(node)) {
        (Ok(target), Ok(node)) => target == node,
        _ => target == node,
    };
    if same {
        McpState::Configured
    } else {
        McpState::OtherNode
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_shapes_classify_node_without_executing_commands() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let node = home.join("node");
        let other = home.join("other");
        let binary = home.join(if cfg!(windows) { "hmesh.exe" } else { "hmesh" });
        fs::write(&binary, "only inspect this fixture").unwrap();
        let args = vec!["--data-dir", node.to_str().unwrap(), "mcp"];
        let pi = json!({"mcpServers":{"harnessmesh":{"command":binary,"args":args}}}).to_string();
        let entry = Format::Json.entry(&pi).unwrap().unwrap();
        assert_eq!(
            target(&entry, &node, Some(home), None),
            McpState::Configured
        );
        assert_eq!(
            target(&entry, &other, Some(home), None),
            McpState::OtherNode
        );
        let disabled = json!({"command":binary,"args":args,"enabled":false});
        assert_eq!(
            target(&disabled, &node, Some(home), None),
            McpState::Disabled
        );
        let session =
            json!({"command":binary,"args":["--data-dir",node,"mcp","--session","untrusted"]});
        assert_eq!(
            target(&session, &node, Some(home), None),
            McpState::Unresolved
        );
        let cli = json!({"command":binary,"args":["mcp"]});
        assert_eq!(
            target(&cli, &home.join(".harnessmesh"), Some(home), None),
            McpState::Configured
        );

        let dsh = format!(
            "- insert:\n  - id: mcp-harnessmesh\n    name: '@deepseek-ai/dsh-mcp-client'\n    config:\n      serverName: harnessmesh\n      transport: stdio\n      command: {}\n      args: {}\n",
            json!(binary),
            json!(args)
        );
        let entry = Format::Dsh.entry(&dsh).unwrap().unwrap();
        assert_eq!(
            target(&entry, &node, Some(home), None),
            McpState::Configured
        );
        let argv = std::iter::once(binary.to_str().unwrap())
            .chain(args.iter().copied())
            .collect::<Vec<_>>();
        let opencode = format!(
            "{{ // comment\n \"mcp\": {{ \"harnessmesh\": {{ \"type\": \"local\", \"command\": {}, }}, }}, }}",
            json!(argv)
        );
        assert_eq!(
            target(
                &Format::OpenCode.entry(&opencode).unwrap().unwrap(),
                &node,
                Some(home),
                None
            ),
            McpState::Configured
        );
    }
}
