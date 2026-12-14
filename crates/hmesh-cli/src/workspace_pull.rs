//! Owner-only return path. Every preview and confirmation reads the original
//! receipt and pulls the delta from the same attempt under current grants.
use super::*;
use anyhow::ensure;
use hmesh_core::input_patch::{CHUNK_BYTES, MAX_BYTES};
use hmesh_runtime::workspace_return::ReturnPlan;
use hmesh_security::sha256_hex;

struct Expected<'a> {
    task: Uuid,
    attempt: Uuid,
    commit: &'a str,
    input: Option<&'a str>,
}
impl Expected<'_> {
    async fn download(&self, client: &hmesh_transport::Client) -> Result<String> {
        let mut delta = String::new();
        let mut identity = None;
        loop {
            let offset = delta.len();
            let page: Value = client
                .get(&format!(
                    "/local/tasks/{}/workspace?output_only=true&diff=true&offset={offset}",
                    self.task
                ))
                .await?;
            let size = page["patch_size_bytes"]
                .as_u64()
                .context("missing output size")?;
            let sha = page["patch_sha256"]
                .as_str()
                .context("missing output digest")?;
            let data = page["patch"].as_str().context("missing workspace delta")?;
            ensure!(
                page["patch_basis"] == "after_input"
                    && page["patch_includes_input"] == false
                    && page["task_id"] == json!(self.task)
                    && page["attempt_id"] == json!(self.attempt)
                    && page["base_commit"] == self.commit
                    && page["actual_git"]["commit"] == self.commit
                    && page["input_patch_sha256"] == json!(self.input)
                    && page["patch_offset"] == offset
                    && size <= MAX_BYTES as u64
                    && data.len() <= CHUNK_BYTES
                    && offset + data.len() <= size as usize
                    && identity.get_or_insert_with(|| (size, sha.to_owned()))
                        == &(size, sha.to_owned()),
                "executor did not supply a consistent output-only diff for the confirmed attempt"
            );
            delta.push_str(data);
            if delta.len() == size as usize {
                ensure!(
                    page["patch_next_offset"].is_null() && sha256_hex(delta.as_bytes()) == sha,
                    "workspace diff digest mismatch"
                );
                return Ok(delta);
            }
            ensure!(
                data.len() >= CHUNK_BYTES - 3 && page["patch_next_offset"] == delta.len(),
                "invalid workspace diff cursor"
            );
        }
    }
}

pub(super) async fn run(
    instance: &Instance,
    request: Uuid,
    project: &str,
    confirm: Option<&str>,
) -> Result<Value> {
    let client = local_client(instance)?;
    let status: Value = client.get("/local/status").await?;
    ensure!(
        status["schema_version"] == hmesh_store::SCHEMA_VERSION
            && status["api_features"]
                .as_array()
                .is_some_and(|features| features
                    .iter()
                    .any(|f| f == hmesh_core::input_patch::WORKSPACE_RETURN_FEATURE)),
        "workspace pull requires a Daemon supporting workspace-return-v1"
    );
    let store = hmesh_store::Store::open(&instance.dir.join("state.sqlite3"))?;
    let (peer, envelope) = store.outbound_request(request)?;
    let node = instance.card.node_id;
    ensure!(
        envelope.sender_node_id == node && envelope.request_id == request,
        "wrong source node or request"
    );
    if let Some(origin) = envelope.origin_authorization {
        ensure!(
            store.native_origin(origin.profile_id, peer != node)? == origin,
            "original delegation changed"
        );
    }
    let target = if peer == node {
        instance.card.clone()
    } else {
        let paired = store.peer(peer)?;
        ensure!(paired.status == "trusted", "executor is no longer paired");
        paired.card
    };
    let scope = store.reviewed_source(peer, &envelope)?;
    let task = &envelope.payload;
    let Some(GitVersionRequirement::Pinned { commit }) = &task.git_version else {
        anyhow::bail!("workspace pull requires a pinned Git task");
    };
    let base = commit.to_ascii_lowercase();
    let input = task.input_patch.as_ref();
    let input_sha = input.map(|p| p.sha256.as_str());
    let receipt: Value = client.get(&format!("/local/requests/{request}")).await?;
    let version = &receipt["execution_version"];
    ensure!(
        receipt["observation"] == "confirmed"
            && receipt["status"] == "SUCCEEDED"
            && receipt["request_id"] == json!(request)
            && receipt["task_id"] == json!(task.task_id)
            && receipt["node_id"] == json!(peer)
            && receipt["agent_id"] == json!(task.target_agent_id)
            && receipt["project"] == task.project_id
            && version["requested"] == json!(task.git_version)
            && version["workspace_mode"] == "git-worktree"
            && version["actual_commit"] == base
            && version["applied_input_sha256"] == json!(input_sha)
            && version["requested_input_sha256"] == json!(input_sha),
        "workspace pull requires a confirmed successful execution of the exact commit and input"
    );
    let attempt: Uuid = serde_json::from_value(receipt["attempt_id"].clone())?;
    let delta = Expected {
        task: task.task_id,
        attempt,
        commit: &base,
        input: input_sha,
    }
    .download(&client)
    .await?;
    let manifest = &version["workspace_output"];
    ensure!(
        manifest["sha256"] == sha256_hex(delta.as_bytes()) && manifest["size_bytes"] == delta.len(),
        "workspace output differs from the confirmed execution receipt"
    );
    let selected = store.project(project)?;
    ensure!(!selected.hidden, "source project is hidden");
    let root = fs::canonicalize(&selected.path)?;
    let mut configured_git = None;
    if let Some(source) = &scope {
        ensure!(
            source.source_project_id == project && source.source_root == root,
            "choose the original reviewed source project"
        );
        if let Ok((_, config)) = store.agent(source.source_agent_id) {
            configured_git = config.project.git_executable;
        }
    }
    store.require_unoccupied_workspace(&root)?;
    let plan = ReturnPlan {
        root: &root,
        configured_git: configured_git.as_deref(),
        commit: &base,
        input,
        delta: &delta,
    };
    let (branch, paths) = plan.check(None)?;
    let mut result = json!({"request_id":request,"task_id":task.task_id,"attempt_id":attempt,
        "source_node":node,"source_project":project,"branch":branch,"executor":peer,"target_agent":task.target_agent_id,
        "target_project":task.project_id,"base_commit":base,"input_sha256":input_sha,"patch_basis":"after_input",
        "output_sha256":sha256_hex(delta.as_bytes()),"size_bytes":delta.len(),"paths":paths});
    let review = sha256_hex(&serde_json::to_vec(&(&result, &root, &target.fingerprint))?);
    result["review_sha256"] = json!(review);
    if let Some(proof) = confirm {
        ensure!(proof == review, "workspace review changed; preview again");
        store.apply_workspace_return(&selected, &target, &envelope, &review, || {
            plan.check(Some(&branch))
                .map(|_| ())
                .map_err(|error| MeshError::new(ErrorCode::TaskConflict, error.to_string()))
        })?;
        result["state"] = json!("applied");
    } else {
        result["state"] = json!(if delta.is_empty() {
            "unchanged"
        } else {
            "preview"
        });
        result["diff"] = json!(delta);
    }
    Ok(result)
}
