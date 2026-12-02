-- From layout 26 to 27: human approval is gone (the owner, 2026-12-02: "we should not have human
-- approval option at all"). What waited for the person's approval is brought, as turning approval
-- off did; what the person declined stays kept and never brought (withheld 2), as does a hand-over
-- a later Switch replaced (withheld 1). A store of either build of layout 26 is first made whole
-- (`Ledger::layout_26_whole`).
ALTER TABLE messages RENAME COLUMN superseded TO withheld;
UPDATE messages SET withheld = 2 WHERE approval = 3;
ALTER TABLE messages DROP COLUMN approval;
ALTER TABLE projects DROP COLUMN approvals;
