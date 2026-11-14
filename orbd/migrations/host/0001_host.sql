-- Host control plane registry (Spike 002): many sandboxed orbs on one host.
CREATE TABLE orbs (
  name           TEXT PRIMARY KEY,
  orb_id         TEXT    NOT NULL UNIQUE,
  state          TEXT    NOT NULL CHECK (state IN
                   ('Creating','Running','Suspended','Stopped','Failed')),
  -- Resumable create progress: Registered -> ContainerCreated -> SourceCopied
  --   -> Provisioned -> Snapshotted -> Started
  step           TEXT    NOT NULL,
  size           TEXT    NOT NULL,
  repo           TEXT    NOT NULL,
  repo_commit    TEXT,
  image          TEXT,
  env_key        TEXT,
  env_cacheable  INTEGER,
  restored_from  TEXT,
  container_name TEXT    NOT NULL UNIQUE,
  container_id   TEXT,
  state_dir      TEXT    NOT NULL,
  portal_token   TEXT    NOT NULL,
  error          TEXT,
  created_at     INTEGER NOT NULL,
  updated_at     INTEGER NOT NULL
);

-- Real snapshots: committed Docker images keyed by the environment key.
CREATE TABLE snapshots (
  env_key     TEXT PRIMARY KEY,
  image       TEXT    NOT NULL,
  image_id    TEXT    NOT NULL,
  source_orb  TEXT    NOT NULL,
  components  TEXT    NOT NULL,
  created_at  INTEGER NOT NULL,
  expires_at  INTEGER NOT NULL,
  uses        INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE host_events (
  id     INTEGER PRIMARY KEY AUTOINCREMENT,
  at     INTEGER NOT NULL,
  orb    TEXT,
  event  TEXT    NOT NULL,
  detail TEXT
);
