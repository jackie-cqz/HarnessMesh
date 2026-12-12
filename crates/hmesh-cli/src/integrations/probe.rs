use super::*;
use std::{process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

const FACT_TTL: i64 = 3600;

#[derive(Serialize, Deserialize, PartialEq, Debug)]
pub(super) struct Executable {
    pub path: PathBuf,
    pub version: String,
    sha256: String,
    modified_ns: u64,
}

// An app bundle establishes a desktop installation. A binary inside it may
// be an unrelated implementation detail, not a runnable product entry.
struct Desktop {
    path: PathBuf,
    identifier: &'static str,
    version: String,
    component: Option<PathBuf>,
    cli: bool,
}

fn desktop(program: &str) -> Option<Desktop> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let (name, identifier, component, cli) = match program {
        "zcode" => ("ZCode.app", "dev.zcode.app", "glm/zcode.cjs", true),
        "workbuddy" => (
            "WorkBuddy.app",
            "com.tencent.workbuddy.mac",
            "app.asar.unpacked/cli/bin/codebuddy",
            false,
        ),
        _ => return None,
    };
    let user_apps = env::var_os("HOME").map(|p| PathBuf::from(p).join("Applications"));
    std::iter::once(PathBuf::from("/Applications"))
        .chain(user_apps)
        .filter(|dir| dir.is_absolute())
        .find_map(|dir| {
            let path = dir.join(name).canonicalize().ok()?;
            let info = path.join("Contents/Info.plist");
            if !info.is_file() || info.metadata().ok()?.len() > 1024 * 1024 {
                return None;
            }
            let field = |key: &str| {
                let output = std::process::Command::new("/usr/bin/plutil")
                    .env_clear()
                    .args(["-extract", key, "raw", "-o", "-", "--"])
                    .arg(&info)
                    .output()
                    .ok()?;
                if !output.status.success() {
                    return None;
                }
                Some(String::from_utf8(output.stdout).ok()?.trim().to_owned())
            };
            if field("CFBundleIdentifier")? != identifier {
                return None;
            }
            let version = parse_version(field("CFBundleShortVersionString")?.as_bytes())?;
            let component = path
                .join("Contents/Resources")
                .join(component)
                .canonicalize()
                .ok()
                .filter(|file| file.starts_with(&path) && file.is_file());
            Some(Desktop {
                path,
                identifier,
                version,
                component,
                cli,
            })
        })
}

fn executable(program: &str, bundle: Option<&Desktop>) -> Option<PathBuf> {
    let paths = env::var_os("PATH").unwrap_or_default();
    // Never run a shadow executable from the current project or use a shell
    // on Windows. Unsigned npm batch shims require a separate adapter.
    env::split_paths(&paths)
        .filter(|p| p.is_absolute())
        .map(|dir| {
            let mut file = dir.join(program);
            if cfg!(windows) {
                file.set_extension("exe");
            }
            file
        })
        .find(|path| path.is_file())
        .and_then(|path| path.canonicalize().ok())
        .filter(|file| !bundle.is_some_and(|b| !b.cli && b.component.as_ref() == Some(file)))
        .or_else(|| bundle.filter(|b| b.cli)?.component.clone())
}

fn parse_version(raw: &[u8]) -> Option<String> {
    let line = std::str::from_utf8(raw).ok()?.trim();
    line.split_ascii_whitespace().find_map(|word| {
        let version = word.trim_start_matches('v');
        let core = version.split(['-', '+']).next()?;
        let mut numbers = core.split('.');
        for _ in 0..3 {
            numbers.next()?.parse::<u32>().ok()?;
        }
        (numbers.next().is_none()
            && version.len() <= 64
            && version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b)))
        .then(|| version.to_owned())
    })
}

