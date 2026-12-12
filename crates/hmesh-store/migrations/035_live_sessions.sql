-- Original-window deliveries share the native delegation revocation ledger.
CREATE TABLE live_hosts (
    ref TEXT PRIMARY KEY,
    identity_hash TEXT NOT NULL UNIQUE,
    profile TEXT NOT NULL,
    project TEXT NOT NULL,
    record TEXT NOT NULL
);
CREATE TABLE live_shares (
    host TEXT NOT NULL REFERENCES live_hosts(ref) ON DELETE CASCADE,
    source TEXT NOT NULL,
    profile TEXT NOT NULL,
    grant_id TEXT NOT NULL UNIQUE,
    allow_result INTEGER NOT NULL,
    PRIMARY KEY(host,source,profile)
);
CREATE TABLE live_orders (
    id TEXT PRIMARY KEY,
    host TEXT NOT NULL,
    record TEXT NOT NULL
);
CREATE INDEX live_order_host ON live_orders(host);
CREATE UNIQUE INDEX live_active_writer ON live_orders(host)
    WHERE json_extract(record,'$.status') IN ('claimed','running','checking','stopping');
CREATE TABLE live_origins (
    id TEXT PRIMARY KEY,
    profile TEXT NOT NULL,
    executor TEXT NOT NULL,
    record TEXT NOT NULL
);
CREATE INDEX live_origin_profile ON live_origins(profile);
CREATE TABLE live_plugins(
    profile TEXT PRIMARY KEY,
    binding TEXT NOT NULL
);
CREATE TABLE live_defaults(
    profile TEXT PRIMARY KEY,
    project TEXT NOT NULL REFERENCES projects(project_id) ON DELETE CASCADE,
    path TEXT NOT NULL
);
-- A new grant must not reactivate a previous selection.
CREATE TRIGGER live_discovery_disabled AFTER UPDATE OF enabled ON native_discovery WHEN NOT new.enabled BEGIN
    DELETE FROM live_shares WHERE source=new.peer_id;
END;
CREATE TRIGGER live_device_disabled AFTER UPDATE OF enabled ON device_grants WHEN NOT new.enabled BEGIN
    DELETE FROM live_shares WHERE source=new.peer_id;
END;
CREATE TRIGGER live_peer_lost AFTER UPDATE OF status ON trusted_peers WHEN new.status<>'trusted' BEGIN
    DELETE FROM live_shares WHERE source=new.peer_node_id;
END;
CREATE TRIGGER live_hidden AFTER UPDATE ON projects WHEN new.hidden OR new.path<>old.path BEGIN
    DELETE FROM live_shares WHERE host IN (SELECT ref FROM live_hosts WHERE project=old.project_id);
    DELETE FROM live_defaults WHERE project=old.project_id;
END;
CREATE TRIGGER live_project_removed AFTER DELETE ON projects BEGIN
    DELETE FROM live_shares WHERE host IN (SELECT ref FROM live_hosts WHERE project=old.project_id);
    DELETE FROM live_defaults WHERE project=old.project_id;
END;
CREATE TRIGGER live_detach AFTER UPDATE ON native_profiles
WHEN json_extract(new.profile_json,'$.detached') OR
     json_extract(new.profile_json,'$.installation') IS NOT json_extract(old.profile_json,'$.installation')
BEGIN
    DELETE FROM live_shares WHERE host IN (SELECT ref FROM live_hosts WHERE profile=new.profile_id);
    DELETE FROM live_defaults WHERE profile=new.profile_id;
    UPDATE live_plugins SET binding='disabled' WHERE profile=new.profile_id;
    UPDATE live_hosts SET record=json_set(record,'$.invalidated',json('true')) WHERE profile=new.profile_id;
END;
PRAGMA user_version=35;
