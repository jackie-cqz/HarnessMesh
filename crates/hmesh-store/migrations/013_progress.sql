-- What each agent is doing, one row per piece of work (a thread). Sessions
-- HarnessMesh runs keep theirs; other agents report. The record is JSON
-- (hmesh_core::progress::ProgressThread) with its recent history.
CREATE TABLE progress_threads (
    thread_id TEXT PRIMARY KEY,
    updated_at INTEGER NOT NULL,
    record TEXT NOT NULL
);
CREATE INDEX progress_threads_updated ON progress_threads(updated_at);
PRAGMA user_version = 13;
