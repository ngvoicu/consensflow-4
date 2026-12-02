-- From layout 27 to 28: a member that takes tasks holds as many as it is given, each in a terminal
-- of its own, and the store no longer says one at a time (a lead's one feature at a time is the
-- board's rule alone). A task a store holds in a busy member's line stays there, and goes to it
-- when the task it holds is accepted, as it would have before.
DROP INDEX IF EXISTS one_open_task_a_member;
