//! Durable receipts and the origin's routing record for MCP session turns.
use super::{Store, decode, encode, internal, native_delegation, sessions::*};
use hmesh_core::sessions::{
    SessionRecord, SessionTurnReceipt, SessionTurnRequest, SessionTurnStatus,
};
use hmesh_core::{ErrorCode, MeshError, Result, now};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use uuid::Uuid;

pub struct SessionTurnOutcome {
    pub status: SessionTurnStatus,
    pub final_text: Option<String>,
    pub stop_reason: Option<String>,
    pub error: Option<String>,
}

pub struct TurnRequestAdmission<'a> {
    pub sender: Uuid,
    pub request: Uuid,
    pub digest: &'a str,
    pub epoch: Option<i64>,
    pub origin_authorization: Option<hmesh_core::native_delegation::OriginAuthorization>,
    pub expected_default_project: Option<&'a str>,
    pub parent_turn: Option<Uuid>,
}

pub(super) fn by_turn(c: &Connection, turn: Uuid) -> Result<SessionTurnReceipt> {
    let row: String = c
        .query_row(
            "SELECT receipt_json FROM session_turn_requests WHERE turn_id=?1",
            [turn.to_string()],
            |row| row.get(0),
        )
        .map_err(internal)?;
    decode(&row)
}

fn save(c: &Connection, receipt: &SessionTurnReceipt) -> Result<()> {
    c.execute(
        "UPDATE session_turn_requests SET receipt_json=?2 WHERE turn_id=?1",
        params![receipt.turn_id.to_string(), encode(receipt)?],
    )
    .map_err(internal)?;
    Ok(())
}

pub(super) fn finish_in(
    c: &Connection,
    session: &SessionRecord,
    turn: Uuid,
    outcome: SessionTurnOutcome,
    events: &[(&str, Value)],
) -> Result<()> {
    let mut receipt = by_turn(c, turn)?;
    if receipt.status.is_terminal()
        || receipt.session_id != session.session_id
        || !outcome.status.is_terminal()
    {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "session turn is not the active request",
        ));
    }
    let active: Option<String> = c
        .query_row(
            "SELECT json_extract(record_json,'$.active_turn_id') FROM sessions WHERE session_id=?1",
            [session.session_id.to_string()],
            |row| row.get(0),
        )
        .map_err(internal)?;
    if active.as_deref() != Some(&turn.to_string()) || session.active_turn_id.is_some() {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "session turn changed before completion",
        ));
    }
    if outcome.status != SessionTurnStatus::Completed {
        native_delegation::stop_children_in(c, turn)?;
    }
    update_session_in(c, session)?;
    receipt.last_seq = append_events_in(c, session.session_id, events)?;
    receipt.status = outcome.status;
    receipt.final_text = outcome.final_text;
    receipt.stop_reason = outcome.stop_reason;
    receipt.error = outcome.error;
    receipt.updated_at = session.updated_at;
    receipt.revision += 1;
    save(c, &receipt)
}

pub(super) fn sync_active_state(c: &Connection, session: &SessionRecord) -> Result<()> {
    let (Some(turn), Some(mut status)) = (
        session.active_turn_id,
        SessionTurnStatus::active(session.status),
    ) else {
        return Ok(());
    };
    if session.stop_requested.is_some() {
        native_delegation::stop_children_in(c, turn)?;
        status = SessionTurnStatus::Cancelling;
    }
    let mut receipt = by_turn(c, turn)?;
    if !receipt.status.is_terminal() && receipt.status != status {
        receipt.status = status;
        receipt.revision += 1;
        receipt.updated_at = session.updated_at;
        save(c, &receipt)?;
    }
    Ok(())
}

impl Store {
    pub fn session_turn_by_id(&self, turn: Uuid) -> Result<SessionTurnReceipt> {
        self.read(|c| by_turn(c, turn))
    }

