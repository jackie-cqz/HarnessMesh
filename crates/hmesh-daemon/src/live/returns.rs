//! An authenticated plugin can opt into exactly one return action at send time.
//! Plain MCP has no reliable originating window and always uses pull.
use super::*;
use route::{Op, Outbox, Route};

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Mode {
    Pull,
    Notify,
    DeliverResult,
    WakeOrigin,
}
impl Mode {
    fn capability(self) -> &'static str {
        match self {
            Self::Pull => "pull",
            Self::Notify => "notify",
            Self::DeliverResult => "deliver_result",
            Self::WakeOrigin => "wake_origin",
        }
    }
}
#[derive(Serialize, Deserialize)]
pub(super) struct Subscription {
    host: Uuid,
    event_id: Uuid,
    mode: Mode,
    deadline: i64,
    checked: i64,
    intent: bool,
    acked: bool,
    blocked: bool,
    turn_ref: Option<String>,
}
impl Subscription {
    pub(super) fn status(&self) -> &'static str {
        if self.acked {
            return match self.mode {
                Mode::Notify => "notified",
                Mode::DeliverResult => "delivered",
                Mode::WakeOrigin => "awakened",
                Mode::Pull => "available",
            };
        }
        if self.intent {
            return "checking";
        }
        if self.blocked || self.deadline < now() {
            return "blocked";
        }
        "pending"
    }
    pub(super) fn block(&mut self) {
        self.blocked = true;
    }
    fn matches(&self, h: &Host) -> bool {
        self.host == h.session_ref
            && !self.acked
            && !self.blocked
            && now() <= self.deadline
            && h.capabilities
                .iter()
                .any(|cap| cap == self.mode.capability())
    }
}
pub(super) async fn dispatch(
    s: &AppState,
    host: Host,
    node_id: Uuid,
    op: Op,
    mode: Mode,
) -> ApiResult<Value> {
    let subscription = if mode == Mode::Pull {
        None
    } else {
        if !matches!(op, Op::Send { .. })
            || !host.capabilities.iter().any(|cap| cap == mode.capability())
        {
            return Err(denied().into());
        }
        Some(Subscription {
            host: host.session_ref,
            event_id: Uuid::new_v4(),
            mode,
            deadline: now() + 900,
            checked: 0,
            intent: false,
            acked: false,
            blocked: false,
            turn_ref: None,
        })
    };
    route::dispatch(
        s,
        host.profile,
        Route {
            profile: None,
            node_id,
            op,
        },
        subscription,
    )
    .await
}

pub(super) fn ready(db: &Ledger, host: &Host) -> Result<bool> {
    Ok(host.online()
        && !host.busy
        && host.current(db)?
        && !db
            .pending::<Order>(host.session_ref)?
            .iter()
            .any(|o| o.status.active()))
}
/// Revalidate remotely at delivery time. Store only the delivery intent and
/// acknowledgement, never a second copy of the result body in the source DB.
pub(super) async fn poll(s: &AppState, session: Uuid, writer: Uuid) -> Result<Option<Value>> {
    let local = s.instance.card.node_id;
    let candidate = s.store.live(|db| {
        let host = db.find::<Host>(Hosts, session)?.ok_or_else(denied)?;
        if host.writer != writer
            || !host
                .capabilities
                .iter()
                .any(|cap| matches!(cap.as_str(), "wake_origin" | "deliver_result" | "notify"))
            || !ready(db, &host)?
        {
            return Ok(None);
        }
        let mut items = db.list::<Outbox>(Origins, Some(host.profile))?;
        items.sort_by_key(|o| o.subscription.as_ref().map(|sub| sub.checked));
        for mut item in items {
            let Some(sub) = &mut item.subscription else {
                continue;
            };
            if !sub.matches(&host)
                || item.stopped
                || now() - sub.checked < 2
                || !db.active(local, item.request_id)?
            {
                continue;
            }
            // A lost ACK permits reading proof of an already delivered event.
            // Never issue a second wake or append on the basis of a timeout.
            if sub.intent {
                let path = s
                    .instance
                    .dir
                    .join("native-host-intents")
                    .join(host.profile.to_string())
                    .join(format!("result-{}.ack", sub.event_id));
                if !path.is_file() {
                    continue;
                }
            }
            sub.checked = now();
            item.save(db)?;
            return Ok(Some(item));
        }
        Ok(None)
    })?;
    let Some(item) = candidate else {
        return Ok(None);
    };
    let request_id = item.request_id;
    let req = Route {
        profile: None,
        node_id: item.node_id,
        op: Op::Get { request_id },
    };
    let Ok(Ok(Json(receipt))) = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        route::dispatch(s, item.origin.profile_id, req, None),
    )
    .await
    else {
        return Ok(None);
    };
    s.store.live(|db| {
        let host = db.find::<Host>(Hosts, session)?.ok_or_else(denied)?;
        let mut current = db
            .find::<Outbox>(Origins, request_id)?
            .ok_or_else(unknown)?;
        let sub = current.subscription.as_mut().ok_or_else(denied)?;
        if host.writer != writer
            || !ready(db, &host)?
            || !sub.matches(&host)
            || current.stopped
            || !db.active(local, request_id)?
            || receipt["revision"] != current.revision
            || !current.status.done()
        {
            return Ok(None);
        }
        if current.status != Completed
            || receipt["turn_ref"].is_null()
            || (sub.mode == Mode::DeliverResult && !receipt["preview"].is_string())
        {
            sub.block();
            current.save(db)?;
            return Ok(None);
        }
        sub.intent = true;
        let mut frame = json!({"type":"result","request_id":request_id,"session_ref":session,
            "event_id":sub.event_id,"mode":sub.mode});
        if sub.mode == Mode::DeliverResult {
            frame["text"] = receipt["preview"].clone()
        }
        current.save(db)?;
        Ok(Some(frame))
    })
}
pub(super) fn confirm(
    db: &Ledger,
    host: &Host,
    request_id: Uuid,
    event_id: Uuid,
    mode: Mode,
    turn: Option<String>,
    deferred: bool,
) -> Result<()> {
    let mut item = db
        .find::<Outbox>(Origins, request_id)?
        .ok_or_else(unknown)?;
    let sub = item.subscription.as_mut().ok_or_else(denied)?;
    if sub.host != host.session_ref || sub.event_id != event_id || sub.mode != mode || !sub.intent {
        return Err(denied());
    }
    if sub.acked {
        return Ok(());
    }
    if deferred {
        sub.intent = false;
    } else {
        if mode == Mode::WakeOrigin && turn.as_ref().is_none_or(|t| t.is_empty()) {
            return Err(conflict());
        }
        sub.acked = true;
        sub.turn_ref = turn.map(|id| hash(id.as_bytes()));
    }
    item.save(db)
}
