-- Spike 001 baseline: durable tasks, leases, fencing, Docker worker identity.
CREATE TABLE fence_counter (
  id    INTEGER PRIMARY KEY CHECK (id = 1),
  value INTEGER NOT NULL
);
INSERT INTO fence_counter (id, value) VALUES (1, 0);

-- One authoritative supervisor at a time. `epoch` increments on every takeover
-- and every state-changing transaction checks it, so a zombie supervisor from
-- an older epoch cannot write.
CREATE TABLE supervisor_lease (
  id           INTEGER PRIMARY KEY CHECK (id = 1),
  epoch        INTEGER NOT NULL,
  owner_pid    INTEGER,
  owner_nonce  TEXT,
  heartbeat_at INTEGER
);
INSERT INTO supervisor_lease (id, epoch) VALUES (1, 0);

CREATE TABLE tasks (
  id                 INTEGER PRIMARY KEY AUTOINCREMENT,
  payload            TEXT    NOT NULL,
  timeout_ms         INTEGER NOT NULL CHECK (timeout_ms > 0),
  state              TEXT    NOT NULL CHECK (state IN
                       ('Pending','Claimed','Dispatched','Running',
                        'Completed','Failed','TimedOut','Paused','Abandoned')),
  fence_token        INTEGER,
  lease_epoch        INTEGER,
  lease_expires_at   INTEGER,
  deadline_at        INTEGER,
  attempts           INTEGER NOT NULL DEFAULT 0,
  worker_boot_id     TEXT,
  result             TEXT,
  paused_reason      TEXT,
  artifacts          TEXT,
  artifacts_promoted INTEGER NOT NULL DEFAULT 0,
  created_at         INTEGER NOT NULL,
  updated_at         INTEGER NOT NULL
);
CREATE INDEX tasks_state ON tasks (state);
-- At most one live claim per fencing token.
CREATE UNIQUE INDEX tasks_fence ON tasks (fence_token) WHERE fence_token IS NOT NULL;

CREATE TABLE task_events (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  task_id     INTEGER NOT NULL REFERENCES tasks (id),
  at          INTEGER NOT NULL,
  fence_token INTEGER,
  from_state  TEXT,
  to_state    TEXT,
  detail      TEXT
);

-- Docker worker identity. `generation` is recorded *before* `docker create`
-- (state 'Creating') so a crash between create and record can be adopted
-- by name instead of creating a duplicate.
CREATE TABLE worker (
  id               INTEGER PRIMARY KEY CHECK (id = 1),
  generation       INTEGER NOT NULL DEFAULT 0,
  state            TEXT    NOT NULL DEFAULT 'None'
                     CHECK (state IN ('None','Creating','Created','Stopped')),
  container_name   TEXT,
  container_id     TEXT,
  image            TEXT,
  worker_digest    TEXT,
  docker_started_at TEXT,
  updated_at       INTEGER
);
INSERT INTO worker (id) VALUES (1);
