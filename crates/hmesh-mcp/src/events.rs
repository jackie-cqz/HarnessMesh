//! A push is a hint to this subscribing connection, never a read receipt.
//! The durable inbox is profile-scoped and survives stdio/Daemon restarts.
use super::*;
use hmesh_core::request_events::{Command, Kind};
use std::collections::HashMap;
pub(super) fn schema() -> Value {
    json!({"name":"mesh_events","description":"Opt into status notifications for one original task, session or live request. Subscribe on this connection for notifications/message. List unacknowledged events after reconnect. Read authorized content separately via mesh_get_request or mesh_live_session get. Ack one event_id only after processing. Unsubscribe removes the watch and its notices, not the work.",
    "inputSchema":{"type":"object","additionalProperties":false,"required":["action"],"properties":{
        "action":{"type":"string","enum":["subscribe","list","ack","unsubscribe"]},
        "kind":{"type":"string","enum":["task","session","live"]},
        "request_id":{"type":"string","format":"uuid"},"event_id":{"type":"string","format":"uuid"},
        "after":{"type":"integer","minimum":0,"description":"Page cursor from next_after. Omit for all unread."}
    }}})
}

#[derive(Default)]
pub(super) struct Push {
    pub(super) muted: bool,
    // Cursor per subscription. Looking up a newly added watch must not replay
    // messages already emitted for a different watch on this connection.
    subscriptions: HashMap<(Kind, Uuid), u64>,
}
impl Push {
    pub(super) fn active(&self) -> bool {
        !self.muted && !self.subscriptions.is_empty()
    }
    pub(super) fn set_level(&mut self, level: Option<&str>) -> bool {
        self.muted = match level {
            Some("debug" | "info" | "notice") => false,
            Some("warning" | "error" | "critical" | "alert" | "emergency") => true,
            _ => return false,
        };
        true
    }
    pub(super) fn accepted(&mut self, cmd: Command) {
        match cmd {
            Command::Subscribe { kind, request_id } => {
                self.subscriptions.entry((kind, request_id)).or_default();
            }
            Command::Unsubscribe { kind, request_id } => {
                self.subscriptions.remove(&(kind, request_id));
            }
            _ => {}
        }
    }
    pub(super) async fn poll(&mut self, backend: &OwnerBackend) -> Result<Vec<Value>> {
        let after = self
            .subscriptions
            .values()
            .min()
            .copied()
            .unwrap_or_default();
        let page: Value = backend
            .client()?
            .post_with_timeout("/local/request-events", &Command::List { after }, 2)
            .await?;
        Ok(self.take(page))
    }
    fn take(&mut self, page: Value) -> Vec<Value> {
        let mut notices = vec![];
        for event in page["events"].as_array().into_iter().flatten() {
            let Ok(key) =
                serde_json::from_value::<(Kind, Uuid)>(json!([event["kind"], event["request_id"]]))
            else {
                continue;
            };
            let Some(cursor) = self.subscriptions.get_mut(&key) else {
                continue;
            };
            let Some(seq) = event["sequence"].as_u64() else {
                continue;
            };
            if seq <= *cursor {
                continue;
            }
            *cursor = seq;
            notices.push(json!({"jsonrpc":"2.0","method":"notifications/message","params":{"level":"notice","logger":"harnessmesh.events","data":event}}));
            if event["terminal"] == true {
                self.subscriptions.remove(&key);
            }
        }
        if let Some(next) = page["next_after"].as_u64() {
            for cursor in self.subscriptions.values_mut() {
                *cursor = (*cursor).max(next)
            }
        }
        notices
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn push_is_scoped_to_the_subscribing_connection_and_never_acks() {
        let mut push = Push::default();
        let request_id = Uuid::new_v4();
        let cmd = Command::Subscribe {
            kind: Kind::Session,
            request_id,
        };
        let page = json!({"events":[
            {"sequence":1,"kind":"task","request_id":request_id,"terminal":true},
            {"sequence":2,"kind":"session","request_id":Uuid::new_v4(),"terminal":true},
            {"sequence":3,"kind":"session","request_id":request_id,"terminal":false}
        ],"next_after":3});
        assert!(push.take(page.clone()).is_empty());
        push.accepted(cmd);
        assert_eq!(push.take(page.clone()).len(), 1);
        push.accepted(cmd);
        assert!(push.take(page).is_empty());
        assert!(push.set_level(Some("warning")));
        assert!(!push.active());
        assert!(push.set_level(Some("info")));
        assert!(push.active());
        let last = json!({"events":[{"sequence":4,"kind":"session","request_id":request_id,"terminal":true}],"next_after":4});
        assert_eq!(push.take(last.clone()).len(), 1);
        assert!(!push.active());
        let mut reconnect = Push::default();
        reconnect.accepted(cmd);
        assert_eq!(reconnect.take(last).len(), 1);
    }
    #[test]
    fn rejects_forged_event_fields() {
        for args in [
            json!({"action":"list","profile":"other"}),
            json!({"action":"ack","event_id":Uuid::nil()}),
            json!({"action":"subscribe","kind":"session"}),
            json!({"action":"list","include_result":true}),
        ] {
            assert!(parse_call("mesh_events", args).is_err());
        }
    }
}
