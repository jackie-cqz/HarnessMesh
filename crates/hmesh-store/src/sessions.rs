//! Interactive sessions and their ordered events.
use super::{QUEUED_MESSAGE, Store, decode, encode, internal};
use hmesh_core::sessions::{SessionDirectoryQuery, SessionEvent, SessionRecord};
use hmesh_core::*;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use uuid::Uuid;

fn status_text(record: &SessionRecord) -> Result<String> {
    encode(&record.status).map(|s| s.trim_matches('"').to_owned())
}
fn unknown() -> MeshError {
    MeshError::new(ErrorCode::TaskUnknown, "unknown session")
}

pub(super) fn insert_session_in(c: &Connection, record: &SessionRecord) -> Result<()> {
    let inserted = c
        .execute(
            "INSERT OR IGNORE INTO sessions VALUES(?1,?2,?3,?4,?5)",
            params![
                record.session_id.to_string(),
                record.agent_id.to_string(),
                status_text(record)?,
                record.updated_at,
                encode(record)?
            ],
        )
        .map_err(internal)?;
    if inserted != 1 {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "a session with this ID already exists",
        ));
    }
    Ok(())
}

pub(super) fn update_session_in(c: &Connection, record: &SessionRecord) -> Result<()> {
    let changed = c
        .execute(
            "UPDATE sessions SET status=?2, updated_at=?3, record_json=?4 WHERE session_id=?1",
            params![
                record.session_id.to_string(),
                status_text(record)?,
                record.updated_at,
                encode(record)?
            ],
        )
        .map_err(internal)?;
    if changed != 1 {
        return Err(unknown());
    }
    Ok(())
}

pub(super) fn last_seq_in(c: &Connection, id: Uuid) -> Result<u64> {
    c.query_row(
        "SELECT COALESCE(MAX(seq),0) FROM session_events WHERE session_id=?1",
        [id.to_string()],
        |row| row.get(0),
    )
    .map_err(internal)
}

pub(super) fn append_events_in(
    c: &Connection,
    id: Uuid,
    events: &[(impl AsRef<str>, Value)],
) -> Result<u64> {
    let mut seq = last_seq_in(c, id)?;
    let created_at = now();
    for (kind, payload) in events {
        seq += 1;
        c.execute(
            "INSERT INTO session_events VALUES(?1,?2,?3,?4,?5)",
            params![
                id.to_string(),
                seq,
                created_at,
                kind.as_ref(),
                encode(payload)?
            ],
        )
        .map_err(internal)?;
    }
    Ok(seq)
}

