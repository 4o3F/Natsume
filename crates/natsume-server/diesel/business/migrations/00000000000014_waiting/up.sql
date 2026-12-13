CREATE TABLE workstation_waiting (
    singleton INTEGER PRIMARY KEY NOT NULL CHECK (singleton = 1),
    revision INTEGER NOT NULL CHECK (revision > 0),
    contest_name TEXT NOT NULL,
    announcement_zh TEXT NOT NULL,
    announcement_en TEXT NOT NULL
) STRICT;
