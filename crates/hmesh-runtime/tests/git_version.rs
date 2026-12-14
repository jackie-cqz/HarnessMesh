//! Local, deterministic repositories only; no harness process or network.
use hmesh_core::input_patch::PatchBinding;
use hmesh_core::{AgentConfig, Envelope, GitVersionRequirement, TaskRecord, TaskSubmit};
use hmesh_runtime::{git_version, workspace};
use hmesh_store::Store;
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use uuid::Uuid;

fn git_path() -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .filter(|p| p.is_absolute())
        .map(|p| p.join(if cfg!(windows) { "git.exe" } else { "git" }))
        .find(|p| p.is_file())
        .expect("Git required by worktree regression tests")
}
fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new(git_path())
        .arg("-C")
        .arg(root)
        .arg("-c")
        .arg("user.name=HarnessMesh fixture")
        .arg("-c")
        .arg("user.email=fixture@example.invalid")
        .arg("-c")
        .arg("commit.gpgsign=false")
        .arg("-c")
        .arg("core.hooksPath=.git/hmesh-disabled-hooks")
        .arg("-c")
        .arg("filter.lfs.process=")
        .arg("-c")
        .arg("filter.lfs.clean=")
        .arg("-c")
        .arg("filter.lfs.required=false")
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "fixture Git failed");
    String::from_utf8(output.stdout).unwrap().trim().into()
}
fn config(root: &Path) -> AgentConfig {
    serde_json::from_value(json!({
        "agent":{"name":"git-fixture","harness":"acp","project_id":"fixture"},
        "project":{"root":root,"allowed_tools":["read","write"],"git_executable":git_path()},
        "adapter":{"executable":std::env::current_exe().unwrap()}
    }))
    .unwrap()
}
fn setup() -> (tempfile::TempDir, AgentConfig, String) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    fs::create_dir(&root).unwrap();
    git(&root, &["init", "-b", "main"]);
    fs::write(root.join("file.txt"), "first\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-m", "first"]);
    let first = git(&root, &["rev-parse", "HEAD"]);
    (temp, config(&root), first)
}
fn task(store: &Store, requested: Option<GitVersionRequirement>) -> TaskRecord {
    let mut request = TaskSubmit::new(
        Uuid::new_v4(),
        "fixture",
        "local Git fixture, never execute",
    );
    request.git_version = requested;
    store
        .admit(
            Uuid::new_v4(),
            &Envelope::new(Uuid::new_v4(), "task.submit", request),
            false,
            32,
        )
        .unwrap()
}

#[test]
fn legacy_non_git_project_stays_shared_and_optional_observation_does_not_fail() {
    let temp = tempfile::tempdir().unwrap();
    let config = config(temp.path());
    let store = Store::open(&temp.path().join("state.sqlite3")).unwrap();
    let task = task(&store, None);
    assert!(!git_version::inspect(&config, None).available);
    let prepared = workspace::prepare(&store, &task, &config, &temp.path().join("run")).unwrap();
    assert_eq!(prepared.project.root, config.project.root);
    assert_eq!(
        store.workspace(task.task_id).unwrap(),
        Some(json!({
            "task_id": task.task_id,
            "attempt_id": task.last_attempt_id,
            "state": "shared",
        }))
    );
}

#[test]
fn pinned_version_requires_declared_checkout_content_without_running_filters() {
    let (_temp, mut config, first) = setup();
    let root = &config.project.root;
    config.project.required_checkout_paths = vec!["file.txt".into()];
    let initial = GitVersionRequirement::Pinned { commit: first };
    assert!(git_version::enforce(&config, &initial).is_ok());
    fs::write(root.join(".gitattributes"), "file.txt filter=custom\n").unwrap();
    git(root, &["add", ".gitattributes"]);
    git(root, &["commit", "-m", "add required checkout filter"]);
    let filtered = GitVersionRequirement::Pinned {
        commit: git(root, &["rev-parse", "HEAD"]),
    };
    let failure = git_version::enforce(&config, &filtered).unwrap_err();
    assert!(
        failure
            .to_string()
            .contains("GIT_CHECKOUT_FILTER_UNSUPPORTED")
    );

    fs::write(root.join(".gitattributes"), "file.txt filter=lfs\n").unwrap();
    fs::write(
        root.join("file.txt"),
        format!(
            "version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize 2048\n",
            "a".repeat(64)
        ),
    )
    .unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "store a large file pointer"]);
    let lfs = GitVersionRequirement::Pinned {
        commit: git(root, &["rev-parse", "HEAD"]),
    };
    let failure = git_version::enforce(&config, &lfs).unwrap_err();
    assert!(failure.to_string().contains("GIT_LFS_CONTENT_UNAVAILABLE"));

    let submodule_commit = git(root, &["rev-parse", "HEAD"]);
    git(
        root,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{submodule_commit},vendor"),
        ],
    );
    git(root, &["commit", "-m", "store a submodule reference"]);
    config.project.required_checkout_paths = vec!["vendor".into()];
    let linked = GitVersionRequirement::Pinned {
        commit: git(root, &["rev-parse", "HEAD"]),
    };
    let failure = git_version::enforce(&config, &linked).unwrap_err();
    assert!(
        failure
            .to_string()
            .contains("GIT_SUBMODULE_CONTENT_UNAVAILABLE")
    );
}

