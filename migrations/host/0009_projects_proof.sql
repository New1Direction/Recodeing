-- Missions 1-2: project registry, run kinds, proof contracts and bundles.

-- A registered project: what it is, how to prepare and test it, and what an
-- agent working on it must never do. Seeded from reviewed files in Git
-- (projects/*.toml) with `orbd host project add`.
CREATE TABLE projects (
    id TEXT PRIMARY KEY,                 -- e.g. repo.ing
    url TEXT NOT NULL,                   -- clone URL
    identity TEXT NOT NULL,              -- canonical identity, e.g. github.com/owner/name
    default_branch TEXT NOT NULL,
    setup TEXT,                          -- shell run once in a new orb at provisioning (full network, no secrets)
    tests TEXT NOT NULL,                 -- json [{name, command, timeout_secs}]: approved test commands
    verification TEXT NOT NULL,          -- json {test: <name>}: the profile verification uses
    restrictions TEXT NOT NULL,          -- json {network, allow_egress[], forbidden_commands[], effects[], push}
    spec_sha256 TEXT NOT NULL,           -- digest of the reviewed spec it was loaded from
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

ALTER TABLE orbs ADD COLUMN project TEXT;

-- change (default): make a change and prove it; investigate: read, run and
-- report, never edit; fix: a change that must prove a reported failure is gone.
ALTER TABLE agent_runs ADD COLUMN kind TEXT NOT NULL DEFAULT 'change';
ALTER TABLE agent_runs ADD COLUMN project TEXT;
ALTER TABLE agent_runs ADD COLUMN parent_run TEXT;
ALTER TABLE agent_runs ADD COLUMN proof_contract TEXT;   -- json, see src/proof.rs

-- One proof bundle per verification attempt: a directory of evidence files
-- and a manifest of their sha256 digests.
CREATE TABLE proof_bundles (
    run_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    path TEXT NOT NULL,
    manifest_sha256 TEXT NOT NULL,
    passed INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (run_id, seq)
);

-- The project restrictions a run was created under (a snapshot: later spec
-- changes do not loosen a running task).
ALTER TABLE agent_runs ADD COLUMN restrictions TEXT;
