ALTER TABLE native_delegations ADD COLUMN parent_turn_id TEXT;
ALTER TABLE native_delegations ADD COLUMN root_request_id TEXT;
ALTER TABLE native_delegations ADD COLUMN turn_write_epoch INTEGER;
ALTER TABLE native_delegations ADD COLUMN turn_shared_scope INTEGER NOT NULL DEFAULT 0;

-- Existing native roots predate the per-turn epoch. Preserve the scoped
-- session fence where known, and otherwise retain the current baseline.
UPDATE native_delegations AS d SET
    turn_write_epoch=COALESCE(
        (SELECT f.epoch FROM session_turn_requests r JOIN session_write_fences f USING(session_id)
         WHERE r.turn_id=d.execution_id),
        (SELECT epoch FROM write_grant_clock WHERE singleton=1)),
    turn_shared_scope=COALESCE(
        (SELECT d.sender<>json_extract(s.record_json,'$.origin.node_id')
         FROM session_turn_requests r JOIN sessions s USING(session_id)
         WHERE r.turn_id=d.execution_id),0)
WHERE d.kind='session' AND d.execution_id IS NOT NULL;

CREATE INDEX native_delegation_parent ON native_delegations(parent_turn_id) WHERE parent_turn_id IS NOT NULL;

CREATE TRIGGER native_stop_descendants AFTER UPDATE OF revoked ON native_delegations
WHEN NEW.kind='session' AND NEW.execution_id IS NOT NULL AND NEW.revoked AND NOT OLD.revoked
BEGIN
    UPDATE native_delegations SET revoked=1, nonce=NULL, permitted=0
    WHERE execution_id IN (
        WITH RECURSIVE descendants(turn) AS (
            SELECT execution_id FROM native_delegations WHERE parent_turn_id=NEW.execution_id
            UNION
            SELECT d.execution_id FROM native_delegations d JOIN descendants p ON d.parent_turn_id=p.turn
        )
        SELECT turn FROM descendants
    ) AND kind='session' AND NOT revoked;
END;

PRAGMA user_version=30;
