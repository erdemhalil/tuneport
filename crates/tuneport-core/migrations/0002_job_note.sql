-- Tuneport queue store schema, migration 2 (`specs/05-queue.md`,
-- `specs/07-ui.md`): persist the proposal note on each job so the approval
-- inbox can show initiator + note. The approval reason continues to live in
-- the existing `reason` column while a job is `pending_approval`.

ALTER TABLE jobs ADD COLUMN note TEXT;
