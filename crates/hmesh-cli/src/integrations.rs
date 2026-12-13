//! Owner-only commands for built-in native integration packs. The manifest
//! describes what can be tested. It never grants an action on the mesh.
use anyhow::{Context, Result, bail, ensure};
use hmesh_core::{native_delegation::NativeProfile, projects::Project};
use hmesh_security::{Instance, sha256_hex};
use hmesh_transport::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;
mod install;
mod platform;
mod probe;
mod runner;

#[derive(clap::Subcommand)]
pub(super) enum Command {
    /// Describe built-in integration targets, without starting any client.
    List,
    /// Inspect versions in an empty home. No model calls or capability grants.
    Probe { id: Option<String> },
    /// Preview a separate, read-only WorkBuddy account status check.
    PlatformStatus {
        id: String,
        #[arg(long)]
        confirm: Option<String>,
    },
    /// Check whether an exact background target is eligible without invoking a model.
    Target {
        id: String,
        #[arg(long)]
        project: String,
        #[arg(long)]
        resume: Option<String>,
    },
    /// Preview an MCP configuration change. Confirm the exact plan to apply.
    Install {
        id: String,
        #[arg(long)]
        confirm: Option<String>,
    },
    /// Stage a native receiver for one registered project.
    Plugin {
        id: String,
        #[arg(long)]
        project: String,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        return_text: bool,
        /// Opt in to explicit result delivery modes on Pi only.
        #[arg(long="return-mode", visible_alias="return-modes", value_delimiter=',', value_parser=["notify","deliver_result","wake_origin"])]
        return_modes: Vec<String>,
        #[arg(long)]
        confirm: Option<String>,
    },
    /// Revoke access and remove only owned configuration, or retry failed items.
    Detach {
        id: String,
        #[arg(long)]
        confirm: Option<String>,
    },
    /// One owner-initiated local model check. Reads a prompt on stdin.
    Run {
        id: String,
        #[arg(long)]
        project: String,
        #[arg(long)]
        request_id: Uuid,
        #[arg(long)]
        resume: Option<String>,
        #[arg(long)]
        allow_model: bool,
        /// Require fresh Pi background capability evidence for this installation.
        #[arg(long)]
        expect_binding: Option<String>,
    },
    /// Read a previous local run receipt. Never retries a model invocation.
    Receipt { id: String, request_id: Uuid },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Pack {
    id: String,
    label: String,
    program: String,
    protocol: u32,
    version: String,
    os: Vec<String>,
    #[serde(rename(deserialize = "entry"))]
    entries: Vec<Entry>,
    #[serde(skip_deserializing)]
    manifest_sha256: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    kind: String,
    permissions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    versions: Vec<String>,
    route: String,
    offers: Vec<String>,
}

pub(super) fn known(id: &str) -> Result<bool> {
    Ok(packs()?.iter().any(|pack| pack.id == id))
}

fn packs() -> Result<Vec<Pack>> {
    macro_rules! builtin {
        ($($id:literal),+ $(,)?) => {
            [$(( $id, include_str!(concat!(env!("CARGO_MANIFEST_DIR"),"/../../integrations/", $id, "/manifest.toml")) )),+]
        }
    }
    builtin!(
        "pi",
        "dsh",
        "codex",
        "claude-code",
        "opencode",
        "hermes",
        "kimi",
        "minimax",
        "zcode",
        "trae",
        "qoder",
        "workbuddy"
    )
    .into_iter()
    .map(|(id, manifest)| {
        let mut pack: Pack = toml::from_str(manifest)?;
        ensure!(
            pack.id == id && pack.protocol == 1,
            "invalid integration manifest"
        );
        pack.manifest_sha256 = sha256_hex(manifest.as_bytes());
        Ok(pack)
    })
    .collect()
}

#[derive(Deserialize)]
struct Profile {
    #[serde(flatten)]
    native: NativeProfile,
    selected: bool,
    connection_state: String,
}

fn select<'a>(profiles: &'a [Profile], id: &str) -> Result<Option<&'a Profile>> {
    let mut matching = profiles.iter().filter(|p| p.native.harness.as_str() == id);
    let selected = matching.clone().find(|p| p.selected);
    ensure!(
        selected.is_some() || matching.next().is_none(),
        "choose this product's primary profile with agent select-native first"
    );
    Ok(selected)
}

async fn project(client: &Client, id: &str) -> Result<Project> {
    let projects: Vec<Project> = client.get("/local/projects").await?;
    let item = projects
        .into_iter()
        .find(|p| p.project_id == id && !p.hidden)
        .context("unknown or hidden local project")?;
    ensure!(
        item.path.is_dir() && item.path.canonicalize()? == item.path,
        "project path changed, register it again"
    );
    Ok(item)
}

struct Local<'a> {
    node: &'a Instance,
    client: &'a Client,
    pack: &'a Pack,
    profile: Option<&'a Profile>,
    root: PathBuf,
}

impl Local<'_> {
    fn active(&self) -> Result<&NativeProfile> {
        self.profile
            .filter(|p| !p.native.detached && p.connection_state != "not_configured")
            .map(|p| &p.native)
            .context("connect this native product first")
    }
}

pub(super) async fn execute(dir: &Path, command: &Command) -> Result<Value> {
    dispatch(dir, command, None).await
}

/// A worker hands its cancellation-scoped future the exact accepted payload.
/// Do not shell out to another hmesh or let the request choose a product.
pub(super) async fn background_run(
    dir: &Path,
    project_id: &str,
    resume: Option<&str>,
    binding: &str,
    request_id: Uuid,
    message: String,
) -> Result<Value> {
    let cmd = Command::Run {
        id: "pi".to_owned(),
        project: project_id.to_owned(),
        resume: resume.map(str::to_owned),
        expect_binding: Some(binding.to_owned()),
        request_id,
        allow_model: true,
    };
    dispatch(dir, &cmd, Some(message)).await
}

