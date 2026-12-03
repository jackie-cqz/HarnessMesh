CREATE TABLE outbound_input_reviews (
    request_id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL UNIQUE,
    target_node_id TEXT NOT NULL,
    review_id TEXT NOT NULL UNIQUE,
    scope_json TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    confirmed_at INTEGER
);

PRAGMA user_version=26;
