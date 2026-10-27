-- A lost HTTP response must not repeat an operator instruction or paid run.
-- NULL response means execution may have started; never automatically replay it.
CREATE TABLE workbench_commands (
    id TEXT PRIMARY KEY,
    request_sha256 TEXT NOT NULL,
    response TEXT,
    status INTEGER,
    created_at INTEGER NOT NULL
);
