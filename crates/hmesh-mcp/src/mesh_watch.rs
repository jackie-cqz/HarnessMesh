//! Connection-scoped, read-only observations of directly paired nodes.
//! Never cache a selection or use a watch as authority to dispatch work.
use super::*;
use hmesh_core::agent_network::{
    CandidateNodeStatus, CandidateQuery, CandidateReply, DIRECTORY_TTL_SECONDS,
};

pub const INTERVAL: Duration = Duration::from_secs(4);
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Subscribe { query: CandidateQuery },
    Snapshot { query: CandidateQuery },
    Unsubscribe {},
}

pub(super) fn schema() -> Value {
    json!({"name":"mesh_watch","description":"Watch authorized direct nodes and eligible agents for one project query. Subscribe replaces this connection's previous watch and returns an initial snapshot. Each harnessmesh.directory notice replaces the full view. Snapshot reads once. Unsubscribe stops polling. Never dispatch from a snapshot; use mesh_route to recheck.",
    "inputSchema":{"type":"object","additionalProperties":false,"required":["action"],"properties":{
        "action":{"type":"string","enum":["subscribe","snapshot","unsubscribe"]},
        "query":{"type":"object","required":["operation","project_ref"],"additionalProperties":false,"properties":agent_network::query_properties()}
    }}})
}

impl Command {
    pub(super) fn validate(&self) -> Result<()> {
        match self {
            Self::Snapshot { query } | Self::Subscribe { query } => query.validate(),
            Self::Unsubscribe {} => Ok(()),
        }
    }
}

pub async fn snapshot(client: &Client, query: &CandidateQuery) -> Result<Value> {
    query.validate()?;
    let reply: CandidateReply = client
        .post_with_timeout("/local/agent-network/candidates", query, 9)
        .await?;
    Ok(normalize(reply))
}

fn normalize(mut reply: CandidateReply) -> Value {
    reply.nodes.sort_by_key(|n| n.node_id);
    let mut nodes = vec![];
    for mut node in reply.nodes {
        if node.status == CandidateNodeStatus::Hidden {
            continue;
        }
        let available = node.status == CandidateNodeStatus::Available;
        if !available {
            node.candidates.clear();
        }
        node.candidates
            .sort_by(|a, b| (a.agent_id, &a.project_id).cmp(&(b.agent_id, &b.project_id)));
        for agent in &mut node.candidates {
            agent.selection = None;
            for check in &mut agent.checks {
                check.observed_at = None;
            }
            agent.checks.sort_by(|a, b| a.code.cmp(&b.code));
        }
        nodes.push(json!({"node_id":node.node_id,"status":node.status,
            "epoch":node.publication.filter(|_|available).map(|p|p.epoch),"candidates":node.candidates}));
    }
    json!({"state":"snapshot","nodes":nodes,"ttl_seconds":DIRECTORY_TTL_SECONDS})
}

fn unavailable(err: &MeshError) -> Value {
    json!({"state":"unavailable","nodes":[],"error_code":err.code})
}

