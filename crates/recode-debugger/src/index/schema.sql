-- The index of one conversation's events. It can be deleted at any time and is then made again.
CREATE TABLE about (
    name  TEXT PRIMARY KEY NOT NULL,
    value
) WITHOUT ROWID;

CREATE TABLE names (
    id     INTEGER PRIMARY KEY,
    kind   INTEGER NOT NULL,
    name   TEXT NOT NULL,
    count  INTEGER NOT NULL DEFAULT 0,
    failed INTEGER NOT NULL DEFAULT 0,
    UNIQUE (kind, name)
) STRICT;

CREATE TABLE events (
    id     INTEGER PRIMARY KEY,
    kind   INTEGER NOT NULL,
    -- A thousand times the lane, and the row in it. Events of one track never overlap.
    track  INTEGER NOT NULL,
    -- Which event of its track it is, from 0.
    nth    INTEGER NOT NULL,
    by     INTEGER NOT NULL,
    turn   INTEGER,
    parent INTEGER,
    start  INTEGER NOT NULL,
    -- NULL while it goes on.
    until  INTEGER,
    -- When its second part began: the first word of a reply, or the run of a call that had waited.
    mid    INTEGER,
    state  INTEGER NOT NULL,
    name   INTEGER NOT NULL REFERENCES names (id),
    label  TEXT NOT NULL,
    of     TEXT,
    -- A number made from `of`, which takes less room in an index than the text.
    mark   INTEGER
) STRICT;

CREATE INDEX events_by_track ON events (track, start);
CREATE INDEX events_by_parent ON events (parent);
-- Some models count their calls from one again in every reply, so the turn is part of it.
CREATE INDEX events_by_mark ON events (mark, turn) WHERE mark IS NOT NULL;
CREATE INDEX events_failed ON events (id) WHERE state IN (2, 5);
CREATE INDEX events_of_helpers ON events (by) WHERE kind = 6;

-- The rows, with when each is free again. NULL while an event of it goes on.
CREATE TABLE tracks (
    track INTEGER PRIMARY KEY,
    count INTEGER NOT NULL,
    until INTEGER
) STRICT;

-- What goes on, under the name that the recording has for it.
CREATE TABLE open (
    key   TEXT PRIMARY KEY NOT NULL,
    event INTEGER NOT NULL,
    turn  INTEGER
) STRICT, WITHOUT ROWID;

-- Neighbours in a track, 32 of them together, then 32 of those, and so on.
CREATE TABLE crowds (
    level  INTEGER NOT NULL,
    track  INTEGER NOT NULL,
    nth    INTEGER NOT NULL,
    start  INTEGER NOT NULL,
    until  INTEGER NOT NULL,
    count  INTEGER NOT NULL,
    failed INTEGER NOT NULL,
    busy   INTEGER NOT NULL,
    PRIMARY KEY (level, track, nth)
) STRICT, WITHOUT ROWID;

CREATE TABLE turns (
    event       INTEGER PRIMARY KEY,
    run         TEXT NOT NULL UNIQUE,
    is_recorded INTEGER NOT NULL,
    -- Whether the journal has been asked about it since it ended.
    is_settled  INTEGER NOT NULL DEFAULT 0,
    -- Whether its findings are in the index.
    is_searched INTEGER NOT NULL DEFAULT 0,
    -- As in its event. All turns are looked at together, and here they stand together.
    start       INTEGER NOT NULL,
    until       INTEGER
) STRICT;

CREATE INDEX turns_unsettled ON turns (event) WHERE is_settled = 0;
CREATE INDEX turns_unsearched ON turns (event) WHERE is_searched = 0;

-- Why a turn or a helper ended as it did, when somebody gave a reason.
CREATE TABLE reasons (
    event INTEGER PRIMARY KEY,
    code  TEXT NOT NULL
) STRICT;

-- What went wrong in turns that have ended.
CREATE TABLE findings (
    id      INTEGER PRIMARY KEY,
    turn    INTEGER NOT NULL,
    wrong   INTEGER NOT NULL,
    event   INTEGER NOT NULL,
    other   INTEGER,
    settled INTEGER,
    amount  INTEGER NOT NULL
) STRICT;

