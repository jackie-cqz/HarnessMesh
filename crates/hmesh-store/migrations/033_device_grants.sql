CREATE TABLE device_grants (
    peer_id TEXT PRIMARY KEY REFERENCES trusted_peers(peer_node_id),
    enabled INTEGER NOT NULL CHECK(enabled IN (0, 1))
);

-- Device grants cover the receiver's own directory and registered, visible projects.
-- A project cannot shadow the meaning of the Agent's registered project ID.
CREATE VIEW native_device_projects AS
SELECT d.peer_id, a.agent_id, a.project_id, json_extract(a.config_json, '$.project.root') AS project_root
FROM device_grants d JOIN trusted_peers t ON t.peer_node_id=d.peer_id AND t.status='trusted'
CROSS JOIN native_receivers r JOIN agents a USING(agent_id)
WHERE d.enabled AND r.enabled AND NOT EXISTS (SELECT 1 FROM retired_agents x WHERE x.agent_id=a.agent_id)
UNION ALL
SELECT d.peer_id, a.agent_id, p.project_id, p.path
FROM device_grants d JOIN trusted_peers t ON t.peer_node_id=d.peer_id AND t.status='trusted'
CROSS JOIN native_receivers r JOIN agents a USING(agent_id)
JOIN projects p ON NOT p.hidden AND p.project_id<>a.project_id
WHERE d.enabled AND r.enabled AND NOT EXISTS (SELECT 1 FROM retired_agents x WHERE x.agent_id=a.agent_id);

PRAGMA user_version=33;