impl Store {
    pub fn create_session(&self, record: &SessionRecord) -> Result<()> {
        self.transaction(|tx| insert_session_in(tx, record))
    }
    pub fn create_session_with_write_grant(
        &self,
        record: &SessionRecord,
        epoch: i64,
    ) -> Result<()> {
        self.transaction(|tx| {
            insert_session_in(tx, record)?;
            super::write_grants::bind_session(tx, record, epoch)
        })
    }
    pub fn session(&self, id: Uuid) -> Result<SessionRecord> {
        self.read(|c| {
            let text: Option<String> = c
                .query_row(
                    "SELECT record_json FROM sessions WHERE session_id=?1",
                    [id.to_string()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(internal)?;
            decode(&text.ok_or_else(unknown)?)
        })
    }
    /// Replace a session's record with a changed copy.
    pub fn update_session(&self, record: &SessionRecord) -> Result<()> {
        self.update_session_and_events(record, &[])
    }

    pub fn update_session_and_events(
        &self,
        record: &SessionRecord,
        events: &[(&str, Value)],
    ) -> Result<()> {
        self.update_session_and_events_in(record, events, None)
    }

    /// Apply a new turn's fence or keep and check the fence of a pending turn being approved.
    pub fn update_session_turn(
        &self,
        record: &SessionRecord,
        events: &[(&str, Value)],
        epoch: Option<i64>,
    ) -> Result<()> {
        self.update_session_and_events_in(record, events, Some(epoch))
    }

    fn update_session_and_events_in(
        &self,
        record: &SessionRecord,
        events: &[(&str, Value)],
        grant: Option<Option<i64>>,
    ) -> Result<()> {
        self.transaction(|tx| {
            if let Some(epoch) = grant {
                if let Some(epoch) = epoch {
                    super::write_grants::bind_session(tx, record, epoch)?;
                } else {
                    super::write_grants::check_session(tx, record)?;
                }
            }
            update_session_in(tx, record)?;
            if !events.is_empty() {
                append_events_in(tx, record.session_id, events)?;
            }
            super::session_turns::sync_active_state(tx, record)
        })
    }
    /// Most recently active first.
    pub fn sessions(&self, limit: usize) -> Result<Vec<SessionRecord>> {
        self.read(|c| {
            let mut q = c
                .prepare("SELECT record_json FROM sessions ORDER BY updated_at DESC, rowid DESC LIMIT ?1")
                .map_err(internal)?;
            let rows = q
                .query_map([limit as i64], |r| r.get::<_, String>(0))
                .map_err(internal)?;
            rows.map(|row| decode(&row.map_err(internal)?)).collect()
        })
    }
    pub fn open_agent_sessions(&self, agent: Uuid) -> Result<Vec<SessionRecord>> {
        self.read(|c| {
            let mut q = c
                .prepare("SELECT record_json FROM sessions WHERE agent_id=?1 AND status<>'closed'")
                .map_err(internal)?;
            let rows = q
                .query_map([agent.to_string()], |r| r.get::<_, String>(0))
                .map_err(internal)?;
            rows.map(|row| decode(&row.map_err(internal)?)).collect()
        })
    }
    pub fn pending_shared_sessions(&self) -> Result<Vec<SessionRecord>> {
        self.read(|c| {
            let mut q = c.prepare("SELECT record_json FROM sessions WHERE status='pending_approval' AND json_extract(record_json,'$.shared_turn_from') IS NOT NULL").map_err(internal)?;
            let rows = q.query_map([], |row| row.get::<_, String>(0)).map_err(internal)?;
            rows.map(|row| decode(&row.map_err(internal)?)).collect()
        })
    }
    pub fn pending_peer_sessions(&self, local: Uuid) -> Result<Vec<SessionRecord>> {
        self.read(|c| {
            let mut q = c
                .prepare(
                    "SELECT record_json FROM sessions WHERE status='pending_approval'
                AND json_extract(record_json,'$.origin.root_node_id')<>?1",
                )
                .map_err(internal)?;
            let rows = q
                .query_map([local.to_string()], |r| r.get::<_, String>(0))
                .map_err(internal)?;
            rows.map(|row| decode(&row.map_err(internal)?)).collect()
        })
    }

    pub fn sessions_in_flight(&self) -> Result<Vec<SessionRecord>> {
        self.read(|c| {
            let mut q = c.prepare("SELECT record_json FROM sessions WHERE status IN ('running','waiting_permission')").map_err(internal)?;
            let rows = q.query_map([], |row| row.get::<_, String>(0)).map_err(internal)?;
            rows.map(|row| decode(&row.map_err(internal)?)).collect()
        })
    }
    /// Authorize the scope in SQL before applying pagination. Explicit IDs
    /// were already checked against the executor's current share policy.
    pub fn session_directory(
        &self,
        filter: &SessionDirectoryQuery,
        origin: Option<Uuid>,
        shared: &[Uuid],
        native_scope: Option<(Uuid, Uuid)>,
    ) -> Result<Vec<SessionRecord>> {
        filter.validate()?;
        let status = filter.status.map(|status| encode(&status)).transpose()?;
        self.read(|c| {
            let mut q = c.prepare("SELECT s.record_json FROM sessions s LEFT JOIN session_marks m ON m.session_id=s.session_id
                LEFT JOIN native_session_owners n ON n.session_id=s.session_id
                WHERE (?1 IS NULL OR s.agent_id=?1)
                AND (?2 IS NULL OR json_extract(s.record_json,'$.project_id')=?2)
                AND (?3 IS NULL OR s.status=?3)
                AND (?4 IS NULL OR (s.updated_at,s.session_id)<(?4,?5))
                AND (?6 IS NULL OR (coalesce(m.hidden,0)=0 AND (
                    (json_extract(s.record_json,'$.origin.node_id')=?6 AND (
                        json_extract(s.record_json,'$.cwd') IS NULL OR EXISTS (
                            SELECT 1 FROM projects p WHERE p.path=json_extract(s.record_json,'$.cwd') AND p.shared=1 AND p.hidden=0
                        ) OR EXISTS (
                            SELECT 1 FROM native_device_projects d WHERE d.peer_id=?6 AND d.agent_id=s.agent_id
                            AND d.project_id=json_extract(s.record_json,'$.project_id') AND d.project_root=json_extract(s.record_json,'$.cwd')
                        )
                    )) OR s.session_id IN (SELECT value FROM json_each(?7))
                )))
                AND (
                    (?9 IS NULL AND (?6 IS NULL OR n.session_id IS NULL))
                    OR (?9 IS NOT NULL AND ((?6 IS NOT NULL AND n.session_id IS NULL) OR (n.profile_id=?9 AND n.node_id=?10))
                        AND (EXISTS (SELECT 1 FROM native_device_projects d WHERE d.peer_id=?10 AND d.agent_id=s.agent_id
                            AND d.project_id=json_extract(s.record_json,'$.project_id'))
                            OR (NOT EXISTS(SELECT 1 FROM device_grants WHERE peer_id=?10)
                            AND EXISTS (SELECT 1 FROM native_receiver_grants g JOIN native_receivers r USING(agent_id)
                                WHERE g.node_id=?10 AND g.profile_id IN (?9,?11) AND g.agent_id=s.agent_id AND r.enabled
                                AND g.kind='session' AND g.project_id=json_extract(s.record_json,'$.project_id')))))
                ) ORDER BY s.updated_at DESC,s.session_id DESC LIMIT ?8").map_err(internal)?;
            let rows = q.query_map(params![
                filter.agent_id.map(|id|id.to_string()),&filter.project_id,status.as_deref().map(|s|s.trim_matches('"')),
                filter.cursor.as_ref().map(|c|c.updated_at),filter.cursor.as_ref().map(|c|c.session_id.to_string()),
                origin.map(|id|id.to_string()),encode(&shared)?,filter.limit.unwrap_or(30)+1,
                native_scope.map(|(_,profile)|profile.to_string()),native_scope.map(|(node,_)|node.to_string()),
                crate::native_delegation::DEVICE_PROFILE,
            ],|row|row.get::<_,String>(0)).map_err(internal)?;
            rows.map(|row|decode(&row.map_err(internal)?)).collect()
        })
    }
    /// The latest model use each session of this computer's agents reported
    /// (its `usage` events), newest first, with cost totals per currency.
    /// Sessions whose agent reported nothing are only counted.
    pub fn session_usage_report(&self, limit: usize) -> Result<Value> {
        self.read(|c| {
            let total: i64 = c
                .query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))
                .map_err(internal)?;
            let mut q = c
                .prepare("SELECT s.record_json,e.payload_json,e.created_at FROM session_events e JOIN sessions s ON s.session_id=e.session_id WHERE e.kind='usage' AND e.seq=(SELECT MAX(l.seq) FROM session_events l WHERE l.session_id=e.session_id AND l.kind='usage') ORDER BY e.created_at DESC, e.session_id")
                .map_err(internal)?;
            let rows = q
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                })
                .map_err(internal)?;
            let mut out = Vec::new();
            let mut totals: std::collections::BTreeMap<String, f64> = Default::default();
            for row in rows {
                let (record, usage, at) = row.map_err(internal)?;
                let record: SessionRecord = decode(&record)?;
                let usage: Value = decode(&usage)?;
                if let (Some(amount), Some(currency)) = (
                    usage.pointer("/cost/amount").and_then(Value::as_f64),
                    usage.pointer("/cost/currency").and_then(Value::as_str),
                ) {
                    *totals.entry(currency.to_owned()).or_default() += amount;
                }
                out.push(serde_json::json!({
                    "session_id":record.session_id,
                    "title":record.title,
                    "agent_id":record.agent_id,
                    "agent_name":record.agent_name,
                    "turns":record.turns,
                    "status":record.status,
                    "usage":usage,
                    "reported_at":at,
                }));
            }
            let reported = out.len();
            out.truncate(limit);
            Ok(serde_json::json!({
                "sessions_total":total,
                "sessions_reported":reported,
                "rows":out,
                "row_limit":limit,
                "cost_totals":totals.into_iter().map(|(currency, amount)| serde_json::json!({"currency":currency,"amount":amount})).collect::<Vec<_>>(),
            }))
        })
    }
    pub fn append_session_event(
        &self,
        session_id: Uuid,
        kind: &str,
        payload: &Value,
    ) -> Result<SessionEvent> {
        self.transaction(|tx| {
            let seq: i64 = tx
                .query_row(
                    "SELECT COALESCE(MAX(seq),0)+1 FROM session_events WHERE session_id=?1",
                    [session_id.to_string()],
                    |r| r.get(0),
                )
                .map_err(internal)?;
            let created_at = now();
            tx.execute(
                "INSERT INTO session_events VALUES(?1,?2,?3,?4,?5)",
                params![
                    session_id.to_string(),
                    seq,
                    created_at,
                    kind,
                    encode(payload)?
                ],
            )
            .map_err(internal)?;
            Ok(SessionEvent {
                session_id,
                seq: seq as u64,
                created_at,
                kind: kind.to_owned(),
                payload: payload.clone(),
            })
        })
    }
    /// Append several events at once: all are stored, or none.
    pub fn append_session_events(
        &self,
        session_id: Uuid,
        events: &[(String, Value)],
    ) -> Result<Option<u64>> {
        if events.is_empty() {
            return Ok(None);
        }
        self.transaction(|tx| append_events_in(tx, session_id, events).map(Some))
    }
    /// Turn a session's queued messages (kind `queued_message`, see
    /// `QUEUED_MESSAGE`) into `user_message` events after every event so
    /// far, in one transaction. Returns the last new sequence number.
    pub fn release_queued_messages(&self, session_id: Uuid) -> Result<Option<u64>> {
        self.transaction(|tx| {
            let id = session_id.to_string();
            let queued: Vec<String> = {
                let mut q = tx
                    .prepare(
                        "SELECT payload_json FROM session_events WHERE session_id=?1 AND kind=?2 ORDER BY seq",
                    )
                    .map_err(internal)?;
                q.query_map(params![id, QUEUED_MESSAGE], |r| r.get::<_, String>(0))
                    .map_err(internal)?
                    .collect::<rusqlite::Result<_>>()
                    .map_err(internal)?
            };
            if queued.is_empty() {
                return Ok(None);
            }
            // Numbered after every event so far, including the queued ones:
            // a reader already past them still sees the new events.
            let mut seq: i64 = tx
                .query_row(
                    "SELECT COALESCE(MAX(seq),0) FROM session_events WHERE session_id=?1",
                    [&id],
                    |r| r.get(0),
                )
                .map_err(internal)?;
            tx.execute(
                "DELETE FROM session_events WHERE session_id=?1 AND kind=?2",
                params![id, QUEUED_MESSAGE],
            )
            .map_err(internal)?;
            let created_at = now();
            for payload in queued {
                seq += 1;
                tx.execute(
                    "INSERT INTO session_events VALUES(?1,?2,?3,?4,?5)",
                    params![id, seq, created_at, "user_message", payload],
                )
                .map_err(internal)?;
            }
            Ok(Some(seq as u64))
        })
    }
    /// Whether any of a session's events is marked `"replayed": true`.
    pub fn has_replayed_events(&self, id: Uuid) -> Result<bool> {
        self.read(|c| {
            c.query_row(
                "SELECT EXISTS(SELECT 1 FROM session_events WHERE session_id=?1 AND json_extract(payload_json,'$.replayed')=1)",
                [id.to_string()],
                |r| r.get(0),
            )
            .map_err(internal)
        })
    }
    /// The payload of a session's most recent event of one kind.
    pub fn latest_session_event(&self, id: Uuid, kind: &str) -> Result<Option<Value>> {
        self.read(|c| {
            c.query_row(
                "SELECT payload_json FROM session_events WHERE session_id=?1 AND kind=?2 ORDER BY seq DESC LIMIT 1",
                params![id.to_string(), kind],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(internal)?
            .map(|payload| decode(&payload))
            .transpose()
        })
    }
    /// The sequence number of the session's latest event of `kind`.
    pub fn last_session_event_seq(&self, id: Uuid, kind: &str) -> Result<Option<u64>> {
        self.read(|c| {
            let seq: Option<i64> = c
                .query_row(
                    "SELECT max(seq) FROM session_events WHERE session_id=?1 AND kind=?2",
                    params![id.to_string(), kind],
                    |r| r.get(0),
                )
                .map_err(internal)?;
            Ok(seq.map(|s| s as u64))
        })
    }
    pub fn session_events(&self, id: Uuid, after: u64, limit: usize) -> Result<Vec<SessionEvent>> {
        self.session_events_in_scope(id, after, limit, false, true)
    }
    pub fn conversation_events(
        &self,
        id: Uuid,
        after: u64,
        limit: usize,
        include_usage: bool,
    ) -> Result<Vec<SessionEvent>> {
        self.session_events_in_scope(id, after, limit, true, include_usage)
    }
    fn session_events_in_scope(
        &self,
        id: Uuid,
        after: u64,
        limit: usize,
        conversation_only: bool,
        include_usage: bool,
    ) -> Result<Vec<SessionEvent>> {
        self.read(|c| {
            let mut q = c
                .prepare(
                    "SELECT seq,created_at,kind,payload_json FROM session_events WHERE session_id=?1 AND seq>?2
                     AND (NOT ?4 OR kind IN ('user_message','agent_message_chunk','turn_end') OR (?5 AND kind='usage'))
                     ORDER BY seq LIMIT ?3",
                )
                .map_err(internal)?;
            let rows = q
                .query_map(params![id.to_string(), after as i64, limit as i64, conversation_only, include_usage], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(internal)?;
            rows.map(|row| {
                let (seq, created_at, kind, payload) = row.map_err(internal)?;
                Ok(SessionEvent {
                    session_id: id,
                    seq: seq as u64,
                    created_at,
                    kind,
                    payload: decode(&payload)?,
                })
            })
            .collect()
        })
    }
    /// Remember a session this node opened on a paired node.
    pub fn record_remote_session(&self, peer: Uuid, record: &SessionRecord) -> Result<()> {
        self.record_remote_session_with_title(peer, record, "")
    }

    /// The title comes from the local submission, never from the peer record.
    pub fn record_remote_session_with_title(
        &self,
        peer: Uuid,
        record: &SessionRecord,
        local_title: &str,
    ) -> Result<()> {
        let mut record = record.clone().for_peer();
        record.title = local_title.to_owned();
        record.origin.label = None;
        record.agent_session_id = None;
        record.last_final_text = None;
        record.last_stop_reason = None;
        record.pending_message = None;
        record.config_options.clear();
        record.config_values.clear();
        if !matches!(
            record.last_error.as_deref(),
            Some(
                "the executor no longer authorizes this session"
                    | "pairing was revoked"
                    | "lost contact with the computer running this session; the work there may still be running"
            )
        ) {
            record.last_error = None;
        }
        self.transaction(|tx| {
            tx.execute(
                "INSERT INTO remote_sessions VALUES(?1,?2,?3,?4)
                 ON CONFLICT(session_id) DO UPDATE SET record_json=CASE WHEN ?5='' THEN
                    json_set(excluded.record_json,'$.title',coalesce(json_extract(remote_sessions.record_json,'$.title'),''))
                 ELSE excluded.record_json END",
                params![record.session_id.to_string(), peer.to_string(), record.created_at, encode(&record)?, local_title],
            )
            .map_err(internal)?;
            Ok(())
        })
    }
    /// Sessions opened from here on paired nodes, newest first, with the peer.
    pub fn remote_sessions(&self, limit: usize) -> Result<Vec<(Uuid, SessionRecord)>> {
        self.read(|c| {
            let mut q = c
                .prepare("SELECT peer_id, record_json FROM remote_sessions ORDER BY created_at DESC, rowid DESC LIMIT ?1")
                .map_err(internal)?;
            let rows = q
                .query_map([limit as i64], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(internal)?;
            rows.map(|row| {
                let (peer, record) = row.map_err(internal)?;
                Ok((
                    Uuid::parse_str(&peer).map_err(internal)?,
                    decode(&record)?,
                ))
            })
            .collect()
        })
    }
    pub fn remote_session_peer(&self, id: Uuid) -> Result<Option<Uuid>> {
        self.read(|c| {
            let peer: Option<String> = c
                .query_row(
                    "SELECT peer_id FROM remote_sessions WHERE session_id=?1",
                    [id.to_string()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(internal)?;
            peer.map(|p| Uuid::parse_str(&p).map_err(internal))
                .transpose()
        })
    }

    pub fn remote_session(&self, id: Uuid) -> Result<Option<(Uuid, SessionRecord)>> {
        self.read(|c| {
            let row: Option<(String, String)> = c
                .query_row(
                    "SELECT peer_id, record_json FROM remote_sessions WHERE session_id=?1",
                    [id.to_string()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(internal)?;
            row.map(|(peer, record)| {
                Ok((Uuid::parse_str(&peer).map_err(internal)?, decode(&record)?))
            })
            .transpose()
        })
    }
}
