-- An upgrade preserves snapshots that predate recording retention deadlines.
ALTER TABLE artifact_sets ADD COLUMN expires_at INTEGER;
CREATE INDEX artifact_sets_expiry ON artifact_sets(expires_at) WHERE expires_at IS NOT NULL;

PRAGMA user_version=29;
