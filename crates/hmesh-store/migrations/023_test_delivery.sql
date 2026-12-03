CREATE TABLE test_delivery (
    attempt_id TEXT PRIMARY KEY REFERENCES task_attempts(attempt_id),
    process_exited_at INTEGER,
    exit_code INTEGER,
    seal_failed_at INTEGER
);

-- Keep the original manifest when the owner purges a snapshot's body.
ALTER TABLE artifact_snapshots ADD COLUMN size_bytes INTEGER;
ALTER TABLE artifact_snapshots ADD COLUMN sha256 TEXT;

PRAGMA user_version=23;
