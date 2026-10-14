-- Pilot (Spike 003C / Mission 2): a durable coordinator session that turns a
-- request into typed control-plane actions and reports verified results.
CREATE TABLE pilot_sessions (
    id TEXT PRIMARY KEY,
    root_goal_id TEXT NOT NULL,          -- shared with every run the session starts
    request TEXT NOT NULL,
    model TEXT NOT NULL,
    state TEXT NOT NULL,                 -- Running | Done | Failed
    state_reason TEXT,
    turns INTEGER NOT NULL DEFAULT 0,
    max_turns INTEGER NOT NULL,
    cost_usd REAL NOT NULL DEFAULT 0,
    max_usd REAL NOT NULL,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE pilot_messages (
    session_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    role TEXT NOT NULL,
    content TEXT,
    tool_calls TEXT,
    tool_call_id TEXT,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (session_id, seq)
);

-- Every action Pilot takes or proposes, exactly once per model tool call.
CREATE TABLE pilot_actions (
    session_id TEXT NOT NULL,
    call_id TEXT NOT NULL,
    id TEXT NOT NULL UNIQUE,             -- act-..., what a human confirms
    name TEXT NOT NULL,
    args TEXT NOT NULL,
    tier TEXT NOT NULL,                  -- read | provision | confirm
    state TEXT NOT NULL,                 -- Running | Done | Refused | AwaitingConfirmation | Confirmed | Declined
    result TEXT,
    subject TEXT,                        -- orb / run the action created or concerns
    decided_by TEXT,
    created_at INTEGER NOT NULL,
    finished_at INTEGER,
    PRIMARY KEY (session_id, call_id)
);
