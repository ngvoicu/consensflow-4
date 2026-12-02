-- From layout 25 to 26: when a conversation was written down (none for one written before);
-- a Chief's or a lead's earlier conversations, ended by a Switch, for cf4 history; a Switch
-- asked for after the coordinator's turn, kept until it is done; a hand-over a later Switch
-- replaced; a member's turn under way, for a host started again; and what a conversation's last
-- terminal was started on.
ALTER TABLE conversations ADD COLUMN began_at_ms INTEGER;
ALTER TABLE conversations ADD COLUMN launched_model TEXT;
ALTER TABLE conversations ADD COLUMN launched_effort TEXT;
ALTER TABLE conversations ADD COLUMN launched_at_ms INTEGER;
ALTER TABLE messages ADD COLUMN superseded INTEGER NOT NULL DEFAULT 0;
CREATE TABLE turns_under_way (
    member_id     INTEGER PRIMARY KEY REFERENCES members(id) ON DELETE CASCADE,
    began_at_ms   INTEGER NOT NULL,
    read_message  INTEGER,
    cut_by_switch INTEGER NOT NULL DEFAULT 0
);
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
