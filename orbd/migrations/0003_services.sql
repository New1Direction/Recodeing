-- Spike 001C: control-plane-owned supervised services.
CREATE TABLE services (
  name             TEXT PRIMARY KEY,
  state            TEXT    NOT NULL CHECK (state IN
                     ('Stopped','Starting','Running','Unhealthy','Backoff','Failed')),
  desired          TEXT    NOT NULL DEFAULT 'Running' CHECK (desired IN ('Running','Stopped')),
  port             INTEGER,
  pid              INTEGER,
  pid_start_time   INTEGER,
  activation_epoch INTEGER,
  starts           INTEGER NOT NULL DEFAULT 0,
  restarts         INTEGER NOT NULL DEFAULT 0,
  health_failures  INTEGER NOT NULL DEFAULT 0,
  last_exit        TEXT,
  last_healthy_at  INTEGER,
  log_path         TEXT,
  updated_at       INTEGER NOT NULL
);

CREATE TABLE service_events (
  id     INTEGER PRIMARY KEY AUTOINCREMENT,
  name   TEXT    NOT NULL,
  at     INTEGER NOT NULL,
  event  TEXT    NOT NULL,
  pid    INTEGER,
  detail TEXT
);
