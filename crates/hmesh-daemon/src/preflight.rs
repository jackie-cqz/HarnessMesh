//! Read-only checks for an exact task. They never reserve a request or grant access.
use super::*;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub code: String,
    pub passed: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub field: Option<String>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub ready: bool,
    pub agent_id: Uuid,
    pub project_id: String,
    pub requires_approval: bool,
    pub configuration_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_version: Option<hmesh_runtime::git_version::GitInspection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exportable_artifacts: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_recipe: Option<hmesh_core::test_recipe::RecipeCard>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolchain: Option<hmesh_core::executor_capability::ToolchainEvidence>,
    pub checks: Vec<Check>,
    pub observed_at: i64,
}
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/local/tasks/preflight", post(outgoing))
        .route("/local/tasks/{id}/preflight", get(owner_existing))
        .route("/hmesh/v1/tasks/preflight", post(incoming))
        .route("/hmesh/v1/tasks/{id}/preflight", get(peer_existing))
        .route("/local/agents/{id}/git", get(owner_git))
}
async fn owner_git(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<hmesh_runtime::git_version::GitInspection> {
    s.owner(&headers, &c)?;
    let (_, config) = s.store.agent(id)?;
    Ok(Json(hmesh_runtime::git_version::inspect(&config, None)))
}
fn check(code: &str, passed: bool) -> Check {
    Check {
        code: code.into(),
        passed,
        field: None,
    }
}
pub(super) fn enforce_artifacts(s: &AppState, task: &TaskSubmit) -> Result<()> {
    if let Some(paths) = &task.expected_artifacts {
        let (_, config) = s.store.agent(task.target_agent_id)?;
        if paths
            .iter()
            .any(|path| !config.project.artifact_paths.contains(path))
        {
            return Err(MeshError::new(
                ErrorCode::PermissionDenied,
                "required completion artifact is not declared by the execution owner",
            ));
        }
    }
    Ok(())
}
pub(super) fn enforce_version(s: &AppState, task: &TaskSubmit) -> Result<()> {
    if let Some(version) = &task.git_version {
        let (_, config) = s.store.agent(task.target_agent_id)?;
        hmesh_runtime::git_version::enforce(&config, version).map_err(|_| {
            MeshError::new(
                ErrorCode::PermissionDenied,
                "execution repository does not meet the task Git version restriction",
            )
        })?;
    }
    Ok(())
}
pub(super) fn origin_actor(s: &AppState, task: &TaskRecord) -> Actor {
    Actor {
        node_id: task.origin_node_id,
        owner: task.origin_node_id == s.instance.card.node_id,
    }
}
pub(super) fn inspect_task(
    s: &AppState,
    actor: Actor,
    task: &TaskSubmit,
) -> std::result::Result<Report, ApiError> {
    inspect_with(s, actor, task, InspectQuery::default())
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(default)]
struct InspectQuery {
    observe_git: bool,
    observe_delivery: bool,
}

fn inspect_with(
    s: &AppState,
    actor: Actor,
    task: &TaskSubmit,
    query: InspectQuery,
) -> std::result::Result<Report, ApiError> {
    task.validate()?;
    // Select the approval mode independently of the requested scope.
    let decision = s.task_decision(actor);
    // Do not reveal configuration existence or metadata to an unpaired peer.
    if decision == Decision::Denied {
        return Err(MeshError::new(
            ErrorCode::PermissionDenied,
            "sender is not a currently paired peer",
        )
        .into());
    }
    agent_access::require_use(s, actor, task.target_agent_id, &task.project_id)?;
    if let Err(error) =
        s.store
            .validate_task_replacement(s.instance.card.node_id, actor.node_id, task)
    {
        let code = match error.code {
            ErrorCode::TaskConflict => "ORIGINAL_APPROVAL_STOP_UNCONFIRMED",
            ErrorCode::InvalidInput => "REPLACEMENT_CONSTRAINTS_CHANGED",
            _ => return Err(error.into()),
        };
        return Ok(blocked(task, check(code, false)));
    }
    super::validate_source_session(s, actor, task)?;
    let (agent, config) = s.store.agent(task.target_agent_id)?;
    let mut checks = vec![
        check(
            "PEER_NOT_TRUSTED",
            actor.owner
                || matches!(s.store.peer(actor.node_id), Ok(peer) if peer.status == "trusted"),
        ),
        check("TASK_PERMISSION_DENIED", decision != Decision::Denied),
        check(
            "PROJECT_MISMATCH",
            config.agent.project_id == task.project_id,
        ),
        check(
            "AGENT_UNSUPPORTED",
            agent.probe.installed && agent.probe.version_supported,
        ),
        check(
            "AGENT_NOT_VERIFIED",
            !matches!(agent.availability.as_str(), "disabled" | "retired")
                && (actor.owner
                    || (agent.probe.managed_run == "passed"
                        && matches!(agent.availability.as_str(), "idle" | "busy"))),
        ),
        check(
            "REFERENCES_INVALID",
            hmesh_runtime::inspect_references(&config).is_ok(),
        ),
        check("PROJECT_UNAVAILABLE", config.project.root.is_dir()),
    ];
    if let Some(expected) = &task.expected_tools {
        let mut expected = expected.clone();
        let mut actual = config.project.allowed_tools.clone();
        expected.sort();
        actual.sort();
        checks.push(check("TOOLS_MISMATCH", expected == actual));
    }
    for path in task.expected_artifacts.iter().flatten() {
        checks.push(Check {
            code: "ARTIFACT_NOT_DECLARED".into(),
            passed: config.project.artifact_paths.contains(path),
            field: Some(path.to_string_lossy().into_owned()),
        });
    }
    if let Some(binding) = input_patches::binding(task) {
        checks.push(check(
            "GIT_INPUT_NOT_AUTHORIZED",
            input_patches::permits(s, actor, &binding),
        ));
    }
    let registered_recipe = match test_recipes::resolve(s, actor, task) {
        Ok(Some(recipe)) => {
            checks.push(check(
                "TEST_CHECKER_CHANGED_OR_UNAVAILABLE",
                hmesh_runtime::test_recipe::validate_files(&recipe, &config.project.root).is_ok(),
            ));
            Some(recipe)
        }
        Ok(None) => None,
        Err(error) => {
            let code = match error.code {
                ErrorCode::PermissionDenied => "TEST_RECIPE_NOT_AUTHORIZED",
                _ => "TEST_RECIPE_REVISION_UNAVAILABLE",
            };
            checks.push(check(code, false));
            None
        }
    };
    // Older peers deserialize a strict response. Preserve its shape unless they
    // ask to observe Git or explicitly send a version restriction.
    let git_version = (query.observe_git || task.git_version.is_some())
        .then(|| hmesh_runtime::git_version::inspect(&config, task.git_version.as_ref()));
    if let (Some(inspection), Some(version)) = (&git_version, &task.git_version) {
        checks.extend(
            hmesh_runtime::git_version::version_checks(&config, inspection, version)
                .into_iter()
                .map(|(code, passed)| check(code, passed)),
        );
    }
    let toolchain = if task.network.is_some() {
        let project_matches =
            hmesh_runtime::executor_capability::check_project(task, &config).is_ok();
        checks.push(check("NETWORK_PROJECT_OR_OS_CHANGED", project_matches));
        checks.push(check(
            "EVIDENCE_NOT_AUTHORIZED",
            executor_capability::may_deliver_evidence(s, actor, task, &config),
        ));
        if checks.iter().all(|check| check.passed) {
            match registered_recipe.as_ref().map(|recipe| {
                hmesh_runtime::executor_capability::observe_task(task, &config, recipe)
            }) {
                Some(Ok(observation)) => observation.map(|observed| observed.evidence),
                Some(Err(error)) if error.code == ErrorCode::TaskConflict => {
                    checks.push(check("TOOLCHAIN_FINGERPRINT_CHANGED", false));
                    None
                }
                _ => {
                    checks.push(check("TOOLCHAIN_UNAVAILABLE", false));
                    None
                }
            }
        } else {
            None
        }
    } else {
        None
    };
    Ok(Report {
        ready: checks.iter().all(|c| c.passed),
        agent_id: agent.agent_id,
        project_id: task.project_id.clone(),
        requires_approval: task.requires_approval || decision == Decision::ApprovalRequired,
        configuration_sha256: Some(hmesh_security::sha256_hex(
            &serde_json::to_vec(&config).map_err(internal)?,
        )),
        git_version,
        exportable_artifacts: query.observe_delivery.then(|| {
            artifact_delivery::allowed_paths(s, actor, task, &config)
                .into_iter()
                .map(str::to_owned)
                .collect()
        }),
        test_recipe: registered_recipe.map(|recipe| recipe.card),
        toolchain,
        checks,
        observed_at: now(),
    })
}
fn unavailable(task: &TaskSubmit, error: MeshError) -> Report {
    let code = match error.code {
        ErrorCode::PermissionDenied | ErrorCode::Unauthenticated => "TASK_PERMISSION_DENIED",
        ErrorCode::PeerUnreachable => "PEER_UNREACHABLE",
        ErrorCode::UnsupportedVersion => "PEER_CAPABILITY_REQUIRED",
        _ => "PREFLIGHT_UNAVAILABLE",
    };
    blocked(
        task,
        Check {
            code: code.into(),
            passed: false,
            field: (error.code == ErrorCode::UnsupportedVersion).then_some(error.message),
        },
    )
}

fn blocked(task: &TaskSubmit, check: Check) -> Report {
    Report {
        ready: false,
        agent_id: task.target_agent_id,
        project_id: task.project_id.clone(),
        requires_approval: true,
        configuration_sha256: None,
        git_version: None,
        exportable_artifacts: None,
        test_recipe: None,
        toolchain: None,
        checks: vec![check],
        observed_at: now(),
    }
}
async fn outgoing(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Query(query): Query<InspectQuery>,
    Json(body): Json<RemoteTask>,
) -> ApiResult<Report> {
    let proof = native_delegation::source(&s, &headers, &c, body.peer_id)?;
    body.task.validate()?;
    if body
        .task
        .network
        .as_ref()
        .is_some_and(|network| network.selection.node_id != body.peer_id)
    {
        return Err(
            MeshError::input("preflight target differs from the capability selection").into(),
        );
    }
    let mut envelope = Envelope::new(s.instance.card.node_id, "task.preflight", body.task.clone());
    envelope.request_id = body.request_id;
    envelope.origin_authorization = proof;
    let source_review = body.task.input_patch.as_ref().map(|_| {
        check(
            "GIT_INPUT_SOURCE_REVIEW_REQUIRED",
            s.store
                .require_outbound_input_review(body.peer_id, &envelope)
                .is_ok(),
        )
    });
    if body.peer_id == s.instance.card.node_id {
        if let Some(proof) = proof {
            native_delegation::require_receiver(
                &s,
                s.card().node_id,
                proof,
                hmesh_core::native_delegation::DelegationKind::Task,
                body.task.target_agent_id,
                &body.task.project_id,
            )?;
        }
        if let Some(network) = &body.task.network {
            agent_network::verify_selection(&s, &network.selection, s.card().node_id, proof)?;
        }
        return inspect_with(
            &s,
            Actor {
                node_id: s.instance.card.node_id,
                owner: true,
            },
            &body.task,
            query,
        )
        .map(|report| Json(with_source_review(report, source_review)));
    }
    let peer = s.store.peer(body.peer_id)?;
    if peer.status != "trusted" {
        return Err(MeshError::new(ErrorCode::PermissionDenied, "peer is not trusted").into());
    }
    let client = s.peer_client(&peer)?;
    let mut required = capabilities::for_task(&body.task);
    if proof.is_some() {
        required.push(hmesh_core::native_delegation::FEATURE);
    }
    let available = if required.is_empty() && !query.observe_git && !query.observe_delivery {
        None
    } else {
        match capabilities::probe(&client, body.peer_id).await {
            Ok(reported) => reported,
            Err(error) => return Ok(Json(unavailable(&body.task, error))),
        }
    };
    if let Err(error) = capabilities::check(available.as_ref(), &required) {
        return Ok(Json(unavailable(&body.task, error)));
    }
    // Observational fields are optional for ordinary tasks and omitted for a legacy executor.
    let supports = |feature| {
        available
            .as_ref()
            .is_some_and(|peer| peer.supports(feature))
    };
    let path = match (
        query.observe_git && supports(capabilities::GIT_VERSION),
        query.observe_delivery && supports(capabilities::SNAPSHOT_DELIVERY),
    ) {
        (true, true) => "/hmesh/v1/tasks/preflight?observe_git=true&observe_delivery=true",
        (true, false) => "/hmesh/v1/tasks/preflight?observe_git=true",
        (false, true) => "/hmesh/v1/tasks/preflight?observe_delivery=true",
        (false, false) => "/hmesh/v1/tasks/preflight",
    };
    let result = client.post(path, &envelope).await;
    Ok(Json(with_source_review(
        result.unwrap_or_else(|error| unavailable(&body.task, error)),
        source_review,
    )))
}

fn with_source_review(mut report: Report, review: Option<Check>) -> Report {
    if let Some(review) = review {
        report.ready &= review.passed;
        report.checks.push(review);
    }
    report
}
async fn incoming(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Query(query): Query<InspectQuery>,
    Json(envelope): Json<Envelope<TaskSubmit>>,
) -> ApiResult<Report> {
    let actor = s.actor(&headers, &c)?;
    if let Some(proof) = envelope.origin_authorization {
        native_delegation::require_receiver(
            &s,
            actor.node_id,
            proof,
            hmesh_core::native_delegation::DelegationKind::Task,
            envelope.payload.target_agent_id,
            &envelope.payload.project_id,
        )?;
    } else {
        native_delegation::require_legacy_allowed(&s, actor, envelope.payload.target_agent_id)?;
    }
    envelope.validate(actor.node_id, "task.preflight")?;
    capabilities::check_ledger(&s, envelope.expected_ledger)?;
    if let Some(network) = &envelope.payload.network {
        agent_network::verify_selection(
            &s,
            &network.selection,
            actor.node_id,
            envelope.origin_authorization,
        )?;
    }
    inspect_with(&s, actor, &envelope.payload, query).map(Json)
}
async fn owner_existing(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<Report> {
    s.owner(&headers, &c)?;
    if let Some(client) = outbound_client(&s, id)? {
        let (_, envelope) = s.store.outbound_request(id)?;
        let result = client.get(&format!("/hmesh/v1/tasks/{id}/preflight")).await;
        Ok(Json(result.unwrap_or_else(|error| {
            unavailable(&envelope.payload, error)
        })))
    } else {
        let task = s.store.task(id)?;
        inspect_task(&s, origin_actor(&s, &task), &task.request).map(Json)
    }
}
async fn peer_existing(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<Report> {
    let actor = s.actor(&headers, &c)?;
    let task = s.task_access(actor, id)?;
    inspect_task(&s, actor, &task.request).map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, AppState, TaskSubmit) {
        let root = tempfile::tempdir().unwrap();
        let mut options = NodeConfig::default();
        options.node.listen_port = 0;
        let instance = Arc::new(Instance::init(&root.path().join("node"), options).unwrap());
        let store = Store::open(&instance.dir.join("state.sqlite3")).unwrap();
        let (shutdown, _) = watch::channel(false);
        let state = AppState::load(instance, store, shutdown).unwrap();
        let config: AgentConfig = serde_json::from_value(json!({
            "agent":{"name":"preflight-fixture","harness":"acp","project_id":"fixture","mode":"managed"},
            "project":{"root":root.path(),"allowed_tools":["read","write"],"artifact_paths":["out/existing.json"]},
            "adapter":{"executable":std::env::current_exe().unwrap()}
        })).unwrap();
        let id = Uuid::new_v4();
        let card: AgentCard = serde_json::from_value(json!({
            "agent_id":id,"node_id":state.instance.card.node_id,"name":"preflight-fixture","harness":"acp","project_ids":["fixture"],"availability":"idle","capabilities":[],
            "probe":{"installed":true,"version":"fixture","version_supported":true,"protocol_probe":"fixture","authentication":"fixture","managed_run":"passed","streaming":"fixture","cancel":"fixture","session_resume":"fixture","unavailable_reason":null}
        })).unwrap();
        state.store.register_agent(&card, &config).unwrap();
        let mut task = TaskSubmit::new(id, "fixture", "synthetic preflight; do not execute");
        task.expected_artifacts = Some(vec!["out/health.json".into()]);
        (root, state, task)
    }

    #[tokio::test]
    async fn originating_peer_can_read_summary_but_not_a_flagged_workspace_patch() {
        let (root, state, mut request) = fixture();
        let peer = Instance::init(&root.path().join("peer"), NodeConfig::default()).unwrap();
        state.store.trust_peer(&peer.card).unwrap();
        state
            .store
            .set_agent_access(&AgentAccess {
                peer_id: peer.card.node_id,
                agent_id: request.target_agent_id,
                project_id: request.project_id.clone(),
                mode: AgentAccessMode::Use,
            })
            .unwrap();
        request.source_session_id = Some(Uuid::new_v4());
        let id = request.task_id;
        let envelope = Envelope::new(peer.card.node_id, "task.submit", request);
        state
            .store
            .admit(state.instance.card.node_id, &envelope, false, 20)
            .unwrap();
        let workspace =
            json!({"state":"review","patch":"synthetic patch","patch_contains_credential":true});
        state.store.workspace_put(id, &workspace).unwrap();
        let connection = ConnectionIdentity {
            address: "127.0.0.1:1234".parse().unwrap(),
            fingerprint: Some(peer.card.fingerprint.clone()),
        };
        let read = |diff| {
            peer_task_workspace(
                State(state.clone()),
                Extension(connection.clone()),
                HeaderMap::new(),
                Path(id),
                Query(WorkspaceQuery {
                    diff,
                    ..Default::default()
                }),
            )
        };
        let summary = read(false).await.unwrap().0;
        assert_eq!(summary["state"], "review");
        assert!(summary.get("patch").is_none());
        assert_eq!(
            read(true).await.unwrap_err().0.code,
            ErrorCode::PermissionDenied
        );
    }

    #[test]
    fn missing_artifact_is_blocked_without_reserving_a_task_or_changing_configuration() {
        let (_root, state, task) = fixture();
        let owner = Actor {
            node_id: state.instance.card.node_id,
            owner: true,
        };
        let before =
            serde_json::to_value(state.store.agent(task.target_agent_id).unwrap().1).unwrap();
        let report = inspect_task(&state, owner, &task).unwrap();
        assert!(!report.ready);
        assert!(
            report
                .checks
                .iter()
                .any(|c| c.code == "ARTIFACT_NOT_DECLARED" && !c.passed)
        );
        assert!(state.store.tasks().unwrap().is_empty());
        assert!(state.store.outbound_tasks().unwrap().is_empty());
        assert_eq!(
            before,
            serde_json::to_value(state.store.agent(task.target_agent_id).unwrap().1).unwrap()
        );
        let envelope = Envelope::new(owner.node_id, "task.submit", task.clone());
        assert_eq!(
            admit_task(&state, owner, envelope).unwrap_err().0.code,
            ErrorCode::PermissionDenied
        );
        assert!(state.store.tasks().unwrap().is_empty());
        state
            .store
            .set_artifact_paths(
                task.target_agent_id,
                &["out/existing.json".into(), "out/health.json".into()],
            )
            .unwrap();
        assert!(inspect_task(&state, owner, &task).unwrap().ready);
        assert!(state.store.tasks().unwrap().is_empty());
    }

    #[tokio::test]
    async fn changed_declaration_blocks_approval_and_execution_of_the_original_task() {
        let (_root, state, mut task) = fixture();
        // The sender opts in to local confirmation so the task waits for approval.
        task.requires_approval = true;
        state
            .store
            .set_artifact_paths(task.target_agent_id, &["out/health.json".into()])
            .unwrap();
        let owner = Actor {
            node_id: state.instance.card.node_id,
            owner: true,
        };
        let admitted = admit_task(
            &state,
            owner,
            Envelope::new(owner.node_id, "task.submit", task.clone()),
        )
        .unwrap();
        state
            .store
            .set_artifact_paths(task.target_agent_id, &[])
            .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            format!("Bearer {}", state.instance.owner_token())
                .parse()
                .unwrap(),
        );
        let connection = ConnectionIdentity {
            address: "127.0.0.1:1234".parse().unwrap(),
            fingerprint: Some(state.instance.card.fingerprint.clone()),
        };
        let denied = approve_task(
            State(state.clone()),
            Extension(connection),
            headers,
            Path(admitted.task_id),
        )
        .await
        .unwrap_err();
        assert_eq!(denied.0.code, ErrorCode::PermissionDenied);
        assert_eq!(
            state.store.task(admitted.task_id).unwrap().status,
            TaskStatus::PendingApproval
        );
        assert!(state.authorize_execution(&admitted).is_err());
        assert!(
            state
                .store
                .task(admitted.task_id)
                .unwrap()
                .last_attempt_id
                .is_none()
        );
    }

    #[test]
    fn unrelated_peers_cannot_probe_agent_configuration_and_tool_changes_block_readiness() {
        let (_root, state, mut task) = fixture();
        let peer = Actor {
            node_id: Uuid::new_v4(),
            owner: false,
        };
        assert_eq!(
            inspect_task(&state, peer, &task).unwrap_err().0.code,
            ErrorCode::PermissionDenied
        );
        task.target_agent_id = Uuid::new_v4();
        assert_eq!(
            inspect_task(&state, peer, &task).unwrap_err().0.code,
            ErrorCode::PermissionDenied
        );
        let (_root, state, mut task) = fixture();
        task.expected_artifacts = None;
        task.expected_tools = Some(vec!["read".into()]);
        let report = inspect_task(
            &state,
            Actor {
                node_id: state.instance.card.node_id,
                owner: true,
            },
            &task,
        )
        .unwrap();
        assert!(
            !report.ready
                && report
                    .checks
                    .iter()
                    .any(|c| c.code == "TOOLS_MISMATCH" && !c.passed)
        );
    }

    #[tokio::test]
    async fn selected_project_and_toolchain_are_rechecked_before_launch() {
        use hmesh_core::{
            executor_capability::NetworkTaskContract,
            task_approval::ApprovalStop,
            test_recipe::{EVIDENCE_PATH, TestRecipe},
        };

        let (root, state, mut task) = fixture();
        let project = root.path().join("network-project");
        std::fs::create_dir(&project).unwrap();
        let git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .filter(|path| path.is_absolute())
            .map(|path| path.join(if cfg!(windows) { "git.exe" } else { "git" }))
            .find(|path| path.is_file())
            .unwrap();
        let git_output = |args: &[&str]| {
            let output = std::process::Command::new(&git)
                .arg("-C")
                .arg(&project)
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        git_output(&["init", "-b", "main"]);
        git_output(&["commit", "--allow-empty", "-m", "network fixture"]);
        let commit = git_output(&["rev-parse", "HEAD"]);

        let node = state.card().node_id;
        let owner = Actor {
            node_id: node,
            owner: true,
        };
        let (mut card, mut config) = state.store.agent(task.target_agent_id).unwrap();
        card.agent_id = Uuid::new_v4();
        card.name = "network-test".into();
        card.project_ids = vec!["network-test".into()];
        config.agent.name = card.name.clone();
        config.agent.project_id = "network-test".into();
        config.project.root = project;
        config.project.git_executable = Some(git.clone());
        config.project.logical_ref = Some("example-app".into());
        config.project.artifact_paths = vec![EVIDENCE_PATH.into()];
        state.store.register_agent(&card, &config).unwrap();
        task.target_agent_id = card.agent_id;
        task.project_id = config.agent.project_id.clone();
        let checker = root.path().join("reviewed-checker.txt");
        let checker_bytes = b"fixed fixture checker; never launch";
        std::fs::write(&checker, checker_bytes).unwrap();
        let mut recipe: TestRecipe = serde_json::from_value(json!({
            "card":{
                "reference":{"recipe_id":"fixture-tests","revision":1},
                "agent_id":card.agent_id,"project_id":task.project_id,
                "checker_sha256":hmesh_security::sha256_hex(checker_bytes)
            },
            "runner":git,"checker":checker,
        }))
        .unwrap();
        state.store.register_test_recipe(&recipe).unwrap();
        task.expected_artifacts = Some(vec![EVIDENCE_PATH.into()]);
        task.requires_approval = true;
        task.git_version = Some(GitVersionRequirement::Pinned {
            commit: commit.clone(),
        });
        task.test_recipe = Some(recipe.card.reference.clone());
        // This fixture tests live checks after selection authentication. Directory
        // tests independently enforce the selection HMAC and its audience.
        let mut network: NetworkTaskContract = serde_json::from_value(json!({
            "selection":{
                "node_id":node,"agent_id":card.agent_id,"project_id":task.project_id,
                "sender_node_id":node,"origin":null,
                "publication":{"epoch":Uuid::new_v4(),"revision":1},
                "expires_at":now() + 300,"seal":"","toolchain_sha256":"a".repeat(64),
                "query":{"operation":"test","project_ref":"example-app","requirements":{
                    "git_commit":commit,"recipe":{"key":"fixture-tests","revision":1},
                    "artifact_kind":"test-evidence","toolchain":{"key":"windows-sdk","version":"10.0.26100"}
                }}
            }
        })).unwrap();
        task.network = Some(network.clone());
        let blocked = inspect_task(&state, owner, &task).unwrap();
        assert!(!blocked.ready);
        assert!(
            blocked
                .checks
                .iter()
                .any(|check| check.code == "TOOLCHAIN_UNAVAILABLE" && !check.passed)
        );
        assert!(executor_capability::enforce_task(&state, owner, &task).is_err());

        network.selection.query.requirements.toolchain = None;
        network.selection.toolchain_sha256 = None;
        task.network = Some(network);
        config.project.logical_ref = Some("renamed".into());
        state.store.replace_agent(&card, &config).unwrap();
        assert!(executor_capability::enforce_task(&state, owner, &task).is_err());
        assert!(!inspect_task(&state, owner, &task).unwrap().ready);
        config.project.logical_ref = Some("example-app".into());
        state.store.replace_agent(&card, &config).unwrap();
        assert!(inspect_task(&state, owner, &task).unwrap().ready);
        let admit = |task: TaskSubmit| {
            state
                .store
                .admit(node, &Envelope::new(node, "task.submit", task), true, 5)
                .unwrap()
        };
        let queued = admit(task.clone());
        task.task_id = Uuid::new_v4();
        let pending = admit(task.clone());
        let binding = hmesh_runtime::task_approval::current_binding(
            &state.store,
            &state.instance.dir,
            &queued,
            &config,
        )
        .unwrap();
        state
            .store
            .approve_pending_with_binding(queued.task_id, 600, &binding)
            .unwrap();

        recipe.card.reference.revision = 2;
        state.store.register_test_recipe(&recipe).unwrap();
        assert!(executor_capability::enforce_task(&state, owner, &task).is_err());
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            format!("Bearer {}", state.instance.owner_token())
                .parse()
                .unwrap(),
        );
        let connection = ConnectionIdentity {
            address: "127.0.0.1:1234".parse().unwrap(),
            fingerprint: Some(state.card().fingerprint.clone()),
        };
        assert_eq!(
            approve_task(
                State(state.clone()),
                Extension(connection),
                headers,
                Path(pending.task_id)
            )
            .await
            .unwrap_err()
            .0
            .code,
            ErrorCode::PermissionDenied
        );
        assert!(
            state
                .store
                .task(pending.task_id)
                .unwrap()
                .last_attempt_id
                .is_none()
        );

        let (shutdown, receiver) = watch::channel(false);
        let executor = tokio::spawn(hmesh_runtime::run_queue(
            state.store.clone(),
            state.instance.dir.clone(),
            state.instance.config.runtime.clone(),
            Arc::new(|_| Ok(())),
            None,
            receiver,
        ));
        let stopped = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let state = state.store.task(queued.task_id).unwrap();
                if state.status.is_terminal() {
                    break state;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        shutdown.send(true).unwrap();
        executor.await.unwrap();
        assert_eq!(stopped.status, TaskStatus::Failed);
        assert_eq!(
            state.store.approval_stop(&stopped).unwrap().unwrap().reason,
            ApprovalStop::ExecutionConfigurationChanged
        );
        assert!(state.store.workspace(stopped.task_id).unwrap().is_none());
    }

    #[tokio::test]
    async fn git_observations_are_optional_but_restrictions_block_admission_approval_and_execution()
    {
        let (root, state, mut task) = fixture();
        task.expected_artifacts = None;
        let owner = Actor {
            node_id: state.instance.card.node_id,
            owner: true,
        };
        let report = inspect_task(&state, owner, &task).unwrap();
        assert!(report.ready);
        assert!(
            serde_json::to_value(report)
                .unwrap()
                .get("git_version")
                .is_none()
        );
        let observed = inspect_with(
            &state,
            owner,
            &task,
            InspectQuery {
                observe_git: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(observed.ready && !observed.git_version.unwrap().available);
        let project = root.path().join("git-project");
        std::fs::create_dir(&project).unwrap();
        let executable = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .filter(|p| p.is_absolute())
            .map(|p| p.join(if cfg!(windows) { "git.exe" } else { "git" }))
            .find(|p| p.is_file())
            .unwrap();
        let git = |args: &[&str]| {
            let result = std::process::Command::new(&executable)
                .arg("-C")
                .arg(&project)
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(result.status.success());
            String::from_utf8(result.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "-b", "main"]);
        git(&["commit", "--allow-empty", "-m", "first"]);
        let first = git(&["rev-parse", "HEAD"]);
        let (mut card, mut config) = state.store.agent(task.target_agent_id).unwrap();
        card.agent_id = Uuid::new_v4();
        card.project_ids = vec!["git-fixture".into()];
        card.name = "git-fixture".into();
        config.agent.name = "git-fixture".into();
        config.agent.project_id = "git-fixture".into();
        config.project.root = project.clone();
        config.project.git_executable = Some(executable.clone());
        state.store.register_agent(&card, &config).unwrap();
        task.target_agent_id = card.agent_id;
        task.project_id = "git-fixture".into();
        task.git_version = Some(GitVersionRequirement::Current {
            expected_commit: Some("0".repeat(40)),
            require_clean: false,
        });
        let report = inspect_task(&state, owner, &task).unwrap();
        assert!(!report.ready);
        assert!(
            report
                .checks
                .iter()
                .any(|c| c.code == "GIT_COMMIT_MISMATCH" && !c.passed)
        );
        assert_eq!(report.git_version.unwrap().current.unwrap().commit, first);
        assert!(
            admit_task(
                &state,
                owner,
                Envelope::new(owner.node_id, "task.submit", task.clone())
            )
            .is_err()
        );
        assert!(state.store.tasks().unwrap().is_empty());
        task.git_version = Some(GitVersionRequirement::Current {
            expected_commit: Some(first),
            require_clean: false,
        });
        task.requires_approval = true;
        assert!(inspect_task(&state, owner, &task).unwrap().ready);
        let admitted = admit_task(
            &state,
            owner,
            Envelope::new(owner.node_id, "task.submit", task),
        )
        .unwrap();
        git(&["commit", "--allow-empty", "-m", "changed before approval"]);
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            format!("Bearer {}", state.instance.owner_token())
                .parse()
                .unwrap(),
        );
        let connection = ConnectionIdentity {
            address: "127.0.0.1:1234".parse().unwrap(),
            fingerprint: Some(state.instance.card.fingerprint.clone()),
        };
        assert!(
            approve_task(
                State(state.clone()),
                Extension(connection),
                headers,
                Path(admitted.task_id)
            )
            .await
            .is_err()
        );
        assert_eq!(
            state.store.task(admitted.task_id).unwrap().status,
            TaskStatus::PendingApproval
        );
        assert!(enforce_version(&state, &admitted.request).is_err());
        assert!(state.store.workspace(admitted.task_id).unwrap().is_none());
    }
}
