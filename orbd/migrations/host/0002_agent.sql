-- Spike 002: autonomous coding agent. The host is the authority for agent
-- runs: the sandbox can write its own orb.db, so nothing that grants budget,
-- approval, or completion lives there.

ALTER TABLE orbs ADD COLUMN source_url TEXT;

-- One agent supervisor (agentd) at a time; every write checks the epoch.
CREATE TABLE agent_lease (
  id           INTEGER PRIMARY KEY CHECK (id = 1),
  epoch        INTEGER NOT NULL,
  owner_pid    INTEGER,
  heartbeat_at INTEGER
);
INSERT INTO agent_lease (id, epoch) VALUES (1, 0);

CREATE TABLE agent_runs (
  id                 TEXT PRIMARY KEY,
  root_goal_id       TEXT    NOT NULL,
  orb                TEXT    NOT NULL,
  goal               TEXT    NOT NULL,
  model              TEXT    NOT NULL,
  state              TEXT    NOT NULL CHECK (state IN
                       ('Running','AwaitingApproval','Verifying','Completed','Failed','Paused','Cancelled')),
  state_reason       TEXT,
  permissions        TEXT    NOT NULL,
  base_commit        TEXT    NOT NULL,
  verify_command     TEXT    NOT NULL,
  protect_paths      TEXT    NOT NULL DEFAULT '[]',
  require_paths      TEXT    NOT NULL DEFAULT '[]',
  push_remote        TEXT,
  push_prefix        TEXT    NOT NULL DEFAULT 'agent/',
  -- budgets
  max_turns          INTEGER NOT NULL,
  max_tool_calls     INTEGER NOT NULL,
  max_tokens         INTEGER NOT NULL,
  max_usd            REAL    NOT NULL,
  max_verifications  INTEGER NOT NULL,
  deadline_at        INTEGER NOT NULL,
  tool_timeout_secs  INTEGER NOT NULL,
  -- usage (authoritative, written by the gateway)
  turns              INTEGER NOT NULL DEFAULT 0,
  tool_calls         INTEGER NOT NULL DEFAULT 0,
  prompt_tokens      INTEGER NOT NULL DEFAULT 0,
  completion_tokens  INTEGER NOT NULL DEFAULT 0,
  cost_usd           REAL    NOT NULL DEFAULT 0,
  lost_model_calls   INTEGER NOT NULL DEFAULT 0,
  verifications      INTEGER NOT NULL DEFAULT 0,
  pause_requested    INTEGER NOT NULL DEFAULT 0,
  cancel_requested   INTEGER NOT NULL DEFAULT 0,
  final_message      TEXT,
  diff_path          TEXT,
  diff_sha256        TEXT,
  receipt_path       TEXT,
  receipt_sha256     TEXT,
  created_at         INTEGER NOT NULL,
  updated_at         INTEGER NOT NULL,
  finished_at        INTEGER
);

-- The conversation (session state). Survives every restart.
CREATE TABLE agent_messages (
  run_id       TEXT    NOT NULL REFERENCES agent_runs (id),
  seq          INTEGER NOT NULL,
  role         TEXT    NOT NULL CHECK (role IN ('user','assistant','tool')),
  content      TEXT,
  tool_calls   TEXT,
  tool_call_id TEXT,
  created_at   INTEGER NOT NULL,
  PRIMARY KEY (run_id, seq)
);

-- Every upstream model attempt. 'Sent' is written before the request leaves;
-- a 'Sent' row found after a crash becomes 'Lost' (billed upstream, unknown).
CREATE TABLE model_calls (
  run_id            TEXT    NOT NULL REFERENCES agent_runs (id),
  turn              INTEGER NOT NULL,
  attempt           INTEGER NOT NULL,
  state             TEXT    NOT NULL CHECK (state IN ('Sent','Completed','Failed','Lost')),
  request           TEXT    NOT NULL,
  request_sha256    TEXT    NOT NULL,
  response          TEXT,
  prompt_tokens     INTEGER,
  completion_tokens INTEGER,
  cost_usd          REAL,
  upstream_id       TEXT,
  error             TEXT,
  started_at        INTEGER NOT NULL,
  finished_at       INTEGER,
  PRIMARY KEY (run_id, turn, attempt)
);

-- Tool intent is recorded before anything executes.
CREATE TABLE agent_tool_calls (
  run_id        TEXT    NOT NULL REFERENCES agent_runs (id),
  call_id       TEXT    NOT NULL,
  turn          INTEGER NOT NULL,
  name          TEXT    NOT NULL,
  args          TEXT    NOT NULL,
  class         TEXT    NOT NULL CHECK (class IN ('read','mutate','exec','destructive','privileged','invalid')),
  state         TEXT    NOT NULL CHECK (state IN
                  ('Intent','Probing','AwaitingApproval','Dispatched','Completed','Ambiguous')),
  attempt       INTEGER NOT NULL DEFAULT 1,
  orb_task_id   INTEGER,
  fence_token   INTEGER,
  is_error      INTEGER,
  result        TEXT,
  result_sha256 TEXT,
  artifacts     TEXT,
  started_at    INTEGER NOT NULL,
  finished_at   INTEGER,
  PRIMARY KEY (run_id, call_id)
);

CREATE TABLE agent_approvals (
  id             TEXT PRIMARY KEY,
  run_id         TEXT    NOT NULL REFERENCES agent_runs (id),
  call_id        TEXT    NOT NULL,
  kind           TEXT    NOT NULL,
  summary        TEXT    NOT NULL,
  payload        TEXT    NOT NULL,
  payload_sha256 TEXT    NOT NULL,
  state          TEXT    NOT NULL CHECK (state IN ('Pending','Approved','Denied')),
  decided_by     TEXT,
  reason         TEXT,
  created_at     INTEGER NOT NULL,
  decided_at     INTEGER,
  UNIQUE (run_id, call_id)
);

-- Irreversible external effects, executed by the host exactly once.
CREATE TABLE agent_effects (
  idempotency_key TEXT PRIMARY KEY,
  run_id          TEXT    NOT NULL REFERENCES agent_runs (id),
  call_id         TEXT    NOT NULL,
  kind            TEXT    NOT NULL,
  params          TEXT    NOT NULL,
  state           TEXT    NOT NULL CHECK (state IN ('Executing','Done','Failed','Ambiguous')),
  executions      INTEGER NOT NULL DEFAULT 0,
  result          TEXT,
  created_at      INTEGER NOT NULL,
  finished_at     INTEGER
);

CREATE TABLE agent_verifications (
  run_id         TEXT    NOT NULL REFERENCES agent_runs (id),
  seq            INTEGER NOT NULL,
  passed         INTEGER NOT NULL,
  in_orb_exit    INTEGER,
  in_orb_log     TEXT,
  independent_exit INTEGER,
  independent_log  TEXT,
  diff_sha256    TEXT,
  modified_files TEXT,
  criteria       TEXT    NOT NULL,
  image          TEXT,
  started_at     INTEGER NOT NULL,
  finished_at    INTEGER NOT NULL,
  PRIMARY KEY (run_id, seq)
);

-- The event stream: model messages, tool calls, diffs, test results, approvals.
CREATE TABLE agent_events (
  run_id       TEXT    NOT NULL,
  seq          INTEGER NOT NULL,
  root_goal_id TEXT    NOT NULL,
  at           INTEGER NOT NULL,
  type         TEXT    NOT NULL,
  data         TEXT    NOT NULL,
  PRIMARY KEY (run_id, seq)
);
