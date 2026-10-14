-- Spike 001B/C: orb lifecycle, activation epochs, persisted hook runs.
CREATE TABLE orb (
  id                 INTEGER PRIMARY KEY CHECK (id = 1),
  orb_id             TEXT    NOT NULL,
  project_dir        TEXT    NOT NULL,
  -- Created -> Provisioning -> Provisioned | ProvisionFailed
  provision_state    TEXT    NOT NULL DEFAULT 'Created'
                       CHECK (provision_state IN
                         ('Created','Provisioning','Provisioned','ProvisionFailed')),
  -- Inactive -> Activating -> Active | ActivationFailed; Active -> Deactivating -> Inactive
  activation_state   TEXT    NOT NULL DEFAULT 'Inactive'
                       CHECK (activation_state IN
                         ('Inactive','Activating','Active','ActivationFailed','Deactivating')),
  activation_epoch   INTEGER NOT NULL DEFAULT 0,
  activation_boot_id TEXT,
  desired_state      TEXT    NOT NULL DEFAULT 'Active'
                       CHECK (desired_state IN ('Active','Inactive')),
  setup_digest       TEXT,
  env_key            TEXT,
  created_at         INTEGER NOT NULL,
  updated_at         INTEGER NOT NULL
);

CREATE TABLE activations (
  epoch       INTEGER PRIMARY KEY,
  reason      TEXT    NOT NULL,
  boot_id     TEXT    NOT NULL,
  state       TEXT    NOT NULL CHECK (state IN ('Activating','Active','Failed','Deactivated')),
  error       TEXT,
  started_at  INTEGER NOT NULL,
  finished_at INTEGER
);

CREATE TABLE hook_runs (
  id               INTEGER PRIMARY KEY AUTOINCREMENT,
  kind             TEXT    NOT NULL CHECK (kind IN ('setup','resume')),
  activation_epoch INTEGER,
  attempt          INTEGER NOT NULL,
  script_sha256    TEXT,
  status           TEXT    NOT NULL CHECK (status IN
                     ('Running','Succeeded','Failed','TimedOut','Skipped','Crashed','NotExecutable')),
  exit_code        INTEGER,
  signal           INTEGER,
  pid              INTEGER,
  pid_start_time   INTEGER,
  timeout_ms       INTEGER NOT NULL,
  log_path         TEXT,
  log_tail         TEXT,
  started_at       INTEGER NOT NULL,
  finished_at      INTEGER
);
-- A resume hook succeeds at most once per activation epoch.
CREATE UNIQUE INDEX hook_resume_once ON hook_runs (activation_epoch)
  WHERE kind = 'resume' AND status IN ('Succeeded','Skipped');
-- Setup succeeds at most once per orb (initial provisioning).
CREATE UNIQUE INDEX hook_setup_once ON hook_runs (kind)
  WHERE kind = 'setup' AND status IN ('Succeeded','Skipped');