    pub fn latest_session_turn(
        &self,
        session: Uuid,
        sender: Option<Uuid>,
        with_reply: bool,
    ) -> Result<Option<(Uuid, SessionTurnReceipt)>> {
        self.read(|c| {
            let row = c
                .query_row(
                    "SELECT sender_node_id,receipt_json FROM session_turn_requests
                 WHERE session_id=?1 AND (?2 IS NULL OR sender_node_id=?2)
                   AND (NOT ?3 OR length(trim(json_extract(receipt_json,'$.final_text')))>0)
                 ORDER BY rowid DESC LIMIT 1",
                    params![
                        session.to_string(),
                        sender.map(|id| id.to_string()),
                        with_reply
                    ],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()
                .map_err(internal)?;
            row.map(|(source, receipt)| {
                Ok((
                    Uuid::parse_str(&source).map_err(internal)?,
                    decode(&receipt)?,
                ))
            })
            .transpose()
        })
    }

    pub fn session_turn_receipt(
        &self,
        sender: Uuid,
        request: Uuid,
    ) -> Result<Option<(String, SessionTurnReceipt)>> {
        self.read(|c| {
            let row: Option<(String, String)> = c.query_row("SELECT request_digest,receipt_json FROM session_turn_requests WHERE sender_node_id=?1 AND request_id=?2", params![sender.to_string(), request.to_string()], |r| Ok((r.get(0)?,r.get(1)?))).optional().map_err(internal)?;
            let Some((digest, body)) = row else { return Ok(None) };
            let mut receipt: SessionTurnReceipt = decode(&body)?;
            if !receipt.status.is_terminal() {
                receipt.last_seq = last_seq_in(c, receipt.session_id)?;
            }
            Ok(Some((digest,receipt)))
        })
    }

    /// Session reservation, input event and deduplication record commit together.
    pub fn admit_session_turn(
        &self,
        session: &SessionRecord,
        create: bool,
        sender: Uuid,
        request: Uuid,
        digest: &str,
        events: &[(&str, Value)],
    ) -> Result<()> {
        self.admit_session_turn_with_grant(
            session,
            create,
            TurnRequestAdmission {
                sender,
                request,
                digest,
                epoch: None,
                origin_authorization: None,
                expected_default_project: None,
                parent_turn: None,
            },
            events,
        )
    }

    pub fn admit_session_turn_with_grant(
        &self,
        session: &SessionRecord,
        create: bool,
        admission: TurnRequestAdmission<'_>,
        events: &[(&str, Value)],
    ) -> Result<()> {
        let TurnRequestAdmission {
            sender,
            request,
            digest,
            epoch,
            origin_authorization,
            expected_default_project,
            parent_turn,
        } = admission;
        let turn_id = session
            .active_turn_id
            .ok_or_else(|| MeshError::input("turn has no ID"))?;
        let status = SessionTurnStatus::active(session.status)
            .ok_or_else(|| MeshError::input("turn is not active"))?;
        self.transaction(|tx| {
            if let Some(origin) = origin_authorization {
                let binding=hmesh_core::native_delegation::RequestBinding {
                    kind:hmesh_core::native_delegation::DelegationKind::Session,request_id:request,origin,
                };
                if let Some(parent)=parent_turn {
                    if !create || sender != session.origin.root_node_id {
                        return Err(MeshError::input("a managed child requires a new session bound to its verified origin"));
                    }
                    native_delegation::bind_child_in(tx,parent,binding,turn_id,session)?;
                } else {
                    native_delegation::require_receiver_in(tx,sender,origin.profile_id,session.agent_id,
                        &session.project_id,hmesh_core::native_delegation::DelegationKind::Session)?;
                    native_delegation::bind_in(tx,sender,session.node_id,binding,
                        Some(turn_id), sender==session.node_id)?;
                }
            } else {
                native_delegation::require_legacy_in(tx,sender,hmesh_core::native_delegation::DelegationKind::Session,request)?;
            }
            let exists: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM session_turn_requests WHERE sender_node_id=?1 AND request_id=?2)", params![sender.to_string(),request.to_string()], |row| row.get(0)).map_err(internal)?;
            if exists { return Err(MeshError::new(ErrorCode::TaskConflict, "session request already exists")); }
            if let Some(expected) = expected_default_project {
                let current = super::projects::session_default_in(tx, session.agent_id)?;
                if current != expected || session.project_id != expected {
                    return Err(MeshError::new(ErrorCode::TaskConflict,
                        "the Agent's default project changed; refresh its directory or specify a project"));
                }
            }
            if create {
                insert_session_in(tx,session)?;
                if let Some(origin) = origin_authorization && parent_turn.is_none() {
                    tx.execute("INSERT INTO native_session_owners VALUES(?1,?2,?3)",
                        params![session.session_id.to_string(),sender.to_string(),origin.profile_id.to_string()])
                        .map_err(internal)?;
                }
            } else {
                update_session_in(tx, session)?;
            }
            let epoch = epoch.map_or_else(|| super::write_grants::current_epoch(tx), Ok)?;
            super::write_grants::bind_session(tx, session, epoch)?;
            let after = last_seq_in(tx, session.session_id)?;
            let last_seq = append_events_in(tx, session.session_id, events)?;
            let receipt = SessionTurnReceipt {
                request_id: request, node_id: session.node_id, session_id: session.session_id, turn_id,
                agent_id: session.agent_id, project_id: session.project_id.clone(), status,
                updated_at: session.updated_at, revision: 1, after, last_seq,
                final_text: None, stop_reason: None, error: None,
            };
            if origin_authorization.is_some() {
                let shared=session.shared_turn_from==Some(sender);
                super::write_grants::check_native_turn(tx,&receipt,sender,epoch,shared)?;
                tx.execute("UPDATE native_delegations SET turn_write_epoch=?2,turn_shared_scope=?3
                    WHERE kind='session' AND execution_id=?1",
                    params![turn_id.to_string(),epoch,shared]).map_err(internal)?;
            }
            tx.execute("INSERT INTO session_turn_requests VALUES(?1,?2,?3,?4,?5,?6)", params![sender.to_string(),request.to_string(),digest,turn_id.to_string(),session.session_id.to_string(),encode(&receipt)?]).map_err(internal)?;
            Ok(())
        })
    }

