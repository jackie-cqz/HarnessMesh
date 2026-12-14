//! Local owner authorization for releasing a frozen Git input to an executor.
use super::*;
use hmesh_core::input_patch::{OutboundInputScope, PatchBinding};
use serde::Deserialize;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct InputReview {
    pub review_id: Uuid,
    pub expires_at: i64,
    pub confirmed_at: Option<i64>,
}

fn not_confirmed() -> MeshError {
    MeshError::new(
        ErrorCode::PermissionDenied,
        "Git input requires this source node's owner confirmation for the exact request and target",
    )
}

fn changed() -> MeshError {
    MeshError::new(
        ErrorCode::TaskConflict,
        "Git input differs from the reviewed source, version, or execution target",
    )
}

fn validate(scope: &OutboundInputScope) -> Result<()> {
    scope.binding.patch.validate()?;
    validate_name(&scope.binding.project_id)?;
    validate_name(&scope.source_project_id)?;
    if [
        scope.request_id,
        scope.sender_node_id,
        scope.target_node_id,
        scope.source_agent_id,
        scope.binding.agent_id,
        scope.binding.task_id,
    ]
    .iter()
    .any(Uuid::is_nil)
        || !scope.source_root.is_absolute()
    {
        return Err(MeshError::input(
            "invalid source or execution identity for Git input review",
        ));
    }
    Ok(())
}

fn load(c: &Connection, request: Uuid) -> Result<Option<(InputReview, OutboundInputScope)>> {
    let row: Option<(String, i64, Option<i64>, String)> = c.query_row(
        "SELECT review_id,expires_at,confirmed_at,scope_json FROM outbound_input_reviews WHERE request_id=?1",
        [request.to_string()], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    ).optional().map_err(internal)?;
    row.map(|(review, expires_at, confirmed_at, scope)| {
        Ok((
            InputReview {
                review_id: Uuid::parse_str(&review).map_err(internal)?,
                expires_at,
                confirmed_at,
            },
            decode(&scope)?,
        ))
    })
    .transpose()
}

fn check_target(c: &Connection, scope: &OutboundInputScope) -> Result<()> {
    if scope.sender_node_id != scope.target_node_id {
        let paired: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM trusted_peers WHERE peer_node_id=?1 AND public_key_fingerprint=?2 AND status='trusted')",
            params![scope.target_node_id.to_string(),scope.target_fingerprint], |r|r.get(0),
        ).map_err(internal)?;
        if !paired {
            return Err(MeshError::new(
                ErrorCode::PermissionDenied,
                "the reviewed Git input target is no longer paired with this identity",
            ));
        }
    }
    Ok(())
}

fn matches_request(
    scope: &OutboundInputScope,
    peer: Uuid,
    envelope: &Envelope<TaskSubmit>,
    binding: &PatchBinding,
) -> bool {
    scope.request_id == envelope.request_id
        && scope.sender_node_id == envelope.sender_node_id
        && scope.target_node_id == peer
        && envelope
            .origin_authorization
            .is_none_or(|authorization| authorization.profile_id == scope.source_agent_id)
        && scope.binding == *binding
}

fn verify_review(
    c: &Connection,
    peer: Uuid,
    envelope: &Envelope<TaskSubmit>,
    binding: &PatchBinding,
) -> Result<OutboundInputScope> {
    let (review, scope) = load(c, envelope.request_id)?.ok_or_else(not_confirmed)?;
    if review.confirmed_at.is_none() {
        return Err(not_confirmed());
    }
    if !matches_request(&scope, peer, envelope, binding) {
        return Err(changed());
    }
    check_target(c, &scope)?;
    Ok(scope)
}

pub(super) fn require_in(
    c: &Connection,
    peer: Uuid,
    envelope: &Envelope<TaskSubmit>,
) -> Result<()> {
    if let Some(binding) = PatchBinding::for_task(&envelope.payload) {
        verify_review(c, peer, envelope, &binding)?;
        input_patches::require_complete_in(c, envelope.sender_node_id, peer, &binding)?;
    }
    Ok(())
}

