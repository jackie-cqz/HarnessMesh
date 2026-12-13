//! MCP clients with existing structured editors go through the daemon. For
//! other products stage a private, importable fragment and never rewrite the
//! user's settings. The ledger authorizes deletion of exact bytes only.
use super::*;
use hmesh_security::{atomic_write, file_sha256, write_private_new};
use std::collections::BTreeMap;

const FILES: &[&str] = &[
    "bridge.mjs",
    "index.mjs",
    "hmesh.config.json",
    "harnessmesh.patch.yml",
    "mcp.json",
    "mcp.toml",
];
const RECEIPT: &str = "owned.json";
type Files = BTreeMap<String, String>;

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Owned {
    files: Files,
    // Persist before changing a file, for recovery after a failed write.
    #[serde(default)]
    pending: Files,
    #[serde(default)]
    removing: bool,
}

fn existing(path: &Path) -> Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        meta => {
            ensure!(
                meta?.is_file() && path.canonicalize()? == path,
                "invalid managed file"
            );
            Ok(Some(file_sha256(path, 2 * 1024 * 1024)?))
        }
    }
}

impl Owned {
    fn load(root: &Path) -> Result<Self> {
        let path = root.join(RECEIPT);
        if existing(&path)?.is_none() {
            return Ok(Self::default());
        }
        let mut state: Self = serde_json::from_slice(&fs::read(path)?)?;
        ensure!(
            state
                .files
                .keys()
                .chain(state.pending.keys())
                .all(|n| FILES.contains(&n.as_str())),
            "invalid integration receipt"
        );
        for (name, hash) in std::mem::take(&mut state.pending) {
            if existing(&root.join(&name)).ok().flatten() == Some(hash.clone()) {
                state.files.insert(name, hash);
            }
        }
        Ok(state)
    }

    fn save(&self, root: &Path) -> Result<()> {
        atomic_write(&root.join(RECEIPT), &serde_json::to_vec(self)?)
    }

    fn check(&self, root: &Path, name: &str) -> Result<Option<String>> {
        ensure!(FILES.contains(&name), "invalid managed name");
        let digest = existing(&root.join(name))?;
        ensure!(
            digest.is_none() || digest.as_ref() == self.files.get(name),
            "{name} is unowned or modified, leave it intact and resolve the conflict first"
        );
        Ok(digest)
    }

    fn write(&mut self, root: &Path, name: &str, bytes: &[u8]) -> Result<()> {
        ensure!(!self.removing, "complete the pending detach first");
        let before = self.check(root, name)?;
        let next = sha256_hex(bytes);
        if before.as_ref() == Some(&next) {
            return Ok(());
        }
        self.pending.insert(name.to_owned(), next.clone());
        self.save(root)?;
        let path = root.join(name);
        if let Some(before) = before {
            ensure!(
                self.check(root, name)? == Some(before),
                "managed file changed"
            );
            atomic_write(&path, bytes)?;
        } else {
            write_private_new(&path, bytes)?;
        }
        self.pending.remove(name);
        self.files.insert(name.to_owned(), next);
        self.save(root)
    }

    fn remove(&mut self, root: &Path) -> Result<Vec<String>> {
        self.removing = true;
        self.save(root)?;
        let mut pending = Vec::new();
        for name in self.files.keys().cloned().collect::<Vec<_>>() {
            let result = self.check(root, &name).and_then(|digest| {
                if digest.is_some() {
                    fs::remove_file(root.join(&name))?;
                }
                Ok(())
            });
            if result.is_err() {
                pending.push(name);
                continue;
            }
            self.files.remove(&name);
            self.save(root)?;
        }
        self.removing = !pending.is_empty();
        self.save(root)?;
        Ok(pending)
    }
}

pub(super) fn plan(local: &Local<'_>, mut change: Value, confirm: Option<&str>) -> Result<Value> {
    let profile = local.profile.map(|p| {
        (
            &p.native.profile_id,
            p.native.installation,
            p.native.detached,
        )
    });
    change["id"] = json!(local.pack.id);
    change["profile"] = json!(profile);
    change["pack_version"] = json!(local.pack.version);
    change["manifest_sha256"] = json!(local.pack.manifest_sha256);
    change["node_id"] = json!(local.node.card.node_id);
    let challenge = sha256_hex(&serde_json::to_vec(&change)?);
    if let Some(value) = confirm {
        ensure!(value == challenge, "configuration changed, preview again");
    } else {
        change["confirm"] = json!(challenge);
    }
    Ok(change)
}

