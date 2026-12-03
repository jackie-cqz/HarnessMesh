CREATE TABLE agent_access (
    peer_id TEXT NOT NULL REFERENCES trusted_peers(peer_node_id),
    agent_id TEXT NOT NULL REFERENCES agents(agent_id),
    project_id TEXT NOT NULL,
    project_root TEXT NOT NULL,
    mode TEXT NOT NULL CHECK (mode IN ('discover','use')),
    source TEXT NOT NULL CHECK (source IN ('owner','migration')),
    PRIMARY KEY (peer_id, agent_id, project_id)
);

-- Before this migration, currently paired peers could see all registered
-- agents and open work in their default or already shared projects.
INSERT INTO agent_access
SELECT p.peer_node_id, a.agent_id, a.project_id, json_extract(a.config_json,'$.project.root'), 'use', 'migration'
FROM trusted_peers p CROSS JOIN agents a
WHERE p.status='trusted' AND json_type(a.config_json,'$.project.root')='text'
  AND NOT EXISTS(SELECT 1 FROM retired_agents r WHERE r.agent_id=a.agent_id);

INSERT INTO agent_access
SELECT p.peer_node_id, a.agent_id, f.project_id, f.path, 'use', 'migration'
FROM trusted_peers p CROSS JOIN agents a CROSS JOIN projects f
WHERE p.status='trusted' AND f.project_id<>a.project_id AND f.hidden=0
  AND NOT EXISTS(SELECT 1 FROM retired_agents r WHERE r.agent_id=a.agent_id)
  AND (f.shared=1 OR f.path=json_extract(a.config_json,'$.project.root'));

-- Remote mirrors are used for routing and status, not offline transcripts.
UPDATE remote_sessions SET record_json=json_set(record_json,
  '$.title','', '$.origin.label',NULL, '$.cwd',NULL,
  '$.agent_session_id',NULL, '$.last_final_text',NULL, '$.last_stop_reason',NULL,
  '$.pending_message',NULL, '$.config_options',json('[]'), '$.config_values',json('{}'),
  '$.last_error',CASE WHEN json_extract(record_json,'$.last_error') IN (
    'the executor no longer authorizes this session', 'pairing was revoked',
    'lost contact with the computer running this session; the work there may still be running'
  ) THEN json_extract(record_json,'$.last_error') ELSE NULL END);
PRAGMA user_version=20;
