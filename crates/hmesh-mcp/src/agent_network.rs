use crate::ToolCall;
use hmesh_core::{ErrorCode, MeshError, Result};
use serde_json::{Value, json};

pub(crate) fn query_properties() -> Value {
    json!({
        "operation": {"type": "string", "enum": ["test", "session"]},
        "project_ref": {"type": "string", "maxLength": 128, "description": "Logical project reference registered by the executor owner."},
        "requirements": {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "os": {"type": "string", "description": "Required operating system, such as windows or macos."},
                "toolchain": toolchain_schema(),
                "git_commit": {"type": "string", "pattern": "^([0-9a-fA-F]{40}|[0-9a-fA-F]{64})$"},
                "recipe": {
                    "type": "object", "additionalProperties": false, "required": ["key", "revision"],
                    "properties": {
                        "key": {"type": "string", "maxLength": 128},
                        "revision": {"type": "integer", "minimum": 1, "maximum": 10000}
                    }
                },
                "artifact_kind": {"type": "string", "enum": ["test-evidence"]}
            }
        }
    })
}

pub(crate) fn toolchain_schema() -> Value {
    json!({
        "type": "object", "additionalProperties": false, "required": ["key", "version"],
        "properties": {
            "key": {"type": "string", "enum": ["windows-sdk"]},
            "version": {"type": "string", "maxLength": 64}
        }
    })
}

pub(crate) fn require_profile_task_scope(call: &ToolCall) -> Result<()> {
    match call {
        ToolCall::PreflightTask(request) | ToolCall::SubmitTask(request)
            if request.task.network.is_none() || request.task.test_recipe.is_none() =>
        {
            Err(MeshError::new(
                ErrorCode::PermissionDenied,
                "native profiles submit fixed tests using the network contract from mesh_find_candidates",
            ))
        }
        ToolCall::TestRecipes(_) => Err(MeshError::new(
            ErrorCode::PermissionDenied,
            "native profiles discover authorized recipes with mesh_find_candidates",
        )),
        _ => Ok(()),
    }
}