#[test]
fn input_preview_rejects_staged_renames_and_accepts_tracked_deletion() {
    let (_temp, source, _) = setup();
    let root = &source.project.root;
    git(root, &["mv", "file.txt", "renamed.txt"]);
    assert!(hmesh_runtime::input_patch::preview(&source, vec!["file.txt".into()]).is_err());
    git(root, &["reset", "--hard", "HEAD"]);
    fs::remove_file(root.join("file.txt")).unwrap();
    let (patch, bytes) =
        hmesh_runtime::input_patch::preview(&source, vec!["file.txt".into()]).unwrap();
    assert_eq!(patch.paths, ["file.txt"]);
    assert!(String::from_utf8_lossy(&bytes).contains("deleted file mode"));
}

#[test]
fn approved_input_applies_to_detached_base_without_touching_either_original() {
    let (temp, source, first) = setup();
    let target_root = temp.path().join("receiver");
    git(
        temp.path(),
        &[
            "clone",
            source.project.root.to_str().unwrap(),
            target_root.to_str().unwrap(),
        ],
    );
    fs::write(source.project.root.join("file.txt"), "base\nstill base\n").unwrap();
    git(&source.project.root, &["commit", "-am", "base A"]);
    let base = git(&source.project.root, &["rev-parse", "HEAD"]);
    fs::write(source.project.root.join("file.txt"), "staged\nstill base\n").unwrap();
    git(&source.project.root, &["add", "file.txt"]);
    fs::write(source.project.root.join("file.txt"), "staged\nfinal é\n").unwrap();
    fs::write(source.project.root.join("private.txt"), "do not include\n").unwrap();
    let before = git(&source.project.root, &["status", "--porcelain"]);
    let index_before = git(&source.project.root, &["show", ":file.txt"]);
    let (patch, bytes) =
        hmesh_runtime::input_patch::preview(&source, vec!["file.txt".into()]).unwrap();
    assert_eq!(patch.base_commit, base);
    assert!(!String::from_utf8_lossy(&bytes).contains("private.txt"));
    assert!(hmesh_runtime::input_patch::preview(&source, vec!["private.txt".into()]).is_err());
    assert!(hmesh_runtime::input_patch::check_bytes(&patch, b"wrong bytes").is_err());
    let target = config(&target_root);
    let store = Store::open(&temp.path().join("receiver.sqlite3")).unwrap();
    let mut request = TaskSubmit::new(Uuid::new_v4(), "fixture", "local patch fixture");
    request.requires_approval = true;
    request.git_version = Some(GitVersionRequirement::Pinned {
        commit: base.clone(),
    });
    request.input_patch = Some(patch.clone());
    let binding = PatchBinding {
        task_id: request.task_id,
        agent_id: request.target_agent_id,
        project_id: request.project_id.clone(),
        patch,
    };
    let sender = Uuid::new_v4();
    let receiver = Uuid::new_v4();
    let envelope = Envelope::new(sender, "task.submit", request);
    let expected = envelope.payload.git_version.as_ref();
    assert_eq!(
        git_version::inspect(&target, expected).pinned_available,
        Some(false)
    );
    git(&target_root, &["fetch", "origin", "main"]);
    assert_eq!(
        git_version::inspect(&target, expected).pinned_available,
        Some(true)
    );
    let split = bytes.len() / 2;
    assert_eq!(
        store
            .stage_input_patch(sender, receiver, &binding, 0, &bytes[..split])
            .unwrap(),
        split
    );
    assert!(store.admit(receiver, &envelope, true, 32).is_err());
    assert_eq!(
        store
            .stage_input_patch(sender, receiver, &binding, split, &bytes[split..])
            .unwrap(),
        bytes.len()
    );
    assert_eq!(
        store
            .stage_input_patch(sender, receiver, &binding, 0, &bytes[..split])
            .unwrap(),
        bytes.len()
    );
    assert!(
        store
            .stage_input_patch(sender, receiver, &binding, 0, b"corrupt")
            .is_err()
    );
    assert!(store.admit(receiver, &envelope, false, 32).is_err());
    let task = store.admit(receiver, &envelope, true, 32).unwrap();
    assert!(store.claim_next().unwrap().is_none());
    let digest = hmesh_security::sha256_hex(&serde_json::to_vec(&target).unwrap());
    store
        .approve_pending_with_configuration(task.task_id, 600, Some(&digest))
        .unwrap();
    let task = store.claim_next().unwrap().unwrap();
    let prepared = workspace::prepare(&store, &task, &target, &temp.path().join("run")).unwrap();
    workspace::enforce_prepared(&store, &task, &prepared).unwrap();
    assert_eq!(git(&prepared.project.root, &["rev-parse", "HEAD"]), base);
    assert_eq!(
        fs::read_to_string(prepared.project.root.join("file.txt")).unwrap(),
        "staged\nfinal é\n"
    );
    assert_eq!(git(&target_root, &["rev-parse", "HEAD"]), first);
    assert_eq!(git(&target_root, &["status", "--porcelain"]), "");
    assert_eq!(
        git(&source.project.root, &["status", "--porcelain"]),
        before
    );
    assert_eq!(
        git(&source.project.root, &["show", ":file.txt"]),
        index_before
    );
    fs::write(prepared.project.root.join("file.txt"), "different\n").unwrap();
    assert!(workspace::enforce_prepared(&store, &task, &prepared).is_err());
    workspace::finish(&store, &task, &temp.path().join("run")).unwrap();
    let record = store.workspace(task.task_id).unwrap().unwrap();
    let delta = record["output_patch"].as_str().unwrap();
    assert!(delta.contains("-final é") && delta.contains("+different"));
    assert!(!delta.contains("-still base"));
    assert!(record["patch"].as_str().unwrap().contains("-still base"));
    let plan = hmesh_runtime::workspace_return::ReturnPlan {
        root: &source.project.root,
        configured_git: None,
        commit: &base,
        input: Some(&binding.patch),
        delta,
    };
    let (branch, files) = plan.check(None).unwrap();
    assert_eq!(files, ["file.txt"]);
    assert!(plan.check(Some(&Some("changed".into()))).is_err());
    plan.check(Some(&branch)).unwrap();
    assert_eq!(
        fs::read_to_string(source.project.root.join("file.txt")).unwrap(),
        "different\n"
    );
    assert_eq!(
        git(&source.project.root, &["show", ":file.txt"]),
        index_before
    );
    assert!(plan.check(Some(&branch)).is_err());
}

