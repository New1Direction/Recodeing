-- Spike 002C.3: multiple agent engines behind one authority.
--
-- engine: 'orbd' (the first-party loop) or 'claude-code' (the unmodified
-- Claude Code CLI as a trusted host process; model calls go through the
-- engine gateway, tools through the ImOrb MCP broker).
ALTER TABLE agent_runs ADD COLUMN engine TEXT NOT NULL DEFAULT 'orbd';
ALTER TABLE agent_runs ADD COLUMN engine_session TEXT;
ALTER TABLE agent_runs ADD COLUMN handoff_from TEXT;

-- Per-run capability tokens for the engine gateway. Only the digest is
-- stored; a token is rotated whenever the engine process is (re)started.
CREATE TABLE engine_tokens (
    run_id TEXT PRIMARY KEY,
    token_sha256 TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL
);

-- Every model call an engine made through the gateway (main turns and side
-- calls alike), with reservation and cost. Main turns are also mirrored into
-- agent_messages so threads, receipts and verification stay engine-neutral.
CREATE TABLE engine_calls (
    run_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    state TEXT NOT NULL,            -- Sent | Completed | Failed
    main_turn INTEGER NOT NULL,     -- 1 if the request carried the ImOrb tools
    request_sha256 TEXT NOT NULL,
    upstream_status INTEGER,
    response TEXT,
    error TEXT,
    prompt_tokens INTEGER NOT NULL DEFAULT 0,
    completion_tokens INTEGER NOT NULL DEFAULT 0,
    cost_usd REAL NOT NULL DEFAULT 0,
    reserved_usd REAL NOT NULL DEFAULT 0,
    started_at INTEGER NOT NULL,
    finished_at INTEGER,
    PRIMARY KEY (run_id, seq)
);

-- Which recorded model tool call each broker request was bound to. A tool
-- call executes only if it matches a call the gateway saw the model make.
CREATE TABLE engine_bindings (
    run_id TEXT NOT NULL,
    call_id TEXT NOT NULL,
    bound_at INTEGER NOT NULL,
    PRIMARY KEY (run_id, call_id)
);