    /// The last event cursor and terminal text are sealed with the session update.
    pub fn finish_session_turn(
        &self,
        session: &SessionRecord,
        turn: Uuid,
        outcome: SessionTurnOutcome,
        events: &[(&str, Value)],
    ) -> Result<()> {
        self.transaction(|tx| finish_in(tx, session, turn, outcome, events))
    }

    pub fn remember_session_request(&self, request: &SessionTurnRequest) -> Result<()> {
        self.remember_session_request_from(None, request)
    }

    pub fn remember_session_request_from(
        &self,
        sender: Option<Uuid>,
        request: &SessionTurnRequest,
    ) -> Result<()> {
        self.transaction(|tx| {
            if let Some(sender) = sender {
                if let Some(origin) = request.origin_authorization {
                    native_delegation::bind_in(tx, sender,request.node_id,
                        hmesh_core::native_delegation::RequestBinding {
                            kind: hmesh_core::native_delegation::DelegationKind::Session, request_id: request.request_id, origin,
                        },None,true)?;
                } else {
                    native_delegation::require_legacy_in(tx,sender,hmesh_core::native_delegation::DelegationKind::Session,request.request_id)?;
                }
            }
            let body = encode(request)?;
            let id = request.request_id.to_string();
            let existing: Option<String> = tx
                .query_row(
                    "SELECT request_json FROM outbound_session_requests WHERE request_id=?1",
                    [&id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(internal)?;
            if let Some(existing) = existing {
                if existing != body {
                    return Err(MeshError::new(
                        ErrorCode::TaskConflict,
                        "request_id is already bound to different session input",
                    ));
                }
            } else {
                tx.execute(
                    "INSERT INTO outbound_session_requests(request_id,request_json,requested_at) VALUES(?1,?2,?3)",
                    params![id, body, now()],
                )
                .map_err(internal)?;
            }
            Ok(())
        })
    }

    pub fn outbound_session_request(
        &self,
        id: Uuid,
    ) -> Result<Option<(SessionTurnRequest, Option<SessionTurnReceipt>)>> {
        self.read(|c| {
            let row: Option<(String, Option<String>)> = c.query_row("SELECT request_json,receipt_json FROM outbound_session_requests WHERE request_id=?1", [id.to_string()], |row| Ok((row.get(0)?,row.get(1)?))).optional().map_err(internal)?;
            row.map(|(request, receipt)| Ok((decode(&request)?,receipt.as_deref().map(decode).transpose()?))).transpose()
        })
    }

    pub fn observe_session_turn(
        &self,
        receipt: &SessionTurnReceipt,
    ) -> Result<Option<SessionTurnReceipt>> {
        // Offline observations retain status and identity only.
        let metadata = receipt.clone().metadata();
        let id = metadata.request_id.to_string();
        self.transaction(|tx| {
            let row: Option<String> = tx
                .query_row(
                    "SELECT receipt_json FROM outbound_session_requests WHERE request_id=?1",
                    [&id],
                    |row| row.get(0),
                )
                .map_err(internal)?;
            if let Some(row) = row {
                let previous: SessionTurnReceipt = decode(&row)?;
                if previous.turn_id != metadata.turn_id
                    || previous.session_id != metadata.session_id
                {
                    return Err(MeshError::new(
                        ErrorCode::TaskConflict,
                        "executor returned a different turn for the same request",
                    ));
                }
                if previous.revision > metadata.revision
                    || (previous.status.is_terminal() && previous.status != metadata.status)
                {
                    return Ok(Some(previous));
                }
            }
            tx.execute(
                "UPDATE outbound_session_requests SET receipt_json=?2,last_observed_at=?3 WHERE request_id=?1",
                params![id, encode(&metadata)?, now()],
            )
            .map_err(internal)?;
            Ok(None)
        })
    }
}
