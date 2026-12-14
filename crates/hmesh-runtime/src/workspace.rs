//! Opt-in Git worktrees. Applying a reviewed patch is an offline owner operation.
use crate::git_version::{self, executable, git, state, text};
use anyhow::{Context, Result, bail};
use hmesh_core::{AgentConfig, GitVersionRequirement, TaskRecord, input_patch::PatchBinding};
use hmesh_store::Store;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
};

fn mutate_worktrees<T>(
    executable: &Path,
    root: &Path,
    scratch: &Path,
    operation: impl FnOnce() -> Result<T>,
) -> Result<T> {
    // A checkout made with git worktree may have its own root but shares Git
    // metadata. Keep the lock scoped to the shared repository, not execution.
    let common = text(git(
        executable,
        root,
        &["rev-parse", "--git-common-dir"],
        scratch,
    )?)?;
    let key = fs::canonicalize(root.join(common))?;
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>> = OnceLock::new();
    let lock = {
        let mut locks = LOCKS
            .get_or_init(Default::default)
            .lock()
            .map_err(|_| anyhow::anyhow!("worktree coordinator poisoned"))?;
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
            lock
        } else {
            let lock = Arc::new(Mutex::new(()));
            locks.insert(key, Arc::downgrade(&lock));
            lock
        }
    };
    let _guard = lock
        .lock()
        .map_err(|_| anyhow::anyhow!("repository worktree coordinator poisoned"))?;
    operation()
}
pub fn prepare(
    store: &Store,
    task: &TaskRecord,
    config: &AgentConfig,
    run: &Path,
) -> Result<AgentConfig> {
    let requested = task.request.git_version.as_ref();
    if config.project.workspace_mode == "shared" && requested.is_none() {
        store.workspace_put(
            task.task_id,
            &json!({"task_id":task.task_id,"attempt_id":task.last_attempt_id,"state":"shared"}),
        )?;
        return Ok(config.clone());
    }
    let executable = executable(config)?;
    let original = crate::prepare::native_path(&fs::canonicalize(&config.project.root)?);
    let observed = if let Some(requested) = requested {
        git_version::enforce(config, requested)?
            .current
            .context("missing Git observation")?
    } else {
        state(&executable, &original, run)?
    };
    if config.project.workspace_mode == "shared"
        && matches!(requested, Some(GitVersionRequirement::Current { .. }))
    {
        // Version selection never weakens the owner's configured isolation.
        store.workspace_put(task.task_id, &json!({"task_id":task.task_id,"attempt_id":task.last_attempt_id,"state":"shared","actual_git":observed,"requested_git_version":requested}))?;
        return Ok(config.clone());
    }
    if !matches!(requested, Some(GitVersionRequirement::Pinned { .. })) && observed.dirty {
        bail!("worktree tasks require a clean committed project");
    }
    let base = match requested {
        Some(GitVersionRequirement::Pinned { commit }) => commit.to_ascii_lowercase(),
        _ => observed.commit,
    };
    let path = crate::prepare::native_path(&run.join("workspace"));
    let mut record = json!({"task_id":task.task_id,"attempt_id":task.last_attempt_id,"root":original,"path":path,"git":executable,"base_commit":base,"state":"creating","requested_git_version":requested});
    store.workspace_put(task.task_id, &record)?;
    mutate_worktrees(&executable, &original, run, || {
        git(
            &executable,
            &original,
            &[
                "worktree",
                "add",
                "--detach",
                path.to_str().context("workspace path is not UTF-8")?,
                &base,
            ],
            run,
        )
    })?;
    let actual = state(&executable, &path, run)?;
    if actual.commit != base || actual.dirty || actual.branch.is_some() {
        bail!("isolated worktree did not match the requested detached clean commit");
    }
    if let Some(patch) = &task.request.input_patch {
        let digest = hmesh_security::sha256_hex(&serde_json::to_vec(config)?);
        if store.approved_input_configuration(task)? != digest {
            bail!("Git input worktree configuration differs from local approval");
        }
        let binding = PatchBinding {
            task_id: task.task_id,
            agent_id: task.agent_id,
            project_id: task.project_id.clone(),
            patch: patch.clone(),
        };
        let bytes = store.frozen_input_patch(task.origin_node_id, task.target_node_id, &binding)?;
        crate::input_patch::apply(&executable, &path, patch, &bytes, run)?;
        record["input_patch_sha256"] = json!(patch.sha256);
        record["patch_includes_input"] = json!(true);
    }
    // Preserve the exact index immediately after the approved input. The
    // original base diff is still needed for executor review and cleanup.
    if matches!(requested, Some(GitVersionRequirement::Pinned { .. })) {
        record["input_tree"] = json!(text(git(&executable, &path, &["write-tree"], run)?)?);
    }
    record["actual_git"] = serde_json::to_value(actual)?;
    record["state"] = json!("running");
    store.workspace_put(task.task_id, &record)?;
    let mut isolated = config.clone();
    isolated.project.root = path;
    Ok(isolated)
}
fn output_delta(
    executable: &Path,
    root: &Path,
    run: &Path,
    tree: &str,
    task: &TaskRecord,
) -> Result<String> {
    let excluded: Vec<_> = task
        .request
        .expected_artifacts
        .iter()
        .flatten()
        .map(|p| {
            format!(
                ":(exclude,literal){}",
                p.to_string_lossy().replace('\\', "/")
            )
        })
        .collect();
    let mut args = vec![
        "diff",
        "--cached",
        "--binary",
        "--full-index",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        tree,
        "--",
        ".",
    ];
    args.extend(excluded.iter().map(String::as_str));
    Ok(String::from_utf8(git(executable, root, &args, run)?)?)
}

