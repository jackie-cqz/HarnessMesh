//! An observation of verification, independent of the execution state.
use super::*;
use std::path::PathBuf;

/// The executor rechecks the same file scope on a live check, saved evidence
/// and its duplicate in the event stream.
pub(super) struct Disclosure {
    actor: Actor,
    files: Vec<PathBuf>,
    frozen_verdict: bool,
}

impl Disclosure {
    pub(super) fn new(s: &AppState, actor: Actor, task: &TaskRecord) -> Result<Self> {
        let files = if actor.owner {
            Vec::new()
        } else {
            artifact_delivery::readable_paths(s, actor, task)?
        };
        let frozen_verdict = actor.owner
            || task
                .request
                .acceptance_contract
                .as_ref()
                .is_none_or(|contract| {
                    files.contains(&contract.artifact)
                        || s.current_policy()
                            .acceptance_exports
                            .iter()
                            .any(|grant| grant.peer == actor.node_id && grant.task == task.task_id)
                });
        Ok(Self {
            actor,
            files,
            frozen_verdict,
        })
    }

    pub(super) fn can_read(&self, path: &FilePath) -> bool {
        self.actor.owner || self.files.iter().any(|file| file == path)
    }

    pub(super) fn require_frozen_verdict(&self) -> Result<()> {
        if self.frozen_verdict {
            return Ok(());
        }
        Err(MeshError::new(
            ErrorCode::PermissionDenied,
            "this frozen acceptance verdict requires artifact access or a task-specific result grant",
        ))
    }

    fn detailed(&self, task: &TaskRecord, row: &Value) -> Option<Value> {
        let name = row
            .pointer("/artifact/name")
            .and_then(Value::as_str)
            .or_else(|| (row["source"] == "test-delivery").then_some(test_recipe::EVIDENCE_PATH))?;
        if !self.can_read(FilePath::new(name)) {
            return None;
        }
        let mut visible = json!({"disclosure":"evidence"});
        for key in [
            "artifact",
            "configuration_sha256",
            "source",
            "verifier",
            "task_id",
            "attempt_id",
            "passed",
            "test_evidence",
            "test_delivery",
        ] {
            if let Some(value) = row.get(key) {
                visible[key] = value.clone();
            }
        }
        if is_frozen(task, row) || row["verified_by"] == json!(self.actor.node_id) {
            for key in ["expected", "assertions"] {
                if let Some(value) = row.get(key) {
                    visible[key] = value.clone();
                }
            }
        }
        if is_frozen(task, row) {
            visible["frozen_contract"] = json!(true);
        }
        Some(visible)
    }

    pub(super) fn verification(&self, task: &TaskRecord, row: &Value) -> Option<Value> {
        if self.actor.owner {
            return Some(row.clone());
        }
        if is_frozen(task, row) && !self.frozen_verdict {
            return None;
        }
        let mut visible = self
            .detailed(task, row)
            .or_else(|| frozen_summary(task, row))?;
        if let Some(extra) = row
            .get("additional_artifact")
            .and_then(|item| self.detailed(task, item))
        {
            visible["additional_artifact"] = extra;
        }
        Some(visible)
    }

