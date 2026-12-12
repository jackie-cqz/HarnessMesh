//! Check the reviewed configuration while we still control the before-spawn fence.
use super::{ExecutionAuthorizer, failure, service, workspace};
use hmesh_core::{
    AgentConfig, ErrorCode, Result, TaskRecord,
    task_approval::{ApprovalBinding, ApprovalStop},
};
use hmesh_store::Store;
use serde_json::json;
use std::path::Path;

pub(crate) fn model_service(
    data_dir: &Path,
    task: &TaskRecord,
) -> Result<Option<service::AgentService>> {
    if task.request.test_recipe.is_some() {
        return Ok(None);
    }
    service::load(data_dir, task.agent_id)
        .map_err(|_| failure("Agent model settings are unavailable"))
}

fn binding(
    config: &AgentConfig,
    service: Option<&service::AgentService>,
    execution_sha256: String,
) -> Result<ApprovalBinding> {
    let configuration = serde_json::to_vec(config).map_err(failure)?;
    // Bind the route and selected models while leaving credential rotation independent.
    let service = service.map(|settings| json!({
        "mode":settings.mode,"protocol":settings.protocol,"endpoint":settings.base_url,
        "model":settings.default_model,"models":settings.models,"key_variable":settings.key_variable,
        "key_reference":settings.api_key_env,"environment":settings.env.keys().collect::<Vec<_>>()
    }));
    Ok(ApprovalBinding {
        configuration_sha256: hmesh_security::sha256_hex(&configuration),
        model_service_sha256: service
            .map(|scope| hmesh_security::sha256_hex(scope.to_string().as_bytes())),
        execution_sha256: Some(execution_sha256),
    })
}

fn file_fingerprint(path: &Path) -> anyhow::Result<(std::path::PathBuf, String)> {
    const MAX_EXECUTABLE_BYTES: u64 = 512 * 1024 * 1024;
    let canonical = path.canonicalize()?;
    anyhow::ensure!(canonical.is_file(), "launch path is not a regular file");
    let sha256 = hmesh_security::file_sha256(&canonical, MAX_EXECUTABLE_BYTES)?;
    Ok((canonical, sha256))
}

fn adapter_sha256(config: &AgentConfig) -> Result<String> {
    let unavailable = |_| failure("could not verify the local ACP executable and adapter entry");
    let resolved =
        hmesh_adapters::executable::resolve_configured_executable(config).map_err(unavailable)?;
    let program = file_fingerprint(&resolved.program).map_err(unavailable)?;
    let entry = if resolved.entry == resolved.program {
        None
    } else {
        Some(file_fingerprint(&resolved.entry).map_err(unavailable)?)
    };
    // A JavaScript wrapper can stay identical across npm package versions.
    let package = entry
        .as_ref()
        .and_then(|(path, _)| {
            path.ancestors()
                .skip(1)
                .take(8)
                .map(|directory| directory.join("package.json"))
                .find(|candidate| candidate.is_file())
        })
        .map(|path| hmesh_security::file_sha256(&path, 4 * 1024 * 1024))
        .transpose()
        .map_err(unavailable)?;
    let bytes = serde_json::to_vec(&(program, entry, package)).map_err(failure)?;
    Ok(hmesh_security::sha256_hex(&bytes))
}

pub fn current_binding(
    store: &Store,
    data_dir: &Path,
    task: &TaskRecord,
    config: &AgentConfig,
) -> Result<ApprovalBinding> {
    let settings = model_service(data_dir, task)?;
    let execution_sha256 = if let Some(reference) = &task.request.test_recipe {
        let recipe = store.active_test_recipe(reference)?;
        let runner = file_fingerprint(&recipe.runner)
            .map_err(|_| failure("could not verify the local test runner"))?;
        let identity = if task.request.network.is_some() {
            let toolchain =
                super::executor_capability::observe_task(&task.request, config, &recipe)?
                    .map(|observation| observation.evidence);
            serde_json::to_vec(&(recipe, runner, toolchain)).map_err(failure)?
        } else {
            serde_json::to_vec(&(recipe, runner)).map_err(failure)?
        };
        hmesh_security::sha256_hex(&identity)
    } else {
        adapter_sha256(config)?
    };
    binding(config, settings.as_ref(), execution_sha256)
}

fn check_binding(store: &Store, task: &TaskRecord, captured: &ApprovalBinding) -> Result<bool> {
    let reason = match store.task_approval_binding(task.task_id)? {
        Some(Some(approved)) if approved.execution_sha256.is_none() => ApprovalStop::LegacyApproval,
        Some(Some(approved)) if approved != *captured => {
            ApprovalStop::ExecutionConfigurationChanged
        }
        Some(None) => ApprovalStop::LegacyApproval,
        _ => return Ok(true),
    };
    store.stop_invalidated_approval(task, reason)?;
    Ok(false)
}

pub(crate) fn check_current_binding(
    store: &Store,
    data_dir: &Path,
    task: &TaskRecord,
    config: &AgentConfig,
) -> Result<bool> {
    if store.task_approval_binding(task.task_id)?.is_none() {
        return Ok(true);
    }
    match current_binding(store, data_dir, task, config) {
        Ok(captured) => check_binding(store, task, &captured),
        Err(error) => approval_stop_or_error(
            store,
            task,
            ApprovalStop::ExecutionConfigurationChanged,
            error,
        ),
    }
}

