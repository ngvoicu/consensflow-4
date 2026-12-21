-- A standing seat may claim an existing harness conversation, even while its project is archived.
CREATE TABLE external_sessions (
    member_id        INTEGER PRIMARY KEY REFERENCES members(id) ON DELETE CASCADE,
    harness          TEXT NOT NULL,
    session_id       TEXT NOT NULL,
    locator          TEXT,
    history_boundary TEXT,
    created_at       INTEGER NOT NULL,
    UNIQUE (harness, session_id)
);

-- Switch releases the claim, but its final transcript flush may still arrive afterwards.
CREATE TABLE retired_session_boundaries (
    member_id        INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    harness          TEXT NOT NULL,
    session_id       TEXT NOT NULL,
    locator          TEXT,
    history_boundary TEXT,
    created_at       INTEGER NOT NULL,
    PRIMARY KEY (member_id, harness, session_id)
);
