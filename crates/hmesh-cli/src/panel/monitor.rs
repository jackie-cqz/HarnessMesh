//! Read-only projection. Never send owner API responses or credentials to this origin.
//! Every refresh starts from the current grants. There is no server-side preview cache.
use super::{Panel, error};
use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use hmesh_core::progress::{ProgressBoard, progress_summary};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

pub(super) fn routes() -> Router<Panel> {
    Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../../../../web/panel/monitor.html")) }),
        )
        .route(
            "/assets/monitor.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../../../../web/panel/monitor.js"),
                )
            }),
        )
        .route(
            "/assets/monitor.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../../../../web/panel/monitor.css"),
                )
            }),
        )
        .route("/api/monitor", get(snapshot))
}

// A peer controls the untyped usage object. Do not pass arbitrary fields, nested
// strings, estimated prices, or a guessed total through the monitor boundary.
fn usage(raw: &Value) -> Value {
    const METRICS: [&str; 5] = [
        "total_tokens",
        "input_tokens",
        "output_tokens",
        "cached_read_tokens",
        "cached_write_tokens",
    ];
    let mut out = json!({"counted_records":raw["counted_records"].as_u64(),"model_calls":raw["model_calls"].as_u64()});
    for key in METRICS {
        out["turn"][key] = json!(raw["turn"][key].as_u64());
        out["coverage"][key] = json!(raw["coverage"][key].as_u64());
    }
    let costs = raw["costs"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(&raw["cost"]));
    out["costs"] = Value::Array(
        costs
            .iter()
            .filter_map(|cost| {
                let amount = cost["amount"].as_f64()?;
                let currency = cost["currency"].as_str()?;
                (cost["source"] != "estimated"
                    && amount.is_finite()
                    && amount >= 0.0
                    && currency.len() == 3
                    && currency.bytes().all(|v| v.is_ascii_uppercase()))
                .then(|| json!({"amount":amount,"currency":currency}))
            })
            .collect(),
    );
    out
}

#[derive(Deserialize)]
struct NativeSnapshot {
    requests: Vec<NativeRow>,
}

#[derive(Deserialize)]
struct NativeRow {
    request_id: Uuid,
    project_id: Option<String>,
    project_name: Option<String>,
    source: Uuid,
    target: Uuid,
    agent: Option<String>,
    status: String,
    delivery: String,
    updated_at: i64,
    title: Option<String>,
    mode: Option<String>,
    preview: Option<String>,
    #[serde(default)]
    usage: Value,
}

impl NativeRow {
    fn public(&self, source: &str, target: &str, online: bool) -> Value {
        let revoked = self.status == "revoked" || self.delivery == "blocked";
        let visible = online
            && matches!(
                self.status.as_str(),
                "pending_approval"
                    | "queued"
                    | "claimed"
                    | "running"
                    | "stopping"
                    | "completed"
                    | "failed"
                    | "cancelled"
            )
            && matches!(
                self.delivery.as_str(),
                "pending" | "available" | "notified" | "delivered" | "awakened"
            );
        let agent = self
            .agent
            .as_deref()
            .filter(|_| !revoked)
            .unwrap_or("Agent");
        json!({
            "key":format!("native:{}",self.request_id),"request_id":self.request_id,
            "source":source,"target":target,"agent":agent,
            "project":self.project_name.as_ref().or(self.project_id.as_ref()).filter(|_|!revoked),
            "status":if online || revoked {&self.status} else {"checking"},
            "delivery":if online || revoked {&self.delivery} else {"checking"},"updated_at":self.updated_at,
            "kind":"native","mode":self.mode,
            "title":visible.then_some(&self.title),"preview":self.preview.as_deref().filter(|_|visible).map(progress_summary),
            "usage":(visible && self.usage.is_object()).then(||usage(&self.usage))
        })
    }
}

#[derive(Deserialize)]
struct Tasks {
    executions: Vec<Execution>,
    submitted: Vec<Submitted>,
}
#[derive(Deserialize)]
struct Submitted {
    task_id: Uuid,
    peer_id: Uuid,
    last_observed_at: Option<i64>,
    last_observed: Option<ObservedState>,
}
#[derive(Deserialize)]
struct ObservedState {
    status: String,
    updated_at: i64,
}
#[derive(Deserialize)]
struct Execution {
    task_id: Uuid,
    origin_node_id: Uuid,
    agent_id: Uuid,
    project_id: String,
    status: String,
    updated_at: i64,
}
#[derive(Deserialize)]
struct Agent {
    agent_id: Uuid,
    name: String,
    harness: String,
}

