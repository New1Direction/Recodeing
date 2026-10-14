-- Spike 003: remote runners (machines we own) executing delegated jobs.

CREATE TABLE runner_enrollments (
  token_hash TEXT PRIMARY KEY,
  name       TEXT    NOT NULL,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  used_at    INTEGER,
  runner_id  TEXT
);

CREATE TABLE runners (
  id            TEXT PRIMARY KEY,
  name          TEXT    NOT NULL,
  public_key    TEXT    NOT NULL UNIQUE,
  state         TEXT    NOT NULL CHECK (state IN ('Active','Revoked')),
  capabilities  TEXT    NOT NULL,
  enrolled_at   INTEGER NOT NULL,
  last_seen_at  INTEGER,
  revoked_at    INTEGER
);

-- Replay protection: a signed request's nonce is accepted once.
CREATE TABLE runner_nonces (
  runner_id TEXT    NOT NULL,
  nonce     TEXT    NOT NULL,
  seen_at   INTEGER NOT NULL,
  PRIMARY KEY (runner_id, nonce)
);

CREATE TABLE runner_fence (id INTEGER PRIMARY KEY CHECK (id = 1), value INTEGER NOT NULL);
INSERT INTO runner_fence (id, value) VALUES (1, 0);

-- Queued -> Leased(offer -> accepted) <-> Stalled -> Completed | TimedOut | Interrupted | Cancelled.
-- Stalled = the runner went quiet while holding the lease; it may still be
-- executing, so the job is never handed to anyone else while it might finish.
CREATE TABLE runner_jobs (
  id               TEXT PRIMARY KEY,
  client_key       TEXT    UNIQUE,
  root_goal_id     TEXT    NOT NULL,
  run_id           TEXT,
  orb              TEXT,
  requirements     TEXT    NOT NULL,
  operation        TEXT    NOT NULL,
  args             TEXT    NOT NULL,
  note             TEXT,
  source_sha256    TEXT    NOT NULL,
  source_size      INTEGER NOT NULL,
  source_identity  TEXT    NOT NULL,
  state            TEXT    NOT NULL CHECK (state IN
                     ('Queued','Leased','Stalled','Completed','TimedOut','Interrupted','Cancelled')),
  runner_id        TEXT,
  fence_token      INTEGER,
  attempt          INTEGER NOT NULL DEFAULT 0,
  max_attempts     INTEGER NOT NULL,
  leased_at        INTEGER,
  -- A lease is an offer until the runner, having journaled the job, accepts
  -- it. Runners execute only accepted jobs; unaccepted offers expire.
  accepted_at      INTEGER,
  lease_expires_at INTEGER,
  deadline_at      INTEGER NOT NULL,
  timeout_secs     INTEGER NOT NULL,
  limits           TEXT    NOT NULL,
  result           TEXT,
  result_sha256    TEXT,
  result_receipt   TEXT,
  created_at       INTEGER NOT NULL,
  updated_at       INTEGER NOT NULL,
  finished_at      INTEGER
);
CREATE INDEX runner_jobs_state ON runner_jobs (state);

CREATE TABLE runner_job_events (
  job_id      TEXT    NOT NULL,
  seq         INTEGER NOT NULL,
  at          INTEGER NOT NULL,
  fence_token INTEGER,
  runner_id   TEXT,
  type        TEXT    NOT NULL,
  line_seq    INTEGER,
  data        TEXT    NOT NULL,
  PRIMARY KEY (job_id, seq)
);
-- A runner retrying an event upload cannot duplicate log lines.
CREATE UNIQUE INDEX runner_job_lines ON runner_job_events (job_id, fence_token, line_seq) WHERE line_seq IS NOT NULL;

CREATE TABLE blobs (
  sha256     TEXT PRIMARY KEY,
  size       INTEGER NOT NULL,
  origin     TEXT    NOT NULL,
  created_at INTEGER NOT NULL
);

-- Agent integration: delegation is a tool class with its own state, and a run
-- may require an independent runner check before completion.
CREATE TABLE agent_tool_calls_v2 (
  run_id        TEXT    NOT NULL REFERENCES agent_runs (id),
  call_id       TEXT    NOT NULL,
  turn          INTEGER NOT NULL,
  name          TEXT    NOT NULL,
  args          TEXT    NOT NULL,
  class         TEXT    NOT NULL CHECK (class IN ('read','mutate','exec','destructive','privileged','invalid','host','delegate')),
  state         TEXT    NOT NULL CHECK (state IN
                  ('Intent','Probing','AwaitingApproval','Dispatched','Delegated','Completed','Ambiguous')),
  attempt       INTEGER NOT NULL DEFAULT 1,
  orb_task_id   INTEGER,
  fence_token   INTEGER,
  is_error      INTEGER,
  result        TEXT,
  result_sha256 TEXT,
  artifacts     TEXT,
  started_at    INTEGER NOT NULL,
  finished_at   INTEGER,
  runner_job_id TEXT,
  mirrored_seq  INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (run_id, call_id)
);
INSERT INTO agent_tool_calls_v2 (run_id, call_id, turn, name, args, class, state, attempt, orb_task_id, fence_token,
  is_error, result, result_sha256, artifacts, started_at, finished_at)
  SELECT run_id, call_id, turn, name, args, class, state, attempt, orb_task_id, fence_token,
  is_error, result, result_sha256, artifacts, started_at, finished_at FROM agent_tool_calls;
DROP TABLE agent_tool_calls;
ALTER TABLE agent_tool_calls_v2 RENAME TO agent_tool_calls;

ALTER TABLE agent_runs ADD COLUMN max_runner_jobs INTEGER NOT NULL DEFAULT 5;
ALTER TABLE agent_runs ADD COLUMN runner_jobs INTEGER NOT NULL DEFAULT 0;
-- e.g. {"operation":"swift_test","args":{},"runner":"m4"}: must pass on a runner before completion.
ALTER TABLE agent_runs ADD COLUMN verify_runner TEXT;
