CREATE TABLE agent_inventory_profiles (
    profile_id TEXT PRIMARY KEY,
    agent_id TEXT NOT NULL UNIQUE REFERENCES agents(agent_id)
);

CREATE TABLE agent_inventory_settings (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    project_root TEXT,
    report_json TEXT
);

PRAGMA user_version=24;
