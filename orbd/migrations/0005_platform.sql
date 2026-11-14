-- Spike 002: orbs as sandboxes managed by a host control plane.
-- How provisioning was satisfied: 'setup' (ran .agents/setup) or 'snapshot:<env key>'.
ALTER TABLE orb ADD COLUMN provision_source TEXT;
-- Warm wake requests from the host (after `docker unpause`). The supervisor
-- starts a new activation epoch (resume + service ensure) when wake_seq
-- exceeds handled_wake_seq.
ALTER TABLE orb ADD COLUMN wake_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE orb ADD COLUMN handled_wake_seq INTEGER NOT NULL DEFAULT 0;
