CREATE TABLE native_profiles (
    profile_id TEXT PRIMARY KEY, credential_sha256 TEXT NOT NULL, profile_json TEXT NOT NULL
);
CREATE TABLE native_receivers (
    agent_id TEXT PRIMARY KEY, enabled INTEGER NOT NULL CHECK(enabled IN (0, 1))
);
CREATE TABLE native_receiver_grants (
    node_id TEXT NOT NULL, profile_id TEXT NOT NULL, agent_id TEXT NOT NULL, project_id TEXT NOT NULL, project_root TEXT NOT NULL, kind TEXT NOT NULL,
    PRIMARY KEY(node_id, profile_id, agent_id, project_id, kind)
);
CREATE TABLE native_delegations (
    sender TEXT NOT NULL, kind TEXT NOT NULL, request_id TEXT NOT NULL, executor TEXT NOT NULL,
    profile_id TEXT NOT NULL, generation INTEGER NOT NULL, execution_id TEXT, input_agent TEXT, input_project TEXT,
    nonce TEXT, deadline_ms INTEGER, permitted INTEGER NOT NULL DEFAULT 0, reserved INTEGER NOT NULL DEFAULT 0, started INTEGER NOT NULL DEFAULT 0,
    revoked INTEGER NOT NULL DEFAULT 0, delivered INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(sender, kind, request_id)
);
CREATE UNIQUE INDEX native_execution ON native_delegations(kind,execution_id) WHERE execution_id IS NOT NULL;
CREATE INDEX native_delegations_executor ON native_delegations(executor,profile_id,generation);
CREATE TABLE native_session_owners (
    session_id TEXT PRIMARY KEY REFERENCES sessions(session_id),
    node_id TEXT NOT NULL,
    profile_id TEXT NOT NULL
);
CREATE TABLE native_discovery (
    peer_id TEXT PRIMARY KEY, enabled INTEGER NOT NULL, cards_json TEXT, expires_at INTEGER
);
PRAGMA user_version=28;