fn fragment(
    id: &str,
    command: &Path,
    node: &Path,
    profile: &str,
    installation: Option<Uuid>,
) -> Result<Value> {
    let mut args = vec![
        json!("--data-dir"),
        json!(node),
        json!("mcp"),
        json!("--profile"),
        json!(profile),
    ];
    if let Some(uuid) = installation {
        args.extend([json!("--installation"), json!(uuid)]);
    }
    let key = if matches!(id, "hermes" | "trae") {
        "mcp_servers"
    } else {
        "mcpServers"
    };
    Ok(json!({(key):{"harnessmesh":{"command":command,"args":args}}}))
}

pub(super) async fn mcp(local: &Local<'_>, confirm: Option<&str>) -> Result<Value> {
    let id = local.pack.id.as_str();
    let mut owned = Owned::load(&local.root)?;
    ensure!(
        !owned.removing,
        "finish removing the previous integration first"
    );
    if hmesh_core::agent_inventory::MCP_INSTALL_KINDS.contains(&id) {
        let route = format!("/local/agent-inventory/mcp/{id}");
        return Ok(match confirm {
            None => local.client.get(&route).await?,
            Some(confirm) => {
                local
                    .client
                    .post(&route, &json!({"confirm":confirm,"switch":false}))
                    .await?
            }
        });
    }
    let name = if id == "trae" { "mcp.toml" } else { "mcp.json" };
    let executable = env::current_exe()?;
    let current = local.active().ok();
    let preview = fragment(
        id,
        &executable,
        &local.node.dir,
        current
            .map(|p| p.profile_id.to_string())
            .as_deref()
            .unwrap_or("<new-installation>"),
        current.and_then(|p| p.installation),
    )?;
    let mut response = plan(
        local,
        json!({"action":"stage_mcp","requires_import":true,
        "file":local.root.join(name),"before":owned.check(&local.root,name)?,"config":preview,
        "network":"local daemon only","vendor_forwarding":false}),
        confirm,
    )?;
    if confirm.is_none() {
        return Ok(response);
    }
    let created: NativeProfile;
    let profile = if let Some(p) = current {
        p
    } else {
        created = local
            .client
            .post(
                "/local/native/profiles",
                &json!({"harness":id,"label":local.pack.label}),
            )
            .await?;
        &created
    };
    let config = fragment(
        id,
        &executable,
        &local.node.dir,
        &profile.profile_id.to_string(),
        profile.installation,
    )?;
    let text = if id == "trae" {
        toml::to_string_pretty(&config)?
    } else {
        serde_json::to_string_pretty(&config)?
    };
    owned.write(&local.root, name, text.as_bytes())?;
    response["profile_id"] = json!(profile.profile_id);
    response["config"] = config;
    response["staged"] = json!(true);
    Ok(response)
}

const BRIDGE: &str = include_str!("../../../../integrations/pi/bridge.mjs");
const PI: &str = include_str!("../../../../integrations/pi/index.mjs");
const DSH: &str = include_str!("../../../../integrations/dsh/index.mjs");

