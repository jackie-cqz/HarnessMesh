CREATE TABLE restore_review (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    record_json TEXT NOT NULL
);
PRAGMA user_version=18;
