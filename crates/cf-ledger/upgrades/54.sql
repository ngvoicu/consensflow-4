-- Rules of a thread's own. rules: the user's rules for its team, a JSON object as in
-- app_settings['global_rules'], which are the Default rules a new thread is given a copy of; none where
-- it has none. Every thread there is, closed and archived ones too, goes on with those it had until now.
ALTER TABLE projects ADD COLUMN rules TEXT;
UPDATE projects SET rules = (SELECT value FROM app_settings WHERE key = 'global_rules');
-- acked_role_rev, acked_rules_rev: the revisions of the role brief and of the rules the conversation is
-- known to have been given, each 16 hexadecimal digits; none where that is not known.
ALTER TABLE conversations ADD COLUMN acked_role_rev TEXT;
ALTER TABLE conversations ADD COLUMN acked_rules_rev TEXT;
