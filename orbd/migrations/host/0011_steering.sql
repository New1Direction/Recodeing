-- Human instructions wait for a complete model/tool turn before entering history.
CREATE TABLE agent_steering (
    id INTEGER PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES agent_runs(id),
    message TEXT NOT NULL,
    requested_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    delivered_at INTEGER
);