#[test]
fn current_restrictions_block_mismatch_and_clean_requirement_without_reserving_workspace() {
    let (temp, config, commit) = setup();
    let store = Store::open(&temp.path().join("state.sqlite3")).unwrap();
    let mismatch = GitVersionRequirement::Current {
        expected_commit: Some("0".repeat(40)),
        require_clean: false,
    };
    let report = git_version::inspect(&config, Some(&mismatch));
    assert_eq!(
        report.current.as_ref().unwrap().branch.as_deref(),
        Some("main")
    );
    assert_eq!(report.current.as_ref().unwrap().commit, commit);
    assert!(
        git_version::version_checks(&config, &report, &mismatch)
            .contains(&("GIT_COMMIT_MISMATCH", false))
    );
    let blocked = task(&store, Some(mismatch));
    assert!(workspace::prepare(&store, &blocked, &config, &temp.path().join("blocked")).is_err());
    assert!(store.workspace(blocked.task_id).unwrap().is_none());
    fs::write(config.project.root.join("file.txt"), "dirty\n").unwrap();
    let clean = GitVersionRequirement::Current {
        expected_commit: Some(commit),
        require_clean: true,
    };
    assert!(git_version::enforce(&config, &clean).is_err());
}

#[test]
fn explicit_current_uses_existing_tree_and_finish_never_stages_its_changes() {
    let (temp, config, commit) = setup();
    let store = Store::open(&temp.path().join("state.sqlite3")).unwrap();
    fs::write(config.project.root.join("file.txt"), "dirty\n").unwrap();
    let task = task(
        &store,
        Some(GitVersionRequirement::Current {
            expected_commit: Some(commit),
            require_clean: false,
        }),
    );
    let run = temp.path().join("run");
    let prepared = workspace::prepare(&store, &task, &config, &run).unwrap();
    assert_eq!(prepared.project.root, config.project.root);
    workspace::enforce_prepared(&store, &task, &prepared).unwrap();
    workspace::finish(&store, &task, &run).unwrap();
    let record = store.workspace(task.task_id).unwrap().unwrap();
    assert_eq!(record["state"], "shared");
    assert_eq!(record["actual_git"]["dirty"], true);
    assert_eq!(git(&config.project.root, &["diff", "--cached"]), "");
    git(&config.project.root, &["add", "."]);
    git(
        &config.project.root,
        &["commit", "-m", "changed after review"],
    );
    assert!(workspace::enforce_prepared(&store, &task, &prepared).is_err());
}

