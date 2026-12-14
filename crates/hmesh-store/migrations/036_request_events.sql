-- Explicit, origin-only subscriptions. No prompts, paths, artifacts or replies.
CREATE TABLE request_watches (
    watch_id TEXT PRIMARY KEY,
    sender TEXT NOT NULL,
    profile_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('task','session','live')),
    request_id TEXT NOT NULL,
    executor TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    next_check INTEGER NOT NULL,
    last_state TEXT,
    terminal INTEGER NOT NULL DEFAULT 0,
    UNIQUE(profile_id,kind,request_id)
);
CREATE INDEX request_watches_due ON request_watches(terminal,next_check);
CREATE INDEX request_watches_expire ON request_watches(created_at);
CREATE TABLE request_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    event_id TEXT NOT NULL UNIQUE,
    watch_id TEXT NOT NULL REFERENCES request_watches(watch_id) ON DELETE CASCADE,
    observed_at INTEGER NOT NULL,
    state TEXT NOT NULL,
    terminal INTEGER NOT NULL
);
CREATE INDEX request_events_watch ON request_events(watch_id,seq);
CREATE TRIGGER stop_revoked_watch AFTER UPDATE OF revoked ON native_delegations WHEN new.revoked BEGIN
    DELETE FROM request_watches WHERE sender=new.sender AND profile_id=new.profile_id AND request_id=new.request_id
        AND (kind=new.kind OR (new.kind='session' AND kind='live'));
END;
CREATE TRIGGER stop_peer_watches AFTER UPDATE OF status ON trusted_peers WHEN new.status<>'trusted' BEGIN
    DELETE FROM request_watches WHERE executor=new.peer_node_id;
END;
CREATE TRIGGER forget_peer_watches AFTER DELETE ON trusted_peers BEGIN
    DELETE FROM request_watches WHERE executor=old.peer_node_id;
END;
PRAGMA user_version=36;
