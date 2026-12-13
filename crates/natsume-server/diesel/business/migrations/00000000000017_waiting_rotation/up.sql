ALTER TABLE workstation_waiting ADD COLUMN photo_rotation_enabled INTEGER NOT NULL DEFAULT 0 CHECK (photo_rotation_enabled IN (0, 1));
ALTER TABLE workstation_waiting ADD COLUMN announcement_epoch_ms INTEGER NOT NULL DEFAULT 0;

-- Existing announcements need a common origin even before the next edit.
UPDATE workstation_waiting
SET announcement_epoch_ms = CAST(unixepoch('subsec') * 1000 AS INTEGER)
WHERE contest_name <> '' OR announcement_zh <> '' OR announcement_en <> '';
