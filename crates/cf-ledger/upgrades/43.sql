-- Layout 43. No team member has a "do with your own hands" any more (`members.own_hands`): the
-- Chief and the leads decide for themselves when to do the work and when to give it out.
ALTER TABLE members DROP COLUMN own_hands;