    pub(super) fn project_event(&self, task: &TaskRecord, event: &mut TaskEvent) {
        if self.actor.owner {
            return;
        }
        let row = &event.payload;
        let select = |keys: &[&str]| {
            let mut visible = serde_json::Map::new();
            for key in keys {
                if let Some(value) = row.get(key) {
                    visible.insert((*key).into(), value.clone());
                }
            }
            Value::Object(visible)
        };
        let payload = match event.event_type.as_str() {
            "verification" => self.verification(task, row),
            "artifact" => row["name"]
                .as_str()
                .filter(|name| self.can_read(FilePath::new(name)))
                .map(|_| select(&["name", "sha256", "size_bytes", "source"])),
            "status" => {
                let mut status = select(&["status"]);
                if let Some(code) = row.pointer("/error/code") {
                    status["error"] = json!({"code":code});
                }
                Some(status)
            }
            "result" => Some(select(&["text", "truncated"])),
            "retention" => Some(select(&["snapshots", "history_preserved"])),
            "workspace" => Some(select(&["released_by_owner", "attempt_id"])),
            "run" => match row["type"].as_str() {
                Some("text_delta") => Some(select(&["type", "text"])),
                Some("tool_event") => Some(select(&["type", "name", "phase"])),
                Some("usage") => Some(select(&["type", "usage"])),
                Some("started" | "approval_requested") => Some(select(&["type"])),
                _ if row["phase"] == "git_version" => {
                    Some(select(&["phase", "actual_git", "requested_git_version"]))
                }
                _ => None,
            },
            _ => None,
        };
        // Redact in place so pagination and watch cursors continue to advance.
        event.payload = payload.unwrap_or_else(|| json!({"disclosure":"restricted"}));
    }
}

fn current_attempt(task: &TaskRecord, row: &Value) -> bool {
    task.last_attempt_id.is_some()
        && row["task_id"] == json!(task.task_id)
        && row["attempt_id"] == json!(task.last_attempt_id)
}

fn is_frozen(task: &TaskRecord, row: &Value) -> bool {
    if !current_attempt(task, row) || !row["passed"].is_boolean() {
        return false;
    }
    if row["frozen_contract"] == true {
        return true;
    }
    // Historical checks offer an aggregate only when the predicate is provably
    // identical to the original contract, and reads the original snapshot.
    task.request.test_recipe.is_none()
        && row["source"] == "completion-snapshot"
        && task
            .request
            .acceptance_contract
            .as_ref()
            .is_some_and(|contract| {
                row.pointer("/artifact/name").and_then(Value::as_str) == contract.artifact.to_str()
                    && row.get("expected") == Some(&contract.expected)
            })
}

fn frozen_summary(task: &TaskRecord, row: &Value) -> Option<Value> {
    is_frozen(task, row).then(|| json!({
        "task_id":task.task_id, "attempt_id":task.last_attempt_id,
        "disclosure":"summary", "frozen_contract":true, "passed":row["passed"],
        "source":"frozen-contract",
        "verification_state": if row["source"] == "test-delivery" {"unavailable"} else {"recorded"}
    }))
}

pub(super) fn visible_summary(s: &AppState, actor: Actor, task: &TaskRecord) -> Result<Value> {
    let view = Disclosure::new(s, actor, task)?;
    if !view.frozen_verdict {
        return Ok(json!({"state":"restricted","observed_at":now(),"cached":false}));
    }
    let evidence: Vec<_> = s
        .store
        .verifications(task.task_id)?
        .iter()
        .filter_map(|row| view.verification(task, row))
        .collect();
    Ok(summary(task, &evidence))
}

pub(super) fn summary(task: &TaskRecord, evidence: &[Value]) -> Value {
    if task.request.acceptance_contract.is_some() || task.request.test_recipe.is_some() {
        let state = match evidence.iter().rev().find(|row| is_frozen(task, row)) {
            Some(check) if check["passed"] == true => "passed",
            Some(_) => "failed",
            None if task.request.test_recipe.is_some() && task.status == TaskStatus::Failed => {
                "failed"
            }
            None if task.status == TaskStatus::Succeeded => "pending",
            None => "not_ready",
        };
        return json!({"state":state,"observed_at":now(),"cached":false});
    }
    let mut latest = std::collections::BTreeMap::new();
    for item in evidence {
        if item["task_id"].as_str() == Some(&task.task_id.to_string())
            && item["attempt_id"].as_str()
                == task
                    .last_attempt_id
                    .as_ref()
                    .map(|id| id.to_string())
                    .as_deref()
            && let Some(path) = item.pointer("/artifact/name").and_then(Value::as_str)
        {
            latest.insert(path, item["passed"] == true);
        }
    }
    let required: Vec<_> = task
        .request
        .expected_artifacts
        .iter()
        .flatten()
        .filter_map(|p| p.to_str())
        .collect();
    let state = if task.status != TaskStatus::Succeeded {
        "not_ready"
    } else if !required.is_empty() {
        if required.iter().any(|p| latest.get(p) == Some(&false)) {
            "failed"
        } else if required.iter().all(|p| latest.get(p) == Some(&true)) {
            "passed"
        } else {
            "pending"
        }
    } else if latest.values().any(|v| !v) {
        "failed"
    } else if !latest.is_empty() {
        "passed"
    } else {
        "not_required"
    };
    json!({"state":state,"observed_at":now(),"cached":false})
}