async fn measure(path: PathBuf) -> Result<Executable> {
    let home = tempfile::tempdir()?;
    let mut cmd = Command::new(&path);
    cmd.env_clear()
        .current_dir(home.path())
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for key in ["PATH", "SYSTEMROOT", "WINDIR", "TEMP", "TMP", "TMPDIR"] {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    for key in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_DATA_HOME",
        "PI_CODING_AGENT_DIR",
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
        "DSH_HOME",
    ] {
        cmd.env(key, home.path());
    }
    cmd.env("PI_OFFLINE", "1")
        .env("OPENCODE_DISABLE_AUTOUPDATE", "true")
        .env("OPENCODE_DISABLE_MODELS_FETCH", "true")
        .env("DSH_TELEMETRY_DISABLED", "1");
    let mut child = cmd.spawn()?;
    let mut result = Vec::new();
    timeout(Duration::from_secs(6), async {
        child
            .stdout
            .take()
            .unwrap()
            .take(4097)
            .read_to_end(&mut result)
            .await?;
        ensure!(
            result.len() <= 4096 && child.wait().await?.success(),
            "version check failed"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    let version = parse_version(&result).context("unrecognized version")?;
    let sha256 = hmesh_security::file_sha256(&path, 1024 * 1024 * 1024)?;
    let modified_ns = path
        .metadata()?
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos()
        .try_into()?;
    Ok(Executable {
        path,
        version,
        sha256,
        modified_ns,
    })
}

pub(super) async fn detect(pack: &Pack) -> Result<Executable> {
    ensure!(
        pack.os.iter().any(|os| os == env::consts::OS),
        "unsupported platform"
    );
    let app = desktop(&pack.program);
    let path = executable(&pack.program, app.as_ref()).context("client not found")?;
    measure(path).await
}

// Do not write home paths or login identifiers into portable receipts.
fn account_key(product: &str) -> String {
    let mut data = Vec::new();
    let client_keys: &[&str] = match product {
        "pi" => &["PI_CODING_AGENT_DIR"],
        "codex" => &["CODEX_HOME"],
        "trae" => &["TRAE_HOME"],
        "claude-code" => &["CLAUDE_CONFIG_DIR"],
        "minimax" => &["MINIMAX_DATA_DIR"],
        "kimi" => &["KIMI_CODE_HOME"],
        "hermes" => &["HERMES_HOME"],
        "zcode" => &[
            "ZCODE_STORAGE_DIR",
            "ZCODE_DATA_BASE_DIR",
            "ZCODE_PERSONAL_PROVIDER_CONFIG_FILE",
            "ZCODE_SESSION_DB_PATH",
        ],
        "opencode" => &["OPENCODE_CONFIG", "OPENCODE_CONFIG_CONTENT"],
        _ => &[],
    };
    for name in ["HOME", "USERPROFILE", "XDG_CONFIG_HOME", "XDG_DATA_HOME"]
        .iter()
        .chain(client_keys)
    {
        if let Some(value) = env::var_os(name) {
            data.extend_from_slice(name.as_bytes());
            data.extend_from_slice(value.as_encoded_bytes());
            data.push(0);
        }
    }
    sha256_hex(&data)
}

// Evidence never crosses a product, entry, account installation or revision.
// Detached legacy profiles may have no installation UUID. Include the local
// permission generation as a revocation fence even for those profiles.
pub(super) fn binding(
    node: &Instance,
    pack: &Pack,
    profile: &NativeProfile,
    exe: &Executable,
    kind: &str,
) -> String {
    sha256_hex(
        json!([
            node.card.node_id,
            pack,
            kind,
            profile.profile_id,
            profile.installation,
            profile.local_generation,
            profile.detached_at,
            account_key(&pack.id),
            env::consts::OS,
            env::consts::ARCH,
            exe
        ])
        .to_string()
        .as_bytes(),
    )
}

#[derive(Serialize, Deserialize)]
struct Evidence {
    binding: String,
    action: String,
    verified_at: i64,
    expires_at: i64,
    request_id: Uuid,
}

pub(super) fn record(local: &Local<'_>, key: &str, action: &str, request_id: Uuid) -> Result<()> {
    let now = hmesh_core::now();
    let fact = Evidence {
        binding: key.into(),
        action: action.into(),
        verified_at: now,
        expires_at: now + FACT_TTL,
        request_id,
    };
    hmesh_security::atomic_write(
        &local.root.join(format!("cli-{action}.json")),
        &serde_json::to_vec(&fact)?,
    )
}

fn evidence(node: &Instance, pack: &Pack, key: &str, action: &str, now: i64) -> Option<Evidence> {
    let file = node
        .dir
        .join("integrations")
        .join(&pack.id)
        .join(format!("cli-{action}.json"));
    if file.canonicalize().ok()? != file || file.metadata().ok()?.len() > 4096 {
        return None;
    }
    let fact: Evidence = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
    (fact.binding == key
        && fact.action == action
        && fact.verified_at <= now
        && now < fact.expires_at
        && fact.expires_at == fact.verified_at.checked_add(FACT_TTL)?)
    .then_some(fact)
}

#[derive(Default)]
pub(super) struct Runtime {
    pub profiles: Option<Vec<Profile>>,
    hosts: Vec<Value>,
    inventory: hmesh_core::agent_inventory::AgentInventory,
}
impl Runtime {
    pub(super) async fn observe(client: Option<&Client>) -> Self {
        let Some(client) = client else {
            return Self::default();
        };
        let profiles = client.get("/local/native/profiles").await.ok();
        let hosts = client
            .post::<_, Value>("/local/native-sessions/manage", &json!({"action":"list"}))
            .await
            .ok()
            .and_then(|mut data| data["sessions"].as_array_mut().map(std::mem::take))
            .unwrap_or_default();
        let inventory = client
            .get("/local/agent-inventory")
            .await
            .unwrap_or_default();
        Self {
            profiles,
            hosts,
            inventory,
        }
    }

    fn entry(
        &self,
        pack: &Pack,
        entry: &Entry,
        profile: Option<&Profile>,
        exe: Option<&Executable>,
    ) -> Value {
        let Some(p) = profile.filter(|p| !p.native.detached) else {
            return Value::Null;
        };
        let id = p.native.profile_id;
        match entry.kind.as_str() {
            "extension" | "plugin" => {
                let sessions = self.hosts.iter().filter(|h| {
                    h["profile"] == json!(id) && h["agent"] == pack.id &&
                    h["mode"]=="live" && h["current"] == true && h["online"] == true &&
                    exe.is_some_and(|bin| h["version"] == bin.version)
                }).map(|h| json!({
                    "session_ref":h["session_ref"],"project_id":h["project_id"],"busy":h["busy"],"verified":h["verified"],"verified_at":h["verified_at"]
                })).collect::<Vec<_>>();
                json!({"bound_sessions": sessions})
            }
            "acp" => {
                let receiver = self.inventory.entries.iter().find(|e| {
                    e.harness.as_str() == pack.id
                        && e.native_profile_id == Some(id)
                        && e.mcp_installation == p.native.installation
                });
                receiver.map_or(Value::Null, |e| {
                    json!({
                        "scanned_at":self.inventory.scanned_at,"handshake":e.acp,
                        "version":e.acp_version,"managed_run":e.managed_run
                    })
                })
            }
            "mcp" => json!({
                "state":p.connection_state,"last_connected_at":p.native.last_connected_at,
                "mcp_verified_at":p.native.mcp_verified_at
            }),
            _ => Value::Null,
        }
    }
}

pub(super) fn invalidate(root: &Path, action: &str) -> Result<()> {
    match fs::remove_file(root.join(format!("cli-{action}.json"))) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => Ok(result?),
    }
}

pub(super) async fn inspect(
    node: Option<&Instance>,
    pack: &Pack,
    profile: Option<&Profile>,
    runtime: &Runtime,
) -> Result<Value> {
    let app = desktop(&pack.program);
    let path = executable(&pack.program, app.as_ref());
    let supported = pack.os.iter().any(|os| os == env::consts::OS);
    let exe = match &path {
        Some(file) if supported => measure(file.clone()).await.ok(),
        _ => None,
    };
    let mut cli_source = path.as_ref().map(|_| "path");
    let desktop = if let Some(app) = app {
        let component = match app.component.as_ref() {
            Some(file) if Some(file) == path.as_ref() => {
                cli_source = Some("macos_bundle");
                json!(exe)
            }
            Some(file) => json!(measure(file.clone()).await.ok()),
            None => Value::Null,
        };
        json!({"path":app.path,"bundle_id":app.identifier,"version":app.version,
            "component":component,"component_is_cli":app.cli && app.component.is_some()})
    } else {
        Value::Null
    };
    let now = hmesh_core::now();
    let mut observations = Vec::new();
    for entry in &pack.entries {
        let observed = runtime.entry(pack, entry, profile, exe.as_ref());
        let mut actions = Vec::new();
        for action in &entry.offers {
            let reason = match (entry.route.as_str(), entry.kind.as_str()) {
                ("vendor", _) => "vendor_forwarding_disabled",
                (_, "mcp") if profile.is_some_and(|p| p.connection_state == "online") => {
                    "connected_call_not_verified"
                }
                (_, _) if !supported => "unsupported_os",
                (_, _) if path.is_none() && !desktop.is_null() => "desktop_only_unverified",
                (_, _) if path.is_none() => "client_not_found",
                (_, _) if exe.is_none() => "version_unverified",
                (_, _)
                    if !entry.versions.is_empty()
                        && !exe
                            .as_ref()
                            .is_some_and(|e| entry.versions.contains(&e.version)) =>
                {
                    "unsupported_entry_version"
                }
                (_, _) if profile.is_none_or(|p| p.native.detached) => "not_connected",
                (_, "mcp") => "mcp_connection_required",
                (_, "acp") => "check_managed_receiver",
                (_, "plugin" | "extension")
                    if observed["bound_sessions"]
                        .as_array()
                        .is_some_and(|sessions| !sessions.is_empty()) =>
                {
                    "bound_live_turn_not_verified"
                }
                (_, "plugin" | "extension") => "live_binding_required",
                (_, "cli") if runner::supported(&pack.id) => "model_check_required",
                _ => "entry_unverified",
            };
            let fact = match (node, profile, exe.as_ref()) {
                (Some(node), Some(p), Some(exe)) if !p.native.detached && entry.kind == "cli" => {
                    evidence(
                        node,
                        pack,
                        &binding(node, pack, &p.native, exe, "cli"),
                        action,
                        now,
                    )
                }
                _ => None,
            };
            let live = observed["bound_sessions"]
                .as_array()
                .and_then(|sessions| sessions.iter().find(|h| h["verified"] == true));
            let verified = fact.is_some() || live.is_some();
            actions.push(
                json!({"action":action,"verified":verified,"evidence":live.map_or_else(||json!(fact),Clone::clone),
                "reason":(!verified).then_some(reason)}),
            );
        }
        observations.push(
            json!({"kind":entry.kind,"route":entry.route,"observed":observed,"actions":actions}),
        );
    }
    Ok(
        json!({"id":pack.id,"pack_version":pack.version,"manifest_sha256":pack.manifest_sha256,
        "protocol":pack.protocol,"os":env::consts::OS,"probed_at":now,"path":path,"client":exe,
        "desktop":desktop,"cli_source":cli_source,
        "profile_id":profile.map(|p|p.native.profile_id),"installation":profile.and_then(|p|p.native.installation),
        "connection_state":profile.map(|p|&p.connection_state),"entries":observations}),
    )
}

pub(super) fn require_background(
    local: &Local<'_>,
    exe: &Executable,
    key: &str,
    resume: Option<&str>,
) -> Result<()> {
    ensure!(
        local.pack.id == "pi"
            && local
                .pack
                .entries
                .iter()
                .any(|e| e.kind == "cli" && e.versions.contains(&exe.version)),
        "unsupported Pi background client version"
    );
    let now = hmesh_core::now();
    let verified = |action: &str| evidence(local.node, local.pack, key, action, now).is_some();
    ensure!(
        verified("create") && verified("report") && (resume.is_none() || verified("resume")),
        "no fresh evidence for this Pi background action"
    );
    Ok(())
}
