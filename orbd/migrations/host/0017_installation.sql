-- Package first-run setup is explicit, durable, and never replayed on restart.
CREATE TABLE workbench_installation (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    state TEXT NOT NULL CHECK (state IN ('Running','Ready','Failed','Interrupted')),
    error TEXT
);