#[cfg(test)]
mod tests {
    use super::*;
    fn task() -> TaskRecord {
        let mut request = TaskSubmit::new(Uuid::new_v4(), "fixture", "fixture only");
        request.expected_artifacts = Some(vec!["out/health.json".into()]);
        TaskRecord {
            task_id: request.task_id,
            origin_node_id: Uuid::new_v4(),
            target_node_id: Uuid::new_v4(),
            agent_id: request.target_agent_id,
            project_id: request.project_id.clone(),
            status: TaskStatus::Succeeded,
            created_at: now(),
            updated_at: now(),
            last_attempt_id: Some(Uuid::new_v4()),
            request,
            error: None,
        }
    }

    #[test]
    fn success_is_not_acceptance_and_latest_failed_check_wins() {
        let task = task();
        assert_eq!(summary(&task, &[])["state"], "pending");
        let pass = json!({"task_id":task.task_id,"attempt_id":task.last_attempt_id,"artifact":{"name":"out/health.json"},"passed":true});
        assert_eq!(
            summary(&task, std::slice::from_ref(&pass))["state"],
            "passed"
        );
        let mut fail = pass.clone();
        fail["passed"] = json!(false);
        assert_eq!(summary(&task, &[pass.clone(), fail])["state"], "failed");
        let mut stale = pass;
        stale["attempt_id"] = json!(Uuid::new_v4());
        assert_eq!(summary(&task, &[stale])["state"], "pending");
    }

    #[test]
    fn private_frozen_checks_use_the_same_projection_in_history_and_events() {
        let mut task = task();
        task.request.acceptance_contract = Some(TaskAcceptanceContract {
            artifact: "out/health.json".into(),
            expected: json!({"status":"ok"}),
        });
        let mut disclosure = Disclosure {
            actor: Actor {
                node_id: task.origin_node_id,
                owner: false,
            },
            files: vec![],
            frozen_verdict: false,
        };
        let row = json!({
            "task_id":task.task_id, "attempt_id":task.last_attempt_id, "passed":true,
            "frozen_contract":true, "artifact":{"name":"out/health.json"},
            "expected":{"status":"ok"}, "assertions":[{"field":"status","passed":true}]
        });
        assert!(disclosure.require_frozen_verdict().is_err());
        assert!(disclosure.verification(&task, &row).is_none());
        let mut event = TaskEvent {
            task_id: task.task_id,
            seq: 1,
            event_id: Uuid::new_v4(),
            attempt_id: task.last_attempt_id,
            event_type: "verification".into(),
            payload: row.clone(),
            created_at: now(),
        };
        disclosure.project_event(&task, &mut event);
        assert_eq!(event.payload, json!({"disclosure":"restricted"}));

        disclosure.frozen_verdict = true;
        disclosure.require_frozen_verdict().unwrap();
        let visible = disclosure.verification(&task, &row).unwrap();
        event.payload = row;
        disclosure.project_event(&task, &mut event);
        assert_eq!(event.payload, visible);
        assert_eq!(visible["disclosure"], "summary");
        assert_eq!(visible["passed"], true);
        assert!(visible.get("assertions").is_none());
        assert!(visible.get("expected").is_none());
    }
}
