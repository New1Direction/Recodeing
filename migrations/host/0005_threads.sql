-- Spike 002C.1: searchable threads + shared knowledge.
-- A "thread" is the durable record of a unit of work. For agent runs the
-- thread id IS the run id; threads can also be imported (GitHub) or manual.
-- Authoritative state stays in agent_runs/agent_events/agent_messages/
-- runner_jobs/git; everything here is derived index, provenance, or links.

CREATE TABLE threads (
  id            TEXT PRIMARY KEY,
  kind          TEXT NOT NULL CHECK (kind IN ('agent','imported','manual')),
  root_goal_id  TEXT NOT NULL,
  parent_id     TEXT,
  orb           TEXT,
  title         TEXT NOT NULL,
  -- incremental index watermarks into the authoritative event/message logs
  indexed_event INTEGER NOT NULL DEFAULT 0,
  indexed_msg   INTEGER NOT NULL DEFAULT 0,
  created_at    INTEGER NOT NULL,
  updated_at    INTEGER NOT NULL
);
CREATE INDEX threads_root ON threads (root_goal_id);

-- Derived search index. Each row points back to an authoritative record via
-- `provenance`; the text is an index copy, not a second source of truth.
CREATE TABLE search_docs (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  thread_id    TEXT NOT NULL,
  root_goal_id TEXT NOT NULL,
  source       TEXT NOT NULL,   -- message:<role> | event:<type> | decision | commit | link:<kind>
  ref_id       TEXT,            -- seq / decision id / commit sha / link id
  at           INTEGER NOT NULL,
  title        TEXT NOT NULL,
  body         TEXT NOT NULL,
  provenance   TEXT NOT NULL,   -- json: how to locate the authoritative record
  UNIQUE (thread_id, source, ref_id)
);
CREATE INDEX search_docs_thread ON search_docs (thread_id);

CREATE VIRTUAL TABLE search_fts USING fts5(
  body, title, content='search_docs', content_rowid='id', tokenize='porter unicode61'
);
CREATE TRIGGER search_ai AFTER INSERT ON search_docs BEGIN
  INSERT INTO search_fts (rowid, body, title) VALUES (new.id, new.body, new.title);
END;
CREATE TRIGGER search_ad AFTER DELETE ON search_docs BEGIN
  INSERT INTO search_fts (search_fts, rowid, body, title) VALUES ('delete', old.id, old.body, old.title);
END;
CREATE TRIGGER search_au AFTER UPDATE ON search_docs BEGIN
  INSERT INTO search_fts (search_fts, rowid, body, title) VALUES ('delete', old.id, old.body, old.title);
  INSERT INTO search_fts (rowid, body, title) VALUES (new.id, new.body, new.title);
END;

-- Decisions: recorded with their supporting evidence and provenance. A
-- decision is never a shared rule until verified AND reviewed (see
-- knowledge_proposals); `verified` defaults to 0.
CREATE TABLE decisions (
  id           TEXT PRIMARY KEY,
  thread_id    TEXT NOT NULL,
  root_goal_id TEXT NOT NULL,
  summary      TEXT NOT NULL,
  rationale    TEXT NOT NULL,
  evidence     TEXT NOT NULL DEFAULT '[]',  -- json [{kind, ref}] -> events/commits/tests
  verified     INTEGER NOT NULL DEFAULT 0,
  created_by   TEXT NOT NULL,                -- agent run id / operator
  created_at   INTEGER NOT NULL
);

-- Git commits linked to the thread that produced or discussed them.
CREATE TABLE thread_commits (
  thread_id  TEXT NOT NULL,
  commit_sha TEXT NOT NULL,
  branch     TEXT,
  subject    TEXT,
  author     TEXT,
  files      TEXT NOT NULL DEFAULT '[]',     -- json array of paths
  committed_at INTEGER,
  at         INTEGER NOT NULL,
  PRIMARY KEY (thread_id, commit_sha)
);
CREATE INDEX thread_commits_sha ON thread_commits (commit_sha);

-- External context (GitHub first; Slack is an optional connector, disabled
-- until authorized). Source provenance, timestamps and stable ids preserved.
CREATE TABLE thread_links (
  id           TEXT PRIMARY KEY,
  thread_id    TEXT,
  root_goal_id TEXT,
  kind         TEXT NOT NULL,   -- github_commit | github_pr | github_issue | doc
  external_id  TEXT NOT NULL,
  url          TEXT,
  title        TEXT,
  body         TEXT,
  source       TEXT NOT NULL,
  fetched_at   INTEGER NOT NULL,
  UNIQUE (kind, external_id)
);
