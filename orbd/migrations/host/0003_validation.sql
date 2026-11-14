-- Spike 002B: conservative cost accounting and sandbox network policy.

-- Upper bound reserved before each upstream call. If the call is lost in a
-- crash (usage unknown), the reservation is charged instead.
ALTER TABLE model_calls ADD COLUMN reserved_usd REAL;
ALTER TABLE agent_runs ADD COLUMN lost_cost_upper_usd REAL NOT NULL DEFAULT 0;

-- 'restricted': the orb has no outbound network while the run is active
-- (host, portal and supervisor still reach it); 'full': unchanged.
ALTER TABLE agent_runs ADD COLUMN network TEXT NOT NULL DEFAULT 'restricted';
ALTER TABLE agent_runs ADD COLUMN network_restored INTEGER NOT NULL DEFAULT 0;
