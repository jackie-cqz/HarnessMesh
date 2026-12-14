//! Choose only from a fresh scoped directory. Selection never widens a query,
//! invents a project, or falls back to another node after admission.
use super::*;
use hmesh_core::agent_network::{
    Candidate, CandidateNodeStatus, CandidateOperation, CandidateQuery, CandidateReply,
    CandidateState,
};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    pub query: CandidateQuery,
    pub harness: Option<HarnessKind>,
    pub target: Option<String>,
    #[serde(default)]
    pub allow_queue: bool,
    pub request_id: Option<Uuid>,
    pub message: String,
    #[serde(default)]
    pub dispatch: bool,
    pub input_patch: Option<hmesh_core::input_patch::InputPatch>,
}
impl Route {
    pub fn validate(&self) -> Result<()> {
        self.query.validate()?;
        if self.message.trim().is_empty()
            || self.message.len() > MAX_PROMPT_BYTES
            || self.request_id.is_some_and(|id| id.is_nil())
            || self
                .target
                .as_ref()
                .is_some_and(|t| t.is_empty() || t.len() > MAX_REFERENCE_BYTES)
            || (self.dispatch && self.request_id.is_none())
        {
            return Err(MeshError::input(
                "supply a nonempty bounded message, and a stable request_id for dispatch",
            ));
        }
        if self.input_patch.is_some()
            && (self.query.operation != CandidateOperation::Test
                || self.target.is_none()
                || self.request_id.is_none())
        {
            return Err(MeshError::input(
                "a reviewed patch requires its original request_id and exact target for a test",
            ));
        }
        Ok(())
    }
}
pub(super) fn schema() -> Value {
    json!({"name":"mesh_route","description":"Choose an authorized executor by project, OS, SDK, pinned commit, recipe and harness. Default: preview only. To dispatch explicitly pass dispatch:true and a fresh request_id. Use target from preview to pin an executor. An ambiguous result never sends. A patch needs prior owner review for this ID and target. On any uncertain response read the original ID, never reroute. Subscribe to mesh_events for status.",
    "inputSchema":{"type":"object","additionalProperties":false,"required":["query","message"],"properties":{
        "query":{"type":"object","required":["operation","project_ref"],"properties":agent_network::query_properties(),"additionalProperties":false},
        "message":{"type":"string","minLength":1,"maxLength":MAX_PROMPT_BYTES},
        "target":{"type":"string","description":"Exact node/agent UUID pair from a previous plan."},
        "request_id":{"type":"string","format":"uuid"},"harness":{"type":"string"},
        "allow_queue":{"type":"boolean","default":false},"dispatch":{"type":"boolean","default":false},
        "input_patch":tasks::draft_properties()["input_patch"]
    }}})
}

fn plan(route: &Route, local: Uuid, reply: CandidateReply, id: Uuid) -> Result<Value> {
    let mut options = vec![];
    let mut reasons = std::collections::BTreeMap::<String, usize>::new();
    let mut unavailable = 0;
    for node in reply.nodes {
        if node.status != CandidateNodeStatus::Available {
            if node.status != CandidateNodeStatus::Hidden {
                unavailable += 1
            }
            continue;
        }
        for c in node.candidates {
            if route.harness.is_some_and(|h| c.harness != h)
                || route.target.as_ref().is_some_and(|t| *t != c.agent_ref)
            {
                continue;
            }
            if c.node_id != node.node_id
                || c.agent_ref != format!("{}/{}", c.node_id, c.agent_id)
                || c.checks.is_empty()
            {
                continue;
            }
            if c.state == CandidateState::Blocked || c.checks.iter().any(|v| !v.passed) {
                for check in c.checks.iter().filter(|v| !v.passed) {
                    *reasons.entry(check.code.clone()).or_default() += 1;
                }
                continue;
            }
            if c.state == CandidateState::Queued && !route.allow_queue {
                *reasons.entry("BUSY".into()).or_default() += 1;
                continue;
            }
            if route.query.operation == CandidateOperation::Test
                && !c.selection.as_ref().is_some_and(|s| {
                    s.query == route.query
                        && s.agent_id == c.agent_id
                        && s.node_id == node.node_id
                        && s.project_id == c.project_id
                        && s.sender_node_id == local
                        && s.origin.is_some()
                })
            {
                *reasons.entry("MISSING_SELECTION".into()).or_default() += 1;
                continue;
            }
            options.push(c);
        }
    }
    let rank = |c: &Candidate| (c.state == CandidateState::Queued, c.node_id != local);
    options.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.agent_ref.cmp(&b.agent_ref))
    });
    let mut output = json!({"request_id":id,"sent":false,"unavailable_nodes":unavailable,"blocked":reasons,
       "choices":options.iter().map(|c|json!({"target":c.agent_ref,"name":c.name,"harness":c.harness,"project":c.project_id,"state":c.state,"local":c.node_id==local,"requires_approval":c.requires_approval})).collect::<Vec<_>>()});
    let Some(best) = options.first() else {
        output["decision"] = json!("no_match");
        return Ok(output);
    };
    if options
        .get(1)
        .is_some_and(|second| rank(second) == rank(best))
    {
        output["decision"] = json!("choose_target");
        return Ok(output);
    }
    output["decision"] = json!("selected");
    output["target"] = json!(best.agent_ref);
    let (tool, args) = match route.query.operation {
        CandidateOperation::Session => (
            "mesh_send",
            json!({"request_id":id,"agent":best.agent_ref,"project":best.project_id,"message":route.message}),
        ),
        CandidateOperation::Test => {
            let r = &route.query.requirements;
            let mut args = json!({"request_id":id,"node_id":best.node_id,"agent_id":best.agent_id,"project":best.project_id,"goal":route.message,
                "git_version":{"mode":"pinned","commit":r.git_commit},"test_recipe":r.recipe.as_ref().map(|r|r.reference()),"requires_approval":true,
                "network":{"selection":best.selection}});
            if let Some(patch) = &route.input_patch {
                args["input_patch"] = json!(patch);
            }
            ("mesh_submit_task", args)
        }
    };
    parse_call(tool, args.clone())?;
    output["tool"] = json!(tool);
    output["arguments"] = args;
    Ok(output)
}

