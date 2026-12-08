-- Layout 33 -> 34 (2026-12-08, v4.0.0-alpha.10):
-- 1. switches.swap + switches.why for atomic Lead <-> backup exchange and SwitchCause tracking.
-- 2. Clear own_hands on all leads (Chief is the sole holder of own_hands).
-- 3. Clear legacy tier-less route_role (named_role) so (route_role, NULL) is a true tier-less route.
-- 4. Move pending (withheld = 3) Counsel -> Lead drafts to the active Chief when one exists.
ALTER TABLE switches ADD COLUMN swap INTEGER NOT NULL DEFAULT 0 CHECK (swap IN (0, 1));
ALTER TABLE switches ADD COLUMN why  TEXT;

UPDATE members SET own_hands = 0 WHERE role = 'lead';

UPDATE tasks SET route_role = NULL WHERE route_role IS NOT NULL AND route_tier IS NULL;

UPDATE messages
   SET body = 'Written for @' || (SELECT name FROM members WHERE id = messages.to_member) || ': ' || body,
       to_member = (SELECT id FROM members c
                     WHERE c.project_id = messages.project_id AND c.role = 'chief' AND c.left_at_ms IS NULL)
 WHERE withheld = 3
   AND to_member IN (SELECT id FROM members WHERE role = 'lead')
   AND EXISTS (SELECT 1 FROM members c
                WHERE c.project_id = messages.project_id AND c.role = 'chief' AND c.left_at_ms IS NULL);
