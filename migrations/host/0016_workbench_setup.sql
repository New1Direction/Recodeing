-- Non-secret desktop setup. Credentials remain in the private host store.
CREATE TABLE workbench_provider (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    provider TEXT NOT NULL CHECK (provider IN ('anthropic','openrouter')),
    model TEXT NOT NULL,
    input_per_mtok REAL NOT NULL CHECK (input_per_mtok >= 0),
    output_per_mtok REAL NOT NULL CHECK (output_per_mtok >= 0)
);
CREATE TABLE workbench_setup_jobs (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    source TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('Queued','Running','Completed','Interrupted','Failed')),
    error TEXT,
    orb TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
