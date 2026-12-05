WITH profiles AS (
    SELECT profile_id, json_extract(profile_json,'$.harness') AS harness,
           coalesce(json_extract(profile_json,'$.detached'),0) AS detached
    FROM native_profiles
    WHERE json_extract(profile_json,'$.harness') IN ('hermes','kimi','minimax')
), candidates AS (
    SELECT * FROM profiles p
    WHERE NOT detached OR NOT EXISTS (
        SELECT 1 FROM profiles other WHERE other.harness=p.harness AND NOT other.detached
    )
)
INSERT INTO native_agent_primary
SELECT harness, min(profile_id) FROM candidates
GROUP BY harness HAVING count(*)=1;

PRAGMA user_version=34;
