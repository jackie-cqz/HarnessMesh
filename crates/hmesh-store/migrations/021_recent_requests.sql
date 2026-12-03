-- Old session rows did not record the origin's request and observation times.
-- Keep those values unknown until an actual observation is recorded.
ALTER TABLE outbound_session_requests ADD COLUMN requested_at INTEGER;
ALTER TABLE outbound_session_requests ADD COLUMN last_observed_at INTEGER;
PRAGMA user_version=21;
