CREATE TABLE workspace_leases (
    task_id TEXT PRIMARY KEY REFERENCES tasks(task_id),
    attempt_id TEXT NOT NULL UNIQUE REFERENCES task_attempts(attempt_id),
    root TEXT NOT NULL,
    mode TEXT NOT NULL CHECK(mode IN ('shared','isolated')),
    started_at INTEGER NOT NULL,
    phase TEXT NOT NULL DEFAULT 'preparing' CHECK(phase IN ('preparing','may_be_running','stopped')),
    needs_review INTEGER NOT NULL DEFAULT 0 CHECK(needs_review IN (0,1))
);
CREATE INDEX workspace_leases_root ON workspace_leases(root);
PRAGMA user_version=15;
