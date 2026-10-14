-- Spike 001D: snapshot contract (manifests only; no snapshot data is stored).
CREATE TABLE env_snapshots (
  env_key     TEXT PRIMARY KEY,
  components  TEXT    NOT NULL,
  manifest    TEXT    NOT NULL,
  state       TEXT    NOT NULL CHECK (state IN ('Planned','Published','Invalidated')),
  created_at  INTEGER NOT NULL,
  expires_at  INTEGER NOT NULL
);