pub fn finish(store: &Store, task: &TaskRecord, run: &Path) -> Result<()> {
    finish_with_secrets(store, task, run, &[])
}
pub(crate) fn finish_with_secrets(
    store: &Store,
    task: &TaskRecord,
    run: &Path,
    run_secrets: &[String],
) -> Result<()> {
    let Some(mut record) = store.workspace(task.task_id)? else {
        return Ok(());
    };
    if record["state"] == "shared" {
        return Ok(());
    }
    let path = Path::new(record["path"].as_str().context("invalid workspace")?);
    let executable = Path::new(record["git"].as_str().context("invalid Git reference")?);
    git(executable, path, &["add", "--all", "--", "."], run)?;
    let patch = git(
        executable,
        path,
        &[
            "diff",
            "--cached",
            "--binary",
            "--full-index",
            "--no-ext-diff",
            "--no-textconv",
            record["base_commit"].as_str().context("missing base")?,
        ],
        run,
    )?;
    // Artifacts have their own grants and delivery protocol. If the tree was
    // lost or the delta exceeds the limit, never substitute the combined diff.
    if let Some(tree) = record["input_tree"].as_str()
        && let Ok(delta) = output_delta(executable, path, run, tree, task)
    {
        if run_secrets.iter().any(|secret| delta.contains(secret)) {
            record["output_contains_credential"] = json!(true);
        }
        record["output_size_bytes"] = json!(delta.len());
        record["output_sha256"] = json!(hmesh_security::sha256_hex(delta.as_bytes()));
        record["output_patch"] = Value::String(delta);
    }
    record["patch_sha256"] = json!(hmesh_security::sha256_hex(&patch));
    let patch = String::from_utf8(patch)?;
    // Keep the owner's patch intact. A peer must still be denied access if
    // the service key used by this process is rotated after the run.
    if run_secrets.iter().any(|secret| patch.contains(secret)) {
        record["patch_contains_credential"] = json!(true);
    }
    record["patch"] = Value::String(patch);
    record["state"] = json!("review");
    store.workspace_put(task.task_id, &record)?;
    Ok(())
}
/// Recheck immediately before harness spawn, after potentially slow preparation.
pub fn enforce_prepared(store: &Store, task: &TaskRecord, config: &AgentConfig) -> Result<()> {
    let Some(requested) = task.request.git_version.as_ref() else {
        return Ok(());
    };
    let report = git_version::enforce(config, requested)?;
    let actual = report
        .current
        .context("missing execution Git observation")?;
    if let GitVersionRequirement::Pinned { commit } = requested
        && (!actual.commit.eq_ignore_ascii_case(commit)
            || actual.branch.is_some()
            || (actual.dirty && task.request.input_patch.is_none()))
    {
        bail!("prepared worktree differs from the pinned clean detached commit");
    }
    if let Some(patch) = &task.request.input_patch {
        let scratch = tempfile::tempdir()?;
        crate::input_patch::check_applied(
            &executable(config)?,
            &config.project.root,
            patch,
            scratch.path(),
        )?;
    }
    if matches!(requested, GitVersionRequirement::Pinned { .. }) {
        git_version::verify_checkout(config)?;
    }
    let mut record = store
        .workspace(task.task_id)?
        .context("execution version record missing")?;
    record["actual_git"] = serde_json::to_value(&actual)?;
    store.workspace_put(task.task_id, &record)?;
    store.append_event(
        task.task_id,
        "run",
        json!({"phase":"git_version","actual_git":actual,"requested_git_version":requested}),
    )?;
    Ok(())
}
pub fn apply(store: &Store, id: uuid::Uuid, expected: &str, scratch: &Path) -> Result<Value> {
    if store.tasks()?.iter().any(|t| {
        matches!(
            t.status,
            hmesh_core::TaskStatus::Running
                | hmesh_core::TaskStatus::Cancelling
                | hmesh_core::TaskStatus::WaitingInput
        )
    }) {
        bail!("unfinished execution records require recovery before applying a patch");
    }
    let task = store.task(id)?;
    if task.request.input_patch.is_some() {
        bail!("this output diff includes imported changes and is only available for review");
    }
    if task.status != hmesh_core::TaskStatus::Succeeded {
        bail!("only successful tasks can be applied");
    }
    let mut record = store
        .workspace(id)?
        .context("task has no isolated workspace")?;
    if record["state"] != "review" || record["patch_sha256"] != expected {
        bail!("reviewed patch hash/state does not match");
    }
    let patch = record["patch"].as_str().context("patch unavailable")?;
    if hmesh_security::sha256_hex(patch.as_bytes()) != expected {
        bail!("patch integrity check failed");
    }
    let root = Path::new(record["root"].as_str().context("invalid project")?);
    store.require_unoccupied_workspace(root)?;
    let executable = Path::new(record["git"].as_str().context("invalid Git")?);
    if text(git(executable, root, &["rev-parse", "HEAD"], scratch)?)?
        != record["base_commit"].as_str().context("missing base")?
        || !git(executable, root, &["status", "--porcelain"], scratch)?.is_empty()
    {
        bail!("project changed since the task started; review and reconcile manually");
    }
    let patch_path = crate::prepare::native_path(&scratch.join(format!("reviewed-{id}.patch")));
    hmesh_security::atomic_write(&patch_path, patch.as_bytes())?;
    if !patch.is_empty() {
        git(
            executable,
            root,
            &[
                "apply",
                "--check",
                "--index",
                patch_path.to_str().context("invalid patch path")?,
            ],
            scratch,
        )?;
        git(
            executable,
            root,
            &[
                "apply",
                "--index",
                patch_path.to_str().context("invalid patch path")?,
            ],
            scratch,
        )?;
    }
    record["state"] = json!("applied");
    store.workspace_put(id, &record)?;
    store.audit(
        None,
        "workspace.apply",
        &id.to_string(),
        "owner-reviewed",
        uuid::Uuid::new_v4(),
    )?;
    Ok(json!({"task_id":id,"state":"applied","patch_sha256":expected,"committed":false}))
}
pub fn prune(store: &Store, id: uuid::Uuid, expected: &str, node: &Path) -> Result<Value> {
    prune_worktree(store, id, expected, node, false)
}