/// The returned notice contains a complete replacement, so a withdrawal never
/// needs to repeat the old Agent name, project or capability details.
pub fn update(last: &mut Value, result: Result<Value>) -> Option<Value> {
    let mut next = result.unwrap_or_else(|e| unavailable(&e));
    if *last == next {
        return None;
    }
    let mut changes = vec![];
    let previous = last["nodes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let current = next["nodes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    for node in current {
        let id = &node["node_id"];
        let kind = match previous.iter().find(|p| p["node_id"] == *id) {
            None => "joined",
            Some(p) if p["status"] != node["status"] => "status_changed",
            Some(p) if p["epoch"] != node["epoch"] => "restarted",
            Some(p) if p["candidates"] != node["candidates"] => "candidates_changed",
            _ => continue,
        };
        changes.push(json!({"kind":kind,"node_id":id}));
    }
    if previous
        .iter()
        .any(|p| !current.iter().any(|n| p["node_id"] == n["node_id"]))
    {
        changes.push(json!({"kind":"withdrawn"}));
    }
    *last = next.clone();
    next["changes"] = json!(changes);
    Some(next)
}

#[derive(Default)]
pub(super) struct Watch {
    query: Option<CandidateQuery>,
    last: Value,
    // At most one in-flight lookup. Dropping this set cancels it on
    // unsubscribe, replacement, muted logging or stdio EOF.
    job: tokio::task::JoinSet<(Instant, Result<Value>)>,
}
impl Watch {
    pub(super) fn accepted(&mut self, op: Command, body: &Value) {
        match op {
            Command::Snapshot { .. } => (),
            Command::Subscribe { query } => {
                *self = Self {
                    query: Some(query),
                    last: body.clone(),
                    ..Self::default()
                }
            }
            Command::Unsubscribe {} => *self = Self::default(),
        }
    }
    pub(super) fn mute(&mut self) {
        self.job = Default::default();
        self.last = Value::Null;
    }
    pub(super) fn ready(&self) -> bool {
        self.query.is_some() && self.job.is_empty()
    }
    pub(super) fn pending(&self) -> bool {
        !self.job.is_empty()
    }
    pub(super) fn start(&mut self, client: Result<Client>) {
        let Some(query) = self.query.clone() else {
            return;
        };
        let start = Instant::now();
        self.job.spawn(async move {
            let value = match client {
                Ok(c) => snapshot(&c, &query).await,
                Err(e) => Err(e),
            };
            (start, value)
        });
    }
    pub(super) async fn finish(&mut self) -> Option<Value> {
        let result = match self.job.join_next().await? {
            Ok((started, value))
                if started.elapsed() < Duration::from_secs(DIRECTORY_TTL_SECONDS as u64) =>
            {
                value
            }
            _ => Err(MeshError::new(
                ErrorCode::PeerUnreachable,
                "directory observation expired",
            )),
        };
        let notice = update(&mut self.last, result)?;
        Some(
            json!({"jsonrpc":"2.0","method":"notifications/message","params":{"level":"notice","logger":"harnessmesh.directory","data":notice}}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn reply() -> Value {
        let node = Uuid::new_v4();
        let agent = Uuid::new_v4();
        json!({"nodes":[{"node_id":node,"status":"available","observed_at":1,
            "publication":{"epoch":Uuid::new_v4(),"revision":1},
            "candidates":[{"node_id":node,"agent_id":agent,"agent_ref":format!("{node}/{agent}"),"name":"Fixture",
            "project_id":"demo","harness":"acp","state":"ready","requires_approval":false,
            "checks":[{"code":"READY","passed":true,"observed_at":1}]}]}]})
    }
    fn view(data: &Value) -> Value {
        normalize(serde_json::from_value(data.clone()).unwrap())
    }
    #[test]
    fn semantic_updates_omit_renewal_noise_and_withdraw_stale_targets() {
        let mut raw = reply();
        let mut last = view(&raw);
        let n = &mut raw["nodes"][0];
        n["publication"]["revision"] = json!(2);
        n["observed_at"] = json!(2);
        n["candidates"][0]["checks"][0]["observed_at"] = json!(2);
        assert!(update(&mut last, Ok(view(&raw))).is_none());
        raw["nodes"][0]["candidates"][0]["state"] = json!("queued");
        assert_eq!(
            update(&mut last, Ok(view(&raw))).unwrap()["changes"][0]["kind"],
            "candidates_changed"
        );
        raw["nodes"][0]["candidates"][0]["checks"][0]["fingerprint_sha256"] = json!("abc");
        assert!(update(&mut last, Ok(view(&raw))).is_some());
        raw["nodes"][0]["publication"]["epoch"] = json!(Uuid::new_v4());
        assert_eq!(
            update(&mut last, Ok(view(&raw))).unwrap()["changes"][0]["kind"],
            "restarted"
        );
        raw["nodes"][0]["status"] = json!("stale");
        let stale = update(&mut last, Ok(view(&raw))).unwrap();
        assert_eq!(stale["nodes"][0]["candidates"], json!([]));
        raw["nodes"][0]["status"] = json!("hidden");
        let hidden = update(&mut last, Ok(view(&raw))).unwrap();
        assert_eq!(hidden["nodes"], json!([]));
        assert!(!hidden.to_string().contains("demo"));
    }
    #[test]
    fn failure_clears_view_and_recovery_republishes() {
        let initial = view(&reply());
        let mut last = initial.clone();
        let denied = || Err(MeshError::new(ErrorCode::PermissionDenied, "private error"));
        let changed = update(&mut last, denied()).unwrap();
        assert_eq!(last["nodes"], json!([]));
        assert!(!changed.to_string().contains("private"));
        assert!(update(&mut last, denied()).is_none());
        assert_eq!(
            update(&mut last, Ok(initial)).unwrap()["changes"][0]["kind"],
            "joined"
        );
    }
    #[test]
    fn watch_cannot_set_a_source_or_relax_query_validation() {
        for args in [
            json!({"action":"subscribe"}),
            json!({"action":"unsubscribe","profile":"owner"}),
            json!({"action":"subscribe","query":{"operation":"test","project_ref":"demo"}}),
        ] {
            assert!(parse_call("mesh_watch", args).is_err());
        }
    }
}