impl Store {
    /// Record metadata for a displayed preview. No worktree bytes are kept
    /// until the owner confirms this exact review.
    pub fn preview_outbound_input(&self, scope: &OutboundInputScope) -> Result<InputReview> {
        validate(scope)?;
        self.transaction(|tx| {
            check_target(tx, scope)?;
            let at = now();
            tx.execute("DELETE FROM outbound_input_reviews WHERE expires_at<=?1 AND (confirmed_at IS NULL OR NOT EXISTS(SELECT 1 FROM input_patches p WHERE p.task_id=outbound_input_reviews.task_id AND p.target_node_id=outbound_input_reviews.target_node_id AND (p.expires_at IS NULL OR p.expires_at>?1)))", [at]).map_err(internal)?;
            let old = load(tx, scope.request_id)?;
            if let Some((review, saved)) = &old {
                if saved == scope {
                    return Ok(*review);
                }
                if review.confirmed_at.is_some() {
                    return Err(changed());
                }
            }
            let task = scope.binding.task_id.to_string();
            let request = scope.request_id.to_string();
            let other: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM outbound_input_reviews WHERE task_id=?1 AND request_id<>?2)", params![task,request], |r|r.get(0)).map_err(internal)?;
            if other { return Err(changed()); }
            // A reservation from an older build can be confirmed only for its
            // original destination and payload. Accepted tasks can be read as before.
            let reserved: Option<(String,String)> = tx.query_row("SELECT peer_id,envelope_json FROM outbound_tasks WHERE request_id=?1 OR task_id=?2", params![request,task], |row|Ok((row.get(0)?,row.get(1)?))).optional().map_err(internal)?;
            if let Some((peer, envelope)) = reserved {
                let envelope: Envelope<TaskSubmit> = decode(&envelope)?;
                let peer = Uuid::parse_str(&peer).map_err(internal)?;
                if !PatchBinding::for_task(&envelope.payload).is_some_and(|binding| matches_request(scope, peer, &envelope, &binding)) {
                    return Err(changed());
                }
            }
            if old.is_none() {
                let count: u32 = tx.query_row("SELECT count(*) FROM outbound_input_reviews WHERE confirmed_at IS NULL", [], |r|r.get(0)).map_err(internal)?;
                if count >= 64 {
                    return Err(MeshError::new(ErrorCode::RateLimited, "Git input preview staging is full"));
                }
            }
            let review = InputReview { review_id: Uuid::new_v4(), expires_at: at.saturating_add(input_patches::STAGING_SECONDS), confirmed_at:None };
            tx.execute("INSERT INTO outbound_input_reviews VALUES(?1,?2,?3,?4,?5,?6,NULL) ON CONFLICT(request_id) DO UPDATE SET task_id=excluded.task_id,target_node_id=excluded.target_node_id,review_id=excluded.review_id,scope_json=excluded.scope_json,expires_at=excluded.expires_at", params![request,task,scope.target_node_id.to_string(),review.review_id.to_string(),encode(scope)?,review.expires_at]).map_err(internal)?;
            Ok(review)
        })
    }

    /// Publish the frozen bytes and source approval together, or keep both
    /// unavailable for dispatch. Exact retries preserve the first approval time.
    pub fn confirm_outbound_input(
        &self,
        scope: &OutboundInputScope,
        review_id: Uuid,
        bytes: &[u8],
    ) -> Result<InputReview> {
        validate(scope)?;
        if bytes.len() != scope.binding.patch.size_bytes
            || hmesh_security::sha256_hex(bytes) != scope.binding.patch.sha256
        {
            return Err(changed());
        }
        self.transaction(|tx| {
            let (mut review, saved) = load(tx, scope.request_id)?.ok_or_else(not_confirmed)?;
            if review.review_id != review_id || saved != *scope {
                return Err(changed());
            }
            check_target(tx, scope)?;
            if review.confirmed_at.is_some() {
                input_patches::frozen_in(
                    tx,
                    scope.sender_node_id,
                    scope.target_node_id,
                    &scope.binding,
                )?;
                return Ok(review);
            }
            let at = now();
            if review.expires_at <= at {
                return Err(not_confirmed());
            }
            input_patches::stage_in(
                tx,
                scope.sender_node_id,
                scope.target_node_id,
                &scope.binding,
                0,
                bytes,
            )?;
            tx.execute(
                "UPDATE outbound_input_reviews SET confirmed_at=?2 WHERE review_id=?1",
                params![review_id.to_string(), at],
            )
            .map_err(internal)?;
            audit_in(
                tx,
                None,
                "workspace.input.confirm",
                &scope.request_id.to_string(),
                "owner-confirmed",
                review_id,
            )?;
            review.confirmed_at = Some(at);
            Ok(review)
        })
    }

    /// Return the original source binding even after temporary upload chunks expire.
    pub fn reviewed_source(
        &self,
        peer: Uuid,
        envelope: &Envelope<TaskSubmit>,
    ) -> Result<Option<OutboundInputScope>> {
        let Some(binding) = PatchBinding::for_task(&envelope.payload) else {
            return Ok(None);
        };
        self.read(|c| verify_review(c, peer, envelope, &binding).map(Some))
    }

    pub fn approved_outbound_input(
        &self,
        peer: Uuid,
        envelope: &Envelope<TaskSubmit>,
        binding: &PatchBinding,
    ) -> Result<Vec<u8>> {
        self.read(|c| {
            verify_review(c, peer, envelope, binding)?;
            input_patches::frozen_in(c, envelope.sender_node_id, peer, binding)
        })
    }

    pub fn require_outbound_input_review(
        &self,
        peer: Uuid,
        envelope: &Envelope<TaskSubmit>,
    ) -> Result<()> {
        self.read(|c| require_in(c, peer, envelope))
    }
}
