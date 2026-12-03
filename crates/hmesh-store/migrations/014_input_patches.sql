CREATE TABLE input_patches (
    sender_node_id TEXT NOT NULL,
    target_node_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    binding_json TEXT NOT NULL,
    bytes BLOB NOT NULL,
    expires_at INTEGER,
    approved_config_sha256 TEXT,
    PRIMARY KEY (sender_node_id, target_node_id, task_id)
);
PRAGMA user_version=14;