pub async fn preview(client: &Client, local: Uuid, route: &Route) -> Result<Value> {
    route.validate()?;
    let id = route.request_id.unwrap_or_else(Uuid::new_v4);
    if route.request_id.is_some() {
        match request_receipt(
            client,
            RequestRef {
                request_id: id,
                kind: None,
                include_result: false,
            },
        )
        .await
        {
            Ok(receipt) => {
                return Ok(
                    json!({"decision":"original_request","request_id":id,"receipt":receipt,"sent":false}),
                );
            }
            Err(e) if e.code == ErrorCode::TaskUnknown && e.message == "unknown request" => {}
            Err(e) => return Err(e),
        }
    }
    let reply = client
        .post("/local/agent-network/candidates", &route.query)
        .await?;
    plan(route, local, reply, id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hmesh_core::agent_network::{CandidateCheck, CandidateNode};

    fn node(node_id: Uuid, state: CandidateState) -> CandidateNode {
        let agent_id = Uuid::new_v4();
        CandidateNode {
            node_id,
            status: CandidateNodeStatus::Available,
            observed_at: Some(1),
            publication: None,
            candidates: vec![Candidate {
                node_id,
                agent_id,
                agent_ref: format!("{node_id}/{agent_id}"),
                project_id: "local-name".into(),
                name: "worker".into(),
                harness: HarnessKind::Dsh,
                state,
                requires_approval: true,
                checks: vec![CandidateCheck::new("AUTHORIZED", true)],
                blocked_by: None,
                selection: None,
            }],
        }
    }
    fn route() -> Route {
        serde_json::from_value(json!({"query":{"operation":"session","project_ref":"shared-app"},"message":"check the source"})).unwrap()
    }

    #[test]
    fn prefers_ready_then_local_and_never_queues_without_consent() {
        let here = Uuid::new_v4();
        let there = Uuid::new_v4();
        let request = Uuid::new_v4();
        let run = |r: &Route, nodes| plan(r, here, CandidateReply { nodes }, request).unwrap();
        let mut r = route();
        let mut local = node(here, CandidateState::Ready);
        let remote = node(there, CandidateState::Ready);
        let preview = run(&r, vec![remote.clone(), local.clone()]);
        assert_eq!(preview["target"], local.candidates[0].agent_ref);
        assert_eq!(preview["arguments"]["project"], "local-name");
        assert_eq!(preview["arguments"]["request_id"], json!(request));
        local.candidates[0].state = CandidateState::Queued;
        assert_eq!(run(&r, vec![local.clone()])["decision"], "no_match");
        r.allow_queue = true;
        assert_eq!(
            run(&r, vec![local.clone(), remote.clone()])["target"],
            remote.candidates[0].agent_ref
        );
        r.target = Some(local.candidates[0].agent_ref.clone());
        assert_eq!(
            run(&r, vec![local.clone(), remote.clone()])["target"],
            local.candidates[0].agent_ref
        );
        assert_eq!(run(&r, vec![remote])["decision"], "no_match");
        r.harness = Some(HarnessKind::Pi);
        assert_eq!(run(&r, vec![local])["decision"], "no_match");
    }

    #[test]
    fn rejects_stale_inconsistent_and_failed_candidates() {
        let local = Uuid::new_v4();
        let mut stale = node(local, CandidateState::Ready);
        stale.status = CandidateNodeStatus::Stale;
        let mut failed = node(Uuid::new_v4(), CandidateState::Ready);
        failed.candidates[0].checks[0].passed = false;
        let mut forged = node(Uuid::new_v4(), CandidateState::Ready);
        forged.candidates[0].node_id = local;
        let result = plan(
            &route(),
            local,
            CandidateReply {
                nodes: vec![stale, failed, forged],
            },
            Uuid::new_v4(),
        )
        .unwrap();
        assert_eq!(result["decision"], "no_match");
        assert_eq!(result["choices"], json!([]));
        assert_eq!(result["blocked"]["AUTHORIZED"], 1);
    }

    #[test]
    fn dispatch_needs_a_stable_id_and_cannot_inject_task_parameters() {
        let mut args = json!({"query":{"operation":"session","project_ref":"demo"},"message":"test","dispatch":true});
        assert!(parse_call("mesh_route", args.clone()).is_err());
        args["request_id"] = json!(Uuid::new_v4());
        assert!(parse_call("mesh_route", args.clone()).is_ok());
        args["requires_approval"] = json!(false);
        assert!(parse_call("mesh_route", args).is_err());
    }
}
