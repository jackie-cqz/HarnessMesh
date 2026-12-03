CREATE TABLE session_turn_requests (
    sender_node_id TEXT NOT NULL,
    request_id TEXT NOT NULL,
    request_digest TEXT NOT NULL,
    turn_id TEXT NOT NULL UNIQUE,
    session_id TEXT NOT NULL REFERENCES sessions(session_id),
    receipt_json TEXT NOT NULL,
    PRIMARY KEY (sender_node_id, request_id)
);
CREATE INDEX session_turns_session ON session_turn_requests(session_id);

CREATE TABLE outbound_session_requests (
    request_id TEXT PRIMARY KEY,
    request_json TEXT NOT NULL,
    receipt_json TEXT
);

PRAGMA user_version=16;