#[test]
fn current_selection_preserves_owner_worktree_isolation_and_clean_requirement() {
    let (temp, mut config, commit) = setup();
    config.project.workspace_mode = "git-worktree".into();
    let store = Store::open(&temp.path().join("state.sqlite3")).unwrap();
    let task = task(
        &store,
        Some(GitVersionRequirement::Current {
            expected_commit: Some(commit.clone()),
            require_clean: false,
        }),
    );
    let run = temp.path().join("run");
    let prepared = workspace::prepare(&store, &task, &config, &run).unwrap();
    assert_ne!(prepared.project.root, config.project.root);
    workspace::enforce_prepared(&store, &task, &prepared).unwrap();
    let record = store.workspace(task.task_id).unwrap().unwrap();
    assert_eq!(record["actual_git"]["commit"], commit);
    assert_eq!(record["actual_git"]["branch"], serde_json::Value::Null);
    fs::write(config.project.root.join("file.txt"), "owner dirty\n").unwrap();
    assert!(workspace::prepare(&store, &task, &config, &temp.path().join("other-run")).is_err());
}

#[test]
fn pinned_existing_commit_uses_clean_detached_worktree_and_preserves_dirty_original() {
    let (temp, config, first) = setup();
    fs::write(config.project.root.join("file.txt"), "second\n").unwrap();
    git(&config.project.root, &["add", "."]);
    git(&config.project.root, &["commit", "-m", "second"]);
    let second = git(&config.project.root, &["rev-parse", "HEAD"]);
    fs::write(config.project.root.join("file.txt"), "local uncommitted\n").unwrap();
    let store = Store::open(&temp.path().join("state.sqlite3")).unwrap();
    let task = task(
        &store,
        Some(GitVersionRequirement::Pinned {
            commit: first.to_ascii_uppercase(),
        }),
    );
    let run = temp.path().join("run");
    let prepared = workspace::prepare(&store, &task, &config, &run).unwrap();
    assert_ne!(prepared.project.root, config.project.root);
    assert_eq!(
        fs::read_to_string(prepared.project.root.join("file.txt")).unwrap(),
        "first\n"
    );
    workspace::enforce_prepared(&store, &task, &prepared).unwrap();
    let record = store.workspace(task.task_id).unwrap().unwrap();
    assert_eq!(record["actual_git"]["commit"], first);
    assert_eq!(record["actual_git"]["branch"], serde_json::Value::Null);
    assert_eq!(record["actual_git"]["dirty"], false);
    assert_eq!(git(&config.project.root, &["rev-parse", "HEAD"]), second);
    assert_eq!(
        fs::read_to_string(config.project.root.join("file.txt")).unwrap(),
        "local uncommitted\n"
    );
    fs::write(prepared.project.root.join("file.txt"), "task change\n").unwrap();
    workspace::finish(&store, &task, &run).unwrap();
    let record = store.workspace(task.task_id).unwrap().unwrap();
    assert_eq!(record["state"], "review");
    assert!(record["patch"].as_str().unwrap().contains("task change"));
    assert_eq!(git(&config.project.root, &["diff", "--cached"]), "");
}

#[test]
fn unavailable_pinned_commit_fails_without_worktree_or_implicit_fetch() {
    let (temp, config, _) = setup();
    git(
        &config.project.root,
        &[
            "remote",
            "add",
            "origin",
            "https://example.invalid/do-not-fetch",
        ],
    );
    let store = Store::open(&temp.path().join("state.sqlite3")).unwrap();
    let requested = GitVersionRequirement::Pinned {
        commit: "0".repeat(40),
    };
    let report = git_version::inspect(&config, Some(&requested));
    assert!(report.available);
    assert_eq!(report.pinned_available, Some(false));
    let task = task(&store, Some(requested));
    let run = temp.path().join("run");
    assert!(workspace::prepare(&store, &task, &config, &run).is_err());
    assert!(!run.join("workspace").exists());
    assert!(!config.project.root.join(".git/FETCH_HEAD").exists());
}

