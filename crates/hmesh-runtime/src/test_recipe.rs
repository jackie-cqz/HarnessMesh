//! Fixed, owner-reviewed checkers run in the task's pinned Git worktree.
use super::{ExecutionAuthorizer, ProcessTree, failure, stop_tree, verification, workspace};
use hmesh_core::{
    AgentConfig, ErrorCode, MeshError, Result, TaskRecord, TaskStatus, now, test_recipe::*,
};
use hmesh_store::Store;
use serde::Deserialize;
use std::{
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command, sync::watch};

struct Checked {
    runner: PathBuf,
    checker_name: std::ffi::OsString,
    bytes: Vec<u8>,
}

fn read_checker(recipe: &TestRecipe, project: &Path) -> anyhow::Result<Checked> {
    use anyhow::{Context, ensure};
    recipe.validate()?;
    let project = fs::canonicalize(project)?;
    let runner = fs::canonicalize(&recipe.runner)?;
    let checker = fs::canonicalize(&recipe.checker)?;
    ensure!(
        runner.is_file()
            && checker.is_file()
            && !runner.starts_with(&project)
            && !checker.starts_with(&project),
        "the reviewed runner and checker must be regular files outside the project"
    );
    let mut bytes = Vec::new();
    fs::File::open(&checker)?
        .take(MAX_CHECKER_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        !bytes.is_empty()
            && bytes.len() as u64 <= MAX_CHECKER_BYTES
            && hmesh_security::sha256_hex(&bytes) == recipe.card.checker_sha256,
        "the checker bytes differ from the owner-reviewed SHA-256"
    );
    Ok(Checked {
        runner: super::prepare::native_path(&runner),
        checker_name: checker
            .file_name()
            .context("missing checker filename")?
            .to_owned(),
        bytes,
    })
}

pub fn validate_files(recipe: &TestRecipe, project: &Path) -> anyhow::Result<()> {
    read_checker(recipe, project).map(|_| ())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    tests: TestCounts,
    #[serde(default)]
    failures: Vec<String>,
}

fn outcome(output: &[u8], exit: Option<i32>) -> (TestVerdict, Option<Report>) {
    let report = serde_json::from_slice::<Report>(output).ok().filter(|r| {
        r.tests.failed <= r.tests.total
            && r.failures.len() <= 16
            && r.failures.len() <= r.tests.failed as usize
            && r.failures.iter().all(|label| {
                !label.is_empty()
                    && label.len() <= 128
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b" ._:/[]()-".contains(&b))
            })
    });
    let verdict = match (&report, exit) {
        (Some(r), _) if r.tests.total == 0 => TestVerdict::NoTests,
        (Some(r), Some(0)) if r.tests.failed == 0 => TestVerdict::Passed,
        (_, Some(code)) if code != 0 => TestVerdict::Failed,
        (Some(_), Some(0)) => TestVerdict::Failed,
        _ => TestVerdict::InvalidReport,
    };
    (verdict, report)
}