async fn snapshot(State(s): State<Panel>) -> Response {
    let (board, native, tasks, agents, status) = tokio::join!(
        s.client.get::<ProgressBoard>("/local/progress"),
        s.client
            .get::<NativeSnapshot>("/local/native-sessions/monitor"),
        s.client.get::<Tasks>("/local/tasks"),
        s.client.get::<Vec<Agent>>("/hmesh/v1/agents"),
        s.client.get::<Value>("/local/status"),
    );
    let (Ok(board), Ok(status)) = (board, status) else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "MONITOR_UNAVAILABLE");
    };
    let local = hmesh_security::local_display_name(&s.data_dir).unwrap_or_else(|| {
        status["node"]["display_name"]
            .as_str()
            .unwrap_or("本机")
            .to_owned()
    });
    let mut names = std::collections::BTreeMap::from([(board.node_id, local.clone())]);
    let mut computers = vec![json!({"name":local,"status":"local"})];
    for peer in &board.peers {
        let mut label = peer.name.clone();
        let mut index = 1;
        while names.values().any(|name| name == &label) {
            index += 1;
            label = format!("{} ({index})", peer.name);
        }
        computers
            .push(json!({"name":label,"status":if peer.status=="ok" {"online"}else{"checking"}}));
        names.insert(peer.node_id, label);
    }
    let name = |id: Uuid| names.get(&id).map_or("其他电脑", String::as_str);
    let online = |id| {
        id == board.node_id
            || board
                .peers
                .iter()
                .any(|p| p.node_id == id && p.status == "ok")
    };
    let native_unavailable = native.is_err();
    let tasks_unavailable = tasks.is_err() || agents.is_err();
    let mut rows = Vec::new();
    if let Ok(snapshot) = native {
        for row in snapshot.requests {
            rows.push(row.public(
                name(row.source),
                name(row.target),
                online(row.source) && online(row.target),
            ));
        }
    }
    // Only status and timestamp from prior observations. Never forward a remote
    // task's body, errors, artifacts or agent configuration from last_observed.
    if let (Ok(tasks), Ok(agents)) = (tasks, agents) {
        for task in tasks.submitted {
            if task.peer_id == board.node_id || !names.contains_key(&task.peer_id) {
                continue;
            }
            let confirmed = task.last_observed.as_ref().filter(|last| {
                online(task.peer_id)
                    && matches!(
                        last.status.as_str(),
                        "SUCCEEDED" | "FAILED" | "CANCELLED" | "REJECTED" | "EXPIRED"
                    )
            });
            rows.push(json!({
                "key":format!("task:{}",task.task_id),"request_id":task.task_id,
                "kind":"task","agent":"Agent","target":name(task.peer_id),"source":local,
                "status":confirmed.map(|s|s.status.to_ascii_lowercase()).unwrap_or_else(||"checking".into()),
                "updated_at":task.last_observed_at.or_else(||confirmed.map(|s|s.updated_at)),
            }));
        }
        for task in tasks.executions {
            let Some(agent) = agents.iter().find(|a| a.agent_id == task.agent_id) else {
                continue;
            };
            rows.push(json!({
                "key":format!("task:{}",task.task_id),"request_id":task.task_id,
                "kind":"task","agent":agent.name,"client":agent.harness,"target":local,
                "source":name(task.origin_node_id),"project":task.project_id,
                "status":task.status.to_ascii_lowercase(),"updated_at":task.updated_at,
            }));
        }
    }
    // Board already enforces report shares, session history/result/usage grants,
    // and local profile detach. A thread key can include a native session ID.
    for thread in board.threads {
        let key = format!("{}:{}", thread.node_id, thread.thread_id);
        // Hook reports without an explicit title fall back to the prompt on
        // the owner board. Keep that input out of the monitor as well.
        let title = (thread.detail.prompt.as_ref() != Some(&thread.title)).then_some(&thread.title);
        rows.push(json!({
            "key":hmesh_security::sha256_hex(key.as_bytes()),"kind":thread.source,
            "request_id":thread.request.as_ref().map(|r|r.request_id),
            "source":thread.request.as_ref().map(|r|name(r.source_node_id)),
            "target":name(thread.node_id),"agent":thread.agent,"client":thread.client,
            "project":thread.project.as_deref().map(|v|v.rsplit(['/', '\\']).next().unwrap_or_default()),
            "status":thread.state,"phase":thread.session_phase,
            "title":title,"summary":thread.summary,"preview":thread.reply_preview,
            "usage":thread.detail.usage.as_ref().map(usage),"updated_at":thread.updated_at
        }));
    }
    Json(json!({"version":env!("CARGO_PKG_VERSION"),"daemon_version":status["daemon_version"].as_str(),"observed_at":board.observed_at,"computers":computers,"rows":rows,
        "omitted":board.omitted,"native_unavailable":native_unavailable,"tasks_unavailable":tasks_unavailable})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_measured_values_cross_the_boundary() {
        let projected = usage(
            &json!({"turn":{"total_tokens":0,"input_tokens":"private","raw":"private"},
                "costs":[{"amount":0.02,"currency":"USD","detail":"private"},{"amount":1,"currency":"EUR","source":"estimated"}],
                "coverage":{"input_tokens":1,"raw":"private"},"counted_records":3,"model_calls":1
            }),
        );
        assert!(!projected.to_string().contains("private"));
        assert_eq!(projected["turn"]["total_tokens"], 0);
        assert!(projected["turn"]["input_tokens"].is_null());
        assert_eq!(
            projected["costs"],
            json!([{"amount":0.02,"currency":"USD"}])
        );
        assert_eq!(projected["coverage"]["input_tokens"], 1);
    }

    #[test]
    fn native_preview_cannot_survive_revocation_or_lost_contact() {
        for (status, delivery) in [
            ("revoked", "pending"),
            ("completed", "checking"),
            ("checking", "available"),
            ("completed", "blocked"),
            ("completed", "future_delivery"),
            ("future_status", "available"),
        ] {
            let row: NativeRow = serde_json::from_value(json!({
                "request_id":Uuid::new_v4(),"project_id":"demo","source":Uuid::new_v4(),"target":Uuid::new_v4(),
                "agent":"Pi","status":status,"delivery":delivery,"updated_at":1,
                "preview":"private","session_ref":"private","usage":{"model_calls":2},"title":"private"
            }))
            .unwrap();
            let public = row.public("A", "B", true);
            assert!(!public.to_string().contains("private"));
            assert!(public["usage"].is_null());
        }
    }
}
