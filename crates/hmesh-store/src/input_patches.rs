//! Durable bounded staging of an input patch. Task admission pins a complete transfer.
use super::*;
use hmesh_core::input_patch::PatchBinding;

pub(super) const STAGING_SECONDS: i64 = 86400;

fn conflict(message: &str) -> MeshError {
    MeshError::new(ErrorCode::TaskConflict, message)
}

impl Store {
    /// Append one contiguous chunk, or acknowledge an exact replay of an earlier chunk.
    pub fn stage_input_patch(
        &self,
        sender: Uuid,
        target: Uuid,
        binding: &PatchBinding,
        offset: usize,
        chunk: &[u8],
    ) -> Result<usize> {
        self.transaction(|tx| stage_in(tx, sender, target, binding, offset, chunk))
    }

    pub fn stage_peer_input_patch(
        &self,
        sender: Uuid,
        target: Uuid,
        binding: &PatchBinding,
        offset: usize,
        chunk: &[u8],
        epoch: i64,
    ) -> Result<usize> {
        self.transaction(|tx| {
            if super::native_delegation::revoked_in(
                tx,
                hmesh_core::native_delegation::DelegationKind::Task,
                binding.task_id,
            )? {
                return Err(MeshError::new(
                    ErrorCode::PermissionDenied,
                    "the original input authorization was withdrawn",
                ));
            }
            super::write_grants::bind_input(tx, sender, target, binding, Some(epoch))?;
            stage_in(tx, sender, target, binding, offset, chunk)
        })
    }

    /// Observe an exact existing transfer without sending or modifying bytes.
    pub fn staged_input_prefix(
        &self,
        sender: Uuid,
        target: Uuid,
        binding: &PatchBinding,
    ) -> Result<(usize, String)> {
        self.read(|c| {
            super::write_grants::bind_input(c, sender, target, binding, None)?;
            let stored: Option<(String, Vec<u8>)> = c.query_row(
                "SELECT binding_json,bytes FROM input_patches WHERE sender_node_id=?1 AND target_node_id=?2 AND task_id=?3 AND (expires_at IS NULL OR expires_at>?4)",
                params![sender.to_string(),target.to_string(),binding.task_id.to_string(),now()], |row| Ok((row.get(0)?,row.get(1)?)),
            ).optional().map_err(internal)?;
            let Some((manifest, bytes)) = stored else { return Ok((0,hmesh_security::sha256_hex(b""))); };
            if manifest != encode(binding)? || bytes.len() > binding.patch.size_bytes {
                return Err(conflict("Git input already has a different binding or byte offset"));
            }
            Ok((bytes.len(),hmesh_security::sha256_hex(&bytes)))
        })
    }

    pub fn require_input_write_grant(
        &self,
        sender: Uuid,
        target: Uuid,
        binding: &PatchBinding,
    ) -> Result<()> {
        self.read(|c| super::write_grants::bind_input(c, sender, target, binding, None))
    }
}

pub(super) fn stage_in(
    tx: &Connection,
    sender: Uuid,
    target: Uuid,
    binding: &PatchBinding,
    offset: usize,
    chunk: &[u8],
) -> Result<usize> {
    binding.patch.validate()?;
    validate_name(&binding.project_id)?;
    let end = offset
        .checked_add(chunk.len())
        .filter(|end| *end <= binding.patch.size_bytes)
        .ok_or_else(|| MeshError::input("Git input chunk exceeds the declared size"))?;
    if chunk.is_empty() || binding.task_id.is_nil() || binding.agent_id.is_nil() {
        return Err(MeshError::input("invalid Git input target or empty chunk"));
    }
    let sender = sender.to_string();
    let target = target.to_string();
    let id = binding.task_id.to_string();
    let manifest = encode(binding)?;
    let expires = now().saturating_add(STAGING_SECONDS);
    tx.execute("DELETE FROM input_patches WHERE expires_at<=?1", [now()])
        .map_err(internal)?;
    let stored: Option<(String, usize)> = tx.query_row(
                "SELECT binding_json,length(bytes) FROM input_patches WHERE sender_node_id=?1 AND target_node_id=?2 AND task_id=?3",
                params![sender,target,id], |row| Ok((row.get(0)?,row.get(1)?)),
            ).optional().map_err(internal)?;
    if let Some((existing, len)) = stored {
        if manifest != existing || offset > len || (offset < len && end > len) {
            return Err(conflict(
                "Git input already has a different binding or byte offset",
            ));
        }
        if offset < len {
            let previous: Vec<u8> = tx.query_row(
                        "SELECT substr(bytes,?4,?5) FROM input_patches WHERE sender_node_id=?1 AND target_node_id=?2 AND task_id=?3",
                        params![sender,target,id,offset+1,chunk.len()], |row| row.get(0),
                    ).map_err(internal)?;
            if previous != chunk {
                return Err(conflict("retry changed bytes of the frozen Git input"));
            }
            return Ok(len);
        }
        tx.execute(
                    "UPDATE input_patches SET bytes=CAST(bytes || ?4 AS BLOB),expires_at=?5 WHERE sender_node_id=?1 AND target_node_id=?2 AND task_id=?3 AND expires_at IS NOT NULL",
                    params![sender,target,id,chunk,expires],
                ).map_err(internal)?;
    } else {
        if offset != 0 {
            return Err(conflict("Git input upload must start at byte zero"));
        }
        let (total, per_sender): (u32,u32) = tx.query_row(
                    "SELECT count(*),count(*) FILTER (WHERE sender_node_id=?1) FROM input_patches WHERE expires_at IS NOT NULL",
                    [&sender], |row| Ok((row.get(0)?,row.get(1)?)),
                ).map_err(internal)?;
        if total >= 64 || per_sender >= 8 {
            return Err(MeshError::new(
                ErrorCode::RateLimited,
                "Git input staging is full",
            ));
        }
        tx.execute(
            "INSERT INTO input_patches VALUES(?1,?2,?3,?4,?5,?6,NULL)",
            params![sender, target, id, manifest, chunk, expires],
        )
        .map_err(internal)?;
    }
    Ok(end)
}

