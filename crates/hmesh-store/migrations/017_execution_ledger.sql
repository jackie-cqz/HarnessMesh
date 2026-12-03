CREATE TABLE execution_ledger (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    ledger_id TEXT NOT NULL
);
INSERT INTO execution_ledger VALUES (1, lower(hex(randomblob(16))));

CREATE TABLE outbound_execution_ledgers (
    kind TEXT NOT NULL CHECK (kind IN ('task','session')),
    request_id TEXT NOT NULL,
    peer_id TEXT NOT NULL,
    ledger_id TEXT,
    PRIMARY KEY (kind, request_id)
);

-- Older reservations may already have been transmitted, even without a receipt.
INSERT INTO outbound_execution_ledgers (kind, request_id, peer_id)
SELECT 'task', request_id, peer_id FROM outbound_tasks;
INSERT INTO outbound_execution_ledgers (kind, request_id, peer_id)
SELECT 'session', request_id, json_extract(request_json, '$.node_id') FROM outbound_session_requests;

PRAGMA user_version=17;
