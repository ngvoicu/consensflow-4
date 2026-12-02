-- From layout 28 to 29: a role and tier holds one member (a slot), and a member may hold several
-- roles at its one tier, a slot each: members.roles, its first the role it had. A member may have
-- a backup, a member row of its own whose backup_of names whose. A member the person removes keeps
-- its row, for what it did on the board: left_at_ms. Members a store has that share a slot stay as
-- they are: nothing is merged or removed.
ALTER TABLE members ADD COLUMN roles TEXT NOT NULL DEFAULT '[]';
UPDATE members SET roles = '["' || role || '"]';
ALTER TABLE members ADD COLUMN backup_of INTEGER REFERENCES members(id);
ALTER TABLE members ADD COLUMN left_at_ms INTEGER;