pub(crate) fn check_authorization(
    store: &Store,
    task: &TaskRecord,
    authorize: &ExecutionAuthorizer,
) -> Result<bool> {
    match authorize(task) {
        Ok(()) => Ok(true),
        Err(error)
            if task.request.test_recipe.is_some() && error.code == ErrorCode::TaskConflict =>
        {
            approval_stop_or_error(
                store,
                task,
                ApprovalStop::ExecutionConfigurationChanged,
                error,
            )
        }
        Err(error)
            if matches!(
                error.code,
                ErrorCode::PermissionDenied | ErrorCode::AgentUnavailable
            ) =>
        {
            approval_stop_or_error(
                store,
                task,
                ApprovalStop::ExecutionAuthorizationChanged,
                error,
            )
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn approval_stop_or_error(
    store: &Store,
    task: &TaskRecord,
    reason: ApprovalStop,
    error: hmesh_core::MeshError,
) -> Result<bool> {
    if store.task_approval_binding(task.task_id)?.is_none() {
        return Err(error);
    }
    store.stop_invalidated_approval(task, reason)?;
    Ok(false)
}

pub(crate) fn ready_to_spawn(
    store: &Store,
    data_dir: &Path,
    task: &TaskRecord,
    prepared: &AgentConfig,
    authorize: &ExecutionAuthorizer,
) -> Result<bool> {
    if !check_authorization(store, task, authorize)? {
        return Ok(false);
    }
    if let Err(error) = workspace::enforce_prepared(store, task, prepared) {
        return approval_stop_or_error(
            store,
            task,
            ApprovalStop::GitVersionChanged,
            failure(error),
        );
    }
    let (_, current) = store.agent(task.agent_id)?;
    check_current_binding(store, data_dir, task, &current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn adapter_binding_detects_same_path_program_and_entry_replacements() {
        let directory = tempfile::tempdir().unwrap();
        let node = directory.path().join("node");
        let entry = directory.path().join("adapter.mjs");
        fs::write(&node, b"node v1").unwrap();
        fs::write(&entry, b"entry v1").unwrap();
        let config: AgentConfig = serde_json::from_value(json!({
            "agent":{"name":"fixture","harness":"acp","project_id":"demo"},
            "project":{"root":directory.path(),"allowed_tools":["read"]},
            "adapter":{"executable":entry,"node_executable":node},
        }))
        .unwrap();

        let approved = adapter_sha256(&config).unwrap();
        fs::write(&entry, b"entry v2").unwrap();
        let upgraded = adapter_sha256(&config).unwrap();
        assert_ne!(approved, upgraded);
        fs::write(&node, b"node v2").unwrap();
        assert_ne!(upgraded, adapter_sha256(&config).unwrap());
        let installed = adapter_sha256(&config).unwrap();
        fs::write(
            directory.path().join("package.json"),
            b"{\"version\":\"2.0\"}",
        )
        .unwrap();
        assert_ne!(installed, adapter_sha256(&config).unwrap());
    }

    #[test]
    fn same_path_upgrade_invalidates_approved_work_before_process_launch() {
        use hmesh_core::{AgentCard, Envelope, TaskStatus, TaskSubmit};
        use uuid::Uuid;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let entry = root.join("adapter");
        fs::write(&entry, b"adapter v1").unwrap();
        let node = Uuid::new_v4();
        let id = Uuid::new_v4();
        let config: AgentConfig = serde_json::from_value(json!({
            "agent":{"name":"fixture","harness":"acp","project_id":"demo"},
            "project":{"root":root,"allowed_tools":["read"]},
            "adapter":{"executable":entry},
        }))
        .unwrap();
        let card: AgentCard = serde_json::from_value(json!({
            "agent_id":id,"node_id":node,"name":"fixture","harness":"acp",
            "project_ids":["demo"],"availability":"idle","capabilities":[],
            "probe":{"installed":true,"version_supported":true,"protocol_probe":"fixture","authentication":"fixture","managed_run":"passed","streaming":"fixture","cancel":"fixture","session_resume":"fixture"},
        })).unwrap();
        let store = Store::open(&root.join("state.sqlite3")).unwrap();
        store.register_agent(&card, &config).unwrap();
        let request = Envelope::new(node, "task.submit", TaskSubmit::new(id, "demo", "fixture"));
        let pending = store.admit(node, &request, true, 20).unwrap();
        let binding = current_binding(&store, root, &pending, &config).unwrap();
        store
            .approve_pending_with_binding(pending.task_id, 600, &binding)
            .unwrap();
        fs::write(&entry, b"adapter v2").unwrap();

        let claimed = store.claim_next().unwrap().unwrap();
        assert!(!check_current_binding(&store, root, &claimed, &config).unwrap());
        let stopped = store.task(pending.task_id).unwrap();
        assert_eq!(stopped.status, TaskStatus::Failed);
        let reason = store.approval_stop(&stopped).unwrap().unwrap();
        assert_eq!(reason.reason, ApprovalStop::ExecutionConfigurationChanged);
        assert_eq!(reason.attempt_id, claimed.last_attempt_id);
    }
}
