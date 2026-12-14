//! Durable observations for one native caller. Never persist an executor reply here.
use super::*;
use hmesh_core::request_events::{Command, Kind};

#[derive(Debug)]
pub struct Watch {
    pub id: Uuid,
    pub executor: Uuid,
    pub kind: Kind,
    pub request_id: Uuid,
    pub profile: Uuid,
}
const MAX_AGE: i64 = 30 * 86400;
const MAX_PENDING: i64 = 64;

// An incoming request, another profile's request or an untrusted executor
// cannot acquire a watch. Live and ACP share the session revocation kind.
const EXECUTOR: &str = "
SELECT executor FROM native_delegations d
WHERE sender=?1 AND profile_id=?2 AND request_id=?3 AND NOT revoked
AND (executor=sender OR EXISTS(
    SELECT 1 FROM trusted_peers WHERE peer_node_id=d.executor AND status='trusted'))
AND kind=CASE WHEN ?4='live' THEN 'session' ELSE ?4 END
AND CASE ?4
    WHEN 'live' THEN EXISTS(
        SELECT 1 FROM live_origins WHERE id=?3 AND profile=?2 AND executor=d.executor)
    WHEN 'session' THEN EXISTS(
        SELECT 1 FROM outbound_session_requests
        WHERE request_id=?3 AND json_extract(request_json,'$.node_id')=d.executor)
    ELSE EXISTS(SELECT 1 FROM outbound_tasks WHERE request_id=?3 AND peer_id=d.executor)
END";

fn subscribe(
    tx: &Connection,
    sender: Uuid,
    profile: Uuid,
    kind: Kind,
    id: Uuid,
    at: i64,
) -> Result<Value> {
    let source = sender.to_string();
    let key = profile.to_string();
    let request = id.to_string();
    let target: String = tx
        .query_row(EXECUTOR, params![source, key, request, kind.key()], |r| {
            r.get(0)
        })
        .optional()
        .map_err(internal)?
        .ok_or_else(|| {
            MeshError::new(
                ErrorCode::TaskUnknown,
                "unknown request for this Agent profile",
            )
        })?;
    let count: i64 = tx
        .query_row(
            "SELECT count(*) FROM request_watches WHERE profile_id=?1 AND NOT terminal
         AND NOT(kind=?2 AND request_id=?3)",
            params![key, kind.key(), request],
            |r| r.get(0),
        )
        .map_err(internal)?;
    if count >= MAX_PENDING {
        return Err(MeshError::new(
            ErrorCode::RateLimited,
            "too many active request watches",
        ));
    }
    tx.execute(
        "INSERT INTO request_watches(watch_id,sender,profile_id,kind,request_id,executor,created_at,next_check)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?7) ON CONFLICT(profile_id,kind,request_id) DO NOTHING",
        params![Uuid::new_v4().to_string(), source, key, kind.key(), request, target, at],
    )
    .map_err(internal)?;
    Ok(json!({"subscribed":true,"kind":kind,"request_id":id}))
}

fn event(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "sequence":row.get::<_,i64>(0)?,
        "event_id":row.get::<_,String>(1)?,
        "kind":row.get::<_,String>(2)?,
        "request_id":row.get::<_,String>(3)?,
        "node_id":row.get::<_,String>(4)?,
        "status":row.get::<_,String>(5)?,
        "terminal":row.get::<_,bool>(6)?,
        "observed_at":row.get::<_,i64>(7)?
    }))
}

fn list(c: &Connection, sender: Uuid, profile: Uuid, after: u64, at: i64) -> Result<Value> {
    let mut stmt = c
        .prepare(
            "SELECT seq,event_id,kind,request_id,executor,state,e.terminal,observed_at
         FROM request_events e JOIN request_watches w USING(watch_id)
         WHERE sender=?1 AND profile_id=?2 AND seq>?3 AND created_at>?4
         ORDER BY seq LIMIT 51",
        )
        .map_err(internal)?;
    let mut events = stmt
        .query_map(
            params![sender.to_string(), profile.to_string(), after, at - MAX_AGE],
            event,
        )
        .map_err(internal)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(internal)?;
    let more = events.len() > 50;
    events.truncate(50);
    let next = events
        .last()
        .and_then(|row| row["sequence"].as_u64())
        .unwrap_or(after);
    Ok(json!({"events":events,"next_after":next,"more":more}))
}

