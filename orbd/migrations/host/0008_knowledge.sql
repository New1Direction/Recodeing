-- Spike 002C.4: shared knowledge contract and failure learning.

-- Digest of the project contract (AGENTS.md, CLAUDE.md, .agents/setup,
-- .agents/resume, .agents/skills/**, scripts/**) the orb started with, and
-- the orb's own branch.
ALTER TABLE orbs ADD COLUMN contract_digest TEXT;
ALTER TABLE orbs ADD COLUMN branch TEXT;

-- A structured investigation of a failed run, linked to its thread and the
-- changes involved. Facts are gathered from the journal with provenance;
-- the "assumption" is a human (or reviewed) judgement, never invented.
CREATE TABLE investigations (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    created_by TEXT NOT NULL,
    what_failed TEXT NOT NULL,       -- json: failing checks with provenance
    introduced_by TEXT NOT NULL,     -- json: the run's changes + prior commits on those paths
    goal TEXT NOT NULL,
    context_available TEXT NOT NULL, -- json: contract digest, handoff, instructions at run time
    assumption TEXT,                 -- null until someone states it
    state TEXT NOT NULL DEFAULT 'Open'
);

-- Proposed improvements to shared engineering knowledge. Never applied
-- automatically: regression tests and scripts must pass trusted verification
-- (fail on the broken state, pass on the fixed one, in fresh sandboxes), and
-- every proposal needs a human approval, which only exports a patch.
CREATE TABLE proposals (
    id TEXT PRIMARY KEY,
    investigation_id TEXT,
    thread_id TEXT,
    kind TEXT NOT NULL,              -- regression_test | agents_rule | skill | script | doc
    path TEXT NOT NULL,
    base TEXT,                       -- file content the proposal was written against (null = new file)
    content TEXT NOT NULL,           -- full proposed file content
    rationale TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    state TEXT NOT NULL DEFAULT 'Proposed',  -- Proposed | Verified | VerificationFailed | Approved | Rejected
    verification TEXT,
    reviewed_by TEXT,
    reviewed_at INTEGER,
    review_note TEXT,
    patch_path TEXT
);
CREATE INDEX proposals_thread ON proposals (thread_id);
