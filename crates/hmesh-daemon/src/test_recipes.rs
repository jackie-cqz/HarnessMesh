use super::*;
use hmesh_core::test_recipe::{
    DELIVERY_OBSERVATION, EVIDENCE_PATH, RecipeCard, RecipeRef, TestDelivery, TestEvidence,
    TestRecipe, TestSealState, TestVerdict,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/local/test-recipes", get(owner_list).post(register))
        .route("/hmesh/v1/test-recipes", get(peer_list))
        .route("/local/tasks/{id}/test-delivery", get(owner_delivery))
        .route("/hmesh/v1/tasks/{id}/test-delivery", get(peer_delivery))
}

async fn owner_delivery(
    State(s): State<AppState>,
    Extension(connection): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<Option<TestDelivery>> {
    s.owner(&headers, &connection)?;
    if let Some(client) = outbound_client(&s, id)? {
        let peer = s
            .store
            .outbound_peer(id)?
            .ok_or_else(|| internal("outbound peer missing"))?;
        capabilities::require(&client, peer, &[DELIVERY_OBSERVATION]).await?;
        return Ok(Json(
            client
                .get(&format!("/hmesh/v1/tasks/{id}/test-delivery"))
                .await?,
        ));
    }
    let actor = Actor {
        node_id: s.instance.card.node_id,
        owner: true,
    };
    Ok(Json(delivery(&s, actor, &s.store.task(id)?)?))
}

async fn peer_delivery(
    State(s): State<AppState>,
    Extension(connection): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<Option<TestDelivery>> {
    let actor = s.actor(&headers, &connection)?;
    let task = s.task_access(actor, id)?;
    Ok(Json(delivery(&s, actor, &task)?))
}

pub(super) fn delivery(
    s: &AppState,
    actor: Actor,
    task: &TaskRecord,
) -> Result<Option<TestDelivery>> {
    if task.request.test_recipe.is_none() {
        return Ok(None);
    }
    check_evidence_access(s, actor, task)?;
    s.store.test_delivery(task)
}

fn check_evidence_access(s: &AppState, actor: Actor, task: &TaskRecord) -> Result<()> {
    let (_, config) = s.store.agent(task.agent_id)?;
    if !artifact_delivery::allowed_paths(s, actor, &task.request, &config).contains(&EVIDENCE_PATH)
    {
        return Err(MeshError::new(
            ErrorCode::PermissionDenied,
            "test evidence is not currently authorized",
        ));
    }
    Ok(())
}

fn permitted(policy: &Policy, actor: Actor, recipe: &RecipeRef) -> bool {
    actor.owner
        || policy
            .test_recipe_grants
            .iter()
            .any(|g| g.peer == actor.node_id && &g.recipe == recipe)
}

pub(super) fn resolve(s: &AppState, actor: Actor, task: &TaskSubmit) -> Result<Option<TestRecipe>> {
    let Some(reference) = &task.test_recipe else {
        return Ok(None);
    };
    if !agent_access::can_use(s, actor, task.target_agent_id, &task.project_id)
        || !permitted(&s.current_policy(), actor, reference)
    {
        return Err(MeshError::new(
            ErrorCode::PermissionDenied,
            "peer is not authorized for this test recipe revision",
        ));
    }
    let recipe = s.store.active_test_recipe(reference)?;
    if recipe.card.agent_id != task.target_agent_id || recipe.card.project_id != task.project_id {
        return Err(MeshError::new(
            ErrorCode::PermissionDenied,
            "test recipe is scoped to another Agent or project",
        ));
    }
    Ok(Some(recipe))
}

fn list(s: &AppState, actor: Actor) -> Result<Vec<RecipeCard>> {
    let policy = s.current_policy();
    Ok(s.store
        .active_test_recipes()?
        .into_iter()
        .filter(|recipe| {
            permitted(&policy, actor, &recipe.card.reference)
                && agent_access::can_use(s, actor, recipe.card.agent_id, &recipe.card.project_id)
        })
        .map(|recipe| recipe.card)
        .collect())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListQuery {
    peer_id: Option<Uuid>,
}

async fn owner_list(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
) -> ApiResult<Vec<RecipeCard>> {
    s.owner(&headers, &c)?;
    if let Some(id) = query.peer_id.filter(|id| *id != s.instance.card.node_id) {
        let peer = s.store.peer(id)?;
        if peer.status != "trusted" {
            return Err(MeshError::new(ErrorCode::PermissionDenied, "peer is not trusted").into());
        }
        let client = s.peer_client(&peer)?;
        capabilities::require(&client, id, &[capabilities::TEST_RECIPES]).await?;
        return Ok(Json(client.get("/hmesh/v1/test-recipes").await?));
    }
    Ok(Json(list(&s, s.actor(&headers, &c)?)?))
}

async fn peer_list(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
) -> ApiResult<Vec<RecipeCard>> {
    Ok(Json(list(&s, s.actor(&headers, &c)?)?))
}

async fn register(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    headers: HeaderMap,
    Json(recipe): Json<TestRecipe>,
) -> ApiResult<RecipeCard> {
    s.owner(&headers, &c)?;
    let (_, config) = s.store.agent(recipe.card.agent_id)?;
    if recipe.card.project_id != config.agent.project_id {
        return Err(
            MeshError::input("test recipe project does not match the registered Agent").into(),
        );
    }
    hmesh_runtime::test_recipe::validate_files(&recipe, &config.project.root)
        .map_err(|e| MeshError::input(e.to_string()))?;
    s.store.register_test_recipe(&recipe)?;
    s.agent_network.changed.notify_one();
    s.store.audit(
        Some(s.instance.card.node_id),
        "test_recipe.register",
        &recipe.card.reference.recipe_id,
        "registered",
        Uuid::new_v4(),
    )?;
    Ok(Json(recipe.card))
}

/// Evaluate the sealed checker output. The task verifier controls which
/// predicates can run and which projection each caller may receive.
pub(super) fn evaluate(
    s: &AppState,
    task: &TaskRecord,
    expected: Option<&Value>,
) -> std::result::Result<Value, ApiError> {
    let id = task.task_id;
    if let Some(observation) = s.store.test_delivery(task)?
        && observation.state != TestSealState::Sealed
    {
        return Ok(json!({"source":"test-delivery","passed":false,"task_id":id,
            "attempt_id":observation.attempt_id,"test_delivery":observation}));
    }
    let set = s
        .store
        .artifact_set(id)?
        .filter(|set| Some(set.attempt_id) == task.last_attempt_id)
        .ok_or_else(|| MeshError::input("task has no sealed evidence for this attempt"))?;
    let entry = set
        .entries
        .iter()
        .find(|file| file.name == EVIDENCE_PATH)
        .ok_or_else(|| MeshError::input("sealed test evidence is unavailable"))?;
    let bytes = entry.bytes.as_deref().ok_or_else(|| {
        MeshError::input(match entry.error.as_deref() {
            Some("snapshot_corrupt") => "test evidence bytes do not match the sealed manifest",
            Some("purged_by_owner") => "sealed test evidence was purged by owner retention",
            Some("expired") => "sealed test evidence has expired",
            _ => "sealed test evidence is unavailable",
        })
    })?;
    let receipt: TestEvidence = serde_json::from_slice(bytes).map_err(internal)?;
    if receipt.task_id != id
        || receipt.attempt_id != set.attempt_id
        || Some(&receipt.recipe.reference) != task.request.test_recipe.as_ref()
    {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "test evidence does not match the requested attempt",
        )
        .into());
    }
    let artifact =
        json!({"name":EVIDENCE_PATH,"sha256":entry.sha256,"size_bytes":entry.size_bytes});
    let mut value = match expected {
        Some(expected) => hmesh_runtime::verification::verify_bytes(bytes, artifact, expected)
            .map_err(internal)?,
        None => json!({"artifact":artifact,"passed":true}),
    };
    value["passed"] = json!(
        value["passed"] == true
            && receipt.verdict == TestVerdict::Passed
            && task.status == TaskStatus::Succeeded
            && receipt.exit_code == Some(0)
            && receipt
                .tests
                .as_ref()
                .is_some_and(|counts| counts.total > 0 && counts.failed == 0)
    );
    value["source"] = json!("test-recipe");
    value["task_id"] = json!(id);
    value["attempt_id"] = json!(set.attempt_id);
    value["configuration_sha256"] = json!(set.configuration_sha256);
    value["test_evidence"] = json!(receipt);
    Ok(value)
}
