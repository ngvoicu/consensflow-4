-- From layout 23 to 24: each member that takes tasks has a work tier (standard for those of an
-- earlier layout, which had none); a task given by role and tier keeps them, and the tier asked
-- when it went to the nearest one held.
ALTER TABLE members ADD COLUMN tier TEXT;
UPDATE members SET tier = 'standard' WHERE role NOT IN ('chief', 'lead');
ALTER TABLE tasks ADD COLUMN route_role TEXT;
ALTER TABLE tasks ADD COLUMN route_tier TEXT;
ALTER TABLE tasks ADD COLUMN route_asked TEXT;
