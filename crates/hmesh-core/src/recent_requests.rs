//! Read-only discovery of this node's original dispatch reservations.
use crate::{MeshError, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const FEATURE: &str = "recent-requests-v1";
pub const MAX_PAGE_SIZE: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestKind {
    Task,
    Session,
}

impl RequestKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Session => "session",
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RecentRequestsQuery {
    pub kind: Option<RequestKind>,
    pub node_id: Option<Uuid>,
    pub since: Option<i64>,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

impl RecentRequestsQuery {
    pub fn page_size(&self) -> usize {
        self.limit.unwrap_or(20)
    }

    pub fn checked_cursor(&self) -> Result<Option<RequestCursor>> {
        if !(1..=MAX_PAGE_SIZE).contains(&self.page_size())
            || self.node_id.is_some_and(|id| id.is_nil())
            || self.since.is_some_and(|at| at < 0)
        {
            return Err(MeshError::input("invalid recent request filter or limit"));
        }
        self.cursor.as_deref().map(RequestCursor::parse).transpose()
    }

    pub fn local_path(&self) -> Result<String> {
        let cursor = self.checked_cursor()?;
        let mut path = format!("/local/recent-requests?limit={}", self.page_size());
        if let Some(kind) = self.kind {
            path.push_str(&format!("&kind={}", kind.as_str()));
        }
        if let Some(id) = self.node_id {
            path.push_str(&format!("&node_id={id}"));
        }
        if let Some(since) = self.since {
            path.push_str(&format!("&since={since}"));
        }
        if let Some(cursor) = cursor {
            path.push_str(&format!("&cursor={}", cursor.encode()));
        }
        Ok(path)
    }
}

#[derive(Debug)]
pub struct RequestCursor {
    pub at: i64,
    pub kind: RequestKind,
    pub request_id: Uuid,
}

impl RequestCursor {
    fn parse(value: &str) -> Result<Self> {
        fn parts(value: &str) -> Option<RequestCursor> {
            let (at, tail) = value.split_once('.')?;
            let (kind, id) = tail.split_once('.')?;
            let at: i64 = at.parse().ok()?;
            let kind = match kind {
                "task" => RequestKind::Task,
                "session" => RequestKind::Session,
                _ => return None,
            };
            let request_id = Uuid::parse_str(id).ok()?;
            (at >= 0 && !request_id.is_nil()).then_some(RequestCursor {
                at,
                kind,
                request_id,
            })
        }
        (value.len() <= 72)
            .then(|| parts(value))
            .flatten()
            .ok_or_else(|| MeshError::input("invalid recent request cursor"))
    }

    pub fn encode(&self) -> String {
        format!("{}.{}.{}", self.at, self.kind.as_str(), self.request_id)
    }
}

#[derive(Debug, Serialize)]
pub struct RecentRequest {
    pub kind: RequestKind,
    pub request_id: Uuid,
    pub node_id: Uuid,
    pub agent_id: Option<Uuid>,
    pub project: Option<String>,
    pub task_id: Option<Uuid>,
    pub attempt_id: Option<Uuid>,
    pub session_id: Option<Uuid>,
    pub turn_id: Option<Uuid>,
    pub requested_at: Option<i64>,
    pub last_observed_at: Option<i64>,
    pub status: Option<String>,
    pub observation: &'static str,
    pub attention: Option<&'static str>,
}

#[derive(Debug, Serialize)]
pub struct RecentRequestPage {
    pub requests: Vec<RecentRequest>,
    pub next_cursor: Option<String>,
}
