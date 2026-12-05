CREATE TABLE native_agent_primary (
    harness TEXT PRIMARY KEY,
    profile_id TEXT NOT NULL UNIQUE REFERENCES native_profiles(profile_id)
);

WITH profiles AS (
    SELECT profile_id, json_extract(profile_json,'$.harness') AS harness,
           coalesce(json_extract(profile_json,'$.detached'),0) AS detached
    FROM native_profiles
), candidates AS (
    SELECT * FROM profiles p
    WHERE NOT detached OR NOT EXISTS (
        SELECT 1 FROM profiles other WHERE other.harness=p.harness AND NOT other.detached
    )
)
INSERT INTO native_agent_primary
SELECT harness, min(profile_id) FROM candidates
WHERE harness IN ('pi','dsh','opencode','codex','claude-code')
GROUP BY harness HAVING count(*)=1;

PRAGMA user_version=32;
