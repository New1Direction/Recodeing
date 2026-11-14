-- Spike 002 (agent): idempotent task submission. A client key (e.g.
-- "agent:<run>:<call>:<attempt>") makes "submit, crash, submit again" yield
-- the same task instead of a duplicate execution.
ALTER TABLE tasks ADD COLUMN client_key TEXT;
CREATE UNIQUE INDEX tasks_client_key ON tasks (client_key) WHERE client_key IS NOT NULL;