pub fn discard_input(store: &Store, id: uuid::Uuid, expected: &str, node: &Path) -> Result<Value> {
    prune_worktree(store, id, expected, node, true)
}

fn prune_worktree(
    store: &Store,
    id: uuid::Uuid,
    expected: &str,
    node: &Path,
    discard_input: bool,
) -> Result<Value> {
    let task = store.task(id)?;
    if task.status != hmesh_core::TaskStatus::Succeeded {
        bail!("only worktrees with a confirmed successful attempt may be pruned");
    }
    if discard_input != task.request.input_patch.is_some() {
        bail!(
            "use prune for reviewed and applied worktrees, or discard-input for a reviewed imported worktree"
        );
    }
    let flows: Vec<hmesh_core::development::WorkflowRun> = store.managed_list("workflow")?;
    if flows.iter().any(|f| {
        !matches!(f.state.as_str(), "completed" | "cancelled")
            && f.plans.iter().flatten().any(|p| p.task.task_id == id)
    }) {
        bail!("worktree is referenced by an unfinished workflow");
    }
    let mut record = store.workspace(id)?.context("no worktree")?;
    let expected_state = if discard_input { "review" } else { "applied" };
    if record["state"] != expected_state || record["patch_sha256"] != expected {
        bail!("worktree state or patch hash differs from the owner-reviewed cleanup request");
    }
    let attempt = task.last_attempt_id.context("missing attempt")?;
    let run = node.join("runs").join(attempt.to_string());
    let path = Path::new(record["path"].as_str().context("invalid worktree path")?);
    if !fs::canonicalize(path)?.starts_with(fs::canonicalize(&run)?) {
        bail!("worktree resolves outside its managed run");
    }
    for candidate in [
        node.to_path_buf(),
        node.join("runs"),
        run.clone(),
        path.to_path_buf(),
    ] {
        let metadata = fs::symlink_metadata(candidate)?;
        if metadata.file_type().is_symlink() {
            bail!("prune refuses symbolic links");
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                bail!("prune refuses reparse points");
            }
        }
    }
    if fs::canonicalize(path)? != fs::canonicalize(run.join("workspace"))?
        || fs::symlink_metadata(&run)?.file_type().is_symlink()
        || fs::symlink_metadata(node.join("runs"))?
            .file_type()
            .is_symlink()
    {
        bail!("worktree is outside this managed attempt");
    }
    let executable = Path::new(record["git"].as_str().context("invalid Git reference")?);
    let scratch = node.join("workspace-prune");
    if !git(
        executable,
        path,
        &["diff", "--no-ext-diff", "--no-textconv"],
        &scratch,
    )?
    .is_empty()
        || !git(
            executable,
            path,
            &["ls-files", "--others", "--exclude-standard"],
            &scratch,
        )?
        .is_empty()
    {
        bail!("worktree has unreviewed changes; files and index were preserved");
    }
    let patch = git(
        executable,
        path,
        &[
            "diff",
            "--cached",
            "--binary",
            "--full-index",
            "--no-ext-diff",
            "--no-textconv",
            record["base_commit"].as_str().context("missing base")?,
        ],
        &scratch,
    )?;
    if hmesh_security::sha256_hex(&patch) != expected {
        bail!("worktree changed after review; it was preserved");
    }
    let root = Path::new(record["root"].as_str().context("invalid root")?);
    store.require_unoccupied_workspace(root)?;
    mutate_worktrees(executable, root, &scratch, || {
        git(
            executable,
            root,
            &[
                "worktree",
                "remove",
                "--force",
                path.to_str().context("invalid worktree path")?,
            ],
            &scratch,
        )
    })?;
    record["state"] = json!("pruned");
    store.workspace_put(id, &record)?;
    store.audit(
        None,
        "workspace.prune",
        &id.to_string(),
        "owner-reviewed",
        uuid::Uuid::new_v4(),
    )?;
    Ok(json!({"task_id":id,"state":"pruned","patch_preserved":true}))
}
