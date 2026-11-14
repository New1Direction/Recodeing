-- Credentials are runtime-only, never container configuration or snapshot data.
CREATE TABLE egress_credentials (
  orb TEXT PRIMARY KEY,
  token TEXT NOT NULL,
  -- A fresh verifier has its own endpoint/token, limited to its parent's run.
  parent_orb TEXT,
  run_id TEXT,
  expires_at INTEGER
);
-- Legacy grants were authorized solely by IP. Keep their history, not authority.
UPDATE egress_grants SET state = 'Revoked' WHERE state = 'Active';
