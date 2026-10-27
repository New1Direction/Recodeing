-- Operator-authorized, immutable plans. The existing contractor owns execution.
CREATE TABLE goals (
    id TEXT PRIMARY KEY,
    spec TEXT NOT NULL,
    spec_sha256 TEXT NOT NULL,
    objective TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('Draft','Running','Paused','Blocked','Completed','Failed','Cancelled')),
    reason TEXT,
    max_usd REAL NOT NULL CHECK (max_usd > 0),
    deadline_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE goal_steps (
    goal_id TEXT NOT NULL REFERENCES goals(id),
    id TEXT NOT NULL,
    position INTEGER NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('Pending','Running','Completed')),
    run_id TEXT UNIQUE REFERENCES agent_runs(id),
    evidence TEXT,
    PRIMARY KEY (goal_id, id)
);

-- Host-authored result messages, not instructions or new authority. One delivery
-- per dependency edge, committed with admission of the receiving run.
CREATE TABLE goal_messages (
    goal_id TEXT NOT NULL,
    from_step TEXT NOT NULL,
    to_step TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind = 'VerifiedResult'),
    payload TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (goal_id, from_step, to_step),
    FOREIGN KEY (goal_id, from_step) REFERENCES goal_steps(goal_id, id),
    FOREIGN KEY (goal_id, to_step) REFERENCES goal_steps(goal_id, id)
);
