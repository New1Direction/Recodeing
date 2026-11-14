-- One explicit operator grant for the successor of an uncertain model attempt.
-- Original request, identity, reservation, response and unknown cost stay intact.
ALTER TABLE model_calls ADD COLUMN retry_authorized_by TEXT;
ALTER TABLE model_calls ADD COLUMN retry_authorized_at INTEGER;
ALTER TABLE model_calls ADD COLUMN retry_reason TEXT;