pub(super) async fn plugin(
    local: &Local<'_>,
    project: Project,
    session: Option<&str>,
    return_text: bool,
    return_modes: &[String],
    confirm: Option<&str>,
) -> Result<Value> {
    let profile = local.active()?;
    let mut owned = Owned::load(&local.root)?;
    let mut files = Files::new();
    let path = local.root.join("index.mjs");
    let launch = match local.pack.id.as_str() {
        "pi" => {
            ensure!(
                return_text || !return_modes.iter().any(|m| m == "deliver_result"),
                "--return-mode deliver_result requires --return-text"
            );
            ensure!(
                session.is_none(),
                "Pi binds the session opened in this project"
            );
            files.insert("index.mjs".into(), PI.into());
            json!(["pi", "-e", path])
        }
        "dsh" => {
            ensure!(
                return_modes.is_empty(),
                "DSH does not support native return modes"
            );
            let id = session.context("DSH requires --session identifying one open session")?;
            ensure!(runner::valid_id(id), "invalid DSH session ID");
            let patch = json!([{"insert":[{"id":"harnessmesh-native-host","name":path}]}]);
            files.insert("index.mjs".into(), DSH.into());
            files.insert(
                "harnessmesh.patch.yml".into(),
                serde_json::to_string_pretty(&patch)?,
            );
            json!([
                "dsh",
                "web",
                "--patch",
                local.root.join("harnessmesh.patch.yml"),
                "--host",
                "127.0.0.1"
            ])
        }
        _ => bail!("this pack has no verified native receiver plugin"),
    };
    let mut config = json!({"HMESH_BINARY":env::current_exe()?,"HMESH_DATA_DIR":local.node.dir,
        "HMESH_PROFILE":profile.profile_id,"HMESH_PROJECT":project.project_id,"HMESH_PROJECT_DIR":project.path,
        "HMESH_RETURN_MODES":return_modes.join(","),
        "HMESH_RETURN_TEXT":if return_text{"1"}else{"0"},"HMESH_SESSION_ID":session});
    files.insert("bridge.mjs".into(), BRIDGE.into());
    let binding = sha256_hex(&serde_json::to_vec(&(
        &config,
        &files,
        &local.pack.manifest_sha256,
        profile.installation,
    ))?);
    config["HMESH_PLUGIN_BINDING"] = json!(binding);
    files.insert(
        "hmesh.config.json".into(),
        serde_json::to_string_pretty(&config)?,
    );
    let mut changes = Vec::new();
    for (name, content) in &files {
        changes.push(
            json!({"file":local.root.join(name),"before":owned.check(&local.root,name)?,
            "after":sha256_hex(content.as_bytes())}),
        );
    }
    let mut response = plan(
        local,
        json!({"action":"stage_receiver","changes":changes,"config":config,
        "launch":launch,"cwd":project.path,"network":"local daemon via stdio",
        "authority":"plugin inherits host privileges","requires_host_restart":true}),
        confirm,
    )?;
    if confirm.is_some() {
        // Withdraw incompatible grants before replacing any on-disk files.
        local
            .client
            .post::<_, Value>(
                "/local/native-sessions/manage",
                &json!({"action":"activate","profile":profile.profile_id,"binding":binding}),
            )
            .await?;
        for (name, content) in files {
            owned.write(&local.root, &name, content.as_bytes())?;
        }
        response["staged"] = json!(true);
    }
    Ok(response)
}

pub(super) async fn detach(local: &Local<'_>, confirm: Option<&str>) -> Result<Value> {
    let mut owned = Owned::load(&local.root)?;
    let native = local.profile.map(|p| &p.native);
    let route = native
        .filter(|p| !p.detached || p.detach_pending())
        .map(|p| format!("/local/native/profiles/{}/detach", p.profile_id));
    let preview: Value = match &route {
        Some(route) => local.client.get(route).await?,
        None => Value::Null,
    };
    // Pre-profile registrations (including disabled ones) cannot be found
    // by looking at the native profile table. Bind their file digest to the
    // same owner confirmation as every other component.
    let legacy_route = format!("/local/agent-inventory/legacy-mcp/{}/detach", local.pack.id);
    // An ACP-only retry already handles the legacy file in plan_detach.
    let legacy = if preview["cleanup"]["legacy_mcp"] != true
        && hmesh_core::agent_inventory::MCP_INSTALL_KINDS.contains(&local.pack.id.as_str())
        && local
            .client
            .get::<Vec<String>>("/local/agent-inventory/legacy-mcp")
            .await?
            .contains(&local.pack.id)
    {
        Some(local.client.get::<Value>(&legacy_route).await?)
    } else {
        None
    };
    let files = owned
        .files
        .keys()
        .map(|name| {
            json!({
                "path":local.root.join(name),"modified":owned.check(&local.root,name).is_err()
            })
        })
        .collect::<Vec<_>>();
    let mut response = plan(
        local,
        json!({"action":"detach","daemon":preview,"legacy_mcp":legacy,"files":files}),
        confirm,
    )?;
    if confirm.is_none() {
        return Ok(response);
    }
    // Revoke the native credential and receiver before removing files. The
    // daemon persists independent MCP / ACP cleanup state across retries.
    let mut revoked = true;
    if let Some(route) = route {
        let result: Value = local
            .client
            .post(&route, &json!({"confirm":preview["confirm"]}))
            .await?;
        revoked = result["detached"] == true;
        response["daemon"] = result;
    }
    if let Some(legacy) = legacy {
        let removed: Value = local
            .client
            .post(&legacy_route, &json!({"confirm":legacy["confirm"]}))
            .await?;
        response["legacy_mcp"] = removed;
    }
    let pending = owned.remove(&local.root)?;
    response["detached"] = json!(revoked && pending.is_empty());
    response["pending_files"] = json!(pending);
    Ok(response)
}
