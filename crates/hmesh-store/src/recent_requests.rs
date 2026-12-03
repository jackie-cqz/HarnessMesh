use super::*;
use hmesh_core::{
    recent_requests::{
        RecentRequest, RecentRequestPage, RecentRequestsQuery, RequestCursor, RequestKind,
    },
    sessions::{SessionTurnReceipt, SessionTurnRequest, SessionTurnTarget},
};

const PAGE: &str = "
WITH page AS (
    SELECT kind, request_id, node_id, at FROM (
        SELECT 'task' AS kind, request_id, peer_id AS node_id,
               COALESCE(json_extract(envelope_json,'$.timestamp'),0) AS at
        FROM outbound_tasks
        UNION ALL
        SELECT 'session', request_id, json_extract(request_json,'$.node_id'), COALESCE(requested_at,0)
        FROM outbound_session_requests
    ) AS candidates
    WHERE (?2 IS NULL OR kind=?2) AND (?3 IS NULL OR node_id=?3)
      AND (?4 IS NULL OR at>=?4)
      AND (?5 IS NULL OR (at,kind,request_id)<(?5,?6,?7))
      AND (?9 IS NULL OR EXISTS (SELECT 1 FROM native_delegations d WHERE d.sender=?1
          AND d.profile_id=?9 AND d.kind=candidates.kind AND d.request_id=candidates.request_id))
    ORDER BY at DESC, kind DESC, request_id DESC
    LIMIT ?8
)
SELECT p.kind, p.request_id, p.node_id, p.at,
       COALESCE(t.envelope_json,s.request_json),
       COALESCE(local_task.record_json,t.last_record_json,local_turn.receipt_json,s.receipt_json),
       COALESCE(t.last_observed_at,s.last_observed_at),
       local_task.task_id IS NOT NULL OR local_turn.turn_id IS NOT NULL
FROM page p
LEFT JOIN outbound_tasks t ON p.kind='task' AND t.request_id=p.request_id
LEFT JOIN outbound_session_requests s ON p.kind='session' AND s.request_id=p.request_id
LEFT JOIN tasks local_task ON p.node_id=?1 AND local_task.task_id=t.task_id
LEFT JOIN session_turn_requests local_turn ON p.kind='session' AND p.node_id=?1
    AND local_turn.request_id=p.request_id AND local_turn.sender_node_id=?1
ORDER BY p.at DESC,p.kind DESC,p.request_id DESC";

impl Store {
    /// A bounded local snapshot. Looking up reservations never calls an executor.
    pub fn recent_requests(
        &self,
        node: Uuid,
        query: &RecentRequestsQuery,
    ) -> Result<RecentRequestPage> {
        self.recent_requests_for_profile(node, query, None)
    }

    pub fn recent_requests_for_profile(
        &self,
        node: Uuid,
        query: &RecentRequestsQuery,
        profile: Option<Uuid>,
    ) -> Result<RecentRequestPage> {
        let cursor = query.checked_cursor()?;
        let limit = query.page_size();
        self.read(|c| {
            let mut statement = c.prepare(PAGE).map_err(internal)?;
            let mut rows = statement
                .query(params![
                    node.to_string(),
                    query.kind.map(RequestKind::as_str),
                    query.node_id.map(|id| id.to_string()),
                    query.since,
                    cursor.as_ref().map(|cursor| cursor.at),
                    cursor.as_ref().map(|cursor| cursor.kind.as_str()),
                    cursor.map(|cursor| cursor.request_id.to_string()),
                    (limit + 1) as i64,
                    profile.map(|id| id.to_string()),
                ])
                .map_err(internal)?;
            let mut requests = Vec::with_capacity(limit);
            while requests.len() < limit {
                let Some(row) = rows.next().map_err(internal)? else {
                    break;
                };
                requests.push(read_row(row)?);
            }
            let next_cursor = if rows.next().map_err(internal)?.is_some() {
                requests.last().map(|last| {
                    RequestCursor {
                        at: last.requested_at.unwrap_or(0),
                        kind: last.kind,
                        request_id: last.request_id,
                    }
                    .encode()
                })
            } else {
                None
            };
            Ok(RecentRequestPage {
                requests,
                next_cursor,
            })
        })
    }
}

fn read_row(row: &rusqlite::Row<'_>) -> Result<RecentRequest> {
    let kind = match row.get::<_, String>(0).map_err(internal)?.as_str() {
        "task" => RequestKind::Task,
        "session" => RequestKind::Session,
        _ => return Err(internal("unknown reservation kind")),
    };
    let at: i64 = row.get(3).map_err(internal)?;
    let body: String = row.get(4).map_err(internal)?;
    let receipt: Option<String> = row.get(5).map_err(internal)?;
    let current: bool = row.get(7).map_err(internal)?;
    let mut result = RecentRequest {
        kind,
        request_id: Uuid::parse_str(&row.get::<_, String>(1).map_err(internal)?)
            .map_err(internal)?,
        node_id: Uuid::parse_str(&row.get::<_, String>(2).map_err(internal)?).map_err(internal)?,
        requested_at: (at > 0).then_some(at),
        last_observed_at: row.get(6).map_err(internal)?,
        status: None,
        observation: if current {
            "current_local"
        } else if receipt.is_some() {
            "last_confirmed"
        } else {
            "reserved"
        },
        attention: None,
        agent_id: None,
        project: None,
        task_id: None,
        attempt_id: None,
        session_id: None,
        turn_id: None,
    };
    match kind {
        RequestKind::Task => {
            let envelope: Envelope<TaskSubmit> = decode(&body)?;
            result.agent_id = Some(envelope.payload.target_agent_id);
            result.project = Some(envelope.payload.project_id);
            result.task_id = Some(envelope.payload.task_id);
            if let Some(receipt) = receipt {
                let task: TaskRecord = decode(&receipt)?;
                result.attempt_id = task.last_attempt_id;
                result.status = Some(status(task.status)?);
                if current {
                    result.last_observed_at = Some(task.updated_at);
                }
            }
        }
        RequestKind::Session => {
            let request: SessionTurnRequest = decode(&body)?;
            match request.target {
                SessionTurnTarget::Open {
                    agent_id,
                    project_id,
                } => {
                    result.agent_id = Some(agent_id);
                    result.project = project_id;
                }
                SessionTurnTarget::OpenDefault {
                    agent_id,
                    expected_project_id,
                } => {
                    result.agent_id = Some(agent_id);
                    result.project = Some(expected_project_id);
                }
                SessionTurnTarget::Append { session_id } => result.session_id = Some(session_id),
            }
            if let Some(receipt) = receipt {
                let turn: SessionTurnReceipt = decode(&receipt)?;
                result.session_id = Some(turn.session_id);
                result.turn_id = Some(turn.turn_id);
                result.agent_id = Some(turn.agent_id);
                result.project = Some(turn.project_id);
                result.status = Some(encode(&turn.status)?.trim_matches('"').to_owned());
                if current {
                    result.last_observed_at = Some(turn.updated_at);
                }
            }
        }
    }
    result.attention = match result.status.as_deref() {
        Some("PENDING_APPROVAL" | "pending_approval") => Some("executor_approval"),
        Some("UNKNOWN" | "interrupted") => Some("origin_review"),
        None => Some("check_original"),
        _ => None,
    };
    Ok(result)
}
