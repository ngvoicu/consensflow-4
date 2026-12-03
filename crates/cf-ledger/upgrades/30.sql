-- From layout 29 to 30: what was said in a Chief's or a lead's conversations, copied from each
-- harness's own record, so that it is kept when the record is not; and each conversation's last
-- copy, with what of it could not be copied.
CREATE TABLE said (
    id           INTEGER PRIMARY KEY,
    member_id    INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    harness      TEXT NOT NULL,
    conversation TEXT NOT NULL,
    place        INTEGER,
    who          TEXT NOT NULL,
    text         TEXT NOT NULL,
    at_ms        INTEGER,
    copied_at_ms INTEGER NOT NULL
);
CREATE INDEX said_of_conversation ON said (member_id, harness, conversation, id);
CREATE UNIQUE INDEX said_at_place ON said (member_id, harness, conversation, place) WHERE place IS NOT NULL;
CREATE TABLE said_copies (
    member_id    INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    harness      TEXT NOT NULL,
    conversation TEXT NOT NULL,
    copied_at_ms INTEGER NOT NULL,
    missing      TEXT,
    PRIMARY KEY (member_id, harness, conversation)
);