async fn dispatch(dir: &Path, command: &Command, message: Option<String>) -> Result<Value> {
    if let Command::Target {
        id,
        project,
        resume,
    } = command
    {
        let (profile, version, key) =
            background_identity(dir, id, project, resume.as_deref()).await?;
        return Ok(json!({"profile_id":profile,"version":version,"binding":key}));
    }
    let catalog = packs()?;
    if let Command::List = command {
        return Ok(json!({"integrations":catalog,"source":"builtin"}));
    }
    if let Command::Probe { id } = command {
        let mut reports = Vec::new();
        let node = Instance::load(dir).ok();
        let client = node
            .as_ref()
            .and_then(|instance| hmesh_daemon::local_client(instance).ok());
        let runtime = probe::Runtime::observe(client.as_ref()).await;
        for pack in catalog
            .iter()
            .filter(|p| id.as_ref().is_none_or(|id| id == &p.id))
        {
            let profile = runtime
                .profiles
                .as_ref()
                .and_then(|ps| select(ps, &pack.id).ok().flatten());
            reports.push(probe::inspect(node.as_ref(), pack, profile, &runtime).await?);
        }
        ensure!(!reports.is_empty(), "unknown built-in integration");
        return Ok(json!({"integrations":reports, "daemon_observed": runtime.profiles.is_some()}));
    }
    let id = match command {
        Command::Install { id, .. }
        | Command::PlatformStatus { id, .. }
        | Command::Detach { id, .. }
        | Command::Plugin { id, .. }
        | Command::Run { id, .. }
        | Command::Receipt { id, .. } => id,
        _ => unreachable!(),
    };
    let pack = catalog
        .iter()
        .find(|p| &p.id == id)
        .context("unknown built-in integration")?;
    let node = Instance::load(dir)?;
    let root = node.dir.join("integrations").join(id);
    if let Command::Receipt { request_id, .. } = command {
        return runner::receipt(&root, *request_id);
    }
    let client = hmesh_daemon::local_client(&node)?;
    let _guard = lock(&node.dir, &root)?;
    let profiles: Vec<Profile> = client.get("/local/native/profiles").await?;
    let local = Local {
        node: &node,
        client: &client,
        pack,
        profile: select(&profiles, id)?,
        root,
    };
    match command {
        Command::PlatformStatus { confirm, .. } => {
            platform::status(&local, confirm.as_deref()).await
        }
        Command::Install { confirm, .. } => install::mcp(&local, confirm.as_deref()).await,
        Command::Detach { confirm, .. } => install::detach(&local, confirm.as_deref()).await,
        Command::Plugin {
            project: id,
            session,
            return_text,
            return_modes,
            confirm,
            ..
        } => {
            install::plugin(
                &local,
                project(&client, id).await?,
                session.as_deref(),
                *return_text,
                return_modes,
                confirm.as_deref(),
            )
            .await
        }
        Command::Run {
            project: id,
            request_id,
            resume,
            allow_model,
            expect_binding,
            ..
        } => {
            ensure!(
                *allow_model,
                "this command starts a model turn, explicitly pass --allow-model"
            );
            runner::check(
                &local,
                project(&client, id).await?,
                *request_id,
                resume.as_deref(),
                expect_binding.as_deref(),
                message,
            )
            .await
        }
        _ => unreachable!(),
    }
}

// Only within the node's private directory. Do not follow a replaced package
// directory or allow two concurrent CLI operations to clobber the same ledger.
fn lock(node: &Path, root: &Path) -> Result<fs::File> {
    for path in [node.join("integrations"), root.to_owned()] {
        match fs::create_dir(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            res => res?,
        }
        ensure!(
            path.canonicalize()? == path && !path.is_symlink(),
            "invalid integration directory"
        );
    }
    let path = root.join("owner.lock");
    ensure!(!path.is_symlink(), "invalid lock file");
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    lock.try_lock()
        .context("another operation is active on this integration")?;
    Ok(lock)
}

/// Rebuild the target identity at reservation time. The runner repeats these
/// checks under the same product lock immediately before starting the child.
pub(super) async fn background_identity(
    dir: &Path,
    product: &str,
    project_id: &str,
    resume: Option<&str>,
) -> Result<(Uuid, String, String)> {
    ensure!(
        product == "pi",
        "only Pi has a tool-isolated background entry"
    );
    let pack = packs()?
        .into_iter()
        .find(|p| p.id == product)
        .context("unknown background entry")?;
    let node = Instance::load(dir)?;
    let root = node.dir.join("integrations").join(product);
    let _guard = lock(&node.dir, &root)?;
    let client = hmesh_daemon::local_client(&node)?;
    let profiles: Vec<Profile> = client.get("/local/native/profiles").await?;
    let local = Local {
        node: &node,
        client: &client,
        pack: &pack,
        profile: select(&profiles, product)?,
        root,
    };
    let profile = local.active()?;
    let project = project(&client, project_id).await?;
    let exe = probe::detect(&pack).await?;
    let key = probe::binding(&node, &pack, profile, &exe, "cli");
    probe::require_background(&local, &exe, &key, resume)?;
    runner::check_target(&local, &project, &key, resume)?;
    Ok((profile.profile_id, exe.version, key))
}

pub(super) async fn host_executable(id: &str) -> Result<Value> {
    let pack = packs()?
        .into_iter()
        .find(|p| p.id == id)
        .context("unknown product")?;
    Ok(serde_json::to_value(probe::detect(&pack).await?)?)
}
