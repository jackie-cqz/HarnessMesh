CREATE TABLE session_workspace_leases (
    session_id TEXT PRIMARY KEY REFERENCES sessions(session_id),
    lease_id TEXT NOT NULL UNIQUE,
    turn_id TEXT,
    root TEXT NOT NULL,
    started_at INTEGER NOT NULL,
    runtime_pid INTEGER,
    needs_review INTEGER NOT NULL DEFAULT 0 CHECK(needs_review IN (0,1))
);
CREATE INDEX session_workspace_lease_root ON session_workspace_leases(root);

CREATE TABLE session_workspace_waits (
    session_id TEXT PRIMARY KEY REFERENCES sessions(session_id),
    lease_id TEXT NOT NULL UNIQUE,
    turn_id TEXT,
    since INTEGER NOT NULL,
    occupied_since INTEGER NOT NULL,
    needs_review INTEGER NOT NULL CHECK(needs_review IN (0,1))
);

PRAGMA user_version=25;
