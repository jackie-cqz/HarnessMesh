//! Detect when an executor has restored a backup that might predate admission.
use super::{Store, internal};
pub use hmesh_core::recent_requests::RequestKind as OutboundRequestKind;
use hmesh_core::{ErrorCode, MeshError, Result};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

fn matches_binding(
    c: &Connection,
    kind: OutboundRequestKind,
    request: Uuid,
    peer: Uuid,
    ledger: Option<Uuid>,
) -> Result<Option<bool>> {
    let row: Option<(String, Option<String>)> = c.query_row(
        "SELECT peer_id, ledger_id FROM outbound_execution_ledgers WHERE kind=?1 AND request_id=?2",
        params![kind.as_str(), request.to_string()], |r| Ok((r.get(0)?,r.get(1)?)),
    ).optional().map_err(internal)?;
    let Some((original_peer, original_ledger)) = row else {
        return Ok(None);
    };
    if original_peer != peer.to_string() {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "execution ledger was pinned for a different peer",
        ));
    }
    Ok(Some(ledger.is_some_and(|id| {
        original_ledger.as_deref() == Some(&id.to_string())
    })))
}

impl Store {
    pub fn execution_ledger(&self) -> Result<Uuid> {
        self.read(|c| {
            let value: String = c
                .query_row(
                    "SELECT ledger_id FROM execution_ledger WHERE singleton=1",
                    [],
                    |r| r.get(0),
                )
                .map_err(internal)?;
            Uuid::parse_str(&value).map_err(internal)
        })
    }

    fn reserve_ledger(
        &self,
        kind: OutboundRequestKind,
        request: Uuid,
        peer: Uuid,
        ledger: Option<Uuid>,
    ) -> Result<Option<bool>> {
        self.transaction(|tx| {
            if let Some(matches) = matches_binding(tx, kind, request, peer, ledger)? {
                return Ok(Some(matches));
            }
            tx.execute(
                "INSERT INTO outbound_execution_ledgers VALUES(?1,?2,?3,?4)",
                params![
                    kind.as_str(),
                    request.to_string(),
                    peer.to_string(),
                    ledger.map(|id| id.to_string())
                ],
            )
            .map_err(internal)?;
            Ok(None)
        })
    }

    /// Use a local or already verified executor ledger. False means query only.
    pub fn pin_outbound_ledger(
        &self,
        kind: OutboundRequestKind,
        request: Uuid,
        peer: Uuid,
        ledger: Option<Uuid>,
    ) -> Result<bool> {
        Ok(self
            .reserve_ledger(kind, request, peer, ledger)?
            .unwrap_or(true))
    }

    /// A capability advertisement is sufficient only for the very first send.
    pub fn reserve_first_dispatch(
        &self,
        kind: OutboundRequestKind,
        request: Uuid,
        peer: Uuid,
        ledger: Option<Uuid>,
    ) -> Result<bool> {
        Ok(self.reserve_ledger(kind, request, peer, ledger)?.is_none())
    }

    pub fn outbound_ledger_matches(
        &self,
        kind: OutboundRequestKind,
        request: Uuid,
        peer: Uuid,
        ledger: Option<Uuid>,
    ) -> Result<bool> {
        self.read(|c| Ok(matches_binding(c, kind, request, peer, ledger)?.unwrap_or(true)))
    }
}

pub(super) fn rotate_restored_ledger(c: &Connection, id: Uuid) -> Result<()> {
    let changed = c
        .execute(
            "UPDATE execution_ledger SET ledger_id=?1 WHERE singleton=1",
            [id.to_string()],
        )
        .map_err(internal)?;
    if changed != 1 {
        return Err(internal("restored execution ledger is missing"));
    }
    // A request may have been sent after the backup, before its binding was saved here.
    c.execute_batch(
        "INSERT OR IGNORE INTO outbound_execution_ledgers (kind, request_id, peer_id)
         SELECT 'task', request_id, peer_id FROM outbound_tasks;
         INSERT OR IGNORE INTO outbound_execution_ledgers (kind, request_id, peer_id)
         SELECT 'session', request_id, json_extract(request_json, '$.node_id')
         FROM outbound_session_requests;",
    )
    .map_err(internal)
}