#[test]
fn pinned_worktree_uses_the_original_commit_tree() {
    let (temp, config, pinned) = setup();
    let root = &config.project.root;
    fs::write(root.join("file.txt"), "current branch content\n").unwrap();
    git(root, &["commit", "-am", "current branch"]);
    let current = git(root, &["rev-parse", "HEAD"]);
    git(root, &["replace", &pinned, &current]);

    let requested = GitVersionRequirement::Pinned {
        commit: pinned.clone(),
    };
    let store = Store::open(&temp.path().join("state.sqlite3")).unwrap();
    let task = task(&store, Some(requested.clone()));
    assert_eq!(
        git_version::enforce(&config, &requested)
            .unwrap()
            .pinned_available,
        Some(true)
    );

    let isolated = workspace::prepare(&store, &task, &config, &temp.path().join("run")).unwrap();
    let evidence = store.workspace(task.task_id).unwrap().unwrap();
    assert_eq!(evidence["actual_git"]["commit"], pinned);
    assert_eq!(
        fs::read_to_string(isolated.project.root.join("file.txt"))
            .unwrap()
            .trim_end(),
        "first"
    );
    assert_eq!(
        fs::read_to_string(root.join("file.txt"))
            .unwrap()
            .trim_end(),
        "current branch content"
    );
    assert_eq!(git(root, &["rev-parse", "HEAD"]), current);
    assert_eq!(git(root, &["replace", "--list"]), pinned);
}

#[test]
fn pinned_checkout_disables_configured_filters_and_post_checkout_hooks() {
    let (temp, config, _) = setup();
    fs::write(
        config.project.root.join(".gitattributes"),
        "file.txt filter=tripwire\n",
    )
    .unwrap();
    git(&config.project.root, &["add", "."]);
    git(&config.project.root, &["commit", "-m", "filter attributes"]);
    let commit = git(&config.project.root, &["rev-parse", "HEAD"]);
    git(
        &config.project.root,
        &[
            "config",
            "filter.tripwire.process",
            "hmesh-filter-must-never-run",
        ],
    );
    git(
        &config.project.root,
        &[
            "config",
            "filter.tripwire.smudge",
            "hmesh-smudge-must-never-run",
        ],
    );
    git(
        &config.project.root,
        &["config", "filter.tripwire.required", "true"],
    );
    let hook = config.project.root.join(".git/hooks/post-checkout");
    fs::write(&hook, "#!/bin/sh\nexit 87\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let store = Store::open(&temp.path().join("state.sqlite3")).unwrap();
    let task = task(&store, Some(GitVersionRequirement::Pinned { commit }));
    let prepared = workspace::prepare(&store, &task, &config, &temp.path().join("run")).unwrap();
    assert_eq!(
        fs::read_to_string(prepared.project.root.join("file.txt")).unwrap(),
        "first\n"
    );
}

#[test]
fn returned_output_refuses_unsafe_files_and_preserves_local_edits() {
    use hmesh_runtime::workspace_return::ReturnPlan;
    let (_temp, config, base) = setup();
    let root = &config.project.root;
    let new_file = |name: &str, mode: &str| {
        format!(
            "diff --git a/{name} b/{name}\nnew file mode {mode}\n--- /dev/null\n+++ b/{name}\n@@ -0,0 +1 @@\n+text\n"
        )
    };
    let check = |delta: &str| {
        ReturnPlan {
            root,
            configured_git: None,
            commit: &base,
            input: None,
            delta,
        }
        .check(None)
    };
    assert!(check(&new_file("new.txt", "100644")).is_ok());
    for (path, mode) in [
        ("src/link", "120000"),
        ("binary", "100755"),
        ("../outside", "100644"),
        (".git/hooks/run", "100644"),
        (".gitattributes", "100644"),
        ("COM1", "100644"),
    ] {
        assert!(check(&new_file(path, mode)).is_err(), "{path}");
    }
    fs::write(root.join(".gitignore"), "secret.txt\n").unwrap();
    fs::write(root.join("secret.txt"), "local\n").unwrap();
    assert!(check(&new_file("secret.txt", "100644")).is_err());
    let edit = "diff --git a/file.txt b/file.txt\n--- a/file.txt\n+++ b/file.txt\n@@ -1 +1 @@\n-first\n+changed\n";
    assert!(check(edit).is_ok());
    fs::write(root.join("file.txt"), "local change\n").unwrap();
    git(root, &["add", "file.txt"]);
    fs::write(root.join("file.txt"), "first\n").unwrap();
    assert!(check(edit).is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root, root.join("link")).unwrap();
        assert!(check(&new_file("link/new.txt", "100644")).is_err());
    }
}
