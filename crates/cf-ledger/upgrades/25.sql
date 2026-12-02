-- From layout 24 to 25: a member's effort, picked from its model's list, and its model as the
-- harness's list names it, where that is not what its launch passes. None for a member of an
-- earlier layout: the harness's own effort, and the model as it was written.
ALTER TABLE members ADD COLUMN effort TEXT;
ALTER TABLE members ADD COLUMN model_name TEXT;
