-- Spike 002C.2: malleable orbs — dynamic (agent-created) services, live
-- portals, and scoped auditable egress.

-- Host-managed dynamic services: an agent or operator registers a dev server;
-- the host runs it inside the orb via `docker exec`, health-checks it, and the
-- portal routes to it. Lifecycle is tied to the orb (processes die with the
-- container; registered services are restarted on orb start/wake).
CREATE TABLE orb_services (
  orb          TEXT NOT NULL,
  name         TEXT NOT NULL,
  command      TEXT NOT NULL,
  cwd          TEXT NOT NULL DEFAULT '.',
  port         INTEGER NOT NULL,
  health       TEXT,
  env          TEXT NOT NULL DEFAULT '{}',
  restart      TEXT NOT NULL DEFAULT 'on-failure' CHECK (restart IN ('always','on-failure','never')),
  desired      TEXT NOT NULL DEFAULT 'Running' CHECK (desired IN ('Running','Stopped')),
  state        TEXT NOT NULL DEFAULT 'Stopped'
                 CHECK (state IN ('Stopped','Starting','Running','Unhealthy','Failed')),
  shared       INTEGER NOT NULL DEFAULT 0,   -- 0 = token required; portal always needs the orb token
  exec_pid     INTEGER,
  starts       INTEGER NOT NULL DEFAULT 0,
  created_by   TEXT NOT NULL,
  run_id       TEXT,
  created_at   INTEGER NOT NULL,
  updated_at   INTEGER NOT NULL,
  PRIMARY KEY (orb, name)
);

CREATE TABLE orb_service_events (
  id     INTEGER PRIMARY KEY AUTOINCREMENT,
  orb    TEXT NOT NULL,
  name   TEXT NOT NULL,
  at     INTEGER NOT NULL,
  event  TEXT NOT NULL,
  detail TEXT
);

-- Scoped egress: a grant permits an orb (optionally for one run) to reach an
-- allowlist of host suffixes through the auditing proxy. No grant = no egress.
CREATE TABLE egress_grants (
  id          TEXT PRIMARY KEY,
  orb         TEXT NOT NULL,
  run_id      TEXT,
  allow       TEXT NOT NULL,           -- json array of host suffixes
  reason      TEXT,
  granted_by  TEXT NOT NULL,
  state       TEXT NOT NULL DEFAULT 'Active' CHECK (state IN ('Active','Revoked','Expired')),
  created_at  INTEGER NOT NULL,
  expires_at  INTEGER NOT NULL
);
CREATE INDEX egress_grants_orb ON egress_grants (orb, state);

-- Every proxied connection attempt, for audit.
CREATE TABLE egress_log (
  id        INTEGER PRIMARY KEY AUTOINCREMENT,
  at        INTEGER NOT NULL,
  orb       TEXT,
  host      TEXT NOT NULL,
  port      INTEGER NOT NULL,
  decision  TEXT NOT NULL,            -- allow | deny
  grant_id  TEXT,
  bytes_up   INTEGER,
  bytes_down INTEGER
);