pub(crate) async fn execute(
    store: &Store,
    task: &TaskRecord,
    original: &AgentConfig,
    data_dir: &Path,
    digest: &str,
    mut shutdown: watch::Receiver<bool>,
    authorize: &ExecutionAuthorizer,
) -> Result<()> {
    let attempt = task
        .last_attempt_id
        .ok_or_else(|| MeshError::new(ErrorCode::TaskUnknown, "test attempt is missing"))?;
    let run = data_dir.join("runs").join(attempt.to_string());
    let run = run.as_path();
    let reference = task
        .request
        .test_recipe
        .as_ref()
        .ok_or_else(|| MeshError::input("test recipe is missing"))?;
    let recipe = match store.active_test_recipe(reference) {
        Ok(recipe) => recipe,
        Err(error) if error.code == ErrorCode::TaskConflict => {
            crate::task_approval::approval_stop_or_error(
                store,
                task,
                hmesh_core::task_approval::ApprovalStop::ExecutionConfigurationChanged,
                error,
            )?;
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    if recipe.card.agent_id != task.agent_id
        || recipe.card.project_id != task.project_id
        || store.approved_test_configuration(task.task_id)? != digest
    {
        return Err(MeshError::new(
            ErrorCode::PermissionDenied,
            "test recipe target or approved execution configuration changed",
        ));
    }
    let checker = match read_checker(&recipe, &original.project.root) {
        Ok(checker) => checker,
        Err(_) => {
            crate::task_approval::approval_stop_or_error(
                store,
                task,
                hmesh_core::task_approval::ApprovalStop::ExecutionConfigurationChanged,
                failure("reviewed test runner or checker changed or is unavailable"),
            )?;
            return Ok(());
        }
    };
    let toolchain = match super::executor_capability::observe_task(&task.request, original, &recipe)
    {
        Ok(observation) => observation,
        Err(error) => {
            crate::task_approval::approval_stop_or_error(
                store,
                task,
                hmesh_core::task_approval::ApprovalStop::ExecutionConfigurationChanged,
                error,
            )?;
            return Ok(());
        }
    };
    let config = workspace::prepare(store, task, original, run).map_err(failure)?;
    let checker_dir = run.join("reviewed-checker");
    fs::create_dir(&checker_dir).map_err(failure)?;
    hmesh_security::secure_directory(&checker_dir).map_err(failure)?;
    let checker_path = super::prepare::native_path(&checker_dir.join(checker.checker_name));
    hmesh_security::atomic_write(&checker_path, &checker.bytes).map_err(failure)?;
    let mut command = Command::new(checker.runner);
    command
        .args(&recipe.runner_args)
        .arg(&checker_path)
        .args(&recipe.checker_args)
        .current_dir(&config.project.root)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    for key in ["SystemRoot", "WINDIR"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    if let Some(observation) = &toolchain {
        command
            .env("HMESH_WINDOWS_SDK_ROOT", &observation.root)
            .env("HMESH_WINDOWS_SDK_RC", &observation.resource_compiler)
            .env("HMESH_WINDOWS_SDK_VERSION", &observation.evidence.version)
            .env("HMESH_WINDOWS_SDK_ARCH", &observation.evidence.target_arch);
    }
    ProcessTree::configure(&mut command);
    let limit = task.request.limits.max_output_bytes.min(MAX_REPORT_BYTES);
    let timeout =
        store
            .project_budget(&task.project_id)?
            .map_or(task.request.limits.timeout_seconds, |b| {
                b.max_runtime_seconds
                    .min(task.request.limits.timeout_seconds)
            });
    if store.task(task.task_id)?.status == TaskStatus::Cancelling {
        store.transition(task.task_id, TaskStatus::Cancelled, None)?;
        return Ok(());
    }
    if *shutdown.borrow() {
        return Err(MeshError::new(
            ErrorCode::TaskUnknown,
            "daemon stopped before test startup",
        ));
    }
    let saved = store.workspace(task.task_id)?.unwrap_or_default();
    let mut evidence = TestEvidence {
        recipe: recipe.card,
        task_id: task.task_id,
        attempt_id: attempt,
        executed_commit: saved["actual_git"]["commit"]
            .as_str()
            .ok_or_else(|| MeshError::input("prepared test has no observed Git commit"))?
            .into(),
        input_patch_sha256: saved["input_patch_sha256"].as_str().map(str::to_owned),
        exit_code: None,
        verdict: TestVerdict::ProcessUnknown,
        tests: None,
        failures: vec![],
        captured_at: now(),
        toolchain: toolchain.map(|observation| observation.evidence),
    };
    if !crate::wait_for_native_launch(store, task, &mut shutdown, || {
        crate::task_approval::ready_to_spawn(store, data_dir, task, &config, authorize)
    })
    .await?
        || !store.workspace_process_starting(attempt, original)?
    {
        return Ok(());
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => {
            store.workspace_process_stopped(attempt)?;
            return Err(failure("reviewed test runner failed to start"));
        }
    };
    let pid = child
        .id()
        .ok_or_else(|| failure("test process PID unavailable"))?;
    let mut tree = match ProcessTree::attach(&child) {
        Ok(tree) => tree,
        Err(_) => {
            let _ = store.record_pid(attempt, pid);
            let _ = child.kill().await;
            if let Err(error) = store.complete_test(evidence, digest, &[]) {
                persist_seal_failure(store, task, None, false, &mut shutdown, error).await?;
            }
            return Ok(());
        }
    };
    store.record_pid(attempt, pid)?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| failure("missing test report pipe"))?;
    let deadline = tokio::time::sleep(Duration::from_secs(timeout));
    tokio::pin!(deadline);
    let mut inspect = tokio::time::interval(Duration::from_millis(100));
    let mut output = Vec::new();
    let mut buffer = [0u8; 8192];
    let mut exit = None;
    let mut storage_error = None;
    let mut eof = false;
    let (verdict, report) = loop {
        if eof && exit.is_some() {
            break outcome(&output, evidence.exit_code);
        }
        tokio::select! {
            biased;
            _ = shutdown.changed() => break (TestVerdict::Interrupted,None),
            _ = inspect.tick() => {
                if tree.refresh().is_err() { break (TestVerdict::ProcessUnknown,None); }
                match store.task(task.task_id) {
                    Ok(task) if task.status == TaskStatus::Cancelling => break (TestVerdict::Cancelled,None),
                    Ok(_) => {}
                    Err(error) => { storage_error = Some(error); break (TestVerdict::ProcessUnknown,None); }
                }
                if authorize(task).is_err() {break (TestVerdict::Revoked,None);}
            }
            _ = &mut deadline => break (TestVerdict::TimedOut,None),
            status = child.wait(), if exit.is_none() => match status {
                Ok(status) => {
                    evidence.exit_code = status.code();
                    let observed = TestProcessExit { exit_code: status.code(), observed_at: now() };
                    exit = Some(observed);
                    if let Err(error) = store.record_test_process_exit(task.task_id, attempt, observed) {
                        storage_error = Some(error);
                        break (TestVerdict::ProcessUnknown,None);
                    }
                }
                Err(_) => break (TestVerdict::ProcessUnknown,None),
            },
            read = stdout.read(&mut buffer), if !eof => match read {
                Ok(0) => eof = true,
                Ok(count) if output.len() + count <= limit => output.extend_from_slice(&buffer[..count]),
                Ok(_) => break (TestVerdict::OutputLimit,None),
                Err(_) => break (TestVerdict::InvalidReport,None),
            },
        }
    };
    let stopped = stop_tree(&mut tree, &mut child).await;
    if stopped && let Err(error) = store.workspace_process_stopped(attempt) {
        storage_error.get_or_insert(error);
    }
    evidence.verdict = if !stopped {
        TestVerdict::ProcessUnknown
    } else if authorize(task).is_err() {
        TestVerdict::Revoked
    } else {
        verdict
    };
    if let Some(report) = report {
        evidence.tests = Some(report.tests);
        evidence.failures = report.failures;
    }
    evidence.captured_at = now();
    if stopped && storage_error.is_none() {
        // Export only deterministic snapshots. Failure evidence stays usable
        // even when capturing optional ordinary outputs isn't possible.
        if let Err(error) =
            workspace::finish_with_secrets(store, task, run, &crate::run_secrets(original))
        {
            tracing::warn!(%error, task_id=%task.task_id, "could not collect the test worktree diff");
        }
    }
    let entries = if evidence.verdict == TestVerdict::Passed {
        verification::capture(&config)
    } else {
        vec![]
    };
    let sealed = (|| {
        if let Some(error) = storage_error {
            return Err(error);
        }
        store.complete_test(evidence, digest, &entries)?;
        Ok(())
    })();
    match sealed {
        Ok(()) => Ok(()),
        Err(error) => persist_seal_failure(store, task, exit, stopped, &mut shutdown, error).await,
    }
}

async fn persist_seal_failure(
    store: &Store,
    task: &TaskRecord,
    exit: Option<TestProcessExit>,
    stopped: bool,
    shutdown: &mut watch::Receiver<bool>,
    error: MeshError,
) -> Result<()> {
    let attempt = task
        .last_attempt_id
        .ok_or_else(|| MeshError::input("test attempt is missing"))?;
    tracing::warn!(code=?error.code, task_id=%task.task_id, %attempt, "test evidence seal failed");
    // Only retry recording the failure, never the checker or the snapshot from its worktree.
    loop {
        match store.fail_test_delivery(task.task_id, attempt, exit, stopped) {
            Ok(()) => return Ok(()),
            Err(error) if error.code == ErrorCode::Internal => {
                if *shutdown.borrow() {
                    return Err(error);
                }
                tokio::select! {
                    _ = shutdown.changed() => return Err(error),
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
            }
            Err(error) => return Err(error),
        }
    }
}