impl Store {
    pub fn request_events(
        &self,
        sender: Uuid,
        profile: Uuid,
        op: Command,
        at: i64,
    ) -> Result<Value> {
        op.validate()?;
        match op {
            Command::List { after } => self.read(|c| list(c, sender, profile, after, at)),
            Command::Subscribe { kind, request_id } => self.transaction(|tx| subscribe(tx, sender, profile, kind, request_id, at)),
            Command::Ack { event_id } => self.transaction(|tx| {
                let changed = tx
                    .execute(
                        "DELETE FROM request_events WHERE event_id=?1 AND watch_id IN
                     (SELECT watch_id FROM request_watches WHERE sender=?2 AND profile_id=?3)",
                        params![event_id.to_string(), sender.to_string(), profile.to_string()],
                    )
                    .map_err(internal)?;
                Ok(json!({"acknowledged":changed>0}))
            }),
            Command::Unsubscribe { kind, request_id } => self.transaction(|tx| {
                tx.execute(
                    "DELETE FROM request_watches WHERE sender=?1 AND profile_id=?2 AND kind=?3 AND request_id=?4",
                    params![sender.to_string(), profile.to_string(), kind.key(), request_id.to_string()],
                )
                .map_err(internal)?;
                Ok(json!({"subscribed":false}))
            }),
        }
    }

    pub fn due_watches(&self, sender: Uuid, at: i64) -> Result<Vec<Watch>> {
        self.read(|c| {
            if c.query_row("SELECT EXISTS(SELECT 1 FROM request_watches WHERE created_at<=?1)", [at - MAX_AGE], |r| r.get::<_, bool>(0))
                .map_err(internal)?
            {
                c.execute("DELETE FROM request_watches WHERE created_at<=?1", [at - MAX_AGE]).map_err(internal)?;
            }
            let mut stmt = c
                .prepare(
                    "SELECT watch_id,executor,kind,request_id,profile_id FROM request_watches
                 WHERE sender=?1 AND NOT terminal AND next_check<=?2 ORDER BY next_check,watch_id LIMIT 8",
                )
                .map_err(internal)?;
            let mut rows = stmt.query(params![sender.to_string(), at]).map_err(internal)?;
            let mut watches = vec![];
            while let Some(row) = rows.next().map_err(internal)? {
                let uuid = |index: usize| Uuid::parse_str(&row.get::<_, String>(index).map_err(internal)?).map_err(internal);
                let kind = match row.get::<_, String>(2).map_err(internal)?.as_str() {
                    "session" => Kind::Session,
                    "task" => Kind::Task,
                    "live" => Kind::Live,
                    _ => return Err(internal("invalid watch kind")),
                };
                watches.push(Watch {
                    id: uuid(0)?,
                    executor: uuid(1)?,
                    kind,
                    request_id: uuid(3)?,
                    profile: uuid(4)?,
                });
            }
            Ok(watches)
        })
    }

    pub fn record_watch(&self, watch: &Watch, state: &str, terminal: bool, at: i64) -> Result<()> {
        self.transaction(|tx| {
            // Removal/revocation during a lookup invalidates its unique watch ID.
            let id = watch.id.to_string();
            let delay = if matches!(state, "checking" | "blocked") {
                10
            } else {
                3
            };
            let changed = tx
                .execute(
                    "UPDATE request_watches SET last_state=?2,terminal=?3 WHERE watch_id=?1
                 AND NOT terminal AND (last_state IS NOT ?2 OR terminal<>?3)",
                    params![id, state, terminal],
                )
                .map_err(internal)?;
            tx.execute(
                "UPDATE request_watches SET next_check=?2 WHERE watch_id=?1",
                params![id, at + delay],
            )
            .map_err(internal)?;
            if changed > 0 {
                tx.execute(
                    "INSERT INTO request_events(event_id,watch_id,observed_at,state,terminal)
                     VALUES(?1,?2,?3,?4,?5)",
                    params![Uuid::new_v4().to_string(), id, at, state, terminal],
                )
                .map_err(internal)?;
                tx.execute(
                    "DELETE FROM request_events WHERE watch_id=?1 AND seq NOT IN
                     (SELECT seq FROM request_events WHERE watch_id=?1 ORDER BY seq DESC LIMIT 32)",
                    [id],
                )
                .map_err(internal)?;
            }
            Ok(())
        })
    }
}
