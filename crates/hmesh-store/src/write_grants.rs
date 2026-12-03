//! Local execution fences survive a revoke/regrant without rewriting receipts.
use super::*;
use hmesh_core::{input_patch::PatchBinding, sessions::SessionRecord, test_recipe::RecipeRef};
use std::collections::BTreeSet;

fn peer_scope(peer: Uuid, agent: Uuid, project: &str) -> [String; 2] {
    [
        format!("peer:{peer}"),
        format!("use:{peer}:{agent}:{project}"),
    ]
}

fn patch_scope(peer: Uuid, agent: Uuid, project: &str) -> String {
    format!("patch:{peer}:{agent}:{project}")
}

fn session_scope(peer: Uuid, session: Uuid) -> String {
    format!("append:{peer}:{session}")
}

fn recipe_scope(peer: Uuid, recipe: &RecipeRef) -> String {
    format!("recipe:{peer}:{}:{}", recipe.recipe_id, recipe.revision)
}

pub fn policy_scopes(policy: &Policy) -> BTreeSet<String> {
    policy
        .patch_imports
        .iter()
        .map(|rule| patch_scope(rule.peer, rule.agent, &rule.project))
        .chain(
            policy
                .session_shares
                .iter()
                .filter(|rule| rule.access.append && rule.use_context)
                .map(|rule| session_scope(rule.peer, rule.session)),
        )
        .chain(
            policy
                .test_recipe_grants
                .iter()
                .map(|rule| recipe_scope(rule.peer, &rule.recipe)),
        )
        .collect()
}

pub(super) fn current_epoch(c: &Connection) -> Result<i64> {
    c.query_row("SELECT epoch FROM write_grant_clock", [], |row| row.get(0))
        .map_err(internal)
}

fn lost_since(c: &Connection, epoch: i64, scopes: &[String]) -> Result<bool> {
    c.query_row("SELECT EXISTS(SELECT 1 FROM write_grant_losses WHERE epoch>?1 AND scope IN (SELECT value FROM json_each(?2)))",
        params![epoch, encode(&scopes)?], |row| row.get(0)).map_err(internal)
}

pub(super) const WITHDRAWN: &str = "execution authorization was withdrawn after this request; submit new work after rechecking access";

fn withdrawn() -> MeshError {
    MeshError::new(ErrorCode::PermissionDenied, WITHDRAWN)
}

fn require(c: &Connection, epoch: i64, scopes: &[String]) -> Result<()> {
    if lost_since(c, epoch, scopes)? {
        Err(withdrawn())
    } else {
        Ok(())
    }
}

fn task_scopes(task: &TaskRecord) -> Vec<String> {
    let mut scopes = vec![format!("agent:{}", task.agent_id)];
    scopes.extend(peer_scope(
        task.origin_node_id,
        task.agent_id,
        &task.project_id,
    ));
    if task.request.input_patch.is_some() {
        scopes.push(patch_scope(
            task.origin_node_id,
            task.agent_id,
            &task.project_id,
        ));
    }
    if let Some(recipe) = &task.request.test_recipe {
        scopes.push(recipe_scope(task.origin_node_id, recipe));
    }
    scopes
}

pub(super) fn bind_task(c: &Connection, task: &TaskRecord, epoch: Option<i64>) -> Result<()> {
    if task.origin_node_id == task.target_node_id {
        return Ok(());
    }
    let epoch = epoch.map_or_else(|| current_epoch(c), Ok)?;
    require(c, epoch, &task_scopes(task))?;
    c.execute(
        "INSERT INTO task_write_fences VALUES(?1,?2)",
        params![task.task_id.to_string(), epoch],
    )
    .map_err(internal)?;
    Ok(())
}

pub(super) fn task_revoked(c: &Connection, task: &TaskRecord) -> Result<bool> {
    let epoch = c
        .query_row(
            "SELECT epoch FROM task_write_fences WHERE task_id=?1",
            [task.task_id.to_string()],
            |row| row.get(0),
        )
        .optional()
        .map_err(internal)?;
    epoch.map_or(Ok(false), |epoch| lost_since(c, epoch, &task_scopes(task)))
}

pub(super) fn expire_task(c: &Transaction<'_>, task: TaskRecord) -> Result<TaskRecord> {
    transition_in(c, task, TaskStatus::Expired, Some(withdrawn()))
}

fn session_scopes(record: &SessionRecord) -> Vec<String> {
    let mut scopes = Vec::new();
    let root = record.origin.root_node_id;
    if root != record.node_id {
        scopes.extend(peer_scope(root, record.agent_id, &record.project_id));
    }
    if let Some(peer) = record.shared_turn_from {
        scopes.extend(peer_scope(peer, record.agent_id, &record.project_id));
        scopes.push(session_scope(peer, record.session_id));
        scopes.push(format!("shared-project:{}", record.project_id));
    }
    if !scopes.is_empty() {
        scopes.push(format!("agent:{}", record.agent_id));
    }
    scopes
}

