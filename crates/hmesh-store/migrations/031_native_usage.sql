CREATE TABLE native_usage_scope (
    profile_id TEXT PRIMARY KEY REFERENCES native_profiles(profile_id) ON DELETE CASCADE,
    scope TEXT NOT NULL CHECK(scope IN ('off','metrics','content'))
);
CREATE TABLE native_usage_samples (
    thread_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    observed_at INTEGER NOT NULL,
    record TEXT NOT NULL,
    PRIMARY KEY(thread_id,event_id)
);
CREATE INDEX native_usage_samples_age ON native_usage_samples(observed_at);
CREATE INDEX native_usage_samples_recent ON native_usage_samples(thread_id, observed_at DESC, event_id DESC);
PRAGMA user_version=31;
