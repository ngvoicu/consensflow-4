-- The Counsel Consensus Group. Both marks are a Counsel's: the Consensus Coordinator, at most one
-- on a team, and the Counsels its questions go to, which the Coordinator is never one of. A
-- refusal in words is the ledger's (Ledger::member_set_consensus).
ALTER TABLE members ADD COLUMN is_consensus_coordinator INTEGER NOT NULL DEFAULT 0
    CHECK (is_consensus_coordinator = 0 OR (is_consensus_coordinator = 1 AND role = 'counsel'));
ALTER TABLE members ADD COLUMN in_consensus INTEGER NOT NULL DEFAULT 0
    CHECK (in_consensus = 0 OR (in_consensus = 1 AND role = 'counsel' AND is_consensus_coordinator = 0));
CREATE UNIQUE INDEX members_one_consensus_coordinator ON members (project_id)
    WHERE is_consensus_coordinator = 1 AND left_at_ms IS NULL;
-- One question asked of the group, numbered in its project. version: counts up with each
-- amendment. opened_at_ms: when the first positions went to the Coordinator; none while they are
-- sealed. followup_count: automatic follow-ups since the person last wrote to the Coordinator.
-- parent_round_id: the earlier round this one takes up again. last_delivered_entry_id: the newest
-- entry there was as the Coordinator was last given the replies; what is above it, it has yet to be.
CREATE TABLE consensus_rounds (
    id                      INTEGER PRIMARY KEY,
    project_id              INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    number                  INTEGER NOT NULL,
    title                   TEXT NOT NULL,
    question                TEXT NOT NULL,
    context                 TEXT NOT NULL DEFAULT '',
    version                 INTEGER NOT NULL DEFAULT 1,
    state                   TEXT NOT NULL CHECK (state IN ('active', 'noted', 'closed', 'superseded')),
    followup_count          INTEGER NOT NULL DEFAULT 0,
    opened_at_ms            INTEGER,
    synthesis               TEXT,
    parent_round_id         INTEGER REFERENCES consensus_rounds(id),
    last_delivered_entry_id INTEGER NOT NULL DEFAULT 0,
    created_at_ms           INTEGER NOT NULL,
    updated_at_ms           INTEGER NOT NULL,
    closed_at_ms            INTEGER,
    UNIQUE (project_id, number)
);
CREATE UNIQUE INDEX consensus_rounds_one_active ON consensus_rounds (project_id) WHERE state = 'active';
CREATE INDEX consensus_rounds_by_parent ON consensus_rounds (parent_round_id);
-- Who a round is for, as it started: a Counsel that joins the group later has no row in it, and so
-- may read none of it. seen_version: the last version of the question it was given. The rest is of
-- what it was last asked. asked_kind: what its reply is (none: it was asked nothing). asked_prompt:
-- the follow-up question or the claim (none: the round's own question). asked_message_id: the
-- message that asks it, which leaves any before it behind. prompt_read, nudged, skip_told: whether
-- it read it, was reminded of it, and the Coordinator was told that it was skipped.
CREATE TABLE consensus_participants (
    round_id         INTEGER NOT NULL REFERENCES consensus_rounds(id) ON DELETE CASCADE,
    member_id        INTEGER NOT NULL REFERENCES members(id),
    role             TEXT NOT NULL CHECK (role IN ('targeted', 'observer')),
    status           TEXT NOT NULL CHECK (status IN ('pending', 'waiting_for_owner', 'answered', 'skipped', 'observer')),
    seen_version     INTEGER NOT NULL DEFAULT 0,
    asked_kind       TEXT CHECK (asked_kind IN ('position', 'followup', 'verification')),
    asked_prompt     TEXT,
    asked_message_id INTEGER,
    prompt_read      INTEGER NOT NULL DEFAULT 0 CHECK (prompt_read IN (0, 1)),
    nudged           INTEGER NOT NULL DEFAULT 0 CHECK (nudged IN (0, 1)),
    skip_told        INTEGER NOT NULL DEFAULT 0 CHECK (skip_told IN (0, 1)),
    updated_at_ms    INTEGER NOT NULL,
    PRIMARY KEY (round_id, member_id)
);
CREATE INDEX consensus_participants_by_member ON consensus_participants (member_id);
-- What a participant wrote on a round, and the version of the question it answers.
CREATE TABLE consensus_entries (
    id            INTEGER PRIMARY KEY,
    round_id      INTEGER NOT NULL,
    version       INTEGER NOT NULL,
    member_id     INTEGER NOT NULL,
    kind          TEXT NOT NULL CHECK (kind IN ('position', 'clarification', 'followup', 'verification')),
    body          TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    FOREIGN KEY (round_id, member_id) REFERENCES consensus_participants(round_id, member_id) ON DELETE CASCADE
);
CREATE INDEX consensus_entries_by_round ON consensus_entries (round_id, member_id);
