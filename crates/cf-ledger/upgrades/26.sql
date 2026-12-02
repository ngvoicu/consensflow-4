-- From layout 25 to 26: when a conversation was written down (none for one written before);
-- a Chief's or a lead's earlier conversations, ended by a Switch, for cf4 history; and a Switch
-- asked for after the coordinator's turn, kept until it is done.
ALTER TABLE conversations ADD COLUMN began_at_ms INTEGER;
CREATE TABLE earlier_conversations (
    id          INTEGER PRIMARY KEY,
    member_id   INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    harness     TEXT NOT NULL,
    name        TEXT,
    model       TEXT,
    effort      TEXT,
    began_at_ms INTEGER,
    ended_at_ms INTEGER NOT NULL,
    cut         INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE switches (
    member_id   INTEGER PRIMARY KEY REFERENCES members(id) ON DELETE CASCADE,
    harness     TEXT NOT NULL,
    model       TEXT,
    effort      TEXT,
    model_name  TEXT,
    asked_at_ms INTEGER NOT NULL
);