impl Store {
    pub fn frozen_input_patch(
        &self,
        sender: Uuid,
        target: Uuid,
        binding: &PatchBinding,
    ) -> Result<Vec<u8>> {
        self.read(|c| frozen_in(c, sender, target, binding))
    }

    pub fn approved_input_configuration(&self, task: &TaskRecord) -> Result<String> {
        self.read(|c| {
            let digest: Option<String> = c.query_row(
                "SELECT approved_config_sha256 FROM input_patches WHERE sender_node_id=?1 AND target_node_id=?2 AND task_id=?3 AND expires_at IS NULL",
                params![task.origin_node_id.to_string(),task.target_node_id.to_string(),task.task_id.to_string()], |row| row.get(0),
            ).optional().map_err(internal)?.flatten();
            digest.ok_or_else(|| conflict("Git input configuration was not approved"))
        })
    }
}

pub(super) fn frozen_in(
    c: &Connection,
    sender: Uuid,
    target: Uuid,
    binding: &PatchBinding,
) -> Result<Vec<u8>> {
    let (stored, bytes): (String, Vec<u8>) = c.query_row(
        "SELECT binding_json,bytes FROM input_patches WHERE sender_node_id=?1 AND target_node_id=?2 AND task_id=?3 AND (expires_at IS NULL OR expires_at>?4)",
        params![sender.to_string(),target.to_string(),binding.task_id.to_string(),now()], |row| Ok((row.get(0)?,row.get(1)?)),
    ).optional().map_err(internal)?.ok_or_else(|| conflict("Git input has not been frozen or has expired"))?;
    if stored != encode(binding)? || bytes.len() != binding.patch.size_bytes {
        return Err(conflict(
            "Git input is incomplete or does not match this task",
        ));
    }
    Ok(bytes)
}

pub(super) fn require_complete_in(
    c: &Connection,
    sender: Uuid,
    target: Uuid,
    binding: &PatchBinding,
) -> Result<()> {
    let present: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM input_patches WHERE sender_node_id=?1 AND target_node_id=?2 AND task_id=?3 AND binding_json=?4 AND length(bytes)=?5 AND (expires_at IS NULL OR expires_at>?6))",
        params![sender.to_string(),target.to_string(),binding.task_id.to_string(),encode(binding)?,binding.patch.size_bytes,now()],
        |row| row.get(0),
    ).map_err(internal)?;
    if !present {
        return Err(conflict(
            "matching complete Git input is missing or has expired",
        ));
    }
    Ok(())
}

pub(super) fn pin_in(c: &Connection, sender: Uuid, target: Uuid, task: &TaskSubmit) -> Result<()> {
    let Some(binding) = PatchBinding::for_task(task) else {
        return Ok(());
    };
    let found = c.execute(
        "UPDATE input_patches SET expires_at=NULL WHERE sender_node_id=?1 AND target_node_id=?2 AND task_id=?3 AND binding_json=?4 AND length(bytes)=?5 AND (expires_at IS NULL OR expires_at>?6)",
        params![sender.to_string(),target.to_string(),task.task_id.to_string(),encode(&binding)?,binding.patch.size_bytes,now()],
    ).map_err(internal)?;
    if found != 1 {
        return Err(conflict(
            "matched complete Git input must be present before admission",
        ));
    }
    Ok(())
}

pub(super) fn approve_in(c: &Connection, task: &TaskRecord, digest: Option<&str>) -> Result<()> {
    if task.request.input_patch.is_none() {
        return Ok(());
    }
    let digest = digest
        .ok_or_else(|| conflict("Git input requires approval of the execution configuration"))?;
    let found = c.execute(
        "UPDATE input_patches SET approved_config_sha256=?4 WHERE sender_node_id=?1 AND target_node_id=?2 AND task_id=?3 AND expires_at IS NULL",
        params![task.origin_node_id.to_string(),task.target_node_id.to_string(),task.task_id.to_string(),digest],
    ).map_err(internal)?;
    if found != 1 {
        return Err(conflict("approved Git input is missing"));
    }
    Ok(())
}
