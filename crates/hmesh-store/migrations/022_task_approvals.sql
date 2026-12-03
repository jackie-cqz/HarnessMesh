CREATE TABLE task_approvals (
    task_id TEXT PRIMARY KEY REFERENCES tasks(task_id),
    binding_json TEXT,
    stopped_before_launch_json TEXT
);

-- A queued approval created before bindings existed must be reviewed again.
-- Unapproved auto-start tasks have no pending-approval event and retain their behavior.
INSERT INTO task_approvals(task_id)
SELECT t.task_id FROM tasks t WHERE t.status='QUEUED' AND EXISTS (
    SELECT 1 FROM task_events e WHERE e.task_id=t.task_id
      AND json_extract(e.event_json,'$.event_type')='status'
      AND json_extract(e.event_json,'$.payload.status')='PENDING_APPROVAL'
);

PRAGMA user_version=22;
