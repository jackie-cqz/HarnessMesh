CREATE TABLE write_grant_clock (singleton INTEGER PRIMARY KEY CHECK(singleton=1), epoch INTEGER NOT NULL);
INSERT INTO write_grant_clock VALUES(1, 0);
CREATE TABLE write_grant_losses (scope TEXT PRIMARY KEY, epoch INTEGER NOT NULL);
CREATE TABLE write_policy_scopes (scope TEXT PRIMARY KEY);
CREATE TABLE task_write_fences (task_id TEXT PRIMARY KEY REFERENCES tasks(task_id), epoch INTEGER NOT NULL);
CREATE TABLE session_write_fences (session_id TEXT PRIMARY KEY REFERENCES sessions(session_id), epoch INTEGER NOT NULL);
CREATE TABLE input_write_fences (
    sender TEXT NOT NULL, target TEXT NOT NULL, task_id TEXT NOT NULL,
    binding_json TEXT NOT NULL, epoch INTEGER NOT NULL,
    PRIMARY KEY(sender,target,task_id)
);

INSERT INTO task_write_fences
SELECT task_id,0 FROM tasks WHERE json_extract(record_json,'$.origin_node_id')<>json_extract(record_json,'$.target_node_id')
AND status IN ('PENDING_APPROVAL','QUEUED','RUNNING','CANCELLING','WAITING_INPUT');
INSERT INTO session_write_fences
SELECT session_id,0 FROM sessions WHERE status IN ('pending_approval','running','waiting_permission')
AND (json_extract(record_json,'$.origin.root_node_id')<>json_extract(record_json,'$.node_id')
     OR json_extract(record_json,'$.shared_turn_from') IS NOT NULL);
INSERT INTO input_write_fences
SELECT sender_node_id,target_node_id,task_id,binding_json,0 FROM input_patches WHERE sender_node_id<>target_node_id;

CREATE TRIGGER write_grant_agent_delete AFTER DELETE ON agent_access WHEN OLD.mode='use' BEGIN
    UPDATE write_grant_clock SET epoch=epoch+1;
    INSERT OR REPLACE INTO write_grant_losses
    SELECT 'use:'||OLD.peer_id||':'||OLD.agent_id||':'||OLD.project_id,epoch FROM write_grant_clock;
END;
CREATE TRIGGER write_grant_agent_update AFTER UPDATE ON agent_access
WHEN OLD.mode='use' AND (NEW.mode<>'use' OR NEW.project_root<>OLD.project_root) BEGIN
    UPDATE write_grant_clock SET epoch=epoch+1;
    INSERT OR REPLACE INTO write_grant_losses
    SELECT 'use:'||OLD.peer_id||':'||OLD.agent_id||':'||OLD.project_id,epoch FROM write_grant_clock;
END;
CREATE TRIGGER write_grant_peer_update AFTER UPDATE ON trusted_peers
WHEN OLD.status='trusted' AND (NEW.status<>'trusted' OR NEW.public_key_fingerprint<>OLD.public_key_fingerprint) BEGIN
    UPDATE write_grant_clock SET epoch=epoch+1;
    INSERT OR REPLACE INTO write_grant_losses
    SELECT 'peer:'||OLD.peer_node_id,epoch FROM write_grant_clock;
END;
CREATE TRIGGER write_grant_project_update AFTER UPDATE ON projects
WHEN (OLD.hidden=0 AND NEW.hidden=1) OR (OLD.shared=1 AND NEW.shared=0) BEGIN
    UPDATE write_grant_clock SET epoch=epoch+1;
    INSERT OR REPLACE INTO write_grant_losses
    SELECT 'shared-project:'||OLD.project_id,epoch FROM write_grant_clock;
    INSERT OR REPLACE INTO write_grant_losses
    SELECT 'use:'||g.peer_id||':'||g.agent_id||':'||g.project_id,c.epoch
    FROM agent_access g JOIN agents a USING(agent_id) CROSS JOIN write_grant_clock c
    WHERE g.project_id=OLD.project_id AND g.mode='use' AND g.project_id<>a.project_id
          AND (NEW.hidden=1 OR OLD.path<>json_extract(a.config_json,'$.project.root'));
END;
CREATE TRIGGER write_grant_project_delete AFTER DELETE ON projects WHEN OLD.shared=1 AND OLD.hidden=0 BEGIN
    UPDATE write_grant_clock SET epoch=epoch+1;
    INSERT OR REPLACE INTO write_grant_losses
    SELECT 'shared-project:'||OLD.project_id,epoch FROM write_grant_clock;
END;
CREATE TRIGGER write_grant_agent_lifecycle AFTER UPDATE ON agents
WHEN OLD.project_id<>NEW.project_id
  OR json_extract(OLD.config_json,'$.project.root')<>json_extract(NEW.config_json,'$.project.root')
  OR (json_extract(OLD.card_json,'$.availability') NOT IN ('disabled','retired')
      AND json_extract(NEW.card_json,'$.availability') IN ('disabled','retired')) BEGIN
    UPDATE write_grant_clock SET epoch=epoch+1;
    INSERT OR REPLACE INTO write_grant_losses
    SELECT 'agent:'||OLD.agent_id,epoch FROM write_grant_clock;
END;

PRAGMA user_version=27;
