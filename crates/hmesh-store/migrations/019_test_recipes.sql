CREATE TABLE test_recipes (
    recipe_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    record_json TEXT NOT NULL,
    PRIMARY KEY (recipe_id, revision)
);
CREATE TABLE test_recipe_approvals (
    task_id TEXT PRIMARY KEY REFERENCES tasks(task_id),
    config_digest TEXT NOT NULL
);
PRAGMA user_version=19;