-- Whose last request was which.
CREATE TABLE actors (
    by      INTEGER PRIMARY KEY,
    event   INTEGER,
    request INTEGER,
    tip     INTEGER,
    rest    INTEGER
) STRICT;

CREATE TABLE requests (
    event       INTEGER PRIMARY KEY,
    step        INTEGER NOT NULL,
    start       INTEGER NOT NULL,
    first       INTEGER,
    hash        TEXT NOT NULL,
    input       INTEGER,
    output      INTEGER,
    cache_read  INTEGER,
    cache_write INTEGER,
    reasoning   INTEGER,
    searches    INTEGER,
    cost        INTEGER,
    stop        TEXT,
    code        TEXT,
    context     INTEGER,
    rest        INTEGER,
    -- The last message it carried. NULL when nobody recorded which it carried.
    tip         INTEGER,
    -- How many tokens it could count as at most.
    most        INTEGER
) STRICT;

CREATE TABLE rests (
    id       INTEGER PRIMARY KEY,
    digest   TEXT NOT NULL UNIQUE,
    -- The instructions and the tool list: the digest, how long the text is and where it begins.
    system   TEXT,
    system_bytes INTEGER,
    system_at INTEGER,
    -- What each part of the instructions is about, as a list in JSON.
    parts    TEXT,
    tools    TEXT,
    tools_bytes INTEGER,
    tools_at INTEGER,
    settings TEXT
) STRICT;

-- Messages as they were sent, each with the one before it. Requests share what they have in common. Every 256th message
-- knows the one that is as many before it, and how much there is up to it, so that a long request is never read whole.
CREATE TABLE links (
    id      INTEGER PRIMARY KEY,
    up      INTEGER,
    depth   INTEGER NOT NULL,
    digest  TEXT NOT NULL,
    message TEXT NOT NULL,
    bytes   INTEGER NOT NULL,
    sort    INTEGER NOT NULL,
    -- Where the text begins. NULL when only the conversation has it.
    at      INTEGER,
    far     INTEGER,
    -- For each sort how many messages there are and how long they are, as JSON.
    sums    TEXT
) STRICT;

CREATE TABLE calls (
    event  INTEGER PRIMARY KEY,
    -- 0 reads only, 1 can be repeated, 2 cannot.
    effect INTEGER NOT NULL,
    -- A number made from the digest of its input, the same for the same call.
    input  INTEGER NOT NULL,
    bytes  INTEGER,
    -- When it began to run, for one that waited until others were done.
    since  INTEGER,
    code   TEXT,
    -- Whether the model was shown only a part of what came back. NULL when nobody recorded that.
    is_cut INTEGER,
    -- A number made from the digest of what came back, when the journal has that.
    output INTEGER
) STRICT;

CREATE INDEX calls_by_input ON calls (input);

CREATE TABLE commands (
    event INTEGER PRIMARY KEY,
    start INTEGER NOT NULL,
    exit  INTEGER,
    cpu   INTEGER,
    peak  INTEGER
) STRICT;

-- How the project was as a turn began, as the JSON of the line.
CREATE TABLE beginnings (
    turn INTEGER PRIMARY KEY,
    said TEXT NOT NULL
) STRICT;

-- The looks at the project during a turn.
CREATE TABLE looks (
    id    INTEGER PRIMARY KEY,
    turn  INTEGER,
    -- The call it was taken after, or else the event that had come last.
    after INTEGER NOT NULL,
    -- Its own event. NULL when nothing had changed.
    event INTEGER,
    -- The commit that is checked out, when that is another one.
    head  TEXT,
    -- Folders of which nobody knows what is in them, as JSON.
    doubt TEXT NOT NULL
) STRICT;

CREATE INDEX looks_by_turn ON looks (turn);

-- What was in a file before and is in it now, as JSON.
CREATE TABLE changes (
    event       INTEGER NOT NULL,
    path        TEXT NOT NULL,
    before      TEXT NOT NULL,
    now         TEXT NOT NULL,
    mode_before INTEGER,
    mode        INTEGER,
    PRIMARY KEY (event, path)
) STRICT, WITHOUT ROWID;

CREATE INDEX changes_by_path ON changes (path, event);