pub(super) fn check_native_turn(
    c: &Connection,
    record: &hmesh_core::sessions::SessionTurnReceipt,
    sender: Uuid,
    epoch: i64,
    shared: bool,
) -> Result<()> {
    let mut scopes = vec![format!("agent:{}", record.agent_id)];
    if sender != record.node_id {
        scopes.extend(peer_scope(sender, record.agent_id, &record.project_id));
    }
    if shared {
        scopes.push(session_scope(sender, record.session_id));
        scopes.push(format!("shared-project:{}", record.project_id));
    }
    require(c, epoch, &scopes)
}

pub(super) fn bind_session(c: &Connection, record: &SessionRecord, epoch: i64) -> Result<()> {
    let scopes = session_scopes(record);
    if scopes.is_empty() {
        c.execute(
            "DELETE FROM session_write_fences WHERE session_id=?1",
            [record.session_id.to_string()],
        )
        .map_err(internal)?;
        return Ok(());
    }
    require(c, epoch, &scopes)?;
    c.execute(
        "INSERT OR REPLACE INTO session_write_fences VALUES(?1,?2)",
        params![record.session_id.to_string(), epoch],
    )
    .map_err(internal)?;
    Ok(())
}

pub(super) fn check_session(c: &Connection, record: &SessionRecord) -> Result<()> {
    let epoch = c
        .query_row(
            "SELECT epoch FROM session_write_fences WHERE session_id=?1",
            [record.session_id.to_string()],
            |row| row.get(0),
        )
        .optional()
        .map_err(internal)?;
    if let Some(epoch) = epoch {
        require(c, epoch, &session_scopes(record))?;
    }
    Ok(())
}

pub(super) fn bind_input(
    c: &Connection,
    sender: Uuid,
    target: Uuid,
    binding: &PatchBinding,
    epoch: Option<i64>,
) -> Result<()> {
    if sender == target {
        return Ok(());
    }
    let peer = sender.to_string();
    let node = target.to_string();
    let task = binding.task_id.to_string();
    let encoded = encode(binding)?;
    let observed: Option<(i64,String)> = c.query_row("SELECT epoch,binding_json FROM input_write_fences WHERE sender=?1 AND target=?2 AND task_id=?3",
        params![peer,node,task], |row| Ok((row.get(0)?,row.get(1)?))).optional().map_err(internal)?;
    let mut scopes = vec![format!("agent:{}", binding.agent_id)];
    scopes.extend(peer_scope(sender, binding.agent_id, &binding.project_id));
    scopes.push(patch_scope(sender, binding.agent_id, &binding.project_id));
    if let Some((saved_epoch, saved_binding)) = &observed {
        if saved_binding != &encoded {
            return Err(MeshError::new(
                ErrorCode::TaskConflict,
                "Git input is bound to a different manifest",
            ));
        }
        require(c, *saved_epoch, &scopes)?;
    }
    if let Some(epoch) = epoch {
        require(c, epoch, &scopes)?;
        if observed.is_none() {
            c.execute(
                "INSERT INTO input_write_fences VALUES(?1,?2,?3,?4,?5)",
                params![peer, node, task, encoded, epoch],
            )
            .map_err(internal)?;
        }
    }
    Ok(())
}

impl Store {
    pub fn write_grant_epoch(&self) -> Result<i64> {
        self.read(current_epoch)
    }

    pub fn synchronize_write_policy(&self, scopes: &BTreeSet<String>) -> Result<()> {
        self.transaction(|tx| {
            let mut q = tx
                .prepare("SELECT scope FROM write_policy_scopes")
                .map_err(internal)?;
            let previous = q
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(internal)?
                .collect::<rusqlite::Result<BTreeSet<_>>>()
                .map_err(internal)?;
            if previous.difference(scopes).next().is_some() {
                tx.execute("UPDATE write_grant_clock SET epoch=epoch+1", [])
                    .map_err(internal)?;
                let epoch = current_epoch(tx)?;
                for scope in previous.difference(scopes) {
                    tx.execute(
                        "INSERT OR REPLACE INTO write_grant_losses VALUES(?1,?2)",
                        params![scope, epoch],
                    )
                    .map_err(internal)?;
                    tx.execute("DELETE FROM write_policy_scopes WHERE scope=?1", [scope])
                        .map_err(internal)?;
                }
            }
            for scope in scopes.difference(&previous) {
                tx.execute("INSERT INTO write_policy_scopes VALUES(?1)", [scope])
                    .map_err(internal)?;
            }
            Ok(())
        })
    }

    pub fn require_task_write_grant(&self, task: &TaskRecord) -> Result<()> {
        self.read(|c| {
            if task_revoked(c, task)? {
                Err(withdrawn())
            } else {
                Ok(())
            }
        })
    }

    pub fn expire_revoked_tasks(&self) -> Result<()> {
        self.transaction(|tx| {
            let mut q = tx.prepare("SELECT record_json FROM tasks JOIN task_write_fences USING(task_id) WHERE status IN ('PENDING_APPROVAL','QUEUED')").map_err(internal)?;
            let rows = q.query_map([], |row| row.get::<_, String>(0)).map_err(internal)?
                .collect::<rusqlite::Result<Vec<_>>>().map_err(internal)?;
            for row in rows {
                let task = decode(&row)?;
                if task_revoked(tx, &task)? { expire_task(tx, task)?; }
            }
            Ok(())
        })
    }

    pub fn require_session_write_grant(&self, record: &SessionRecord) -> Result<()> {
        self.read(|c| check_session(c, record))
    }
}
