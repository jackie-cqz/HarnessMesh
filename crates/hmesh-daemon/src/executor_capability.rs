//! Read-only evaluation of executor capabilities and fixed-task restrictions.
use super::{Actor, AppState, artifact_delivery, test_recipes};
use hmesh_core::{
    AgentConfig, ErrorCode, GitVersionRequirement, MeshError, Result, TaskSubmit,
    agent_network::{CandidateCheck, CandidateOperation, CandidateQuery},
    now,
    test_recipe::{EVIDENCE_PATH, RecipeRef},
};
use hmesh_runtime::{executor_capability as runtime, git_version};
use uuid::Uuid;

pub(super) fn project_bindings(s: &AppState, reference: &str) -> Result<Vec<(Uuid, String)>> {
    let mut bindings = Vec::new();
    for card in s.store.agents()? {
        let (_, config) = s.store.agent(card.agent_id)?;
        if config.project.logical_ref.as_deref() == Some(reference) {
            bindings.push((card.agent_id, config.agent.project_id));
        }
    }
    Ok(bindings)
}

fn observed(code: &str, passed: bool) -> CandidateCheck {
    CandidateCheck {
        code: code.into(),
        passed,
        observed_at: Some(now()),
        fingerprint_sha256: None,
    }
}

/// The caller checks discovery rights and use/profile scope before evaluating
/// expensive facts. Errors and paths from local probes stay on this node.
pub(super) fn inspect_candidate(
    s: &AppState,
    actor: Actor,
    query: &CandidateQuery,
    agent: Uuid,
    project: &str,
) -> Result<Vec<CandidateCheck>> {
    let (_, config) = s.store.agent(agent)?;
    let requirements = &query.requirements;
    let mut checks = vec![observed(
        "PROJECT_BINDING_CHANGED",
        config.agent.project_id == project
            && config.project.logical_ref.as_deref() == Some(query.project_ref.as_str()),
    )];
    if let Some(os) = &requirements.os {
        checks.push(observed("OS_MISMATCH", os == std::env::consts::OS));
    }
    if query.operation == CandidateOperation::Session || checks.iter().any(|check| !check.passed) {
        return Ok(checks);
    }

    let mut task = TaskSubmit::new(agent, project, "capability observation");
    task.requires_approval = true;
    task.expected_artifacts = Some(vec![EVIDENCE_PATH.into()]);
    task.test_recipe = requirements.recipe.as_ref().map(|recipe| RecipeRef {
        recipe_id: recipe.key.clone(),
        revision: recipe.revision,
    });
    let recipe = match test_recipes::resolve(s, actor, &task) {
        Ok(Some(recipe)) => recipe,
        Ok(None) => {
            checks.push(observed("TEST_RECIPE_UNAVAILABLE", false));
            return Ok(checks);
        }
        Err(error) => {
            let code = if error.code == ErrorCode::PermissionDenied {
                "TEST_RECIPE_NOT_AUTHORIZED"
            } else {
                "TEST_RECIPE_UNAVAILABLE"
            };
            checks.push(observed(code, false));
            return Ok(checks);
        }
    };
    if let Some(artifact_kind) = &requirements.artifact_kind {
        checks.push(observed(
            "ARTIFACT_KIND_UNSUPPORTED",
            artifact_kind == "test-evidence",
        ));
    }
    checks.push(observed(
        "EVIDENCE_NOT_AUTHORIZED",
        may_deliver_evidence(s, actor, &task, &config),
    ));
    if checks.iter().any(|check| !check.passed) {
        return Ok(checks);
    }

    checks.push(observed(
        "TEST_CHECKER_CHANGED_OR_UNAVAILABLE",
        hmesh_runtime::test_recipe::validate_files(&recipe, &config.project.root).is_ok(),
    ));
    if let Some(commit) = &requirements.git_commit {
        let version = GitVersionRequirement::Pinned {
            commit: commit.clone(),
        };
        checks.push(observed(
            "GIT_COMMIT_UNAVAILABLE",
            git_version::enforce(&config, &version).is_ok(),
        ));
    }
    if checks.iter().all(|check| check.passed)
        && let Some(requirement) = &requirements.toolchain
    {
        let observation = runtime::observe(&recipe, &config.project.root, requirement).ok();
        let mut check = observed("TOOLCHAIN_UNAVAILABLE", observation.is_some());
        check.fingerprint_sha256 = observation.map(|value| value.evidence.fingerprint_sha256);
        checks.push(check);
    }
    Ok(checks)
}

pub(super) fn may_deliver_evidence(
    s: &AppState,
    actor: Actor,
    task: &TaskSubmit,
    config: &AgentConfig,
) -> bool {
    artifact_delivery::allowed_paths(s, actor, task, config).contains(&EVIDENCE_PATH)
}

pub(super) fn enforce_evidence(s: &AppState, actor: Actor, task: &TaskSubmit) -> Result<()> {
    if task.network.is_none() {
        return Ok(());
    }
    let (_, config) = s.store.agent(task.target_agent_id)?;
    if !may_deliver_evidence(s, actor, task, &config) {
        return Err(MeshError::new(
            ErrorCode::PermissionDenied,
            "test evidence is not currently authorized for the selected target",
        ));
    }
    Ok(())
}

pub(super) fn enforce_task(s: &AppState, actor: Actor, task: &TaskSubmit) -> Result<()> {
    if task.network.is_none() {
        return Ok(());
    }
    enforce_evidence(s, actor, task)?;
    let (_, config) = s.store.agent(task.target_agent_id)?;
    let recipe = test_recipes::resolve(s, actor, task)?
        .ok_or_else(|| MeshError::input("the selected fixed test recipe is missing"))?;
    runtime::observe_task(task, &config, &recipe)?;
    Ok(())
}
