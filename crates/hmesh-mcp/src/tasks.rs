use hmesh_core::{
    GitVersionRequirement, MeshError, Result, RunLimits, TaskAcceptanceContract, TaskInput,
    TaskSubmit,
};
use hmesh_daemon::RemoteTask;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TaskDraft {
    request_id: Uuid,
    node_id: Uuid,
    agent_id: Uuid,
    project: String,
    goal: String,
    #[serde(default)]
    limits: RunLimits,
    #[serde(default)]
    requires_approval: bool,
    #[serde(default)]
    inputs: Vec<TaskInput>,
    expected_tools: Option<Vec<String>>,
    expected_artifacts: Option<Vec<PathBuf>>,
    acceptance: Option<TaskAcceptanceContract>,
    git_version: Option<GitVersionRequirement>,
    input_patch: Option<hmesh_core::input_patch::InputPatch>,
    source_session_id: Option<Uuid>,
    test_recipe: Option<hmesh_core::test_recipe::RecipeRef>,
    network: Option<hmesh_core::executor_capability::NetworkTaskContract>,
    replaces_request_id: Option<Uuid>,
}

impl TaskDraft {
    pub(super) fn into_request(self) -> Result<RemoteTask> {
        if self.request_id.is_nil() || self.node_id.is_nil() || self.agent_id.is_nil() {
            return Err(MeshError::input(
                "request_id, node_id and agent_id must be non-nil UUIDs",
            ));
        }
        let mut task = TaskSubmit::new(self.agent_id, &self.project, &self.goal);
        task.task_id = self.request_id;
        task.limits = self.limits;
        task.requires_approval = self.requires_approval
            || self.input_patch.is_some()
            || self.replaces_request_id.is_some();
        task.inputs = self.inputs;
        task.expected_tools = self.expected_tools;
        task.expected_artifacts = self.expected_artifacts;
        task.acceptance_contract = self.acceptance;
        task.git_version = self.git_version;
        task.input_patch = self.input_patch;
        task.source_session_id = self.source_session_id;
        task.test_recipe = self.test_recipe;
        task.network = self.network;
        task.replaces_request_id = self.replaces_request_id;
        if task.test_recipe.is_some() {
            task.requires_approval = true;
            let paths = task.expected_artifacts.get_or_insert_with(Vec::new);
            let evidence = PathBuf::from(hmesh_core::test_recipe::EVIDENCE_PATH);
            if !paths.contains(&evidence) {
                paths.push(evidence);
            }
        }
        task.validate()?;
        Ok(RemoteTask {
            peer_id: self.node_id,
            request_id: self.request_id,
            task,
        })
    }
}

pub(super) fn draft_properties() -> Value {
    let uuid = json!({"type":"string","format":"uuid"});
    let commit = json!({"type":"string","pattern":"^([0-9a-fA-F]{40}|[0-9a-fA-F]{64})$"});
    json!({
        "request_id":uuid, "node_id":uuid, "agent_id":uuid,
        "source_session_id":uuid,
        "replaces_request_id":{"type":"string","format":"uuid","description":"Original task request with current approval_stop evidence from mesh_get_request. Requires a new request ID, fresh preflight and execution-owner approval."},
        "project":{"type":"string","maxLength":128,"description":"The registered project ID from the selected agent's projects."},
        "goal":{"type":"string","minLength":1,"maxLength":hmesh_core::MAX_GOAL_BYTES},
        "requires_approval":{"type":"boolean","description":"Require execution-owner confirmation. Omitting it keeps the executor's policy."},
        "inputs":{"type":"array","maxItems":16,"items":{"type":"object","additionalProperties":false,"required":["type","name","value"],"properties":{"type":{"type":"string"},"name":{"type":"string"},"value":{"type":"string"}}}},
        "expected_tools":{"type":"array","maxItems":32,"items":{"type":"string"},"description":"Restrict the current task to these tool categories. This field cannot grant tools."},
        "limits":{"type":"object","additionalProperties":false,"required":["timeout_seconds","max_output_bytes"],"properties":{
            "timeout_seconds":{"type":"integer","minimum":1,"maximum":1800},
            "max_output_bytes":{"type":"integer","minimum":1,"maximum":hmesh_core::MAX_RUN_OUTPUT_BYTES}
        }},
        "expected_artifacts":{"type":"array","minItems":1,"maxItems":16,"uniqueItems":true,"items":{"type":"string","maxLength":1024},"description":"Portable relative paths already approved by the execution owner."},
        "acceptance":{"type":"object","additionalProperties":false,"required":["artifact","expected"],"properties":{
            "artifact":{"type":"string","maxLength":1024},"expected":{"type":"object","minProperties":1,"maxProperties":16}
        }},
        "test_recipe":{"type":"object","additionalProperties":false,"required":["recipe_id","revision"],"description":"An executor-authorized fixed checker from mesh_list_test_recipes. Requires a pinned Git commit and local approval.","properties":{
            "recipe_id":{"type":"string","maxLength":128},"revision":{"type":"integer","minimum":1,"maximum":10000}
        }},
        "network":{"type":"object","additionalProperties":false,"required":["selection"],"properties":{
            "selection":{"type":"object","description":"Copy the complete selection from the chosen mesh_find_candidates result unchanged. Required when a native Agent profile submits a fixed test."}
        }},
        "input_patch":{"type":"object","additionalProperties":false,"required":["base_commit","paths","sha256","size_bytes"],"description":"Manifest confirmed by the local owner with hmesh workspace input for this request and target. The matching pinned git_version and executor approval are required.","properties":{
            "base_commit":commit,"paths":{"type":"array","minItems":1,"maxItems":hmesh_core::input_patch::MAX_PATHS,"items":{"type":"string","maxLength":512}},
            "sha256":{"type":"string","pattern":"^[0-9a-f]{64}$"},"size_bytes":{"type":"integer","minimum":1,"maximum":hmesh_core::input_patch::MAX_BYTES}
        }},
        "git_version":{"oneOf":[
            {"type":"object","additionalProperties":false,"required":["mode","expected_commit"],"properties":{"mode":{"const":"current"},"expected_commit":commit,"require_clean":{"type":"boolean"}}},
            {"type":"object","additionalProperties":false,"required":["mode","commit"],"properties":{"mode":{"const":"pinned"},"commit":commit}}
        ]}
    })
}
